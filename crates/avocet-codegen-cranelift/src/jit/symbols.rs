//! Host symbol registration for Cranelift `JITBuilder`.

use std::path::PathBuf;

use avocet_mir::MirProgram;
use avocet_rt::{
    avocet_alloc, avocet_alloc_at, avocet_drop, avocet_dup, avocet_list_get, avocet_list_get_bytes,
    avocet_list_insert_bytes, avocet_list_len, avocet_list_new, avocet_list_new_layout,
    avocet_list_push, avocet_list_push_bytes, avocet_list_remove_bytes, avocet_list_set,
    avocet_list_set_bytes, avocet_par_alloc_list, avocet_par_alloc_list_layout, avocet_par_dot_f64,
    avocet_par_map_affine_f64, avocet_par_reduce_sum_f32, avocet_par_reduce_sum_f64,
    avocet_par_reduce_sum_i64, avocet_par_scale_add_f32, avocet_par_scale_add_f64,
    avocet_par_zip_binop_f64, avocet_promote_atomic, avocet_str_append_owned, avocet_str_concat,
    avocet_str_contains, avocet_str_eq, avocet_str_from_bool, avocet_str_from_f64,
    avocet_str_from_i64, avocet_str_len, avocet_str_new, avocet_str_starts_with,
    avocet_tagged_alloc, avocet_tagged_field, avocet_tagged_new1, avocet_tagged_tag,
};
use cranelift_jit::JITBuilder;

use crate::runtime::{
    avocet_rt_has_trap, avocet_rt_set_call_site, avocet_rt_trap, avocet_rt_trap_at,
};
use crate::support::ffi::{FfiLinkOptions, has_foreign_calls};

pub(super) fn register_runtime_symbols(jit_builder: &mut JITBuilder) {
    // FFI-8: callback traps raised inside the runtime reach the running test.
    avocet_rt::callback::set_trap_hooks(avocet_rt_trap, avocet_rt_has_trap);
    for_each_runtime_symbol(|name, addr| {
        jit_builder.symbol(name, addr);
    });
}

fn for_each_runtime_symbol(mut register: impl FnMut(&str, *const u8)) {
    register(
        "avocet_rt_set_call_site",
        avocet_rt_set_call_site as *const u8,
    );
    register(
        "avocet_record_clamp_context",
        avocet_rt::aot::avocet_record_clamp_context as *const u8,
    );
    register(
        "avocet_record_pool_exhaustion_context",
        avocet_rt::aot::avocet_record_pool_exhaustion_context as *const u8,
    );
    register("avocet_rt_trap", avocet_rt_trap as *const u8);
    register("avocet_rt_trap_at", avocet_rt_trap_at as *const u8);
    register("avocet_rt_has_trap", avocet_rt_has_trap as *const u8);
    register(
        "avocet_record_shift_context",
        avocet_rt::aot::avocet_record_shift_context as *const u8,
    );

    // Perceus `avocet-rt` core allocator & RC / FBIP symbols
    register("avocet_alloc", avocet_alloc as *const u8);
    register("avocet_dup", avocet_dup as *const u8);
    register("avocet_drop", avocet_drop as *const u8);
    register("avocet_str_drop", avocet_rt::avocet_str_drop as *const u8);
    register("avocet_list_drop", avocet_rt::avocet_list_drop as *const u8);
    register(
        "avocet_list_drop_str",
        avocet_rt::avocet_list_drop_str as *const u8,
    );
    register(
        "avocet_list_drop_lists",
        avocet_rt::avocet_list_drop_lists as *const u8,
    );
    register(
        "avocet_list_drop_boxed",
        avocet_rt::avocet_list_drop_boxed as *const u8,
    );
    register(
        "avocet_list_dup_elems",
        avocet_rt::avocet_list_dup_elems as *const u8,
    );
    register(
        "avocet_list_replace",
        avocet_rt::avocet_list_replace as *const u8,
    );
    register(
        "avocet_drop_deferred",
        avocet_rt::avocet_drop_deferred as *const u8,
    );
    register(
        "avocet_enqueue_deferred_child",
        avocet_rt::avocet_enqueue_deferred_child as *const u8,
    );
    register(
        "avocet_drop_reuse_sized",
        avocet_rt::avocet_drop_reuse_sized as *const u8,
    );
    register("avocet_alloc_at", avocet_alloc_at as *const u8);
    register("avocet_promote_atomic", avocet_promote_atomic as *const u8);

    // Perceus `avocet-rt` strings, lists, and tagged unions
    register("avocet_str_new", avocet_str_new as *const u8);
    register("avocet_str_len", avocet_str_len as *const u8);
    register("avocet_str_eq", avocet_str_eq as *const u8);
    register("avocet_str_concat", avocet_str_concat as *const u8);
    register(
        "avocet_str_append_owned",
        avocet_str_append_owned as *const u8,
    );
    register(
        "avocet_aot_print_str",
        avocet_rt::avocet_aot_print_str as *const u8,
    );
    register(
        "avocet_aot_print_i64",
        avocet_rt::avocet_aot_print_i64 as *const u8,
    );
    register(
        "avocet_aot_print_f64",
        avocet_rt::avocet_aot_print_f64 as *const u8,
    );
    register(
        "avocet_aot_print_bool",
        avocet_rt::avocet_aot_print_bool as *const u8,
    );
    register("avocet_str_from_i64", avocet_str_from_i64 as *const u8);
    register("avocet_str_from_f64", avocet_str_from_f64 as *const u8);
    register("avocet_str_from_bool", avocet_str_from_bool as *const u8);
    register("avocet_str_contains", avocet_str_contains as *const u8);
    register(
        "avocet_str_starts_with",
        avocet_str_starts_with as *const u8,
    );
    register("avocet_list_new", avocet_list_new as *const u8);
    register(
        "avocet_list_new_layout",
        avocet_list_new_layout as *const u8,
    );
    register("avocet_list_push", avocet_list_push as *const u8);
    register(
        "avocet_list_push_bytes",
        avocet_list_push_bytes as *const u8,
    );
    register(
        "avocet_list_insert_bytes",
        avocet_list_insert_bytes as *const u8,
    );
    register(
        "avocet_list_remove_bytes",
        avocet_list_remove_bytes as *const u8,
    );
    register(
        "avocet_trap_list_bounds",
        crate::runtime::jit_list_bounds as *const u8,
    );
    register("avocet_list_len", avocet_list_len as *const u8);
    register("avocet_list_get", avocet_list_get as *const u8);
    register("avocet_list_get_bytes", avocet_list_get_bytes as *const u8);
    register("avocet_list_set", avocet_list_set as *const u8);
    register("avocet_list_set_bytes", avocet_list_set_bytes as *const u8);
    register("avocet_tagged_alloc", avocet_tagged_alloc as *const u8);
    register("avocet_tagged_new1", avocet_tagged_new1 as *const u8);
    register("avocet_tagged_tag", avocet_tagged_tag as *const u8);
    register("avocet_tagged_field", avocet_tagged_field as *const u8);
    // Hardware SIMD `std.par` kernels (Week 37)
    register("avocet_par_alloc_list", avocet_par_alloc_list as *const u8);
    register(
        "avocet_par_alloc_list_layout",
        avocet_par_alloc_list_layout as *const u8,
    );
    register(
        "avocet_par_scale_add_f64",
        avocet_par_scale_add_f64 as *const u8,
    );
    register(
        "avocet_par_scale_add_f32",
        avocet_par_scale_add_f32 as *const u8,
    );
    register(
        "avocet_par_map_affine_f64",
        avocet_par_map_affine_f64 as *const u8,
    );
    register(
        "avocet_par_zip_binop_f64",
        avocet_par_zip_binop_f64 as *const u8,
    );
    register(
        "avocet_par_reduce_sum_f64",
        avocet_par_reduce_sum_f64 as *const u8,
    );
    register(
        "avocet_par_reduce_sum_f32",
        avocet_par_reduce_sum_f32 as *const u8,
    );
    register(
        "avocet_par_reduce_sum_i64",
        avocet_par_reduce_sum_i64 as *const u8,
    );
    register("avocet_par_dot_f64", avocet_par_dot_f64 as *const u8);
    // RFC-0004 C FFI runtime (Week 42)
    register(
        "avocet_str_from_c",
        avocet_rt::avocet_str_from_c as *const u8,
    );
    register("avocet_c_strlen", avocet_rt::avocet_c_strlen as *const u8);
    register("avocet_py_arg", avocet_rt::avocet_py_arg as *const u8);
    register("avocet_py_call", avocet_rt::avocet_py_call as *const u8);
    register(
        "avocet_py_getattr",
        avocet_rt::avocet_py_getattr as *const u8,
    );
    register(
        "avocet_py_convert",
        avocet_rt::avocet_py_convert as *const u8,
    );
    register("avocet_py_len", avocet_rt::avocet_py_len as *const u8);
    register(
        "avocet_py_as_buffer",
        avocet_rt::avocet_py_as_buffer as *const u8,
    );
    register(
        "avocet_py_as_writable_buffer",
        avocet_rt::avocet_py_as_writable_buffer as *const u8,
    );
    register(
        "avocet_py_to_dlpack",
        avocet_rt::avocet_py_to_dlpack as *const u8,
    );
    register(
        "avocet_py_from_dlpack",
        avocet_rt::avocet_py_from_dlpack as *const u8,
    );
    register(
        "avocet_py_dlpack_to_list",
        avocet_rt::avocet_py_dlpack_to_list as *const u8,
    );
    register(
        "avocet_py_available",
        avocet_rt::avocet_py_available as *const u8,
    );
    register(
        "avocet_py_free_threaded",
        avocet_rt::avocet_py_free_threaded as *const u8,
    );
    register(
        "avocet_py_version",
        avocet_rt::avocet_py_version as *const u8,
    );
    register(
        "avocet_py_err_message",
        avocet_rt::avocet_py_err_message as *const u8,
    );
    register(
        "avocet_py_err_type",
        avocet_rt::avocet_py_err_type as *const u8,
    );
    register("avocet_pin_enter", avocet_rt::avocet_pin_enter as *const u8);
    register("avocet_pin_exit", avocet_rt::avocet_pin_exit as *const u8);
    for f in avocet_rt::CORE_FNS {
        register(f.name, f.addr);
    }
    register(
        "avocet_task_take_trap",
        crate::runtime::take_task_trap as *const u8,
    );
    register(
        "avocet_task_restore_trap",
        crate::runtime::restore_task_trap as *const u8,
    );
}

/// Native libraries kept loaded for the lifetime of a JIT module.
pub(super) struct LoadedLibraries {
    _libs: Vec<libloading::Library>,
}

/// Loads the program's C libraries and registers every called symbol with the JIT. Symbols
/// missing from the loaded libraries fall back to the JIT's process-wide lookup (C runtime).
#[allow(unsafe_code)]
pub(super) fn load_foreign_symbols(
    jit_builder: &mut JITBuilder,
    mir: &MirProgram,
    opts: &FfiLinkOptions,
) -> Result<LoadedLibraries, String> {
    let mut libs = Vec::new();
    if !has_foreign_calls(mir) {
        return Ok(LoadedLibraries { _libs: libs });
    }
    // Built libraries come first and only from their own path: a library of the same name
    // elsewhere is not a substitute.
    for built in &opts.built {
        let lib = open_library(&built.runtime_path).map_err(|err| {
            format!(
                "cannot load native library '{}' built from source ('{}'): {err}",
                built.name,
                built.runtime_path.display()
            )
        })?;
        libs.push(lib);
    }
    let mut dirs: Vec<&PathBuf> = Vec::new();
    for dir in opts.lib_dirs.iter().chain(&opts.runtime_dirs) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for name in opts.libraries_for(mir) {
        let file = libloading::library_filename(&name);
        let mut candidates: Vec<PathBuf> = dirs.iter().map(|d| d.join(&file)).collect();
        candidates.push(PathBuf::from(&file));
        if !cfg!(windows) {
            // `-lfoo` conventionally resolves `libfoo.so` / `libfoo.dylib`.
            let prefixed = libloading::library_filename(format!("lib{name}"));
            candidates.extend(dirs.iter().map(|d| d.join(&prefixed)));
            candidates.push(PathBuf::from(prefixed));
        }
        let loaded = candidates.iter().find_map(|c| open_library(c).ok());
        match loaded {
            Some(lib) => libs.push(lib),
            None => {
                return Err(format!(
                    "cannot load native library '{name}' for `use c` (tried {}); declare it in the package's `[native]` table or pass --link / -L",
                    candidates
                        .iter()
                        .map(|c| c.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }
    for import in &mir.imports {
        let Some(foreign) = &import.foreign else {
            continue;
        };
        for sig in &foreign.functions {
            let mut sym = sig.name.as_bytes().to_vec();
            sym.push(0);
            for lib in &libs {
                // SAFETY: only the address is taken; the signature is fixed by the header.
                if let Ok(f) = unsafe { lib.get::<*const u8>(&sym) } {
                    jit_builder.symbol(sig.name.clone(), *f);
                    break;
                }
            }
        }
    }
    Ok(LoadedLibraries { _libs: libs })
}

/// Loads one native library. On Windows a library given by path also has the libraries it
/// depends on searched in its own directory, as for an executable beside its DLLs.
#[allow(unsafe_code)]
fn open_library(path: &std::path::Path) -> Result<libloading::Library, libloading::Error> {
    #[cfg(windows)]
    if path.is_absolute() {
        use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
        // SAFETY: loading a user-requested native library runs its initializers, exactly as
        // linking it into an executable would.
        return unsafe { Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map(Into::into);
    }
    // SAFETY: as above.
    unsafe { libloading::Library::new(path) }
}

#[cfg(test)]
mod symbol_parity_tests {
    use std::collections::HashSet;

    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_jit::{JITBuilder, JITModule};
    use cranelift_module::{Module, default_libcall_names};

    use super::{for_each_runtime_symbol, register_runtime_symbols};
    use crate::runtime_abi::declare_runtime_funcs;

    #[test]
    fn every_jit_declared_runtime_symbol_is_registered() {
        let mut flag_builder = settings::builder();
        flag_builder.set("use_colocated_libcalls", "false").unwrap();
        flag_builder.set("is_pic", "false").unwrap();
        let isa = cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flag_builder))
            .unwrap();
        let mut jit_builder = JITBuilder::with_isa(isa, default_libcall_names());
        register_runtime_symbols(&mut jit_builder);
        let mut module = JITModule::new(jit_builder);

        declare_runtime_funcs(&mut module, false, false, true)
            .expect("declare_runtime_funcs(is_aot=false, show_test_stdout=true) must succeed");

        let mut registered = HashSet::new();
        for_each_runtime_symbol(|name, addr| {
            assert!(
                !addr.is_null(),
                "JIT runtime symbol '{name}' registered with null address"
            );
            registered.insert(name.to_string());
        });

        let mut missing: Vec<String> = module
            .declarations()
            .get_functions()
            .filter_map(|(_, decl)| {
                let name = decl.name.as_deref()?;
                (!registered.contains(name)).then(|| name.to_string())
            })
            .collect();
        missing.sort();

        assert!(
            missing.is_empty(),
            "runtime_abi::declare_runtime_funcs imports symbols missing from jit::symbols::register_runtime_symbols: {missing:?}"
        );
    }
}
