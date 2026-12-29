use super::*;

impl CfgFnBuilder<'_> {
    pub(super) fn check_decoded_json(&mut self, value: &MirOperand, ty: &Ty, span: ByteSpan) {
        let Ty::Result { ok, .. } = ty else { return };
        let ctx = self.ctx;
        let def_of = |ty: &Ty| ctx.struct_for_ty(ty);
        let root = MirPlace::ReturnSlot;
        if crate::invariants::nested_records(root, ok, &def_of).is_empty() {
            return;
        }
        let check = self.new_block("json.payload");
        let done = self.new_block("json.payload.done");
        self.set_terminator(MirTerminator::SwitchTry {
            scrutinee: value.clone(),
            ok_bb: check,
            err_bb: done,
        });
        self.switch_to(check);
        let payload = self.assign_temp(
            *ok.clone(),
            MirRvalue::VariantField {
                operand: value.clone(),
                variant: 0,
                index: 0,
            },
            span,
        );
        if let MirOperand::Place(place) = payload {
            for (record, ty, _) in crate::invariants::nested_records(place, ok, &def_of) {
                self.check_record(&ty, &record, None, InvariantPhase::Construct, span);
            }
        }
        self.set_terminator(MirTerminator::Goto { target: done });
        self.switch_to(done);
    }
}
