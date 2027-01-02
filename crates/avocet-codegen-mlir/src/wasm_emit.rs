//! Zero-Dependency WebAssembly Core 1.0 (`.wasm`) & WASI 0.2 Component Model Binary Encoder
//! (Week 38, RFC-0003 §4.2).
//!
//! Compiles a lowered single-threaded WASM [`MlirModule`] directly into:
//! 1. **Executable Core WebAssembly 1.0 binary (`.wasm`)** — runnable directly in Node.js V8
//!    (`WebAssembly.instantiate`) and Python (`wasmtime.Module`). Programs that print import
//!    WASI Preview 1 stdout and run through a WASI-enabled host.
//!    Includes linear memory (`"memory"`), Canonical ABI `"cabi_realloc"`, pure non-atomic
//!    single-threaded Perceus RC helpers (`0` atomic instructions), embedded `"avocet.wit"`
//!    custom section, and exports for every `pub fn`.
//! 2. **WASI Component Model binary (`.component.wasm`)** with canonical lifts for
//!    the exported WIT functions and Preview 2 adapters for Preview 1 imports.

use std::collections::{BTreeSet, HashMap};

use crate::dialect::{
    ArithFloatBinOp, ArithIntBinOp, CmpFPred, CmpIPred, MlirAttr, MlirFunc, MlirModule, MlirOp,
    MlirTerminator, MlirType, MlirValue,
};
use crate::wasm_runtime::*;
use crate::wasm_system::{self, Operation, Return as SystemReturn, Value as SystemValue};
use crate::wit::{WitGenerationReport, wit_fn_ident};

// ============================================================================
// WebAssembly Binary Constants (Core 1.0 & Component Model 0.2)
// ============================================================================

const WASM_CORE_HEADER: [u8; 8] = [0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

const SEC_CUSTOM: u8 = 0;
const SEC_TYPE: u8 = 1;
const SEC_IMPORT: u8 = 2;
const SEC_FUNCTION: u8 = 3;
const SEC_TABLE: u8 = 4;
const SEC_MEMORY: u8 = 5;
const SEC_GLOBAL: u8 = 6;
const SEC_EXPORT: u8 = 7;
const SEC_ELEMENT: u8 = 9;
const SEC_CODE: u8 = 10;
const SEC_DATA: u8 = 11;

/// The header of a record or list on the frame stack. MIR counts no references to it, so it
/// never says it is unique and an update that needs a unique object copies it.
const STATIC_HEADER: i64 = i64::MIN;
pub(super) const GLOBAL_STACK_POINTER: u32 = 8;
const GLOBAL_TRAP_LINE: u32 = 11;
const GLOBAL_TRAP_COL: u32 = 12;
const GLOBAL_TRAP_FILE_PTR: u32 = 15;
const GLOBAL_TRAP_FILE_LEN: u32 = 16;
const GLOBAL_TRAP_CALL_SITE: u32 = 17;
pub(super) const LIST_BUFFER: u32 = 12;
pub(super) const LIST_STRIDE: u32 = 16;
/// Where the payload of a list ends and, on the frame stack, its elements start.
const LIST_SIZE: u32 = 24;
const CLOSURE_CAPTURES: u32 = 8;
/// The end of the allocator's fixed memory, which the frame stack must not reach.
const STACK_LIMIT: i32 = 1056;
/// The frame stack ends and the static data starts here.
pub(super) const DATA_START: i32 = 1 << 20;
const NEWLINE: i32 = DATA_START;
/// Scratch memory for one host call.
const HOST_SCRATCH: i32 = 8;

// Generated at build time from the same Rust Unicode table as the native runtime.
include!(concat!(env!("OUT_DIR"), "/wasm_whitespace.rs"));
const UPPERCASE_TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wasm_uppercase.bin"));
const LOWERCASE_TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wasm_lowercase.bin"));
const CASE_CONTEXT_TABLE: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/wasm_case_context.bin"));
const CASE_ASCII_TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wasm_case_ascii.bin"));
const POW5_TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wasm_pow5.bin"));
const POW5_MIN_EXP: i32 = -342;
const POW5_MAX_EXP: i32 = 308;

#[derive(Clone, Copy, Default)]
struct UnicodeTables {
    upper: Option<i32>,
    lower: Option<i32>,
    context: Option<i32>,
    ascii: Option<i32>,
    final_sigma: Option<i32>,
    pow5: Option<i32>,
}

const EXPORT_FUNC: u8 = 0x00;
const EXPORT_MEMORY: u8 = 0x02;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(super) enum WasmValType {
    I32 = 0x7F,
    I64 = 0x7E,
    F32 = 0x7D,
    F64 = 0x7C,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct WasmFuncSig {
    pub(super) params: Vec<WasmValType>,
    pub(super) results: Vec<WasmValType>,
}

/// Output artifact produced by the WebAssembly (`wasm32-wasip2`) backend.
#[derive(Clone, Debug)]
pub struct WasmBinaryOutput {
    /// Executable Core WebAssembly 1.0 binary (`.wasm`).
    pub core_wasm: Vec<u8>,
    /// Component Model binary (`.component.wasm`, header `\0asm\x0d\x00\x01\x00`).
    pub component_wasm: Vec<u8>,
    /// Names of all exported functions in `core_wasm`.
    pub exported_functions: Vec<String>,
}

fn mlir_ty_to_wasm(ty: &MlirType) -> WasmValType {
    match ty {
        MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32 => WasmValType::I32,
        MlirType::I64 | MlirType::Index => WasmValType::I64,
        MlirType::I128 => WasmValType::I64,
        MlirType::F32 => WasmValType::F32,
        MlirType::F64 => WasmValType::F64,
        // All WASM32 linear-memory pointers, structs, lists, strings, memrefs are 32-bit offsets.
        MlirType::TensorDyn(_)
        | MlirType::MemRef0D(_)
        | MlirType::MemRefDyn(_)
        | MlirType::Vector { .. }
        | MlirType::AvocetObj
        | MlirType::AvocetStr
        | MlirType::AvocetList
        | MlirType::AvocetReuseToken
        | MlirType::AvocetTaskHandle
        | MlirType::AvocetPtr => WasmValType::I32,
    }
}

fn mlir_ty_to_wasm_parts(ty: &MlirType) -> Vec<WasmValType> {
    match ty {
        MlirType::I128 => vec![WasmValType::I64, WasmValType::I64],
        _ => vec![mlir_ty_to_wasm(ty)],
    }
}

#[derive(Default)]
struct ClosureTable {
    entries: HashMap<String, ClosureAdapter>,
    signatures: HashMap<WasmFuncSig, u32>,
}

struct ClosureAdapter {
    target: String,
    slot: u32,
    size: u32,
    captures: Vec<CaptureSlot>,
    descriptor: u32,
}

struct CaptureSlot {
    offset: u32,
    size: u32,
    signed: bool,
}

fn invoke_signature(operands: &[(MlirValue, MlirType)], result: &MlirType) -> WasmFuncSig {
    WasmFuncSig {
        params: operands
            .iter()
            .flat_map(|(_, ty)| mlir_ty_to_wasm_parts(ty))
            .collect(),
        results: mlir_ty_to_wasm_parts(result),
    }
}

impl ClosureTable {
    fn collect(&mut self, ops: &[MlirOp], intern: &mut impl FnMut(WasmFuncSig) -> u32) {
        for op in ops {
            if let MlirOp::AvocetGeneric {
                op_name,
                result,
                operands,
                ..
            } = op
                && op_name == "avocet.invoke"
                && let Some((_, ty)) = result
            {
                let sig = invoke_signature(operands, ty);
                self.signatures
                    .entry(sig.clone())
                    .or_insert_with(|| intern(sig));
            }
            for_each_region(op, |ops| self.collect(ops, intern));
        }
    }
}

impl ClosureAdapter {
    fn compile(
        &self,
        target: &MlirFunc,
        target_index: u32,
        imports: u32,
    ) -> Result<(WasmFuncSig, Vec<u8>), String> {
        use WasmValType::{I32, I64};
        let arity = target
            .params
            .len()
            .checked_sub(self.captures.len())
            .ok_or_else(|| format!("{}: invalid WASM closure capture count", target.name))?;
        let mut code = Vec::new();
        let mut params = vec![I32];
        for param in &target.params[..arity] {
            let first = params.len() as u32;
            if attr_true(&param.attrs, "wasm.owned_ref") {
                wasm_indexed(&mut code, 0x20, first);
                wasm_indexed(&mut code, 0x10, imports + FN_RC_INC);
            }
            for part in mlir_ty_to_wasm_parts(&param.ty) {
                wasm_indexed(&mut code, 0x20, params.len() as u32);
                params.push(part);
            }
        }
        for (capture, param) in self.captures.iter().zip(&target.params[arity..]) {
            let ty = &param.ty;
            if capture.size == 0 {
                code.extend([0x42, 0]); // unit
                continue;
            }
            if attr_true(&param.attrs, "wasm.owned_ref") {
                wasm_indexed(&mut code, 0x20, 0);
                wasm_load_typed(&mut code, ty, capture.offset);
                wasm_indexed(&mut code, 0x10, imports + FN_RC_INC);
            }
            for lane in 0..mlir_ty_to_wasm_parts(ty).len() as u32 {
                wasm_indexed(&mut code, 0x20, 0);
                let lane_ty = if *ty == MlirType::I128 {
                    &MlirType::I64
                } else {
                    ty
                };
                wasm_load_typed(&mut code, lane_ty, capture.offset + 8 * lane);
                match (ty, capture.signed) {
                    (MlirType::I8, true) => code.push(0xC0),  // i32.extend8_s
                    (MlirType::I16, true) => code.push(0xC1), // i32.extend16_s
                    _ => {}
                }
            }
        }
        wasm_indexed(&mut code, 0x10, target_index);
        let results = if let Some(ty) = &target.return_ty {
            mlir_ty_to_wasm_parts(ty)
        } else {
            code.extend([0x42, 0]); // MLIR's unit value
            vec![I64]
        };
        Ok((
            WasmFuncSig { params, results },
            finalize_wasm_body(&[], &code),
        ))
    }
}

fn mlir_memref_stride(ty: &MlirType) -> u32 {
    match ty {
        MlirType::I1 | MlirType::I8 => 1,
        MlirType::I16 => 2,
        MlirType::I32 | MlirType::F32 => 4,
        MlirType::I128 => 16,
        _ => 8,
    }
}

/// The bytes of a local's slot. A load or store has the type of the slot, which can be wider
/// than the layout of the Avocet type, and a return slot has no layout attribute.
fn alloca_size(attrs: &[(String, MlirAttr)]) -> u32 {
    let words = if attr_str(attrs, "ty") == Some("i128") {
        16
    } else {
        8
    };
    attr_int(attrs, "size").map_or(words, |size| words.max(size as u32))
}

/// Compiles a lowered single-threaded WASM [`MlirModule`] into an executable Core `.wasm`
/// binary AND a WASI Component Model `.component.wasm` binary.
/// One resolved call-site table entry for the WASM backend (RFC-0026).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WasmCallSite {
    pub id: u32,
    pub line: u32,
    pub col: u32,
    pub file: String,
}

fn intern_raw_bytes(
    data: &mut Vec<u8>,
    cache: &mut HashMap<String, (i32, i32)>,
    text: &str,
) -> (i32, i32) {
    if text.is_empty() {
        return (0, 0);
    }
    if let Some(&entry) = cache.get(text) {
        return entry;
    }
    let ptr = DATA_START + data.len() as i32;
    let bytes = text.as_bytes();
    data.extend_from_slice(bytes);
    let entry = (ptr, bytes.len() as i32);
    cache.insert(text.to_string(), entry);
    entry
}

pub fn emit_wasm_binaries(
    module: &MlirModule,
    wit: &WitGenerationReport,
) -> Result<WasmBinaryOutput, String> {
    emit_wasm_module(module, wit, &HashMap::new(), ReleaseTable::default(), &[])
        .map_err(|err| err.to_string())
}

pub(crate) fn emit_wasm_module(
    module: &MlirModule,
    wit: &WitGenerationReport,
    enum_tags: &HashMap<String, i32>,
    mut release: ReleaseTable,
    call_sites: &[WasmCallSite],
) -> Result<WasmBinaryOutput, crate::WasmError> {
    use WasmValType::{I32, I64};
    let heap_stats = std::env::var_os("AVOCET_WASM_HEAP_STATS").is_some_and(|v| v == "1");
    let runtime = if heap_stats { RUNTIME_STATS } else { RUNTIME };
    let mut sig_pool: Vec<WasmFuncSig> = Vec::new();
    let mut sig_map: HashMap<WasmFuncSig, u32> = HashMap::new();
    let mut intern_sig = |sig: WasmFuncSig| -> u32 {
        if let Some(&idx) = sig_map.get(&sig) {
            idx
        } else {
            let idx = sig_pool.len() as u32;
            sig_map.insert(sig.clone(), idx);
            sig_pool.push(sig);
            idx
        }
    };

    let uses = |is_builtin: fn(&str) -> bool| {
        module.functions.iter().any(|func| {
            func.blocks
                .iter()
                .any(|block| uses_builtin(&block.ops, is_builtin))
        })
    };
    // A program reports its traps on standard error. A library that prints nothing has no such
    // import, so a host can use it without WASI; there the trap function's name and the exported
    // globals carry the diagnostic.
    let has_stdio = heap_stats
        || module.functions.iter().any(is_program_entry)
        || uses(|name| matches!(name, "$print" | "$println"));
    let has_system = uses(|name| wasm_system::operation(name).is_some());
    let sys_index = has_system.then_some(u32::from(has_stdio));
    let imports = u32::from(has_stdio) + u32::from(has_system);
    let fd_write_sig = has_stdio.then(|| {
        intern_sig(WasmFuncSig {
            params: vec![WasmValType::I32; 4],
            results: vec![WasmValType::I32],
        })
    });
    let system_sig = has_system.then(|| {
        intern_sig(WasmFuncSig {
            params: vec![I32, I32, I32, I32, I32, I64, I32],
            results: vec![],
        })
    });
    let mut data = vec![b'\n'];
    let mut trap_texts = 0;
    let mut file_cache: HashMap<String, (i32, i32)> = HashMap::new();
    let mut call_site_table_addr = 0;
    let mut call_site_count = 0;
    if has_stdio {
        trap_texts = DATA_START + data.len() as i32;
        data.extend_from_slice(RUNTIME_TEXTS);
        if !call_sites.is_empty() {
            let mut resolved = Vec::with_capacity(call_sites.len());
            for site in call_sites {
                let (file_ptr, file_len) = intern_raw_bytes(&mut data, &mut file_cache, &site.file);
                resolved.push((
                    site.id,
                    site.line,
                    site.col,
                    file_ptr as u32,
                    file_len as u32,
                ));
            }
            data.resize(data.len().next_multiple_of(4), 0);
            call_site_table_addr = DATA_START + data.len() as i32;
            call_site_count = resolved.len() as i32;
            for (id, line, col, file_ptr, file_len) in resolved {
                data.extend_from_slice(&id.to_le_bytes());
                data.extend_from_slice(&line.to_le_bytes());
                data.extend_from_slice(&col.to_le_bytes());
                data.extend_from_slice(&file_ptr.to_le_bytes());
                data.extend_from_slice(&file_len.to_le_bytes());
            }
        }
    }
    let uses_method = |method| {
        module.functions.iter().any(|f| {
            f.blocks
                .iter()
                .any(|bb| uses_string_method(&bb.ops, method))
        })
    };
    let mut add_table = |table: &[u8]| {
        let offset = (DATA_START as usize + data.len()).next_multiple_of(8);
        data.resize(offset - DATA_START as usize, 0);
        data.extend_from_slice(table);
        offset as i32
    };
    let upper = uses_method("to_upper").then(|| add_table(UPPERCASE_TABLE));
    let uses_lower = uses_method("to_lower");
    let tables = UnicodeTables {
        upper,
        lower: uses_lower.then(|| add_table(LOWERCASE_TABLE)),
        context: uses_lower.then(|| add_table(CASE_CONTEXT_TABLE)),
        ascii: uses_lower.then(|| add_table(CASE_ASCII_TABLE)),
        final_sigma: uses_lower.then(|| add_table("ς".as_bytes())),
        pow5: uses_method("__to_float").then(|| add_table(POW5_TABLE)),
    };

    let mut func_type_indices: Vec<u32> = Vec::new();
    let mut code_bodies: Vec<Vec<u8>> = Vec::new();

    for function in runtime {
        func_type_indices.push(intern_sig(WasmFuncSig {
            params: function.params.to_vec(),
            results: function.results.to_vec(),
        }));
    }
    let user_function_start = runtime.len() as u32 + imports;

    // Index all user functions by name -> (wasm_func_idx, signature).
    let mut fn_index_map: HashMap<String, (u32, WasmFuncSig)> = HashMap::new();
    for (i, f) in module.functions.iter().enumerate() {
        let params: Vec<WasmValType> = f
            .params
            .iter()
            .flat_map(|p| mlir_ty_to_wasm_parts(&p.ty))
            .collect();
        let results: Vec<WasmValType> =
            f.return_ty.iter().flat_map(mlir_ty_to_wasm_parts).collect();
        let sig = WasmFuncSig { params, results };
        let type_idx = intern_sig(sig.clone());
        func_type_indices.push(type_idx);
        fn_index_map.insert(f.name.clone(), (user_function_start + i as u32, sig));
    }

    let mut closures = ClosureTable::default();
    for f in &module.functions {
        for bb in &f.blocks {
            closures.collect(&bb.ops, &mut intern_sig);
        }
    }

    // Compile each user `MlirFunc` to valid Core WASM bytecode. Every function's unsupported
    // operations are reported, so an operation inside a generated equality function (such as
    // Map equality) reaches the diagnostic even when its caller fails too.
    let mut errors = Vec::new();
    for f in &module.functions {
        match compile_mlir_func_to_wasm(
            f,
            &fn_index_map,
            enum_tags,
            imports,
            sys_index,
            has_stdio,
            &mut data,
            &mut file_cache,
            &mut release,
            tables,
            &mut closures,
        ) {
            Ok(body) => code_bodies.push(body),
            Err(error) => errors.push(error),
        }
    }
    if !errors.is_empty() {
        return Err(crate::WasmError::Lowering(errors.join("\n")));
    }

    let adapter_start = user_function_start + code_bodies.len() as u32;
    let mut adapters: Vec<_> = closures.entries.values().collect();
    adapters.sort_by_key(|adapter| adapter.slot);
    for adapter in &adapters {
        let target =
            &module.functions[(fn_index_map[&adapter.target].0 - user_function_start) as usize];
        let target_index = fn_index_map[&adapter.target].0;
        let (sig, code) = adapter.compile(target, target_index, imports)?;
        func_type_indices.push(intern_sig(sig));
        code_bodies.push(code);
    }

    let (resolve, world) = parse_component_wit(&wit.wit_text, false)?;
    let wrappers = crate::wasm_canonical::export_wrappers(
        &resolve,
        world,
        imports,
        &wit.inline_variant_cases,
        |name| {
            let core_name = wit.core_exports.get(name)?;
            let function = module.functions.iter().find(|f| &f.name == core_name)?;
            let (index, _) = fn_index_map.get(core_name)?;
            let releases = release.export(core_name, &mut data)?;
            Some((*index, function, releases))
        },
    )?;
    let mut canonical_exports = Vec::new();
    for (name, sig, code) in wrappers {
        canonical_exports.push((name, user_function_start + code_bodies.len() as u32));
        func_type_indices.push(intern_sig(sig));
        code_bodies.push(code);
    }

    // A counting build reports its heap when `main` returns.
    let mut report_start = None;
    if heap_stats && let Some((main, sig)) = fn_index_map.get("main") {
        report_start = Some(user_function_start + code_bodies.len() as u32);
        let mut code = Vec::new();
        wasm_indexed(&mut code, 0x10, *main);
        code.extend(sig.results.iter().map(|_| 0x1A));
        wasm_indexed(&mut code, 0x10, imports + FN_HEAP_REPORT);
        func_type_indices.push(intern_sig(WasmFuncSig {
            params: vec![],
            results: vec![],
        }));
        code_bodies.push(finalize_wasm_body(&[], &code));
    }
    let runtime_bodies = runtime_bodies(runtime, imports, has_stdio, &code_bodies)?;

    // Assemble Core WebAssembly 1.0 binary sections.
    let mut wasm = Vec::with_capacity(4096);
    wasm.extend_from_slice(&WASM_CORE_HEADER);

    // Section 1: Type Section
    let mut type_sec = Vec::new();
    write_u32_leb(&mut type_sec, sig_pool.len() as u32);
    for sig in &sig_pool {
        type_sec.push(0x60); // functype
        write_u32_leb(&mut type_sec, sig.params.len() as u32);
        for &p in &sig.params {
            type_sec.push(p as u8);
        }
        write_u32_leb(&mut type_sec, sig.results.len() as u32);
        for &r in &sig.results {
            type_sec.push(r as u8);
        }
    }
    write_section(&mut wasm, SEC_TYPE, &type_sec);

    if imports != 0 {
        let mut payload = vec![imports as u8];
        for (module, function, signature) in [
            ("wasi_snapshot_preview1", "fd_write", fd_write_sig),
            (wasm_system::INTERFACE, "call", system_sig),
        ] {
            if let Some(signature) = signature {
                write_name(&mut payload, module);
                write_name(&mut payload, function);
                payload.push(0);
                write_u32_leb(&mut payload, signature);
            }
        }
        write_section(&mut wasm, SEC_IMPORT, &payload);
    }

    // Section 3: Function Section
    let mut fn_sec = Vec::new();
    write_u32_leb(&mut fn_sec, func_type_indices.len() as u32);
    for &ti in &func_type_indices {
        write_u32_leb(&mut fn_sec, ti);
    }
    write_section(&mut wasm, SEC_FUNCTION, &fn_sec);

    if !adapters.is_empty() {
        let mut table = vec![1, 0x70, 0]; // one funcref table, minimum only
        write_u32_leb(&mut table, adapters.len() as u32);
        write_section(&mut wasm, SEC_TABLE, &table);
    } else if !closures.signatures.is_empty() {
        // An indirect call can appear in a function whose callers are absent from the module.
        write_section(&mut wasm, SEC_TABLE, &[1, 0x70, 0, 0]);
    }

    // Static strings are kept in the data segment and never reference counted.
    let data_end = u32::try_from(data.len())
        .ok()
        .and_then(|len| len.checked_add(DATA_START as u32))
        .ok_or("WASM static data exceeds the address space")?;
    let heap_start = data_end
        .checked_next_multiple_of(8)
        .ok_or("WASM static data leaves no space for the heap")?;
    let mut mem_sec = vec![1, 0]; // one linear memory, minimum only
    write_u32_leb(&mut mem_sec, heap_start.div_ceil(65536));
    write_section(&mut wasm, SEC_MEMORY, &mem_sec);

    // The globals of `wasm_runtime.wat`, in its order.
    let heap_start = i64::from(heap_start);
    let mut globals = vec![
        (I32, true, heap_start),
        (I32, false, heap_start),
        (I64, true, 0),
        (I64, true, 0),
        (I32, true, 0),
        (I32, true, 0),
        (I32, true, 0),
        (I64, true, 1),
        (I32, true, i64::from(DATA_START)),
        (I32, true, 0),
        (I32, false, i64::from(trap_texts)),
        (I32, true, 0),
        (I32, true, 0),
        (I32, false, i64::from(call_site_table_addr)),
        (I32, false, i64::from(call_site_count)),
        (I32, true, 0),
        (I32, true, 0),
        (I32, true, 0),
    ];
    if heap_stats {
        globals.extend([(I64, true, 0); 5]);
    }
    let mut glob_sec = vec![globals.len() as u8];
    for (ty, mutable, value) in globals {
        glob_sec.extend([ty as u8, u8::from(mutable)]);
        if ty == I32 {
            wasm_i32(&mut glob_sec, value as i32);
        } else {
            glob_sec.push(0x42);
            write_i64_leb(&mut glob_sec, value);
        }
        glob_sec.push(0x0B);
    }
    write_section(&mut wasm, SEC_GLOBAL, &glob_sec);

    // Section 7: Export Section (`memory`, `cabi_realloc`, and every non-private `pub fn`)
    let mut exports: Vec<(String, u8, u32)> = vec![
        ("memory".to_string(), EXPORT_MEMORY, 0),
        ("avocet.trap.code".into(), 0x03, 6),
        ("E3023.index_out_of_bounds.index".into(), 0x03, 2),
        ("E3023.index_out_of_bounds.len".into(), 0x03, 3),
        ("E3023.index_out_of_bounds.line".into(), 0x03, 4),
        ("E3023.index_out_of_bounds.col".into(), 0x03, 5),
        ("cabi_realloc".to_string(), EXPORT_FUNC, imports),
    ];
    let mut seen_export_names: BTreeSet<String> =
        BTreeSet::from(["memory".to_string(), "cabi_realloc".to_string()]);
    let mut exported_functions = Vec::new();

    for (i, f) in module.functions.iter().enumerate() {
        // A generated function (`$requires$...`) is not part of the module's interface.
        if f.is_private || f.name.starts_with('$') {
            continue;
        }
        let fn_idx = user_function_start + i as u32;
        if is_program_entry(f) && seen_export_names.insert("_start".to_string()) {
            exports.push((
                "_start".to_string(),
                EXPORT_FUNC,
                report_start.unwrap_or(fn_idx),
            ));
        }
        if seen_export_names.insert(f.name.clone()) {
            exports.push((f.name.clone(), EXPORT_FUNC, fn_idx));
            exported_functions.push(f.name.clone());
        }
        let kebab = wit_fn_ident(&f.name);
        if kebab != f.name && seen_export_names.insert(kebab.clone()) {
            exports.push((kebab.clone(), EXPORT_FUNC, fn_idx));
            exported_functions.push(kebab);
        }
    }

    for (name, index) in canonical_exports {
        exports.push((name, EXPORT_FUNC, index));
    }

    let mut exp_sec = Vec::new();
    write_u32_leb(&mut exp_sec, exports.len() as u32);
    for (name, kind, idx) in &exports {
        write_name(&mut exp_sec, name);
        exp_sec.push(*kind);
        write_u32_leb(&mut exp_sec, *idx);
    }
    write_section(&mut wasm, SEC_EXPORT, &exp_sec);

    if !adapters.is_empty() {
        let mut elements = vec![1, 0]; // one active segment for table 0
        wasm_i32(&mut elements, 0);
        elements.push(0x0B);
        write_u32_leb(&mut elements, adapters.len() as u32);
        for adapter in adapters {
            write_u32_leb(&mut elements, adapter_start + adapter.slot);
        }
        write_section(&mut wasm, SEC_ELEMENT, &elements);
    }

    // Section 10: Code Section
    let mut code_sec = Vec::new();
    write_u32_leb(
        &mut code_sec,
        (runtime_bodies.len() + code_bodies.len()) as u32,
    );
    for body in runtime_bodies.iter().chain(&code_bodies) {
        write_u32_leb(&mut code_sec, body.len() as u32);
        code_sec.extend_from_slice(body);
    }
    write_section(&mut wasm, SEC_CODE, &code_sec);

    let mut data_sec = vec![1, 0]; // one active data segment, memory 0
    wasm_i32(&mut data_sec, DATA_START);
    data_sec.push(0x0B);
    write_u32_leb(&mut data_sec, data.len() as u32);
    data_sec.extend(data);
    write_section(&mut wasm, SEC_DATA, &data_sec);

    // Section 0: Custom Section `"avocet.wit"` embedding the generated WIT specification
    let mut wit_sec = Vec::new();
    write_name(&mut wit_sec, "avocet.wit");
    wit_sec.extend_from_slice(wit.wit_text.as_bytes());
    write_section(&mut wasm, SEC_CUSTOM, &wit_sec);

    // The frame of a trap function names the diagnostic in a backtrace.
    let mut trap_names = [
        (FN_TRAP_CONTRACT, "E3012: contract_unmet"),
        (FN_TRAP_ENSURES, "E3013: postcondition_failed"),
        (FN_TRAP_INVARIANT, "E3014: invariant_failed"),
        (FN_TRAP_OVERFLOW, "E3021: integer_overflow"),
        (FN_TRAP_DIV_ZERO, "E3020: division_by_zero"),
        (FN_TRAP_SHIFT, "E3024: invalid_shift_count"),
        (FN_TRAP_CLAMP, "E3025: invalid_clamp_bounds"),
        (FN_TRAP_BOUNDS, "E3023: index_out_of_bounds"),
        (FN_TRAP_POOL_ID, "E3026: pool_identity_exhausted"),
        (FN_TRAP_POOL_SLOT, "E3026: pool_slot_identity_exhausted"),
        (FN_TRAP_MAP_KEY, "E3099: map key not found"),
        (FN_TRAP_ASSERT, "assertion_failed"),
        (FN_TRAP_STACK, "stack_overflow"),
        (FN_TRAP_MEMORY, "out_of_memory"),
    ];
    trap_names.sort_unstable(); // a name map is in the order of the indices
    let mut names = Vec::new();
    write_u32_leb(&mut names, trap_names.len() as u32);
    for (index, name) in trap_names {
        write_u32_leb(&mut names, imports + index);
        write_name(&mut names, name);
    }
    let mut name_section = Vec::new();
    write_name(&mut name_section, "name");
    write_section(&mut name_section, 1, &names); // function names subsection
    write_section(&mut wasm, SEC_CUSTOM, &name_section);

    wasmparser::Validator::new()
        .validate_all(&wasm)
        .map_err(|error| {
            let offset = error.offset();
            let function = wasmparser::Parser::new(0)
                .parse_all(&wasm)
                .filter_map(Result::ok)
                .filter_map(|payload| match payload {
                    wasmparser::Payload::CodeSectionEntry(body) => Some(body.range()),
                    _ => None,
                })
                .position(|range| range.start <= offset && offset < range.end);
            format!("invalid Core WASM module in function body {function:?}: {error:?}")
        })?;
    let component_wasm = wrap_as_wasm_component(&wasm, &wit.wit_text)?;

    Ok(WasmBinaryOutput {
        core_wasm: wasm,
        component_wasm,
        exported_functions,
    })
}

fn parse_component_wit(
    text: &str,
    system: bool,
) -> Result<(wit_parser::Resolve, wit_parser::WorldId), String> {
    let mut resolve = wit_parser::Resolve::default();
    let mut input = text.to_owned();
    if system {
        resolve
            .push_str("system.wit", wasm_system::WIT)
            .map_err(|e| format!("{e:#}"))?;
        let body = input.rfind('{').ok_or("expected a WIT world body")?;
        input.insert_str(
            body + 1,
            &format!("\n    import {};", wasm_system::INTERFACE),
        );
    }
    let package = resolve
        .push_str("avocet.wit", &input)
        .map_err(|e| format!("{e:#}"))?;
    let world = resolve
        .select_world(package, None)
        .map_err(|e| format!("{e:#}"))?;
    Ok((resolve, world))
}

/// Validates WIT types against the core exports and encodes canonical lifts for them.
pub fn wrap_as_wasm_component(core_wasm: &[u8], wit_text: &str) -> Result<Vec<u8>, String> {
    use wasi_preview1_component_adapter_provider::{
        WASI_SNAPSHOT_PREVIEW1_ADAPTER_NAME, WASI_SNAPSHOT_PREVIEW1_COMMAND_ADAPTER,
        WASI_SNAPSHOT_PREVIEW1_REACTOR_ADAPTER,
    };

    let mut wasi = false;
    let mut system = false;
    let mut command = false;
    for payload in wasmparser::Parser::new(0).parse_all(core_wasm) {
        match payload.map_err(|e| e.to_string())? {
            wasmparser::Payload::ImportSection(section) => {
                for import in section {
                    match import.map_err(|e| e.to_string())?.module {
                        WASI_SNAPSHOT_PREVIEW1_ADAPTER_NAME => wasi = true,
                        wasm_system::INTERFACE => system = true,
                        _ => {}
                    }
                }
            }
            wasmparser::Payload::ExportSection(section) => {
                for export in section {
                    if export.map_err(|e| e.to_string())?.name == "_start" {
                        command = true;
                    }
                }
            }
            _ => {}
        }
    }

    let (resolve, world) = parse_component_wit(wit_text, system)?;
    let mut input = core_wasm.to_vec();
    wit_component::embed_component_metadata(
        &mut input,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .map_err(|e| format!("{e:#}"))?;

    let mut encoder = wit_component::ComponentEncoder::default()
        .module(&input)
        .map_err(|e| format!("{e:#}"))?
        .validate(true);
    if wasi || command {
        let adapter = if command {
            WASI_SNAPSHOT_PREVIEW1_COMMAND_ADAPTER
        } else {
            WASI_SNAPSHOT_PREVIEW1_REACTOR_ADAPTER
        };
        encoder = encoder
            .adapter(WASI_SNAPSHOT_PREVIEW1_ADAPTER_NAME, adapter)
            .map_err(|e| format!("{e:#}"))?;
    }
    let component = encoder.encode().map_err(|e| format!("{e:#}"))?;
    if system {
        wasm_system::link(component)
    } else {
        Ok(component)
    }
}

/// The number of a type in the runtime's trap messages, where 0 is not a type.
fn type_code(attrs: &[(String, MlirAttr)], key: &str) -> i32 {
    attr_str(attrs, key).map_or(0, |ty| crate::llvm_lower::numeric_type_code(ty) as i32)
}

/// Whether `function` is the `main` that a command exports as `_start`.
fn is_program_entry(function: &MlirFunc) -> bool {
    function.name == "main"
        && !function.is_private
        && function.params.is_empty()
        && function.return_ty.is_none()
}

/// The bodies of the runtime functions. One that no code in `bodies` reaches only traps, so a
/// module holds the code of the runtime it uses and every function keeps its index. Without
/// `has_stdio` there is no `fd_write` to call and the functions that report a trap do nothing.
fn runtime_bodies(
    runtime: &[RuntimeFn],
    imports: u32,
    has_stdio: bool,
    bodies: &[Vec<u8>],
) -> Result<Vec<Vec<u8>>, String> {
    let silent = |index: u32| {
        !has_stdio
            && matches!(
                index,
                FN_REPORT
                    | FN_REPORT_CONTRACT
                    | FN_REPORT_SIMPLE_TRAP
                    | FN_REPORT_SHIFT
                    | FN_REPORT_CLAMP
                    | FN_REPORT_BOUNDS
                    | FN_REPORT_SITE
                    | FN_REPORT_CALLER
                    | FN_PRINT_TEXT
                    | FN_PRINT_LOC
                    | FN_PRINT_ENTRY_LOC
            )
    };
    let mut pending = vec![FN_CABI_REALLOC]; // an export
    for body in bodies {
        let body = wasmparser::FunctionBody::new(wasmparser::BinaryReader::new(body, 0));
        for operator in body.get_operators_reader().map_err(|e| e.to_string())? {
            if let wasmparser::Operator::Call { function_index } =
                operator.map_err(|e| e.to_string())?
            {
                pending.extend(function_index.checked_sub(imports));
            }
        }
    }
    let mut used = vec![false; runtime.len()];
    while let Some(index) = pending.pop() {
        if let Some(used) = used.get_mut(index as usize)
            && !std::mem::replace(used, true)
            && !silent(index)
        {
            pending.extend(runtime[index as usize].callees());
        }
    }
    Ok(runtime
        .iter()
        .zip(used)
        .zip(0..)
        .map(|((function, used), index)| {
            if silent(index) {
                vec![0, 0x0B] // no locals; end
            } else if used {
                function.encode(imports)
            } else {
                vec![0, 0x00, 0x0B] // no locals; unreachable; end
            }
        })
        .collect())
}

// ============================================================================
// MLIR Function -> Core WebAssembly Bytecode Compiler
// ============================================================================

struct WasmFnCompiler<'a> {
    trap_site: (u32, u32),
    call_site_param: Option<MlirValue>,
    source_file: (i32, i32),
    fn_index_map: &'a HashMap<String, (u32, WasmFuncSig)>,
    enum_tags: &'a HashMap<String, i32>,
    imports: u32,
    sys_index: Option<u32>,
    data: &'a mut Vec<u8>,
    release: &'a mut ReleaseTable,
    closures: &'a mut ClosureTable,
    unicode_tables: UnicodeTables,
    /// The size of the function's part of the frame stack, the offset in it of each object and
    /// slot by SSA name, and the local that holds its address.
    frame_size: u32,
    frame_slots: HashMap<String, u32>,
    frame: u32,
    locals: HashMap<String, Vec<(u32, WasmValType)>>,
    extra_local_types: Vec<WasmValType>,
    param_count: u32,
    code: Vec<u8>,
    /// Operations this backend cannot compile; any entry fails the build (WASM-2).
    unsupported: Vec<String>,
    /// Scalar `memref.alloca` slots kept in WASM locals, with their element types
    /// (see [`register_scalar_slots`]).
    register_slots: HashMap<String, MlirType>,
}

impl<'a> WasmFnCompiler<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        func: &MlirFunc,
        fn_index_map: &'a HashMap<String, (u32, WasmFuncSig)>,
        enum_tags: &'a HashMap<String, i32>,
        imports: u32,
        sys_index: Option<u32>,
        has_stdio: bool,
        data: &'a mut Vec<u8>,
        file_cache: &mut HashMap<String, (i32, i32)>,
        release: &'a mut ReleaseTable,
        unicode_tables: UnicodeTables,
        closures: &'a mut ClosureTable,
    ) -> Self {
        let mut locals = HashMap::new();
        let mut param_count = 0u32;
        for p in &func.params {
            let parts = mlir_ty_to_wasm_parts(&p.ty)
                .into_iter()
                .map(|ty| {
                    let lane = (param_count, ty);
                    param_count += 1;
                    lane
                })
                .collect();
            locals.insert(p.value.0.clone(), parts);
        }
        let call_site_param = attr_int(&func.attrs, "avocet.call_site_param")
            .and_then(|idx| usize::try_from(idx).ok())
            .and_then(|idx| func.params.get(idx))
            .map(|p| p.value.clone());
        let source_file = if has_stdio && call_site_param.is_some() {
            attr_str(&func.attrs, "avocet.source_file")
                .map_or((0, 0), |file| intern_raw_bytes(data, file_cache, file))
        } else {
            (0, 0)
        };
        let register_slots = register_scalar_slots(func);
        let mut compiler = Self {
            trap_site: (0, 0),
            call_site_param,
            source_file,
            fn_index_map,
            enum_tags,
            imports,
            sys_index,
            data,
            release,
            closures,
            unicode_tables,
            frame_size: 0,
            frame_slots: HashMap::new(),
            frame: 0,
            locals,
            extra_local_types: Vec::new(),
            param_count,
            code: Vec::with_capacity(256),
            unsupported: Vec::new(),
            register_slots,
        };
        for bb in &func.blocks {
            compiler.plan_frame(&bb.ops);
        }
        compiler.enter_frame();
        compiler
    }

    /// Gives every object and slot of `ops` that lives on the frame stack its place.
    fn plan_frame(&mut self, ops: &[MlirOp]) {
        for op in ops {
            let slot = match op {
                MlirOp::MemRefAlloca { result, elem_ty }
                    if !self.register_slots.contains_key(&result.0) =>
                {
                    Some((result, 0, mlir_memref_stride(elem_ty)))
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((result, _)),
                    operands,
                    attrs,
                } => {
                    let size = |key| attr_int(attrs, key).map_or(8, |size| size.max(1) as u32);
                    match op_name.as_str() {
                        "avocet.alloca" => Some((result, 0, alloca_size(attrs))),
                        "avocet.stack_struct" => Some((result, 8, size("size"))),
                        "avocet.stack_list" => Some((
                            result,
                            8,
                            LIST_SIZE + (operands.len() as u32).saturating_mul(size("stride")),
                        )),
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some((result, header, size)) = slot {
                self.frame_slots
                    .insert(result.0.clone(), self.frame_size + header);
                self.frame_size = self
                    .frame_size
                    .saturating_add(header)
                    .saturating_add(size.min(1 << 24))
                    .next_multiple_of(8);
            }
            for_each_region(op, |inner| self.plan_frame(inner));
        }
    }

    fn enter_frame(&mut self) {
        if self.frame_size == 0 {
            return;
        }
        self.frame = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x23, GLOBAL_STACK_POINTER);
        wasm_i32(&mut self.code, self.frame_size as i32);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, self.frame);
        wasm_i32(&mut self.code, STACK_LIMIT);
        self.code.push(0x48); // i32.lt_s: a large frame gives a negative address
        self.emit_trap_if(FN_TRAP_STACK);
        wasm_indexed(&mut self.code, 0x20, self.frame);
        wasm_indexed(&mut self.code, 0x24, GLOBAL_STACK_POINTER);
    }

    /// Gives back the frame before a return, whose value may already be on the operand stack.
    fn leave_frame(&mut self) {
        if self.frame_size != 0 {
            wasm_indexed(&mut self.code, 0x20, self.frame);
            wasm_i32(&mut self.code, self.frame_size as i32);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x24, GLOBAL_STACK_POINTER);
        }
    }

    /// Sets `result` to the address of its place on the frame stack.
    fn emit_frame_address(&mut self, result: &MlirValue) {
        let offset = self.frame_slots.get(&result.0).copied();
        wasm_indexed(&mut self.code, 0x20, self.frame);
        wasm_i32(&mut self.code, offset.unwrap_or_default() as i32);
        self.code.push(0x6A);
        self.emit_set(result, WasmValType::I32);
    }

    /// A slot that holds zero, as a value of its type that needs no release.
    fn emit_frame_slot(&mut self, result: &MlirValue, size: u32) {
        self.emit_frame_address(result);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 0);
        wasm_i32(&mut self.code, size as i32);
        self.code.extend([0xFC, 11, 0]); // memory.fill
    }

    /// Releases the reference in `value`, an object of the Avocet type `ty`.
    fn emit_release(&mut self, value: &MlirValue, ty: &str) {
        self.emit_get(value, WasmValType::I32);
        self.emit_descriptor(ty);
        self.call_runtime(FN_RELEASE);
    }

    fn emit_descriptor(&mut self, ty: &str) {
        let descriptor = self.release.descriptor(ty, self.data);
        if descriptor.is_none() {
            self.unsupported.push(format!("release of type {ty}"));
        }
        wasm_i32(&mut self.code, descriptor.unwrap_or_default() as i32);
    }

    fn emit_closure(
        &mut self,
        result: &MlirValue,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
    ) {
        let Some(target) =
            attr_str(attrs, "target").filter(|target| self.fn_index_map.contains_key(*target))
        else {
            self.unsupported.push(format!(
                "avocet.closure_new: missing target {:?}",
                attr_str(attrs, "target")
            ));
            return;
        };
        if !self.closures.entries.contains_key(target) {
            let size = CLOSURE_CAPTURES + self.layout_attr("avocet.closure_new", attrs, "size");
            let mut captures = Vec::new();
            let mut fields = Vec::new();
            for i in 0..operands.len() {
                let offset = CLOSURE_CAPTURES
                    + self.layout_attr("avocet.closure_new", attrs, &format!("field_offset_{i}"));
                let size =
                    self.layout_attr("avocet.closure_new", attrs, &format!("value_size_{i}"));
                let signed = matches!(
                    attr_str(attrs, &format!("capture_type_{i}")),
                    Some("i8" | "i16")
                );
                if let Some(ty) = attr_str(attrs, &format!("capture_release_{i}")) {
                    fields.push((offset as usize, ty.to_string()));
                }
                captures.push(CaptureSlot {
                    offset,
                    size,
                    signed,
                });
            }
            let Some(descriptor) = self.release.closure_fields(&fields, self.data) else {
                self.unsupported.push(format!(
                    "avocet.closure_new: cannot release captures of '{target}'"
                ));
                return;
            };
            let slot = self.closures.entries.len() as u32;
            self.closures.entries.insert(
                target.to_string(),
                ClosureAdapter {
                    target: target.to_string(),
                    slot,
                    size,
                    captures,
                    descriptor,
                },
            );
        }

        let entry = &self.closures.entries[target];
        let (size, slot, descriptor) = (entry.size, entry.slot, entry.descriptor);
        let offsets: Vec<_> = entry
            .captures
            .iter()
            .map(|capture| (capture.offset, capture.size))
            .collect();
        wasm_i32(&mut self.code, size as i32);
        self.call_runtime(FN_ALLOC);
        self.emit_set(result, WasmValType::I32);
        for (offset, value) in [(0, slot), (4, descriptor)] {
            self.emit_get(result, WasmValType::I32);
            wasm_i32(&mut self.code, value as i32);
            self.emit_wasm_store(WasmValType::I32, offset);
        }
        for ((value, ty), (offset, size)) in operands.iter().zip(offsets) {
            if size != 0 {
                self.emit_store_typed(result, value, ty, offset);
            }
        }
    }

    fn emit_invoke(&mut self, result: &(MlirValue, MlirType), operands: &[(MlirValue, MlirType)]) {
        let (value, ty) = result;
        let sig = invoke_signature(operands, ty);
        let type_index = self.closures.signatures[&sig];
        for (arg, ty) in operands {
            self.emit_get_typed(arg, ty);
        }
        self.emit_get(&operands[0].0, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I32, 0);
        wasm_indexed(&mut self.code, 0x11, type_index); // call_indirect
        self.code.push(0); // table 0
        self.emit_set_typed(value, ty);
    }

    /// Releases a local that holds an object without managed contents.
    fn emit_release_plain(&mut self, local: u32) {
        wasm_indexed(&mut self.code, 0x20, local);
        self.call_runtime(FN_DROP_PLAIN);
    }

    /// A new value name for intermediate results.
    fn temp_value(&mut self, ty: &MlirType) -> MlirValue {
        let value = MlirValue(format!("wasm.temp{}", self.extra_local_types.len()));
        self.alloc_typed_local(&value.0, ty);
        value
    }

    /// The function body, or an error naming every operation the backend could not compile.
    fn finish(mut self, func_name: &str) -> Result<Vec<u8>, String> {
        if self.unsupported.is_empty() {
            return Ok(finalize_wasm_body(&self.extra_local_types, &self.code));
        }
        self.unsupported.sort();
        self.unsupported.dedup();
        Err(format!(
            "{func_name}: unsupported wasm32-wasip2 operations: {}",
            self.unsupported.join(", ")
        ))
    }

    fn alloc_local(&mut self, name: &str, ty: WasmValType) -> u32 {
        if let Some(parts) = self.locals.get(name) {
            return parts.first().map_or(0, |(idx, _)| *idx);
        }
        let idx = self.param_count + self.extra_local_types.len() as u32;
        self.extra_local_types.push(ty);
        self.locals.insert(name.to_string(), vec![(idx, ty)]);
        idx
    }

    fn alloc_typed_local(&mut self, name: &str, ty: &MlirType) {
        if self.locals.contains_key(name) {
            return;
        }
        let parts = mlir_ty_to_wasm_parts(ty)
            .into_iter()
            .map(|ty| {
                let idx = self.param_count + self.extra_local_types.len() as u32;
                self.extra_local_types.push(ty);
                (idx, ty)
            })
            .collect();
        self.locals.insert(name.to_string(), parts);
    }

    fn alloc_anon_local(&mut self, ty: WasmValType) -> u32 {
        let idx = self.param_count + self.extra_local_types.len() as u32;
        self.extra_local_types.push(ty);
        idx
    }

    fn emit_get(&mut self, v: &MlirValue, expected_ty: WasmValType) {
        if let Some((idx, actual_ty)) = self.locals.get(&v.0).and_then(|parts| parts.first()) {
            self.code.push(0x20); // local.get
            write_u32_leb(&mut self.code, *idx);
            self.emit_coerce(*actual_ty, expected_ty);
        } else {
            self.unsupported.push(format!("unresolved value {}", v.0));
        }
    }

    fn emit_get_lane(&mut self, value: &MlirValue, lane: usize) {
        if let Some((idx, _)) = self.locals.get(&value.0).and_then(|parts| parts.get(lane)) {
            self.code.push(0x20);
            write_u32_leb(&mut self.code, *idx);
        } else {
            self.unsupported
                .push(format!("unresolved value lane {lane} for {}", value.0));
        }
    }

    fn emit_get_typed(&mut self, value: &MlirValue, ty: &MlirType) {
        if *ty != MlirType::I128 {
            self.emit_get(value, mlir_ty_to_wasm(ty));
            return;
        }
        if let Some(parts) = self.locals.get(&value.0) {
            for (idx, _) in parts.iter().take(2) {
                self.code.push(0x20);
                write_u32_leb(&mut self.code, *idx);
            }
            if parts.len() != 2 {
                self.unsupported.push(format!(
                    "expected two WASM words for {} but found {}",
                    value.0,
                    parts.len()
                ));
            }
        } else {
            self.unsupported
                .push(format!("unresolved value {}", value.0));
        }
    }

    fn emit_set(&mut self, v: &MlirValue, ty: WasmValType) {
        let idx = self.alloc_local(&v.0, ty);
        self.code.push(0x21); // local.set
        write_u32_leb(&mut self.code, idx);
    }

    fn emit_set_typed(&mut self, value: &MlirValue, ty: &MlirType) {
        if *ty != MlirType::I128 {
            self.emit_set(value, mlir_ty_to_wasm(ty));
            return;
        }
        self.alloc_typed_local(&value.0, ty);
        if let Some(parts) = self.locals.get(&value.0) {
            for (idx, _) in parts.iter().take(2).rev() {
                self.code.push(0x21);
                write_u32_leb(&mut self.code, *idx);
            }
        }
    }

    // Moves the payload out of an exclusive box, which only needs its own memory released, or
    // retains it when another reference still owns the box.
    fn emit_transfer_box(&mut self, boxed: &MlirValue, payload_rc: bool) {
        if payload_rc {
            self.emit_get(boxed, WasmValType::I32);
            wasm_i32(&mut self.code, 8);
            self.code.push(0x6B);
            self.emit_wasm_load(WasmValType::I64, 0);
            self.code.extend([0x50, 0x45, 0x04, 0x40]); // header != 0
            self.emit_get(boxed, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I32, 8);
            self.call_runtime(FN_RC_INC);
            self.code.push(0x0B);
        }
        self.emit_get(boxed, WasmValType::I32);
        self.call_runtime(FN_DROP_PLAIN);
    }

    fn emit_store_typed(
        &mut self,
        base: &MlirValue,
        value: &MlirValue,
        ty: &MlirType,
        offset: u32,
    ) {
        if *ty != MlirType::I128 {
            self.emit_get(base, WasmValType::I32);
            self.emit_get(value, mlir_ty_to_wasm(ty));
            self.emit_wasm_store_typed(ty, offset);
            return;
        }
        let Some(parts) = self.locals.get(&value.0).cloned() else {
            self.unsupported
                .push(format!("unresolved value {}", value.0));
            return;
        };
        if parts.len() != 2 {
            self.unsupported
                .push(format!("invalid two-word value {}", value.0));
            return;
        }
        for (lane, (idx, _)) in parts.iter().enumerate() {
            self.emit_get(base, WasmValType::I32);
            self.code.push(0x20);
            write_u32_leb(&mut self.code, *idx);
            self.emit_wasm_store(WasmValType::I64, offset + (lane as u32 * 8));
        }
    }

    fn emit_load_typed(
        &mut self,
        base: &MlirValue,
        result: &MlirValue,
        ty: &MlirType,
        offset: u32,
    ) {
        if *ty != MlirType::I128 {
            self.emit_get(base, WasmValType::I32);
            self.emit_wasm_load_typed(ty, offset);
            self.emit_set_typed(result, ty);
            return;
        }
        self.emit_get(base, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, offset);
        self.emit_get(base, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, offset + 8);
        self.emit_set_typed(result, ty);
    }

    fn emit_pair_eq(&mut self, left: &MlirValue, right: &MlirValue) {
        let low_equal = self.alloc_anon_local(WasmValType::I32);
        self.emit_get_lane(left, 0);
        self.emit_get_lane(right, 0);
        self.code.push(0x51); // i64.eq
        self.code.push(0x21);
        write_u32_leb(&mut self.code, low_equal);
        self.emit_get_lane(left, 1);
        self.emit_get_lane(right, 1);
        self.code.push(0x51); // i64.eq
        self.code.push(0x20);
        write_u32_leb(&mut self.code, low_equal);
        self.code.push(0x71); // i32.and
    }

    fn emit_pair_is_zero(&mut self, value: &MlirValue) {
        self.emit_get_lane(value, 0);
        self.code.push(0x50); // i64.eqz
        self.emit_get_lane(value, 1);
        self.code.push(0x50); // i64.eqz
        self.code.push(0x71); // i32.and
    }

    fn emit_coerce(&mut self, from: WasmValType, to: WasmValType) {
        if from == to {
            return;
        }
        match (from, to) {
            (WasmValType::I32, WasmValType::I64) => self.code.push(0xAC), // i64.extend_i32_s
            (WasmValType::I64, WasmValType::I32) => self.code.push(0xA7), // i32.wrap_i64
            (WasmValType::F32, WasmValType::F64) => self.code.push(0xBB), // f64.promote_f32
            (WasmValType::F64, WasmValType::F32) => self.code.push(0xB6), // f32.demote_f64
            (WasmValType::I64, WasmValType::F64) => self.code.push(0xB9), // f64.convert_i64_s
            (WasmValType::I32, WasmValType::F64) => self.code.push(0xB7), // f64.convert_i32_s
            (WasmValType::I64, WasmValType::F32) => self.code.push(0xB4), // f32.convert_i64_s
            (WasmValType::I32, WasmValType::F32) => self.code.push(0xB2), // f32.convert_i32_s
            (WasmValType::F64, WasmValType::I64) => self.code.push(0xB0), // i64.trunc_f64_s
            (WasmValType::F32, WasmValType::I64) => self.code.push(0xAE), // i64.trunc_f32_s
            (WasmValType::F64, WasmValType::I32) => self.code.push(0xAA), // i32.trunc_f64_s
            (WasmValType::F32, WasmValType::I32) => self.code.push(0xA8), // i32.trunc_f32_s
            _ => {}
        }
    }

    /// Pre-registers every SSA result defined anywhere in `ops` so multi-block CFG order
    /// always resolves exact local types cleanly.
    fn predeclare_ops(&mut self, ops: &[MlirOp]) {
        for op in ops {
            match op {
                MlirOp::ConstInt { result, ty, .. }
                | MlirOp::ConstFloat { result, ty, .. }
                | MlirOp::ArithIntBin { result, ty, .. }
                | MlirOp::ArithFloatBin { result, ty, .. } => {
                    self.alloc_typed_local(&result.0, ty);
                }
                MlirOp::ConstBool { result, .. }
                | MlirOp::CmpI { result, .. }
                | MlirOp::CmpF { result, .. } => {
                    self.alloc_local(&result.0, WasmValType::I32);
                }
                MlirOp::ConstIndex { result, .. } | MlirOp::MemRefDim { result, .. } => {
                    self.alloc_local(&result.0, WasmValType::I64);
                }
                MlirOp::IndexCast { result, to_ty, .. } => {
                    self.alloc_typed_local(&result.0, to_ty);
                }
                MlirOp::MemRefAlloca { result, elem_ty }
                    if self.register_slots.contains_key(&result.0) =>
                {
                    self.alloc_typed_local(&result.0, elem_ty);
                }
                MlirOp::MemRefAlloca { result, .. }
                | MlirOp::MemRefAlloc { result, .. }
                | MlirOp::AvocetDropReuse { result, .. }
                | MlirOp::AvocetAllocAt { result, .. } => {
                    self.alloc_local(&result.0, WasmValType::I32);
                }
                MlirOp::MemRefLoad {
                    result, elem_ty, ..
                } => {
                    self.alloc_typed_local(&result.0, elem_ty);
                }
                MlirOp::FuncCall { result, .. } | MlirOp::AvocetGeneric { result, .. } => {
                    if let Some((r, rty)) = result {
                        self.alloc_typed_local(&r.0, rty);
                    }
                }
                MlirOp::ScfIf {
                    then_ops, else_ops, ..
                } => {
                    self.predeclare_ops(then_ops);
                    self.predeclare_ops(else_ops);
                }
                MlirOp::ScfFor {
                    results,
                    iv,
                    iter_args,
                    body_ops,
                    ..
                }
                | MlirOp::AffineFor {
                    results,
                    iv,
                    iter_args,
                    body_ops,
                    ..
                } => {
                    self.alloc_local(&iv.0, WasmValType::I64);
                    for (r, ty) in results {
                        self.alloc_typed_local(&r.0, ty);
                    }
                    for (arg_v, _, ty) in iter_args {
                        self.alloc_typed_local(&arg_v.0, ty);
                    }
                    self.predeclare_ops(body_ops);
                }
                _ => {}
            }
        }
    }

    /// Populates the cold-path source-file and caller `$call_site` globals for traps inside
    /// `$call_site`-bearing `std` bodies. Emits nothing in normal user functions.
    fn emit_call_site_context(&mut self) {
        let Some(param) = self.call_site_param.clone() else {
            return;
        };
        let (file_ptr, file_len) = self.source_file;
        wasm_i32(&mut self.code, file_ptr);
        wasm_indexed(&mut self.code, 0x24, GLOBAL_TRAP_FILE_PTR);
        wasm_i32(&mut self.code, file_len);
        wasm_indexed(&mut self.code, 0x24, GLOBAL_TRAP_FILE_LEN);
        self.emit_get(&param, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x24, GLOBAL_TRAP_CALL_SITE);
    }

    // The condition on the stack denotes failure, not success.
    fn emit_trap_if(&mut self, trap: u32) {
        self.emit_trap_with(trap, |_| {});
    }

    /// As [`Self::emit_trap_if`], for a trap function that takes what `operands` pushes.
    fn emit_trap_with(&mut self, trap: u32, operands: impl FnOnce(&mut Self)) {
        self.code.extend([0x04, 0x40]); // if void
        let is_call_site_fn = self.call_site_param.is_some();
        if matches!(
            trap,
            FN_TRAP_DIV_ZERO | FN_TRAP_OVERFLOW | FN_TRAP_SHIFT | FN_TRAP_CLAMP
        ) || (is_call_site_fn
            && matches!(
                trap,
                FN_TRAP_CONTRACT
                    | FN_TRAP_ENSURES
                    | FN_TRAP_INVARIANT
                    | FN_TRAP_MAP_KEY
                    | FN_TRAP_ASSERT
            ))
        {
            for (global, value) in [
                (GLOBAL_TRAP_LINE, self.trap_site.0),
                (GLOBAL_TRAP_COL, self.trap_site.1),
            ] {
                wasm_i32(&mut self.code, value as i32);
                wasm_indexed(&mut self.code, 0x24, global);
            }
        }
        if is_call_site_fn && !matches!(trap, FN_TRAP_STACK | FN_TRAP_MEMORY) {
            self.emit_call_site_context();
        }
        operands(self);
        self.call_runtime(trap);
        self.code.extend([0x00, 0x0B]); // unreachable; end
    }

    fn emit_i64_const(&mut self, value: i64) {
        self.code.push(0x42);
        write_i64_leb(&mut self.code, value);
    }

    /// RFC-0022 shift on 64-bit words that MLIR widened with their signedness. Any count
    /// outside `0..width` is `E3024`: read as unsigned, a negative count is also too large,
    /// and the check comes before the shift so WASM's count masking never applies. A left
    /// shift keeps the low `width` bits, re-extended for a signed type.
    fn emit_checked_shift(
        &mut self,
        result: &MlirValue,
        lhs: &MlirValue,
        rhs: &MlirValue,
        attrs: &[(String, MlirAttr)],
    ) {
        const WORD: WasmValType = WasmValType::I64;
        let width = attr_int(attrs, "width").unwrap_or(64);
        let signed = attr_str(attrs, "value_type").is_some_and(|ty| ty.starts_with('i'));
        let shl = attr_str(attrs, "operation") == Some("shl");
        self.emit_get(rhs, WORD);
        self.emit_i64_const(width);
        self.code.push(0x5A); // i64.ge_u
        self.emit_trap_with(FN_TRAP_SHIFT, |this| {
            this.emit_get(rhs, WORD);
            for ty in ["count_type", "value_type"] {
                wasm_i32(&mut this.code, type_code(attrs, ty));
            }
            wasm_i32(&mut this.code, width as i32);
        });
        self.emit_get(lhs, WORD);
        self.emit_get(rhs, WORD);
        self.code.push(match (shl, signed) {
            (true, _) => 0x86,      // i64.shl
            (false, true) => 0x87,  // i64.shr_s
            (false, false) => 0x88, // i64.shr_u
        });
        if shl && width < 64 {
            self.emit_i64_const((1_i64 << width) - 1);
            self.code.push(0x83); // i64.and
            if signed {
                self.emit_i64_const(64 - width);
                self.code.push(0x86);
                self.emit_i64_const(64 - width);
                self.code.push(0x87);
            }
        }
        self.emit_set(result, WORD);
    }

    /// RFC-0022 `clamp(lo, hi)`: `E3025` unless `lo <= hi` (a NaN bound fails the float
    /// comparison), then `x < lo ? lo : (x > hi ? hi : x)`, so a NaN receiver stays NaN.
    /// Integers are 64-bit words that MLIR widened with their signedness.
    fn emit_checked_clamp(
        &mut self,
        result: &MlirValue,
        ty: &MlirType,
        [value, lo, hi]: [&MlirValue; 3],
        attrs: &[(String, MlirAttr)],
    ) {
        let unsigned = attr_str(attrs, "value_type").is_some_and(|ty| ty.starts_with('u'));
        let wt = mlir_ty_to_wasm(ty);
        let (lt, gt, le) = match wt {
            WasmValType::F32 => (0x5D, 0x5E, 0x5F),
            WasmValType::F64 => (0x63, 0x64, 0x65),
            _ if unsigned => (0x54, 0x56, 0x58),
            _ => (0x53, 0x55, 0x57),
        };
        if !attr_true(attrs, "bounds_proven_valid") {
            self.emit_get(lo, wt);
            self.emit_get(hi, wt);
            self.code.extend([le, 0x45]); // le; i32.eqz
            self.emit_trap_with(FN_TRAP_CLAMP, |this| {
                for bound in [lo, hi] {
                    this.emit_get(bound, wt);
                    match wt {
                        WasmValType::F32 => this.code.extend([0xBB, 0xBD]), // promote; bits
                        WasmValType::F64 => this.code.push(0xBD),           // i64.reinterpret_f64
                        _ => {}
                    }
                }
                wasm_i32(&mut this.code, type_code(attrs, "value_type"));
            });
        }
        self.emit_get(lo, wt);
        self.emit_get(hi, wt);
        self.emit_get(value, wt);
        self.emit_get(value, wt);
        self.emit_get(hi, wt);
        self.code.extend([gt, 0x1B]); // x > hi; select
        self.emit_get(value, wt);
        self.emit_get(lo, wt);
        self.code.extend([lt, 0x1B]); // x < lo; select
        self.emit_set(result, wt);
    }

    /// WASM has no overflow flags. For multiplication, verify the quotient of
    /// the product, excluding zero and the signed exceptional division first.
    fn emit_checked_int(
        &mut self,
        result: &MlirValue,
        lhs: &MlirValue,
        rhs: &MlirValue,
        op: &str,
        signed: bool,
    ) {
        const WORD: WasmValType = WasmValType::I64;
        if matches!(op, "div" | "rem") {
            self.emit_get(rhs, WORD);
            self.code.push(0x50); // i64.eqz
            self.emit_trap_if(FN_TRAP_DIV_ZERO);
            if signed && op == "div" {
                self.emit_get(lhs, WORD);
                self.emit_i64_const(i64::MIN);
                self.code.push(0x51); // i64.eq
                self.emit_get(rhs, WORD);
                self.emit_i64_const(-1);
                self.code.extend([0x51, 0x71]); // eq; i32.and
                self.emit_trap_if(FN_TRAP_OVERFLOW);
            }
            self.emit_get(lhs, WORD);
            self.emit_get(rhs, WORD);
            self.code.push(match (op, signed) {
                ("div", true) => 0x7F,
                ("div", false) => 0x80,
                ("rem", true) => 0x81,
                ("rem", false) => 0x82,
                _ => unreachable!(),
            });
            self.emit_set(result, WORD);
            return;
        }
        self.emit_get(lhs, WORD);
        self.emit_get(rhs, WORD);
        self.code.push(match op {
            "add" => 0x7C,
            "sub" => 0x7D,
            "mul" => 0x7E,
            _ => unreachable!(),
        });
        self.emit_set(result, WORD);
        match (op, signed) {
            ("add" | "sub", true) => {
                // Addition: (a ^ result) & (b ^ result) < 0.
                // Subtraction: (a ^ b) & (a ^ result) < 0.
                self.emit_get(lhs, WORD);
                self.emit_get(if op == "add" { result } else { rhs }, WORD);
                self.code.push(0x85);
                self.emit_get(if op == "add" { rhs } else { lhs }, WORD);
                self.emit_get(result, WORD);
                self.code.extend([0x85, 0x83]);
                self.emit_i64_const(0);
                self.code.push(0x53); // i64.lt_s
                self.emit_trap_if(FN_TRAP_OVERFLOW);
            }
            ("add", false) | ("sub", false) => {
                self.emit_get(if op == "add" { result } else { lhs }, WORD);
                self.emit_get(if op == "add" { lhs } else { rhs }, WORD);
                self.code.push(0x54); // i64.lt_u
                self.emit_trap_if(FN_TRAP_OVERFLOW);
            }
            ("mul", _) => {
                // The overflow flag is computed in the current block and one `if` traps, so
                // every use of the operands is in one block. Checks nested under `if rhs != 0`
                // made Wasmtime compute an operand defined by earlier code (an inlined
                // callee's result) once inside the check and again after it.
                //
                // overflow = special | (rhs != 0 & result / divisor != lhs), where `special`
                // is the signed `MIN * -1` case and `divisor` is 1 whenever dividing by `rhs`
                // would trap.
                let divisor = self.alloc_anon_local(WORD);
                let special = self.alloc_anon_local(WasmValType::I32);
                if signed {
                    self.emit_get(result, WORD);
                    self.emit_i64_const(i64::MIN);
                    self.code.push(0x51); // i64.eq
                    self.emit_get(rhs, WORD);
                    self.emit_i64_const(-1);
                    self.code.extend([0x51, 0x71]); // i64.eq; i32.and
                } else {
                    self.code.extend([0x41, 0x00]); // i32.const 0
                }
                self.code.push(0x21); // local.set special
                write_u32_leb(&mut self.code, special);
                self.emit_i64_const(1);
                self.emit_get(rhs, WORD);
                self.emit_get(rhs, WORD);
                self.code.push(0x50); // i64.eqz
                self.code.push(0x20); // local.get special
                write_u32_leb(&mut self.code, special);
                self.code.extend([0x72, 0x1B]); // i32.or; select
                self.code.push(0x21); // local.set divisor
                write_u32_leb(&mut self.code, divisor);
                self.code.push(0x20); // local.get special
                write_u32_leb(&mut self.code, special);
                self.emit_get(rhs, WORD);
                self.code.extend([0x50, 0x45]); // i64.eqz; i32.eqz
                self.emit_get(result, WORD);
                self.code.push(0x20); // local.get divisor
                write_u32_leb(&mut self.code, divisor);
                self.code.push(if signed { 0x7F } else { 0x80 }); // i64.div_s / div_u
                self.emit_get(lhs, WORD);
                self.code.extend([0x52, 0x71, 0x72]); // i64.ne; i32.and; i32.or
                self.emit_trap_if(FN_TRAP_OVERFLOW);
            }
            _ => unreachable!(),
        }
    }

    fn emit_ops(&mut self, ops: &[MlirOp]) {
        for op in ops {
            self.emit_op(op);
        }
    }

    fn emit_op(&mut self, op: &MlirOp) {
        self.trap_site = crate::trap_site::trap_site(op);
        match op {
            MlirOp::ConstInt { result, value, ty } => {
                if *ty == MlirType::I128 {
                    self.code.push(0x42);
                    write_i64_leb(&mut self.code, *value);
                    self.code.push(0x42);
                    write_i64_leb(&mut self.code, if *value < 0 { -1 } else { 0 });
                    self.emit_set_typed(result, ty);
                    return;
                }
                let wt = mlir_ty_to_wasm(ty);
                match wt {
                    WasmValType::I32 => {
                        self.code.push(0x41);
                        write_i32_leb(&mut self.code, *value as i32);
                    }
                    WasmValType::I64 => {
                        self.code.push(0x42);
                        write_i64_leb(&mut self.code, *value);
                    }
                    _ => self
                        .unsupported
                        .push("integer constant of non-integer type".to_string()),
                }
                self.emit_set(result, wt);
            }
            MlirOp::ConstIndex { result, value } => {
                self.code.push(0x42);
                write_i64_leb(&mut self.code, *value);
                self.emit_set(result, WasmValType::I64);
            }
            MlirOp::ConstFloat { result, raw, ty } => {
                let cleaned = raw.replace('_', "");
                let wt = mlir_ty_to_wasm(ty);
                match wt {
                    WasmValType::F32 => {
                        let Ok(v) = cleaned.parse::<f32>() else {
                            self.unsupported.push(format!("invalid f32 constant {raw}"));
                            return;
                        };
                        self.code.push(0x43);
                        self.code.extend_from_slice(&v.to_le_bytes());
                    }
                    WasmValType::F64 => {
                        let Ok(v) = cleaned.parse::<f64>() else {
                            self.unsupported.push(format!("invalid f64 constant {raw}"));
                            return;
                        };
                        self.code.push(0x44);
                        self.code.extend_from_slice(&v.to_le_bytes());
                    }
                    _ => self
                        .unsupported
                        .push("float constant of non-float type".to_string()),
                }
                self.emit_set(result, wt);
            }
            MlirOp::ConstBool { result, value } => {
                self.code.push(0x41);
                write_i32_leb(&mut self.code, i32::from(*value));
                self.emit_set(result, WasmValType::I32);
            }
            MlirOp::IndexCast {
                result,
                value,
                to_ty,
                ..
            } => {
                let dst_ty = mlir_ty_to_wasm(to_ty);
                self.emit_get(value, dst_ty);
                self.emit_set(result, dst_ty);
            }
            MlirOp::ArithIntBin {
                result,
                op,
                lhs,
                rhs,
                ty,
            } => {
                let wt = mlir_ty_to_wasm(ty);
                self.emit_get(lhs, wt);
                self.emit_get(rhs, wt);
                let opcode = match (wt, op) {
                    (WasmValType::I32, ArithIntBinOp::AddI) => 0x6A,
                    (WasmValType::I32, ArithIntBinOp::SubI) => 0x6B,
                    (WasmValType::I32, ArithIntBinOp::MulI) => 0x6C,
                    (WasmValType::I32, ArithIntBinOp::DivSI) => 0x6D,
                    (WasmValType::I32, ArithIntBinOp::RemSI) => 0x6F,
                    (WasmValType::I32, ArithIntBinOp::AndI) => 0x71,
                    (WasmValType::I32, ArithIntBinOp::OrI) => 0x72,
                    (WasmValType::I32, ArithIntBinOp::XorI) => 0x73,
                    (WasmValType::I32, ArithIntBinOp::ShlI) => 0x74,
                    (WasmValType::I32, ArithIntBinOp::ShRSI) => 0x75,
                    (WasmValType::I32, ArithIntBinOp::ShRUI) => 0x76,
                    (_, ArithIntBinOp::AddI) => 0x7C,
                    (_, ArithIntBinOp::SubI) => 0x7D,
                    (_, ArithIntBinOp::MulI) => 0x7E,
                    (_, ArithIntBinOp::DivSI) => 0x7F,
                    (_, ArithIntBinOp::RemSI) => 0x81,
                    (_, ArithIntBinOp::AndI) => 0x83,
                    (_, ArithIntBinOp::OrI) => 0x84,
                    (_, ArithIntBinOp::XorI) => 0x85,
                    (_, ArithIntBinOp::ShlI) => 0x86,
                    (_, ArithIntBinOp::ShRSI) => 0x87,
                    (_, ArithIntBinOp::ShRUI) => 0x88,
                };
                self.code.push(opcode);
                self.emit_set(result, wt);
            }
            MlirOp::ArithFloatBin {
                result,
                op,
                lhs,
                rhs,
                ty,
            } => {
                let wt = mlir_ty_to_wasm(ty);
                self.emit_get(lhs, wt);
                self.emit_get(rhs, wt);
                let opcode = match (wt, op) {
                    (WasmValType::F32, ArithFloatBinOp::AddF) => 0x92,
                    (WasmValType::F32, ArithFloatBinOp::SubF) => 0x93,
                    (WasmValType::F32, ArithFloatBinOp::MulF) => 0x94,
                    (WasmValType::F32, ArithFloatBinOp::DivF) => 0x95,
                    (_, ArithFloatBinOp::AddF) => 0xA0,
                    (_, ArithFloatBinOp::SubF) => 0xA1,
                    (_, ArithFloatBinOp::MulF) => 0xA2,
                    (_, ArithFloatBinOp::DivF) => 0xA3,
                };
                self.code.push(opcode);
                self.emit_set(result, wt);
            }
            MlirOp::CmpI {
                result,
                pred,
                lhs,
                rhs,
                ty,
            } => {
                let wt = mlir_ty_to_wasm(ty);
                self.emit_get(lhs, wt);
                self.emit_get(rhs, wt);
                let opcode = match (wt, pred) {
                    (WasmValType::I32, CmpIPred::Eq) => 0x46,
                    (WasmValType::I32, CmpIPred::Ne) => 0x47,
                    (WasmValType::I32, CmpIPred::Slt) => 0x48,
                    (WasmValType::I32, CmpIPred::Sgt) => 0x4A,
                    (WasmValType::I32, CmpIPred::Sle) => 0x4C,
                    (WasmValType::I32, CmpIPred::Sge) => 0x4E,
                    (_, CmpIPred::Eq) => 0x51,
                    (_, CmpIPred::Ne) => 0x52,
                    (_, CmpIPred::Slt) => 0x53,
                    (_, CmpIPred::Sgt) => 0x55,
                    (_, CmpIPred::Sle) => 0x57,
                    (_, CmpIPred::Sge) => 0x59,
                };
                self.code.push(opcode);
                self.emit_set(result, WasmValType::I32);
            }
            MlirOp::CmpF {
                result,
                pred,
                lhs,
                rhs,
                ty,
            } => {
                let wt = mlir_ty_to_wasm(ty);
                self.emit_get(lhs, wt);
                self.emit_get(rhs, wt);
                let opcode = match (wt, pred) {
                    (WasmValType::F32, CmpFPred::Oeq) => 0x5B,
                    (WasmValType::F32, CmpFPred::One | CmpFPred::Une) => 0x5C,
                    (WasmValType::F32, CmpFPred::Olt) => 0x5D,
                    (WasmValType::F32, CmpFPred::Ogt) => 0x5E,
                    (WasmValType::F32, CmpFPred::Ole) => 0x5F,
                    (WasmValType::F32, CmpFPred::Oge) => 0x60,
                    (_, CmpFPred::Oeq) => 0x61,
                    (_, CmpFPred::One | CmpFPred::Une) => 0x62,
                    (_, CmpFPred::Olt) => 0x63,
                    (_, CmpFPred::Ogt) => 0x64,
                    (_, CmpFPred::Ole) => 0x65,
                    (_, CmpFPred::Oge) => 0x66,
                };
                self.code.push(opcode);
                self.emit_set(result, WasmValType::I32);
            }
            // A register slot is its predeclared local: it needs no storage of its own.
            MlirOp::MemRefAlloca { result, .. } if self.register_slots.contains_key(&result.0) => {}
            MlirOp::MemRefAlloca { result, elem_ty } => {
                // Mutable scalar slots use the same memory width as the shared layout.
                self.emit_frame_slot(result, mlir_memref_stride(elem_ty));
            }
            MlirOp::MemRefAlloc {
                result,
                size,
                elem_ty,
            } => {
                self.emit_get(size, WasmValType::I64);
                let stride = mlir_memref_stride(elem_ty);
                wasm_i32(&mut self.code, stride as i32);
                self.call_runtime(FN_LIST_NEW);
                self.emit_set(result, WasmValType::I32);
            }
            MlirOp::MemRefDim { result, memref, .. } => {
                self.emit_get(memref, WasmValType::I32);
                self.code.push(0x29); // i64.load align=3 offset=0
                write_u32_leb(&mut self.code, 3);
                write_u32_leb(&mut self.code, 0);
                self.emit_set(result, WasmValType::I64);
            }
            MlirOp::MemRefLoad {
                result,
                memref,
                elem_ty,
                ..
            } if self.register_slots.contains_key(&memref.0) => {
                self.emit_get_typed(memref, elem_ty);
                self.emit_set_typed(result, elem_ty);
            }
            MlirOp::MemRefLoad {
                result,
                memref,
                indices,
                elem_ty,
                ..
            } => {
                if *elem_ty == MlirType::I128 {
                    for lane in 0..2 {
                        self.emit_memref_addr(memref, indices);
                        if lane == 1 {
                            wasm_i32(&mut self.code, 8);
                            self.code.push(0x6A);
                        }
                        self.emit_wasm_load(WasmValType::I64, 0);
                    }
                    self.emit_set_typed(result, elem_ty);
                } else {
                    let wt = mlir_ty_to_wasm(elem_ty);
                    self.emit_memref_addr(memref, indices);
                    self.emit_wasm_load_typed(elem_ty, 0);
                    self.emit_set(result, wt);
                }
            }
            MlirOp::MemRefStore {
                value,
                memref,
                elem_ty,
                ..
            } if self.register_slots.contains_key(&memref.0) => {
                self.emit_get_typed(value, elem_ty);
                // Keep the truncation a narrow memory store would apply, so a later load
                // reads the same zero-extended value.
                match elem_ty {
                    MlirType::I1 | MlirType::I8 => {
                        wasm_i32(&mut self.code, 0xFF);
                        self.code.push(0x71); // i32.and
                    }
                    MlirType::I16 => {
                        wasm_i32(&mut self.code, 0xFFFF);
                        self.code.push(0x71);
                    }
                    _ => {}
                }
                self.emit_set_typed(memref, elem_ty);
            }
            MlirOp::MemRefStore {
                value,
                memref,
                indices,
                elem_ty,
                ..
            } => {
                if *elem_ty == MlirType::I128 {
                    for lane in 0..2 {
                        self.emit_memref_addr(memref, indices);
                        if lane == 1 {
                            wasm_i32(&mut self.code, 8);
                            self.code.push(0x6A);
                        }
                        self.emit_get_lane(value, lane);
                        self.emit_wasm_store(WasmValType::I64, 0);
                    }
                } else {
                    let wt = mlir_ty_to_wasm(elem_ty);
                    self.emit_memref_addr(memref, indices);
                    self.emit_get(value, wt);
                    self.emit_wasm_store_typed(elem_ty, 0);
                }
            }
            MlirOp::ScfIf {
                cond,
                then_ops,
                else_ops,
            } => {
                self.emit_get(cond, WasmValType::I32);
                self.code.push(0x04); // if void
                self.code.push(0x40);
                self.emit_ops(then_ops);
                if !else_ops.is_empty() {
                    self.code.push(0x05); // else
                    self.emit_ops(else_ops);
                }
                self.code.push(0x0B); // end if
            }
            MlirOp::ScfFor {
                results,
                iv,
                lower,
                upper,
                step,
                iter_args,
                body_ops,
                yield_vals,
            } => {
                self.emit_get(lower, WasmValType::I64);
                self.emit_set(iv, WasmValType::I64);
                for (arg_v, init_v, ty) in iter_args {
                    self.emit_get_typed(init_v, ty);
                    self.emit_set_typed(arg_v, ty);
                }

                self.code.push(0x02); // block $exit
                self.code.push(0x40);
                self.code.push(0x03); // loop $hdr
                self.code.push(0x40);
                self.emit_get(iv, WasmValType::I64);
                self.emit_get(upper, WasmValType::I64);
                self.code.push(0x59); // i64.ge_s
                self.code.push(0x0D); // br_if 1 ($exit)
                write_u32_leb(&mut self.code, 1);

                self.emit_ops(body_ops);
                for ((arg_v, _, ty), (yv, yty)) in iter_args.iter().zip(yield_vals.iter()) {
                    self.emit_get_typed(yv, yty);
                    self.emit_set_typed(arg_v, ty);
                }

                self.emit_get(iv, WasmValType::I64);
                self.emit_get(step, WasmValType::I64);
                self.code.push(0x7C); // i64.add
                self.emit_set(iv, WasmValType::I64);
                self.code.push(0x0C); // br 0 ($hdr)
                write_u32_leb(&mut self.code, 0);
                self.code.push(0x0B); // end loop
                self.code.push(0x0B); // end block

                for ((res_v, rty), (arg_v, _, _)) in results.iter().zip(iter_args.iter()) {
                    self.emit_get_typed(arg_v, rty);
                    self.emit_set_typed(res_v, rty);
                }
            }
            MlirOp::FuncCall {
                result,
                callee,
                args,
            } => {
                if let Some((fn_idx, sig)) = self.fn_index_map.get(callee) {
                    // The only object passed for an `i64` pair is `none` for an `Id<T>?`.
                    let mut param_index = 0;
                    let mut none_handles = Vec::with_capacity(args.len());
                    for (_, ty) in args {
                        let none = *ty == MlirType::AvocetObj
                            && sig.params.get(param_index) == Some(&WasmValType::I64);
                        none_handles.push(none);
                        param_index += if none {
                            2
                        } else {
                            mlir_ty_to_wasm_parts(ty).len()
                        };
                    }
                    if param_index != sig.params.len() {
                        self.unsupported
                            .push(format!("call to {callee} with incorrect arity"));
                        return;
                    }
                    let mut param_index = 0;
                    for ((v, ty), none) in args.iter().zip(none_handles) {
                        if none {
                            self.code.extend([0x42, 0, 0x42, 0]);
                            param_index += 2;
                            continue;
                        }
                        let parts = mlir_ty_to_wasm_parts(ty).len();
                        if parts == 1 {
                            // Integer literals can reach a narrow parameter as i64 SSA values.
                            // The call must use the callee's actual WASM carrier (i32).
                            self.emit_get(v, sig.params[param_index]);
                        } else {
                            self.emit_get_typed(v, ty);
                        }
                        param_index += parts;
                    }
                    self.code.push(0x10); // call
                    write_u32_leb(&mut self.code, *fn_idx);
                    if let Some((res, rty)) = result {
                        if sig.results.len() == mlir_ty_to_wasm_parts(rty).len() {
                            self.emit_set_typed(res, rty);
                        } else {
                            self.unsupported
                                .push(format!("result from void function {callee}"));
                        }
                    } else if !sig.results.is_empty() {
                        for _ in &sig.results {
                            self.code.push(0x1A); // drop each unused result lane
                        }
                    }
                } else {
                    self.unsupported.push(format!("a call to `{callee}`"));
                }
            }
            MlirOp::AvocetAllocAt {
                result,
                token,
                fields,
                layout_attrs,
                ..
            } => {
                let layout_size = self
                    .layout_attr("avocet.alloc_at", layout_attrs, "size")
                    .max(1) as i32;
                // Single-threaded WASM FBIP: reuse token pointer in-place when available, else alloc.
                if let Some(tok) = token {
                    self.emit_get(tok, WasmValType::I32);
                } else {
                    self.code.push(0x41);
                    write_i32_leb(&mut self.code, layout_size);
                    self.call_runtime(FN_ALLOC);
                }
                self.emit_set(result, WasmValType::I32);
                for (fi, (_, fv, fty)) in fields.iter().enumerate() {
                    // A field of size 0 (`()`) has no bytes to store.
                    if crate::llvm_lower::zero_sized_field(layout_attrs, fi) {
                        continue;
                    }
                    let key = format!("field_offset_{fi}");
                    let offset = self.layout_attr("avocet.alloc_at", layout_attrs, &key);
                    self.emit_store_typed(result, fv, fty, offset);
                }
            }
            MlirOp::AvocetAssert {
                cond,
                contract_kind,
                ..
            } => {
                // An assumption is valid only after checking the precondition at runtime.
                self.emit_get(cond, WasmValType::I32);
                self.code.push(0x45); // i32.eqz
                self.emit_trap_if(match contract_kind.as_str() {
                    "requires" => FN_TRAP_CONTRACT,
                    "ensures" => FN_TRAP_ENSURES,
                    kind if kind.starts_with("invariant:") => FN_TRAP_INVARIANT,
                    "integer_overflow" => FN_TRAP_OVERFLOW,
                    "division_by_zero" => FN_TRAP_DIV_ZERO,
                    _ => FN_TRAP_ASSERT,
                });
            }
            MlirOp::AvocetAssume { .. } => {
                // The WASM lowerer emits a checked assertion before the optimization fact.
            }
            MlirOp::AvocetGeneric {
                op_name,
                result,
                operands,
                attrs,
            } => match op_name.as_str() {
                // MIR has already expanded the cleanup body in LIFO order. This operation
                // marks the cleanup for analysis and has no runtime effect.
                "avocet.defer_cleanup" => {}
                "avocet.float_neg"
                | "avocet.float_abs"
                | "avocet.float_sqrt"
                | "avocet.float_minmax" => {
                    if let Some((res, result_ty)) = result {
                        let wasm_ty = mlir_ty_to_wasm(result_ty);
                        for (value, _) in operands {
                            self.emit_get(value, wasm_ty);
                        }
                        let opcode = match (op_name.as_str(), result_ty, operands.len()) {
                            ("avocet.float_abs", MlirType::F32, 1) => 0x8B,
                            ("avocet.float_abs", MlirType::F64, 1) => 0x99,
                            ("avocet.float_sqrt", MlirType::F32, 1) => 0x91,
                            ("avocet.float_sqrt", MlirType::F64, 1) => 0x9F,
                            ("avocet.float_neg", MlirType::F32, 1) => 0x8C,
                            ("avocet.float_neg", MlirType::F64, 1) => 0x9A,
                            ("avocet.float_minmax", MlirType::F32, 2) => {
                                if attrs
                                    .iter()
                                    .any(|(k, v)| k == "is_max" && *v == MlirAttr::Bool(true))
                                {
                                    0x97
                                } else {
                                    0x96
                                }
                            }
                            ("avocet.float_minmax", MlirType::F64, 2) => {
                                if attrs
                                    .iter()
                                    .any(|(k, v)| k == "is_max" && *v == MlirAttr::Bool(true))
                                {
                                    0xA5
                                } else {
                                    0xA4
                                }
                            }
                            _ => {
                                self.unsupported
                                    .push("invalid float numeric operation".into());
                                return;
                            }
                        };
                        self.code.push(opcode);
                        self.emit_set(res, wasm_ty);
                    }
                }
                "avocet.checked_int" => {
                    if let (Some((res, _)), [(lhs, _), (rhs, _)]) = (result, operands.as_slice()) {
                        let op = attr_str(attrs, "operation").expect("checked integer operation");
                        let signed = attrs
                            .iter()
                            .any(|(key, value)| key == "signed" && *value == MlirAttr::Bool(true));
                        self.emit_checked_int(res, lhs, rhs, op, signed);
                    } else {
                        self.unsupported
                            .push("invalid checked integer operation".into());
                    }
                }
                "avocet.checked_shift" => {
                    if let (Some((res, _)), [(lhs, _), (rhs, _)]) = (result, operands.as_slice()) {
                        self.emit_checked_shift(res, lhs, rhs, attrs);
                    } else {
                        self.unsupported
                            .push("invalid checked shift operation".into());
                    }
                }
                "avocet.checked_clamp" => {
                    if let (Some((res, _)), [(value, ty), (lo, _), (hi, _)]) =
                        (result, operands.as_slice())
                    {
                        self.emit_checked_clamp(res, ty, [value, lo, hi], attrs);
                    } else {
                        self.unsupported
                            .push("invalid checked clamp operation".into());
                    }
                }
                "avocet.wasm_rc_inc" => {
                    if let Some((v, _)) = operands.first() {
                        self.emit_get(v, WasmValType::I32);
                        self.call_runtime(FN_RC_INC);
                    }
                }
                "avocet.closure_new" => {
                    if let Some((result, _)) = result {
                        self.emit_closure(result, operands, attrs);
                    }
                }
                "avocet.invoke" => {
                    if let Some(result) = result.as_ref().filter(|_| !operands.is_empty()) {
                        self.emit_invoke(result, operands);
                    }
                }
                "avocet.wasm_rc_dec" => {
                    if let Some((v, _)) = operands.first() {
                        self.emit_release(v, attr_str(attrs, "ty").unwrap_or_default());
                    }
                }
                "avocet.wasm_rc_drop_reuse" => {
                    if let (Some((res, _)), Some((v, _))) = (result, operands.first()) {
                        self.emit_get(v, WasmValType::I32);
                        wasm_indexed(&mut self.code, 0x23, 1);
                        self.code.extend([0x4F, 0x04, 0x7F]); // heap reference
                        self.emit_get(v, WasmValType::I32);
                        wasm_i32(&mut self.code, 8);
                        self.code.push(0x6B);
                        self.emit_wasm_load(WasmValType::I64, 0);
                        self.code.extend([0x50, 0x04, 0x7F]); // exclusive reference
                        self.emit_get(v, WasmValType::I32);
                        self.code.push(0x05);
                        self.emit_get(v, WasmValType::I32);
                        self.call_runtime(FN_UNSHARE);
                        wasm_i32(&mut self.code, 0);
                        self.code.extend([0x0B, 0x05]);
                        wasm_i32(&mut self.code, 0);
                        self.code.push(0x0B);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                // A reused record releases the heap fields its new value does not keep.
                "avocet.reuse_release" => {
                    let fields = attr_str(attrs, "fields")
                        .and_then(|f| serde_json::from_str::<Vec<(u32, String)>>(f).ok());
                    if let ([(token, _)], Some(fields)) = (operands.as_slice(), fields) {
                        self.emit_get(token, WasmValType::I32);
                        self.code.extend([0x04, 0x40]); // if the token holds an object
                        for (offset, ty) in fields {
                            self.emit_get(token, WasmValType::I32);
                            self.emit_wasm_load(WasmValType::I32, offset);
                            self.emit_descriptor(&ty);
                            self.call_runtime(FN_RELEASE);
                        }
                        self.code.push(0x0B);
                    }
                }
                "avocet.token_is_valid" => {
                    if let (Some((res, _)), Some((value, _))) = (result, operands.first()) {
                        self.emit_get(value, WasmValType::I32);
                        self.code.extend([0x45, 0x45]);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.bounds_trap" if operands.len() == 2 => {
                    self.emit_call_site_context();
                    for (v, _) in operands {
                        self.emit_get(v, WasmValType::I64);
                    }
                    for key in ["line", "col"] {
                        wasm_i32(&mut self.code, attr_int(attrs, key).unwrap_or(0) as i32);
                    }
                    self.call_runtime(FN_TRAP_BOUNDS);
                    self.code.push(0x00);
                }
                "avocet.bounds_trap" | "avocet.trap" => {
                    self.code.push(0x00); // unreachable
                }
                "avocet.alloca" => {
                    if let Some((res, _)) = result {
                        self.emit_frame_slot(res, alloca_size(attrs));
                    }
                }
                "avocet.load" => {
                    if let (Some((res, rty)), Some((slot, _))) = (result, operands.first()) {
                        self.emit_load_typed(slot, res, rty, 0);
                    }
                }
                "avocet.store" => {
                    if operands.len() >= 2 {
                        self.emit_store_typed(&operands[1].0, &operands[0].0, &operands[0].1, 0);
                    }
                }
                "avocet.alloc_list" | "avocet.stack_list" => {
                    if let Some((res, _)) = result {
                        let len = operands.len() as i64;
                        let stride = attr_int(attrs, "stride").unwrap_or(8).clamp(1, 16) as i32;
                        if op_name == "avocet.stack_list" {
                            self.emit_frame_address(res);
                            self.emit_static_header(res);
                            self.emit_get(res, WasmValType::I32);
                            self.code.push(0x42);
                            write_i64_leb(&mut self.code, len);
                            self.emit_wasm_store(WasmValType::I64, 0);
                            self.emit_get(res, WasmValType::I32);
                            wasm_i32(&mut self.code, len as i32);
                            self.emit_wasm_store(WasmValType::I32, 8);
                            self.emit_get(res, WasmValType::I32);
                            self.emit_get(res, WasmValType::I32);
                            wasm_i32(&mut self.code, LIST_SIZE as i32);
                            self.code.push(0x6A);
                            self.emit_wasm_store(WasmValType::I32, LIST_BUFFER);
                            self.emit_get(res, WasmValType::I32);
                            wasm_i32(&mut self.code, stride);
                            self.emit_wasm_store(WasmValType::I32, LIST_STRIDE);
                        } else {
                            self.code.push(0x42);
                            write_i64_leb(&mut self.code, len);
                            wasm_i32(&mut self.code, stride);
                            self.call_runtime(FN_LIST_NEW);
                            self.emit_set(res, WasmValType::I32);
                        }
                        // An element of size 0 (`()`) has no bytes to store.
                        let zero_sized = attr_int(attrs, "elem_size") == Some(0);
                        let stored = if zero_sized { &[] } else { operands.as_slice() };
                        for (index, (value, ty)) in stored.iter().enumerate() {
                            let stride = attr_int(attrs, "stride").unwrap_or(8).max(1) as u32;
                            let elem_addr = self.alloc_anon_local(WasmValType::I32);
                            self.emit_get(res, WasmValType::I32);
                            self.emit_wasm_load(WasmValType::I32, LIST_BUFFER);
                            wasm_i32(&mut self.code, (index as u32).saturating_mul(stride) as i32);
                            self.code.push(0x6A);
                            self.code.push(0x21);
                            write_u32_leb(&mut self.code, elem_addr);
                            if *ty == MlirType::I128 {
                                for lane in 0..2 {
                                    self.code.push(0x20);
                                    write_u32_leb(&mut self.code, elem_addr);
                                    if lane == 1 {
                                        wasm_i32(&mut self.code, 8);
                                        self.code.push(0x6A);
                                    }
                                    self.emit_get_lane(value, lane);
                                    self.emit_wasm_store(WasmValType::I64, 0);
                                }
                            } else {
                                self.code.push(0x20);
                                write_u32_leb(&mut self.code, elem_addr);
                                self.emit_get(value, mlir_ty_to_wasm(ty));
                                self.emit_wasm_store_typed(ty, 0);
                            }
                        }
                    }
                }
                "avocet.len" => {
                    if let (Some((res, _)), Some((value, _))) = (result, operands.first()) {
                        self.emit_get(value, WasmValType::I32);
                        self.emit_wasm_load(WasmValType::I64, 0);
                        self.emit_set(res, WasmValType::I64);
                    }
                }
                "avocet.list_push" => {
                    if let [(list, _), (value, ty)] = operands.as_slice() {
                        self.emit_get(list, WasmValType::I32);
                        if *ty == MlirType::I128 {
                            self.emit_get_typed(value, ty);
                        } else {
                            self.emit_word(value, ty);
                            self.code.push(0x42);
                            write_i64_leb(&mut self.code, 0);
                        }
                        self.call_runtime(FN_LIST_PUSH);
                    }
                }
                "avocet.list_insert" => {
                    if let [(list, _), (index, _), (value, ty)] = operands.as_slice() {
                        self.emit_get(index, WasmValType::I64);
                        self.emit_get(list, WasmValType::I32);
                        self.emit_wasm_load(WasmValType::I64, 0);
                        self.code.push(0x56); // i64.gt_u (also rejects negative indices)
                        self.code.extend([0x04, 0x40]);
                        self.emit_call_site_context();
                        self.emit_get(index, WasmValType::I64);
                        self.emit_get(list, WasmValType::I32);
                        self.emit_wasm_load(WasmValType::I64, 0);
                        wasm_i32(&mut self.code, 0);
                        wasm_i32(&mut self.code, 0);
                        self.call_runtime(FN_TRAP_BOUNDS);
                        self.code.extend([0x00, 0x0B]);
                        self.emit_get(list, WasmValType::I32);
                        if *ty == MlirType::I128 {
                            self.emit_get_typed(value, ty);
                        } else {
                            self.emit_word(value, ty);
                            self.code.extend([0x42, 0]);
                        }
                        self.call_runtime(FN_LIST_PUSH);
                        self.emit_get(list, WasmValType::I32);
                        self.emit_get(index, WasmValType::I64);
                        self.code.push(0xA7);
                        self.call_runtime(FN_LIST_INSERT_GAP);
                        if self.layout_attr(op_name, attrs, "value_size") != 0 {
                            let at = self.temp_value(&MlirType::AvocetPtr);
                            self.emit_memref_addr(list, std::slice::from_ref(index));
                            self.emit_set(&at, WasmValType::I32);
                            self.emit_store_typed(&at, value, ty, 0);
                        }
                    }
                }
                "avocet.list_pop" | "avocet.list_remove" => {
                    if let (Some((res, ty)), Some((list, _))) = (result, operands.first()) {
                        let index = if op_name == "avocet.list_pop" {
                            let index = self.temp_value(&MlirType::I64);
                            self.emit_get(list, WasmValType::I32);
                            self.emit_wasm_load(WasmValType::I64, 0);
                            self.code.extend([0x42, 1, 0x7D]); // len - 1
                            self.emit_set(&index, WasmValType::I64);
                            index
                        } else if let Some((index, _)) = operands.get(1) {
                            index.clone()
                        } else {
                            return;
                        };
                        if *ty == MlirType::I128 {
                            self.code.extend([0x42, 0, 0x42, 0]);
                            self.emit_set_typed(res, ty);
                        } else {
                            wasm_i32(&mut self.code, 0);
                            self.emit_set(res, WasmValType::I32);
                        }
                        self.emit_get(&index, WasmValType::I64);
                        self.emit_get(list, WasmValType::I32);
                        self.emit_wasm_load(WasmValType::I64, 0);
                        self.code.extend([0x54, 0x04, 0x40]); // i64.lt_u; if present
                        let at = self.temp_value(&MlirType::AvocetPtr);
                        self.emit_memref_addr(list, std::slice::from_ref(&index));
                        self.emit_set(&at, WasmValType::I32);
                        let size = self.layout_attr(op_name, attrs, "value_size");
                        if *ty == MlirType::I128 {
                            self.emit_load_typed(&at, res, ty, 0);
                        } else {
                            let box_size = self.layout_attr(op_name, attrs, "box_size");
                            wasm_i32(&mut self.code, box_size as i32);
                            self.call_runtime(FN_ALLOC);
                            self.emit_set(res, WasmValType::I32);
                            self.emit_get(res, WasmValType::I32);
                            self.code.extend([0x42, 1]);
                            self.emit_wasm_store(WasmValType::I64, 0);
                            self.emit_get(res, WasmValType::I32);
                            wasm_i32(&mut self.code, 8);
                            self.code.push(0x6A);
                            wasm_i32(&mut self.code, 0);
                            wasm_i32(&mut self.code, box_size.saturating_sub(8) as i32);
                            self.code.extend([0xFC, 11, 0]); // zero payload padding
                            self.emit_get(res, WasmValType::I32);
                            wasm_i32(&mut self.code, 8);
                            self.code.push(0x6A);
                            self.emit_get(&at, WasmValType::I32);
                            wasm_i32(&mut self.code, size as i32);
                            self.code.extend([0xFC, 10, 0, 0]);
                        }
                        self.emit_get(list, WasmValType::I32);
                        self.emit_get(&index, WasmValType::I64);
                        self.code.push(0xA7);
                        self.call_runtime(FN_LIST_REMOVE_GAP);
                        self.code.push(0x0B);
                    }
                }
                "avocet.list_clear" => {
                    if let [(list, _)] = operands.as_slice() {
                        self.emit_get(list, WasmValType::I32);
                        if attr_true(attrs, "elem_rc") {
                            self.emit_descriptor(
                                attr_str(attrs, "elem_avocet_ty").unwrap_or_default(),
                            );
                        } else {
                            wasm_i32(&mut self.code, 0);
                        }
                        self.call_runtime(FN_LIST_CLEAR);
                    }
                }
                "avocet.index_get" => {
                    if let (Some((res, ty)), [(list, _), (index, _)]) =
                        (result, operands.as_slice())
                    {
                        if *ty == MlirType::I128 {
                            self.emit_memref_addr(list, std::slice::from_ref(index));
                            self.emit_wasm_load(WasmValType::I64, 0);
                            self.emit_memref_addr(list, std::slice::from_ref(index));
                            wasm_i32(&mut self.code, 8);
                            self.code.push(0x6A);
                            self.emit_wasm_load(WasmValType::I64, 0);
                            self.emit_set_typed(res, ty);
                        } else {
                            self.emit_memref_addr(list, std::slice::from_ref(index));
                            self.emit_wasm_load_typed(ty, 0);
                            self.emit_set_typed(res, ty);
                        }
                    }
                }
                "avocet.index_set" => {
                    if let [(list, _), (index, _), (value, ty)] = operands.as_slice() {
                        // The displaced element is released after the list holds the new one.
                        let displaced = attr_str(attrs, "release_ty").map(|release| {
                            let old = self.temp_value(&MlirType::AvocetObj);
                            self.emit_memref_addr(list, std::slice::from_ref(index));
                            self.emit_wasm_load(WasmValType::I32, 0);
                            self.emit_set(&old, WasmValType::I32);
                            (old, release)
                        });
                        if *ty == MlirType::I128 {
                            for lane in 0..2 {
                                self.emit_memref_addr(list, std::slice::from_ref(index));
                                if lane == 1 {
                                    wasm_i32(&mut self.code, 8);
                                    self.code.push(0x6A);
                                }
                                self.emit_get_lane(value, lane);
                                self.emit_wasm_store(WasmValType::I64, 0);
                            }
                        } else {
                            self.emit_memref_addr(list, std::slice::from_ref(index));
                            self.emit_get_typed(value, ty);
                            self.emit_wasm_store_typed(ty, 0);
                        }
                        if let Some((old, release)) = displaced {
                            self.emit_release(&old, release);
                        }
                    }
                }
                "avocet.list_move" => {
                    if let [(dst, _), (dst_index, _), (src, _), (src_index, _)] =
                        operands.as_slice()
                    {
                        let checked = [(dst, dst_index), (src, src_index)]
                            .into_iter()
                            .filter(|_| !crate::llvm_lower::bool_attr(attrs, "in_bounds"));
                        for (list, index) in checked {
                            self.emit_get(index, WasmValType::I64);
                            self.emit_get(list, WasmValType::I32);
                            self.emit_wasm_load(WasmValType::I64, 0);
                            self.code.push(0x5A); // i64.ge_u
                            self.code.extend([0x04, 0x40]); // if (out of bounds)
                            self.emit_call_site_context();
                            self.emit_get(index, WasmValType::I64);
                            self.emit_get(list, WasmValType::I32);
                            self.emit_wasm_load(WasmValType::I64, 0);
                            wasm_i32(&mut self.code, attr_int(attrs, "line").unwrap_or(0) as i32);
                            wasm_i32(&mut self.code, attr_int(attrs, "col").unwrap_or(0) as i32);
                            self.call_runtime(FN_TRAP_BOUNDS);
                            self.code.push(0x00); // unreachable
                            self.code.push(0x0B); // end if
                        }
                        self.emit_memref_addr(src, std::slice::from_ref(src_index));
                        self.emit_wasm_load(WasmValType::I64, 0);
                        self.emit_memref_addr(dst, std::slice::from_ref(dst_index));
                        self.emit_wasm_store(WasmValType::I64, 0);
                    }
                }
                "avocet.alloc_struct" | "avocet.stack_struct" | "avocet.tuple" => {
                    if let Some((res, _)) = result {
                        if let Some(&tag) =
                            attr_str(attrs, "ty").and_then(|variant| self.enum_tags.get(variant))
                        {
                            self.emit_enum(res, tag, operands, attrs);
                            return;
                        }
                        let size = self.layout_attr(op_name, attrs, "size").max(1) as i32;
                        if op_name == "avocet.stack_struct" {
                            self.emit_frame_address(res);
                            self.emit_static_header(res);
                        } else {
                            wasm_i32(&mut self.code, size);
                            self.call_runtime(FN_ALLOC);
                            self.emit_set(res, WasmValType::I32);
                        }
                        for (fi, (fv, fty)) in operands.iter().enumerate() {
                            // A field of size 0 (`()`) has no bytes to store.
                            if crate::llvm_lower::zero_sized_field(attrs, fi) {
                                continue;
                            }
                            let key = format!("field_offset_{fi}");
                            let offset = self.layout_attr(op_name, attrs, &key);
                            self.emit_store_typed(res, fv, fty, offset);
                        }
                    }
                }
                "avocet.borrow_field" => {
                    if let (Some((res, _)), Some((base, _))) = (result, operands.first()) {
                        let offset = self.layout_attr(op_name, attrs, "offset");
                        self.emit_get(base, WasmValType::I32);
                        wasm_i32(&mut self.code, offset as i32);
                        self.code.push(0x6A);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.borrow_index" => {
                    if let (Some((res, _)), [(list, _), (index, _)]) = (result, operands.as_slice())
                    {
                        self.emit_memref_addr(list, std::slice::from_ref(index));
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.field_get" => {
                    if let (Some((res, rty)), Some((base, _))) = (result, operands.first()) {
                        let offset = self.layout_attr(op_name, attrs, "offset");
                        self.emit_load_typed(base, res, rty, offset);
                    }
                }
                // MVS copy-on-write of a record or tuple: the object itself when its header is
                // `0` (unique), otherwise a copy whose heap words take a reference, after the
                // update releases its reference to the shared original.
                "avocet.make_unique" => {
                    let attr_int = |name: &str| {
                        attrs.iter().find_map(|(k, v)| match v {
                            MlirAttr::Int(n) if k == name => Some(*n),
                            _ => None,
                        })
                    };
                    let kind = attrs.iter().find_map(|(k, v)| match v {
                        MlirAttr::Str(s) if k == "kind" => Some(s.as_str()),
                        _ => None,
                    });
                    match (result, operands.first(), kind) {
                        (Some((res, _)), Some((pool, _)), Some("pool"))
                            if attr_str(attrs, "ty")
                                .is_some_and(|ty| ty.starts_with("std.arena.Pool<")) =>
                        {
                            self.emit_get(pool, WasmValType::I32);
                            self.call_runtime(FN_POOL_UNIQUE);
                            self.emit_set(res, WasmValType::I32);
                        }
                        (Some((res, _)), Some((map, _)), Some("map")) => {
                            self.emit_get(map, WasmValType::I32);
                            self.call_runtime(FN_MAP_UNIQUE);
                            self.emit_set(res, WasmValType::I32);
                        }
                        (Some((res, _)), Some((list, _)), Some("list")) => {
                            let elem_rc = attrs.iter().any(|(key, val)| {
                                key == "elem_rc" && matches!(val, MlirAttr::Bool(true))
                            });
                            if elem_rc && attr_int("stride").is_some_and(|stride| stride > 8) {
                                self.unsupported.push(
                                    "wide reference-bearing list elements require per-field WASM RC metadata"
                                        .into(),
                                );
                                return;
                            }
                            self.emit_get(list, WasmValType::I32);
                            wasm_i32(&mut self.code, i32::from(elem_rc));
                            self.call_runtime(FN_LIST_UNIQUE);
                            self.emit_set(res, WasmValType::I32);
                        }
                        (Some((res, _)), Some((v, _)), Some("record" | "tuple")) => {
                            let size = self.layout_attr(op_name, attrs, "size").max(1);
                            let rc_offsets = attrs.iter().find_map(|(key, value)| match value {
                                MlirAttr::StrArray(offsets) if key == "rc_offsets" => {
                                    Some(offsets.clone())
                                }
                                _ => None,
                            });
                            let Some(rc_offsets) = rc_offsets else {
                                self.unsupported
                                    .push(format!("{op_name} without 'rc_offsets'"));
                                return;
                            };
                            self.emit_get(v, WasmValType::I32);
                            self.emit_set(res, WasmValType::I32);
                            // if v >= 8 (a heap payload) and its header is not 0
                            self.emit_get(v, WasmValType::I32);
                            self.code.push(0x41);
                            write_i32_leb(&mut self.code, 8);
                            self.code.push(0x4F); // i32.ge_u
                            self.code.push(0x04); // if void
                            self.code.push(0x40);
                            self.emit_get(v, WasmValType::I32);
                            self.code.push(0x41);
                            write_i32_leb(&mut self.code, 8);
                            self.code.push(0x6B); // i32.sub
                            self.emit_wasm_load(WasmValType::I64, 0);
                            self.code.push(0x42);
                            write_i64_leb(&mut self.code, 0);
                            self.code.push(0x52); // i64.ne
                            self.code.push(0x04); // if void
                            self.code.push(0x40);
                            self.code.push(0x41);
                            write_i32_leb(&mut self.code, size as i32);
                            self.call_runtime(FN_ALLOC);
                            self.emit_set(res, WasmValType::I32);
                            self.emit_get(res, WasmValType::I32);
                            self.emit_get(v, WasmValType::I32);
                            wasm_i32(&mut self.code, size as i32);
                            self.code.extend([0xFC, 10, 0, 0]); // memory.copy exact layout bytes
                            let offsets = rc_offsets.iter().filter_map(|s| s.parse::<u32>().ok());
                            for offset in offsets {
                                self.emit_get(res, WasmValType::I32);
                                self.emit_wasm_load(WasmValType::I32, offset);
                                self.call_runtime(FN_RC_INC);
                            }
                            self.emit_get(v, WasmValType::I32);
                            self.call_runtime(FN_UNSHARE);
                            self.code.push(0x0B); // end if
                            self.code.push(0x0B); // end if
                        }
                        _ => self.unsupported.push(format!(
                            "copy-on-write of {}",
                            attr_str(attrs, "ty").unwrap_or("unknown type")
                        )),
                    }
                }
                "avocet.field_set" => {
                    if operands.len() >= 2 {
                        let offset = self.layout_attr(op_name, attrs, "offset");
                        let displaced = attr_str(attrs, "release_ty").map(|release| {
                            let old = self.temp_value(&MlirType::AvocetObj);
                            self.emit_get(&operands[0].0, WasmValType::I32);
                            self.emit_wasm_load(WasmValType::I32, offset);
                            self.emit_set(&old, WasmValType::I32);
                            (old, release)
                        });
                        self.emit_store_typed(
                            &operands[0].0,
                            &operands[1].0,
                            &operands[1].1,
                            offset,
                        );
                        if let Some((old, release)) = displaced {
                            self.emit_release(&old, release);
                        }
                    }
                }
                "avocet.cast" => {
                    if let (Some((res, rty)), Some((src, _))) = (result, operands.first()) {
                        if *rty == MlirType::I128 {
                            // The only pointer-to-pair cast currently emitted is the `none`
                            // niche for `Id<T>?`; `Some(id)` already has the pair type.
                            if operands[0].1 == MlirType::I128 {
                                self.emit_get_typed(src, rty);
                            } else {
                                self.code.extend([0x42, 0, 0x42, 0]);
                            }
                            self.emit_set_typed(res, rty);
                            return;
                        }
                        let wt = mlir_ty_to_wasm(rty);
                        let source_ty = &operands[0].1;
                        let unsigned = attrs.iter().any(|(key, value)| {
                            key == "unsigned" && matches!(value, MlirAttr::Bool(true))
                        });
                        if wt == WasmValType::I64
                            && matches!(source_ty, MlirType::F32 | MlirType::F64)
                            && attrs.iter().any(|(key, value)| {
                                key == "saturating" && matches!(value, MlirAttr::Bool(true))
                            })
                        {
                            self.emit_get(src, mlir_ty_to_wasm(source_ty));
                            let sub = match (*source_ty == MlirType::F32, unsigned) {
                                (true, false) => 4,  // i64.trunc_sat_f32_s
                                (true, true) => 5,   // i64.trunc_sat_f32_u
                                (false, false) => 6, // i64.trunc_sat_f64_s
                                (false, true) => 7,  // i64.trunc_sat_f64_u
                            };
                            self.code.extend([0xFC, sub]);
                        } else if matches!(wt, WasmValType::F32 | WasmValType::F64)
                            && *source_ty == MlirType::I64
                            && unsigned
                        {
                            self.emit_get(src, WasmValType::I64);
                            self.code
                                .push(if wt == WasmValType::F32 { 0xB5 } else { 0xBA });
                        } else if wt == WasmValType::I64
                            && matches!(source_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                        {
                            self.emit_get(src, WasmValType::I32);
                            let signed = !attrs.iter().any(|(key, value)| {
                                key == "signed" && matches!(value, MlirAttr::Bool(false))
                            });
                            // Narrow loads are unsigned; normalize the declared width before widening.
                            let shift = match source_ty {
                                MlirType::I8 => 24,
                                MlirType::I16 => 16,
                                _ => 0,
                            };
                            if shift != 0 {
                                wasm_i32(&mut self.code, shift);
                                self.code.push(0x74); // i32.shl
                                wasm_i32(&mut self.code, shift);
                                self.code.push(if signed { 0x75 } else { 0x76 });
                            }
                            self.code.push(if signed { 0xAC } else { 0xAD });
                        } else {
                            self.emit_get(src, wt);
                        }
                        self.emit_set(res, wt);
                    }
                }
                "avocet.none_eq" => {
                    if let (Some((res, _)), [(value, value_ty)]) = (result, operands.as_slice()) {
                        if attrs.iter().any(|(key, value)| {
                            key == "two_word" && matches!(value, MlirAttr::Bool(true))
                        }) {
                            if *value_ty != MlirType::I128 {
                                self.unsupported.push(format!(
                                    "Id? none test without a two-word operand ({value_ty:?})"
                                ));
                                return;
                            }
                            self.emit_pair_is_zero(value);
                        } else {
                            self.emit_get(value, WasmValType::I32);
                            self.code.push(0x45); // i32.eqz
                        }
                        if attrs.iter().any(|(key, value)| {
                            key == "negate" && matches!(value, MlirAttr::Bool(true))
                        }) {
                            self.code.push(0x45); // i32.eqz
                        }
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                op if op == "avocet.map" || op.starts_with("avocet.map_") => {
                    self.emit_map_op(op, result.as_ref(), operands, attrs);
                }
                "avocet.cmp_eq" if operands.iter().all(|(_, ty)| *ty == MlirType::AvocetStr) => {
                    if let (Some((res, _)), [(left, _), (right, _)]) = (result, operands.as_slice())
                    {
                        self.emit_get(left, WasmValType::I32);
                        self.emit_get(right, WasmValType::I32);
                        self.call_runtime(FN_STR_EQ);
                        if attr_str(attrs, "op") == Some("Ne") {
                            self.code.push(0x45);
                        }
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.cmp_eq" => {
                    if let (Some((res, _)), [(left, left_ty), (right, right_ty)]) =
                        (result, operands.as_slice())
                    {
                        match (*left_ty == MlirType::I128, *right_ty == MlirType::I128) {
                            (true, true) => self.emit_pair_eq(left, right),
                            (true, false) => self.emit_pair_is_zero(left),
                            (false, true) => self.emit_pair_is_zero(right),
                            (false, false) => {
                                self.unsupported.push(format!(
                                    "unsupported wasm equality operands {left_ty:?} and {right_ty:?}"
                                ));
                                return;
                            }
                        }
                        if attr_str(attrs, "op") == Some("Ne") {
                            self.code.push(0x45);
                        }
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.const_str" => {
                    if let (Some((res, _)), Some(text)) = (result, attr_str(attrs, "value")) {
                        self.emit_static_str(text);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.utf8_byte" | "avocet.utf8_char" => {
                    if let (Some((res, _)), [(text, _), (index, _)]) = (result, operands.as_slice())
                    {
                        self.emit_utf8_cursor(res, text, index, op_name == "avocet.utf8_byte");
                    }
                }
                "avocet.str_method" => {
                    if let (Some((res, _)), [(text, MlirType::AvocetStr)], Some("chars")) =
                        (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_chars(res, text);
                    } else if let (Some((res, _)), [(text, MlirType::AvocetStr)], Some("lines")) =
                        (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_lines(res, text);
                    } else if let (
                        Some((res, _)),
                        [
                            (text, MlirType::AvocetStr),
                            (separator, MlirType::AvocetStr),
                        ],
                        Some("split"),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_split(res, text, separator);
                    } else if let (
                        Some((res, _)),
                        [
                            (text, MlirType::AvocetStr),
                            (from, MlirType::AvocetStr),
                            (to, MlirType::AvocetStr),
                        ],
                        Some("replace"),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_replace(res, text, from, to);
                    } else if let (
                        Some((res, _)),
                        [(text, MlirType::AvocetStr), (needle, MlirType::AvocetStr)],
                        Some(method @ ("contains" | "starts_with" | "ends_with" | "__find")),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_search(res, text, needle, method);
                    } else if let (
                        Some((res, _)),
                        [(left, MlirType::AvocetStr), (right, MlirType::AvocetStr)],
                        Some("compare"),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_compare(res, left, right);
                    } else if let (
                        Some((res, _)),
                        [(text, MlirType::AvocetStr), (count, MlirType::I64)],
                        Some("repeat"),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_repeat(res, text, count);
                    } else if let (
                        Some((res, _)),
                        [
                            (text, MlirType::AvocetStr),
                            (start, MlirType::I64),
                            (end, MlirType::I64),
                        ],
                        Some("slice"),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_slice(res, text, start, end);
                    } else if let (
                        Some((res, _)),
                        [(text, MlirType::AvocetStr)],
                        Some(method @ ("trim" | "trim_start" | "trim_end")),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_trim(res, text, method);
                    } else if let (
                        Some((res, _)),
                        [(text, MlirType::AvocetStr)],
                        Some(method @ ("to_upper" | "to_lower")),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_case(res, text, method == "to_upper");
                    } else if let (
                        Some((res, _)),
                        [
                            (text, MlirType::AvocetStr),
                            (width, MlirType::I64),
                            (fill, MlirType::AvocetStr),
                        ],
                        Some(method @ ("pad_left" | "pad_right")),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_pad(res, text, width, fill, method == "pad_left");
                    } else if let (
                        Some((res, _)),
                        [(text, MlirType::AvocetStr)],
                        Some(method @ ("__is_int" | "__to_int")),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_parse_int(res, text, method == "__to_int");
                    } else if let (
                        Some((res, _)),
                        [(text, MlirType::AvocetStr)],
                        Some(method @ ("__is_float" | "__to_float")),
                    ) = (result, operands.as_slice(), attr_str(attrs, "method"))
                    {
                        self.emit_string_parse_float(res, text, method == "__to_float");
                    } else {
                        self.unsupported.push(format!(
                            "str.{}",
                            attr_str(attrs, "method").unwrap_or("unknown")
                        ));
                    }
                }
                "avocet.str_concat" | "avocet.str_interp" => {
                    if attrs.iter().any(|(key, value)| {
                        key == "has_format_spec" && matches!(value, MlirAttr::Bool(true))
                    }) {
                        self.unsupported
                            .push("explicit string interpolation formats".into());
                    } else if let Some((res, _)) = result {
                        self.emit_string_interp(res, operands);
                        // `s += t` consumes the reference to `s`.
                        if attr_true(attrs, "owned_left") {
                            self.emit_release(&operands[0].0, PLAIN);
                        }
                    }
                }
                "avocet.u64_to_str" => {
                    if let (Some((res, _)), [(value, _)]) = (result, operands.as_slice()) {
                        self.emit_get(value, WasmValType::I64);
                        wasm_i32(&mut self.code, 0); // no sign
                        self.call_runtime(FN_FORMAT_DIGITS);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.float_to_fixed" => {
                    if let (Some((res, _)), [(value, _), (digits, _)]) =
                        (result, operands.as_slice())
                    {
                        self.emit_get(value, WasmValType::F64);
                        self.code.push(0xBD); // i64.reinterpret_f64
                        self.emit_get(digits, WasmValType::I64);
                        self.call_runtime(FN_TO_FIXED);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.str_join" => {
                    if let (
                        Some((res, _)),
                        [
                            (list, MlirType::AvocetList),
                            (separator, MlirType::AvocetStr),
                        ],
                    ) = (result, operands.as_slice())
                    {
                        self.emit_string_join(res, list, separator);
                    } else {
                        self.unsupported.push("invalid string join".into());
                    }
                }
                "avocet.arena_id_field" => {
                    if let (Some((res, _)), Some((id, _))) = (result, operands.first()) {
                        self.emit_get_lane(id, 0);
                        if attr_str(attrs, "field") == Some("generation") {
                            self.code.extend([0x42, 32, 0x88]);
                        }
                        self.code.push(0xA7);
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.const_none" | "avocet.zero" => {
                    if let Some((res, ty)) = result {
                        if *ty == MlirType::I128 {
                            self.code.extend([0x42, 0, 0x42, 0]);
                            self.emit_set_typed(res, ty);
                        } else if mlir_ty_to_wasm(ty) == WasmValType::I32 {
                            wasm_i32(&mut self.code, 0);
                            self.emit_set(res, WasmValType::I32);
                        } else {
                            self.unsupported.push(op_name.clone());
                        }
                    } else {
                        self.unsupported.push(op_name.clone());
                    }
                }
                "avocet.try_is_ok" => {
                    if let (Some((res, _)), Some((value, _))) = (result, operands.first()) {
                        let optional = attrs.iter().any(|(key, val)| {
                            key == "optional" && matches!(val, MlirAttr::Bool(true))
                        });
                        if optional && operands[0].1 == MlirType::I128 {
                            self.emit_pair_is_zero(value);
                            self.code.push(0x45); // present iff not the all-zero niche
                        } else {
                            self.emit_get(value, WasmValType::I32);
                            if optional {
                                self.code.extend([0x45, 0x45]);
                            } else {
                                self.emit_wasm_load(WasmValType::I64, 0);
                                self.code.push(0x50); // Ok has tag zero
                            }
                        }
                        self.emit_set(res, WasmValType::I32);
                    }
                }
                "avocet.propagate_try" => {
                    if let Some((res, ty)) = result
                        && attrs.iter().any(|(key, val)| {
                            key == "optional" && matches!(val, MlirAttr::Bool(true))
                        })
                    {
                        if *ty == MlirType::I128 {
                            self.code.extend([0x42, 0, 0x42, 0]);
                            self.emit_set_typed(res, ty);
                        } else {
                            wasm_i32(&mut self.code, 0);
                            self.emit_set(res, WasmValType::I32);
                        }
                    } else if let (
                        Some((res, _)),
                        [(value, _)],
                        Some(src_size),
                        Some(dst_size),
                        Some(err_ty),
                    ) = (
                        result,
                        operands.as_slice(),
                        attr_int(attrs, "source_box_size"),
                        attr_int(attrs, "target_box_size"),
                        attr_type(attrs, "err_ty"),
                    ) {
                        let payload_size = if *err_ty == MlirType::I128 { 16 } else { 8 };
                        if !matches!(src_size, 16 | 24)
                            || !matches!(dst_size, 16 | 24)
                            || src_size < payload_size + 8
                            || dst_size < payload_size + 8
                        {
                            self.unsupported
                                .push("invalid Result propagation layout".into());
                        } else if src_size == dst_size {
                            self.emit_get(value, WasmValType::I32);
                            self.emit_set(res, WasmValType::I32);
                        } else {
                            wasm_i32(&mut self.code, dst_size as i32);
                            self.call_runtime(FN_ALLOC);
                            self.emit_set(res, WasmValType::I32);
                            self.emit_get(res, WasmValType::I32);
                            self.emit_get(value, WasmValType::I32);
                            wasm_i32(&mut self.code, (payload_size + 8) as i32);
                            self.code.extend([0xFC, 10, 0, 0]); // memory.copy tag and error
                            let err_rc = attrs.iter().any(|(key, val)| {
                                key == "err_rc" && matches!(val, MlirAttr::Bool(true))
                            });
                            self.emit_transfer_box(value, err_rc);
                        }
                    } else {
                        self.unsupported.push(op_name.clone());
                    }
                }
                "avocet.unwrap_try" => {
                    if let (Some((res, ty)), Some((value, _))) = (result, operands.first()) {
                        if *ty == MlirType::I128 && operands[0].1 == MlirType::I128 {
                            self.emit_get_typed(value, ty);
                            self.emit_set_typed(res, ty);
                        } else {
                            self.emit_load_typed(value, res, ty, 8);
                            if attr_true(attrs, "payload_rc") {
                                self.emit_transfer_box(value, true);
                            }
                        }
                    }
                }
                "avocet.coalesce" => {
                    if let (Some((res, ty)), [(optional, _), (fallback, _)]) =
                        (result, operands.as_slice())
                    {
                        if *ty == MlirType::I128 && operands[0].1 == MlirType::I128 {
                            self.emit_pair_is_zero(optional);
                            self.code.extend([0x04, 0x40]); // if none, take the fallback pair
                            self.emit_get_typed(fallback, ty);
                            self.emit_set_typed(res, ty);
                            self.code.push(0x05);
                            self.emit_get_typed(optional, ty);
                            self.emit_set_typed(res, ty);
                            self.code.push(0x0B);
                            return;
                        }
                        let ty = mlir_ty_to_wasm(ty);
                        self.emit_get(optional, WasmValType::I32);
                        self.code.extend([0x04, ty as u8]); // if some
                        self.emit_get(optional, WasmValType::I32);
                        self.emit_wasm_load(ty, 8);
                        self.code.push(0x05);
                        self.emit_get(fallback, ty);
                        self.code.push(0x0B);
                        self.emit_set(res, ty);
                    }
                }
                op if op.starts_with("avocet.pool.") => {
                    if let Some((res, ty)) = result {
                        self.emit_pool_method(
                            &op["avocet.pool.".len()..],
                            res,
                            ty,
                            operands,
                            attrs.iter().any(|(key, value)| {
                                key == "elem_rc" && matches!(value, MlirAttr::Bool(true))
                            }),
                            attr_str(attrs, "pool_ty").unwrap_or_default(),
                        );
                    }
                }
                "avocet.enum_variant" => {
                    if let Some((res, _)) = result
                        && let Some(tag) = attr_str(attrs, "variant")
                            .and_then(|variant| self.enum_tags.get(variant))
                            .copied()
                    {
                        self.emit_enum(res, tag, operands, attrs);
                    } else {
                        self.unsupported.push("unknown enum variant".into());
                    }
                }
                // An `Id<T>?` has no box: it is `Some` unless its two words are zero.
                "avocet.variant_tag" if matches!(operands.as_slice(), [(_, MlirType::I128)]) => {
                    if let Some((res, ty)) = result {
                        let ty = mlir_ty_to_wasm(ty);
                        self.emit_pair_is_zero(&operands[0].0);
                        self.code.push(0x45); // i32.eqz
                        self.emit_coerce(WasmValType::I32, ty);
                        self.emit_set(res, ty);
                    }
                }
                "avocet.variant_tag" | "avocet.variant_field" => {
                    if let (Some((res, ty)), Some((value, _))) = (result, operands.first()) {
                        let offset = if op_name == "avocet.variant_tag" {
                            0
                        } else {
                            self.layout_attr(op_name, attrs, "offset")
                        };
                        self.emit_load_typed(value, res, ty, offset);
                    }
                }
                "avocet.call_builtin" => {
                    let callee = attr_str(attrs, "callee").unwrap_or("unknown");
                    if let Some((res, ty)) = result {
                        let result_ty = mlir_ty_to_wasm(ty);
                        let actual = if let Some(operation) = wasm_system::operation(callee) {
                            self.emit_system_call(operation, operands)
                        } else {
                            self.emit_time_builtin(callee, operands)
                        };
                        if let Some(actual) = actual {
                            self.emit_coerce(actual, result_ty);
                            self.emit_set(res, result_ty);
                            return;
                        }
                    }
                    if matches!(callee, "$print" | "$println")
                        && let [(value, ty)] = operands.as_slice()
                    {
                        let text = self.alloc_anon_local(WasmValType::I32);
                        self.emit_as_string(value, ty);
                        wasm_indexed(&mut self.code, 0x21, text);
                        wasm_indexed(&mut self.code, 0x20, text);
                        wasm_i32(&mut self.code, 8);
                        self.code.push(0x6A);
                        wasm_indexed(&mut self.code, 0x20, text);
                        self.emit_wasm_load(WasmValType::I32, 0);
                        self.call_runtime(FN_WRITE_STDOUT);
                        if callee == "$println" {
                            wasm_i32(&mut self.code, NEWLINE);
                            wasm_i32(&mut self.code, 1);
                            self.call_runtime(FN_WRITE_STDOUT);
                        }
                        if is_formatted(ty) {
                            self.emit_release_plain(text);
                        }
                        if let Some((res, ty)) = result {
                            wasm_i32(&mut self.code, 0);
                            let ty = mlir_ty_to_wasm(ty);
                            self.emit_coerce(WasmValType::I32, ty);
                            self.emit_set(res, ty);
                        }
                    } else if let Some((res, _)) = result
                        && matches!(
                            callee,
                            "std.arena.Pool.new" | "std.arena.Pool.with_capacity"
                        )
                    {
                        if let Some((capacity, _)) = operands.first() {
                            self.emit_get(capacity, WasmValType::I64);
                        } else {
                            self.code.extend([0x42, 0]);
                        }
                        let with_capacity = callee == "std.arena.Pool.with_capacity";
                        wasm_i32(&mut self.code, if with_capacity { 21 } else { 20 });
                        self.call_runtime(FN_POOL_NEW);
                        self.emit_set(res, WasmValType::I32);
                    } else if let Some((res, _)) = result
                        && let Some(tag) = self.enum_tags.get(callee).copied().or(match callee {
                            "Some" | "Err" => Some(1),
                            "Ok" => Some(0),
                            _ => None,
                        })
                    {
                        self.emit_enum(res, tag, operands, attrs);
                    } else {
                        self.unsupported.push(format!(
                            "builtin call to {}",
                            avocet_mir::source_callee(callee)
                        ));
                    }
                }
                _ => self.unsupported.push(op_name.clone()),
            },
            MlirOp::MemRefDealloc { .. } => {}
            other => self.unsupported.push(format!("`{}`", mlir_op_kind(other))),
        }
    }

    /// The Map operations. A key is a word: an integer, a `bool`, or the address of a string.
    fn emit_map_op(
        &mut self,
        op: &str,
        result: Option<&(MlirValue, MlirType)>,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
    ) {
        use WasmValType::I32;
        let value_ty = attr_type(attrs, "value_ty").cloned();
        match (op, result, operands) {
            // A literal: the map takes the keys and values that MIR moves into it.
            ("avocet.map", Some((res, _)), entries) => {
                let (Some(ty), Some(value_ty)) = (attr_str(attrs, "ty"), value_ty) else {
                    self.unsupported.push("a Map literal of this type".into());
                    return;
                };
                let Some(child) = self.release.map_value(ty, self.data) else {
                    self.unsupported.push(format!("release of type {ty}"));
                    return;
                };
                let size = self.layout_attr(op, attrs, "value_size");
                let stride = size.next_multiple_of(self.layout_attr(op, attrs, "value_align"));
                wasm_i32(&mut self.code, i32::from(attr_true(attrs, "key_str")));
                wasm_i32(&mut self.code, stride as i32);
                wasm_i32(&mut self.code, child as i32);
                wasm_i32(&mut self.code, (entries.len() / 2) as i32);
                self.call_runtime(FN_MAP_NEW);
                self.emit_set(res, I32);
                for pair in entries.chunks_exact(2) {
                    self.emit_map_insert(res, &pair[0], &pair[1].0, &value_ty, size);
                }
            }
            // `m[k] = v` takes the owned value and its own reference to the key.
            ("avocet.map_insert", _, [(map, _), key, (value, ty)]) => {
                if attr_true(attrs, "key_str") {
                    self.emit_get(&key.0, I32);
                    self.call_runtime(FN_RC_INC);
                }
                let size = self.layout_attr(op, attrs, "value_size");
                self.emit_map_insert(map, key, value, ty, size);
            }
            ("avocet.map_len", Some((res, _)), [(map, _)]) => {
                self.emit_get(map, I32);
                self.emit_wasm_load(WasmValType::I64, 0);
                self.emit_set(res, WasmValType::I64);
            }
            ("avocet.map_keys", Some((res, _)), [(map, _)]) => {
                self.emit_get(map, I32);
                wasm_i32(
                    &mut self.code,
                    attr_int(attrs, "stride").unwrap_or(8) as i32,
                );
                self.call_runtime(FN_MAP_KEYS);
                self.emit_set(res, I32);
            }
            ("avocet.map_contains", Some((res, _)), [(map, _), key]) => {
                self.emit_map_find(map, key, FN_MAP_FIND);
                self.code.extend([0x45, 0x45]);
                self.emit_set(res, I32);
            }
            // `map_get` returns an owned value, `map_lookup_borrowed` reads through the entry.
            ("avocet.map_get" | "avocet.map_lookup_borrowed", Some((res, ty)), [(map, _), key]) => {
                let found = self.temp_value(&MlirType::AvocetPtr);
                self.emit_map_find(map, key, FN_MAP_FIND);
                self.emit_set(&found, I32);
                self.emit_get(&found, I32);
                self.code.push(0x45);
                self.emit_trap_if(FN_TRAP_MAP_KEY);
                if self.layout_attr(op, attrs, "value_size") == 0 {
                    wasm_i32(&mut self.code, 0); // the only value of the type
                    self.emit_coerce(I32, mlir_ty_to_wasm(ty));
                    self.emit_set(res, mlir_ty_to_wasm(ty));
                    return;
                }
                self.emit_load_typed(&found, res, ty, 0);
                if op == "avocet.map_get" && attr_true(attrs, "value_rc") {
                    self.emit_get(res, I32);
                    self.call_runtime(FN_RC_INC);
                }
            }
            // `get` shares the value and `remove` moves it. Both return an optional.
            ("avocet.map_try_get" | "avocet.map_remove", Some((res, ty)), [(map, _), key]) => {
                let remove = op == "avocet.map_remove";
                let found = self.temp_value(&MlirType::AvocetPtr);
                let runtime = if remove { FN_MAP_REMOVE } else { FN_MAP_FIND };
                self.emit_map_find(map, key, runtime);
                self.emit_set(&found, I32);
                if *ty == MlirType::I128 {
                    self.code.extend([0x42, 0, 0x42, 0]);
                    self.emit_set_typed(res, ty);
                    self.emit_get(&found, I32);
                    self.code.extend([0x04, 0x40]);
                    self.emit_load_typed(&found, res, ty, 0);
                    self.code.push(0x0B);
                    return;
                }
                if attr_true(attrs, "niche_optional") {
                    self.unsupported.push(op.into());
                    return;
                }
                let box_size = self.layout_attr(op, attrs, "box_size");
                let size = self.layout_attr(op, attrs, "value_size");
                wasm_i32(&mut self.code, 0);
                self.emit_set(res, I32);
                self.emit_get(&found, I32);
                self.code.extend([0x04, 0x40]);
                wasm_i32(&mut self.code, box_size as i32);
                self.call_runtime(FN_ALLOC);
                self.emit_set(res, I32);
                self.emit_get(res, I32);
                self.code.extend([0x42, 1]);
                self.emit_wasm_store(WasmValType::I64, 0);
                self.emit_get(res, I32);
                wasm_i32(&mut self.code, avocet_hir::BOX_PAYLOAD_OFFSET as i32);
                self.code.push(0x6A);
                self.emit_get(&found, I32);
                wasm_i32(&mut self.code, size as i32);
                self.code.extend([0xFC, 10, 0, 0]); // memory.copy
                if !remove && attr_true(attrs, "value_rc") {
                    self.emit_get(&found, I32);
                    self.emit_wasm_load(I32, 0);
                    self.call_runtime(FN_RC_INC);
                }
                self.code.push(0x0B);
            }
            ("avocet.map_eq", Some((res, _)), [(left, _), (right, _)]) => {
                self.emit_map_eq(res, left, right, attrs);
            }
            _ => self.unsupported.push(op.into()),
        }
    }

    fn emit_map_find(&mut self, map: &MlirValue, key: &(MlirValue, MlirType), runtime: u32) {
        self.emit_get(map, WasmValType::I32);
        self.emit_word(&key.0, &key.1);
        self.call_runtime(runtime);
    }

    /// Stores `value` in the entry of an owned key.
    fn emit_map_insert(
        &mut self,
        map: &MlirValue,
        key: &(MlirValue, MlirType),
        value: &MlirValue,
        ty: &MlirType,
        size: u32,
    ) {
        let entry = self.temp_value(&MlirType::AvocetPtr);
        self.emit_map_find(map, key, FN_MAP_INSERT);
        self.emit_set(&entry, WasmValType::I32);
        if size != 0 {
            self.emit_store_typed(&entry, value, ty, 0);
        }
    }

    /// Whether two maps have the same keys with equal values (RFC-0019): equal lengths, and
    /// every entry of the left one has an equal value in the right one.
    fn emit_map_eq(
        &mut self,
        result: &MlirValue,
        left: &MlirValue,
        right: &MlirValue,
        attrs: &[(String, MlirAttr)],
    ) {
        use WasmValType::{I32, I64};
        let index = self.temp_value(&MlirType::AvocetPtr);
        let entry = self.temp_value(&MlirType::AvocetPtr);
        let other = self.temp_value(&MlirType::AvocetPtr);
        wasm_i32(&mut self.code, 0);
        self.emit_set(result, I32);
        wasm_i32(&mut self.code, 0);
        self.emit_set(&index, I32);
        self.code.extend([0x02, 0x40]); // block $different
        self.emit_get(left, I32);
        self.emit_wasm_load(I64, 0);
        self.emit_get(right, I32);
        self.emit_wasm_load(I64, 0);
        self.code.extend([0x52, 0x0D, 0]); // i64.ne; br_if $different
        self.code.extend([0x02, 0x40, 0x03, 0x40]); // block $equal; loop $entry
        self.emit_get(left, I32);
        self.emit_get(&index, I32);
        self.call_runtime(FN_MAP_NEXT);
        self.emit_set(&index, I32);
        self.emit_get(&index, I32);
        self.code.extend([0x45, 0x0D, 1]); // no entry is left: br_if $equal
        self.emit_get(left, I32);
        self.emit_get(&index, I32);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6B);
        self.call_runtime(FN_MAP_VALUE);
        self.emit_set(&entry, I32);
        self.emit_get(right, I32);
        self.emit_get(left, I32);
        self.emit_wasm_load(I32, 12); // the table starts with the keys
        self.emit_get(&index, I32);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6B);
        wasm_i32(&mut self.code, 3);
        self.code.extend([0x74, 0x6A]); // i32.shl; i32.add
        self.emit_wasm_load(I64, 0);
        self.call_runtime(FN_MAP_FIND);
        self.emit_set(&other, I32);
        self.emit_get(&other, I32);
        self.code.extend([0x45, 0x0D, 2]); // the key is missing: br_if $different

        let pair = |this: &mut Self, ty: &MlirType, offset: u32| {
            for value in [&entry, &other] {
                this.emit_get(value, I32);
                this.emit_wasm_load_typed(ty, offset);
            }
        };
        match (attr_str(attrs, "value_kind"), attr_str(attrs, "value_fn")) {
            (Some("unit"), _) => wasm_i32(&mut self.code, 1),
            (Some("str"), _) => {
                pair(self, &MlirType::AvocetStr, 0);
                self.call_runtime(FN_STR_EQ);
            }
            (Some("id"), _) => {
                pair(self, &MlirType::I64, 0);
                self.code.push(0x51);
                pair(self, &MlirType::I64, 8);
                self.code.extend([0x51, 0x71]); // i64.eq; i32.and
            }
            (Some(kind), _) => {
                let (ty, equal) = match kind {
                    "i8" => (MlirType::I8, 0x46),
                    "i16" => (MlirType::I16, 0x46),
                    "i32" => (MlirType::I32, 0x46),
                    "f32" => (MlirType::F32, 0x5B),
                    "f64" => (MlirType::F64, 0x61),
                    _ => (MlirType::I64, 0x51),
                };
                pair(self, &ty, 0);
                self.code.push(equal);
            }
            (None, function) => {
                // The equality function of the value type, which takes heap values.
                let function = function.unwrap_or_default();
                match self.fn_index_map.get(function) {
                    Some((index, sig)) if sig.params == [I32, I32] && sig.results == [I32] => {
                        let index = *index;
                        pair(self, &MlirType::AvocetObj, 0);
                        wasm_indexed(&mut self.code, 0x10, index);
                    }
                    _ => self.unsupported.push(format!("a call to `{function}`")),
                }
            }
        }
        self.code.extend([0x45, 0x0D, 2]); // different values: br_if $different
        self.code.extend([0x0C, 0, 0x0B, 0x0B]); // br $entry; end; end
        wasm_i32(&mut self.code, 1);
        self.emit_set(result, I32);
        self.code.push(0x0B);
        if attr_true(attrs, "negate") {
            self.emit_get(result, I32);
            self.code.push(0x45);
            self.emit_set(result, I32);
        }
    }

    fn call_runtime(&mut self, index: u32) {
        wasm_indexed(&mut self.code, 0x10, self.imports + index);
    }

    fn emit_system_call(
        &mut self,
        op: Operation,
        args: &[(MlirValue, MlirType)],
    ) -> Option<WasmValType> {
        let import = self.sys_index?;
        wasm_i32(&mut self.code, op.id as i32);
        for i in 0..2 {
            if i < op.strings {
                let (arg, _) = args.get(i)?;
                self.emit_get(arg, WasmValType::I32);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                self.emit_get(arg, WasmValType::I32);
                self.emit_wasm_load(WasmValType::I32, 0);
            } else if i == 1 && op.byte_argument {
                // The elements of a byte list are packed, as the system component reads them.
                let (arg, _) = args.get(1)?;
                self.emit_get(arg, WasmValType::I32);
                self.emit_wasm_load(WasmValType::I32, LIST_BUFFER);
                self.emit_get(arg, WasmValType::I32);
                self.emit_wasm_load(WasmValType::I32, 0);
            } else {
                wasm_i32(&mut self.code, 0);
                wasm_i32(&mut self.code, 0);
            }
        }
        if let Some((number, _)) = args.get(op.strings + usize::from(op.byte_argument)) {
            self.emit_get(number, WasmValType::I64);
        } else {
            self.code.extend([0x42, 0]);
        }
        wasm_i32(&mut self.code, HOST_SCRATCH);
        wasm_indexed(&mut self.code, 0x10, import);

        wasm_i32(&mut self.code, HOST_SCRATCH);
        self.emit_wasm_load(WasmValType::I32, 0);
        let wire = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x21, wire);
        let ty = match op.ret {
            SystemReturn::Plain(value) => self.emit_system_value(value, wire),
            SystemReturn::Result(value) => {
                self.emit_system_tagged(wire, value, SystemValue::String);
                WasmValType::I32
            }
            SystemReturn::IoResult => {
                self.emit_system_tagged(wire, SystemValue::OptionalString, SystemValue::IoError);
                WasmValType::I32
            }
        };
        // The host allocated the result with `cabi_realloc`; the value holds copies of it.
        wasm_indexed(&mut self.code, 0x20, wire);
        self.call_runtime(FN_FREE);
        Some(ty)
    }

    fn emit_system_tagged(&mut self, wire: u32, ok: SystemValue, err: SystemValue) {
        let tag = self.alloc_anon_local(WasmValType::I64);
        wasm_indexed(&mut self.code, 0x20, wire);
        self.emit_wasm_load(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x21, tag);
        let item = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, wire);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, item);
        let boxed = self.alloc_anon_local(WasmValType::I32);
        wasm_i32(&mut self.code, 16);
        self.call_runtime(FN_ALLOC);
        wasm_indexed(&mut self.code, 0x22, boxed);
        wasm_indexed(&mut self.code, 0x20, tag);
        self.emit_wasm_store(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x20, boxed);
        wasm_indexed(&mut self.code, 0x20, tag);
        self.code.extend([0x50, 0x04, 0x7E]); // Ok if tag is zero
        let ok_ty = self.emit_system_value(ok, item);
        if ok_ty == WasmValType::I32 {
            self.code.push(0xAD);
        }
        self.code.push(0x05);
        self.emit_system_value(err, item);
        self.code.extend([0xAD, 0x0B]);
        self.emit_wasm_store(WasmValType::I64, 8);
        wasm_indexed(&mut self.code, 0x20, boxed);
    }

    // The wire representation packs bytes, while the guest list stores an i64 per item.
    fn emit_system_value(&mut self, value: SystemValue, wire: u32) -> WasmValType {
        match value {
            SystemValue::Bytes => {
                let list = self.alloc_anon_local(WasmValType::I32);
                let len = self.alloc_anon_local(WasmValType::I32);
                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I32, 0);
                wasm_indexed(&mut self.code, 0x22, len);
                self.code.push(0xAD);
                wasm_i32(&mut self.code, mlir_memref_stride(&MlirType::I8) as i32);
                self.call_runtime(FN_LIST_NEW);
                wasm_indexed(&mut self.code, 0x22, list);
                self.emit_wasm_load(WasmValType::I32, LIST_BUFFER);
                wasm_indexed(&mut self.code, 0x20, wire);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x20, len);
                self.code.extend([0xFC, 0x0A, 0, 0]); // memory.copy
                wasm_indexed(&mut self.code, 0x20, list);
                WasmValType::I32
            }
            SystemValue::Url => {
                let record = self.alloc_anon_local(WasmValType::I32);
                let field = self.alloc_anon_local(WasmValType::I32);
                let fields = crate::wasm_system::URL_FIELDS;
                // Every field is a pointer to a string or to an optional, so `str` has its layout.
                let slots = avocet_hir::Ty::Tuple(vec![avocet_hir::Ty::Str; fields.len()]);
                let layout = avocet_hir::ValueLayouts::new(&[])
                    .record_layout(&slots)
                    .expect("a tuple of strings has a layout");
                wasm_i32(&mut self.code, layout.size as i32);
                self.call_runtime(FN_ALLOC);
                wasm_indexed(&mut self.code, 0x21, record);
                for (i, &item) in fields.iter().enumerate() {
                    let wire_offset = i as u32 * 8;
                    wasm_indexed(&mut self.code, 0x20, wire);
                    wasm_indexed(&mut self.code, 0x20, wire);
                    self.emit_wasm_load(WasmValType::I32, wire_offset);
                    self.code.push(0x6A);
                    wasm_indexed(&mut self.code, 0x21, field);
                    wasm_indexed(&mut self.code, 0x20, record);
                    self.emit_system_value(item, field);
                    self.code.push(0xAD);
                    self.emit_wasm_store(WasmValType::I64, layout.field_offsets[i] as u32);
                }
                wasm_indexed(&mut self.code, 0x20, record);
                WasmValType::I32
            }
            SystemValue::OptionalWord => {
                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I64, 0);
                self.code.extend([0x50, 0x04, 0x7F]);
                wasm_i32(&mut self.code, 0);
                self.code.push(0x05);
                let boxed = self.alloc_anon_local(WasmValType::I32);
                wasm_i32(&mut self.code, 16);
                self.call_runtime(FN_ALLOC);
                wasm_indexed(&mut self.code, 0x22, boxed);
                wasm_indexed(&mut self.code, 0x20, wire);
                wasm_i32(&mut self.code, 16);
                self.code.extend([0xFC, 10, 0, 0]);
                wasm_indexed(&mut self.code, 0x20, boxed);
                self.code.push(0x0B);
                WasmValType::I32
            }
            SystemValue::OptionalString => {
                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I64, 0);
                self.code.extend([0x50, 0x04, 0x7F]);
                wasm_i32(&mut self.code, 0); // none
                self.code.push(0x05);
                self.emit_system_tagged(wire, SystemValue::String, SystemValue::String);
                self.code.push(0x0B);
                WasmValType::I32
            }
            SystemValue::IoError => {
                let record = self.alloc_anon_local(WasmValType::I32);
                wasm_i32(&mut self.code, 8);
                self.call_runtime(FN_ALLOC);
                wasm_indexed(&mut self.code, 0x22, record);
                self.emit_system_value(SystemValue::String, wire);
                self.code.push(0xAD); // A record field occupies one i64 slot.
                self.emit_wasm_store(WasmValType::I64, 0);
                wasm_indexed(&mut self.code, 0x20, record);
                WasmValType::I32
            }
            SystemValue::Word => {
                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I64, 0);
                WasmValType::I64
            }
            SystemValue::String => {
                let size = self.alloc_anon_local(WasmValType::I32);
                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I32, 0);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x22, size);
                self.call_runtime(FN_ALLOC);
                let string = self.alloc_anon_local(WasmValType::I32);
                wasm_indexed(&mut self.code, 0x22, string);
                wasm_indexed(&mut self.code, 0x20, wire);
                wasm_indexed(&mut self.code, 0x20, size);
                self.code.extend([0xFC, 10, 0, 0]);
                wasm_indexed(&mut self.code, 0x20, string);
                WasmValType::I32
            }
            SystemValue::Strings => {
                let end = self.alloc_anon_local(WasmValType::I32);
                let list = self.alloc_anon_local(WasmValType::I32);
                let next = self.alloc_anon_local(WasmValType::I32);
                let cursor = self.alloc_anon_local(WasmValType::I32);

                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I64, 0);
                wasm_i32(&mut self.code, 8);
                self.call_runtime(FN_LIST_NEW);
                wasm_indexed(&mut self.code, 0x22, list);
                self.emit_wasm_load(WasmValType::I32, LIST_BUFFER);
                wasm_indexed(&mut self.code, 0x22, cursor);
                wasm_indexed(&mut self.code, 0x20, wire);
                self.emit_wasm_load(WasmValType::I32, 0);
                wasm_i32(&mut self.code, 3);
                self.code.extend([0x74, 0x6A]);
                wasm_indexed(&mut self.code, 0x21, end);
                wasm_indexed(&mut self.code, 0x20, wire);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x21, next);

                self.code.extend([0x02, 0x40, 0x03, 0x40]);
                wasm_indexed(&mut self.code, 0x20, cursor);
                wasm_indexed(&mut self.code, 0x20, end);
                self.code.extend([0x46, 0x0D, 1]);
                wasm_indexed(&mut self.code, 0x20, cursor);
                self.emit_system_value(SystemValue::String, next);
                self.emit_wasm_store(WasmValType::I32, 0);
                wasm_indexed(&mut self.code, 0x20, next);
                wasm_indexed(&mut self.code, 0x20, next);
                self.emit_wasm_load(WasmValType::I32, 0);
                wasm_i32(&mut self.code, 8);
                self.code.extend([0x6A, 0x6A]);
                wasm_indexed(&mut self.code, 0x21, next);
                wasm_indexed(&mut self.code, 0x20, cursor);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x21, cursor);
                self.code.extend([0x0C, 0, 0x0B, 0x0B]);
                wasm_indexed(&mut self.code, 0x20, list);
                WasmValType::I32
            }
        }
    }

    fn emit_time_builtin(
        &mut self,
        callee: &str,
        args: &[(MlirValue, MlirType)],
    ) -> Option<WasmValType> {
        let (first, _) = args.first()?;
        let (scale, op) = match callee {
            "std.time.Duration.as_nanos" => (1, None),
            "std.time.Duration.as_micros" => (1_000, Some(0x7F)),
            "std.time.Duration.as_millis" => (1_000_000, Some(0x7F)),
            "std.time.Duration.as_secs" => (1_000_000_000, Some(0x7F)),
            "std.time.secs_f64" => {
                self.emit_get(first, WasmValType::F64);
                self.code.push(0x44);
                self.code.extend(1_000_000_000_f64.to_le_bytes());
                self.code.extend([0xA2, 0xFC, 6]); // f64.mul, i64.trunc_sat_f64_s
                return Some(WasmValType::I64);
            }
            "std.time.Duration.as_secs_f64" => {
                self.emit_get(first, WasmValType::I64);
                self.code.extend([0xB9, 0x44]);
                self.code.extend(1_000_000_000_f64.to_le_bytes());
                self.code.push(0xA3);
                return Some(WasmValType::F64);
            }
            _ => return None,
        };
        self.emit_get(first, WasmValType::I64);
        if let Some(op) = op {
            self.code.push(0x42);
            write_i64_leb(&mut self.code, scale);
            self.code.push(op);
        }
        Some(WasmValType::I64)
    }

    fn emit_pool_method(
        &mut self,
        method: &str,
        result: &MlirValue,
        ty: &MlirType,
        args: &[(MlirValue, MlirType)],
        elem_rc: bool,
        pool_ty: &str,
    ) {
        if method == "insert" && *ty == MlirType::I128 {
            if let [(pool, _), (value, value_ty)] = args {
                self.emit_get(pool, WasmValType::I32);
                self.emit_pool_value(value, value_ty, elem_rc);
                self.call_runtime(FN_POOL_INSERT);
                self.emit_set_typed(result, ty);
            } else {
                self.unsupported
                    .push("Pool.insert with incorrect arity".into());
            }
            return;
        }
        let result_ty = mlir_ty_to_wasm(ty);
        let actual_ty = match (method, args) {
            ("len" | "is_empty", [(pool, _)]) => {
                self.emit_get(pool, WasmValType::I32);
                self.emit_wasm_load(WasmValType::I64, 0);
                if method == "is_empty" {
                    self.code.push(0x50);
                    WasmValType::I32
                } else {
                    WasmValType::I64
                }
            }
            ("insert", _) => {
                self.unsupported
                    .push("Pool.insert must produce a two-word Id value".into());
                return;
            }
            ("get" | "remove" | "contains" | "set", [(pool, _), (handle, _), ..]) => {
                self.emit_get(pool, WasmValType::I32);
                self.emit_get_lane(handle, 0);
                self.emit_get_lane(handle, 1);
                if method == "remove" {
                    self.call_runtime(FN_POOL_REMOVE);
                } else {
                    self.call_runtime(FN_POOL_FIND);
                }
                let found = self.alloc_anon_local(WasmValType::I32);
                wasm_indexed(&mut self.code, 0x21, found);
                match method {
                    "contains" => {
                        wasm_indexed(&mut self.code, 0x20, found);
                        self.code.extend([0x45, 0x45]);
                    }
                    "set" => {
                        let [_, _, (value, ty)] = args else {
                            self.unsupported
                                .push("Pool.set with incorrect arity".into());
                            return;
                        };
                        wasm_indexed(&mut self.code, 0x20, found);
                        self.code.extend([0x04, 0x40]); // if found
                        let old = self.alloc_anon_local(WasmValType::I32);
                        wasm_indexed(&mut self.code, 0x20, found);
                        self.emit_wasm_load(WasmValType::I32, 8);
                        wasm_indexed(&mut self.code, 0x21, old);
                        wasm_indexed(&mut self.code, 0x20, found);
                        self.emit_pool_value(value, ty, elem_rc);
                        self.emit_wasm_store(WasmValType::I32, 8);
                        wasm_indexed(&mut self.code, 0x20, old);
                        self.emit_descriptor(&pool_box(pool_ty));
                        self.call_runtime(FN_RELEASE);
                        self.code.push(0x0B);
                        wasm_indexed(&mut self.code, 0x20, found);
                        self.code.extend([0x45, 0x45]);
                    }
                    _ => {
                        // `get` shares the box with the pool; `remove` moves it out.
                        if method == "get" {
                            wasm_indexed(&mut self.code, 0x20, found);
                            self.code.extend([0x04, 0x7F]);
                            wasm_indexed(&mut self.code, 0x20, found);
                            self.emit_wasm_load(WasmValType::I32, 8);
                            self.code.push(0x05);
                            wasm_i32(&mut self.code, 0);
                            self.code.push(0x0B);
                            wasm_indexed(&mut self.code, 0x22, found);
                            self.call_runtime(FN_RC_INC);
                        }
                        wasm_indexed(&mut self.code, 0x20, found);
                    }
                }
                WasmValType::I32
            }
            ("clear", [(pool, _)]) => {
                self.emit_get(pool, WasmValType::I32);
                self.emit_descriptor(&pool_box(pool_ty));
                self.call_runtime(FN_POOL_CLEAR);
                wasm_i32(&mut self.code, 0); // unit
                WasmValType::I32
            }
            _ => {
                self.unsupported.push(format!("Pool.{method}"));
                return;
            }
        };
        self.emit_coerce(actual_ty, result_ty);
        self.emit_set(result, result_ty);
    }

    /// A pool slot holds an option box, so every word value (including zero) can be present.
    fn emit_pool_value(&mut self, value: &MlirValue, ty: &MlirType, carries_ref: bool) {
        if *ty == MlirType::I128 {
            self.unsupported.push(
                "Pool values wider than one word need a layout-aware WASM slot payload".into(),
            );
            return;
        }
        if carries_ref {
            self.emit_get(value, WasmValType::I32);
            self.call_runtime(FN_RC_INC);
        }
        let slot = self.alloc_anon_local(WasmValType::I32);
        wasm_i32(&mut self.code, 16);
        self.call_runtime(FN_ALLOC);
        wasm_indexed(&mut self.code, 0x22, slot);
        self.code.extend([0x42, 1]);
        self.emit_wasm_store(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x20, slot);
        self.emit_word(value, ty);
        self.emit_wasm_store(WasmValType::I64, 8);
        wasm_indexed(&mut self.code, 0x20, slot);
    }

    fn emit_static_str(&mut self, text: &str) {
        let offset = (DATA_START as usize + self.data.len()).next_multiple_of(8);
        self.data.resize(offset - DATA_START as usize, 0);
        self.data.extend((text.len() as u64).to_le_bytes());
        self.data.extend(text.as_bytes());
        wasm_i32(&mut self.code, offset as i32);
    }

    fn emit_as_string(&mut self, value: &MlirValue, ty: &MlirType) {
        match ty {
            MlirType::AvocetStr => self.emit_get(value, WasmValType::I32),
            MlirType::I1 => {
                self.emit_static_str("true");
                self.emit_static_str("false");
                self.emit_get(value, WasmValType::I32);
                self.code.push(0x1B); // select
            }
            MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64 => {
                self.emit_get(value, WasmValType::I64);
                self.call_runtime(FN_FORMAT_INT);
            }
            // An `f32` prints as the `f64` of the same value, as on native targets.
            MlirType::F32 | MlirType::F64 => {
                self.emit_get(value, WasmValType::F64);
                self.code.push(0xBD); // i64.reinterpret_f64
                wasm_i32(&mut self.code, -1); // the shortest digits
                self.call_runtime(FN_FORMAT_FLOAT);
            }
            _ => self
                .unsupported
                .push(format!("formatting {ty} as a string")),
        }
    }

    fn emit_utf8_cursor(
        &mut self,
        result: &MlirValue,
        text: &MlirValue,
        index: &MlirValue,
        byte: bool,
    ) {
        self.emit_get(text, WasmValType::I32);
        self.emit_get(index, WasmValType::I64);
        self.code.extend([0xA7, 0x6A]); // i32.wrap_i64, i32.add
        if byte {
            self.code.extend([0x2D, 0, 8, 0xAD]); // load8_u at byte offset 8, i64.extend_i32_u
            self.emit_set(result, WasmValType::I64);
            return;
        }

        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        let source = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x22, source);
        self.code.extend([0x2D, 0, 0]); // i32.load8_u
        let first = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x21, first);

        // The caller visits only leading bytes, so each threshold adds one byte.
        wasm_i32(&mut self.code, 1);
        for threshold in [0xC0, 0xE0, 0xF0] {
            wasm_indexed(&mut self.code, 0x20, first);
            wasm_i32(&mut self.code, threshold);
            self.code.extend([0x4F, 0x6A]); // i32.ge_u, i32.add
        }
        let width = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x22, width);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        self.emit_set(result, WasmValType::I32);
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.push(0xAD);
        self.emit_wasm_store(WasmValType::I64, 0);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, source);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.extend([0xFC, 10, 0, 0]); // memory.copy
    }

    fn emit_string_chars(&mut self, result: &MlirValue, text: &MlirValue) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let pos = self.alloc_anon_local(WasmValType::I32);
        let source = self.alloc_anon_local(WasmValType::I32);
        let first = self.alloc_anon_local(WasmValType::I32);
        let width = self.alloc_anon_local(WasmValType::I32);
        let character = self.alloc_anon_local(WasmValType::I32);

        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7); // string lengths fit the WASM address space
        wasm_indexed(&mut self.code, 0x21, len);
        self.code.extend([0x42, 0]);
        wasm_i32(&mut self.code, 8); // list of one-word string pointers
        self.call_runtime(FN_LIST_NEW);
        self.emit_set(result, WasmValType::I32);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, pos);

        self.code.extend([0x02, 0x40, 0x03, 0x40]); // block, loop
        wasm_indexed(&mut self.code, 0x20, pos);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]); // break when pos >= len
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, pos);
        self.code.push(0x6A);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x22, source);
        self.code.extend([0x2D, 0, 0]); // first byte
        wasm_indexed(&mut self.code, 0x21, first);
        wasm_i32(&mut self.code, 1);
        for threshold in [0xC0, 0xE0, 0xF0] {
            wasm_indexed(&mut self.code, 0x20, first);
            wasm_i32(&mut self.code, threshold);
            self.code.extend([0x4F, 0x6A]);
        }
        wasm_indexed(&mut self.code, 0x22, width);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        wasm_indexed(&mut self.code, 0x22, character);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.push(0xAD);
        self.emit_wasm_store(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x20, character);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, source);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.extend([0xFC, 10, 0, 0]); // memory.copy
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, character);
        self.code.extend([0xAD, 0x42, 0]); // pointer as one word; unused second word
        self.call_runtime(FN_LIST_PUSH);
        wasm_indexed(&mut self.code, 0x20, pos);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, pos);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]); // repeat; end loop and block
    }

    /// Append an owned copy of text[start..end] to a fresh string list.
    fn emit_append_substring(&mut self, list: &MlirValue, text: &MlirValue, start: u32, end: u32) {
        let size = self.alloc_anon_local(WasmValType::I32);
        let part = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, end);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, size);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        wasm_indexed(&mut self.code, 0x22, part);
        wasm_indexed(&mut self.code, 0x20, size);
        self.code.push(0xAD);
        self.emit_wasm_store(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x20, part);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.emit_get(text, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, size);
        self.code.extend([0xFC, 10, 0, 0]);
        self.emit_get(list, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, part);
        self.code.extend([0xAD, 0x42, 0]);
        self.call_runtime(FN_LIST_PUSH);
    }

    fn emit_string_lines(&mut self, result: &MlirValue, text: &MlirValue) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let start = self.alloc_anon_local(WasmValType::I32);
        let end = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);
        self.code.extend([0x42, 0]);
        wasm_i32(&mut self.code, 8);
        self.call_runtime(FN_LIST_NEW);
        self.emit_set(result, WasmValType::I32);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, start);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, cursor);

        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 8]);
        wasm_i32(&mut self.code, 10);
        self.code.extend([0x46, 0x04, 0x40]); // if LF
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x21, end);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.extend([0x4B, 0x04, 0x40]); // if nonempty line
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 7]); // byte preceding LF
        wasm_i32(&mut self.code, 13);
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, end);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x21, end);
        self.code.extend([0x0B, 0x0B]);
        self.emit_append_substring(result, text, start, end);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, start);
        self.code.push(0x0B); // end if LF
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, start);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x49, 0x04, 0x40]); // append unterminated final line
        self.emit_append_substring(result, text, start, len);
        self.code.push(0x0B);
    }

    /// Compare a nonempty needle at an in-bounds cursor; write the result to `matched`.
    #[allow(clippy::too_many_arguments)]
    fn emit_byte_match(
        &mut self,
        text: &MlirValue,
        needle: &MlirValue,
        cursor: u32,
        needle_len: u32,
        index: u32,
        matched: u32,
    ) {
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, index);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, matched);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, index);
        wasm_indexed(&mut self.code, 0x20, needle_len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, index);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 8]);
        self.emit_get(needle, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, index);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 8, 0x47, 0x04, 0x40]);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, matched);
        self.code.extend([0x0C, 2, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, index);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, index);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
    }

    fn emit_string_compare(&mut self, result: &MlirValue, left: &MlirValue, right: &MlirValue) {
        let left_len = self.alloc_anon_local(WasmValType::I32);
        let right_len = self.alloc_anon_local(WasmValType::I32);
        let left_byte = self.alloc_anon_local(WasmValType::I32);
        let right_byte = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let order = self.alloc_anon_local(WasmValType::I32);
        for (value, local) in [(left, left_len), (right, right_len)] {
            self.emit_get(value, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I64, 0);
            self.code.push(0xA7);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        for local in [cursor, order] {
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        for len in [left_len, right_len] {
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, len);
            self.code.extend([0x4F, 0x0D, 1]);
        }
        for (value, local) in [(left, left_byte), (right, right_byte)] {
            self.emit_get(value, WasmValType::I32);
            wasm_indexed(&mut self.code, 0x20, cursor);
            self.code.extend([0x6A, 0x2D, 0, 8]);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        wasm_indexed(&mut self.code, 0x20, left_byte);
        wasm_indexed(&mut self.code, 0x20, right_byte);
        self.code.extend([0x47, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, left_byte);
        wasm_indexed(&mut self.code, 0x20, right_byte);
        self.code.extend([0x49, 0x04, 0x7F]);
        wasm_i32(&mut self.code, -1);
        self.code.push(0x05);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x21, order);
        self.code.extend([0x0C, 2, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, order);
        self.code.extend([0x45, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, left_len);
        wasm_indexed(&mut self.code, 0x20, right_len);
        self.code.extend([0x49, 0x04, 0x7F]);
        wasm_i32(&mut self.code, -1);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, left_len);
        wasm_indexed(&mut self.code, 0x20, right_len);
        self.code.extend([0x4B, 0x04, 0x7F]);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x05);
        wasm_i32(&mut self.code, 0);
        self.code.extend([0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x21, order);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, order);
        self.code.push(0xAC);
        self.emit_set(result, WasmValType::I64);
    }

    fn emit_string_search(
        &mut self,
        result: &MlirValue,
        text: &MlirValue,
        needle: &MlirValue,
        method: &str,
    ) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let needle_len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let index = self.alloc_anon_local(WasmValType::I32);
        let matched = self.alloc_anon_local(WasmValType::I32);
        let found = self.alloc_anon_local(WasmValType::I32);
        for (value, local) in [(text, len), (needle, needle_len)] {
            self.emit_get(value, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I64, 0);
            self.code.push(0xA7);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        wasm_i32(&mut self.code, -1);
        wasm_indexed(&mut self.code, 0x21, found);
        wasm_indexed(&mut self.code, 0x20, needle_len);
        self.code.extend([0x45, 0x04, 0x40]); // empty needle matches at byte zero
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, found);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, needle_len);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4D, 0x04, 0x40]); // needle fits
        if method == "ends_with" {
            wasm_indexed(&mut self.code, 0x20, len);
            wasm_indexed(&mut self.code, 0x20, needle_len);
            self.code.push(0x6B);
        } else {
            wasm_i32(&mut self.code, 0);
        }
        wasm_indexed(&mut self.code, 0x21, cursor);
        if matches!(method, "contains" | "__find") {
            self.code.extend([0x02, 0x40, 0x03, 0x40]);
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, len);
            wasm_indexed(&mut self.code, 0x20, needle_len);
            self.code.extend([0x6B, 0x4B, 0x0D, 1]); // cursor > len - needle_len
        }
        self.emit_byte_match(text, needle, cursor, needle_len, index, matched);
        wasm_indexed(&mut self.code, 0x20, matched);
        self.code.extend([0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x21, found);
        if matches!(method, "contains" | "__find") {
            self.code.extend([0x0C, 2]); // leave scan block after first match
        }
        self.code.push(0x0B);
        if matches!(method, "contains" | "__find") {
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_i32(&mut self.code, 1);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, cursor);
            self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        }
        self.code.extend([0x0B, 0x0B]); // needle fits; empty needle
        wasm_indexed(&mut self.code, 0x20, found);
        if method == "__find" {
            self.code.push(0xAC); // i64.extend_i32_s preserves -1
            self.emit_set(result, WasmValType::I64);
        } else {
            wasm_i32(&mut self.code, -1);
            self.code.push(0x47);
            self.emit_set(result, WasmValType::I32);
        }
    }

    fn emit_string_split(&mut self, result: &MlirValue, text: &MlirValue, separator: &MlirValue) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let separator_len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let start = self.alloc_anon_local(WasmValType::I32);
        let index = self.alloc_anon_local(WasmValType::I32);
        let matched = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);
        self.emit_get(separator, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x22, separator_len);
        self.code.extend([0x45, 0x04, 0x40]); // empty separator
        self.emit_string_chars(result, text);
        self.code.push(0x05);
        self.code.extend([0x42, 0]);
        wasm_i32(&mut self.code, 8);
        self.call_runtime(FN_LIST_NEW);
        self.emit_set(result, WasmValType::I32);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, start);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, cursor);

        self.code.extend([0x02, 0x40, 0x03, 0x40]); // scan block and loop
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        // Compare only when the remaining input can contain the whole separator.
        wasm_indexed(&mut self.code, 0x20, separator_len);
        wasm_indexed(&mut self.code, 0x20, len);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6B);
        self.code.extend([0x4D, 0x04, 0x40]);
        self.emit_byte_match(text, separator, cursor, separator_len, index, matched);
        wasm_indexed(&mut self.code, 0x20, matched);
        self.code.extend([0x04, 0x40]);
        self.emit_append_substring(result, text, start, cursor);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, separator_len);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x22, cursor);
        wasm_indexed(&mut self.code, 0x21, start);
        self.code.extend([0x0C, 2]); // continue scan loop
        self.code.extend([0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        self.emit_append_substring(result, text, start, len);
        self.code.push(0x0B); // end empty separator if
    }

    /// Copy source[start..end] into the result's byte buffer, advancing the destination cursor.
    fn emit_copy_string_range(
        &mut self,
        result: &MlirValue,
        source: &MlirValue,
        start: u32,
        end: u32,
        destination: u32,
    ) {
        let size = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, end);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x21, size);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, destination);
        self.code.push(0x6A);
        self.emit_get(source, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, size);
        self.code.extend([0xFC, 10, 0, 0]);
        wasm_indexed(&mut self.code, 0x20, destination);
        wasm_indexed(&mut self.code, 0x20, size);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, destination);
    }

    fn emit_string_replace(
        &mut self,
        result: &MlirValue,
        text: &MlirValue,
        from: &MlirValue,
        to: &MlirValue,
    ) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let from_len = self.alloc_anon_local(WasmValType::I32);
        let to_len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let index = self.alloc_anon_local(WasmValType::I32);
        let matched = self.alloc_anon_local(WasmValType::I32);
        let start = self.alloc_anon_local(WasmValType::I32);
        let destination = self.alloc_anon_local(WasmValType::I32);
        let zero = self.alloc_anon_local(WasmValType::I32);
        let total = self.alloc_anon_local(WasmValType::I64);
        for (value, local) in [(text, len), (from, from_len), (to, to_len)] {
            self.emit_get(value, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I64, 0);
            self.code.push(0x42);
            write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
            self.code.push(0x56); // i64.gt_u
            self.emit_trap_if(FN_TRAP_MEMORY);
            self.emit_get(value, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I64, 0);
            self.code.push(0xA7);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.push(0xAD);
        wasm_indexed(&mut self.code, 0x21, total);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, zero);
        for copy in [false, true] {
            if copy {
                // `total` uses i64 so replacements cannot wrap a 32-bit allocation.
                wasm_indexed(&mut self.code, 0x20, total);
                self.code.push(0x42);
                write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
                self.code.push(0x56); // i64.gt_u
                self.emit_trap_if(FN_TRAP_MEMORY);
                wasm_indexed(&mut self.code, 0x20, total);
                self.code.push(0xA7);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                self.call_runtime(FN_ALLOC);
                self.emit_set(result, WasmValType::I32);
                self.emit_get(result, WasmValType::I32);
                wasm_indexed(&mut self.code, 0x20, total);
                self.emit_wasm_store(WasmValType::I64, 0);
                for local in [start, destination] {
                    wasm_i32(&mut self.code, 0);
                    wasm_indexed(&mut self.code, 0x21, local);
                }
            }
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, cursor);
            wasm_indexed(&mut self.code, 0x20, from_len);
            self.code.extend([0x04, 0x40]); // a zero-length pattern copies the input unchanged
            self.code.extend([0x02, 0x40, 0x03, 0x40]);
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, len);
            self.code.extend([0x4F, 0x0D, 1]);
            wasm_indexed(&mut self.code, 0x20, from_len);
            wasm_indexed(&mut self.code, 0x20, len);
            wasm_indexed(&mut self.code, 0x20, cursor);
            self.code.extend([0x6B, 0x4B, 0x0D, 1]); // not enough bytes remain
            self.emit_byte_match(text, from, cursor, from_len, index, matched);
            wasm_indexed(&mut self.code, 0x20, matched);
            self.code.extend([0x04, 0x40]);
            if copy {
                self.emit_copy_string_range(result, text, start, cursor, destination);
                self.emit_copy_string_range(result, to, zero, to_len, destination);
            } else {
                wasm_indexed(&mut self.code, 0x20, total);
                wasm_indexed(&mut self.code, 0x20, from_len);
                self.code.extend([0xAD, 0x7D]); // subtract matched bytes
                wasm_indexed(&mut self.code, 0x20, to_len);
                self.code.extend([0xAD, 0x7C]);
                wasm_indexed(&mut self.code, 0x21, total);
            }
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, from_len);
            self.code.push(0x6A);
            if copy {
                wasm_indexed(&mut self.code, 0x22, cursor);
                wasm_indexed(&mut self.code, 0x21, start);
            } else {
                wasm_indexed(&mut self.code, 0x21, cursor);
            }
            self.code.push(0x05);
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_i32(&mut self.code, 1);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, cursor);
            self.code.extend([0x0B, 0x0C, 0, 0x0B, 0x0B, 0x0B]);
        }
        self.emit_copy_string_range(result, text, start, len, destination);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_decode_utf8(
        &mut self,
        text: &MlirValue,
        cursor: u32,
        first: u32,
        width: u32,
        point: u32,
        byte_index: u32,
    ) {
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_indexed(&mut self.code, 0x21, first);
        wasm_i32(&mut self.code, 1);
        for threshold in [0xC0, 0xE0, 0xF0] {
            wasm_indexed(&mut self.code, 0x20, first);
            wasm_i32(&mut self.code, threshold);
            self.code.extend([0x4F, 0x6A]);
        }
        wasm_indexed(&mut self.code, 0x22, width);
        wasm_i32(&mut self.code, 1);
        self.code.extend([0x46, 0x04, 0x7F]);
        wasm_indexed(&mut self.code, 0x20, first);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, first);
        wasm_i32(&mut self.code, 127);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.extend([0x76, 0x71, 0x0B]);
        wasm_indexed(&mut self.code, 0x21, point);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, byte_index);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, byte_index);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.extend([0x4F, 0x0D, 1]);
        wasm_indexed(&mut self.code, 0x20, point);
        wasm_i32(&mut self.code, 6);
        self.code.push(0x74);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, byte_index);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, 63);
        self.code.extend([0x71, 0x72]);
        wasm_indexed(&mut self.code, 0x21, point);
        wasm_indexed(&mut self.code, 0x20, byte_index);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, byte_index);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
    }

    /// Classify a scalar for Final_Sigma: 0 other, 1 cased, 2 case-ignorable.
    fn emit_case_context(&mut self, point: u32, class: u32, table: i32, ascii: i32) {
        let low = self.alloc_anon_local(WasmValType::I32);
        let high = self.alloc_anon_local(WasmValType::I32);
        let mid = self.alloc_anon_local(WasmValType::I32);
        let probe = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, point);
        wasm_i32(&mut self.code, 128);
        self.code.extend([0x49, 0x04, 0x40]);
        wasm_i32(&mut self.code, ascii);
        wasm_indexed(&mut self.code, 0x20, point);
        self.code.extend([0x6A, 0x2D, 0, 0]);
        wasm_indexed(&mut self.code, 0x21, class);
        self.code.push(0x05);
        for (local, value) in [
            (low, 0),
            (high, (CASE_CONTEXT_TABLE.len() / 12) as i32),
            (class, 0),
        ] {
            wasm_i32(&mut self.code, value);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, low);
        wasm_indexed(&mut self.code, 0x20, high);
        self.code.extend([0x4F, 0x0D, 1]);
        wasm_indexed(&mut self.code, 0x20, low);
        wasm_indexed(&mut self.code, 0x20, high);
        self.code.push(0x6A);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x76);
        wasm_indexed(&mut self.code, 0x22, mid);
        wasm_i32(&mut self.code, 12);
        self.code.push(0x6C);
        wasm_i32(&mut self.code, table);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, probe);
        wasm_indexed(&mut self.code, 0x20, point);
        wasm_indexed(&mut self.code, 0x20, probe);
        self.emit_wasm_load(WasmValType::I32, 0);
        self.code.extend([0x49, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, mid);
        wasm_indexed(&mut self.code, 0x21, high);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, point);
        wasm_indexed(&mut self.code, 0x20, probe);
        self.emit_wasm_load(WasmValType::I32, 4);
        self.code.extend([0x4B, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, mid);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, low);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, probe);
        self.emit_wasm_load(WasmValType::I32, 8);
        wasm_indexed(&mut self.code, 0x21, class);
        self.code.extend([0x0C, 3, 0x0B, 0x0B]); // leave search block
        self.code.extend([0x0C, 0, 0x0B, 0x0B, 0x0B]);
    }

    fn emit_update_case_before(&mut self, class: u32, before: u32) {
        wasm_indexed(&mut self.code, 0x20, class);
        wasm_i32(&mut self.code, 2);
        self.code.extend([0x47, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, class);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x46);
        wasm_indexed(&mut self.code, 0x21, before);
        self.code.push(0x0B);
    }

    fn emit_string_case(&mut self, result: &MlirValue, text: &MlirValue, upper: bool) {
        let Some(table) = (if upper {
            self.unicode_tables.upper
        } else {
            self.unicode_tables.lower
        }) else {
            self.unsupported.push("missing Unicode case table".into());
            return;
        };
        let table_len = if upper {
            UPPERCASE_TABLE.len()
        } else {
            LOWERCASE_TABLE.len()
        };
        let context_tables = if upper {
            None
        } else if let (Some(context), Some(ascii), Some(sigma)) = (
            self.unicode_tables.context,
            self.unicode_tables.ascii,
            self.unicode_tables.final_sigma,
        ) {
            Some((context, ascii, sigma))
        } else {
            self.unsupported
                .push("missing Unicode case context tables".into());
            return;
        };
        let len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let first = self.alloc_anon_local(WasmValType::I32);
        let width = self.alloc_anon_local(WasmValType::I32);
        let point = self.alloc_anon_local(WasmValType::I32);
        let byte_index = self.alloc_anon_local(WasmValType::I32);
        let low = self.alloc_anon_local(WasmValType::I32);
        let high = self.alloc_anon_local(WasmValType::I32);
        let mid = self.alloc_anon_local(WasmValType::I32);
        let entry = self.alloc_anon_local(WasmValType::I32);
        let probe = self.alloc_anon_local(WasmValType::I32);
        let source = self.alloc_anon_local(WasmValType::I32);
        let size = self.alloc_anon_local(WasmValType::I32);
        let destination = self.alloc_anon_local(WasmValType::I32);
        let total = self.alloc_anon_local(WasmValType::I64);
        let before = self.alloc_anon_local(WasmValType::I32);
        let class = self.alloc_anon_local(WasmValType::I32);
        let final_sigma = self.alloc_anon_local(WasmValType::I32);
        let next_cursor = self.alloc_anon_local(WasmValType::I32);
        let next_first = self.alloc_anon_local(WasmValType::I32);
        let next_width = self.alloc_anon_local(WasmValType::I32);
        let next_point = self.alloc_anon_local(WasmValType::I32);
        let next_byte_index = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, total);
        for copy in [false, true] {
            if copy {
                wasm_indexed(&mut self.code, 0x20, total);
                self.code.push(0x42);
                write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
                self.code.push(0x56); // i64.gt_u
                self.emit_trap_if(FN_TRAP_MEMORY);
                wasm_indexed(&mut self.code, 0x20, total);
                self.code.push(0xA7);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                self.call_runtime(FN_ALLOC);
                self.emit_set(result, WasmValType::I32);
                self.emit_get(result, WasmValType::I32);
                wasm_indexed(&mut self.code, 0x20, total);
                self.emit_wasm_store(WasmValType::I64, 0);
                wasm_i32(&mut self.code, 0);
                wasm_indexed(&mut self.code, 0x21, destination);
            }
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, cursor);
            if !upper {
                wasm_i32(&mut self.code, 0);
                wasm_indexed(&mut self.code, 0x21, before);
            }
            self.code.extend([0x02, 0x40, 0x03, 0x40]);
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, len);
            self.code.extend([0x4F, 0x0D, 1]);
            self.emit_get(text, WasmValType::I32);
            wasm_indexed(&mut self.code, 0x20, cursor);
            self.code.extend([0x6A, 0x2D, 0, 8]);
            wasm_indexed(&mut self.code, 0x22, first);
            wasm_i32(&mut self.code, 128);
            self.code.extend([0x49, 0x04, 0x40]); // ASCII fast path
            wasm_i32(&mut self.code, 1);
            wasm_indexed(&mut self.code, 0x21, width);
            if copy {
                self.emit_get(result, WasmValType::I32);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x20, destination);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x20, first);
                wasm_i32(&mut self.code, i32::from(if upper { b'a' } else { b'A' }));
                self.code.push(0x4F);
                wasm_indexed(&mut self.code, 0x20, first);
                wasm_i32(&mut self.code, i32::from(if upper { b'z' } else { b'Z' }));
                self.code.extend([0x4D, 0x71, 0x04, 0x7F]);
                wasm_indexed(&mut self.code, 0x20, first);
                wasm_i32(&mut self.code, 32);
                self.code.push(if upper { 0x6B } else { 0x6A });
                self.code.push(0x05);
                wasm_indexed(&mut self.code, 0x20, first);
                self.code.extend([0x0B, 0x3A, 0, 0]);
                wasm_indexed(&mut self.code, 0x20, destination);
                wasm_i32(&mut self.code, 1);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x21, destination);
            } else {
                wasm_indexed(&mut self.code, 0x20, total);
                self.code.extend([0x42, 1, 0x7C]);
                wasm_indexed(&mut self.code, 0x21, total);
            }
            if let Some((_, ascii, _)) = context_tables {
                wasm_i32(&mut self.code, ascii);
                wasm_indexed(&mut self.code, 0x20, first);
                self.code.extend([0x6A, 0x2D, 0, 0]);
                wasm_indexed(&mut self.code, 0x21, class);
                self.emit_update_case_before(class, before);
            }
            self.code.push(0x05); // non-ASCII
            self.emit_decode_utf8(text, cursor, first, width, point, byte_index);
            if let Some((context, ascii, _)) = context_tables {
                wasm_i32(&mut self.code, 0);
                wasm_indexed(&mut self.code, 0x21, final_sigma);
                wasm_indexed(&mut self.code, 0x20, point);
                wasm_i32(&mut self.code, 0x03A3);
                self.code.push(0x46);
                wasm_indexed(&mut self.code, 0x20, before);
                self.code.extend([0x71, 0x04, 0x40]);
                wasm_i32(&mut self.code, 1);
                wasm_indexed(&mut self.code, 0x21, final_sigma);
                wasm_indexed(&mut self.code, 0x20, cursor);
                wasm_indexed(&mut self.code, 0x20, width);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x21, next_cursor);
                self.code.extend([0x02, 0x40, 0x03, 0x40]);
                wasm_indexed(&mut self.code, 0x20, next_cursor);
                wasm_indexed(&mut self.code, 0x20, len);
                self.code.extend([0x4F, 0x0D, 1]);
                self.emit_decode_utf8(
                    text,
                    next_cursor,
                    next_first,
                    next_width,
                    next_point,
                    next_byte_index,
                );
                self.emit_case_context(next_point, class, context, ascii);
                wasm_indexed(&mut self.code, 0x20, class);
                wasm_i32(&mut self.code, 2);
                self.code.extend([0x47, 0x04, 0x40]); // first non-ignorable character
                wasm_indexed(&mut self.code, 0x20, class);
                wasm_i32(&mut self.code, 1);
                self.code.extend([0x46, 0x04, 0x40]);
                wasm_i32(&mut self.code, 0);
                wasm_indexed(&mut self.code, 0x21, final_sigma);
                self.code.push(0x0B);
                self.code.extend([0x0C, 2, 0x0B]);
                wasm_indexed(&mut self.code, 0x20, next_cursor);
                wasm_indexed(&mut self.code, 0x20, next_width);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x21, next_cursor);
                self.code.extend([0x0C, 0, 0x0B, 0x0B, 0x0B]);
                self.emit_case_context(point, class, context, ascii);
                self.emit_update_case_before(class, before);
            }
            for (local, value) in [(low, 0), (high, (table_len / 16) as i32), (entry, 0)] {
                wasm_i32(&mut self.code, value);
                wasm_indexed(&mut self.code, 0x21, local);
            }
            self.code.extend([0x02, 0x40, 0x03, 0x40]); // binary search
            wasm_indexed(&mut self.code, 0x20, low);
            wasm_indexed(&mut self.code, 0x20, high);
            self.code.extend([0x4F, 0x0D, 1]);
            wasm_indexed(&mut self.code, 0x20, low);
            wasm_indexed(&mut self.code, 0x20, high);
            self.code.push(0x6A);
            wasm_i32(&mut self.code, 1);
            self.code.push(0x76);
            wasm_indexed(&mut self.code, 0x22, mid);
            wasm_i32(&mut self.code, 16);
            self.code.push(0x6C);
            wasm_i32(&mut self.code, table);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x22, probe);
            self.emit_wasm_load(WasmValType::I32, 0);
            wasm_indexed(&mut self.code, 0x20, point);
            self.code.extend([0x46, 0x04, 0x40]);
            wasm_indexed(&mut self.code, 0x20, probe);
            wasm_indexed(&mut self.code, 0x21, entry);
            self.code.extend([0x0C, 2, 0x0B]);
            wasm_indexed(&mut self.code, 0x20, probe);
            self.emit_wasm_load(WasmValType::I32, 0);
            wasm_indexed(&mut self.code, 0x20, point);
            self.code.extend([0x49, 0x04, 0x40]);
            wasm_indexed(&mut self.code, 0x20, mid);
            wasm_i32(&mut self.code, 1);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, low);
            self.code.push(0x05);
            wasm_indexed(&mut self.code, 0x20, mid);
            wasm_indexed(&mut self.code, 0x21, high);
            self.code.extend([0x0B, 0x0C, 0, 0x0B, 0x0B]);
            wasm_indexed(&mut self.code, 0x20, entry);
            self.code.extend([0x04, 0x40]);
            wasm_indexed(&mut self.code, 0x20, entry);
            self.emit_wasm_load(WasmValType::I32, 4);
            wasm_indexed(&mut self.code, 0x21, size);
            wasm_indexed(&mut self.code, 0x20, entry);
            wasm_i32(&mut self.code, 8);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, source);
            self.code.push(0x05);
            wasm_indexed(&mut self.code, 0x20, width);
            wasm_indexed(&mut self.code, 0x21, size);
            self.emit_get(text, WasmValType::I32);
            wasm_indexed(&mut self.code, 0x20, cursor);
            self.code.push(0x6A);
            wasm_i32(&mut self.code, 8);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, source);
            self.code.push(0x0B);
            if let Some((_, _, sigma)) = context_tables {
                wasm_indexed(&mut self.code, 0x20, final_sigma);
                self.code.extend([0x04, 0x40]);
                wasm_i32(&mut self.code, 2);
                wasm_indexed(&mut self.code, 0x21, size);
                wasm_i32(&mut self.code, sigma);
                wasm_indexed(&mut self.code, 0x21, source);
                self.code.push(0x0B);
            }
            if copy {
                self.emit_get(result, WasmValType::I32);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x20, destination);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x20, source);
                wasm_indexed(&mut self.code, 0x20, size);
                self.code.extend([0xFC, 10, 0, 0]);
                wasm_indexed(&mut self.code, 0x20, destination);
                wasm_indexed(&mut self.code, 0x20, size);
                self.code.push(0x6A);
                wasm_indexed(&mut self.code, 0x21, destination);
            } else {
                wasm_indexed(&mut self.code, 0x20, total);
                wasm_indexed(&mut self.code, 0x20, size);
                self.code.extend([0xAD, 0x7C]);
                wasm_indexed(&mut self.code, 0x21, total);
            }
            self.code.push(0x0B); // end ASCII branch
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, width);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, cursor);
            self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        }
    }

    fn emit_string_trim(&mut self, result: &MlirValue, text: &MlirValue, method: &str) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let first = self.alloc_anon_local(WasmValType::I32);
        let width = self.alloc_anon_local(WasmValType::I32);
        let point = self.alloc_anon_local(WasmValType::I32);
        let byte_index = self.alloc_anon_local(WasmValType::I32);
        let start = self.alloc_anon_local(WasmValType::I32);
        let end = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x22, len);
        wasm_indexed(&mut self.code, 0x21, start); // len denotes no non-whitespace yet
        for local in [cursor, end] {
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 8]);
        wasm_indexed(&mut self.code, 0x21, first);
        wasm_i32(&mut self.code, 1);
        for threshold in [0xC0, 0xE0, 0xF0] {
            wasm_indexed(&mut self.code, 0x20, first);
            wasm_i32(&mut self.code, threshold);
            self.code.extend([0x4F, 0x6A]);
        }
        wasm_indexed(&mut self.code, 0x22, width);
        wasm_i32(&mut self.code, 1);
        self.code.extend([0x46, 0x04, 0x7F]); // if ASCII, produce first byte
        wasm_indexed(&mut self.code, 0x20, first);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, first);
        wasm_i32(&mut self.code, 127);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.extend([0x76, 0x71, 0x0B]); // first & (127 >> width)
        wasm_indexed(&mut self.code, 0x21, point);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, byte_index);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, byte_index);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.extend([0x4F, 0x0D, 1]);
        wasm_indexed(&mut self.code, 0x20, point);
        wasm_i32(&mut self.code, 6);
        self.code.push(0x74);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, byte_index);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 8]);
        wasm_i32(&mut self.code, 63);
        self.code.extend([0x71, 0x72]);
        wasm_indexed(&mut self.code, 0x21, point);
        wasm_indexed(&mut self.code, 0x20, byte_index);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, byte_index);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);

        // Generate comparisons from the same Unicode table as native char::is_whitespace.
        wasm_i32(&mut self.code, 0);
        for &(lo, hi) in WHITE_SPACE_RANGES {
            wasm_indexed(&mut self.code, 0x20, point);
            wasm_i32(&mut self.code, lo);
            if lo == hi {
                self.code.push(0x46);
            } else {
                self.code.push(0x4F);
                wasm_indexed(&mut self.code, 0x20, point);
                wasm_i32(&mut self.code, hi);
                self.code.extend([0x4D, 0x71]);
            }
            self.code.push(0x72);
        }
        self.code.extend([0x45, 0x04, 0x40]); // if not whitespace
        wasm_indexed(&mut self.code, 0x20, start);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x21, start);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, end);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, width);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        if method == "trim_start" {
            wasm_indexed(&mut self.code, 0x20, len);
            wasm_indexed(&mut self.code, 0x21, end);
        } else if method == "trim_end" {
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, start);
        } else {
            wasm_indexed(&mut self.code, 0x20, start);
            wasm_indexed(&mut self.code, 0x20, len);
            self.code.extend([0x46, 0x04, 0x40]);
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, start);
            self.code.push(0x0B);
        }
        self.emit_owned_substring(result, text, start, end);
    }

    /// Allocate a copy of the in-bounds byte range [start, end).
    fn emit_owned_substring(&mut self, result: &MlirValue, text: &MlirValue, start: u32, end: u32) {
        let size = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, end);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, size);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        self.emit_set(result, WasmValType::I32);
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, size);
        self.code.push(0xAD);
        self.emit_wasm_store(WasmValType::I64, 0);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.emit_get(text, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, size);
        self.code.extend([0xFC, 10, 0, 0]);
    }

    fn emit_floor_string_boundary(
        &mut self,
        text: &MlirValue,
        offset: &MlirValue,
        len: u32,
        out: u32,
    ) {
        self.emit_get(offset, WasmValType::I64);
        self.code.extend([0x42, 0, 0x53, 0x04, 0x7F]); // offset < 0
        wasm_i32(&mut self.code, 0);
        self.code.push(0x05);
        self.emit_get(offset, WasmValType::I64);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0xAD, 0x56, 0x04, 0x7F]); // offset > len
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.push(0x05);
        self.emit_get(offset, WasmValType::I64);
        self.code.extend([0xA7, 0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x21, out);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, out);
        self.code.extend([0x45, 0x0D, 1]);
        wasm_indexed(&mut self.code, 0x20, out);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]); // the end of the string is a boundary
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, out);
        self.code.push(0x6A);
        self.code.extend([0x2D, 0, 8]);
        wasm_i32(&mut self.code, 0xC0);
        self.code.push(0x71);
        wasm_i32(&mut self.code, 0x80);
        self.code.extend([0x47, 0x0D, 1]); // stop unless it is a continuation byte
        wasm_indexed(&mut self.code, 0x20, out);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x21, out);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
    }

    fn emit_string_slice(
        &mut self,
        result: &MlirValue,
        text: &MlirValue,
        from: &MlirValue,
        to: &MlirValue,
    ) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let start = self.alloc_anon_local(WasmValType::I32);
        let end = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);
        self.emit_floor_string_boundary(text, from, len, start);
        self.emit_floor_string_boundary(text, to, len, end);
        wasm_indexed(&mut self.code, 0x20, end);
        wasm_indexed(&mut self.code, 0x20, start);
        self.code.extend([0x49, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, start);
        wasm_indexed(&mut self.code, 0x21, end);
        self.code.push(0x0B);
        self.emit_owned_substring(result, text, start, end);
    }

    fn emit_string_repeat(&mut self, result: &MlirValue, text: &MlirValue, count: &MlirValue) {
        let len = self.alloc_anon_local(WasmValType::I64);
        let times = self.alloc_anon_local(WasmValType::I64);
        let total = self.alloc_anon_local(WasmValType::I64);
        let written = self.alloc_anon_local(WasmValType::I32);
        let chunk = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x21, len);
        self.emit_get(count, WasmValType::I64);
        self.code.extend([0x42, 0, 0x57, 0x04, 0x7E]); // count <= 0
        self.code.extend([0x42, 0]);
        self.code.push(0x05);
        self.emit_get(count, WasmValType::I64);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x21, times);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x50, 0x45, 0x04, 0x40]); // len != 0
        wasm_indexed(&mut self.code, 0x20, times);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x80, 0x56]); // i64.div_u; i64.gt_u
        self.emit_trap_if(FN_TRAP_MEMORY);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, len);
        wasm_indexed(&mut self.code, 0x20, times);
        self.code.push(0x7E);
        wasm_indexed(&mut self.code, 0x22, total);
        self.code.push(0xA7);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        self.emit_set(result, WasmValType::I32);
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, total);
        self.emit_wasm_store(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x20, total);
        self.code.extend([0x50, 0x45, 0x04, 0x40]); // skip copy when output is empty
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.emit_get(text, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.push(0xA7);
        self.code.extend([0xFC, 10, 0, 0]);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, written);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, written);
        wasm_indexed(&mut self.code, 0x20, total);
        self.code.extend([0xA7, 0x4F, 0x0D, 1]);
        wasm_indexed(&mut self.code, 0x20, written);
        wasm_indexed(&mut self.code, 0x20, total);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x20, written);
        self.code.extend([0x6B, 0x49, 0x04, 0x7F]); // min(written, total-written)
        wasm_indexed(&mut self.code, 0x20, written);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, total);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x20, written);
        self.code.extend([0x6B, 0x0B]);
        wasm_indexed(&mut self.code, 0x21, chunk);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, written);
        self.code.push(0x6A);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, chunk);
        self.code.extend([0xFC, 10, 0, 0]);
        wasm_indexed(&mut self.code, 0x20, written);
        wasm_indexed(&mut self.code, 0x20, chunk);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, written);
        self.code.extend([0x0C, 0, 0x0B, 0x0B, 0x0B]);
    }

    fn emit_string_pad(
        &mut self,
        result: &MlirValue,
        text: &MlirValue,
        width: &MlirValue,
        fill: &MlirValue,
        left: bool,
    ) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let fill_len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let char_count = self.alloc_anon_local(WasmValType::I64);
        let pad_chars = self.alloc_anon_local(WasmValType::I64);
        let unit_bytes = self.alloc_anon_local(WasmValType::I32);
        let pad_bytes = self.alloc_anon_local(WasmValType::I32);
        let total = self.alloc_anon_local(WasmValType::I64);
        let dest = self.alloc_anon_local(WasmValType::I32);
        let first = self.alloc_anon_local(WasmValType::I32);
        let use_space = self.alloc_anon_local(WasmValType::I32);

        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);

        // Count UTF-8 scalar values in `text`: bytes with `(b & 0xC0) != 0x80`.
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, char_count);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, 0xC0);
        self.code.push(0x71);
        wasm_i32(&mut self.code, 0x80);
        self.code.extend([0x47, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, char_count);
        self.code.extend([0x42, 1, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, char_count);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);

        // `pad_chars = max(0, width - char_count)` (also 0 when `width <= 0`).
        self.emit_get(width, WasmValType::I64);
        wasm_indexed(&mut self.code, 0x20, char_count);
        self.code.extend([0x55, 0x04, 0x7E]); // width > char_count
        self.emit_get(width, WasmValType::I64);
        wasm_indexed(&mut self.code, 0x20, char_count);
        self.code.push(0x7D);
        self.code.push(0x05);
        self.code.extend([0x42, 0]);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x21, pad_chars);

        // Determine first character of `fill` (default `' '` if empty).
        self.emit_get(fill, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x22, fill_len);
        self.code.extend([0x45, 0x04, 0x40]); // fill is empty -> space
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, use_space);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, unit_bytes);
        self.code.push(0x05);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, use_space);
        self.emit_get(fill, WasmValType::I32);
        self.code.extend([0x2D, 0, 8]);
        wasm_indexed(&mut self.code, 0x21, first);
        wasm_i32(&mut self.code, 1);
        for threshold in [0xC0, 0xE0, 0xF0] {
            wasm_indexed(&mut self.code, 0x20, first);
            wasm_i32(&mut self.code, threshold);
            self.code.extend([0x4F, 0x6A]);
        }
        wasm_indexed(&mut self.code, 0x21, unit_bytes);
        self.code.push(0x0B);

        // Guard total byte size before allocation: `pad_chars <= (i32::MAX - 16 - len) / unit_bytes`.
        wasm_indexed(&mut self.code, 0x20, pad_chars);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0xAD, 0x7D]);
        wasm_indexed(&mut self.code, 0x20, unit_bytes);
        self.code.extend([0xAD, 0x80, 0x56]);
        self.emit_trap_if(FN_TRAP_MEMORY);

        wasm_indexed(&mut self.code, 0x20, pad_chars);
        wasm_indexed(&mut self.code, 0x20, unit_bytes);
        self.code.extend([0xAD, 0x7E, 0xA7]);
        wasm_indexed(&mut self.code, 0x21, pad_bytes);

        wasm_indexed(&mut self.code, 0x20, len);
        wasm_indexed(&mut self.code, 0x20, pad_bytes);
        self.code.extend([0x6A, 0xAD]);
        wasm_indexed(&mut self.code, 0x22, total);
        self.code.push(0xA7);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        self.emit_set(result, WasmValType::I32);
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, total);
        self.emit_wasm_store(WasmValType::I64, 0);

        // Write `text` at offset `pad_bytes` (pad_left) or `0` (pad_right).
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        if left {
            wasm_indexed(&mut self.code, 0x20, pad_bytes);
            self.code.push(0x6A);
        }
        self.emit_get(text, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0xFC, 10, 0, 0]);

        // Write `pad_bytes` of repeated fill character at offset `0` (pad_left) or `len` (pad_right).
        if left {
            wasm_i32(&mut self.code, 0);
        } else {
            wasm_indexed(&mut self.code, 0x20, len);
        }
        wasm_indexed(&mut self.code, 0x21, dest);
        wasm_i32(&mut self.code, 0);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, pad_bytes);
        self.code.extend([0x4F, 0x0D, 1]);
        wasm_indexed(&mut self.code, 0x20, use_space);
        self.code.extend([0x04, 0x40]);
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, dest);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        wasm_i32(&mut self.code, i32::from(b' '));
        self.code.extend([0x3A, 0, 8]);
        self.code.push(0x05);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, dest);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6A);
        self.emit_get(fill, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, unit_bytes);
        self.code.extend([0xFC, 10, 0, 0]);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, unit_bytes);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);
    }

    fn emit_string_parse_int(&mut self, result: &MlirValue, text: &MlirValue, return_value: bool) {
        let len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let byte = self.alloc_anon_local(WasmValType::I32);
        let neg = self.alloc_anon_local(WasmValType::I32);
        let ok = self.alloc_anon_local(WasmValType::I32);
        let acc = self.alloc_anon_local(WasmValType::I64);
        let limit = self.alloc_anon_local(WasmValType::I64);
        let digit = self.alloc_anon_local(WasmValType::I64);

        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);
        for local in [cursor, neg, ok] {
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, acc);

        self.code.extend([0x02, 0x40]); // parse block
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x45, 0x0D, 0]); // empty -> fail
        self.emit_get(text, WasmValType::I32);
        self.code.extend([0x2D, 0, 8]);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, i32::from(b'-'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, neg);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, byte);
        wasm_i32(&mut self.code, i32::from(b'+'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0B, 0x0B]);

        // Must have at least one digit after optional sign.
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 0]);

        // `limit = neg ? (i64::MAX as u64 + 1) : i64::MAX as u64`.
        wasm_indexed(&mut self.code, 0x20, neg);
        self.code.extend([0x04, 0x7E]);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::MIN); // 0x8000_0000_0000_0000 as u64 = 9223372036854775808
        self.code.push(0x05);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::MAX);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x21, limit);

        self.code.extend([0x02, 0x40, 0x03, 0x40]); // digit loop (depth 0=loop, 1=done, 2=fail)
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, i32::from(b'0'));
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, 10);
        self.code.extend([0x4F, 0x0D, 2]); // unsigned >= 10 -> not an ASCII digit -> fail
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.push(0xAD);
        wasm_indexed(&mut self.code, 0x21, digit);
        // Overflow check: `acc > (limit - digit) / 10` (unsigned).
        wasm_indexed(&mut self.code, 0x20, acc);
        wasm_indexed(&mut self.code, 0x20, limit);
        wasm_indexed(&mut self.code, 0x20, digit);
        self.code.push(0x7D);
        self.code.extend([0x42, 10, 0x80, 0x56, 0x0D, 2]);
        // `acc = acc * 10 + digit`
        wasm_indexed(&mut self.code, 0x20, acc);
        self.code.extend([0x42, 10, 0x7E]);
        wasm_indexed(&mut self.code, 0x20, digit);
        self.code.push(0x7C);
        wasm_indexed(&mut self.code, 0x21, acc);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);

        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, ok);
        self.code.push(0x0B); // end parse block

        if return_value {
            wasm_indexed(&mut self.code, 0x20, ok);
            self.code.extend([0x04, 0x7E]);
            wasm_indexed(&mut self.code, 0x20, neg);
            self.code.extend([0x04, 0x7E, 0x42, 0]);
            wasm_indexed(&mut self.code, 0x20, acc);
            self.code.push(0x7D);
            self.code.push(0x05);
            wasm_indexed(&mut self.code, 0x20, acc);
            self.code.push(0x0B);
            self.code.push(0x05);
            self.code.extend([0x42, 0, 0x0B]);
            self.emit_set(result, WasmValType::I64);
        } else {
            wasm_indexed(&mut self.code, 0x20, ok);
            self.emit_set(result, WasmValType::I32);
        }
    }

    /// Computes the unsigned 128-bit product `a * b` into `(out_hi, out_lo)` (all `i64` locals).
    fn emit_mul_u64_hi_lo(&mut self, a: u32, b: u32, out_hi: u32, out_lo: u32) {
        let a_lo = self.alloc_anon_local(WasmValType::I64);
        let a_hi = self.alloc_anon_local(WasmValType::I64);
        let b_lo = self.alloc_anon_local(WasmValType::I64);
        let b_hi = self.alloc_anon_local(WasmValType::I64);
        let p0 = self.alloc_anon_local(WasmValType::I64);
        let p1 = self.alloc_anon_local(WasmValType::I64);
        let p2 = self.alloc_anon_local(WasmValType::I64);
        let mid = self.alloc_anon_local(WasmValType::I64);

        for (src, lo, hi) in [(a, a_lo, a_hi), (b, b_lo, b_hi)] {
            wasm_indexed(&mut self.code, 0x20, src);
            self.code.push(0x42);
            write_i64_leb(&mut self.code, 0xFFFF_FFFF);
            self.code.push(0x83);
            wasm_indexed(&mut self.code, 0x21, lo);
            wasm_indexed(&mut self.code, 0x20, src);
            self.code.extend([0x42, 32, 0x88]);
            wasm_indexed(&mut self.code, 0x21, hi);
        }
        for (x, y, dst) in [(a_lo, b_lo, p0), (a_lo, b_hi, p1), (a_hi, b_lo, p2)] {
            wasm_indexed(&mut self.code, 0x20, x);
            wasm_indexed(&mut self.code, 0x20, y);
            self.code.push(0x7E);
            wasm_indexed(&mut self.code, 0x21, dst);
        }
        // `mid = (p0 >> 32) + (p1 & 0xFFFFFFFF) + (p2 & 0xFFFFFFFF)`
        wasm_indexed(&mut self.code, 0x20, p0);
        self.code.extend([0x42, 32, 0x88]);
        for p in [p1, p2] {
            wasm_indexed(&mut self.code, 0x20, p);
            self.code.push(0x42);
            write_i64_leb(&mut self.code, 0xFFFF_FFFF);
            self.code.extend([0x83, 0x7C]);
        }
        wasm_indexed(&mut self.code, 0x21, mid);

        // `out_lo = (p0 & 0xFFFFFFFF) | (mid << 32)`
        wasm_indexed(&mut self.code, 0x20, p0);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 0xFFFF_FFFF);
        self.code.push(0x83);
        wasm_indexed(&mut self.code, 0x20, mid);
        self.code.extend([0x42, 32, 0x86, 0x84]);
        wasm_indexed(&mut self.code, 0x21, out_lo);

        // `out_hi = (a_hi * b_hi) + (p1 >> 32) + (p2 >> 32) + (mid >> 32)`
        wasm_indexed(&mut self.code, 0x20, a_hi);
        wasm_indexed(&mut self.code, 0x20, b_hi);
        self.code.push(0x7E);
        for p in [p1, p2, mid] {
            wasm_indexed(&mut self.code, 0x20, p);
            self.code.extend([0x42, 32, 0x88, 0x7C]);
        }
        wasm_indexed(&mut self.code, 0x21, out_hi);
    }

    fn emit_string_parse_float(
        &mut self,
        result: &MlirValue,
        text: &MlirValue,
        return_value: bool,
    ) {
        let pow5_table = if return_value {
            let Some(table) = self.unicode_tables.pow5 else {
                self.unsupported
                    .push("missing WASM power-of-5 table for str.parse_float".into());
                return;
            };
            Some(table)
        } else {
            None
        };

        let len = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let rem = self.alloc_anon_local(WasmValType::I32);
        let byte = self.alloc_anon_local(WasmValType::I32);
        let neg = self.alloc_anon_local(WasmValType::I32);
        let ok = self.alloc_anon_local(WasmValType::I32);
        // special: 0 = decimal, 1 = inf, 2 = nan
        let special = self.alloc_anon_local(WasmValType::I32);
        let digits_seen = self.alloc_anon_local(WasmValType::I32);
        let sig_digits = self.alloc_anon_local(WasmValType::I32);
        let mantissa = self.alloc_anon_local(WasmValType::I64);
        let exp10 = self.alloc_anon_local(WasmValType::I32);
        let exp_neg = self.alloc_anon_local(WasmValType::I32);
        let exp_digits = self.alloc_anon_local(WasmValType::I32);
        let exp_val = self.alloc_anon_local(WasmValType::I32);
        let truncated = self.alloc_anon_local(WasmValType::I32);

        self.emit_get(text, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, len);
        for local in [
            cursor,
            neg,
            ok,
            special,
            digits_seen,
            sig_digits,
            exp10,
            exp_neg,
            exp_digits,
            exp_val,
            truncated,
        ] {
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, mantissa);

        self.code.extend([0x02, 0x40]); // outer parse block
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x45, 0x0D, 0]); // empty -> fail

        // Optional leading '+' or '-'.
        self.emit_get(text, WasmValType::I32);
        self.code.extend([0x2D, 0, 8]);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, i32::from(b'-'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, neg);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, byte);
        wasm_i32(&mut self.code, i32::from(b'+'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0B, 0x0B]);

        wasm_indexed(&mut self.code, 0x20, len);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, rem);
        self.code.extend([0x45, 0x0D, 0]); // sign only -> fail

        // Case-insensitive special literals: "nan", "inf", "infinity".
        let check_ascii_word = |this: &mut Self, word: &[u8], kind: i32| {
            wasm_indexed(&mut this.code, 0x20, rem);
            wasm_i32(&mut this.code, word.len() as i32);
            this.code.extend([0x46, 0x04, 0x40]);
            for (idx, &expected_ch) in word.iter().enumerate() {
                this.emit_get(text, WasmValType::I32);
                wasm_indexed(&mut this.code, 0x20, cursor);
                this.code.push(0x6A);
                this.code.extend([0x2D, 0, (8 + idx) as u8]);
                wasm_i32(&mut this.code, 0x20);
                this.code.push(0x72);
                wasm_i32(&mut this.code, i32::from(expected_ch));
                this.code.push(0x46);
                if idx > 0 {
                    this.code.push(0x71);
                }
            }
            this.code.extend([0x04, 0x40]);
            wasm_i32(&mut this.code, kind);
            wasm_indexed(&mut this.code, 0x21, special);
            wasm_i32(&mut this.code, 1);
            wasm_indexed(&mut this.code, 0x21, ok);
            this.code.extend([0x0C, 2, 0x0B, 0x0B]);
        };
        check_ascii_word(self, b"nan", 2);
        check_ascii_word(self, b"inf", 1);
        check_ascii_word(self, b"infinity", 1);

        // Integer part digits.
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, i32::from(b'0'));
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, 10);
        self.code.extend([0x4F, 0x0D, 1]); // stop at non-digit
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, digits_seen);
        // Accumulate up to 19 significant digits (skipping leading zeros).
        wasm_indexed(&mut self.code, 0x20, sig_digits);
        wasm_i32(&mut self.code, 19);
        self.code.extend([0x49, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sig_digits);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.extend([0x72, 0x04, 0x40]); // sig_digits != 0 || byte != 0
        wasm_indexed(&mut self.code, 0x20, mantissa);
        self.code.extend([0x42, 10, 0x7E]);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.extend([0xAD, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, mantissa);
        wasm_indexed(&mut self.code, 0x20, sig_digits);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, sig_digits);
        self.code.push(0x0B);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, exp10);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.extend([0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, truncated);
        self.code.extend([0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);

        // Optional '.' and fractional digits.
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x49, 0x04, 0x40]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, i32::from(b'.'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, i32::from(b'0'));
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, 10);
        self.code.extend([0x4F, 0x0D, 1]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, digits_seen);
        wasm_indexed(&mut self.code, 0x20, sig_digits);
        wasm_i32(&mut self.code, 19);
        self.code.extend([0x49, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sig_digits);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.extend([0x72, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, mantissa);
        self.code.extend([0x42, 10, 0x7E]);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.extend([0xAD, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, mantissa);
        wasm_indexed(&mut self.code, 0x20, sig_digits);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, sig_digits);
        self.code.push(0x0B);
        // Every fractional digit before 19 sig digits shifts decimal point left by 1.
        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x21, exp10);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.extend([0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, truncated);
        self.code.extend([0x0B, 0x0B]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B, 0x0B, 0x0B]);

        // Must have seen at least one digit in integer or fractional part.
        wasm_indexed(&mut self.code, 0x20, digits_seen);
        self.code.extend([0x45, 0x0D, 0]);

        // Optional exponent ('e' | 'E') ('+' | '-')? digits+.
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x49, 0x04, 0x40]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, 0x20);
        self.code.push(0x72);
        wasm_i32(&mut self.code, i32::from(b'e'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x49, 0x04, 0x40]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, i32::from(b'-'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, exp_neg);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, byte);
        wasm_i32(&mut self.code, i32::from(b'+'));
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0B, 0x0B, 0x0B]);

        self.code.extend([0x02, 0x40, 0x03, 0x40]);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x4F, 0x0D, 1]);
        self.emit_get(text, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, cursor);
        self.code.extend([0x6A, 0x2D, 0, 8]);
        wasm_i32(&mut self.code, i32::from(b'0'));
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x22, byte);
        wasm_i32(&mut self.code, 10);
        self.code.extend([0x4F, 0x0D, 1]);
        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, exp_digits);
        // Saturate exponent magnitude at 100_000 to avoid `i32` wraparound.
        wasm_indexed(&mut self.code, 0x20, exp_val);
        wasm_i32(&mut self.code, 100_000);
        self.code.extend([0x48, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, exp_val);
        wasm_i32(&mut self.code, 10);
        self.code.push(0x6C);
        wasm_indexed(&mut self.code, 0x20, byte);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, exp_val);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_i32(&mut self.code, 1);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, cursor);
        self.code.extend([0x0C, 0, 0x0B, 0x0B]);

        // Exponent marker must be followed by at least one digit.
        wasm_indexed(&mut self.code, 0x20, exp_digits);
        self.code.extend([0x45, 0x0D, 2]);
        wasm_indexed(&mut self.code, 0x20, exp_neg);
        self.code.extend([0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_indexed(&mut self.code, 0x20, exp_val);
        self.code.push(0x6B);
        wasm_indexed(&mut self.code, 0x21, exp10);
        self.code.push(0x05);
        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_indexed(&mut self.code, 0x20, exp_val);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, exp10);
        self.code.extend([0x0B, 0x0B, 0x0B]);

        // Must consume entire string.
        wasm_indexed(&mut self.code, 0x20, cursor);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0x47, 0x0D, 0]);

        wasm_i32(&mut self.code, 1);
        wasm_indexed(&mut self.code, 0x21, ok);
        self.code.push(0x0B); // end outer parse block

        if !return_value {
            wasm_indexed(&mut self.code, 0x20, ok);
            self.emit_set(result, WasmValType::I32);
            return;
        }

        // Convert parsed `(ok, neg, special, mantissa, exp10, truncated)` to IEEE-754 `f64`.
        let pow5_base = pow5_table.unwrap();
        let sign_bits = self.alloc_anon_local(WasmValType::I64);
        let out_bits = self.alloc_anon_local(WasmValType::I64);
        let lz = self.alloc_anon_local(WasmValType::I64);
        let w = self.alloc_anon_local(WasmValType::I64);
        let entry = self.alloc_anon_local(WasmValType::I32);
        let p_hi = self.alloc_anon_local(WasmValType::I64);
        let p_lo = self.alloc_anon_local(WasmValType::I64);
        let p_exp2 = self.alloc_anon_local(WasmValType::I64);
        let prod_hi = self.alloc_anon_local(WasmValType::I64);
        let prod_lo = self.alloc_anon_local(WasmValType::I64);
        let low_hi = self.alloc_anon_local(WasmValType::I64);
        let low_lo = self.alloc_anon_local(WasmValType::I64);
        let prod_lo_new = self.alloc_anon_local(WasmValType::I64);
        let upper_bit = self.alloc_anon_local(WasmValType::I64);
        let biased_exp = self.alloc_anon_local(WasmValType::I64);
        let shift = self.alloc_anon_local(WasmValType::I64);
        let sig = self.alloc_anon_local(WasmValType::I64);
        let half_bit = self.alloc_anon_local(WasmValType::I64);
        let sticky = self.alloc_anon_local(WasmValType::I32);

        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        wasm_indexed(&mut self.code, 0x20, neg);
        self.code.extend([0xAD, 0x42, 63, 0x86]);
        wasm_indexed(&mut self.code, 0x21, sign_bits);

        self.code.extend([0x02, 0x40]); // convert block
        wasm_indexed(&mut self.code, 0x20, ok);
        self.code.extend([0x45, 0x0D, 0]); // invalid -> 0.0

        // Special values: 1 = inf, 2 = nan.
        wasm_indexed(&mut self.code, 0x20, special);
        wasm_i32(&mut self.code, 1);
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 0x7FF0_0000_0000_0000u64 as i64);
        self.code.push(0x84);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        wasm_indexed(&mut self.code, 0x20, special);
        wasm_i32(&mut self.code, 2);
        self.code.extend([0x46, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 0x7FF8_0000_0000_0000u64 as i64);
        self.code.push(0x84);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        // Zero mantissa -> signed zero.
        wasm_indexed(&mut self.code, 0x20, mantissa);
        self.code.extend([0x50, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        // Exponent out of table range -> signed infinity or signed zero.
        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_i32(&mut self.code, POW5_MAX_EXP);
        self.code.extend([0x4A, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 0x7FF0_0000_0000_0000u64 as i64);
        self.code.push(0x84);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_i32(&mut self.code, POW5_MIN_EXP);
        self.code.extend([0x48, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        // Normalize `mantissa` to bit 63 (`w = mantissa << clz(mantissa)`).
        wasm_indexed(&mut self.code, 0x20, mantissa);
        self.code.push(0x79); // i64.clz
        wasm_indexed(&mut self.code, 0x21, lz);
        wasm_indexed(&mut self.code, 0x20, mantissa);
        wasm_indexed(&mut self.code, 0x20, lz);
        self.code.push(0x86);
        wasm_indexed(&mut self.code, 0x21, w);

        // Look up `(p_hi, p_lo, p_exp2)` at `pow5_base + (exp10 - POW5_MIN_EXP) * 24`.
        wasm_indexed(&mut self.code, 0x20, exp10);
        wasm_i32(&mut self.code, POW5_MIN_EXP);
        self.code.push(0x6B);
        wasm_i32(&mut self.code, 24);
        self.code.push(0x6C);
        wasm_i32(&mut self.code, pow5_base);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x22, entry);
        self.emit_wasm_load(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x21, p_hi);
        wasm_indexed(&mut self.code, 0x20, entry);
        self.emit_wasm_load(WasmValType::I64, 8);
        wasm_indexed(&mut self.code, 0x21, p_lo);
        wasm_indexed(&mut self.code, 0x20, entry);
        self.emit_wasm_load(WasmValType::I64, 16);
        wasm_indexed(&mut self.code, 0x21, p_exp2);

        // 128-bit product `(prod_hi, prod_lo) = w * p_hi + ((w * p_lo) >> 64)`.
        self.emit_mul_u64_hi_lo(w, p_hi, prod_hi, prod_lo);
        self.emit_mul_u64_hi_lo(w, p_lo, low_hi, low_lo);
        wasm_indexed(&mut self.code, 0x20, prod_lo);
        wasm_indexed(&mut self.code, 0x20, low_hi);
        self.code.push(0x7C);
        wasm_indexed(&mut self.code, 0x22, prod_lo_new);
        wasm_indexed(&mut self.code, 0x20, prod_lo);
        self.code.extend([0x54, 0x04, 0x40]); // unsigned carry into prod_hi
        wasm_indexed(&mut self.code, 0x20, prod_hi);
        self.code.extend([0x42, 1, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, prod_hi);
        self.code.push(0x0B);
        wasm_indexed(&mut self.code, 0x20, prod_lo_new);
        wasm_indexed(&mut self.code, 0x21, prod_lo);

        // `upper_bit = prod_hi >> 63` (0 or 1); `biased_exp = p_exp2 + 63 - lz + upper_bit + 1023`.
        wasm_indexed(&mut self.code, 0x20, prod_hi);
        self.code.extend([0x42, 63, 0x88]);
        wasm_indexed(&mut self.code, 0x21, upper_bit);
        wasm_indexed(&mut self.code, 0x20, p_exp2);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 63 + 1023);
        self.code.push(0x7C);
        wasm_indexed(&mut self.code, 0x20, lz);
        self.code.push(0x7D);
        wasm_indexed(&mut self.code, 0x20, upper_bit);
        self.code.push(0x7C);
        wasm_indexed(&mut self.code, 0x21, biased_exp);

        // `shift = 10 + upper_bit`; for subnormals (`biased_exp <= 0`), add `1 - biased_exp`.
        self.code.extend([0x42, 10]);
        wasm_indexed(&mut self.code, 0x20, upper_bit);
        self.code.push(0x7C);
        wasm_indexed(&mut self.code, 0x21, shift);
        wasm_indexed(&mut self.code, 0x20, biased_exp);
        self.code.extend([0x42, 0, 0x57, 0x04, 0x40]); // biased_exp <= 0
        wasm_indexed(&mut self.code, 0x20, shift);
        self.code.extend([0x42, 1]);
        wasm_indexed(&mut self.code, 0x20, biased_exp);
        self.code.extend([0x7D, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, shift);
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, biased_exp);
        self.code.push(0x0B);

        // If `shift > 64`, value underflows below half of min subnormal -> signed zero.
        wasm_indexed(&mut self.code, 0x20, shift);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 64);
        self.code.extend([0x55, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        // Compute `sig`, `half_bit`, `sticky` (handling `shift == 64` cleanly without shift wrap).
        wasm_indexed(&mut self.code, 0x20, shift);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 64);
        self.code.extend([0x51, 0x04, 0x7E, 0x42, 0, 0x05]);
        wasm_indexed(&mut self.code, 0x20, prod_hi);
        wasm_indexed(&mut self.code, 0x20, shift);
        self.code.extend([0x88, 0x0B]);
        wasm_indexed(&mut self.code, 0x21, sig);

        wasm_indexed(&mut self.code, 0x20, prod_hi);
        wasm_indexed(&mut self.code, 0x20, shift);
        self.code.extend([0x42, 1, 0x7D, 0x88, 0x42, 1, 0x83]);
        wasm_indexed(&mut self.code, 0x21, half_bit);

        // `sticky = ((prod_hi & ((1 << (shift - 1)) - 1)) != 0) || (prod_lo != 0) || (low_lo != 0) || (truncated != 0)`
        wasm_indexed(&mut self.code, 0x20, prod_hi);
        self.code.extend([0x42, 1]);
        wasm_indexed(&mut self.code, 0x20, shift);
        self.code
            .extend([0x42, 1, 0x7D, 0x86, 0x42, 1, 0x7D, 0x83, 0x42, 0, 0x52]);
        wasm_indexed(&mut self.code, 0x20, prod_lo);
        self.code.extend([0x42, 0, 0x52, 0x72]);
        wasm_indexed(&mut self.code, 0x20, low_lo);
        self.code.extend([0x42, 0, 0x52, 0x72]);
        wasm_indexed(&mut self.code, 0x20, truncated);
        self.code.push(0x72);
        wasm_indexed(&mut self.code, 0x21, sticky);

        // Round to nearest, ties to even: `if half_bit != 0 && (sticky != 0 || (sig & 1) != 0) { sig += 1 }`.
        wasm_indexed(&mut self.code, 0x20, half_bit);
        self.code.extend([0x42, 0, 0x52]);
        wasm_indexed(&mut self.code, 0x20, sticky);
        wasm_indexed(&mut self.code, 0x20, sig);
        self.code
            .extend([0x42, 1, 0x83, 0x42, 0, 0x52, 0x72, 0x71, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sig);
        self.code.extend([0x42, 1, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, sig);
        self.code.push(0x0B);

        // Carry out of 53-bit significand (`sig == 1 << 53`).
        wasm_indexed(&mut self.code, 0x20, sig);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 1i64 << 53);
        self.code.extend([0x51, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sig);
        self.code.extend([0x42, 1, 0x88]);
        wasm_indexed(&mut self.code, 0x21, sig);
        wasm_indexed(&mut self.code, 0x20, biased_exp);
        self.code.extend([0x42, 1, 0x7C]);
        wasm_indexed(&mut self.code, 0x21, biased_exp);
        self.code.push(0x0B);

        // Subnormal rounded up to minimum normal (`biased_exp == 0 && (sig & (1 << 52)) != 0`).
        wasm_indexed(&mut self.code, 0x20, biased_exp);
        self.code.push(0x50);
        wasm_indexed(&mut self.code, 0x20, sig);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 1i64 << 52);
        self.code.extend([0x83, 0x42, 0, 0x52, 0x71, 0x04, 0x40]);
        self.code.extend([0x42, 1]);
        wasm_indexed(&mut self.code, 0x21, biased_exp);
        self.code.push(0x0B);

        // Overflow to infinity (`biased_exp >= 2047`).
        wasm_indexed(&mut self.code, 0x20, biased_exp);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 2047);
        self.code.extend([0x59, 0x04, 0x40]);
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, 0x7FF0_0000_0000_0000u64 as i64);
        self.code.push(0x84);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.extend([0x0C, 1, 0x0B]);

        // Pack IEEE-754 `f64` bits.
        wasm_indexed(&mut self.code, 0x20, sign_bits);
        wasm_indexed(&mut self.code, 0x20, biased_exp);
        self.code.extend([0x42, 52, 0x86, 0x84]);
        wasm_indexed(&mut self.code, 0x20, sig);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, (1i64 << 52) - 1);
        self.code.extend([0x83, 0x84]);
        wasm_indexed(&mut self.code, 0x21, out_bits);
        self.code.push(0x0B); // end convert block

        wasm_indexed(&mut self.code, 0x20, out_bits);
        self.code.push(0xBF); // f64.reinterpret_i64
        self.emit_set(result, WasmValType::F64);
    }

    fn emit_join_copy(&mut self, result: &MlirValue, source: u32, destination: u32) {
        let len = self.alloc_anon_local(WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, source);
        self.emit_wasm_load(WasmValType::I32, 0);
        wasm_indexed(&mut self.code, 0x21, len);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, destination);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, source);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.extend([0xFC, 10, 0, 0]);
        wasm_indexed(&mut self.code, 0x20, destination);
        wasm_indexed(&mut self.code, 0x20, len);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, destination);
    }

    fn emit_string_join(&mut self, result: &MlirValue, list: &MlirValue, separator: &MlirValue) {
        let count = self.alloc_anon_local(WasmValType::I32);
        let buffer = self.alloc_anon_local(WasmValType::I32);
        let stride = self.alloc_anon_local(WasmValType::I32);
        let separator_ptr = self.alloc_anon_local(WasmValType::I32);
        let separator_len = self.alloc_anon_local(WasmValType::I64);
        let part = self.alloc_anon_local(WasmValType::I32);
        let cursor = self.alloc_anon_local(WasmValType::I32);
        let destination = self.alloc_anon_local(WasmValType::I32);
        let total = self.alloc_anon_local(WasmValType::I64);
        self.emit_get(list, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::from(i32::MAX / 16));
        self.code.push(0x56); // i64.gt_u
        self.emit_trap_if(FN_TRAP_MEMORY);
        self.emit_get(list, WasmValType::I32);
        self.emit_wasm_load(WasmValType::I64, 0);
        self.code.push(0xA7);
        wasm_indexed(&mut self.code, 0x21, count);
        for (offset, local) in [(LIST_BUFFER, buffer), (LIST_STRIDE, stride)] {
            self.emit_get(list, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I32, offset);
            wasm_indexed(&mut self.code, 0x21, local);
        }
        self.emit_get(separator, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x22, separator_ptr);
        self.emit_wasm_load(WasmValType::I64, 0);
        wasm_indexed(&mut self.code, 0x22, separator_len);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
        self.code.push(0x56); // i64.gt_u
        self.emit_trap_if(FN_TRAP_MEMORY);
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, total);
        for copy in [false, true] {
            if copy {
                wasm_indexed(&mut self.code, 0x20, total);
                self.code.push(0xA7);
                wasm_i32(&mut self.code, 8);
                self.code.push(0x6A);
                self.call_runtime(FN_ALLOC);
                self.emit_set(result, WasmValType::I32);
                self.emit_get(result, WasmValType::I32);
                wasm_indexed(&mut self.code, 0x20, total);
                self.emit_wasm_store(WasmValType::I64, 0);
                wasm_i32(&mut self.code, 0);
                wasm_indexed(&mut self.code, 0x21, destination);
            }
            wasm_i32(&mut self.code, 0);
            wasm_indexed(&mut self.code, 0x21, cursor);
            self.code.extend([0x02, 0x40, 0x03, 0x40]);
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, count);
            self.code.extend([0x4F, 0x0D, 1]);
            wasm_indexed(&mut self.code, 0x20, buffer);
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_indexed(&mut self.code, 0x20, stride);
            self.code.extend([0x6C, 0x6A]);
            self.emit_wasm_load(WasmValType::I32, 0);
            wasm_indexed(&mut self.code, 0x21, part);
            wasm_indexed(&mut self.code, 0x20, cursor);
            self.code.extend([0x04, 0x40]); // separator precedes every item except the first
            if copy {
                self.emit_join_copy(result, separator_ptr, destination);
            } else {
                wasm_indexed(&mut self.code, 0x20, total);
                wasm_indexed(&mut self.code, 0x20, separator_len);
                self.code.push(0x7C);
                wasm_indexed(&mut self.code, 0x21, total);
            }
            self.code.push(0x0B);
            if copy {
                self.emit_join_copy(result, part, destination);
            } else {
                wasm_indexed(&mut self.code, 0x20, part);
                self.emit_wasm_load(WasmValType::I64, 0);
                self.code.push(0x42);
                write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
                self.code.push(0x56); // i64.gt_u
                self.emit_trap_if(FN_TRAP_MEMORY);
                wasm_indexed(&mut self.code, 0x20, total);
                wasm_indexed(&mut self.code, 0x20, part);
                self.emit_wasm_load(WasmValType::I64, 0);
                self.code.push(0x7C);
                wasm_indexed(&mut self.code, 0x22, total);
                self.code.push(0x42);
                write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
                self.code.push(0x56); // i64.gt_u
                self.emit_trap_if(FN_TRAP_MEMORY);
            }
            wasm_indexed(&mut self.code, 0x20, cursor);
            wasm_i32(&mut self.code, 1);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, cursor);
            self.code.extend([0x0C, 0, 0x0B, 0x0B]);
        }
    }

    fn emit_string_interp(&mut self, result: &MlirValue, parts: &[(MlirValue, MlirType)]) {
        // Accumulate lengths in i64 so a sum cannot wrap in the 32-bit address space.
        let length = self.alloc_anon_local(WasmValType::I64);
        self.code.extend([0x42, 0]);
        wasm_indexed(&mut self.code, 0x21, length);
        let mut strings = Vec::with_capacity(parts.len());
        for (value, ty) in parts {
            let text = self.alloc_anon_local(WasmValType::I32);
            self.emit_as_string(value, ty);
            wasm_indexed(&mut self.code, 0x22, text);
            self.emit_wasm_load(WasmValType::I64, 0);
            wasm_indexed(&mut self.code, 0x20, length);
            self.code.push(0x7C);
            wasm_indexed(&mut self.code, 0x21, length);
            strings.push((text, is_formatted(ty)));
        }
        wasm_indexed(&mut self.code, 0x20, length);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::from(i32::MAX - 16));
        self.code.push(0x56); // i64.gt_u
        self.emit_trap_if(FN_TRAP_MEMORY);
        wasm_indexed(&mut self.code, 0x20, length);
        self.code.push(0xA7);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        self.call_runtime(FN_ALLOC);
        self.emit_set(result, WasmValType::I32);
        self.emit_get(result, WasmValType::I32);
        wasm_indexed(&mut self.code, 0x20, length);
        self.emit_wasm_store(WasmValType::I64, 0);
        let dest = self.alloc_anon_local(WasmValType::I32);
        self.emit_get(result, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6A);
        wasm_indexed(&mut self.code, 0x21, dest);
        let size = self.alloc_anon_local(WasmValType::I32);
        for (text, formatted) in strings {
            wasm_indexed(&mut self.code, 0x20, dest);
            wasm_indexed(&mut self.code, 0x20, text);
            wasm_i32(&mut self.code, 8);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x20, text);
            self.emit_wasm_load(WasmValType::I32, 0);
            wasm_indexed(&mut self.code, 0x22, size);
            self.code.extend([0xFC, 10, 0, 0]); // memory.copy
            wasm_indexed(&mut self.code, 0x20, dest);
            wasm_indexed(&mut self.code, 0x20, size);
            self.code.push(0x6A);
            wasm_indexed(&mut self.code, 0x21, dest);
            if formatted {
                self.emit_release_plain(text);
            }
        }
    }

    fn emit_word(&mut self, value: &MlirValue, ty: &MlirType) {
        if *ty == MlirType::I128 {
            self.unsupported
                .push("wide values cannot be stored in a one-word WASM collection".into());
            return;
        }
        let ty = mlir_ty_to_wasm(ty);
        self.emit_get(value, ty);
        match ty {
            WasmValType::F32 => self.code.extend([0xBC, 0xAD]), // i32.reinterpret_f32 then extend
            WasmValType::F64 => self.code.push(0xBD),           // i64.reinterpret_f64
            WasmValType::I32 => self.code.push(0xAD),
            WasmValType::I64 => {}
        }
    }

    /// Marks the object `res` as stack promoted (see [`STATIC_HEADER`]).
    fn emit_static_header(&mut self, res: &MlirValue) {
        self.emit_get(res, WasmValType::I32);
        wasm_i32(&mut self.code, 8);
        self.code.push(0x6B); // i32.sub
        self.code.push(0x42);
        write_i64_leb(&mut self.code, STATIC_HEADER);
        self.emit_wasm_store(WasmValType::I64, 0);
    }

    /// The layout attribute `key` of `op`, which lowering takes from `ValueLayouts`. A missing
    /// one fails the build: this backend never derives an offset or a size by itself.
    fn layout_attr(&mut self, op: &str, attrs: &[(String, MlirAttr)], key: &str) -> u32 {
        let value = attr_int(attrs, key).and_then(|value| u32::try_from(value).ok());
        value.unwrap_or_else(|| {
            self.unsupported
                .push(format!("{op} without layout attribute '{key}'"));
            0
        })
    }

    fn emit_enum(
        &mut self,
        res: &MlirValue,
        tag: i32,
        fields: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
    ) {
        // Optional IDs use the shared zero-pair niche representation, so Some(id) is the
        // ID's two lanes directly rather than an allocated tagged object.
        if tag != 0
            && fields.len() == 1
            && fields[0].1 == MlirType::I128
            && self
                .locals
                .get(&res.0)
                .is_some_and(|parts| parts.len() == 2)
        {
            self.emit_get_typed(&fields[0].0, &fields[0].1);
            self.emit_set_typed(res, &MlirType::I128);
            return;
        }

        // The box of a unit variant holds only the tag.
        let bytes = if fields.is_empty() {
            avocet_hir::BOX_PAYLOAD_OFFSET as u32
        } else {
            self.layout_attr("enum box", attrs, "size")
        };
        wasm_i32(&mut self.code, bytes as i32);
        self.call_runtime(FN_ALLOC);
        self.emit_set(res, WasmValType::I32);
        self.emit_get(res, WasmValType::I32);
        self.code.push(0x42);
        write_i64_leb(&mut self.code, i64::from(tag));
        self.emit_wasm_store(WasmValType::I64, 0);
        for (index, (field, ty)) in fields.iter().enumerate() {
            let offset = self.layout_attr("enum box", attrs, &format!("field_offset_{index}"));
            self.emit_store_typed(res, field, ty, offset);
        }
    }

    fn emit_memref_addr(&mut self, memref: &MlirValue, indices: &[MlirValue]) {
        self.emit_get(memref, WasmValType::I32);
        if let Some(idx) = indices.first() {
            self.emit_wasm_load(WasmValType::I32, LIST_BUFFER);
            self.emit_get(idx, WasmValType::I64);
            self.code.push(0xA7); // i32.wrap_i64
            self.emit_get(memref, WasmValType::I32);
            self.emit_wasm_load(WasmValType::I32, LIST_STRIDE);
            self.code.push(0x6C); // i32.mul (idx * element stride)
            self.code.push(0x6A); // buffer + byte_offset
        }
    }

    fn emit_wasm_load(&mut self, ty: WasmValType, offset: u32) {
        wasm_load(&mut self.code, ty, offset);
    }

    fn emit_wasm_store(&mut self, ty: WasmValType, offset: u32) {
        let (opcode, align) = match ty {
            WasmValType::I32 => (0x36, 2),
            WasmValType::I64 => (0x37, 3),
            WasmValType::F32 => (0x38, 2),
            WasmValType::F64 => (0x39, 3),
        };
        self.code.push(opcode);
        write_u32_leb(&mut self.code, align);
        write_u32_leb(&mut self.code, offset);
    }

    fn emit_wasm_load_typed(&mut self, ty: &MlirType, offset: u32) {
        wasm_load_typed(&mut self.code, ty, offset);
    }

    fn emit_wasm_store_typed(&mut self, ty: &MlirType, offset: u32) {
        match ty {
            MlirType::I1 | MlirType::I8 => {
                self.code.push(0x3A); // i32.store8
                write_u32_leb(&mut self.code, 0);
                write_u32_leb(&mut self.code, offset);
            }
            MlirType::I16 => {
                self.code.push(0x3B); // i32.store16
                write_u32_leb(&mut self.code, 1);
                write_u32_leb(&mut self.code, offset);
            }
            _ => {
                self.emit_wasm_store(mlir_ty_to_wasm(ty), offset);
            }
        }
    }
}

fn wasm_load(code: &mut Vec<u8>, ty: WasmValType, offset: u32) {
    let (opcode, align) = match ty {
        WasmValType::I32 => (0x28, 2),
        WasmValType::I64 => (0x29, 3),
        WasmValType::F32 => (0x2A, 2),
        WasmValType::F64 => (0x2B, 3),
    };
    code.push(opcode);
    write_u32_leb(code, align);
    write_u32_leb(code, offset);
}

fn wasm_load_typed(code: &mut Vec<u8>, ty: &MlirType, offset: u32) {
    let (opcode, align) = match ty {
        MlirType::I1 | MlirType::I8 => (0x2D, 0), // i32.load8_u
        MlirType::I16 => (0x2F, 1),               // i32.load16_u
        _ => return wasm_load(code, mlir_ty_to_wasm(ty), offset),
    };
    code.push(opcode);
    write_u32_leb(code, align);
    write_u32_leb(code, offset);
}

fn attr_str<'a>(attrs: &'a [(String, MlirAttr)], name: &str) -> Option<&'a str> {
    attrs.iter().find_map(|(key, value)| match value {
        MlirAttr::Str(s) if key == name => Some(s.as_str()),
        _ => None,
    })
}

fn attr_true(attrs: &[(String, MlirAttr)], name: &str) -> bool {
    let attr = attrs.iter().find(|(key, _)| key == name);
    matches!(attr, Some((_, MlirAttr::Bool(true))))
}

fn attr_int(attrs: &[(String, MlirAttr)], name: &str) -> Option<i64> {
    attrs.iter().find_map(|(key, value)| match value {
        MlirAttr::Int(n) if key == name => Some(*n),
        _ => None,
    })
}

fn attr_type<'a>(attrs: &'a [(String, MlirAttr)], name: &str) -> Option<&'a MlirType> {
    attrs.iter().find_map(|(key, value)| match value {
        MlirAttr::Type(ty) if key == name => Some(ty),
        _ => None,
    })
}

/// Whether `emit_as_string` writes a value of type `ty` to a new string.
fn is_formatted(ty: &MlirType) -> bool {
    matches!(
        ty,
        MlirType::I8
            | MlirType::I16
            | MlirType::I32
            | MlirType::I64
            | MlirType::F32
            | MlirType::F64
    )
}

/// Variant name of `op` (`VectorFma`, `LinalgGeneric`, ...) for unsupported-operation errors.
fn mlir_op_kind(op: &MlirOp) -> String {
    let debug = format!("{op:?}");
    debug
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or("operation")
        .to_string()
}

/// The rank-0 `memref.alloca` slots of `func` whose address never leaves a scalar
/// `memref.load`/`memref.store`, mapped to their element types.
///
/// `scf_memref_lower` turns each non-escaping mutable local into such a slot. Their addresses
/// are never observed, so the emitter keeps them in WASM locals instead of allocating linear
/// memory per slot and loading and storing through it on every access. Any other use of the
/// slot value (a call argument, a branch or yield value, a capture) keeps it in memory.
fn register_scalar_slots(func: &MlirFunc) -> HashMap<String, MlirType> {
    fn collect(ops: &[MlirOp], slots: &mut HashMap<String, MlirType>) {
        for op in ops {
            if let MlirOp::MemRefAlloca { result, elem_ty } = op {
                slots.insert(result.0.clone(), elem_ty.clone());
            }
            for_each_region(op, |inner| collect(inner, slots));
        }
    }
    fn escape(ops: &[MlirOp], slots: &HashMap<String, MlirType>, escaped: &mut BTreeSet<String>) {
        for op in ops {
            let operands = crate::verifier::op_operands(op);
            let slot_access = match op {
                MlirOp::MemRefLoad {
                    memref, indices, ..
                } if indices.is_empty() => Some(memref),
                MlirOp::MemRefStore {
                    memref, indices, ..
                } if indices.is_empty() => Some(memref),
                _ => None,
            };
            let mut uses: Vec<&MlirValue> = operands.into_iter().map(|(value, _)| value).collect();
            match op {
                MlirOp::ScfFor { yield_vals, .. } | MlirOp::AffineFor { yield_vals, .. } => {
                    uses.extend(yield_vals.iter().map(|(value, _)| value));
                }
                MlirOp::LinalgGeneric { yield_val, .. } => uses.push(&yield_val.0),
                MlirOp::AvocetParMap {
                    kernel_body: Some(kernel),
                    ..
                }
                | MlirOp::AvocetParReduce {
                    kernel_body: Some(kernel),
                    ..
                } => {
                    uses.extend(kernel.captures.iter().map(|(value, _)| value));
                    uses.extend(kernel.yield_val.iter().map(|(value, _)| value));
                }
                _ => {}
            }
            let mut skipped_access = false;
            for value in uses {
                // The slot operand of a scalar load or store is the one permitted use; the
                // stored value is still a use of its own.
                if !skipped_access && slot_access.is_some_and(|slot| std::ptr::eq(slot, value)) {
                    skipped_access = true;
                    continue;
                }
                if slots.contains_key(&value.0) {
                    escaped.insert(value.0.clone());
                }
            }
            for_each_region(op, |inner| escape(inner, slots, escaped));
        }
    }
    let mut slots = HashMap::new();
    for bb in &func.blocks {
        collect(&bb.ops, &mut slots);
    }
    if slots.is_empty() {
        return slots;
    }
    let mut escaped = BTreeSet::new();
    for bb in &func.blocks {
        escape(&bb.ops, &slots, &mut escaped);
        let used = match &bb.terminator {
            MlirTerminator::Br { .. } => None,
            MlirTerminator::CondBr { cond, .. } => Some(cond),
            MlirTerminator::Return { value } => value.as_ref().map(|(value, _)| value),
        };
        if let Some(value) = used
            && slots.contains_key(&value.0)
        {
            escaped.insert(value.0.clone());
        }
    }
    slots.retain(|name, _| !escaped.contains(name));
    slots
}

/// Calls `visit` with each nested operation region of `op`.
pub(crate) fn for_each_region(op: &MlirOp, mut visit: impl FnMut(&[MlirOp])) {
    match op {
        MlirOp::ScfIf {
            then_ops, else_ops, ..
        } => {
            visit(then_ops);
            visit(else_ops);
        }
        MlirOp::ScfFor { body_ops, .. }
        | MlirOp::AffineFor { body_ops, .. }
        | MlirOp::LinalgGeneric { body_ops, .. } => visit(body_ops),
        MlirOp::AvocetParMap {
            kernel_body: Some(kernel),
            ..
        }
        | MlirOp::AvocetParReduce {
            kernel_body: Some(kernel),
            ..
        } => visit(&kernel.body_ops),
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_mlir_func_to_wasm(
    func: &MlirFunc,
    fn_index_map: &HashMap<String, (u32, WasmFuncSig)>,
    enum_tags: &HashMap<String, i32>,
    imports: u32,
    sys_index: Option<u32>,
    has_stdio: bool,
    data: &mut Vec<u8>,
    file_cache: &mut HashMap<String, (i32, i32)>,
    release: &mut ReleaseTable,
    unicode_tables: UnicodeTables,
    closures: &mut ClosureTable,
) -> Result<Vec<u8>, String> {
    let mut comp = WasmFnCompiler::new(
        func,
        fn_index_map,
        enum_tags,
        imports,
        sys_index,
        has_stdio,
        data,
        file_cache,
        release,
        unicode_tables,
        closures,
    );
    let ret_ty = func.return_ty.as_ref();

    if func.blocks.is_empty() {
        return Err(format!("{}: WASM function has no body", func.name));
    }

    // Predeclare all SSA results across all blocks so multi-block CFG jumps resolve exact types.
    for bb in &func.blocks {
        comp.predeclare_ops(&bb.ops);
    }

    if let [bb] = func.blocks.as_slice()
        && let MlirTerminator::Return { value } = &bb.terminator
    {
        // A single return block needs no CFG dispatcher.
        comp.emit_ops(&bb.ops);
        match (value, ret_ty) {
            (Some((v, ty)), Some(ret_ty)) if ty == ret_ty => comp.emit_get_typed(v, ret_ty),
            (None, None) => {}
            _ => return Err(format!("{}: WASM return type mismatch", func.name)),
        }
        comp.leave_frame();
        return comp.finish(&func.name);
    }

    // General multi-block CFG path: structured `loop` + nested `block` + `br_table` dispatcher.
    let label_to_idx: HashMap<&str, usize> = func
        .blocks
        .iter()
        .enumerate()
        .map(|(i, bb)| (bb.label.as_str(), i))
        .collect();
    let n = func.blocks.len();
    let pc_local = comp.alloc_anon_local(WasmValType::I32);

    // pc = 0
    comp.code.push(0x41);
    write_i32_leb(&mut comp.code, 0);
    comp.code.push(0x21);
    write_u32_leb(&mut comp.code, pc_local);

    // Outer CFG loop (depth from inside block k is `n - k`)
    comp.code.push(0x03); // loop void
    comp.code.push(0x40);
    for _ in 0..n {
        comp.code.push(0x02); // block void
        comp.code.push(0x40);
    }

    // Dispatch on `$pc` via `br_table 0 1 ... n-1 0`
    comp.code.push(0x20); // local.get pc
    write_u32_leb(&mut comp.code, pc_local);
    comp.code.push(0x0E); // br_table
    write_u32_leb(&mut comp.code, n as u32);
    for idx in 0..n {
        write_u32_leb(&mut comp.code, idx as u32);
    }
    write_u32_leb(&mut comp.code, 0); // default target = bb0

    for (k, bb) in func.blocks.iter().enumerate() {
        comp.code.push(0x0B); // end block k -> entry of bb[k]
        comp.emit_ops(&bb.ops);
        let loop_depth = (n - 1 - k) as u32;
        match &bb.terminator {
            MlirTerminator::Br { target } => {
                let tidx = label_to_idx.get(target.as_str()).copied().unwrap_or(0) as i32;
                comp.code.push(0x41);
                write_i32_leb(&mut comp.code, tidx);
                comp.code.push(0x21);
                write_u32_leb(&mut comp.code, pc_local);
                comp.code.push(0x0C); // br $cfg_loop
                write_u32_leb(&mut comp.code, loop_depth);
            }
            MlirTerminator::CondBr {
                cond,
                then_target,
                else_target,
            } => {
                let t_idx = label_to_idx.get(then_target.as_str()).copied().unwrap_or(0) as i32;
                let e_idx = label_to_idx.get(else_target.as_str()).copied().unwrap_or(0) as i32;
                comp.emit_get(cond, WasmValType::I32);
                comp.code.push(0x04); // if void
                comp.code.push(0x40);
                comp.code.push(0x41);
                write_i32_leb(&mut comp.code, t_idx);
                comp.code.push(0x21);
                write_u32_leb(&mut comp.code, pc_local);
                comp.code.push(0x05); // else
                comp.code.push(0x41);
                write_i32_leb(&mut comp.code, e_idx);
                comp.code.push(0x21);
                write_u32_leb(&mut comp.code, pc_local);
                comp.code.push(0x0B); // end if
                comp.code.push(0x0C); // br $cfg_loop
                write_u32_leb(&mut comp.code, loop_depth);
            }
            MlirTerminator::Return {
                value: Some((v, _)),
            } => {
                if let Some(rt) = ret_ty {
                    comp.emit_get_typed(v, rt);
                }
                comp.leave_frame();
                comp.code.push(0x0F); // return
            }
            MlirTerminator::Return { value: None } => {
                if ret_ty.is_some() {
                    return Err(format!("{}: WASM return value is missing", func.name));
                }
                comp.leave_frame();
                comp.code.push(0x0F); // return
            }
        }
    }

    comp.code.push(0x0B); // end outer loop
    comp.code.push(0x00); // unreachable (satisfies non-void return type)

    comp.finish(&func.name)
}

pub(super) fn finalize_wasm_body(extra_locals: &[WasmValType], instrs: &[u8]) -> Vec<u8> {
    // Run-length encode local declarations for compact Core WASM encoding.
    let mut runs: Vec<(u32, WasmValType)> = Vec::new();
    for &ty in extra_locals {
        if let Some((cnt, last_ty)) = runs.last_mut()
            && *last_ty == ty
        {
            *cnt += 1;
        } else {
            runs.push((1, ty));
        }
    }
    let mut body = Vec::with_capacity(instrs.len() + runs.len() * 3 + 4);
    write_u32_leb(&mut body, runs.len() as u32);
    for (cnt, ty) in runs {
        write_u32_leb(&mut body, cnt);
        body.push(ty as u8);
    }
    body.extend_from_slice(instrs);
    body.push(0x0B); // end function
    body
}

// ============================================================================
// Low-Level LEB128 & Section Encoding Helpers
// ============================================================================

fn uses_string_method(ops: &[MlirOp], method: &str) -> bool {
    ops.iter().any(|op| {
        if let MlirOp::AvocetGeneric { op_name, attrs, .. } = op
            && op_name == "avocet.str_method"
            && attr_str(attrs, "method") == Some(method)
        {
            return true;
        }
        let mut found = false;
        for_each_region(op, |inner| found |= uses_string_method(inner, method));
        found
    })
}

fn uses_builtin(ops: &[MlirOp], matches: fn(&str) -> bool) -> bool {
    ops.iter().any(|op| match op {
        MlirOp::AvocetGeneric { op_name, attrs, .. } => {
            op_name == "avocet.call_builtin" && attr_str(attrs, "callee").is_some_and(matches)
        }
        MlirOp::ScfIf {
            then_ops, else_ops, ..
        } => uses_builtin(then_ops, matches) || uses_builtin(else_ops, matches),
        MlirOp::ScfFor { body_ops, .. } | MlirOp::AffineFor { body_ops, .. } => {
            uses_builtin(body_ops, matches)
        }
        _ => false,
    })
}

pub(super) fn wasm_i32(code: &mut Vec<u8>, value: i32) {
    code.push(0x41);
    write_i32_leb(code, value);
}

pub(super) fn wasm_indexed(code: &mut Vec<u8>, opcode: u8, index: u32) {
    code.push(opcode);
    write_u32_leb(code, index);
}

fn write_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    write_u32_leb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

fn write_name(out: &mut Vec<u8>, s: &str) {
    write_u32_leb(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

pub(super) fn write_u32_leb(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn write_i32_leb(out: &mut Vec<u8>, mut v: i32) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        out.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn write_i64_leb(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        out.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(name: &str) -> MlirValue {
        MlirValue(name.to_string())
    }

    fn slot(name: &str) -> MlirOp {
        MlirOp::MemRefAlloca {
            result: value(name),
            elem_ty: MlirType::I64,
        }
    }

    fn load(result: &str, slot: &str) -> MlirOp {
        MlirOp::MemRefLoad {
            result: value(result),
            memref: value(slot),
            indices: Vec::new(),
            memref_ty: MlirType::MemRef0D(Box::new(MlirType::I64)),
            elem_ty: MlirType::I64,
        }
    }

    fn store(stored: &str, slot: &str) -> MlirOp {
        MlirOp::MemRefStore {
            value: value(stored),
            memref: value(slot),
            indices: Vec::new(),
            memref_ty: MlirType::MemRef0D(Box::new(MlirType::I64)),
            elem_ty: MlirType::I64,
        }
    }

    #[test]
    fn a_field_access_without_a_layout_attribute_fails_the_build() {
        let field_get = |attrs| {
            let func = MlirFunc {
                name: "f".to_string(),
                is_private: false,
                params: vec![crate::dialect::MlirParam {
                    value: value("%record"),
                    ty: MlirType::AvocetPtr,
                    attrs: Default::default(),
                }],
                return_ty: None,
                attrs: Vec::new(),
                blocks: Vec::new(),
            };
            let (index, tags, mut data) = (HashMap::new(), HashMap::new(), Vec::new());
            let mut file_cache = HashMap::new();
            let mut release = ReleaseTable::default();
            let mut closures = ClosureTable::default();
            let mut compiler = WasmFnCompiler::new(
                &func,
                &index,
                &tags,
                0,
                None,
                false,
                &mut data,
                &mut file_cache,
                &mut release,
                UnicodeTables::default(),
                &mut closures,
            );
            compiler.emit_op(&MlirOp::AvocetGeneric {
                op_name: "avocet.field_get".to_string(),
                result: Some((value("%field"), MlirType::I64)),
                operands: vec![(value("%record"), MlirType::AvocetPtr)],
                attrs,
            });
            compiler.finish("f")
        };
        let name = ("field".to_string(), MlirAttr::Str("x".to_string()));
        let offset = ("offset".to_string(), MlirAttr::Int(8));
        assert!(field_get(vec![name.clone(), offset]).is_ok());
        let error = field_get(vec![name]).unwrap_err();
        assert!(
            error.contains("avocet.field_get without layout attribute 'offset'"),
            "{error}"
        );
    }

    #[test]
    fn only_slots_used_by_scalar_loads_and_stores_become_locals() {
        let ops = vec![
            slot("%local"),
            slot("%nested"),
            slot("%called"),
            slot("%stored"),
            slot("%returned"),
            store("%x", "%local"),
            load("%y", "%local"),
            MlirOp::ScfIf {
                cond: value("%c"),
                then_ops: vec![store("%y", "%nested"), load("%z", "%nested")],
                else_ops: Vec::new(),
            },
            MlirOp::FuncCall {
                result: None,
                callee: "f".to_string(),
                args: vec![(
                    value("%called"),
                    MlirType::MemRef0D(Box::new(MlirType::I64)),
                )],
            },
            // The address itself is stored, so it escapes even though a store uses it.
            store("%stored", "%local"),
        ];
        let func = MlirFunc {
            name: "f".to_string(),
            is_private: false,
            params: Vec::new(),
            return_ty: Some(MlirType::MemRef0D(Box::new(MlirType::I64))),
            attrs: Vec::new(),
            blocks: vec![crate::dialect::MlirBlock {
                label: "bb0".to_string(),
                ops,
                terminator: MlirTerminator::Return {
                    value: Some((
                        value("%returned"),
                        MlirType::MemRef0D(Box::new(MlirType::I64)),
                    )),
                },
            }],
        };
        let mut promoted: Vec<_> = register_scalar_slots(&func).into_keys().collect();
        promoted.sort();
        assert_eq!(promoted, ["%local", "%nested"]);
    }
}
