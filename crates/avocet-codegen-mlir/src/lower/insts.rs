//! Instruction lowering for MIR → `avocet` MLIR lowering.

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_mir::{MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue};
use avocet_parser::{AssignOp, BinaryOp};

use super::layout::int_signed;
use super::slots::{EntryFrame, place_root_slot};
use super::{Displaced, FnLowerer, ty_to_mlir};
use crate::dialect::{MlirAttr, MlirOp, MlirType};
use crate::trap_site::set_trap_sites;

impl FnLowerer<'_> {
    /// Lowers one MIR instruction. `async_sleep_state` numbers the suspension points of the
    /// whole function.
    pub(super) fn lower_inst(
        &mut self,
        cfg: &MirCfgBody,
        inst: &MirInst,
        entry_frame: &EntryFrame,
        async_sleep_state: &mut i64,
        ops: &mut Vec<MlirOp>,
    ) {
        let first = ops.len();
        self.lower_inst_ops(cfg, inst, entry_frame, async_sleep_state, ops);
        if let MirInst::Assign { span, .. }
        | MirInst::CompoundAssign { span, .. }
        | MirInst::Eval { span, .. } = inst
        {
            set_trap_sites(&mut ops[first..], || cfg.source.site(*span));
        }
    }

    fn lower_inst_ops(
        &mut self,
        cfg: &MirCfgBody,
        inst: &MirInst,
        entry_frame: &EntryFrame,
        async_sleep_state: &mut i64,
        ops: &mut Vec<MlirOp>,
    ) {
        match inst {
            MirInst::StorageLive { .. } | MirInst::StorageDead { .. } => {}
            MirInst::Assign {
                place,
                rvalue,
                span,
            } => {
                self.lower_assign(cfg, place, rvalue, *span, ops);
            }
            MirInst::CompoundAssign {
                place,
                op,
                operand,
                place_ty,
                operand_ty,
                ..
            } => {
                self.lower_compound_assign(place, *op, operand, (place_ty, operand_ty), ops);
            }
            MirInst::ListMove {
                dst,
                dst_index,
                src,
                src_index,
                site,
                in_bounds,
                span: _,
            } => {
                let (dst_v, dst_ty) = self.lower_place_read(dst, ops);
                let (dst_index_v, dst_index_ty) = self.lower_operand(dst_index, ops);
                let (src_v, src_ty) = self.lower_place_read(src, ops);
                let (src_index_v, src_index_ty) = self.lower_operand(src_index, ops);
                let elem_ty = match self.place_avo_ty(dst) {
                    Some(Ty::List(elem)) => *elem,
                    _ => Ty::Error,
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.list_move".to_string(),
                    result: None,
                    operands: vec![
                        (dst_v, dst_ty),
                        (dst_index_v, dst_index_ty),
                        (src_v, src_ty),
                        (src_index_v, src_index_ty),
                    ],
                    attrs: vec![
                        ("elem_size".to_string(), MlirAttr::Int(8)),
                        ("line".to_string(), MlirAttr::Int(site.0 as i64)),
                        ("col".to_string(), MlirAttr::Int(site.1 as i64)),
                        ("in_bounds".to_string(), MlirAttr::Bool(*in_bounds)),
                        ("elem_ty".to_string(), MlirAttr::Str(elem_ty.to_string())),
                    ],
                });
            }
            MirInst::ContractCheck {
                kind,
                condition,
                operand,
                target,
                site,
                span,
                ..
            } => {
                let pos = cfg.source.site(site.unwrap_or(*span));
                let pos = (pos.0 != 0).then_some(pos);
                self.lower_contract_check(
                    kind,
                    condition,
                    operand.as_ref(),
                    target.as_deref(),
                    pos,
                    ops,
                );
            }
            MirInst::DeferCleanup {
                scope_depth,
                defer_index,
                summary,
                ..
            } => {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.defer_cleanup".to_string(),
                    result: None,
                    operands: Vec::new(),
                    attrs: vec![
                        (
                            "scope_depth".to_string(),
                            MlirAttr::Int(*scope_depth as i64),
                        ),
                        (
                            "defer_index".to_string(),
                            MlirAttr::Int(*defer_index as i64),
                        ),
                        ("summary".to_string(), MlirAttr::Str(summary.clone())),
                    ],
                });
            }
            MirInst::Eval { rvalue, span } => {
                if entry_frame.async_poll_frame
                    && let MirRvalue::Call { callee, args } = rvalue
                    && callee == "task.sleep_ms"
                    && let [delay] = args.as_slice()
                {
                    *async_sleep_state += 1;
                    let (d, dty) = self.lower_operand(&delay.operand, ops);
                    let d = self.coerce_type(d, &dty, &MlirType::I64, ops);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.task_sleep_ms".to_string(),
                        result: None,
                        operands: vec![(d, MlirType::I64)],
                        attrs: vec![("state".to_string(), MlirAttr::Int(*async_sleep_state))],
                    });
                    return;
                }
                let _ = self.lower_rvalue(rvalue, None, None, *span, ops);
            }
            MirInst::Dup { place, ty } => {
                let (v, mty) = self.lower_place_read(place, ops);
                ops.push(MlirOp::AvocetDup {
                    value: v,
                    ty: mty,
                    avocet_ty: ty.to_string(),
                });
            }
            MirInst::Drop { place, ty } => {
                if self.map_cursor(place).is_some() || self.native_par.omit_drop(place) {
                    return;
                }
                let (v, mty) = self.lower_place_read(place, ops);
                self.emit_value_drop(v, mty, ty, ops);
            }
            // MVS copy-on-write: `avocet.make_unique` yields the object itself when it is
            // unique, or a copy holding its own references to the heap children, which the
            // place then holds.
            MirInst::MakeUnique { place, ty } => {
                let (v, mty) = self.lower_place_read(place, ops);
                let attrs = self.make_unique_attrs(ty);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.make_unique".to_string(),
                    result: Some((res.clone(), mty.clone())),
                    operands: vec![(v, mty.clone())],
                    attrs,
                });
                self.write_place_with(place, res, mty, Displaced::Kept, ops);
            }
            MirInst::PromoteAtomic {
                place, promote_fn, ..
            } => {
                self.lower_promote_atomic(place, promote_fn, ops);
            }
            // RFC-0004 rule 1: `avocet.ffi_pin` / `avocet.ffi_unpin` lower to
            // `avocet_pin_enter` / `avocet_pin_exit` runtime calls around the foreign call.
            MirInst::FfiPin { place, callee, .. } | MirInst::FfiUnpin { place, callee, .. } => {
                let op_name = if matches!(inst, MirInst::FfiPin { .. }) {
                    "avocet.ffi_pin"
                } else {
                    "avocet.ffi_unpin"
                };
                let (v, mty) = self.lower_place_read(place, ops);
                ops.push(MlirOp::AvocetGeneric {
                    op_name: op_name.to_string(),
                    result: None,
                    operands: vec![(v, mty)],
                    attrs: vec![("callee".to_string(), MlirAttr::Str(callee.clone()))],
                });
            }
        }
    }

    /// Lowers `place = rvalue` and releases the value it displaces.
    fn lower_assign(
        &mut self,
        cfg: &MirCfgBody,
        place: &MirPlace,
        rvalue: &MirRvalue,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) {
        if let Some(cursor) = self.map_cursor(place)
            && let MirRvalue::Call { callee, args } = rvalue
            && callee == ".__map_for_keys"
        {
            let map = self.lower_operand(&args[0].operand, ops);
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.map_iter_begin".into(),
                result: None,
                operands: vec![map, (cursor, MlirType::AvocetPtr)],
                attrs: Vec::new(),
            });
            return;
        }
        if matches!(rvalue, MirRvalue::Lambda { .. }) && self.native_par.is_lambda(place) {
            return;
        }
        if self.lower_native_par_producer(place, rvalue, span, ops) {
            return;
        }
        let expected_avo = self.place_avo_ty(place);
        let expected = match place {
            MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => {
                place_root_slot(place).map(|k| self.slot_ty(k))
            }
            MirPlace::Field { .. } | MirPlace::Index { .. } => {
                expected_avo.as_ref().map(ty_to_mlir)
            }
        };
        let (val, val_ty) =
            self.lower_rvalue(rvalue, expected.as_ref(), expected_avo.as_ref(), span, ops);
        self.write_place_with(place, val, val_ty, Displaced::Release, ops);
        if (self.native_release || self.wasm)
            && let MirRvalue::DropReuse { place: old, .. } = rvalue
        {
            self.release_reused_fields(cfg, place, old, ops);
        }
    }

    /// Lowers `place op= operand`: a checked shift, a WASM narrow integer operation, or a common
    /// binary operation, each with its own overflow check.
    fn lower_compound_assign(
        &mut self,
        place: &MirPlace,
        op: AssignOp,
        operand: &MirOperand,
        (place_ty, operand_ty): (&Ty, &Ty),
        ops: &mut Vec<MlirOp>,
    ) {
        let (cur_v, cur_ty) = self.lower_place_read(place, ops);
        let (rhs_v, rhs_ty) = self.lower_operand(operand, ops);
        if (self.native_release || self.wasm)
            && matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign)
        {
            let (result, result_ty) = self.lower_checked_shift(
                op == AssignOp::ShlAssign,
                (cur_v, cur_ty.clone()),
                (rhs_v, rhs_ty),
                (place_ty, operand_ty),
                cur_ty,
                ops,
            );
            self.write_place(place, result, result_ty, ops);
            return;
        }
        let bin_op = match op {
            AssignOp::AddAssign => BinaryOp::Add,
            AssignOp::SubAssign => BinaryOp::Sub,
            AssignOp::MulAssign => BinaryOp::Mul,
            AssignOp::DivAssign => BinaryOp::Div,
            AssignOp::ModAssign => BinaryOp::Mod,
            AssignOp::BitAndAssign => BinaryOp::BitAnd,
            AssignOp::BitXorAssign => BinaryOp::BitXor,
            AssignOp::BitOrAssign => BinaryOp::BitOr,
            AssignOp::ShlAssign => BinaryOp::Shl,
            AssignOp::ShrAssign => BinaryOp::Shr,
            AssignOp::Assign => {
                self.write_place_with(place, rhs_v, rhs_ty, Displaced::Release, ops);
                return;
            }
        };
        let signs = [
            self.place_avo_ty(place).and_then(|ty| int_signed(&ty)),
            self.operand_signed(operand),
        ];
        if self.wasm
            && let Some(target) = self
                .place_avo_ty(place)
                .filter(|ty| ty.narrow_int_range().is_some())
        {
            let (value, ty) = self.lower_wasm_narrow_binop(
                bin_op,
                (cur_v, cur_ty),
                (rhs_v, rhs_ty),
                &target,
                ops,
            );
            self.write_place(place, value, ty, ops);
            return;
        }
        let (mut next_v, next_ty) =
            self.lower_binop(bin_op, (cur_v, cur_ty), (rhs_v, rhs_ty), signs, ops);
        // A narrow field keeps its declared type, so the backend checks the
        // result's range (E3021), as Cranelift's native path does (Week 97).
        if self.native_release
            && next_ty == MlirType::I64
            && let Some(field_ty) = self.place_avo_ty(place)
            && field_ty.narrow_int_range().is_some()
        {
            let checked = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.numeric_convert".to_string(),
                result: Some((checked.clone(), MlirType::I64)),
                operands: vec![(next_v, MlirType::I64)],
                attrs: vec![
                    ("target".into(), MlirAttr::Type(ty_to_mlir(&field_ty))),
                    (
                        "unsigned".into(),
                        MlirAttr::Bool(matches!(field_ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64)),
                    ),
                ],
            });
            next_v = checked;
        }
        self.write_place_with(place, next_v, next_ty, Displaced::Release, ops);
    }

    /// Lowers `promote_atomic`: natively, with the table of the captured type.
    fn lower_promote_atomic(&mut self, place: &MirPlace, promote_fn: &str, ops: &mut Vec<MlirOp>) {
        let (v, mty) = self.lower_place_read(place, ops);
        let table = if self.native_release
            && let Some(avo_ty) = self.place_avo_ty(place)
            && let Ok(plan) =
                avocet_mir::ReleasePlanner::new(self.value_layouts, self.enum_defs.values())
                    .plan(&avo_ty)
            && let Ok(words) = avocet_mir::capture_table(&plan)
            && words.len() > 1
        {
            words
        } else {
            Vec::new()
        };
        ops.push(MlirOp::AvocetPromoteAtomic {
            value: v,
            ty: mty,
            promote_fn: promote_fn.to_string(),
            table,
        });
    }
}
