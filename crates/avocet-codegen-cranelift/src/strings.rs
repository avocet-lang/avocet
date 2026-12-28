//! Static UTF-8 string literal storage and emission strategies shared by JIT and AOT.

use std::collections::HashMap;

use cranelift_codegen::ir::{GlobalValue, InstBuilder, Type, Value};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{DataId, Module};

/// Stable backing buffer for UTF-8 string literals embedded in JIT-compiled code.
#[derive(Default)]
pub(crate) struct StringPool {
    buffers: Vec<Box<[u64]>>,
}

impl StringPool {
    pub(crate) fn intern(&mut self, s: &str) -> *const u64 {
        let boxed: Box<[u64]> = static_string_data(s)
            .chunks_exact(8)
            .map(|word| u64::from_le_bytes(word.try_into().unwrap()))
            .collect();
        let ptr = boxed.as_ptr();
        self.buffers.push(boxed);
        ptr
    }
}

/// String literal storage shared by JIT and AOT: static header, byte length, and UTF-8 with a NUL.
pub(crate) fn static_string_data(s: &str) -> Box<[u8]> {
    let header = avocet_rt::ObjHeader::new_static_const().load_raw();
    let mut bytes = Vec::with_capacity((17 + s.len()).next_multiple_of(8));
    bytes.extend_from_slice(&header.to_le_bytes());
    bytes.extend_from_slice(&(s.len() as u64).to_le_bytes());
    bytes.extend_from_slice(s.as_bytes());
    bytes.resize((bytes.len() + 1).next_multiple_of(8), 0);
    bytes.into_boxed_slice()
}

/// Strategy for emitting UTF-8 string literal pointers in JIT (host heap pool) vs AOT (`.rodata` `DataId`).
pub(crate) enum StringSource<'b> {
    Jit(&'b mut StringPool),
    Aot(&'b HashMap<String, DataId>),
}

pub(crate) enum LocalStringSource<'b> {
    Jit(&'b mut StringPool),
    Aot(AotStrings),
}

/// The `.rodata` strings an AOT function may use. Each one becomes a global value of the
/// function at its first use, so the function's CLIF depends only on the strings it uses, in the
/// order it uses them: deterministic, and unchanged when another function's strings change,
/// which the persistent function cache relies on (DESIGN-CG-007).
pub(crate) struct AotStrings {
    /// Each string's data object, whether the linker resolves it in this object, and TLS.
    symbols: HashMap<String, (DataId, bool, bool)>,
    declared: HashMap<String, GlobalValue>,
}

impl<'b> StringSource<'b> {
    pub(crate) fn reborrow(&mut self) -> StringSource<'_> {
        match self {
            StringSource::Jit(pool) => StringSource::Jit(pool),
            StringSource::Aot(ids) => StringSource::Aot(ids),
        }
    }

    pub(crate) fn bind_in_func<M: Module>(
        self,
        module: &mut M,
        func: &mut cranelift_codegen::ir::Function,
    ) -> LocalStringSource<'b> {
        match self {
            StringSource::Jit(pool) => LocalStringSource::Jit(pool),
            StringSource::Aot(ids) => {
                let _ = func;
                let symbols = ids
                    .iter()
                    .map(|(s, &data_id)| {
                        let decl = module.declarations().get_data_decl(data_id);
                        (s.clone(), (data_id, decl.linkage.is_final(), decl.tls))
                    })
                    .collect();
                LocalStringSource::Aot(AotStrings {
                    symbols,
                    declared: HashMap::new(),
                })
            }
        }
    }
}

impl LocalStringSource<'_> {
    pub(crate) fn emit_static_string(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        ptr_ty: Type,
        s: &str,
    ) -> Result<Value, String> {
        let base = match self {
            LocalStringSource::Jit(pool) => {
                let ptr = pool.intern(s);
                builder.ins().iconst(ptr_ty, ptr as i64)
            }
            LocalStringSource::Aot(strings) => {
                let gv = match strings.declared.get(s) {
                    Some(&gv) => gv,
                    None => {
                        let &(data_id, colocated, tls) =
                            strings.symbols.get(s).ok_or_else(|| {
                                format!("missing AOT .rodata entry for string literal {s:?}")
                            })?;
                        // As `Module::declare_data_in_func`.
                        let name = builder.func.declare_imported_user_function(
                            cranelift_codegen::ir::UserExternalName {
                                namespace: 1,
                                index: data_id.as_u32(),
                            },
                        );
                        let gv = builder.func.create_global_value(
                            cranelift_codegen::ir::GlobalValueData::Symbol {
                                name: cranelift_codegen::ir::ExternalName::user(name),
                                offset: cranelift_codegen::ir::immediates::Imm64::new(0),
                                colocated,
                                tls,
                            },
                        );
                        strings.declared.insert(s.to_string(), gv);
                        gv
                    }
                };
                builder.ins().symbol_value(ptr_ty, gv)
            }
        };
        Ok(builder.ins().iadd_imm(base, 8))
    }
}
