//! The source positions of a function's numeric traps (`E3020`, `E3021`, `E3024`, `E3025`) in
//! native objects.
//!
//! A trap call names its site by a number within the function. The lines and columns are in a
//! data object beside the code, so an edit that only moves lines leaves the code as it was and
//! the function cache reuses it (DESIGN-CG-007).

use avocet_mir::BodySource;
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::{
    ExternalName, Function, Inst, InstBuilder, InstructionData, Opcode, Type, UserExternalName,
    Value, ValueDef,
};
use cranelift_module::{DataDescription, Module};

use crate::runtime::TrapTable;
use crate::runtime_abi::RtFuncs;

/// Passes the positions of `traps` to the numeric trap calls of `func`, a body of `source`.
pub(crate) fn attach_trap_sites<M: Module>(
    module: &mut M,
    func: &mut Function,
    rt_funcs: &RtFuncs,
    traps: &TrapTable,
    source: &BodySource,
    ptr_ty: Type,
) -> Result<(), String> {
    let calls = numeric_trap_calls(func, rt_funcs, traps);
    if calls.is_empty() {
        return Ok(());
    }
    let mut table = Vec::new();
    for span in traps.numeric_spans() {
        let (line, col) = span.map_or((0, 0), |span| source.site(span));
        for number in [line, col] {
            let bytes = match module.isa().endianness() {
                cranelift_codegen::ir::Endianness::Little => number.to_le_bytes(),
                cranelift_codegen::ir::Endianness::Big => number.to_be_bytes(),
            };
            table.extend_from_slice(&bytes);
        }
    }
    let mut data = DataDescription::new();
    data.define(table.into_boxed_slice());
    data.set_align(align_of::<avocet_rt::aot::TrapSite>() as u64);
    let id = module
        .declare_anonymous_data(false, false)
        .map_err(|e| format!("failed to declare trap positions: {e}"))?;
    module
        .define_data(id, &data)
        .map_err(|e| format!("failed to define trap positions: {e}"))?;

    let sites = module.declare_data_in_func(id, func);
    let trap_in = rt_funcs
        .trap_in
        .ok_or("trap positions need a native object")?;
    let trap_in = module.declare_func_in_func(trap_in, func);
    for (call, operand) in calls {
        let mut pos = FuncCursor::new(func).at_inst(call);
        let sites = pos.ins().symbol_value(ptr_ty, sites);
        pos.func.dfg.replace(call).call(trap_in, &[operand, sites]);
    }
    Ok(())
}

/// The calls of the trap function whose constant operand names a numeric trap, and the operand.
fn numeric_trap_calls(
    func: &Function,
    rt_funcs: &RtFuncs,
    traps: &TrapTable,
) -> Vec<(Inst, Value)> {
    let trap = UserExternalName::new(0, rt_funcs.trap.as_u32());
    let is_trap = |name: &ExternalName| match name {
        ExternalName::User(name) => func.params.user_named_funcs()[*name] == trap,
        _ => false,
    };
    func.layout
        .blocks()
        .flat_map(|block| func.layout.block_insts(block))
        .filter_map(|inst| {
            let InstructionData::Call {
                opcode: Opcode::Call,
                func_ref,
                ..
            } = func.dfg.insts[inst]
            else {
                return None;
            };
            if !is_trap(&func.dfg.ext_funcs[func_ref].name) {
                return None;
            }
            let operand = func.dfg.inst_args(inst)[0];
            let ValueDef::Result(def, _) = func.dfg.value_def(func.dfg.resolve_aliases(operand))
            else {
                return None;
            };
            let InstructionData::UnaryImm {
                opcode: Opcode::Iconst,
                imm,
            } = func.dfg.insts[def]
            else {
                return None;
            };
            traps
                .is_numeric_operand(imm.bits())
                .then_some((inst, operand))
        })
        .collect()
}
