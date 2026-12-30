//! Lowering baseline harness for the `lower.rs` refactoring (Phase 0a).
//!
//! - Without `AVOCET_LOWERING_BASELINE` or `AVOCET_LOWERING_MEASURE_OUT`, runs a quick
//!   determinism check on a small fixed input so regular `cargo test` / `nextest` stays fast.
//! - With `AVOCET_LOWERING_BASELINE=<dir>`, lowers all `.avo` files under `tests/` and
//!   `examples/` plus raw-string Avocet snippets from E2E tests in `avocet-codegen-mlir` and
//!   `avocet-cli`, writing full Debug dumps, native LLVM IR, WASM hashes, diagnostics, stage
//!   statuses, and `manifest.json`.
//! - With `AVOCET_LOWERING_MEASURE_OUT=<file>`, measures MIR → MLIR lowering wall time per mode
//!   across valid inputs without disk I/O inside the timed region.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use avocet_diag::{Diagnostic, Severity, SourceFile};
use avocet_mir::MirProgram;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    MlirLowerOptions, lower_mir_for_native_release, lower_mir_for_wasm, lower_mir_to_mlir,
};
use crate::dialect::{MlirModule, MlirOp};
use crate::{
    emit_wasm_component_typed, native_release_ir, prepare_native_release, verify_mlir_module,
};

const WORKER_STACK_BYTES: usize = 16 * 1024 * 1024;
const SMALL_DETERMINISM_INPUT: &str = r#"
pub struct Point {
    pub x: i64
    pub y: i64
}

pub fn shift(p: Point, dx: i64) -> Point {
    return Point { x: p.x + dx, y: p.y }
}

pub fn sum_list(xs: [i64]) -> i64 {
    let mut acc = 0
    for x in xs {
        acc += x
    }
    return acc
}
"#;

#[derive(Clone, Debug)]
struct BaselineInput {
    id: String,
    source_path: String,
    source_bytes: Vec<u8>,
    source_sha256: String,
    c_include_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DiagSpanRecord {
    role: String,
    file: String,
    line: usize,
    col_start: usize,
    col_end: usize,
    label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DiagRecord {
    code: String,
    severity: String,
    message: String,
    spans: Vec<DiagSpanRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ModeDumpRecord {
    lower_status: String,
    lower_error: Option<String>,
    verify_status: Option<String>,
    verify_error: Option<String>,
    debug_file: Option<String>,
    debug_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WasmCapabilityRecord {
    status: String,
    message: Option<String>,
    exported_functions: Vec<String>,
    core_wasm_sha256: Option<String>,
    component_wasm_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct NativeCapabilityRecord {
    prepare_mir_status: String,
    prepare_mir_error: Option<String>,
    prepare_release_status: Option<String>,
    prepare_release_error: Option<String>,
    llvm_symbols: Vec<String>,
    cranelift_fns: Vec<(String, String)>,
    llvm_ir_status: Option<String>,
    llvm_ir_error: Option<String>,
    llvm_ir_file: Option<String>,
    llvm_ir_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PipelineRecord {
    mir_status: String,
    mir_error: Option<String>,
    mir_diagnostics: Vec<DiagRecord>,
    lowered: bool,
    inspect: Option<ModeDumpRecord>,
    wasm: Option<ModeDumpRecord>,
    wasm_capability: Option<WasmCapabilityRecord>,
    native: Option<ModeDumpRecord>,
    native_capability: Option<NativeCapabilityRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct InputRecord {
    id: String,
    source_sha256: String,
    parse_status: String,
    parse_error: Option<String>,
    parse_diagnostics: Vec<DiagRecord>,
    hir_status: Option<String>,
    hir_error: Option<String>,
    hir_diagnostics: Vec<DiagRecord>,
    check: Option<PipelineRecord>,
    codegen: Option<PipelineRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HarnessSummary {
    total_inputs: usize,
    check_lowered: usize,
    codegen_lowered: usize,
    avocet_ops_seen: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HarnessManifest {
    schema_version: u32,
    summary: HarnessSummary,
    inputs: Vec<InputRecord>,
    files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MeasureOutput {
    input_count: usize,
    warmup: usize,
    repeats: usize,
    inspect_ms: f64,
    wasm_ms: f64,
    native_ms: f64,
    total_ms: f64,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("avocet-codegen-mlir lives under <root>/crates/avocet-codegen-mlir")
        .to_path_buf()
}

fn sanitize_module_name(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'm');
    }
    out
}

fn panic_payload_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn normalize_text(text: &str, root: &Path) -> String {
    let root_slash = root.to_string_lossy().replace('\\', "/");
    let root_backslash = root.to_string_lossy().replace('/', "\\");
    text.replace(&root_slash, "<ROOT>")
        .replace(&root_backslash, "<ROOT>")
        .replace("\r\n", "\n")
}

/// Renumbers the register prefixes emitted from `llvm_lower.rs`'s process-global
/// `LLVM_TMP_SEQ` (`%stack_field_N`, `%record_field_N`, `%field_ptr_N`, `%abi_lo_N`,
/// `%abi_hi_wide_N`, `%abi_hi_N`, `%abi_pair_lo_N`) to sequential `1, 2, ...` in order of
/// first appearance within one module. Mapping by the raw numeric suffix preserves the shared
/// ID across the four registers of one `emit_abi_pack_i128` call and reproduces fresh-process
/// numbering deterministically across worker threads without touching `llvm_lower.rs`.
fn normalize_llvm_global_seq(ir: &str) -> String {
    const PREFIXES: [&str; 7] = [
        "%stack_field_",
        "%record_field_",
        "%field_ptr_",
        "%abi_lo_",
        "%abi_hi_wide_",
        "%abi_hi_",
        "%abi_pair_lo_",
    ];
    let bytes = ir.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut map: BTreeMap<String, usize> = BTreeMap::new();
    let mut next_id = 1usize;
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'%'
            && let Some(prefix) = PREFIXES.iter().copied().find(|p| ir[i..].starts_with(p))
        {
            let num_start = i + prefix.len();
            let mut num_end = num_start;
            while num_end < len && bytes[num_end].is_ascii_digit() {
                num_end += 1;
            }
            if num_end > num_start {
                let raw_num = &ir[num_start..num_end];
                let mapped = *map.entry(raw_num.to_string()).or_insert_with(|| {
                    let id = next_id;
                    next_id += 1;
                    id
                });
                use std::fmt::Write;
                let _ = write!(&mut out, "{prefix}{mapped}");
                i = num_end;
                continue;
            }
        }
        let ch = ir[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn record_diagnostics(diags: &[Diagnostic], root: &Path) -> Vec<DiagRecord> {
    diags
        .iter()
        .map(|d| DiagRecord {
            code: d.code.clone(),
            severity: match d.severity {
                Severity::Error => "error".to_string(),
                Severity::Warning => "warning".to_string(),
            },
            message: normalize_text(&d.message, root),
            spans: d
                .spans
                .iter()
                .map(|s| DiagSpanRecord {
                    role: format!("{:?}", s.role),
                    file: normalize_text(&s.file, root),
                    line: s.line,
                    col_start: s.col_start,
                    col_end: s.col_end,
                    label: s.label.as_ref().map(|l| normalize_text(l, root)),
                })
                .collect(),
        })
        .collect()
}

fn has_error_diags(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn git_ls_files(root: &Path, paths: &[&str]) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .arg("ls-files")
        .arg("-z")
        .arg("--cached")
        .arg("--others")
        .arg("--exclude-standard")
        .arg("--")
        .args(paths)
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run git ls-files: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git ls-files failed ({:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let mut files = Vec::new();
    for entry in out.stdout.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let s = String::from_utf8(entry.to_vec())
            .map_err(|e| format!("non-utf8 path from git ls-files: {e}"))?;
        files.push(s.replace('\\', "/"));
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Extracts all Rust raw string literals (`r"..."`, `r#"..."#`, etc.) from Rust source text.
fn extract_rust_raw_strings(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < len {
        // Line comment `// ...`
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment `/* ... */`
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < len && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literal: `r` (not preceded by ident char) followed by zero or more `#` and `"`
        if bytes[i] == b'r' {
            let prev_is_ident = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'b'
                    || bytes[i - 1] == b'c');
            if !prev_is_ident {
                let mut j = i + 1;
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    let content_start = j + 1;
                    j = content_start;
                    let mut closed = None;
                    while j < len {
                        if bytes[j] == b'"' {
                            let mut matched = 0usize;
                            while matched < hashes
                                && j + 1 + matched < len
                                && bytes[j + 1 + matched] == b'#'
                            {
                                matched += 1;
                            }
                            if matched == hashes {
                                closed = Some((content_start, j, j + 1 + hashes));
                                break;
                            }
                        }
                        j += 1;
                    }
                    if let Some((start, end, next_i)) = closed {
                        if hashes >= 1 {
                            out.push(src[start..end].to_string());
                        }
                        i = next_i;
                        continue;
                    }
                }
            }
        }
        // Normal string literal `"..."`
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Character literal `'a'` or `'\n'` (avoid consuming lifetimes like `'a`)
        if bytes[i] == b'\'' {
            if i + 2 < len && bytes[i + 1] == b'\\' {
                let mut j = i + 2;
                while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' {
                    j += 1;
                }
                if j < len && bytes[j] == b'\'' {
                    i = j + 1;
                    continue;
                }
            } else if i + 2 < len && bytes[i + 2] == b'\'' {
                i += 3;
                continue;
            }
        }
        i += 1;
    }

    out
}

fn looks_like_avocet_source(snippet: &str) -> bool {
    let trimmed = snippet.trim();
    if trimmed.is_empty() || !trimmed.contains('\n') {
        return false;
    }
    // Skip obvious non-Avocet embedded fixtures (TOML, C, LLVM IR, MLIR, WIT, JSON, shell).
    let first_line = trimmed.lines().next().unwrap_or("").trim();
    if first_line.starts_with('[')
        || first_line.starts_with('{')
        || first_line.starts_with('#')
        || first_line.starts_with("/*")
        || first_line.starts_with("module @")
        || first_line.starts_with("package ")
        || first_line.starts_with("interface ")
        || first_line.starts_with("define ")
        || first_line.starts_with("declare ")
    {
        return false;
    }
    if trimmed.contains("#include ")
        || trimmed.contains("func.func ")
        || trimmed.contains("avocet_mod_")
        || trimmed.contains("[package]\n")
        || trimmed.contains("[workspace]\n")
        || trimmed.contains("int main(")
        || trimmed.contains("typedef struct")
    {
        return false;
    }
    trimmed.lines().any(|line| {
        let l = line.trim_start();
        l.starts_with("fn ")
            || l.starts_with("pub fn ")
            || l.starts_with("async fn ")
            || l.starts_with("pub async fn ")
            || l.starts_with("struct ")
            || l.starts_with("pub struct ")
            || l.starts_with("enum ")
            || l.starts_with("pub enum ")
            || l.starts_with("impl ")
            || l.starts_with("test \"")
    })
}

fn discover_inputs(root: &Path) -> Result<Vec<BaselineInput>, String> {
    let mut inputs = Vec::new();

    // 1. All `.avo` files under `tests/` and `examples/`.
    let repo_files = git_ls_files(root, &["tests", "examples"])?;
    for rel in repo_files {
        if !rel.ends_with(".avo") {
            continue;
        }
        let abs = root.join(&rel);
        let bytes =
            fs::read(&abs).map_err(|e| format!("failed to read tracked input '{rel}': {e}"))?;
        let sha = sha256_hex(&bytes);
        let c_include_dir = Path::new(&rel)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| Path::new("../..").join(p));
        inputs.push(BaselineInput {
            id: rel.clone(),
            source_path: rel,
            source_bytes: bytes,
            source_sha256: sha,
            c_include_dir,
        });
    }

    // 2. Raw string Avocet sources embedded in E2E tests of `avocet-codegen-mlir` and `avocet-cli`.
    let test_files = git_ls_files(
        root,
        &[
            "crates/avocet-codegen-mlir/tests",
            "crates/avocet-cli/tests",
        ],
    )?;
    for rel in test_files {
        if !rel.ends_with(".rs") {
            continue;
        }
        let abs = root.join(&rel);
        let text = fs::read_to_string(&abs)
            .map_err(|e| format!("failed to read test file '{rel}': {e}"))?;
        let mut idx = 0usize;
        for raw in extract_rust_raw_strings(&text) {
            if !looks_like_avocet_source(&raw) {
                continue;
            }
            let normalized = raw.replace("\r\n", "\n");
            let bytes = normalized.into_bytes();
            let sha = sha256_hex(&bytes);
            let id = format!("{rel}#raw{idx:03}");
            let source_path = format!("{id}.avo");
            inputs.push(BaselineInput {
                id,
                source_path,
                source_bytes: bytes,
                source_sha256: sha,
                c_include_dir: None,
            });
            idx += 1;
        }
    }

    inputs.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(inputs)
}

fn collect_ops_from_slice(ops: &[MlirOp], seen: &mut BTreeSet<String>) {
    for op in ops {
        match op {
            MlirOp::AvocetGeneric { op_name, .. } => {
                if op_name.starts_with("avocet.") {
                    seen.insert(op_name.clone());
                }
            }
            MlirOp::AvocetDup { .. } => {
                seen.insert("avocet.dup".to_string());
            }
            MlirOp::AvocetDrop { .. } => {
                seen.insert("avocet.drop".to_string());
            }
            MlirOp::AvocetDropReuse { .. } => {
                seen.insert("avocet.drop_reuse".to_string());
            }
            MlirOp::AvocetAllocAt { .. } => {
                seen.insert("avocet.alloc_at".to_string());
            }
            MlirOp::AvocetPromoteAtomic { .. } => {
                seen.insert("avocet.promote_atomic".to_string());
            }
            MlirOp::AvocetAssume { .. } => {
                seen.insert("avocet.assume".to_string());
            }
            MlirOp::AvocetAssert { .. } => {
                seen.insert("avocet.assert".to_string());
            }
            MlirOp::AvocetBoundsCheck { .. } => {
                seen.insert("avocet.bounds_check".to_string());
            }
            MlirOp::AvocetParMap { kernel_body, .. } => {
                seen.insert("avocet.par_map".to_string());
                if let Some(region) = kernel_body {
                    collect_ops_from_slice(&region.body_ops, seen);
                }
            }
            MlirOp::AvocetParReduce { kernel_body, .. } => {
                seen.insert("avocet.par_reduce".to_string());
                if let Some(region) = kernel_body {
                    collect_ops_from_slice(&region.body_ops, seen);
                }
            }
            MlirOp::AvocetTaskScope { .. } => {
                seen.insert("avocet.task.scope".to_string());
            }
            MlirOp::AvocetTaskSpawn { .. } => {
                seen.insert("avocet.task.spawn".to_string());
            }
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                collect_ops_from_slice(then_ops, seen);
                collect_ops_from_slice(else_ops, seen);
            }
            MlirOp::ScfFor { body_ops, .. } | MlirOp::AffineFor { body_ops, .. } => {
                collect_ops_from_slice(body_ops, seen);
            }
            _ => {}
        }
    }
}

fn collect_module_avocet_ops(module: &MlirModule, seen: &mut BTreeSet<String>) {
    for func in &module.functions {
        for block in &func.blocks {
            collect_ops_from_slice(&block.ops, seen);
        }
    }
}

fn write_dump_file(
    out_dir: &Path,
    rel_path: &str,
    content: &str,
    files: &mut BTreeMap<String, String>,
) -> String {
    let full = out_dir.join(rel_path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|e| panic!("failed to create dir '{}': {e}", parent.display()));
    }
    fs::write(&full, content.as_bytes())
        .unwrap_or_else(|e| panic!("failed to write dump '{}': {e}", full.display()));
    let sha = sha256_hex(content.as_bytes());
    files.insert(rel_path.to_string(), sha.clone());
    sha
}

fn lower_mode(
    out_dir: Option<&Path>,
    dump_rel: &str,
    lower_fn: impl FnOnce() -> MlirModule,
    seen_ops: &mut BTreeSet<String>,
    files: &mut BTreeMap<String, String>,
) -> ModeDumpRecord {
    match catch_unwind(AssertUnwindSafe(lower_fn)) {
        Ok(module) => {
            collect_module_avocet_ops(&module, seen_ops);
            let (verify_status, verify_error) =
                match catch_unwind(AssertUnwindSafe(|| verify_mlir_module(&module))) {
                    Ok(Ok(())) => (Some("ok".to_string()), None),
                    Ok(Err(msg)) => (Some("err".to_string()), Some(msg)),
                    Err(payload) => (
                        Some("panic".to_string()),
                        Some(panic_payload_message(payload)),
                    ),
                };
            let debug_text = format!("{module:#?}");
            let (debug_file, debug_sha256) = if let Some(dir) = out_dir {
                let sha = write_dump_file(dir, dump_rel, &debug_text, files);
                (Some(dump_rel.to_string()), Some(sha))
            } else {
                (None, Some(sha256_hex(debug_text.as_bytes())))
            };
            ModeDumpRecord {
                lower_status: "ok".to_string(),
                lower_error: None,
                verify_status,
                verify_error,
                debug_file,
                debug_sha256,
            }
        }
        Err(payload) => ModeDumpRecord {
            lower_status: "panic".to_string(),
            lower_error: Some(panic_payload_message(payload)),
            verify_status: None,
            verify_error: None,
            debug_file: None,
            debug_sha256: None,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn run_mir_pipeline(
    src: &SourceFile,
    hir: &avocet_hir::HirProgram,
    root: &Path,
    pipeline_name: &str,
    for_codegen: bool,
    input_dir_key: &str,
    opts: &MlirLowerOptions,
    out_dir: Option<&Path>,
    seen_ops: &mut BTreeSet<String>,
    files: &mut BTreeMap<String, String>,
) -> PipelineRecord {
    let mir_res = catch_unwind(AssertUnwindSafe(|| {
        if for_codegen {
            avocet_mir::lower_and_check_for_codegen(src, hir)
        } else {
            avocet_mir::lower_and_check(src, hir)
        }
    }));

    let mir = match mir_res {
        Ok(m) => m,
        Err(payload) => {
            return PipelineRecord {
                mir_status: "panic".to_string(),
                mir_error: Some(panic_payload_message(payload)),
                mir_diagnostics: Vec::new(),
                lowered: false,
                inspect: None,
                wasm: None,
                wasm_capability: None,
                native: None,
                native_capability: None,
            };
        }
    };

    let mir_diagnostics = record_diagnostics(&mir.diagnostics, root);
    let has_err = has_error_diags(&mir.diagnostics);
    let mir_status = if mir.diagnostics.is_empty() {
        "ok".to_string()
    } else {
        "diag".to_string()
    };

    if has_err {
        return PipelineRecord {
            mir_status,
            mir_error: None,
            mir_diagnostics,
            lowered: false,
            inspect: None,
            wasm: None,
            wasm_capability: None,
            native: None,
            native_capability: None,
        };
    }

    let inspect_rel = format!("dumps/{input_dir_key}/{pipeline_name}_inspect.debug.txt");
    let inspect = lower_mode(
        out_dir,
        &inspect_rel,
        || lower_mir_to_mlir(&mir.program, opts),
        seen_ops,
        files,
    );

    let wasm_rel = format!("dumps/{input_dir_key}/{pipeline_name}_wasm.debug.txt");
    let wasm = lower_mode(
        out_dir,
        &wasm_rel,
        || lower_mir_for_wasm(&mir.program, opts),
        seen_ops,
        files,
    );

    let wasm_capability = match catch_unwind(AssertUnwindSafe(|| {
        emit_wasm_component_typed(&mir.program, opts)
    })) {
        Ok(Ok(report)) => WasmCapabilityRecord {
            status: "ok".to_string(),
            message: None,
            exported_functions: report.binary.exported_functions,
            core_wasm_sha256: Some(sha256_hex(&report.binary.core_wasm)),
            component_wasm_sha256: Some(sha256_hex(&report.binary.component_wasm)),
        },
        Ok(Err(err)) => WasmCapabilityRecord {
            status: "err".to_string(),
            message: Some(normalize_text(&err.to_string(), root)),
            exported_functions: Vec::new(),
            core_wasm_sha256: None,
            component_wasm_sha256: None,
        },
        Err(payload) => WasmCapabilityRecord {
            status: "panic".to_string(),
            message: Some(panic_payload_message(payload)),
            exported_functions: Vec::new(),
            core_wasm_sha256: None,
            component_wasm_sha256: None,
        },
    };

    let (native, native_capability) = match catch_unwind(AssertUnwindSafe(|| {
        avocet_codegen_cranelift::prepare_native_mir(&mir.program)
    })) {
        Ok(prepared) => {
            let native_rel = format!("dumps/{input_dir_key}/{pipeline_name}_native.debug.txt");
            let native_dump = lower_mode(
                out_dir,
                &native_rel,
                || lower_mir_for_native_release(&prepared, opts, &[]),
                seen_ops,
                files,
            );
            let native_cap =
                match catch_unwind(AssertUnwindSafe(|| prepare_native_release(&prepared, opts))) {
                    Ok(Ok(release)) => {
                        let llvm_symbols = release.llvm_symbols.clone();
                        let cranelift_fns = release.cranelift_fns.clone();
                        let (llvm_ir_status, llvm_ir_error, llvm_ir_file, llvm_ir_sha256) =
                            match catch_unwind(AssertUnwindSafe(|| native_release_ir(&release))) {
                                Ok(Ok(ir)) => {
                                    let ir = normalize_llvm_global_seq(&ir);
                                    let ir_rel =
                                        format!("dumps/{input_dir_key}/{pipeline_name}_native.ll");
                                    let (file, sha) = if let Some(dir) = out_dir {
                                        let sha = write_dump_file(dir, &ir_rel, &ir, files);
                                        (Some(ir_rel), Some(sha))
                                    } else {
                                        (None, Some(sha256_hex(ir.as_bytes())))
                                    };
                                    (Some("ok".to_string()), None, file, sha)
                                }
                                Ok(Err(msg)) => (
                                    Some("err".to_string()),
                                    Some(normalize_text(&msg, root)),
                                    None,
                                    None,
                                ),
                                Err(payload) => (
                                    Some("panic".to_string()),
                                    Some(panic_payload_message(payload)),
                                    None,
                                    None,
                                ),
                            };
                        NativeCapabilityRecord {
                            prepare_mir_status: "ok".to_string(),
                            prepare_mir_error: None,
                            prepare_release_status: Some("ok".to_string()),
                            prepare_release_error: None,
                            llvm_symbols,
                            cranelift_fns,
                            llvm_ir_status,
                            llvm_ir_error,
                            llvm_ir_file,
                            llvm_ir_sha256,
                        }
                    }
                    Ok(Err(msg)) => NativeCapabilityRecord {
                        prepare_mir_status: "ok".to_string(),
                        prepare_mir_error: None,
                        prepare_release_status: Some("err".to_string()),
                        prepare_release_error: Some(normalize_text(&msg, root)),
                        llvm_symbols: Vec::new(),
                        cranelift_fns: Vec::new(),
                        llvm_ir_status: None,
                        llvm_ir_error: None,
                        llvm_ir_file: None,
                        llvm_ir_sha256: None,
                    },
                    Err(payload) => NativeCapabilityRecord {
                        prepare_mir_status: "ok".to_string(),
                        prepare_mir_error: None,
                        prepare_release_status: Some("panic".to_string()),
                        prepare_release_error: Some(panic_payload_message(payload)),
                        llvm_symbols: Vec::new(),
                        cranelift_fns: Vec::new(),
                        llvm_ir_status: None,
                        llvm_ir_error: None,
                        llvm_ir_file: None,
                        llvm_ir_sha256: None,
                    },
                };
            (Some(native_dump), Some(native_cap))
        }
        Err(payload) => (
            None,
            Some(NativeCapabilityRecord {
                prepare_mir_status: "panic".to_string(),
                prepare_mir_error: Some(panic_payload_message(payload)),
                prepare_release_status: None,
                prepare_release_error: None,
                llvm_symbols: Vec::new(),
                cranelift_fns: Vec::new(),
                llvm_ir_status: None,
                llvm_ir_error: None,
                llvm_ir_file: None,
                llvm_ir_sha256: None,
            }),
        ),
    };

    PipelineRecord {
        mir_status,
        mir_error: None,
        mir_diagnostics,
        lowered: true,
        inspect: Some(inspect),
        wasm: Some(wasm),
        wasm_capability: Some(wasm_capability),
        native,
        native_capability,
    }
}

type ProcessedInput = (InputRecord, BTreeSet<String>, BTreeMap<String, String>);

fn process_input(input: &BaselineInput, root: &Path, out_dir: Option<&Path>) -> ProcessedInput {
    let mut seen_ops = BTreeSet::new();
    let mut files = BTreeMap::new();
    let source_text = String::from_utf8_lossy(&input.source_bytes).into_owned();
    let src = SourceFile::new(&input.source_path, &source_text);

    let parsed = match catch_unwind(AssertUnwindSafe(|| avocet_parser::parse(&src))) {
        Ok(p) => p,
        Err(payload) => {
            return (
                InputRecord {
                    id: input.id.clone(),
                    source_sha256: input.source_sha256.clone(),
                    parse_status: "panic".to_string(),
                    parse_error: Some(panic_payload_message(payload)),
                    parse_diagnostics: Vec::new(),
                    hir_status: None,
                    hir_error: None,
                    hir_diagnostics: Vec::new(),
                    check: None,
                    codegen: None,
                },
                seen_ops,
                files,
            );
        }
    };

    let parse_diagnostics = record_diagnostics(&parsed.diagnostics, root);
    let parse_has_err = has_error_diags(&parsed.diagnostics);
    let parse_status = if parsed.diagnostics.is_empty() {
        "ok".to_string()
    } else {
        "diag".to_string()
    };

    if parse_has_err {
        return (
            InputRecord {
                id: input.id.clone(),
                source_sha256: input.source_sha256.clone(),
                parse_status,
                parse_error: None,
                parse_diagnostics,
                hir_status: None,
                hir_error: None,
                hir_diagnostics: Vec::new(),
                check: None,
                codegen: None,
            },
            seen_ops,
            files,
        );
    }

    let c_dirs: Vec<PathBuf> = input.c_include_dir.iter().cloned().collect();
    let hir = match catch_unwind(AssertUnwindSafe(|| {
        avocet_hir::lower_and_check_with_c_includes(&src, &parsed.program, &c_dirs)
    })) {
        Ok(h) => h,
        Err(payload) => {
            return (
                InputRecord {
                    id: input.id.clone(),
                    source_sha256: input.source_sha256.clone(),
                    parse_status,
                    parse_error: None,
                    parse_diagnostics,
                    hir_status: Some("panic".to_string()),
                    hir_error: Some(panic_payload_message(payload)),
                    hir_diagnostics: Vec::new(),
                    check: None,
                    codegen: None,
                },
                seen_ops,
                files,
            );
        }
    };

    let hir_diagnostics = record_diagnostics(&hir.diagnostics, root);
    let hir_has_err = has_error_diags(&hir.diagnostics);
    let hir_status = Some(if hir.diagnostics.is_empty() {
        "ok".to_string()
    } else {
        "diag".to_string()
    });

    if hir_has_err {
        return (
            InputRecord {
                id: input.id.clone(),
                source_sha256: input.source_sha256.clone(),
                parse_status,
                parse_error: None,
                parse_diagnostics,
                hir_status,
                hir_error: None,
                hir_diagnostics,
                check: None,
                codegen: None,
            },
            seen_ops,
            files,
        );
    }

    let id_hash = sha256_hex(input.id.as_bytes());
    let input_dir_key = &id_hash[..16];
    let opts = MlirLowerOptions {
        module_name: sanitize_module_name(&input.id),
        include_tests: false,
    };

    let check = run_mir_pipeline(
        &src,
        &hir.program,
        root,
        "check",
        false,
        input_dir_key,
        &opts,
        out_dir,
        &mut seen_ops,
        &mut files,
    );
    let codegen = run_mir_pipeline(
        &src,
        &hir.program,
        root,
        "codegen",
        true,
        input_dir_key,
        &opts,
        out_dir,
        &mut seen_ops,
        &mut files,
    );

    (
        InputRecord {
            id: input.id.clone(),
            source_sha256: input.source_sha256.clone(),
            parse_status,
            parse_error: None,
            parse_diagnostics,
            hir_status,
            hir_error: None,
            hir_diagnostics,
            check: Some(check),
            codegen: Some(codegen),
        },
        seen_ops,
        files,
    )
}

fn run_full_baseline(out_dir: &Path) {
    let root = workspace_root();
    fs::create_dir_all(out_dir)
        .unwrap_or_else(|e| panic!("failed to create output dir '{}': {e}", out_dir.display()));
    let inputs = discover_inputs(&root).expect("failed to discover baseline inputs");

    let worker_count = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16)
        .min(inputs.len().max(1));
    let next_idx = AtomicUsize::new(0);
    let collected: Mutex<Vec<ProcessedInput>> = Mutex::new(Vec::with_capacity(inputs.len()));

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for w in 0..worker_count {
            let inputs_ref = &inputs;
            let root_ref = &root;
            let next_ref = &next_idx;
            let collected_ref = &collected;
            let handle = std::thread::Builder::new()
                .name(format!("baseline-worker-{w}"))
                .stack_size(WORKER_STACK_BYTES)
                .spawn_scoped(scope, move || {
                    let mut local = Vec::new();
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= inputs_ref.len() {
                            break;
                        }
                        local.push(process_input(&inputs_ref[idx], root_ref, Some(out_dir)));
                    }
                    collected_ref.lock().unwrap().extend(local);
                })
                .expect("failed to spawn baseline worker thread");
            handles.push(handle);
        }
        for handle in handles {
            handle.join().expect("baseline worker thread panicked");
        }
    });

    let mut records = Vec::with_capacity(inputs.len());
    let mut all_ops = BTreeSet::new();
    let mut all_files = BTreeMap::new();
    for (rec, ops, files) in collected.into_inner().unwrap() {
        records.push(rec);
        all_ops.extend(ops);
        all_files.extend(files);
    }
    records.sort_by(|a, b| a.id.cmp(&b.id));

    let check_lowered = records
        .iter()
        .filter(|r| r.check.as_ref().is_some_and(|p| p.lowered))
        .count();
    let codegen_lowered = records
        .iter()
        .filter(|r| r.codegen.as_ref().is_some_and(|p| p.lowered))
        .count();

    let manifest = HarnessManifest {
        schema_version: 1,
        summary: HarnessSummary {
            total_inputs: records.len(),
            check_lowered,
            codegen_lowered,
            avocet_ops_seen: all_ops.into_iter().collect(),
        },
        inputs: records,
        files: all_files,
    };

    let manifest_json =
        serde_json::to_string_pretty(&manifest).expect("failed to serialize manifest");
    fs::write(out_dir.join("manifest.json"), manifest_json.as_bytes())
        .expect("failed to write manifest.json");
}

struct PreparedMeasureItem {
    mir: MirProgram,
    native_mir: MirProgram,
    opts: MlirLowerOptions,
}

fn run_measure(out_path: &Path) {
    let root = workspace_root();
    let filter: Option<BTreeSet<String>> = std::env::var("AVOCET_LOWERING_MEASURE_FILTER")
        .ok()
        .map(|raw| {
            raw.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .filter(|set: &BTreeSet<String>| !set.is_empty());
    let warmup: usize = std::env::var("AVOCET_LOWERING_MEASURE_WARMUP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let repeats: usize = std::env::var("AVOCET_LOWERING_MEASURE_REPEATS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);

    let all_inputs = discover_inputs(&root).expect("failed to discover inputs for measure");
    let inputs: Vec<BaselineInput> = match filter {
        Some(ref set) => all_inputs
            .into_iter()
            .filter(|i| set.contains(&i.id))
            .collect(),
        None => all_inputs,
    };

    // Build all MIR programs up front (outside timed region) on a large stack.
    let prepared: Vec<PreparedMeasureItem> = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("measure-prepare".to_string())
            .stack_size(WORKER_STACK_BYTES)
            .spawn_scoped(scope, || {
                let mut items = Vec::new();
                for input in &inputs {
                    let text = String::from_utf8_lossy(&input.source_bytes).into_owned();
                    let src = SourceFile::new(&input.source_path, &text);
                    let parsed = avocet_parser::parse(&src);
                    if has_error_diags(&parsed.diagnostics) {
                        continue;
                    }
                    let c_dirs: Vec<PathBuf> = input.c_include_dir.iter().cloned().collect();
                    let hir =
                        avocet_hir::lower_and_check_with_c_includes(&src, &parsed.program, &c_dirs);
                    if has_error_diags(&hir.diagnostics) {
                        continue;
                    }
                    let mir = avocet_mir::lower_and_check_for_codegen(&src, &hir.program);
                    if has_error_diags(&mir.diagnostics) {
                        continue;
                    }
                    let native_mir = avocet_codegen_cranelift::prepare_native_mir(&mir.program);
                    let opts = MlirLowerOptions {
                        module_name: sanitize_module_name(&input.id),
                        include_tests: false,
                    };
                    items.push(PreparedMeasureItem {
                        mir: mir.program,
                        native_mir,
                        opts,
                    });
                }
                items
            })
            .expect("failed to spawn measure prepare thread")
            .join()
            .expect("measure prepare thread panicked")
    });

    // Warmup + timed lowering passes on a large stack.
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("measure-run".to_string())
            .stack_size(WORKER_STACK_BYTES)
            .spawn_scoped(scope, || {
                let mut black_box = 0usize;
                for _ in 0..warmup {
                    for item in &prepared {
                        black_box ^= lower_mir_to_mlir(&item.mir, &item.opts).functions.len();
                        black_box ^= lower_mir_for_wasm(&item.mir, &item.opts).functions.len();
                        black_box ^=
                            lower_mir_for_native_release(&item.native_mir, &item.opts, &[])
                                .functions
                                .len();
                    }
                }

                let t_inspect = Instant::now();
                for _ in 0..repeats {
                    for item in &prepared {
                        black_box ^= lower_mir_to_mlir(&item.mir, &item.opts).functions.len();
                    }
                }
                let inspect_ms = t_inspect.elapsed().as_secs_f64() * 1000.0;

                let t_wasm = Instant::now();
                for _ in 0..repeats {
                    for item in &prepared {
                        black_box ^= lower_mir_for_wasm(&item.mir, &item.opts).functions.len();
                    }
                }
                let wasm_ms = t_wasm.elapsed().as_secs_f64() * 1000.0;

                let t_native = Instant::now();
                for _ in 0..repeats {
                    for item in &prepared {
                        black_box ^=
                            lower_mir_for_native_release(&item.native_mir, &item.opts, &[])
                                .functions
                                .len();
                    }
                }
                let native_ms = t_native.elapsed().as_secs_f64() * 1000.0;
                std::hint::black_box(black_box);

                MeasureOutput {
                    input_count: prepared.len(),
                    warmup,
                    repeats,
                    inspect_ms,
                    wasm_ms,
                    native_ms,
                    total_ms: inspect_ms + wasm_ms + native_ms,
                }
            })
            .expect("failed to spawn measure run thread")
            .join()
            .expect("measure run thread panicked")
    });

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).expect("failed to create measure output dir");
    }
    fs::write(
        out_path,
        serde_json::to_string_pretty(&result).expect("failed to serialize measure output"),
    )
    .expect("failed to write measure output");
}

fn run_quick_determinism_check() {
    let root = workspace_root();
    let input = BaselineInput {
        id: "fixed/determinism.avo".to_string(),
        source_path: "fixed/determinism.avo".to_string(),
        source_bytes: SMALL_DETERMINISM_INPUT.as_bytes().to_vec(),
        source_sha256: sha256_hex(SMALL_DETERMINISM_INPUT.as_bytes()),
        c_include_dir: None,
    };
    let (first, ops_a, _) = process_input(&input, &root, None);
    let (second, ops_b, _) = process_input(&input, &root, None);
    assert_eq!(
        first, second,
        "lowering baseline determinism check diverged"
    );
    assert_eq!(ops_a, ops_b, "observed avocet ops diverged");
    assert!(
        first.check.as_ref().is_some_and(|p| p.lowered),
        "fixed determinism input failed to lower"
    );
}

#[test]
fn lowering_baseline() {
    if let Some(out) = std::env::var_os("AVOCET_LOWERING_MEASURE_OUT")
        && !out.is_empty()
    {
        run_measure(Path::new(&out));
        return;
    }
    if let Some(dir) = std::env::var_os("AVOCET_LOWERING_BASELINE")
        && !dir.is_empty()
    {
        run_full_baseline(Path::new(&dir));
        return;
    }
    run_quick_determinism_check();
}

/// Phase 0b direct verification tests for unreachable/synthetic dialect ops and `None` side-effect
/// paths documented in `docs/refactoring/mlir-lower-structure.md` §4.2 and §6.7.
mod direct_verification_tests {
    use std::collections::HashMap;

    use avocet_diag::{ByteSpan, SourceFile};
    use avocet_hir::{
        EnumId, HirEnum, HirEnumVariant, HirEnumVariantKind, LocalId, Ty, ValueLayouts,
    };
    use avocet_mir::{
        BasicBlock, BlockId, MirBlock, MirCfgArg, MirCfgBody, MirCfgLocal, MirCfgParam, MirFn,
        MirInst, MirOperand, MirPlace, MirProgram, MirRvalue, MirTempInfo, MirTerminator,
        ParamOwnership, TempId,
    };
    use avocet_parser::BinaryOp;

    use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};
    use crate::lower::{
        DirectListParams, EnumDefs, FnLowerer, MlirLowerOptions, SlotKey, StructFieldTys,
        lower_mir_for_native_release, lower_mir_for_wasm, lower_mir_to_mlir,
    };
    use crate::verify_mlir_module;

    fn empty_fn_sig(name: &str, ret: Ty) -> avocet_hir::FnSig {
        avocet_hir::FnSig {
            id: avocet_hir::FnId(0),
            is_pub: true,
            is_async: false,
            name: name.to_string(),
            generic_params: Vec::new(),
            generic_bounds: Vec::new(),
            params: Vec::new(),
            return_type: ret,
            contract_texts: Vec::new(),
            inline_hint: false,
            contract_blocker: None,
            span: ByteSpan::default(),
        }
    }

    fn minimal_program(cfg: MirCfgBody) -> MirProgram {
        let sig = empty_fn_sig(&cfg.name, cfg.return_type.clone());
        let empty_body = MirBlock {
            stmts: Vec::new(),
            tail_expr: None,
            ty: cfg.return_type.clone(),
            span: ByteSpan::default(),
            ends_return: false,
        };
        MirProgram {
            imports: Vec::new(),
            consts: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            traits: Vec::new(),
            impls: Vec::new(),
            functions: vec![MirFn {
                sig,
                locals: Vec::new(),
                contracts: Vec::new(),
                body: empty_body,
                cfg,
                async_sm: None,
            }],
            tests: Vec::new(),
            promote_fns: Vec::new(),
            spawn_promotions: Vec::new(),
            inlining_stats: Default::default(),
            imported_structs: Vec::new(),
            imported_enums: Vec::new(),
            imported_consts: Vec::new(),
            owned_imports: Default::default(),
            impl_fns: Vec::new(),
            value_eq_errors: Vec::new(),
            invariant_fns: Default::default(),
        }
    }

    fn bb(id: usize, insts: Vec<MirInst>, terminator: MirTerminator) -> BasicBlock {
        BasicBlock {
            id: BlockId(id),
            label: format!("bb{id}"),
            insts,
            terminator,
        }
    }

    fn param(id: usize, name: &str, ty: Ty) -> MirCfgParam {
        MirCfgParam {
            local: LocalId(id),
            name: name.to_string(),
            ty,
            is_mut: false,
            ownership: ParamOwnership::Borrowed,
        }
    }

    /// `avocet.coalesce` is unreachable for valid programs:
    /// - `cfg_builder` lowers `??` into `MirTerminator::SwitchTry`, never `MirRvalue::Binary`.
    /// - Contract lowering excludes `BinaryOp::Coalesce` from its supported operators.
    /// - `native_par` kernels reject optional values in MIR diagnostics (`E5010`).
    ///
    /// This test confirms the lowering arm still emits `avocet.coalesce` on a rejected input
    /// (ignoring MIR diagnostics) and on a synthetic `MirRvalue::Binary { op: Coalesce }`.
    #[test]
    fn coalesce_is_unreachable_in_valid_programs_and_emits_on_rejected_mir() {
        // 1. Rejected `std.par.map` kernel capturing an optional `k: i64?` with `??` produces
        //    a MIR error; ignoring diagnostics and lowering via native release (`native_par`)
        //    reaches `BinaryOp::Coalesce`.
        let code = r#"
use std.par

pub fn bad_kernel(xs: [i64], k: i64?) -> [i64] {
    return par.map(xs, |x| x + (k ?? 0))
}
"#;
        let src = SourceFile::new("rejected_coalesce.avo", code);
        let parsed = avocet_parser::parse(&src);
        assert!(parsed.diagnostics.is_empty());
        let hir = avocet_hir::lower_and_check(&src, &parsed.program);
        assert!(hir.diagnostics.is_empty());
        let mir = avocet_mir::lower_and_check(&src, &hir.program);
        assert!(
            mir.has_errors(),
            "expected MIR to reject optional capture in std.par kernel"
        );
        let module = lower_mir_for_native_release(&mir.program, &MlirLowerOptions::default(), &[]);
        let debug = format!("{module:#?}");
        assert!(
            debug.contains("avocet.coalesce"),
            "expected avocet.coalesce when lowering rejected par kernel:\n{debug}"
        );

        // 2. Direct synthetic `MirRvalue::Binary { op: BinaryOp::Coalesce }` also emits it.
        let cfg = MirCfgBody {
            name: "synth_coalesce".to_string(),
            params: vec![param(0, "x", Ty::Optional(Box::new(Ty::I64)))],
            locals: Vec::new().into(),
            return_type: Ty::I64,
            temps: vec![MirTempInfo {
                id: TempId(0),
                ty: Ty::I64,
                stack_promoted: false,
            }],
            blocks: vec![bb(
                0,
                vec![MirInst::Assign {
                    place: MirPlace::Temp(TempId(0)),
                    rvalue: MirRvalue::Binary {
                        op: BinaryOp::Coalesce,
                        left: MirOperand::Place(MirPlace::Local {
                            id: LocalId(0),
                            name: "x".to_string(),
                        }),
                        right: MirOperand::ConstInt("0".to_string()),
                    },
                    span: ByteSpan::default(),
                }],
                MirTerminator::Return {
                    value: Some(MirOperand::Place(MirPlace::Temp(TempId(0)))),
                },
            )],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };
        let synth_module = lower_mir_to_mlir(&minimal_program(cfg), &MlirLowerOptions::default());
        verify_mlir_module(&synth_module).expect("synthetic coalesce module should verify");
        assert!(
            format!("{synth_module:#?}").contains("avocet.coalesce"),
            "expected avocet.coalesce in synthetic module"
        );
    }

    #[test]
    fn match_pattern_emitted_for_constructed_switch_match_mir() {
        let cfg = MirCfgBody {
            name: "synth_switch_match".to_string(),
            params: vec![param(0, "s", Ty::I64)],
            locals: Vec::new().into(),
            return_type: Ty::I64,
            temps: Vec::new(),
            blocks: vec![
                bb(
                    0,
                    Vec::new(),
                    MirTerminator::SwitchMatch {
                        scrutinee: MirOperand::Place(MirPlace::Local {
                            id: LocalId(0),
                            name: "s".to_string(),
                        }),
                        arms: vec![
                            ("PatA".to_string(), BlockId(1)),
                            ("PatB".to_string(), BlockId(2)),
                        ],
                        otherwise: Some(BlockId(3)),
                    },
                ),
                bb(
                    1,
                    Vec::new(),
                    MirTerminator::Return {
                        value: Some(MirOperand::ConstInt("1".to_string())),
                    },
                ),
                bb(
                    2,
                    Vec::new(),
                    MirTerminator::Return {
                        value: Some(MirOperand::ConstInt("2".to_string())),
                    },
                ),
                bb(
                    3,
                    Vec::new(),
                    MirTerminator::Return {
                        value: Some(MirOperand::ConstInt("3".to_string())),
                    },
                ),
            ],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };

        let module = lower_mir_to_mlir(&minimal_program(cfg), &MlirLowerOptions::default());
        verify_mlir_module(&module).expect("SwitchMatch MLIR should verify");
        let func = &module.functions[0];
        let match_ops: Vec<&MlirOp> = func
            .blocks
            .iter()
            .flat_map(|b| b.ops.iter())
            .filter(|op| {
                matches!(
                    op,
                    MlirOp::AvocetGeneric { op_name, .. } if op_name == "avocet.match_pattern"
                )
            })
            .collect();
        assert_eq!(match_ops.len(), 2, "expected 2 avocet.match_pattern ops");
        assert!(
            func.blocks.iter().any(|b| b.label == "bb0_match_1"),
            "expected synthetic extra_block bb0_match_1"
        );
    }

    #[test]
    fn unsupported_mutable_argument_emitted_for_non_place_mut_arg_mir() {
        // Local callee required so `local_call` is true and `lower_wasm_mut_arg` is invoked.
        // Passing a `MirPlace::Field` whose base local has no recorded type triggers the
        // `avocet.unsupported_mutable_argument` fallback in both WASM and native modes.
        let caller_cfg = MirCfgBody {
            name: "synth_bad_mut_arg".to_string(),
            params: Vec::new(),
            locals: Vec::new().into(),
            return_type: Ty::I64,
            temps: vec![MirTempInfo {
                id: TempId(0),
                ty: Ty::I64,
                stack_promoted: false,
            }],
            blocks: vec![bb(
                0,
                vec![MirInst::Assign {
                    place: MirPlace::Temp(TempId(0)),
                    rvalue: MirRvalue::Call {
                        callee: "callee".to_string(),
                        args: vec![MirCfgArg {
                            operand: MirOperand::Place(MirPlace::Field {
                                base: Box::new(MirPlace::Local {
                                    id: LocalId(99),
                                    name: "untyped".to_string(),
                                }),
                                field: "x".to_string(),
                            }),
                            pass_by_mut: true,
                        }],
                    },
                    span: ByteSpan::default(),
                }],
                MirTerminator::Return {
                    value: Some(MirOperand::Place(MirPlace::Temp(TempId(0)))),
                },
            )],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };
        let callee_cfg = MirCfgBody {
            name: "callee".to_string(),
            params: vec![MirCfgParam {
                local: LocalId(0),
                name: "x".to_string(),
                ty: Ty::I64,
                is_mut: true,
                ownership: ParamOwnership::Borrowed,
            }],
            locals: Vec::new().into(),
            return_type: Ty::I64,
            temps: Vec::new(),
            blocks: vec![bb(
                0,
                Vec::new(),
                MirTerminator::Return {
                    value: Some(MirOperand::ConstInt("0".to_string())),
                },
            )],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };

        let mut program = minimal_program(caller_cfg);
        let callee_sig = empty_fn_sig("callee", Ty::I64);
        program.functions.push(MirFn {
            sig: callee_sig,
            locals: Vec::new(),
            contracts: Vec::new(),
            body: MirBlock {
                stmts: Vec::new(),
                tail_expr: None,
                ty: Ty::I64,
                span: ByteSpan::default(),
                ends_return: false,
            },
            cfg: callee_cfg,
            async_sm: None,
        });

        let wasm_mod = lower_mir_for_wasm(&program, &MlirLowerOptions::default());
        assert!(
            format!("{wasm_mod:#?}").contains("avocet.unsupported_mutable_argument"),
            "expected avocet.unsupported_mutable_argument in WASM lowering"
        );
        let native_mod = lower_mir_for_native_release(&program, &MlirLowerOptions::default(), &[]);
        assert!(
            format!("{native_mod:#?}").contains("avocet.unsupported_mutable_argument"),
            "expected avocet.unsupported_mutable_argument in native lowering"
        );
    }

    /// Section 4.2 `None` side-effect path 1:
    /// `task.__timeout` returns `None` when the target returns `Result<_, MyErr>` where `MyErr`
    /// has no `Timeout(str)` variant, after lowering the first argument and captures (including
    /// `avocet.dup` on RC captures) and incrementing `next_ssa`.
    #[test]
    fn none_path_task_timeout_without_timeout_variant_records_side_effects() {
        let cfg = MirCfgBody {
            name: "caller".to_string(),
            params: vec![param(0, "tag", Ty::Str)],
            locals: Vec::new().into(),
            return_type: Ty::Unit,
            temps: Vec::new(),
            blocks: vec![bb(0, Vec::new(), MirTerminator::Return { value: None })],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };
        let err_ty = Ty::Named {
            name: "OtherErr".to_string(),
            args: Vec::new(),
        };
        let mut fn_ret_tys = HashMap::new();
        fn_ret_tys.insert("worker".to_string(), Some(MlirType::AvocetObj));
        let mut fn_ret_avo_tys = HashMap::new();
        fn_ret_avo_tys.insert(
            "worker".to_string(),
            Ty::Result {
                ok: Box::new(Ty::I64),
                err: Box::new(err_ty),
            },
        );
        let struct_fields = StructFieldTys::new();
        let value_layouts = ValueLayouts::new(&[]);
        let mut enum_defs = EnumDefs::new();
        enum_defs.insert(
            "OtherErr".to_string(),
            HirEnum {
                id: EnumId(0),
                is_pub: true,
                name: "OtherErr".to_string(),
                generic_params: Vec::new(),
                variants: vec![HirEnumVariant {
                    name: "Failed".to_string(),
                    kind: HirEnumVariantKind::Unit,
                    span: ByteSpan::default(),
                }],
                span: ByteSpan::default(),
            },
        );
        let direct_lists = DirectListParams::new();
        let const_literals = Vec::new();

        let mut lowerer = FnLowerer::new(
            &cfg,
            None,
            &fn_ret_tys,
            &fn_ret_avo_tys,
            &struct_fields,
            &value_layouts,
            &enum_defs,
            false,
            true,
            false,
            &direct_lists,
            &const_literals,
        );
        lowerer.direct_ssa.insert(
            SlotKey::Local(0),
            (MlirValue("arg0".to_string()), MlirType::AvocetStr),
        );

        let args = vec![
            MirCfgArg {
                operand: MirOperand::ConstInt("1000".to_string()),
                pass_by_mut: false,
            },
            MirCfgArg {
                operand: MirOperand::Place(MirPlace::Local {
                    id: LocalId(0),
                    name: "tag".to_string(),
                }),
                pass_by_mut: false,
            },
        ];
        let ssa_before = lowerer.next_ssa;
        let mut ops = Vec::new();
        let res = lowerer.lower_native_sync_call(
            "task.__timeout$worker",
            &args,
            Some(&MlirType::AvocetObj),
            None,
            &mut ops,
        );
        assert!(res.is_none(), "expected None when Timeout(str) is absent");
        assert_eq!(
            lowerer.next_ssa - ssa_before,
            1,
            "first ConstInt arg advances next_ssa by 1"
        );
        assert_eq!(
            ops,
            vec![
                MlirOp::ConstInt {
                    result: MlirValue(ssa_before.to_string()),
                    value: 1000,
                    ty: MlirType::I64,
                },
                MlirOp::AvocetDup {
                    value: MlirValue("arg0".to_string()),
                    ty: MlirType::AvocetStr,
                    avocet_ty: "str".to_string(),
                },
            ]
        );
    }

    /// Section 4.2 `None` side-effect path 2:
    /// `Duration` / `Instant` unknown method returns `None` after reading the receiver (and
    /// coercing it to `i64`), leaving those ops and `next_ssa` bump intact.
    #[test]
    fn none_path_duration_unknown_method_records_side_effects() {
        let dur_ty = Ty::Named {
            name: "std.time.Duration".to_string(),
            args: Vec::new(),
        };
        let cfg = MirCfgBody {
            name: "dur_caller".to_string(),
            params: vec![param(0, "d", dur_ty.clone())],
            locals: vec![MirCfgLocal {
                id: LocalId(1),
                name: "slot_d".to_string(),
                ty: dur_ty,
                is_mut: true,
                is_param: false,
                stack_promoted: false,
                borrowed: false,
                inline_arg: false,
            }]
            .into(),
            return_type: Ty::Unit,
            temps: Vec::new(),
            blocks: vec![bb(0, Vec::new(), MirTerminator::Return { value: None })],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };
        let fn_ret_tys = HashMap::new();
        let fn_ret_avo_tys = HashMap::new();
        let struct_fields = StructFieldTys::new();
        let value_layouts = ValueLayouts::new(&[]);
        let enum_defs = EnumDefs::new();
        let direct_lists = DirectListParams::new();
        let const_literals = Vec::new();

        let mut lowerer = FnLowerer::new(
            &cfg,
            None,
            &fn_ret_tys,
            &fn_ret_avo_tys,
            &struct_fields,
            &value_layouts,
            &enum_defs,
            false,
            true,
            false,
            &direct_lists,
            &const_literals,
        );
        lowerer.slotted.insert(
            SlotKey::Local(1),
            (MlirValue("slot_local_1".to_string()), MlirType::I64),
        );

        let args = vec![MirCfgArg {
            operand: MirOperand::Place(MirPlace::Local {
                id: LocalId(1),
                name: "slot_d".to_string(),
            }),
            pass_by_mut: false,
        }];
        let ssa_before = lowerer.next_ssa;
        let mut ops = Vec::new();
        let res =
            lowerer.lower_native_sync_call(".unknown_dur_method", &args, None, None, &mut ops);
        assert!(res.is_none(), "expected None for unknown Duration method");
        assert_eq!(
            lowerer.next_ssa - ssa_before,
            1,
            "slotted receiver load advances next_ssa by 1"
        );
        assert_eq!(
            ops,
            vec![MlirOp::AvocetGeneric {
                op_name: "avocet.load".to_string(),
                result: Some((MlirValue(ssa_before.to_string()), MlirType::I64)),
                operands: vec![(MlirValue("slot_local_1".to_string()), MlirType::AvocetPtr)],
                attrs: Vec::new(),
            }]
        );
    }

    /// Section 4.2 `None` side-effect path 3:
    /// Native `.__slice` lowers the list and both index operands before checking that both
    /// indices have MLIR type `i64`. With non-`i64` indices, it falls through without emitting
    /// `avocet.list_slice`, leaving the lowered list + two index ops and `next_ssa` bump intact.
    #[test]
    fn none_path_native_slice_non_i64_index_records_side_effects() {
        let cfg = MirCfgBody {
            name: "slice_caller".to_string(),
            params: vec![param(0, "xs", Ty::List(Box::new(Ty::I64)))],
            locals: Vec::new().into(),
            return_type: Ty::List(Box::new(Ty::I64)),
            temps: Vec::new(),
            blocks: vec![bb(0, Vec::new(), MirTerminator::Return { value: None })],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };
        let fn_ret_tys = HashMap::new();
        let fn_ret_avo_tys = HashMap::new();
        let struct_fields = StructFieldTys::new();
        let value_layouts = ValueLayouts::new(&[]);
        let enum_defs = EnumDefs::new();
        let direct_lists = DirectListParams::new();
        let const_literals = Vec::new();

        let mut lowerer = FnLowerer::new(
            &cfg,
            None,
            &fn_ret_tys,
            &fn_ret_avo_tys,
            &struct_fields,
            &value_layouts,
            &enum_defs,
            false,
            true,
            false,
            &direct_lists,
            &const_literals,
        );
        lowerer.direct_ssa.insert(
            SlotKey::Local(0),
            (
                MlirValue("arg0".to_string()),
                MlirType::TensorDyn(Box::new(MlirType::I64)),
            ),
        );

        let rvalue = MirRvalue::Call {
            callee: ".__slice".to_string(),
            args: vec![
                MirCfgArg {
                    operand: MirOperand::Place(MirPlace::Local {
                        id: LocalId(0),
                        name: "xs".to_string(),
                    }),
                    pass_by_mut: false,
                },
                MirCfgArg {
                    operand: MirOperand::ConstBool(false),
                    pass_by_mut: false,
                },
                MirCfgArg {
                    operand: MirOperand::ConstBool(true),
                    pass_by_mut: false,
                },
            ],
        };
        let ssa_before = lowerer.next_ssa;
        let mut ops = Vec::new();
        let _ = lowerer.lower_rvalue(&rvalue, None, None, ByteSpan::default(), &mut ops);

        assert!(
            !ops.iter().any(|op| {
                matches!(op, MlirOp::AvocetGeneric { op_name, .. } if op_name == "avocet.list_slice")
            }),
            "non-i64 slice indices must not emit avocet.list_slice"
        );
        // The abandoned `__slice` branch emits the two ConstBool operands (SSA 0, 1), and then
        // the general call fallback lowers the two ConstBool args again (SSA 2, 3) plus the
        // `avocet.call_builtin` result (SSA 4) -> total delta = 5.
        assert_eq!(lowerer.next_ssa - ssa_before, 5);
        assert_eq!(
            ops,
            vec![
                MlirOp::ConstBool {
                    result: MlirValue(ssa_before.to_string()),
                    value: false,
                },
                MlirOp::ConstBool {
                    result: MlirValue((ssa_before + 1).to_string()),
                    value: true,
                },
                MlirOp::ConstBool {
                    result: MlirValue((ssa_before + 2).to_string()),
                    value: false,
                },
                MlirOp::ConstBool {
                    result: MlirValue((ssa_before + 3).to_string()),
                    value: true,
                },
                MlirOp::AvocetGeneric {
                    op_name: "avocet.call_builtin".to_string(),
                    result: Some((MlirValue((ssa_before + 4).to_string()), MlirType::AvocetObj)),
                    operands: vec![
                        (
                            MlirValue("arg0".to_string()),
                            MlirType::TensorDyn(Box::new(MlirType::I64)),
                        ),
                        (MlirValue((ssa_before + 2).to_string()), MlirType::I1),
                        (MlirValue((ssa_before + 3).to_string()), MlirType::I1),
                    ],
                    attrs: vec![("callee".to_string(), MlirAttr::Str(".__slice".to_string()))],
                },
            ]
        );
    }
}
