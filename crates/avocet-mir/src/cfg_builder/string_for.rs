use super::*;

pub(super) fn source(iterable: &MirExpr) -> Option<&MirExpr> {
    if iterable.ty == Ty::Str {
        return Some(iterable);
    }
    if let MirExprKind::Call {
        callee: MirCallee::Dynamic(callee),
        args,
    } = &iterable.kind
        && let MirExprKind::Field { base, field } = &callee.kind
        && base.ty == Ty::Str
        && field == "chars"
        && args.is_empty()
    {
        return Some(base);
    }
    None
}

pub(super) fn ascii_comparison(expr: &MirExpr) -> Option<(LocalId, u8)> {
    let MirExprKind::Binary {
        op: BinaryOp::Eq | BinaryOp::Ne,
        left,
        right,
        ..
    } = &expr.kind
    else {
        return None;
    };
    match (&left.kind, &right.kind) {
        (MirExprKind::Local(id), MirExprKind::StringLit(value))
        | (MirExprKind::StringLit(value), MirExprKind::Local(id))
            if value.len() == 1 && value.is_ascii() =>
        {
            Some((*id, value.as_bytes()[0]))
        }
        _ => None,
    }
}

fn can_compare_bytes(body: &MirBlock, id: LocalId) -> bool {
    let mut uses = 0;
    let mut comparisons = 0;
    let mut may_capture = false;
    crate::ffi_safety::visit_block_exprs(body, &mut |expr| {
        uses += usize::from(matches!(expr.kind, MirExprKind::Local(local) if local == id));
        comparisons += usize::from(ascii_comparison(expr).is_some_and(|(local, _)| local == id));
        may_capture |= matches!(
            expr.kind,
            MirExprKind::Lambda { .. } | MirExprKind::AsyncBlock(_)
        );
    });
    !may_capture && uses == comparisons
}

impl CfgFnBuilder<'_> {
    pub(super) fn lower_string_for(
        &mut self,
        pattern: &HirPattern,
        source: &MirExpr,
        body: &MirBlock,
        span: ByteSpan,
    ) {
        let source = self.lower_expr(source);
        if self.terminated {
            return;
        }
        let text = self.assign_temp(Ty::Str, MirRvalue::Use(source), span);
        let MirOperand::Place(text_place) = &text else {
            unreachable!()
        };
        let len = self.assign_temp(
            Ty::I64,
            MirRvalue::Use(MirOperand::Place(MirPlace::Field {
                base: Box::new(text_place.clone()),
                field: "len".into(),
            })),
            span,
        );
        let cursor = self.assign_temp(Ty::I64, MirRvalue::Use(int(0)), span);
        let MirOperand::Place(cursor_place) = &cursor else {
            unreachable!()
        };
        let header = self.new_block("str_for.header");
        let scan = self.new_block("str_for.scan");
        let visit = self.new_block("str_for.body");
        let next = self.new_block("str_for.next");
        let exit = self.new_block("str_for.exit");
        self.set_terminator(MirTerminator::Goto { target: header });

        self.switch_to(header);
        let more = self.assign_temp(Ty::Bool, binary(BinaryOp::Lt, cursor.clone(), len), span);
        self.set_terminator(MirTerminator::SwitchBool {
            cond: more,
            then_bb: scan,
            else_bb: exit,
        });

        self.switch_to(scan);
        let offset = self.assign_temp(Ty::I64, MirRvalue::Use(cursor.clone()), span);
        let byte = self.assign_temp(
            Ty::I64,
            string_method(".__utf8_byte", text.clone(), offset.clone()),
            span,
        );
        self.push_inst(MirInst::Assign {
            place: cursor_place.clone(),
            rvalue: binary(BinaryOp::Add, cursor, int(1)),
            span,
        });
        // A continuation byte has the two high bits `10`. Only visit scalar starts.
        // Route skipped bytes through a common `next` latch so downstream optimizers see a
        // canonical single-latch loop instead of a multi-latch CFG.
        let high_bits =
            self.assign_temp(Ty::I64, binary(BinaryOp::Div, byte.clone(), int(64)), span);
        let start = self.assign_temp(Ty::Bool, binary(BinaryOp::Ne, high_bits, int(2)), span);
        self.set_terminator(MirTerminator::SwitchBool {
            cond: start,
            then_bb: visit,
            else_bb: next,
        });

        self.switch_to(visit);
        let mut byte_binding = None;
        match pattern.kind {
            HirPatternKind::Binding(id) if can_compare_bytes(body, id) => {
                self.ascii_comparison_bytes.insert(id, byte);
                byte_binding = Some(id);
            }
            HirPatternKind::Binding(id) => {
                self.bind_pattern_local(id, string_method(".__utf8_char", text, offset), span);
            }
            HirPatternKind::Wildcard => {}
            _ => {
                let item =
                    self.assign_temp(Ty::Str, string_method(".__utf8_char", text, offset), span);
                self.lower_pattern_test(pattern, &item, &Ty::Str, next, span);
                self.lower_pattern_bindings(pattern, &item, &Ty::Str, span);
            }
        }
        let _ = self.lower_scoped_block(body);
        if let Some(id) = byte_binding {
            self.ascii_comparison_bytes.remove(&id);
        }
        if !self.terminated {
            self.set_terminator(MirTerminator::Goto { target: next });
        }
        self.switch_to(next);
        self.set_terminator(MirTerminator::Goto { target: header });
        self.switch_to(exit);
    }
}

fn int(value: i64) -> MirOperand {
    MirOperand::ConstInt(value.to_string())
}

fn binary(op: BinaryOp, left: MirOperand, right: MirOperand) -> MirRvalue {
    MirRvalue::Binary { op, left, right }
}

fn string_method(callee: &str, text: MirOperand, offset: MirOperand) -> MirRvalue {
    MirRvalue::Call {
        callee: callee.into(),
        args: [text, offset]
            .into_iter()
            .map(|operand| MirCfgArg {
                operand,
                pass_by_mut: false,
            })
            .collect(),
    }
}
