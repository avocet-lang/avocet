//! FFI-6 (Week 91): how C structs passed by value cross the platform C ABI.
//!
//! A `c_layout` struct is an Avocet record (`c:point.h.Point`) on the Avocet side. At a foreign
//! call its fields are copied into a stack buffer in the C layout, and the buffer is passed as
//! the target ABI passes an aggregate of that layout. Since Week 96 the calling convention rules
//! (Windows x64, System V AMD64, AArch64 AAPCS64) live in `avocet-abi`, shared with the LLVM
//! backend: this module only lowers their [`avocet_abi::CallPlan`] to Cranelift types.

use avocet_ffi::avocet_abi::{ArgClass, Ext, Piece, RetClass, Scalar, Target};
use avocet_ffi::{CFnSig, CStruct};
pub(crate) use avocet_ffi::{CPart, CRecord};
use cranelift_codegen::ir::{AbiParam, ArgumentExtension, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::{CallConv, TargetIsa};

/// The C calling convention of a Cranelift target.
pub(crate) fn target_of(isa: &dyn TargetIsa) -> Option<Target> {
    match (isa.name(), isa.default_call_conv()) {
        (_, CallConv::WindowsFastcall) => Some(Target::Win64),
        ("x64", _) => Some(Target::SysV64),
        ("aarch64", _) => Some(Target::Aapcs64),
        _ => None,
    }
}

/// How one by-value struct argument is passed.
#[derive(Clone, Debug)]
pub(crate) enum StructPass {
    /// `pad` unused arguments of type `pad_ty` that exhaust the remaining registers of one
    /// class (AAPCS64 places the struct on the stack then), followed by the C copy loaded as
    /// these `(type, offset)` pieces.
    Regs {
        pad: usize,
        pad_ty: Type,
        chunks: Vec<(Type, i32)>,
    },
    /// A pointer to a caller-owned C copy.
    Indirect,
    /// The C copy itself, on the stack (System V `MEMORY`).
    Stack,
}

#[derive(Clone, Debug)]
pub(crate) enum ArgPlan {
    Scalar(Type, ArgumentExtension),
    Struct(CRecord, StructPass),
}

#[derive(Clone, Debug)]
pub(crate) enum RetPlan {
    Void,
    Scalar(Type, ArgumentExtension),
    /// The result arrives in registers, as these `(type, offset)` pieces of the C layout.
    Regs(CRecord, Vec<(Type, i32)>),
    /// The callee writes the result through a hidden pointer to a caller buffer.
    Sret(CRecord),
}

/// How every argument and the result of one C function cross the C ABI.
#[derive(Clone, Debug)]
pub(crate) struct CallPlan {
    pub(crate) params: Vec<ArgPlan>,
    pub(crate) ret: RetPlan,
}

/// The Cranelift type of a machine scalar.
pub(crate) fn clif_scalar(scalar: Scalar, ptr_ty: Type) -> Type {
    match scalar {
        Scalar::I8 => types::I8,
        Scalar::I16 => types::I16,
        Scalar::I32 => types::I32,
        Scalar::I64 => types::I64,
        Scalar::F32 => types::F32,
        Scalar::F64 => types::F64,
        Scalar::Ptr => ptr_ty,
    }
}

pub(crate) fn clif_ext(ext: Ext) -> ArgumentExtension {
    match ext {
        Ext::None => ArgumentExtension::None,
        Ext::Sext => ArgumentExtension::Sext,
        Ext::Zext => ArgumentExtension::Uext,
    }
}

fn chunks(pieces: &[Piece], ptr_ty: Type) -> Vec<(Type, i32)> {
    pieces
        .iter()
        .map(|p| (clif_scalar(p.scalar, ptr_ty), p.offset as i32))
        .collect()
}

/// Plans the call of `sig`, a function of the `use c` import `module` whose by-value structs
/// are `structs`, with the shared `avocet-abi` rules for `target`.
pub(crate) fn plan_call(
    target: Option<Target>,
    module: &str,
    sig: &CFnSig,
    structs: &[CStruct],
    ptr_ty: Type,
) -> Result<CallPlan, String> {
    let call = avocet_ffi::plan_c_call(target, module, sig, structs)?;
    let params = call
        .plan
        .params
        .iter()
        .zip(call.params)
        .map(|(class, record)| match (class, record) {
            (ArgClass::Direct(scalar, ext), _) => {
                ArgPlan::Scalar(clif_scalar(*scalar, ptr_ty), clif_ext(*ext))
            }
            (class, Some(record)) => ArgPlan::Struct(
                record,
                match class {
                    ArgClass::Expand {
                        pad,
                        pad_scalar,
                        pieces,
                    } => StructPass::Regs {
                        pad: *pad,
                        pad_ty: clif_scalar(*pad_scalar, ptr_ty),
                        chunks: chunks(pieces, ptr_ty),
                    },
                    ArgClass::Indirect => StructPass::Indirect,
                    ArgClass::Memory | ArgClass::Direct(..) => StructPass::Stack,
                },
            ),
            (_, None) => unreachable!("only C structs are classified as aggregates"),
        })
        .collect();
    let ret = match (call.plan.ret, call.ret) {
        (RetClass::Void, _) => RetPlan::Void,
        (RetClass::Direct(scalar, ext), _) => {
            RetPlan::Scalar(clif_scalar(scalar, ptr_ty), clif_ext(ext))
        }
        (RetClass::Expand(pieces), Some(record)) => RetPlan::Regs(record, chunks(&pieces, ptr_ty)),
        (RetClass::Indirect, Some(record)) => RetPlan::Sret(record),
        (_, None) => unreachable!("only C structs are classified as aggregates"),
    };
    Ok(CallPlan { params, ret })
}

impl CallPlan {
    /// The Cranelift signature of the planned call, in the target's default convention.
    pub(crate) fn signature(&self, mut out: Signature, ptr_ty: Type) -> Signature {
        let param = |ty: Type, ext: ArgumentExtension| {
            let mut p = AbiParam::new(ty);
            p.extension = ext;
            p
        };
        if matches!(self.ret, RetPlan::Sret(_)) {
            out.params
                .push(AbiParam::special(ptr_ty, ArgumentPurpose::StructReturn));
        }
        for arg in &self.params {
            match arg {
                ArgPlan::Scalar(ty, ext) => out.params.push(param(*ty, *ext)),
                ArgPlan::Struct(
                    _,
                    StructPass::Regs {
                        pad,
                        pad_ty,
                        chunks,
                    },
                ) => {
                    out.params.extend((0..*pad).map(|_| AbiParam::new(*pad_ty)));
                    out.params
                        .extend(chunks.iter().map(|(ty, _)| AbiParam::new(*ty)));
                }
                ArgPlan::Struct(_, StructPass::Indirect) => out.params.push(AbiParam::new(ptr_ty)),
                ArgPlan::Struct(record, StructPass::Stack) => out.params.push(AbiParam::special(
                    ptr_ty,
                    ArgumentPurpose::StructArgument(buffer_size(record)),
                )),
            }
        }
        match &self.ret {
            RetPlan::Void | RetPlan::Sret(_) => {}
            RetPlan::Scalar(ty, ext) => out.returns.push(param(*ty, *ext)),
            RetPlan::Regs(_, chunks) => out
                .returns
                .extend(chunks.iter().map(|(ty, _)| AbiParam::new(*ty))),
        }
        out
    }
}

/// Bytes of the stack buffer that holds the C copy of `record`.
pub(crate) fn buffer_size(record: &CRecord) -> u32 {
    u32::try_from(record.buffer_size()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_ffi::{CField, CParam, CType};

    fn st(name: &str, fields: &[(&str, CType, u64)], size: u64, align: u64) -> CStruct {
        CStruct {
            name: name.into(),
            fields: fields
                .iter()
                .map(|(n, t, o)| CField {
                    name: (*n).into(),
                    ty: t.clone(),
                    offset: *o,
                })
                .collect(),
            size,
            align,
        }
    }

    fn sig(params: &[&str], ret: &str) -> CFnSig {
        let ty = |p: &str| match p {
            "i64" => CType::Int {
                bits: 64,
                signed: true,
            },
            "f64" => CType::Double,
            _ => CType::Named(p.into()),
        };
        CFnSig {
            name: "f".into(),
            params: params
                .iter()
                .map(|p| CParam {
                    name: None,
                    ty: ty(p),
                })
                .collect(),
            ret: ty(ret),
            variadic: false,
        }
    }

    fn structs() -> Vec<CStruct> {
        let i32_ty = CType::Int {
            bits: 32,
            signed: true,
        };
        vec![
            st(
                "I2",
                &[("a", i32_ty.clone(), 0), ("b", i32_ty.clone(), 4)],
                8,
                4,
            ),
            st("Mix", &[("d", CType::Double, 0), ("n", i32_ty, 8)], 16, 8),
            st(
                "F3",
                &[
                    ("x", CType::Float, 0),
                    ("y", CType::Float, 4),
                    ("z", CType::Float, 8),
                ],
                12,
                4,
            ),
        ]
    }

    /// The Cranelift lowering keeps every piece, pad and pointer of the shared plan.
    #[test]
    fn lowers_the_shared_classification() {
        let targets = [Target::Win64, Target::SysV64, Target::Aapcs64];
        let sig = sig(
            &[
                "i64", "i64", "i64", "i64", "i64", "i64", "i64", "Mix", "F3", "I2", "f64",
            ],
            "F3",
        );
        for target in targets {
            let shared = avocet_ffi::plan_c_call(Some(target), "c:t.h", &sig, &structs())
                .unwrap()
                .plan;
            let plan = plan_call(Some(target), "c:t.h", &sig, &structs(), types::I64).unwrap();
            for (class, arg) in shared.params.iter().zip(&plan.params) {
                match (class, arg) {
                    (ArgClass::Direct(s, _), ArgPlan::Scalar(ty, _)) => {
                        assert_eq!(clif_scalar(*s, types::I64), *ty);
                    }
                    (
                        ArgClass::Expand { pad, pieces, .. },
                        ArgPlan::Struct(
                            _,
                            StructPass::Regs {
                                pad: p, chunks: c, ..
                            },
                        ),
                    ) => {
                        assert_eq!((pad, pieces.len()), (p, c.len()));
                        assert!(pieces.iter().zip(c).all(|(x, y)| x.offset as i32 == y.1));
                    }
                    (ArgClass::Indirect, ArgPlan::Struct(_, StructPass::Indirect))
                    | (ArgClass::Memory, ArgPlan::Struct(_, StructPass::Stack)) => {}
                    other => panic!("{target:?}: {other:?}"),
                }
            }
            match (&shared.ret, &plan.ret) {
                (RetClass::Indirect, RetPlan::Sret(_)) => {}
                (RetClass::Expand(p), RetPlan::Regs(_, c)) => assert_eq!(p.len(), c.len()),
                other => panic!("{target:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn struct_arguments_need_a_known_target() {
        let err =
            plan_call(None, "c:t.h", &sig(&["I2"], "i64"), &structs(), types::I64).unwrap_err();
        assert!(err.contains("cannot be passed by value"), "{err}");
    }
}
