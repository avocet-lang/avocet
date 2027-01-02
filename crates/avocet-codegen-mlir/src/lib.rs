//! Avocet MLIR Backend & Dedicated `avocet` Dialect (`avocet-codegen-mlir`)
//! (Week 27, RFC-0003).
//!
//! Lowers verified Avocet MIR ([`avocet_mir::MirProgram`]) into the target-independent
//! `avocet` MLIR dialect (`avocet.dup`, `avocet.drop`, `avocet.drop_reuse`, `avocet.alloc_at`,
//! `avocet.promote_atomic`, `avocet.assume`, `avocet.assert`, `avocet.par_map`,
//! `avocet.par_reduce`, `avocet.task.scope`, `avocet.task.spawn`), verifies SSA dominance and
//! dialect invariants, and emits textual MLIR IR accepted by `mlir-opt --allow-unregistered-dialect`.

mod bounds_flow;
pub mod contract_opt;
mod control_flow;
pub mod dialect;
mod fat_binary;
pub mod gpu_nvptx;
pub mod gpu_outline;
pub mod gpu_spirv;
pub mod hot_opt;
pub mod linalg_vector_lower;
pub mod llvm_lower;
pub mod lower;
mod native_release;
pub mod noalias;
pub mod scf_memref_lower;
pub mod target;
mod trap_site;
pub mod verifier;
mod wasm_canonical;
pub mod wasm_emit;
pub mod wasm_link;
pub mod wasm_lower;
mod wasm_runtime;
pub mod wasm_system;
pub mod wit;

pub use contract_opt::{ContractOptStats, RangeEnv, SymTerm, run_contract_range_opt_pass};
pub use dialect::{
    ArithFloatBinOp, ArithIntBinOp, CmpFPred, CmpIPred, DialectOpCounts, MlirAttr, MlirBlock,
    MlirFunc, MlirModule, MlirOp, MlirParam, MlirPrintMode, MlirTerminator, MlirType, MlirValue,
    ParKernelRegion, VectorReductionKind, format_mlir_sym,
};
pub use fat_binary::emit_fat_binary;
pub use gpu_nvptx::{
    PTX_TARGET, PTX_VERSION, assemble_cubin_with_ptxas, compile_nvvm_with_llc, emit_nvvm_ir,
    emit_ptx,
};
pub use gpu_outline::{
    GPU_BLOCK_SIZE, GPU_MODULE_NAME, GpuKernel, GpuKernelSafetyError, GpuModule, GpuOutlineStats,
    GpuParam, GpuScalar, GpuSkip, outline_gpu_kernels, print_gpu_container,
};
pub use gpu_spirv::{
    SPIRV_VERSION, SpirvKernelBinary, SpirvSummary, emit_msl, emit_spirv, emit_spirv_kernel,
    push_constant_layout, validate_spirv,
};
pub use hot_opt::{
    HotLoopOptStats, MLIR_ALWAYSINLINE_MAX_OPS, MLIR_INLINEHINT_MAX_OPS, run_hot_loop_opt_pass,
};
pub use linalg_vector_lower::{
    BufferizeStats, LinalgLowerStats, SimdPipelineStats, SimdTarget, VectorizeStats,
    lower_linalg_to_affine_vector, lower_par_to_linalg, run_one_shot_bufferization,
};
pub use llvm_lower::{
    LlvmEmitReport, LlvmToolStatus, compile_llvm_ir_to_object, compile_llvm_ir_with,
    compile_llvm_irs_with, emit_llvm_dialect_mlir, emit_llvm_ir, emit_llvm_ir_for_target,
    find_llvm_o3_compiler, lower_to_llvm_ir, lower_to_llvm_ir_for_target, mlir_ty_to_llvm_ir,
    verify_llvm_ir,
};
pub use lower::{LlvmMapDescriptorSummary, llvm_map_descriptor_summary};
pub use lower::{MlirLowerOptions, lower_mir_to_mlir, ty_to_mlir};
pub use native_release::{
    NativeRelease, WorkspaceModule, native_release_ir, prepare_native_release,
    prepare_native_release_module,
};
pub use noalias::{NoAliasStats, apply_mvs_noalias_attributes, is_pointer_param};
pub use scf_memref_lower::{ScfMemRefLowerStats, lower_avocet_to_scf_memref};
pub use target::{CompileTarget, TargetArch};
pub use verifier::{
    MlirOptStatus, MlirVerifyReport, find_mlir_opt, verify_mlir_module, verify_mlir_module_full,
    verify_with_mlir_opt,
};
pub use wasm_emit::{WasmBinaryOutput, emit_wasm_binaries, wrap_as_wasm_component};
pub use wasm_lower::{WasmRcStats, emit_wasm32_llvm_ir, lower_wasm_single_thread_rc};
pub use wit::{
    WitExportError, WitGenerationReport, WitOptions, generate_wit, to_wit_ident, ty_to_wit,
    verify_wit, wit_export_errors,
};

use avocet_mir::MirProgram;

/// End-to-end summary of the Week 29–37 Release compilation pipeline
/// (`avocet` MIR → `avocet` MLIR → `contract_opt` BCE → `linalg` → One-Shot Bufferization →
/// `affine`/`vector` SIMD → `scf`/`memref` → MVS `noalias` → LLVM IR).
#[derive(Clone, Debug)]
pub struct ReleasePipelineReport {
    pub module: MlirModule,
    pub contract_opt: ContractOptStats,
    pub simd: Option<SimdPipelineStats>,
    pub scf_memref: ScfMemRefLowerStats,
    pub hot_opt: HotLoopOptStats,
    pub llvm: LlvmEmitReport,
}

/// End-to-end convenience entry point: lowers `program` to the `avocet` MLIR dialect, runs the
/// built-in SSA/dialect verifier, and returns the printed MLIR textual IR.
pub fn emit_avocet_mlir(
    program: &MirProgram,
    options: &MlirLowerOptions,
    mode: MlirPrintMode,
) -> Result<(MlirModule, String), String> {
    let module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let text = module.print(mode);
    Ok((module, text))
}

/// Full Week 28 progressive lowering pipeline:
/// 1. MIR → `avocet` MLIR dialect (with explicit `avocet.bounds_check` & `avocet.assume`)
/// 2. `avocet.assume` range propagation & bounds-check elimination (`ContractOptStats`)
/// 3. `avocet` → `scf` + `memref` + `arith` progressive lowering (`ScfMemRefLowerStats`)
/// 4. Strict SSA dominance, nested-region, and `MemRefElementTypeInterface` verification
pub fn emit_scf_memref_mlir(
    program: &MirProgram,
    options: &MlirLowerOptions,
    mode: MlirPrintMode,
) -> Result<(MlirModule, String, ContractOptStats, ScfMemRefLowerStats), String> {
    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let opt_stats = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let lower_stats = lower_avocet_to_scf_memref(&mut module);
    verify_mlir_module(&module)?;
    let text = module.print(mode);
    Ok((module, text, opt_stats, lower_stats))
}

/// Week 37 Stage 1 pipeline: lowers `avocet.par_map` / `avocet.par_reduce` (with loop fusion)
/// into target-independent `tensor` + `linalg.generic` MLIR (RFC-0003 §5.2).
pub fn emit_linalg_mlir(
    program: &MirProgram,
    options: &MlirLowerOptions,
    mode: MlirPrintMode,
) -> Result<(MlirModule, String, ContractOptStats, LinalgLowerStats), String> {
    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let opt_stats = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let linalg_stats = lower_par_to_linalg(&mut module);
    verify_mlir_module(&module)?;
    let text = module.print(mode);
    Ok((module, text, opt_stats, linalg_stats))
}

/// Week 37 Full SIMD pipeline (`linalg.generic` → One-Shot Bufferization → `affine` → `vector`
/// targeting AVX-512, AVX2, ARM NEON, or RISC-V RVV).
pub fn emit_simd_mlir(
    program: &MirProgram,
    options: &MlirLowerOptions,
    target: SimdTarget,
    mode: MlirPrintMode,
) -> Result<(MlirModule, String, ContractOptStats, SimdPipelineStats), String> {
    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let opt_stats = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let linalg = lower_par_to_linalg(&mut module);
    verify_mlir_module(&module)?;
    let bufferize = run_one_shot_bufferization(&mut module);
    verify_mlir_module(&module)?;
    let vectorize = lower_linalg_to_affine_vector(&mut module, target);
    verify_mlir_module(&module)?;
    let text = module.print(mode);
    Ok((
        module,
        text,
        opt_stats,
        SimdPipelineStats {
            target,
            linalg,
            bufferize,
            vectorize,
        },
    ))
}

/// Full Week 37 Release SIMD lowering pipeline targeting an explicit [`SimdTarget`]
/// (AVX-512, AVX2, ARM NEON, or RISC-V RVV), lowering all the way to LLVM IR (`.ll`).
pub fn emit_simd_llvm_release(
    program: &MirProgram,
    options: &MlirLowerOptions,
    target: SimdTarget,
) -> Result<ReleasePipelineReport, String> {
    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let contract_opt = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let linalg = lower_par_to_linalg(&mut module);
    verify_mlir_module(&module)?;
    let bufferize = run_one_shot_bufferization(&mut module);
    verify_mlir_module(&module)?;
    let vectorize = lower_linalg_to_affine_vector(&mut module, target);
    verify_mlir_module(&module)?;
    let scf_memref = lower_avocet_to_scf_memref(&mut module);
    verify_mlir_module(&module)?;
    let hot_opt = run_hot_loop_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let llvm = lower_to_llvm_ir(&mut module)?;
    Ok(ReleasePipelineReport {
        module,
        contract_opt,
        simd: Some(SimdPipelineStats {
            target,
            linalg,
            bufferize,
            vectorize,
        }),
        scf_memref,
        hot_opt,
        llvm,
    })
}

/// End-to-end summary of the Week 38 WebAssembly (`wasm32-wasip2`) Component Model pipeline:
/// `avocet` MIR → `avocet` MLIR → `contract_opt` → `scf`/`memref` → single-threaded non-atomic RC
/// → `wasm32-wasip2` LLVM IR + WASI 0.2 WIT + Core `.wasm` + Component `.component.wasm`.
#[derive(Clone, Debug)]
pub struct WasmComponentReport {
    pub module: MlirModule,
    pub contract_opt: ContractOptStats,
    pub scf_memref: ScfMemRefLowerStats,
    pub wasm_rc: WasmRcStats,
    pub wit: WitGenerationReport,
    pub llvm_ir: String,
    pub binary: WasmBinaryOutput,
}

struct WasmLoweredArtifacts {
    module: MlirModule,
    contract_opt: ContractOptStats,
    scf_memref: ScfMemRefLowerStats,
    wasm_rc: WasmRcStats,
    wit: WitGenerationReport,
    binary: WasmBinaryOutput,
}

/// Distinguishes source lowering failures from failures of the compiler or its tools.
#[derive(Debug)]
pub enum WasmError {
    Lowering(String),
    Internal(String),
}

impl std::fmt::Display for WasmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lowering(message) | Self::Internal(message) => f.write_str(message),
        }
    }
}

impl From<String> for WasmError {
    fn from(message: String) -> Self {
        Self::Internal(message)
    }
}

impl From<&str> for WasmError {
    fn from(message: &str) -> Self {
        Self::Internal(message.to_string())
    }
}

fn lower_and_emit_wasm_module(
    program: &MirProgram,
    options: &MlirLowerOptions,
    export_interface: bool,
) -> Result<WasmLoweredArtifacts, WasmError> {
    let unsupported = wasm_unsupported_std_uses(program);
    if !unsupported.is_empty() {
        return Err(WasmError::Lowering(unsupported.join("\n")));
    }
    let mut no_exports;
    let interface_program = if export_interface {
        program
    } else {
        no_exports = program.clone();
        no_exports.structs.clear();
        no_exports.enums.clear();
        no_exports.imported_structs.clear();
        no_exports.imported_enums.clear();
        no_exports.impls.clear();
        no_exports.functions.clear();
        &no_exports
    };
    let wit = generate_wit(
        interface_program,
        &WitOptions::for_module(&options.module_name),
    )?;
    // A verify error names the function whose lowering is wrong, so it is reported there.
    let verify = |module: &MlirModule| verify_mlir_module(module).map_err(WasmError::Lowering);
    let mut module = lower::lower_mir_for_wasm(program, options);
    verify(&module)?;
    let contract_opt = bounds_flow::eliminate_redundant_checks(&mut module);
    verify(&module)?;
    let scf_memref = lower_avocet_to_scf_memref(&mut module);
    verify(&module)?;
    let wasm_rc = lower_wasm_single_thread_rc(&mut module);
    verify(&module)?;
    let _ = apply_mvs_noalias_attributes(&mut module);
    let enum_tags = program
        .enums
        .iter()
        .chain(&program.imported_enums)
        .flat_map(|en| {
            en.variants
                .iter()
                .enumerate()
                .map(move |(tag, variant)| (format!("{}.{}", en.name, variant.name), tag as i32))
        })
        .collect();
    let release = wasm_runtime::ReleaseTable::new(program);
    let mut call_sites: Vec<wasm_emit::WasmCallSite> = program
        .call_sites
        .iter()
        .filter(|site| site.id != 0)
        .map(|site| {
            let source = program
                .call_site_sources
                .get(&site.module)
                .or_else(|| program.source());
            let file = source.and_then(|s| s.file_name()).unwrap_or("").to_string();
            let (line, col) = source.map_or((0, 0), |s| s.site(site.span));
            wasm_emit::WasmCallSite {
                id: site.id,
                line,
                col,
                file,
            }
        })
        .collect();
    call_sites.sort_by_key(|site| site.id);
    call_sites.dedup_by_key(|site| site.id);
    let binary = wasm_emit::emit_wasm_module(&module, &wit, &enum_tags, release, &call_sites)?;
    Ok(WasmLoweredArtifacts {
        module,
        contract_opt,
        scf_memref,
        wasm_rc,
        wit,
        binary,
    })
}

/// Validates that `program` lowers cleanly to `wasm32-wasip2` (std availability, WIT generation,
/// MLIR lowering, and Core/Component WASM encoding) without writing artifacts or text LLVM IR.
pub fn check_wasm_component(
    program: &MirProgram,
    options: &MlirLowerOptions,
) -> Result<(), String> {
    lower_and_emit_wasm_module(program, options, true)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Check a workspace module that is not the selected component interface.
pub fn check_wasm_module_without_exports(
    program: &MirProgram,
    options: &MlirLowerOptions,
) -> Result<(), String> {
    lower_and_emit_wasm_module(program, options, false)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Full Week 38 WebAssembly (`wasm32-wasip2`) lowering and binary emission pipeline.
pub fn emit_wasm_component(
    program: &MirProgram,
    options: &MlirLowerOptions,
) -> Result<WasmComponentReport, String> {
    emit_wasm_component_typed(program, options).map_err(|err| err.to_string())
}

/// Emits a component while retaining the phase of failures.
pub fn emit_wasm_component_typed(
    program: &MirProgram,
    options: &MlirLowerOptions,
) -> Result<WasmComponentReport, WasmError> {
    let mut checked = program.clone();
    avocet_mir::invariants::check_exported_parameters(&mut checked);
    let artifacts = lower_and_emit_wasm_module(&checked, options, true)?;
    let llvm_ir = emit_wasm32_llvm_ir(&artifacts.module, &artifacts.wit)?;
    Ok(WasmComponentReport {
        module: artifacts.module,
        contract_opt: artifacts.contract_opt,
        scf_memref: artifacts.scf_memref,
        wasm_rc: artifacts.wasm_rc,
        wit: artifacts.wit,
        llvm_ir,
        binary: artifacts.binary,
    })
}

/// Full Week 39 cross-target Release lowering pipeline targeting any [`CompileTarget`]
/// (`x86_64-*`, `aarch64-*`, `riscv64-*`, `wasm32-wasip2`), automatically selecting the target's
/// native SIMD ISA (`AVX2`, `ARM NEON`, `RISC-V RVV`), LLVM triple, and data layout.
pub fn emit_llvm_for_target(
    program: &MirProgram,
    options: &MlirLowerOptions,
    target: CompileTarget,
) -> Result<ReleasePipelineReport, String> {
    if target.is_wasm() {
        let rep = emit_wasm_component(program, options)?;
        let llvm_dialect_mlir = emit_llvm_dialect_mlir(&rep.module);
        return Ok(ReleasePipelineReport {
            module: rep.module,
            contract_opt: rep.contract_opt,
            simd: None,
            scf_memref: rep.scf_memref,
            hot_opt: HotLoopOptStats::default(),
            llvm: LlvmEmitReport {
                noalias_stats: NoAliasStats::default(),
                llvm_dialect_mlir,
                llvm_ir: rep.llvm_ir,
                assume_intrinsics: 0,
                bounds_traps: 0,
            },
        });
    }

    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let contract_opt = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let counts = module.dialect_op_counts();
    let simd = if (counts.par_map > 0 || counts.par_reduce > 0)
        && let Some(simd_target) = target.default_simd()
    {
        let linalg = lower_par_to_linalg(&mut module);
        verify_mlir_module(&module)?;
        let bufferize = run_one_shot_bufferization(&mut module);
        verify_mlir_module(&module)?;
        let vectorize = lower_linalg_to_affine_vector(&mut module, simd_target);
        verify_mlir_module(&module)?;
        Some(SimdPipelineStats {
            target: simd_target,
            linalg,
            bufferize,
            vectorize,
        })
    } else {
        None
    };
    let scf_memref = lower_avocet_to_scf_memref(&mut module);
    verify_mlir_module(&module)?;
    let hot_opt = run_hot_loop_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let llvm = lower_to_llvm_ir_for_target(
        &mut module,
        target.llvm_triple(),
        Some(target.llvm_datalayout()),
    )?;
    Ok(ReleasePipelineReport {
        module,
        contract_opt,
        simd,
        scf_memref,
        hot_opt,
        llvm,
    })
}

/// Full Week 29–37 Release lowering pipeline:
/// `avocet` MIR → `avocet` MLIR → `contract_opt` (100% loop BCE) →
/// (`linalg` → One-Shot Bufferization → `affine`+`vector` SIMD when `std.par.*` is present) →
/// `scf`+`memref`+`arith` → MVS `noalias` attributes → MLIR `llvm` dialect + verified
/// opaque-pointer LLVM IR (`.ll`).
pub fn emit_llvm_release(
    program: &MirProgram,
    options: &MlirLowerOptions,
) -> Result<ReleasePipelineReport, String> {
    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let contract_opt = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let counts = module.dialect_op_counts();
    let simd = if counts.par_map > 0 || counts.par_reduce > 0 {
        let target = SimdTarget::host();
        let linalg = lower_par_to_linalg(&mut module);
        verify_mlir_module(&module)?;
        let bufferize = run_one_shot_bufferization(&mut module);
        verify_mlir_module(&module)?;
        let vectorize = lower_linalg_to_affine_vector(&mut module, target);
        verify_mlir_module(&module)?;
        Some(SimdPipelineStats {
            target,
            linalg,
            bufferize,
            vectorize,
        })
    } else {
        None
    };
    let scf_memref = lower_avocet_to_scf_memref(&mut module);
    verify_mlir_module(&module)?;
    let hot_opt = run_hot_loop_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let llvm = lower_to_llvm_ir(&mut module)?;
    Ok(ReleasePipelineReport {
        module,
        contract_opt,
        simd,
        scf_memref,
        hot_opt,
        llvm,
    })
}

/// End-to-end summary of the Week 44 GPU pipeline: one hardware-independent `std.par` source
/// lowered to a `gpu.module` and then to NVIDIA (NVVM IR + PTX) and cross-vendor (SPIR-V + MSL)
/// device code.
#[derive(Clone, Debug)]
pub struct GpuPipelineReport {
    /// Host module after outlining (`avocet.gpu.launch` in place of each outlined `par_map`).
    pub module: MlirModule,
    pub gpu: GpuModule,
    pub contract_opt: ContractOptStats,
    pub outline: GpuOutlineStats,
    /// Host + device MLIR (`module attributes {gpu.container_module} { gpu.module ... }`).
    pub mlir: String,
    pub nvvm_ir: String,
    pub ptx: String,
    pub spirv: Vec<SpirvKernelBinary>,
    pub msl: String,
    /// Kernels without a Metal translation, with the reason (e.g. `f64`).
    pub msl_skipped: Vec<(String, String)>,
}

/// Full Week 44 GPU pipeline:
/// MIR → `avocet` MLIR → `contract_opt` → kernel outlining (`gpu.module`, dialect-level
/// `E5010` check) → `nvvm` / PTX and `spirv` / MSL.
pub fn emit_gpu_kernels(
    program: &MirProgram,
    options: &MlirLowerOptions,
    mode: MlirPrintMode,
) -> Result<GpuPipelineReport, String> {
    let mut module = lower_mir_to_mlir(program, options);
    verify_mlir_module(&module)?;
    let contract_opt = run_contract_range_opt_pass(&mut module);
    verify_mlir_module(&module)?;
    let (gpu, outline) = outline_gpu_kernels(&mut module).map_err(|e| e.to_string())?;
    verify_mlir_module(&module)?;
    let mlir = print_gpu_container(&module, &gpu, mode);
    let nvvm_ir = emit_nvvm_ir(&gpu)?;
    let ptx = emit_ptx(&gpu)?;
    let spirv = emit_spirv(&gpu)?;
    for bin in &spirv {
        validate_spirv(&bin.words).map_err(|e| format!("{}: invalid SPIR-V: {e}", bin.kernel))?;
    }
    let (msl, msl_skipped) = emit_msl(&gpu);
    Ok(GpuPipelineReport {
        module,
        gpu,
        contract_opt,
        outline,
        mlir,
        nvvm_ir,
        ptx,
        spirv,
        msl,
        msl_skipped,
    })
}

/// A message for each function that uses the standard library where WASI has no implementation.
fn wasm_unsupported_std_uses(program: &MirProgram) -> Vec<String> {
    use avocet_mir::{MirInst, MirRvalue};

    let mut messages = Vec::new();
    for f in program.concrete_functions() {
        let mut names = Vec::new();
        for inst in f.cfg.blocks.iter().flat_map(|block| &block.insts) {
            let (MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. }) = inst else {
                continue;
            };
            let MirRvalue::Call { callee, .. } = rvalue else {
                continue;
            };
            // A call of an intrinsic can carry its type after '$'.
            let callee = callee.split('$').next().unwrap_or(callee);
            if avocet_hir::stdlib::bindings::binding(callee).is_some_and(|b| !b.wasi) {
                let name = format!("'{}'", avocet_mir::source_callee(callee));
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if !names.is_empty() {
            messages.push(format!(
                "{} (in '{}') {} not available on wasm32-wasip2 yet",
                names.join(", "),
                f.sig.name,
                if names.len() == 1 { "is" } else { "are" }
            ));
        }
    }
    messages
}
