//! Non-colocated `JITModule` wrapper guaranteeing address-sized relocations.

use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Linkage, Module};

// JIT allocations are not guaranteed to be within the range of a 32-bit relative reference.
// Mark function and data references as non-colocated so Cranelift emits address-sized ones.
pub(super) struct FarJitModule(pub(super) JITModule);

/// Whether an allocation far from the code can overflow one of these relocations. That depends
/// on the allocator, so debug builds check the kinds instead of waiting for a distant address.
fn has_near_relocs(relocs: &[cranelift_codegen::FinalizedMachReloc]) -> bool {
    use cranelift_codegen::binemit::Reloc;
    relocs.iter().any(|reloc| {
        matches!(
            reloc.kind,
            Reloc::X86PCRel4 | Reloc::X86CallPCRel4 | Reloc::Arm64Call
        )
    })
}

impl std::ops::Deref for FarJitModule {
    type Target = JITModule;
    fn deref(&self) -> &JITModule {
        &self.0
    }
}

impl std::ops::DerefMut for FarJitModule {
    fn deref_mut(&mut self) -> &mut JITModule {
        &mut self.0
    }
}

impl Module for FarJitModule {
    fn isa(&self) -> &dyn cranelift_codegen::isa::TargetIsa {
        self.0.isa()
    }
    fn declarations(&self) -> &cranelift_module::ModuleDeclarations {
        self.0.declarations()
    }
    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        signature: &cranelift_codegen::ir::Signature,
    ) -> cranelift_module::ModuleResult<FuncId> {
        self.0.declare_function(name, linkage, signature)
    }
    fn declare_anonymous_function(
        &mut self,
        signature: &cranelift_codegen::ir::Signature,
    ) -> cranelift_module::ModuleResult<FuncId> {
        self.0.declare_anonymous_function(signature)
    }
    fn declare_data(
        &mut self,
        name: &str,
        linkage: Linkage,
        writable: bool,
        tls: bool,
    ) -> cranelift_module::ModuleResult<cranelift_module::DataId> {
        self.0.declare_data(name, linkage, writable, tls)
    }
    fn declare_anonymous_data(
        &mut self,
        writable: bool,
        tls: bool,
    ) -> cranelift_module::ModuleResult<cranelift_module::DataId> {
        self.0.declare_anonymous_data(writable, tls)
    }
    fn declare_func_in_func(
        &mut self,
        id: FuncId,
        func: &mut cranelift_codegen::ir::Function,
    ) -> cranelift_codegen::ir::FuncRef {
        let reference = self.0.declare_func_in_func(id, func);
        func.dfg.ext_funcs[reference].colocated = false;
        reference
    }
    fn declare_data_in_func(
        &self,
        data: cranelift_module::DataId,
        func: &mut cranelift_codegen::ir::Function,
    ) -> cranelift_codegen::ir::GlobalValue {
        let reference = self.0.declare_data_in_func(data, func);
        if let cranelift_codegen::ir::GlobalValueData::Symbol { colocated, .. } =
            &mut func.global_values[reference]
        {
            *colocated = false;
        }
        reference
    }
    fn define_function_with_control_plane(
        &mut self,
        id: FuncId,
        ctx: &mut cranelift_codegen::Context,
        control: &mut cranelift_codegen::control::ControlPlane,
    ) -> cranelift_module::ModuleResult<()> {
        self.0
            .define_function_with_control_plane(id, ctx, control)?;
        debug_assert!(
            !ctx.compiled_code()
                .is_some_and(|code| has_near_relocs(code.buffer.relocs())),
            "JIT function {id} refers to a symbol by a 32-bit distance"
        );
        Ok(())
    }
    fn define_function_bytes(
        &mut self,
        id: FuncId,
        func: &cranelift_codegen::ir::Function,
        alignment: u64,
        bytes: &[u8],
        relocs: &[cranelift_codegen::FinalizedMachReloc],
    ) -> cranelift_module::ModuleResult<()> {
        self.0
            .define_function_bytes(id, func, alignment, bytes, relocs)
    }
    fn define_data(
        &mut self,
        id: cranelift_module::DataId,
        data: &cranelift_module::DataDescription,
    ) -> cranelift_module::ModuleResult<()> {
        self.0.define_data(id, data)
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod far_jit_tests {
    use super::*;
    use cranelift_codegen::binemit::Reloc;
    use cranelift_codegen::ir::{InstBuilder, MemFlags};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_jit::JITBuilder;

    #[test]
    fn local_calls_and_data_use_address_sized_relocations() {
        let mut flags = settings::builder();
        flags.set("is_pic", "false").unwrap();
        flags.set("use_colocated_libcalls", "false").unwrap();
        let isa = cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap();
        let mut module = FarJitModule(JITModule::new(JITBuilder::with_isa(
            isa,
            cranelift_module::default_libcall_names(),
        )));
        let sig = module.make_signature();
        let callee = module
            .declare_function("callee", Linkage::Local, &sig)
            .unwrap();
        let mut ctx = module.make_context();
        ctx.func.signature = sig;
        let callee_ref = module.declare_func_in_func(callee, &mut ctx.func);
        let data = module
            .declare_data("data", Linkage::Local, false, false)
            .unwrap();
        let data_ref = module.declare_data_in_func(data, &mut ctx.func);
        let mut builder_ctx = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
        let block = builder.create_block();
        builder.switch_to_block(block);
        builder.seal_block(block);
        builder.ins().call(callee_ref, &[]);
        let ptr_ty = module.target_config().pointer_type();
        let address = builder.ins().symbol_value(ptr_ty, data_ref);
        builder
            .ins()
            .store(MemFlags::trusted(), address, address, 0);
        builder.ins().return_(&[]);
        builder.finalize();
        let code = ctx.compile(module.isa(), &mut Default::default()).unwrap();
        let kinds: Vec<_> = code.buffer.relocs().iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Reloc::Abs8, Reloc::Abs8]);
    }
}
