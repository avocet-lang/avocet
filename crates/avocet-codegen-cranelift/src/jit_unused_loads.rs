//! Removes loads from the function's own stack slots whose value nothing uses.
//!
//! Runtime functions return values through out slots, and the translator loads the slot after
//! the call even when the program discards the result. Cranelift 0.116 lowers every load, used or
//! not (`has_lowering_side_effect`), so these loads would cost instructions and registers.
//!
//! Calls, stores, status branches and traps always stay. A value that must be released is an
//! argument of its release call, so its load is used and stays too.

use cranelift_codegen::entity::SecondaryMap;
use cranelift_codegen::ir::{Function, Inst, InstructionData, Opcode, Value, ValueDef};

pub(super) fn remove_unused_slot_loads(func: &mut Function) {
    let mut work: Vec<Inst> = func
        .layout
        .blocks()
        .flat_map(|block| func.layout.block_insts(block))
        .collect();
    let mut uses: SecondaryMap<Value, u32> = SecondaryMap::new();
    for &inst in &work {
        for value in func.dfg.inst_values(inst) {
            uses[func.dfg.resolve_aliases(value)] += 1;
        }
    }
    // Removing an instruction can leave the ones that compute its arguments without a use.
    while let Some(inst) = work.pop() {
        let unused = func.dfg.inst_results(inst).iter().all(|&v| uses[v] == 0);
        if !unused || func.layout.inst_block(inst).is_none() || !is_removable(func, inst) {
            continue;
        }
        func.layout.remove_inst(inst);
        for value in func.dfg.inst_values(inst) {
            let value = func.dfg.resolve_aliases(value);
            uses[value] -= 1;
            if let ValueDef::Result(def, _) = func.dfg.value_def(value) {
                work.push(def);
            }
        }
    }
}

/// Whether `inst` does nothing but compute its results.
fn is_removable(func: &Function, inst: Inst) -> bool {
    let op = func.dfg.insts[inst].opcode();
    if op.can_load() {
        return loads_own_slot(func, inst);
    }
    !(op.is_call()
        || op.is_branch()
        || op.is_terminator()
        || op.is_return()
        || op.can_trap()
        || op.can_store()
        || op.other_side_effects())
}

/// Whether `inst` is a plain load that lies inside a stack slot of `func`, so it cannot trap.
fn loads_own_slot(func: &Function, inst: Inst) -> bool {
    let (slot, offset) = match func.dfg.insts[inst] {
        InstructionData::StackLoad {
            opcode: Opcode::StackLoad,
            stack_slot,
            offset,
        } => (stack_slot, i64::from(offset)),
        InstructionData::Load {
            opcode: Opcode::Load,
            arg,
            offset,
            ..
        } => {
            let ValueDef::Result(def, _) = func.dfg.value_def(func.dfg.resolve_aliases(arg)) else {
                return false;
            };
            let InstructionData::StackLoad {
                opcode: Opcode::StackAddr,
                stack_slot,
                offset: base,
            } = func.dfg.insts[def]
            else {
                return false;
            };
            (stack_slot, i64::from(base) + i64::from(offset))
        }
        _ => return false,
    };
    let bytes = i64::from(func.dfg.value_type(func.dfg.first_result(inst)).bytes());
    offset >= 0 && offset + bytes <= i64::from(func.sized_stack_slots[slot].size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::ir::{
        AbiParam, ExtFuncData, ExternalName, FuncRef, InstBuilder, MemFlags, Signature, StackSlot,
        StackSlotData, StackSlotKind, TrapCode, UserFuncName, types,
    };
    use cranelift_codegen::isa::CallConv;
    use cranelift_codegen::{settings, verify_function};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

    /// Builds `fn(ptr) -> i64` around `body`, runs the pass and returns the opcodes left.
    fn opcodes_after(
        body: impl FnOnce(&mut FunctionBuilder<'_>, Value, StackSlot, FuncRef) -> Value,
    ) -> Vec<Opcode> {
        let mut sig = Signature::new(CallConv::SystemV);
        sig.params.push(AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I64));
        let mut func = Function::with_name_signature(UserFuncName::default(), sig.clone());
        let mut ctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut func, &mut ctx);
        let signature = b.import_signature(sig);
        let runtime = b.import_function(ExtFuncData {
            name: ExternalName::testcase("runtime"),
            signature,
            colocated: false,
        });
        let slot =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let param = b.block_params(entry)[0];
        let result = body(&mut b, param, slot, runtime);
        b.ins().return_(&[result]);
        b.seal_all_blocks();
        b.finalize();

        remove_unused_slot_loads(&mut func);
        verify_function(&func, &settings::Flags::new(settings::builder())).unwrap();
        func.layout
            .blocks()
            .flat_map(|block| func.layout.block_insts(block))
            .map(|inst| func.dfg.insts[inst].opcode())
            .collect()
    }

    fn call_with_out(b: &mut FunctionBuilder<'_>, slot: StackSlot, runtime: FuncRef) -> Value {
        let out = b.ins().stack_addr(types::I64, slot, 0);
        let call = b.ins().call(runtime, &[out]);
        b.inst_results(call)[0]
    }

    #[test]
    fn an_unused_result_goes_but_its_call_store_and_status_check_stay() {
        let left = opcodes_after(|b, param, slot, runtime| {
            b.ins().stack_store(param, slot, 0);
            let status = call_with_out(b, slot, runtime);
            b.ins().trapnz(status, TrapCode::unwrap_user(1));
            let low = b.ins().stack_load(types::I64, slot, 0);
            let addr = b.ins().stack_addr(types::I64, slot, 0);
            let high = b.ins().load(types::I32, MemFlags::new(), addr, 8);
            let high = b.ins().sextend(types::I64, high);
            b.ins().iconcat(low, high);
            param
        });
        assert_eq!(
            left,
            [
                Opcode::StackStore,
                Opcode::StackAddr,
                Opcode::Call,
                Opcode::Trapnz,
                Opcode::Return
            ]
        );
    }

    #[test]
    fn a_result_that_a_release_call_or_a_block_parameter_receives_stays() {
        let left = opcodes_after(|b, _, slot, runtime| {
            call_with_out(b, slot, runtime);
            let owned = b.ins().stack_load(types::I64, slot, 0);
            b.ins().call(runtime, &[owned]);
            let passed = b.ins().stack_load(types::I64, slot, 8);
            let next = b.create_block();
            b.append_block_param(next, types::I64);
            b.ins().jump(next, &[passed]);
            b.switch_to_block(next);
            b.block_params(next)[0]
        });
        let loads = left.iter().filter(|&&op| op == Opcode::StackLoad).count();
        assert_eq!(loads, 2, "{left:?}");
    }

    #[test]
    fn a_load_that_may_trap_stays() {
        let left = opcodes_after(|b, param, slot, _| {
            b.ins().load(types::I64, MemFlags::new(), param, 0);
            let addr = b.ins().stack_addr(types::I64, slot, 8);
            b.ins().load(types::I64, MemFlags::new(), addr, 8);
            param
        });
        let loads = left.iter().filter(|&&op| op == Opcode::Load).count();
        assert_eq!(loads, 2, "{left:?}");
    }
}
