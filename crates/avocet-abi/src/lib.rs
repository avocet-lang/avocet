//! How values cross the platform C calling convention, independent of any front end or code
//! generator (Week 96).
//!
//! A caller describes each parameter and the result of a C function with a [`ValueLayout`]: a
//! scalar, or an aggregate whose scalar members sit at known byte offsets. [`classify`] decides
//! for the [`Target`] how each one travels ([`CallPlan`]), and a code generator lowers that plan
//! to its own IR. An aggregate passed or returned by value is a copy in its C layout:
//!
//! - **Windows x64**: an aggregate of 1, 2, 4 or 8 bytes travels as an integer of that size (in
//!   a register or stack slot, also when its members are floats); any other size is passed as a
//!   pointer to a caller-owned copy. Results of 1, 2, 4 or 8 bytes come back in `rax`; other
//!   results are written through a hidden result pointer.
//! - **System V AMD64**: an aggregate of at most 16 bytes is split into eightbytes, each `SSE`
//!   when it holds only `float`/`double` members and `INTEGER` otherwise, and passed in the next
//!   free registers of those classes. If they do not all fit, or it is larger than 16 bytes
//!   (`MEMORY`), it is copied onto the stack. Results follow the same classes (`rax`/`rdx`,
//!   `xmm0`/`xmm1`); `MEMORY` results use a hidden pointer, which takes the first integer
//!   register.
//! - **AArch64 AAPCS64**: a homogeneous floating-point aggregate (1–4 members of one float type)
//!   uses consecutive `v` registers; another aggregate of at most 16 bytes uses one or two `x`
//!   registers; an aggregate that does not fit in the registers left goes on the stack, and no
//!   register of that class is used after it; larger aggregates are passed as a pointer to a
//!   caller-owned copy. Results use the same registers, and larger results a hidden pointer.
//!
//! Aggregates with an alignment above 8 bytes are not described: members are C scalars,
//! pointers and nested aggregates of those.

use serde::{Deserialize, Serialize};

/// A C calling convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Target {
    /// Windows x64.
    Win64,
    /// System V AMD64 (Linux, macOS and other Unix systems on x86-64).
    SysV64,
    /// AArch64 AAPCS64 (Linux and macOS).
    Aapcs64,
}

impl Target {
    /// The C calling convention of the host.
    pub fn host() -> Option<Self> {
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

    /// The C calling convention of a target triple such as `x86_64-pc-windows-msvc` or
    /// `aarch64-apple-darwin`.
    pub fn from_triple(triple: &str) -> Option<Self> {
        match triple.split('-').next()? {
            "x86_64" | "amd64" if triple.contains("windows") => Some(Self::Win64),
            "x86_64" | "amd64" => Some(Self::SysV64),
            "aarch64" | "arm64" => Some(Self::Aapcs64),
            _ => None,
        }
    }

    /// Argument registers of each class: `(integer, floating point)`.
    fn registers(self) -> (usize, usize) {
        match self {
            Self::SysV64 => (6, 8),
            Self::Win64 | Self::Aapcs64 => (8, 8),
        }
    }
}

/// A machine scalar: an integer of 8 to 64 bits, a float, or a pointer (64 bits on every
/// [`Target`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Scalar {
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    Ptr,
}

impl Scalar {
    /// The size in bytes.
    pub fn size(self) -> u64 {
        match self {
            Self::I8 => 1,
            Self::I16 => 2,
            Self::I32 | Self::F32 => 4,
            Self::I64 | Self::F64 | Self::Ptr => 8,
        }
    }

    /// Whether it travels in floating-point registers.
    pub fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }
}

/// How the caller widens a narrow integer argument or result to a full register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Ext {
    None,
    Sext,
    Zext,
}

/// A C aggregate: its size and alignment, and its members at their byte offsets.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Aggregate {
    pub size: u64,
    pub align: u64,
    pub fields: Vec<Field>,
}

/// A member of an [`Aggregate`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Field {
    pub offset: u64,
    pub layout: FieldLayout,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FieldLayout {
    Scalar(Scalar),
    Aggregate(Aggregate),
}

/// A parameter or result of a C function.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValueLayout {
    Scalar(Scalar, Ext),
    Aggregate(Aggregate),
}

/// A part of an aggregate loaded from or stored to its C copy: `scalar` at byte `offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Piece {
    pub scalar: Scalar,
    pub offset: u64,
}

/// How one argument travels.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArgClass {
    /// A scalar, as itself.
    Direct(Scalar, Ext),
    /// An aggregate as separate arguments: first `pad` unused arguments of type `pad_scalar`
    /// that exhaust the remaining registers of one class (AAPCS64 then places the aggregate on
    /// the stack), then the `pieces` of its C copy.
    Expand {
        pad: usize,
        pad_scalar: Scalar,
        pieces: Vec<Piece>,
    },
    /// A pointer to a caller-owned C copy.
    Indirect,
    /// The C copy itself, on the stack (System V `MEMORY`).
    Memory,
}

/// How the result travels.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RetClass {
    Void,
    Direct(Scalar, Ext),
    /// The pieces of the C copy, in result registers.
    Expand(Vec<Piece>),
    /// The callee writes the result through a hidden pointer to a caller buffer.
    Indirect,
}

/// How every argument and the result of one call cross the C ABI.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CallPlan {
    pub params: Vec<ArgClass>,
    pub ret: RetClass,
}

/// An aggregate that [`classify`] cannot place: there is no target, so only scalars are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoTarget {
    /// The parameter, or `None` for the result.
    pub param: Option<usize>,
}

/// Classifies a call of a C function with these `params` and result (`None` for `void`) for
/// `target`. Without a target only scalars can be placed.
pub fn classify(
    target: Option<Target>,
    params: &[ValueLayout],
    ret: Option<&ValueLayout>,
) -> Result<CallPlan, NoTarget> {
    let ret = match ret {
        None => RetClass::Void,
        Some(ValueLayout::Scalar(scalar, ext)) => RetClass::Direct(*scalar, *ext),
        Some(ValueLayout::Aggregate(aggregate)) => {
            let target = target.ok_or(NoTarget { param: None })?;
            match ret_pieces(target, aggregate) {
                Some(pieces) => RetClass::Expand(pieces),
                None => RetClass::Indirect,
            }
        }
    };
    // The hidden result pointer takes the first integer register on x86-64.
    let sret_reg = matches!(ret, RetClass::Indirect) && target == Some(Target::SysV64);
    let mut regs = Registers {
        ints: usize::from(sret_reg),
        floats: 0,
    };
    let mut classes = Vec::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        classes.push(match param {
            ValueLayout::Scalar(scalar, ext) => {
                regs.take(*scalar);
                ArgClass::Direct(*scalar, *ext)
            }
            ValueLayout::Aggregate(aggregate) => {
                let target = target.ok_or(NoTarget { param: Some(index) })?;
                regs.pass(target, aggregate)
            }
        });
    }
    Ok(CallPlan {
        params: classes,
        ret,
    })
}

impl Aggregate {
    /// Every scalar member with its offset from the start of the outermost aggregate.
    pub fn leaves(&self) -> Vec<(u64, Scalar)> {
        let mut out = Vec::new();
        self.collect_leaves(0, &mut out);
        out
    }

    fn collect_leaves(&self, base: u64, out: &mut Vec<(u64, Scalar)>) {
        for field in &self.fields {
            match &field.layout {
                FieldLayout::Scalar(scalar) => out.push((base + field.offset, *scalar)),
                FieldLayout::Aggregate(inner) => inner.collect_leaves(base + field.offset, out),
            }
        }
    }

    /// Bytes of a buffer that holds the C copy: the size rounded up to whole words, so that
    /// every register-sized piece stays inside it.
    pub fn buffer_size(&self) -> u64 {
        self.size.div_ceil(8) * 8
    }

    /// The members of a homogeneous floating-point aggregate (AAPCS64).
    fn hfa(&self) -> Option<Vec<Piece>> {
        let leaves = self.leaves();
        let scalar = leaves.first()?.1;
        (scalar.is_float() && leaves.len() <= 4 && leaves.iter().all(|(_, s)| *s == scalar)).then(
            || {
                leaves
                    .iter()
                    .map(|(offset, _)| Piece {
                        scalar,
                        offset: *offset,
                    })
                    .collect()
            },
        )
    }

    /// System V eightbyte classes (`F64` for `SSE`, `I64` for `INTEGER`); `None` is `MEMORY`.
    fn sysv_eightbytes(&self) -> Option<Vec<Piece>> {
        if self.size > 16 {
            return None;
        }
        let mut float_only = vec![true; self.size.div_ceil(8) as usize];
        for (offset, scalar) in self.leaves() {
            if !scalar.is_float() {
                float_only[(offset / 8) as usize] = false;
            }
        }
        Some(
            float_only
                .into_iter()
                .enumerate()
                .map(|(i, sse)| Piece {
                    scalar: if sse { Scalar::F64 } else { Scalar::I64 },
                    offset: i as u64 * 8,
                })
                .collect(),
        )
    }

    /// Whole words of the aggregate (AAPCS64 integer registers, at most 16 bytes).
    fn words(&self, scalar: Scalar) -> Vec<Piece> {
        (0..self.size.div_ceil(8))
            .map(|i| Piece {
                scalar,
                offset: i * 8,
            })
            .collect()
    }

    /// The integer that carries a Windows x64 aggregate of 1, 2, 4 or 8 bytes.
    fn win64_integer(&self) -> Option<Vec<Piece>> {
        let scalar = match self.size {
            1 => Scalar::I8,
            2 => Scalar::I16,
            4 => Scalar::I32,
            8 => Scalar::I64,
            _ => return None,
        };
        Some(vec![Piece { scalar, offset: 0 }])
    }
}

/// Argument registers of each class already taken.
struct Registers {
    ints: usize,
    floats: usize,
}

impl Registers {
    fn take(&mut self, scalar: Scalar) {
        if scalar.is_float() {
            self.floats += 1;
        } else {
            self.ints += 1;
        }
    }

    fn pass(&mut self, target: Target, aggregate: &Aggregate) -> ArgClass {
        let (max_ints, max_floats) = target.registers();
        let expand = |pad, pad_scalar, pieces| ArgClass::Expand {
            pad,
            pad_scalar,
            pieces,
        };
        match target {
            // Every argument takes one position; register counts do not matter.
            Target::Win64 => match aggregate.win64_integer() {
                Some(pieces) => expand(0, Scalar::I64, pieces),
                None => ArgClass::Indirect,
            },
            Target::SysV64 => match aggregate.sysv_eightbytes() {
                Some(pieces) => {
                    let floats = pieces.iter().filter(|p| p.scalar.is_float()).count();
                    let ints = pieces.len() - floats;
                    if self.ints + ints <= max_ints && self.floats + floats <= max_floats {
                        self.ints += ints;
                        self.floats += floats;
                        expand(0, Scalar::I64, pieces)
                    } else {
                        ArgClass::Memory
                    }
                }
                None => ArgClass::Memory,
            },
            Target::Aapcs64 => {
                if let Some(pieces) = aggregate.hfa() {
                    if self.floats + pieces.len() <= max_floats {
                        self.floats += pieces.len();
                        expand(0, Scalar::F64, pieces)
                    } else {
                        // The HFA goes on the stack as a whole, and so does every later
                        // floating-point argument. Its words travel as `f64` stack arguments,
                        // which copy their bits unchanged.
                        let pad = max_floats.saturating_sub(self.floats);
                        self.floats = max_floats;
                        expand(pad, Scalar::F64, aggregate.words(Scalar::F64))
                    }
                } else if aggregate.size > 16 {
                    self.ints += 1;
                    ArgClass::Indirect
                } else {
                    let pieces = aggregate.words(Scalar::I64);
                    if self.ints + pieces.len() <= max_ints {
                        self.ints += pieces.len();
                        expand(0, Scalar::I64, pieces)
                    } else {
                        // The whole aggregate goes on the stack, and so does every later
                        // integer argument: the unused registers are filled first.
                        let pad = max_ints.saturating_sub(self.ints);
                        self.ints = max_ints;
                        expand(pad, Scalar::I64, pieces)
                    }
                }
            }
        }
    }
}

/// The register pieces of an aggregate result, or `None` when it is returned through memory.
fn ret_pieces(target: Target, aggregate: &Aggregate) -> Option<Vec<Piece>> {
    match target {
        Target::Win64 => aggregate.win64_integer(),
        Target::SysV64 => aggregate.sysv_eightbytes(),
        Target::Aapcs64 => aggregate
            .hfa()
            .or_else(|| (aggregate.size <= 16).then(|| aggregate.words(Scalar::I64))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agg(fields: &[(u64, Scalar)], size: u64, align: u64) -> ValueLayout {
        ValueLayout::Aggregate(Aggregate {
            size,
            align,
            fields: fields
                .iter()
                .map(|(offset, scalar)| Field {
                    offset: *offset,
                    layout: FieldLayout::Scalar(*scalar),
                })
                .collect(),
        })
    }

    fn layout(name: &str) -> ValueLayout {
        use Scalar::*;
        match name {
            "i64" => ValueLayout::Scalar(I64, Ext::None),
            "f64" => ValueLayout::Scalar(F64, Ext::None),
            "I2" => agg(&[(0, I32), (4, I32)], 8, 4),
            "Mix" => agg(&[(0, F64), (8, I32)], 16, 8),
            "F3" => agg(&[(0, F32), (4, F32), (8, F32)], 12, 4),
            "Big" => agg(&[(0, F64), (8, F64), (16, F64), (24, I64)], 32, 8),
            other => panic!("no layout {other}"),
        }
    }

    fn plan(target: Target, params: &[&str], ret: &str) -> CallPlan {
        let params: Vec<_> = params.iter().map(|p| layout(p)).collect();
        classify(Some(target), &params, Some(&layout(ret))).unwrap()
    }

    fn pieces(class: &ArgClass) -> Vec<Scalar> {
        match class {
            ArgClass::Expand { pieces, .. } => pieces.iter().map(|p| p.scalar).collect(),
            other => panic!("not in registers: {other:?}"),
        }
    }

    #[test]
    fn windows_x64_passes_power_of_two_sizes_as_integers() {
        let p = plan(Target::Win64, &["I2", "F3", "Mix"], "F3");
        assert_eq!(pieces(&p.params[0]), vec![Scalar::I64]);
        assert_eq!(p.params[1], ArgClass::Indirect);
        assert_eq!(p.params[2], ArgClass::Indirect);
        assert_eq!(p.ret, RetClass::Indirect);
        assert!(matches!(
            plan(Target::Win64, &[], "I2").ret,
            RetClass::Expand(..)
        ));
    }

    #[test]
    fn system_v_classifies_eightbytes_and_spills_whole_aggregates() {
        let p = plan(Target::SysV64, &["Mix", "F3", "Big"], "Mix");
        assert_eq!(pieces(&p.params[0]), vec![Scalar::F64, Scalar::I64]);
        assert_eq!(pieces(&p.params[1]), vec![Scalar::F64, Scalar::F64]);
        assert_eq!(p.params[2], ArgClass::Memory);
        assert!(matches!(p.ret, RetClass::Expand(..)));
        assert_eq!(plan(Target::SysV64, &[], "Big").ret, RetClass::Indirect);
        // Five integer arguments leave one register: the first `I2` takes it, and the second
        // goes on the stack as a whole.
        let p = plan(
            Target::SysV64,
            &["i64", "i64", "i64", "i64", "i64", "I2", "I2"],
            "I2",
        );
        assert!(matches!(p.params[5], ArgClass::Expand { .. }));
        assert_eq!(p.params[6], ArgClass::Memory);
        // A hidden result pointer takes the first integer register.
        let p = plan(
            Target::SysV64,
            &["i64", "i64", "i64", "i64", "i64", "I2"],
            "Big",
        );
        assert_eq!(p.params[5], ArgClass::Memory);
    }

    #[test]
    fn aapcs64_uses_v_registers_for_hfas_and_pads_exhausted_x_registers() {
        let p = plan(Target::Aapcs64, &["F3", "Mix", "Big"], "F3");
        assert_eq!(pieces(&p.params[0]), vec![Scalar::F32; 3]);
        assert_eq!(pieces(&p.params[1]), vec![Scalar::I64, Scalar::I64]);
        assert_eq!(p.params[2], ArgClass::Indirect);
        assert!(matches!(p.ret, RetClass::Expand(..)));
        assert_eq!(plan(Target::Aapcs64, &[], "Big").ret, RetClass::Indirect);
        let p = plan(
            Target::Aapcs64,
            &["i64", "i64", "i64", "i64", "i64", "i64", "i64", "Mix"],
            "I2",
        );
        assert!(matches!(p.params[7], ArgClass::Expand { pad: 1, .. }));
        // Six doubles leave two `v` registers for a three-member HFA: it goes on the stack as
        // two words after two unused `f64` arguments.
        let p = plan(
            Target::Aapcs64,
            &["f64", "f64", "f64", "f64", "f64", "f64", "F3", "f64"],
            "I2",
        );
        assert!(matches!(
            &p.params[6],
            ArgClass::Expand { pad: 2, pad_scalar: Scalar::F64, pieces } if pieces.len() == 2
        ));
    }

    #[test]
    fn nested_aggregates_classify_by_their_scalar_leaves() {
        let inner = Aggregate {
            size: 8,
            align: 4,
            fields: vec![
                Field {
                    offset: 0,
                    layout: FieldLayout::Scalar(Scalar::F32),
                },
                Field {
                    offset: 4,
                    layout: FieldLayout::Scalar(Scalar::F32),
                },
            ],
        };
        let rect = ValueLayout::Aggregate(Aggregate {
            size: 16,
            align: 4,
            fields: vec![
                Field {
                    offset: 0,
                    layout: FieldLayout::Aggregate(inner.clone()),
                },
                Field {
                    offset: 8,
                    layout: FieldLayout::Aggregate(inner),
                },
            ],
        });
        let p = classify(Some(Target::Aapcs64), std::slice::from_ref(&rect), None).unwrap();
        assert_eq!(pieces(&p.params[0]), vec![Scalar::F32; 4]);
        let p = classify(Some(Target::SysV64), std::slice::from_ref(&rect), None).unwrap();
        assert_eq!(pieces(&p.params[0]), vec![Scalar::F64, Scalar::F64]);
        let p = classify(Some(Target::Win64), std::slice::from_ref(&rect), None).unwrap();
        assert_eq!(p.params[0], ArgClass::Indirect);
    }

    #[test]
    fn without_a_target_only_scalars_are_placed() {
        let scalar = ValueLayout::Scalar(Scalar::I32, Ext::Sext);
        let p = classify(None, std::slice::from_ref(&scalar), Some(&scalar)).unwrap();
        assert_eq!(p.params, vec![ArgClass::Direct(Scalar::I32, Ext::Sext)]);
        assert_eq!(
            classify(None, &[scalar, layout("I2")], None),
            Err(NoTarget { param: Some(1) })
        );
        assert_eq!(
            classify(None, &[], Some(&layout("I2"))),
            Err(NoTarget { param: None })
        );
    }

    #[test]
    fn triples_name_their_convention() {
        assert_eq!(
            Target::from_triple("x86_64-pc-windows-msvc"),
            Some(Target::Win64)
        );
        assert_eq!(
            Target::from_triple("x86_64-unknown-linux-gnu"),
            Some(Target::SysV64)
        );
        assert_eq!(
            Target::from_triple("aarch64-apple-darwin"),
            Some(Target::Aapcs64)
        );
        assert_eq!(Target::from_triple("riscv64gc-unknown-linux-gnu"), None);
    }
}
