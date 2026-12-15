//! FFI-6 (Week 91): how C structs passed by value cross the platform C ABI.
//!
//! A `c_layout` struct is an Avocet record (`c:point.h.Point`) on the Avocet side. At a foreign
//! call its fields are copied into a stack buffer in the C layout, and the buffer is passed as
//! the target ABI passes an aggregate of that layout:
//!
//! - **Windows x64**: a struct of 1, 2, 4 or 8 bytes travels as an integer of that size (in a
//!   register or stack slot, also when its members are floats); any other size is passed as a
//!   pointer to a caller-owned copy. Results of 1, 2, 4 or 8 bytes come back in `rax`; other
//!   results are written through a hidden result pointer (first argument).
//! - **System V x86-64**: a struct of at most 16 bytes is split into eightbytes, each `SSE`
//!   when it holds only `float`/`double` members and `INTEGER` otherwise, and passed in the
//!   next free registers of those classes. If they do not all fit, or the struct is larger
//!   than 16 bytes (`MEMORY`), it is copied onto the stack. Results follow the same classes
//!   (`rax`/`rdx`, `xmm0`/`xmm1`); `MEMORY` results use a hidden pointer in `rdi`.
//! - **AArch64 AAPCS64**: a homogeneous floating-point aggregate (1–4 members of one float
//!   type) uses consecutive `v` registers; another struct of at most 16 bytes uses one or two
//!   `x` registers; a struct that does not fit in the registers left goes on the stack, and
//!   no register of that class is used after it;
//!   larger structs are passed as a pointer to a caller-owned copy. Results use the same
//!   registers, and larger results a hidden pointer in `x8`.
//!
//! Structs with an alignment above 8 bytes do not occur: members are C scalars, pointers and
//! nested structs of those.

use std::collections::HashMap;

use avocet_ffi::{CFnSig, CStruct, CType};
use cranelift_codegen::ir::{AbiParam, ArgumentExtension, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::{CallConv, TargetIsa};

/// The C calling convention of the compilation target, for by-value structs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CAbi {
    Win64,
    SysV64,
    Aapcs64,
}

impl CAbi {
    pub(crate) fn of(isa: &dyn TargetIsa) -> Option<Self> {
        match (isa.name(), isa.default_call_conv()) {
            (_, CallConv::WindowsFastcall) => Some(Self::Win64),
            ("x64", _) => Some(Self::SysV64),
            ("aarch64", _) => Some(Self::Aapcs64),
            _ => None,
        }
    }

    /// The C calling convention of the host, for checks that compile nothing.
    pub(crate) fn host() -> Option<Self> {
        if cfg!(all(windows, target_arch = "x86_64")) {
            Some(Self::Win64)
        } else if cfg!(target_arch = "x86_64") {
            Some(Self::SysV64)
        } else if cfg!(target_arch = "aarch64") {
            Some(Self::Aapcs64)
        } else {
            None
        }
    }
}

/// A C struct with its members at their C offsets, and the Avocet record it converts to.
#[derive(Clone, Debug)]
pub(crate) struct CRecord {
    /// The Avocet record name (`c:point.h.Point`); field `i` of the record is member `i`.
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) fields: Vec<(u64, CPart)>,
}

#[derive(Clone, Debug)]
pub(crate) enum CPart {
    Scalar(CType),
    Nested(CRecord),
}

impl CRecord {
    fn build(
        module: &str,
        tag: &str,
        structs: &HashMap<&str, &CStruct>,
        depth: usize,
    ) -> Result<Self, String> {
        let layout = structs
            .get(tag)
            .filter(|_| depth <= 16)
            .ok_or_else(|| format!("C struct '{tag}' has no c_layout"))?;
        let fields = layout
            .fields
            .iter()
            .map(|f| {
                Ok((
                    f.offset,
                    match &f.ty {
                        CType::Named(inner) => {
                            CPart::Nested(Self::build(module, inner, structs, depth + 1)?)
                        }
                        other => CPart::Scalar(other.clone()),
                    },
                ))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            name: format!("{module}.{}", layout.name),
            size: layout.size,
            fields,
        })
    }

    /// Bytes of the stack buffer that holds the C copy: the size rounded up to whole words,
    /// so that every register-sized load of an eightbyte stays inside it.
    pub(crate) fn buffer_size(&self) -> u32 {
        u32::try_from(self.size.div_ceil(8) * 8).unwrap_or(u32::MAX)
    }

    /// Every scalar member with its offset from the start of the outermost struct.
    fn leaves(&self, base: u64, out: &mut Vec<(u64, CType)>) {
        for (offset, part) in &self.fields {
            match part {
                CPart::Scalar(ty) => out.push((base + offset, ty.clone())),
                CPart::Nested(inner) => inner.leaves(base + offset, out),
            }
        }
    }

    fn scalar_leaves(&self) -> Vec<(u64, CType)> {
        let mut out = Vec::new();
        self.leaves(0, &mut out);
        out
    }

    /// The element type and offsets of a homogeneous floating-point aggregate (AAPCS64).
    fn hfa(&self) -> Option<(Type, Vec<i32>)> {
        let leaves = self.scalar_leaves();
        let ty = match leaves.first()?.1 {
            CType::Float => types::F32,
            CType::Double => types::F64,
            _ => return None,
        };
        let same = leaves.iter().all(|(_, t)| match t {
            CType::Float => ty == types::F32,
            CType::Double => ty == types::F64,
            _ => false,
        });
        (same && leaves.len() <= 4).then(|| (ty, leaves.iter().map(|(o, _)| *o as i32).collect()))
    }

    /// System V eightbyte classes (`F64` for `SSE`, `I64` for `INTEGER`); `None` is `MEMORY`.
    fn sysv_eightbytes(&self) -> Option<Vec<(Type, i32)>> {
        if self.size > 16 {
            return None;
        }
        let words = self.size.div_ceil(8) as usize;
        let mut float_only = vec![true; words];
        for (offset, ty) in self.scalar_leaves() {
            if !matches!(ty, CType::Float | CType::Double) {
                float_only[(offset / 8) as usize] = false;
            }
        }
        Some(
            float_only
                .into_iter()
                .enumerate()
                .map(|(i, sse)| (if sse { types::F64 } else { types::I64 }, (i * 8) as i32))
                .collect(),
        )
    }

    /// Whole words of the struct, each in an integer register (AAPCS64, at most 16 bytes).
    fn words(&self) -> Vec<(Type, i32)> {
        (0..self.size.div_ceil(8))
            .map(|i| (types::I64, (i * 8) as i32))
            .collect()
    }

    /// The integer that carries a Windows x64 struct of 1, 2, 4 or 8 bytes.
    fn win64_integer(&self) -> Option<Vec<(Type, i32)>> {
        let ty = match self.size {
            1 => types::I8,
            2 => types::I16,
            4 => types::I32,
            8 => types::I64,
            _ => return None,
        };
        Some(vec![(ty, 0)])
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

/// Argument registers of each class left for by-value structs.
struct RegisterUse {
    abi: Option<CAbi>,
    ints: usize,
    floats: usize,
}

impl RegisterUse {
    fn limits(&self) -> (usize, usize) {
        match self.abi {
            Some(CAbi::SysV64) => (6, 8),
            _ => (8, 8),
        }
    }

    fn scalar(&mut self, ty: Type) {
        if ty.is_float() {
            self.floats += 1;
        } else {
            self.ints += 1;
        }
    }

    fn pass(&mut self, record: &CRecord) -> Result<StructPass, String> {
        let (max_ints, max_floats) = self.limits();
        Ok(match self.abi {
            Some(CAbi::Win64) => match record.win64_integer() {
                Some(chunks) => StructPass::Regs {
                    pad: 0,
                    pad_ty: types::I64,
                    chunks,
                },
                None => StructPass::Indirect,
            },
            Some(CAbi::SysV64) => match record.sysv_eightbytes() {
                Some(chunks) => {
                    let floats = chunks.iter().filter(|(t, _)| t.is_float()).count();
                    let ints = chunks.len() - floats;
                    if self.ints + ints <= max_ints && self.floats + floats <= max_floats {
                        self.ints += ints;
                        self.floats += floats;
                        StructPass::Regs {
                            pad: 0,
                            pad_ty: types::I64,
                            chunks,
                        }
                    } else {
                        StructPass::Stack
                    }
                }
                None => StructPass::Stack,
            },
            Some(CAbi::Aapcs64) => {
                if let Some((ty, offsets)) = record.hfa() {
                    if self.floats + offsets.len() <= max_floats {
                        self.floats += offsets.len();
                        let chunks = offsets.into_iter().map(|o| (ty, o)).collect();
                        StructPass::Regs {
                            pad: 0,
                            pad_ty: types::F64,
                            chunks,
                        }
                    } else {
                        // The HFA goes on the stack as a whole, and so does every later
                        // floating-point argument. Its words travel as `f64` stack arguments,
                        // which copy their bits unchanged.
                        let pad = max_floats.saturating_sub(self.floats);
                        self.floats = max_floats;
                        let chunks = record.words().into_iter().map(|(_, o)| (types::F64, o));
                        StructPass::Regs {
                            pad,
                            pad_ty: types::F64,
                            chunks: chunks.collect(),
                        }
                    }
                } else if record.size > 16 {
                    self.ints += 1;
                    StructPass::Indirect
                } else {
                    let chunks = record.words();
                    if self.ints + chunks.len() <= max_ints {
                        self.ints += chunks.len();
                        StructPass::Regs {
                            pad: 0,
                            pad_ty: types::I64,
                            chunks,
                        }
                    } else {
                        // The whole struct goes on the stack, and so does every later integer
                        // argument: the unused registers are filled first.
                        let pad = max_ints.saturating_sub(self.ints);
                        self.ints = max_ints;
                        StructPass::Regs {
                            pad,
                            pad_ty: types::I64,
                            chunks,
                        }
                    }
                }
            }
            None => {
                return Err(format!(
                    "C struct '{}' cannot be passed by value on this target",
                    record.name
                ));
            }
        })
    }
}

/// The register pieces of a struct result, or `None` when it is returned through memory.
fn ret_chunks(abi: CAbi, record: &CRecord) -> Option<Vec<(Type, i32)>> {
    match abi {
        CAbi::Win64 => record.win64_integer(),
        CAbi::SysV64 => record.sysv_eightbytes(),
        CAbi::Aapcs64 => match record.hfa() {
            Some((ty, offsets)) => Some(offsets.into_iter().map(|o| (ty, o)).collect()),
            None => (record.size <= 16).then(|| record.words()),
        },
    }
}

/// Plans the call of `sig`, a function of the `use c` import `module` whose by-value structs
/// are `structs`. `scalar` gives the Cranelift type of every other parameter and result.
pub(crate) fn plan_call(
    abi: Option<CAbi>,
    module: &str,
    sig: &CFnSig,
    structs: &[CStruct],
    scalar: impl Fn(&CType) -> Result<Option<(Type, ArgumentExtension)>, String>,
) -> Result<CallPlan, String> {
    let by_tag: HashMap<&str, &CStruct> = structs.iter().map(|s| (s.name.as_str(), s)).collect();
    let record = |tag: &str| CRecord::build(module, tag, &by_tag, 0);
    let ret = match &sig.ret {
        CType::Named(tag) => {
            let record = record(tag)?;
            let abi = abi.ok_or_else(|| {
                format!(
                    "C struct '{}' cannot be returned by value on this target",
                    record.name
                )
            })?;
            match ret_chunks(abi, &record) {
                Some(chunks) => RetPlan::Regs(record, chunks),
                None => RetPlan::Sret(record),
            }
        }
        other => match scalar(other)? {
            None => RetPlan::Void,
            Some((ty, ext)) => RetPlan::Scalar(ty, ext),
        },
    };
    // The hidden result pointer takes the first integer register on x86-64.
    let sret_reg = matches!(ret, RetPlan::Sret(_)) && abi == Some(CAbi::SysV64);
    let mut regs = RegisterUse {
        abi,
        ints: usize::from(sret_reg),
        floats: 0,
    };
    let mut params = Vec::with_capacity(sig.params.len());
    for p in &sig.params {
        params.push(match &p.ty {
            CType::Named(tag) => {
                let record = record(tag)?;
                let pass = regs.pass(&record)?;
                ArgPlan::Struct(record, pass)
            }
            other => {
                let (ty, ext) = scalar(other)?.ok_or("'void' parameter")?;
                regs.scalar(ty);
                ArgPlan::Scalar(ty, ext)
            }
        });
    }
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
                    ArgumentPurpose::StructArgument(record.buffer_size()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_ffi::{CField, CParam};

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

    fn i32_ty() -> CType {
        CType::Int {
            bits: 32,
            signed: true,
        }
    }

    fn structs() -> Vec<CStruct> {
        vec![
            st("I2", &[("a", i32_ty(), 0), ("b", i32_ty(), 4)], 8, 4),
            st("Mix", &[("d", CType::Double, 0), ("n", i32_ty(), 8)], 16, 8),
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
            st(
                "Big",
                &[
                    ("a", CType::Double, 0),
                    ("b", CType::Double, 8),
                    ("c", CType::Double, 16),
                    (
                        "id",
                        CType::Int {
                            bits: 64,
                            signed: true,
                        },
                        24,
                    ),
                ],
                32,
                8,
            ),
        ]
    }

    fn plan(abi: CAbi, params: &[&str], ret: &str) -> CallPlan {
        let named = |n: &str| CType::Named(n.into());
        let sig = CFnSig {
            name: "f".into(),
            params: params
                .iter()
                .map(|p| CParam {
                    name: None,
                    ty: match *p {
                        "i64" => CType::Int {
                            bits: 64,
                            signed: true,
                        },
                        "f64" => CType::Double,
                        _ => named(p),
                    },
                })
                .collect(),
            ret: named(ret),
            variadic: false,
        };
        plan_call(Some(abi), "c:t.h", &sig, &structs(), |ct| {
            let ty = if *ct == CType::Double {
                types::F64
            } else {
                types::I64
            };
            Ok(Some((ty, ArgumentExtension::None)))
        })
        .unwrap()
    }

    fn chunks(p: &ArgPlan) -> Vec<Type> {
        match p {
            ArgPlan::Struct(_, StructPass::Regs { chunks, .. }) => {
                chunks.iter().map(|(t, _)| *t).collect()
            }
            other => panic!("not in registers: {other:?}"),
        }
    }

    #[test]
    fn windows_x64_passes_power_of_two_sizes_as_integers() {
        let p = plan(CAbi::Win64, &["I2", "F3", "Mix"], "F3");
        assert_eq!(chunks(&p.params[0]), vec![types::I64]);
        assert!(matches!(
            p.params[1],
            ArgPlan::Struct(_, StructPass::Indirect)
        ));
        assert!(matches!(
            p.params[2],
            ArgPlan::Struct(_, StructPass::Indirect)
        ));
        assert!(matches!(p.ret, RetPlan::Sret(_)));
        assert!(matches!(
            plan(CAbi::Win64, &[], "I2").ret,
            RetPlan::Regs(..)
        ));
    }

    #[test]
    fn system_v_classifies_eightbytes_and_spills_whole_structs() {
        let p = plan(CAbi::SysV64, &["Mix", "F3", "Big"], "Mix");
        assert_eq!(chunks(&p.params[0]), vec![types::F64, types::I64]);
        assert_eq!(chunks(&p.params[1]), vec![types::F64, types::F64]);
        assert!(matches!(p.params[2], ArgPlan::Struct(_, StructPass::Stack)));
        assert!(matches!(p.ret, RetPlan::Regs(..)));
        assert!(matches!(
            plan(CAbi::SysV64, &[], "Big").ret,
            RetPlan::Sret(_)
        ));
        // Five integer arguments leave one register: the first `I2` takes it, and the
        // second goes on the stack as a whole.
        let p = plan(
            CAbi::SysV64,
            &["i64", "i64", "i64", "i64", "i64", "I2", "I2"],
            "I2",
        );
        assert!(matches!(
            p.params[5],
            ArgPlan::Struct(_, StructPass::Regs { .. })
        ));
        assert!(matches!(p.params[6], ArgPlan::Struct(_, StructPass::Stack)));
    }

    #[test]
    fn aapcs64_uses_v_registers_for_hfas_and_pads_exhausted_x_registers() {
        let p = plan(CAbi::Aapcs64, &["F3", "Mix", "Big"], "F3");
        assert_eq!(chunks(&p.params[0]), vec![types::F32; 3]);
        assert_eq!(chunks(&p.params[1]), vec![types::I64, types::I64]);
        assert!(matches!(
            p.params[2],
            ArgPlan::Struct(_, StructPass::Indirect)
        ));
        assert!(matches!(p.ret, RetPlan::Regs(..)));
        assert!(matches!(
            plan(CAbi::Aapcs64, &[], "Big").ret,
            RetPlan::Sret(_)
        ));
        let p = plan(
            CAbi::Aapcs64,
            &["i64", "i64", "i64", "i64", "i64", "i64", "i64", "Mix"],
            "I2",
        );
        assert!(matches!(
            p.params[7],
            ArgPlan::Struct(_, StructPass::Regs { pad: 1, .. })
        ));
        // Six doubles leave two `v` registers for a three-member HFA: it goes on the stack
        // as two words after two unused `f64` arguments.
        let p = plan(
            CAbi::Aapcs64,
            &["f64", "f64", "f64", "f64", "f64", "f64", "F3", "f64"],
            "I2",
        );
        assert!(matches!(
            &p.params[6],
            ArgPlan::Struct(_, StructPass::Regs { pad: 2, pad_ty, chunks })
                if *pad_ty == types::F64 && chunks.len() == 2
        ));
    }
}
