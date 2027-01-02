//! The source positions of a function's numeric traps (`E3020`, `E3021`, `E3024`, `E3025`) in
//! native objects.
//!
//! A trap call names its site by a number within the function. The lines and columns are in a
//! data object beside the code, so an edit that only moves lines leaves the code as it was and
//! the function cache reuses it (DESIGN-CG-007).

use avocet_mir::BodySource;
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::{
    ExternalName, Function, Inst, InstBuilder, InstructionData, MemFlags, Opcode, Type,
    UserExternalName, Value, ValueDef, types,
};
use cranelift_module::{DataDescription, Module};

use crate::runtime::TrapTable;
use crate::runtime_abi::RtFuncs;

/// Where a JIT-compiled `$call_site`-bearing function reads its hidden `$call_site` value.
#[derive(Clone, Copy, Debug)]
pub(crate) enum JitCallSiteSource {
    /// Entry-block parameter index of `$call_site` in a synchronous function.
    Param(usize),
    /// Byte offset of `$call_site` inside the coroutine frame (`entry_param[0]`) of an async poll.
    AsyncFrameOffset(i32),
}

/// Rewrites every JIT `avocet_rt_trap(operand)` call inside a `$call_site`-bearing function to
/// `avocet_rt_trap_at(operand, $call_site)`. Functions without `$call_site` (or without traps)
/// are left untouched so user-only CLIF is unchanged and hot paths gain no instructions.
pub(crate) fn attach_jit_call_site_traps<M: Module>(
    module: &mut M,
    func: &mut Function,
    source: Option<JitCallSiteSource>,
    rt_funcs: &RtFuncs,
) -> Result<(), String> {
    let Some(source) = source else {
        return Ok(());
    };
    let calls = all_trap_calls(func, rt_funcs);
    if calls.is_empty() {
        return Ok(());
    }
    let trap_at = rt_funcs
        .trap_at
        .ok_or("JIT call-site traps require avocet_rt_trap_at")?;
    let trap_at = module.declare_func_in_func(trap_at, func);
    let entry = func
        .layout
        .entry_block()
        .ok_or("function has no entry block")?;
    match source {
        JitCallSiteSource::Param(param_idx) => {
            let site = func.dfg.block_params(entry)[param_idx];
            for (call, operand) in calls {
                let pos = FuncCursor::new(func).at_inst(call);
                pos.func.dfg.replace(call).call(trap_at, &[operand, site]);
            }
        }
        JitCallSiteSource::AsyncFrameOffset(offset) => {
            let frame = func.dfg.block_params(entry)[0];
            for (call, operand) in calls {
                let mut pos = FuncCursor::new(func).at_inst(call);
                let site = pos.ins().load(types::I64, MemFlags::new(), frame, offset);
                pos.func.dfg.replace(call).call(trap_at, &[operand, site]);
            }
        }
    }
    Ok(())
}

/// Every call to `rt_funcs.trap` in `func`, with its single trap-operand argument.
fn all_trap_calls(func: &Function, rt_funcs: &RtFuncs) -> Vec<(Inst, Value)> {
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
            Some((inst, operand))
        })
        .collect()
}

/// Emits the read-only `TrapSite` table and source file-name blob for `source`, and rewrites
/// every AOT `avocet_aot_trap` and `avocet_trap_list_bounds` call in a `$call_site`-bearing
/// function to pass the hidden `$call_site` identifier.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attach_aot_call_site_traps<M: Module>(
    module: &mut M,
    func: &mut Function,
    call_site: Option<JitCallSiteSource>,
    rt_funcs: &RtFuncs,
    traps: &TrapTable,
    source: &BodySource,
    ptr_ty: Type,
) -> Result<(), String> {
    let Some(call_site_src) = call_site else {
        return Ok(());
    };
    let trap_calls = all_trap_calls(func, rt_funcs);
    let bounds_calls = all_list_bounds_calls(func, rt_funcs);
    if trap_calls.is_empty() && bounds_calls.is_empty() {
        return Ok(());
    }

    let sites_gv = if trap_calls.is_empty() {
        None
    } else {
        let mut table = Vec::new();
        for span in traps.all_spans() {
            let (line, col) = span.map_or((0, 0), |span| source.site(span));
            for number in [line, col] {
                let bytes = match module.isa().endianness() {
                    cranelift_codegen::ir::Endianness::Little => number.to_le_bytes(),
                    cranelift_codegen::ir::Endianness::Big => number.to_be_bytes(),
                };
                table.extend_from_slice(&bytes);
            }
        }
        if table.is_empty() {
            None
        } else {
            let mut data = DataDescription::new();
            data.define(table.into_boxed_slice());
            data.set_align(align_of::<avocet_rt::aot::TrapSite>() as u64);
            let id = module
                .declare_anonymous_data(false, false)
                .map_err(|e| format!("failed to declare std trap positions: {e}"))?;
            module
                .define_data(id, &data)
                .map_err(|e| format!("failed to define std trap positions: {e}"))?;
            Some(module.declare_data_in_func(id, func))
        }
    };

    let file_name = source.file_name().unwrap_or("");
    let file_gv = if file_name.is_empty() {
        None
    } else {
        let mut data = DataDescription::new();
        data.define(file_name.as_bytes().to_vec().into_boxed_slice());
        data.set_align(1);
        let id = module
            .declare_anonymous_data(false, false)
            .map_err(|e| format!("failed to declare std trap file name: {e}"))?;
        module
            .define_data(id, &data)
            .map_err(|e| format!("failed to define std trap file name: {e}"))?;
        Some(module.declare_data_in_func(id, func))
    };
    let file_len = file_name.len() as i64;
    let entry = func
        .layout
        .entry_block()
        .ok_or("function has no entry block")?;

    if !trap_calls.is_empty() {
        let trap_fn = rt_funcs
            .trap_with_call_site
            .ok_or("AOT call-site traps require avocet_aot_trap_with_call_site")?;
        let trap_fn = module.declare_func_in_func(trap_fn, func);
        for (call, operand) in trap_calls {
            let mut pos = FuncCursor::new(func).at_inst(call);
            let sites_ptr = match sites_gv {
                Some(gv) => pos.ins().symbol_value(ptr_ty, gv),
                None => pos.ins().iconst(ptr_ty, 0),
            };
            let file_ptr = match file_gv {
                Some(gv) => pos.ins().symbol_value(ptr_ty, gv),
                None => pos.ins().iconst(ptr_ty, 0),
            };
            let file_len_val = pos.ins().iconst(ptr_ty, file_len);
            let raw_site = match call_site_src {
                JitCallSiteSource::Param(param_idx) => pos.func.dfg.block_params(entry)[param_idx],
                JitCallSiteSource::AsyncFrameOffset(offset) => {
                    let frame = pos.func.dfg.block_params(entry)[0];
                    pos.ins().load(types::I64, MemFlags::new(), frame, offset)
                }
            };
            let site32 = pos.ins().ireduce(types::I32, raw_site);
            pos.func.dfg.replace(call).call(
                trap_fn,
                &[operand, sites_ptr, file_ptr, file_len_val, site32],
            );
        }
    }

    if !bounds_calls.is_empty() {
        let bounds_fn = rt_funcs.list_bounds_with_call_site.ok_or(
            "AOT list-bounds call-site traps require avocet_trap_list_bounds_with_call_site",
        )?;
        let bounds_fn = module.declare_func_in_func(bounds_fn, func);
        for (call, [index, len, line, col]) in bounds_calls {
            let mut pos = FuncCursor::new(func).at_inst(call);
            let file_ptr = match file_gv {
                Some(gv) => pos.ins().symbol_value(ptr_ty, gv),
                None => pos.ins().iconst(ptr_ty, 0),
            };
            let file_len_val = pos.ins().iconst(ptr_ty, file_len);
            let raw_site = match call_site_src {
                JitCallSiteSource::Param(param_idx) => pos.func.dfg.block_params(entry)[param_idx],
                JitCallSiteSource::AsyncFrameOffset(offset) => {
                    let frame = pos.func.dfg.block_params(entry)[0];
                    pos.ins().load(types::I64, MemFlags::new(), frame, offset)
                }
            };
            let site32 = pos.ins().ireduce(types::I32, raw_site);
            pos.func.dfg.replace(call).call(
                bounds_fn,
                &[index, len, line, col, file_ptr, file_len_val, site32],
            );
        }
    }
    Ok(())
}

/// Every call to `rt_funcs.list_bounds` in `func`, with its `[index, len, line, col]` arguments.
fn all_list_bounds_calls(func: &Function, rt_funcs: &RtFuncs) -> Vec<(Inst, [Value; 4])> {
    let bounds = UserExternalName::new(0, rt_funcs.list_bounds.as_u32());
    let is_bounds = |name: &ExternalName| match name {
        ExternalName::User(name) => func.params.user_named_funcs()[*name] == bounds,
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
            if !is_bounds(&func.dfg.ext_funcs[func_ref].name) {
                return None;
            }
            let args = func.dfg.inst_args(inst);
            if args.len() != 4 {
                return None;
            }
            Some((inst, [args[0], args[1], args[2], args[3]]))
        })
        .collect()
}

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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashMap, HashSet};

    use avocet_diag::SourceFile;
    use cranelift_codegen::ir::{AbiParam, ExternalName, InstructionData, Opcode};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::FunctionBuilderContext;
    use cranelift_jit::{JITBuilder, JITModule};
    use cranelift_module::{Linkage, Module};

    use super::*;
    use crate::cfg::compile_native_cfg_body;
    use crate::meta::ProgramMeta;
    use crate::prepare::prepare_program;
    use crate::runtime::TrapTable;
    use crate::runtime_abi::declare_runtime_funcs;
    use crate::strings::{StringPool, StringSource};
    use crate::support::ownership::MapDescriptorCache;
    use crate::value_ops::clif_val_ty;

    fn lower_for_jit(file: &str, module_name: &str, text: &str) -> avocet_mir::MirProgram {
        let source = SourceFile::new(file, text);
        let parsed = avocet_parser::parse(&source);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = avocet_hir::lower_and_check(&source, &parsed.program);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let mir = avocet_mir::lower_and_check_for_codegen(&source, &hir.program);
        assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
        let mut program = mir.program;
        avocet_mir::call_site::propagate(&mut program, module_name, &BTreeSet::new());
        prepare_program(&program)
    }

    fn compile_jit_clif(
        mir: &avocet_mir::MirProgram,
        fn_name: &str,
        polling: bool,
    ) -> (cranelift_codegen::ir::Function, RtFuncs) {
        let mut flags = settings::builder();
        flags.set("use_colocated_libcalls", "false").unwrap();
        flags.set("is_pic", "false").unwrap();
        flags.set("opt_level", "speed").unwrap();
        let isa = cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap();
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let mut module = JITModule::new(builder);
        let ptr_ty = module.target_config().pointer_type();
        let rt_funcs = declare_runtime_funcs(&mut module, false, false, false).unwrap();

        let mut fn_ids = Vec::with_capacity(mir.functions.len());
        let mut target_idx = None;
        for (idx, f) in mir.functions.iter().enumerate() {
            if !f.sig.generic_params.is_empty() {
                fn_ids.push(None);
                continue;
            }
            let mut sig = module.make_signature();
            for p in &f.sig.params {
                sig.params.push(AbiParam::new(if p.is_mut {
                    ptr_ty
                } else {
                    clif_val_ty(&p.ty)
                }));
            }
            sig.returns
                .push(AbiParam::new(clif_val_ty(&f.sig.return_type)));
            let id = module
                .declare_function(&format!("fn_{idx}_{}", f.sig.name), Linkage::Local, &sig)
                .unwrap();
            if f.sig.name == fn_name {
                target_idx = Some(idx);
            }
            fn_ids.push(Some(id));
        }

        let target_idx = target_idx.expect("target function");
        let target_fn = &mir.functions[target_idx];
        let func_id = if polling {
            let mut poll_sig = module.make_signature();
            poll_sig.params.push(AbiParam::new(ptr_ty));
            poll_sig.returns.push(AbiParam::new(types::I64));
            module.declare_anonymous_function(&poll_sig).unwrap()
        } else {
            fn_ids[target_idx].unwrap()
        };

        let mut meta = ProgramMeta {
            gpu_sites: HashMap::new(),
            structs: &mir.structs,
            struct_by_name: HashMap::new(),
            enums: &mir.enums,
            enum_by_name: HashMap::new(),
            methods: HashMap::new(),
            imported_fns: std::borrow::Cow::Owned(HashMap::new()),
            fn_ids,
            foreign_fns: Default::default(),
            owned_cfg_fns: HashSet::new(),
            cfg_callees: HashMap::new(),
            owned_params: Vec::new(),
            owned_method_params: HashMap::new(),
            imported_native: std::borrow::Cow::Owned(HashMap::new()),
            owned_imports: &mir.owned_imports,
            call_site_callees: HashSet::new(),
            release_planner: avocet_mir::ReleasePlanner::from_defs(&mir.structs, &mir.enums),
        };
        meta.select_owned_cfg(&mir.functions, &mir.impls);
        meta.set_call_site_callees(mir);

        let mut traps = TrapTable::default();
        let mut string_pool = StringPool::default();
        let mut map_descriptors = MapDescriptorCache::default();
        let mut builder_ctx = FunctionBuilderContext::new();
        let mut ctx = module.make_context();
        compile_native_cfg_body(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            func_id,
            &target_fn.cfg,
            Some(&target_fn.body),
            Some(target_fn),
            &meta,
            &rt_funcs,
            &mut traps,
            StringSource::Jit(&mut string_pool),
            &mut map_descriptors,
            ptr_ty,
            polling,
        )
        .unwrap();
        (ctx.func, rt_funcs)
    }

    fn callee_ids_in_blocks(
        func: &Function,
        cold_only: Option<bool>,
    ) -> Vec<cranelift_module::FuncId> {
        let mut ids = Vec::new();
        for block in func.layout.blocks() {
            let is_cold = func.layout.is_cold(block);
            if let Some(want_cold) = cold_only
                && is_cold != want_cold
            {
                continue;
            }
            for inst in func.layout.block_insts(block) {
                if let InstructionData::Call {
                    opcode: Opcode::Call,
                    func_ref,
                    ..
                } = func.dfg.insts[inst]
                    && let ExternalName::User(name) = func.dfg.ext_funcs[func_ref].name
                {
                    let user = &func.params.user_named_funcs()[name];
                    ids.push(cranelift_module::FuncId::from_u32(user.index));
                }
            }
        }
        ids
    }

    #[test]
    fn user_only_program_clif_is_unchanged_without_call_site() {
        let mir = lower_for_jit(
            "user.avo",
            "user",
            "pub fn add_checked(x: i64, y: i64) -> i64\n    requires x >= 0\n{\n    return x + y\n}\n",
        );
        let (func, rt) = compile_jit_clif(&mir, "add_checked", false);
        assert_eq!(func.signature.params.len(), 2);

        let all_callees = callee_ids_in_blocks(&func, None);
        let trap_at = rt.trap_at.unwrap();
        assert!(
            !all_callees.contains(&trap_at),
            "user-only function must not call avocet_rt_trap_at:\n{}",
            func.display()
        );
        assert!(
            !func
                .dfg
                .ext_funcs
                .values()
                .any(|ext| matches!(ext.name, ExternalName::User(n) if func.params.user_named_funcs()[n].index == trap_at.as_u32())),
            "user-only function must not even declare avocet_rt_trap_at:\n{}",
            func.display()
        );
        assert!(
            all_callees.contains(&rt.trap),
            "user-only function must keep legacy avocet_rt_trap:\n{}",
            func.display()
        );
    }

    #[test]
    fn std_call_site_body_hot_path_adds_no_lookup_alloc_or_rc() {
        let mir = lower_for_jit(
            "stdlib/std/example.avo",
            "std.example",
            "pub fn checked_add(x: i64, y: i64) -> i64\n    requires x >= 0\n{\n    return x + y\n}\n",
        );
        let (func, rt) = compile_jit_clif(&mir, "checked_add", false);
        assert_eq!(
            func.signature.params.len(),
            3,
            "hidden $call_site parameter must be appended"
        );

        let trap_at = rt.trap_at.unwrap();
        let all_callees = callee_ids_in_blocks(&func, None);
        let hot_callees = callee_ids_in_blocks(&func, Some(false));
        let cold_callees = callee_ids_in_blocks(&func, Some(true));

        assert!(
            !all_callees.contains(&rt.trap),
            "std body with $call_site must not call legacy avocet_rt_trap:\n{}",
            func.display()
        );
        assert!(
            cold_callees.contains(&trap_at),
            "std body cold trap blocks must call avocet_rt_trap_at:\n{}",
            func.display()
        );
        for forbidden in [
            trap_at,
            rt.trap,
            rt.set_call_site,
            rt.alloc,
            rt.dup,
            rt.drop,
            rt.str_drop,
            rt.list_drop,
        ] {
            assert!(
                !hot_callees.contains(&forbidden),
                "hot path must not call {forbidden:?}:\n{}",
                func.display()
            );
        }
    }

    #[test]
    fn async_std_body_loads_call_site_from_frame_only_in_cold_trap_blocks() {
        let mir = lower_for_jit(
            "stdlib/std/example.avo",
            "std.example",
            "pub async fn bump(x: i64) -> i64 {\n    task.sleep_ms(1)\n    return x + 1\n}\n",
        );
        let (func, rt) = compile_jit_clif(&mir, "bump", true);
        let trap_at = rt.trap_at.unwrap();
        let all_callees = callee_ids_in_blocks(&func, None);
        let hot_callees = callee_ids_in_blocks(&func, Some(false));
        let cold_callees = callee_ids_in_blocks(&func, Some(true));

        assert!(!all_callees.contains(&rt.trap), "{}", func.display());
        assert!(cold_callees.contains(&trap_at), "{}", func.display());
        assert!(!hot_callees.contains(&trap_at), "{}", func.display());
        assert!(
            !hot_callees.contains(&rt.set_call_site),
            "{}",
            func.display()
        );
    }

    fn compile_aot_clif(
        mir: &avocet_mir::MirProgram,
        fn_name: &str,
        polling: bool,
    ) -> (cranelift_codegen::ir::Function, RtFuncs) {
        let mut flags = settings::builder();
        flags.set("use_colocated_libcalls", "false").unwrap();
        flags.set("is_pic", "true").unwrap();
        flags.set("opt_level", "speed").unwrap();
        let isa = cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap();
        let builder = cranelift_object::ObjectBuilder::new(
            isa,
            "clif_test",
            cranelift_module::default_libcall_names(),
        )
        .unwrap();
        let mut module = cranelift_object::ObjectModule::new(builder);
        let ptr_ty = module.target_config().pointer_type();
        let rt_funcs = declare_runtime_funcs(&mut module, true, false, false).unwrap();

        let mut fn_ids = Vec::with_capacity(mir.functions.len());
        let mut target_idx = None;
        for (idx, f) in mir.functions.iter().enumerate() {
            if !f.sig.generic_params.is_empty() {
                fn_ids.push(None);
                continue;
            }
            let mut sig = module.make_signature();
            for p in &f.sig.params {
                sig.params.push(AbiParam::new(if p.is_mut {
                    ptr_ty
                } else {
                    clif_val_ty(&p.ty)
                }));
            }
            sig.returns
                .push(AbiParam::new(clif_val_ty(&f.sig.return_type)));
            let id = module
                .declare_function(&format!("fn_{idx}_{}", f.sig.name), Linkage::Local, &sig)
                .unwrap();
            if f.sig.name == fn_name {
                target_idx = Some(idx);
            }
            fn_ids.push(Some(id));
        }

        let target_idx = target_idx.expect("target function");
        let target_fn = &mir.functions[target_idx];
        let func_id = if polling {
            let mut poll_sig = module.make_signature();
            poll_sig.params.push(AbiParam::new(ptr_ty));
            poll_sig.returns.push(AbiParam::new(types::I64));
            module.declare_anonymous_function(&poll_sig).unwrap()
        } else {
            fn_ids[target_idx].unwrap()
        };

        let mut meta = ProgramMeta {
            gpu_sites: HashMap::new(),
            structs: &mir.structs,
            struct_by_name: HashMap::new(),
            enums: &mir.enums,
            enum_by_name: HashMap::new(),
            methods: HashMap::new(),
            imported_fns: std::borrow::Cow::Owned(HashMap::new()),
            fn_ids,
            foreign_fns: Default::default(),
            owned_cfg_fns: HashSet::new(),
            cfg_callees: HashMap::new(),
            owned_params: Vec::new(),
            owned_method_params: HashMap::new(),
            imported_native: std::borrow::Cow::Owned(HashMap::new()),
            owned_imports: &mir.owned_imports,
            call_site_callees: HashSet::new(),
            release_planner: avocet_mir::ReleasePlanner::from_defs(&mir.structs, &mir.enums),
        };
        meta.select_owned_cfg(&mir.functions, &mir.impls);
        meta.set_call_site_callees(mir);

        let mut traps = TrapTable::default();
        let string_ids = HashMap::new();
        let mut map_descriptors = MapDescriptorCache::default();
        let mut builder_ctx = FunctionBuilderContext::new();
        let mut ctx = module.make_context();
        compile_native_cfg_body(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            func_id,
            &target_fn.cfg,
            Some(&target_fn.body),
            Some(target_fn),
            &meta,
            &rt_funcs,
            &mut traps,
            StringSource::Aot(&string_ids),
            &mut map_descriptors,
            ptr_ty,
            polling,
        )
        .unwrap();
        (ctx.func, rt_funcs)
    }

    #[test]
    fn aot_user_only_program_clif_is_unchanged_without_call_site() {
        let mir = lower_for_jit(
            "user.avo",
            "user",
            "pub fn add_checked(x: i64, y: i64) -> i64\n    requires x >= 0\n{\n    return x + y\n}\n",
        );
        let (func, rt) = compile_aot_clif(&mir, "add_checked", false);
        assert_eq!(func.signature.params.len(), 2);
        let trap_cs = rt.trap_with_call_site.unwrap();
        let bounds_cs = rt.list_bounds_with_call_site.unwrap();
        for forbidden in [trap_cs, bounds_cs] {
            assert!(
                !func.dfg.ext_funcs.values().any(|ext| {
                    matches!(ext.name, ExternalName::User(n) if func.params.user_named_funcs()[n].index == forbidden.as_u32())
                }),
                "user-only AOT function must not declare {forbidden:?}:\n{}",
                func.display()
            );
        }
    }

    #[test]
    fn aot_std_call_site_body_rewrites_all_traps_without_hot_path_overhead() {
        let mir = lower_for_jit(
            "stdlib/std/example.avo",
            "std.example",
            "pub fn pick_and_add(xs: [i64], idx: i64, y: i64) -> i64\n    requires idx >= 0\n    ensures result >= 0\n{\n    return xs[idx] + y\n}\n",
        );
        let (func, rt) = compile_aot_clif(&mir, "pick_and_add", false);
        assert_eq!(func.signature.params.len(), 4);

        let trap_cs = rt.trap_with_call_site.unwrap();
        let bounds_cs = rt.list_bounds_with_call_site.unwrap();
        let all_callees = callee_ids_in_blocks(&func, None);
        let hot_callees = callee_ids_in_blocks(&func, Some(false));
        let cold_callees = callee_ids_in_blocks(&func, Some(true));

        assert!(!all_callees.contains(&rt.trap), "{}", func.display());
        assert!(
            !all_callees.contains(&rt.trap_in.unwrap()),
            "{}",
            func.display()
        );
        assert!(!all_callees.contains(&rt.list_bounds), "{}", func.display());
        assert!(cold_callees.contains(&trap_cs), "{}", func.display());
        assert!(cold_callees.contains(&bounds_cs), "{}", func.display());
        for forbidden in [
            trap_cs,
            bounds_cs,
            rt.trap,
            rt.list_bounds,
            rt.alloc,
            rt.dup,
            rt.drop,
            rt.str_drop,
            rt.list_drop,
        ] {
            assert!(
                !hot_callees.contains(&forbidden),
                "AOT hot path must not call {forbidden:?}:\n{}",
                func.display()
            );
        }
    }

    #[test]
    fn aot_async_std_body_loads_call_site_from_frame_only_in_cold_trap_blocks() {
        let mir = lower_for_jit(
            "stdlib/std/example.avo",
            "std.example",
            "pub async fn bump(x: i64) -> i64 {\n    task.sleep_ms(1)\n    return x + 1\n}\n",
        );
        let (func, rt) = compile_aot_clif(&mir, "bump", true);
        let trap_cs = rt.trap_with_call_site.unwrap();
        let all_callees = callee_ids_in_blocks(&func, None);
        let hot_callees = callee_ids_in_blocks(&func, Some(false));
        let cold_callees = callee_ids_in_blocks(&func, Some(true));

        assert!(!all_callees.contains(&rt.trap), "{}", func.display());
        assert!(
            !all_callees.contains(&rt.trap_in.unwrap()),
            "{}",
            func.display()
        );
        assert!(cold_callees.contains(&trap_cs), "{}", func.display());
        assert!(!hot_callees.contains(&trap_cs), "{}", func.display());
    }
}
