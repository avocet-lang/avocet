//! Runtime ABI declarations and per-function Cranelift imports shared by JIT and AOT.

use cranelift_codegen::ir::{AbiParam, FuncRef, Type, types};
use cranelift_module::{FuncId, Linkage, Module};

pub(crate) struct RtFuncs {
    pub(crate) set_call_site: FuncId,
    pub(crate) trap: FuncId,
    /// JIT trap helper that receives a `$call_site` identifier directly.
    pub(crate) trap_at: Option<FuncId>,
    /// The trap function that takes a table of positions, in native objects.
    pub(crate) trap_in: Option<FuncId>,
    /// AOT trap function for `$call_site`-bearing `std` bodies (`trap, sites, file_ptr, file_len, call_site`).
    pub(crate) trap_with_call_site: Option<FuncId>,
    /// AOT list bounds trap for `$call_site`-bearing `std` bodies (wired in #446).
    #[allow(dead_code)]
    pub(crate) list_bounds_with_call_site: Option<FuncId>,
    pub(crate) has_trap: FuncId,
    pub(crate) record_shift_context: FuncId,
    pub(crate) record_clamp_context: FuncId,
    pub(crate) record_pool_exhaustion_context: FuncId,
    pub(crate) print_str: Option<FuncId>,
    pub(crate) print_i64: Option<FuncId>,
    pub(crate) print_f64: Option<FuncId>,
    pub(crate) print_bool: Option<FuncId>,
    pub(crate) alloc: FuncId,
    pub(crate) dup: FuncId,
    pub(crate) drop: FuncId,
    pub(crate) str_drop: FuncId,
    pub(crate) list_drop: FuncId,
    pub(crate) list_drop_str: FuncId,
    pub(crate) list_drop_lists: FuncId,
    pub(crate) list_drop_boxed: FuncId,
    pub(crate) list_dup_elems: FuncId,
    pub(crate) list_replace: FuncId,
    pub(crate) drop_deferred: FuncId,
    #[allow(dead_code)]
    pub(crate) enqueue_deferred_child: FuncId,
    pub(crate) drop_reuse: FuncId,
    pub(crate) alloc_at: FuncId,
    pub(crate) promote_atomic: FuncId,
    pub(crate) str_new: FuncId,
    pub(crate) str_len: FuncId,
    pub(crate) map_len: FuncId,
    pub(crate) str_eq: FuncId,
    pub(crate) str_concat: FuncId,
    pub(crate) str_append_owned: FuncId,
    pub(crate) str_from_i64: FuncId,
    pub(crate) str_from_f64: FuncId,
    pub(crate) str_from_bool: FuncId,
    pub(crate) str_contains: FuncId,
    pub(crate) str_starts_with: FuncId,
    pub(crate) list_new: FuncId,
    pub(crate) list_new_layout: FuncId,
    pub(crate) list_push: FuncId,
    pub(crate) list_push_bytes: FuncId,
    pub(crate) list_bounds: FuncId,
    pub(crate) list_len: FuncId,
    pub(crate) list_get: FuncId,
    pub(crate) list_get_bytes: FuncId,
    pub(crate) list_set: FuncId,
    pub(crate) list_set_bytes: FuncId,
    pub(crate) tagged_alloc: FuncId,
    pub(crate) tagged_new1: FuncId,
    pub(crate) tagged_tag: FuncId,
    pub(crate) tagged_field: FuncId,
    pub(crate) par_alloc_list: FuncId,
    pub(crate) par_alloc_list_layout: FuncId,
    pub(crate) gpu_dispatch: Option<FuncId>,
    pub(crate) gpu_scale_add_f64: Option<FuncId>,
    pub(crate) gpu_scale_add_f32: Option<FuncId>,
    pub(crate) gpu_map_affine_f64: Option<FuncId>,
    pub(crate) par_scale_add_f64: FuncId,
    pub(crate) par_scale_add_f32: FuncId,
    pub(crate) par_map_affine_f64: FuncId,
    pub(crate) par_zip_binop_f64: FuncId,
    pub(crate) par_reduce_sum_f64: FuncId,
    pub(crate) par_reduce_sum_f32: FuncId,
    pub(crate) par_dot_f64: FuncId,
    // RFC-0004 C FFI runtime (Week 42)
    pub(crate) str_from_c: FuncId,
    pub(crate) c_strlen: FuncId,
    // RFC-0004 §3 Python FFI (Week 43).
    pub(crate) py_arg: FuncId,
    pub(crate) py_call: FuncId,
    pub(crate) py_getattr: FuncId,
    pub(crate) py_convert: FuncId,
    pub(crate) py_len: FuncId,
    pub(crate) py_as_buffer: FuncId,
    pub(crate) py_as_writable_buffer: FuncId,
    pub(crate) py_to_dlpack: FuncId,
    pub(crate) py_from_dlpack: FuncId,
    pub(crate) py_dlpack_to_list: FuncId,
    pub(crate) py_available: FuncId,
    pub(crate) py_free_threaded: FuncId,
    pub(crate) py_version: FuncId,
    pub(crate) py_err_message: FuncId,
    pub(crate) py_err_type: FuncId,
    pub(crate) pin_enter: FuncId,
    pub(crate) pin_exit: FuncId,
    /// `std.core` / `std.collections` entry points, indexed like `avocet_rt::CORE_FNS`.
    pub(crate) core: Vec<FuncId>,
}

#[derive(Copy, Clone)]
#[allow(dead_code)]
pub(crate) struct LocalRtRefs {
    pub(crate) riscv64: bool,
    pub(crate) set_cs: FuncRef,
    pub(crate) trap: FuncRef,
    pub(crate) has_trap: FuncRef,
    pub(crate) record_shift_context: FuncRef,
    pub(crate) record_clamp_context: FuncRef,
    pub(crate) record_pool_exhaustion_context: FuncRef,
    pub(crate) print_str: Option<FuncRef>,
    pub(crate) print_i64: Option<FuncRef>,
    pub(crate) print_f64: Option<FuncRef>,
    pub(crate) print_bool: Option<FuncRef>,
    pub(crate) alloc: FuncRef,
    pub(crate) dup: FuncRef,
    pub(crate) drop: FuncRef,
    pub(crate) str_drop: FuncRef,
    pub(crate) list_drop: FuncRef,
    pub(crate) list_drop_str: FuncRef,
    pub(crate) list_drop_lists: FuncRef,
    pub(crate) list_drop_boxed: FuncRef,
    pub(crate) list_dup_elems: FuncRef,
    pub(crate) list_replace: FuncRef,
    pub(crate) drop_deferred: FuncRef,
    pub(crate) drop_reuse: FuncRef,
    pub(crate) alloc_at: FuncRef,
    pub(crate) promote_atomic: FuncRef,
    pub(crate) str_new: FuncRef,
    pub(crate) str_len: FuncRef,
    pub(crate) map_len: FuncRef,
    pub(crate) str_eq: FuncRef,
    pub(crate) str_concat: FuncRef,
    pub(crate) str_append_owned: FuncRef,
    pub(crate) str_from_i64: FuncRef,
    pub(crate) str_from_f64: FuncRef,
    pub(crate) str_from_bool: FuncRef,
    pub(crate) str_contains: FuncRef,
    pub(crate) str_starts_with: FuncRef,
    pub(crate) list_new: FuncRef,
    pub(crate) list_new_layout: FuncRef,
    pub(crate) list_push: FuncRef,
    pub(crate) list_push_bytes: FuncRef,
    pub(crate) list_bounds: FuncRef,
    pub(crate) list_len: FuncRef,
    pub(crate) list_get: FuncRef,
    pub(crate) list_get_bytes: FuncRef,
    pub(crate) list_set: FuncRef,
    pub(crate) list_set_bytes: FuncRef,
    pub(crate) tagged_alloc: FuncRef,
    pub(crate) tagged_new1: FuncRef,
    pub(crate) tagged_tag: FuncRef,
    pub(crate) tagged_field: FuncRef,
    pub(crate) par_alloc_list: FuncRef,
    pub(crate) par_alloc_list_layout: FuncRef,
    pub(crate) gpu_dispatch: Option<FuncRef>,
    pub(crate) gpu_scale_add_f64: Option<FuncRef>,
    pub(crate) gpu_scale_add_f32: Option<FuncRef>,
    pub(crate) gpu_map_affine_f64: Option<FuncRef>,
    pub(crate) par_scale_add_f64: FuncRef,
    pub(crate) par_scale_add_f32: FuncRef,
    pub(crate) par_map_affine_f64: FuncRef,
    pub(crate) par_zip_binop_f64: FuncRef,
    pub(crate) par_reduce_sum_f64: FuncRef,
    pub(crate) par_reduce_sum_f32: FuncRef,
    pub(crate) par_dot_f64: FuncRef,
    pub(crate) str_from_c: FuncRef,
    pub(crate) c_strlen: FuncRef,
    pub(crate) py_arg: FuncRef,
    pub(crate) py_call: FuncRef,
    pub(crate) py_getattr: FuncRef,
    pub(crate) py_convert: FuncRef,
    pub(crate) py_len: FuncRef,
    pub(crate) py_as_buffer: FuncRef,
    pub(crate) py_as_writable_buffer: FuncRef,
    pub(crate) py_to_dlpack: FuncRef,
    pub(crate) py_from_dlpack: FuncRef,
    pub(crate) py_dlpack_to_list: FuncRef,
    pub(crate) py_available: FuncRef,
    pub(crate) py_free_threaded: FuncRef,
    pub(crate) py_version: FuncRef,
    pub(crate) py_err_message: FuncRef,
    pub(crate) py_err_type: FuncRef,
    pub(crate) pin_enter: FuncRef,
    pub(crate) pin_exit: FuncRef,
}

impl RtFuncs {
    pub(crate) fn import_into<M: Module>(
        &self,
        module: &mut M,
        func: &mut cranelift_codegen::ir::Function,
    ) -> LocalRtRefs {
        LocalRtRefs {
            riscv64: module.isa().name() == "riscv64",
            set_cs: module.declare_func_in_func(self.set_call_site, func),
            trap: module.declare_func_in_func(self.trap, func),
            has_trap: module.declare_func_in_func(self.has_trap, func),
            record_shift_context: module.declare_func_in_func(self.record_shift_context, func),
            record_clamp_context: module.declare_func_in_func(self.record_clamp_context, func),
            record_pool_exhaustion_context: module
                .declare_func_in_func(self.record_pool_exhaustion_context, func),
            print_str: self
                .print_str
                .map(|id| module.declare_func_in_func(id, func)),
            print_i64: self
                .print_i64
                .map(|id| module.declare_func_in_func(id, func)),
            print_f64: self
                .print_f64
                .map(|id| module.declare_func_in_func(id, func)),
            print_bool: self
                .print_bool
                .map(|id| module.declare_func_in_func(id, func)),
            alloc: module.declare_func_in_func(self.alloc, func),
            dup: module.declare_func_in_func(self.dup, func),
            drop: module.declare_func_in_func(self.drop, func),
            str_drop: module.declare_func_in_func(self.str_drop, func),
            list_drop: module.declare_func_in_func(self.list_drop, func),
            list_drop_str: module.declare_func_in_func(self.list_drop_str, func),
            list_drop_lists: module.declare_func_in_func(self.list_drop_lists, func),
            list_drop_boxed: module.declare_func_in_func(self.list_drop_boxed, func),
            list_dup_elems: module.declare_func_in_func(self.list_dup_elems, func),
            list_replace: module.declare_func_in_func(self.list_replace, func),
            drop_deferred: module.declare_func_in_func(self.drop_deferred, func),
            drop_reuse: module.declare_func_in_func(self.drop_reuse, func),
            alloc_at: module.declare_func_in_func(self.alloc_at, func),
            promote_atomic: module.declare_func_in_func(self.promote_atomic, func),
            str_new: module.declare_func_in_func(self.str_new, func),
            str_len: module.declare_func_in_func(self.str_len, func),
            map_len: module.declare_func_in_func(self.map_len, func),
            str_eq: module.declare_func_in_func(self.str_eq, func),
            str_concat: module.declare_func_in_func(self.str_concat, func),
            str_append_owned: module.declare_func_in_func(self.str_append_owned, func),
            str_from_i64: module.declare_func_in_func(self.str_from_i64, func),
            str_from_f64: module.declare_func_in_func(self.str_from_f64, func),
            str_from_bool: module.declare_func_in_func(self.str_from_bool, func),
            str_contains: module.declare_func_in_func(self.str_contains, func),
            str_starts_with: module.declare_func_in_func(self.str_starts_with, func),
            list_new: module.declare_func_in_func(self.list_new, func),
            list_new_layout: module.declare_func_in_func(self.list_new_layout, func),
            list_push: module.declare_func_in_func(self.list_push, func),
            list_push_bytes: module.declare_func_in_func(self.list_push_bytes, func),
            list_bounds: module.declare_func_in_func(self.list_bounds, func),
            list_len: module.declare_func_in_func(self.list_len, func),
            list_get: module.declare_func_in_func(self.list_get, func),
            list_get_bytes: module.declare_func_in_func(self.list_get_bytes, func),
            list_set: module.declare_func_in_func(self.list_set, func),
            list_set_bytes: module.declare_func_in_func(self.list_set_bytes, func),
            tagged_alloc: module.declare_func_in_func(self.tagged_alloc, func),
            tagged_new1: module.declare_func_in_func(self.tagged_new1, func),
            tagged_tag: module.declare_func_in_func(self.tagged_tag, func),
            tagged_field: module.declare_func_in_func(self.tagged_field, func),
            par_alloc_list: module.declare_func_in_func(self.par_alloc_list, func),
            par_alloc_list_layout: module.declare_func_in_func(self.par_alloc_list_layout, func),
            gpu_dispatch: self
                .gpu_dispatch
                .map(|id| module.declare_func_in_func(id, func)),
            gpu_scale_add_f64: self
                .gpu_scale_add_f64
                .map(|id| module.declare_func_in_func(id, func)),
            gpu_scale_add_f32: self
                .gpu_scale_add_f32
                .map(|id| module.declare_func_in_func(id, func)),
            gpu_map_affine_f64: self
                .gpu_map_affine_f64
                .map(|id| module.declare_func_in_func(id, func)),
            par_scale_add_f64: module.declare_func_in_func(self.par_scale_add_f64, func),
            par_scale_add_f32: module.declare_func_in_func(self.par_scale_add_f32, func),
            par_map_affine_f64: module.declare_func_in_func(self.par_map_affine_f64, func),
            par_zip_binop_f64: module.declare_func_in_func(self.par_zip_binop_f64, func),
            par_reduce_sum_f64: module.declare_func_in_func(self.par_reduce_sum_f64, func),
            par_reduce_sum_f32: module.declare_func_in_func(self.par_reduce_sum_f32, func),
            par_dot_f64: module.declare_func_in_func(self.par_dot_f64, func),
            str_from_c: module.declare_func_in_func(self.str_from_c, func),
            c_strlen: module.declare_func_in_func(self.c_strlen, func),
            py_arg: module.declare_func_in_func(self.py_arg, func),
            py_call: module.declare_func_in_func(self.py_call, func),
            py_getattr: module.declare_func_in_func(self.py_getattr, func),
            py_convert: module.declare_func_in_func(self.py_convert, func),
            py_len: module.declare_func_in_func(self.py_len, func),
            py_as_buffer: module.declare_func_in_func(self.py_as_buffer, func),
            py_as_writable_buffer: module.declare_func_in_func(self.py_as_writable_buffer, func),
            py_to_dlpack: module.declare_func_in_func(self.py_to_dlpack, func),
            py_from_dlpack: module.declare_func_in_func(self.py_from_dlpack, func),
            py_dlpack_to_list: module.declare_func_in_func(self.py_dlpack_to_list, func),
            py_available: module.declare_func_in_func(self.py_available, func),
            py_free_threaded: module.declare_func_in_func(self.py_free_threaded, func),
            py_version: module.declare_func_in_func(self.py_version, func),
            py_err_message: module.declare_func_in_func(self.py_err_message, func),
            py_err_type: module.declare_func_in_func(self.py_err_type, func),
            pin_enter: module.declare_func_in_func(self.pin_enter, func),
            pin_exit: module.declare_func_in_func(self.pin_exit, func),
        }
    }
}

pub(crate) fn declare_import<M: Module>(
    module: &mut M,
    name: &str,
    params: &[Type],
    ret: Option<Type>,
) -> Result<FuncId, String> {
    let mut sig = module.make_signature();
    for &p in params {
        sig.params.push(AbiParam::new(p));
    }
    if let Some(r) = ret {
        sig.returns.push(AbiParam::new(r));
    }
    module
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| format!("failed to import {name}: {e}"))
}

pub(crate) fn declare_runtime_funcs<M: Module>(
    module: &mut M,
    is_aot: bool,
    enable_gpu: bool,
    show_test_stdout: bool,
) -> Result<RtFuncs, String> {
    let i64t = types::I64;
    let f64t = types::F64;
    let (set_cs_name, trap_name, has_trap_name) = if is_aot {
        (
            "avocet_aot_set_call_site",
            "avocet_aot_trap",
            "avocet_aot_has_trap",
        )
    } else {
        (
            "avocet_rt_set_call_site",
            "avocet_rt_trap",
            "avocet_rt_has_trap",
        )
    };
    let mut print = |symbol, ty| {
        if is_aot || show_test_stdout {
            declare_import(module, symbol, &[ty, i64t], None).map(Some)
        } else {
            Ok(None)
        }
    };
    let print_str = print("avocet_aot_print_str", i64t)?;
    let print_i64 = print("avocet_aot_print_i64", i64t)?;
    let print_f64 = print("avocet_aot_print_f64", f64t)?;
    let print_bool = print("avocet_aot_print_bool", i64t)?;
    Ok(RtFuncs {
        set_call_site: declare_import(module, set_cs_name, &[i64t], (!is_aot).then_some(i64t))?,
        trap: declare_import(module, trap_name, &[i64t], None)?,
        trap_at: if !is_aot {
            Some(declare_import(
                module,
                "avocet_rt_trap_at",
                &[i64t, i64t],
                None,
            )?)
        } else {
            None
        },
        trap_in: if is_aot {
            let ptr_ty = module.target_config().pointer_type();
            Some(declare_import(
                module,
                "avocet_aot_trap_in",
                &[i64t, ptr_ty],
                None,
            )?)
        } else {
            None
        },
        trap_with_call_site: if is_aot {
            let ptr_ty = module.target_config().pointer_type();
            Some(declare_import(
                module,
                "avocet_aot_trap_with_call_site",
                &[i64t, ptr_ty, ptr_ty, ptr_ty, types::I32],
                None,
            )?)
        } else {
            None
        },
        list_bounds_with_call_site: if is_aot {
            let ptr_ty = module.target_config().pointer_type();
            Some(declare_import(
                module,
                "avocet_trap_list_bounds_with_call_site",
                &[
                    i64t,
                    i64t,
                    types::I32,
                    types::I32,
                    ptr_ty,
                    ptr_ty,
                    types::I32,
                ],
                None,
            )?)
        } else {
            None
        },
        has_trap: declare_import(module, has_trap_name, &[], Some(i64t))?,
        record_shift_context: declare_import(
            module,
            "avocet_record_shift_context",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        record_clamp_context: declare_import(
            module,
            "avocet_record_clamp_context",
            &[i64t, i64t, i64t],
            None,
        )?,
        record_pool_exhaustion_context: declare_import(
            module,
            "avocet_record_pool_exhaustion_context",
            &[i64t, i64t],
            None,
        )?,
        print_str,
        print_i64,
        print_f64,
        print_bool,
        alloc: declare_import(module, "avocet_alloc", &[i64t, i64t], Some(i64t))?,
        dup: declare_import(module, "avocet_dup", &[i64t], None)?,
        drop: declare_import(module, "avocet_drop", &[i64t, i64t, i64t], Some(types::I8))?,
        str_drop: declare_import(module, "avocet_str_drop", &[i64t], Some(types::I8))?,
        list_drop: declare_import(module, "avocet_list_drop", &[i64t], Some(types::I8))?,
        list_drop_str: declare_import(module, "avocet_list_drop_str", &[i64t], Some(types::I8))?,
        list_drop_lists: declare_import(
            module,
            "avocet_list_drop_lists",
            &[i64t, types::I8],
            Some(types::I8),
        )?,
        list_drop_boxed: declare_import(
            module,
            "avocet_list_drop_boxed",
            &[i64t, i64t, i64t],
            Some(types::I8),
        )?,
        list_dup_elems: declare_import(module, "avocet_list_dup_elems", &[i64t], None)?,
        list_replace: declare_import(
            module,
            "avocet_list_replace",
            &[i64t, i64t, i64t],
            Some(i64t),
        )?,
        drop_deferred: declare_import(
            module,
            "avocet_drop_deferred",
            &[i64t, i64t, i64t, i64t],
            Some(types::I8),
        )?,
        enqueue_deferred_child: declare_import(
            module,
            "avocet_enqueue_deferred_child",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        drop_reuse: declare_import(
            module,
            "avocet_drop_reuse_sized",
            &[i64t, i64t, i64t],
            Some(i64t),
        )?,
        alloc_at: declare_import(module, "avocet_alloc_at", &[i64t, i64t, i64t], Some(i64t))?,
        promote_atomic: declare_import(module, "avocet_promote_atomic", &[i64t], None)?,
        str_new: declare_import(module, "avocet_str_new", &[i64t, i64t], Some(i64t))?,
        str_len: declare_import(module, "avocet_str_len", &[i64t], Some(i64t))?,
        map_len: declare_import(module, "avocet_map_len", &[i64t], Some(i64t))?,
        str_eq: declare_import(module, "avocet_str_eq", &[i64t, i64t], Some(i64t))?,
        str_concat: declare_import(module, "avocet_str_concat", &[i64t, i64t], Some(i64t))?,
        str_append_owned: declare_import(
            module,
            "avocet_str_append_owned",
            &[i64t, i64t],
            Some(i64t),
        )?,
        str_from_i64: declare_import(module, "avocet_str_from_i64", &[i64t], Some(i64t))?,
        str_from_f64: declare_import(module, "avocet_str_from_f64", &[f64t], Some(i64t))?,
        str_from_bool: declare_import(module, "avocet_str_from_bool", &[i64t], Some(i64t))?,
        str_contains: declare_import(module, "avocet_str_contains", &[i64t, i64t], Some(i64t))?,
        str_starts_with: declare_import(
            module,
            "avocet_str_starts_with",
            &[i64t, i64t],
            Some(i64t),
        )?,
        list_new: declare_import(module, "avocet_list_new", &[i64t], Some(i64t))?,
        list_new_layout: declare_import(
            module,
            "avocet_list_new_layout",
            &[i64t, i64t],
            Some(i64t),
        )?,
        list_push: declare_import(module, "avocet_list_push", &[i64t, i64t], None)?,
        list_push_bytes: declare_import(
            module,
            "avocet_list_push_bytes",
            &[i64t, i64t, i64t],
            None,
        )?,
        list_bounds: declare_import(
            module,
            "avocet_trap_list_bounds",
            &[i64t, i64t, types::I32, types::I32],
            None,
        )?,
        list_len: declare_import(module, "avocet_list_len", &[i64t], Some(i64t))?,
        list_get: declare_import(module, "avocet_list_get", &[i64t, i64t], Some(i64t))?,
        list_get_bytes: declare_import(
            module,
            "avocet_list_get_bytes",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        list_set: declare_import(module, "avocet_list_set", &[i64t, i64t, i64t], None)?,
        list_set_bytes: declare_import(
            module,
            "avocet_list_set_bytes",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        tagged_alloc: declare_import(module, "avocet_tagged_alloc", &[i64t, i64t], Some(i64t))?,
        tagged_new1: declare_import(module, "avocet_tagged_new1", &[i64t, i64t], Some(i64t))?,
        tagged_tag: declare_import(module, "avocet_tagged_tag", &[i64t], Some(i64t))?,
        tagged_field: declare_import(module, "avocet_tagged_field", &[i64t, i64t], Some(i64t))?,
        par_alloc_list: declare_import(module, "avocet_par_alloc_list", &[i64t], Some(i64t))?,
        par_alloc_list_layout: declare_import(
            module,
            "avocet_par_alloc_list_layout",
            &[i64t, i64t],
            Some(i64t),
        )?,
        gpu_dispatch: if enable_gpu {
            Some(declare_import(
                module,
                "avocet_aot_gpu_dispatch",
                &[i64t; 4],
                Some(i64t),
            )?)
        } else {
            None
        },
        gpu_scale_add_f64: enable_gpu
            .then(|| {
                declare_import(
                    module,
                    "avocet_aot_par_scale_add_f64",
                    &[i64t, i64t, f64t],
                    Some(i64t),
                )
            })
            .transpose()?,
        gpu_scale_add_f32: enable_gpu
            .then(|| {
                declare_import(
                    module,
                    "avocet_aot_par_scale_add_f32",
                    &[i64t, i64t, types::F32],
                    Some(i64t),
                )
            })
            .transpose()?,
        gpu_map_affine_f64: enable_gpu
            .then(|| {
                declare_import(
                    module,
                    "avocet_aot_par_map_affine_f64",
                    &[i64t, f64t, f64t],
                    Some(i64t),
                )
            })
            .transpose()?,
        par_scale_add_f64: declare_import(
            module,
            "avocet_par_scale_add_f64",
            &[i64t, i64t, f64t],
            Some(i64t),
        )?,
        par_scale_add_f32: declare_import(
            module,
            "avocet_par_scale_add_f32",
            &[i64t, i64t, types::F32],
            Some(i64t),
        )?,
        par_map_affine_f64: declare_import(
            module,
            "avocet_par_map_affine_f64",
            &[i64t, f64t, f64t],
            Some(i64t),
        )?,
        par_zip_binop_f64: declare_import(
            module,
            "avocet_par_zip_binop_f64",
            &[i64t, i64t, i64t],
            Some(i64t),
        )?,
        par_reduce_sum_f64: declare_import(
            module,
            "avocet_par_reduce_sum_f64",
            &[i64t, f64t],
            Some(f64t),
        )?,
        par_reduce_sum_f32: declare_import(
            module,
            "avocet_par_reduce_sum_f32",
            &[i64t, types::F32],
            Some(types::F32),
        )?,
        par_dot_f64: declare_import(
            module,
            "avocet_par_dot_f64",
            &[i64t, i64t, f64t],
            Some(f64t),
        )?,
        str_from_c: declare_import(module, "avocet_str_from_c", &[i64t], Some(i64t))?,
        c_strlen: declare_import(module, "avocet_c_strlen", &[i64t], Some(i64t))?,
        py_arg: declare_import(module, "avocet_py_arg", &[i64t, i64t], Some(i64t))?,
        py_call: declare_import(
            module,
            "avocet_py_call",
            &[i64t, i64t, i64t, i64t, i64t],
            Some(i64t),
        )?,
        py_getattr: declare_import(module, "avocet_py_getattr", &[i64t, i64t], Some(i64t))?,
        py_convert: declare_import(module, "avocet_py_convert", &[i64t, i64t], Some(i64t))?,
        py_len: declare_import(module, "avocet_py_len", &[i64t], Some(i64t))?,
        py_as_buffer: declare_import(module, "avocet_py_as_buffer", &[i64t, i64t], Some(i64t))?,
        py_as_writable_buffer: declare_import(
            module,
            "avocet_py_as_writable_buffer",
            &[i64t, i64t],
            Some(i64t),
        )?,
        py_to_dlpack: declare_import(module, "avocet_py_to_dlpack", &[i64t, i64t], Some(i64t))?,
        py_from_dlpack: declare_import(module, "avocet_py_from_dlpack", &[i64t], Some(i64t))?,
        py_dlpack_to_list: declare_import(
            module,
            "avocet_py_dlpack_to_list",
            &[i64t, i64t],
            Some(i64t),
        )?,
        py_available: declare_import(module, "avocet_py_available", &[], Some(types::I8))?,
        py_free_threaded: declare_import(module, "avocet_py_free_threaded", &[], Some(types::I8))?,
        py_version: declare_import(module, "avocet_py_version", &[], Some(i64t))?,
        py_err_message: declare_import(module, "avocet_py_err_message", &[i64t], Some(i64t))?,
        py_err_type: declare_import(module, "avocet_py_err_type", &[i64t], Some(i64t))?,
        pin_enter: declare_import(module, "avocet_pin_enter", &[i64t], None)?,
        pin_exit: declare_import(module, "avocet_pin_exit", &[i64t], Some(types::I8))?,
        core: avocet_rt::CORE_FNS
            .iter()
            .map(|f| {
                let abi = |a: &avocet_rt::CoreAbi| match a {
                    avocet_rt::CoreAbi::I64 => i64t,
                    avocet_rt::CoreAbi::I32 => types::I32,
                    avocet_rt::CoreAbi::F64 => f64t,
                };
                let params: Vec<Type> = f.params.iter().map(abi).collect();
                declare_import(module, f.name, &params, f.ret.as_ref().map(abi))
            })
            .collect::<Result<_, _>>()?,
    })
}
