//! Control-Flow Graph (CFG) representation for Avocet MIR (Week 15).
//!
//! Each function, method, and inline `test` is lowered into a deterministic CFG of
//! basic blocks (`bb0`, `bb1`, ...) with explicit:
//! - `requires` precondition checks and `old(...)` snapshots at entry
//! - `struct invariant` checks at construction and after a change of a field
//! - Scoped `defer` LIFO cleanup blocks along every exit path (normal return, block exit,
//!   `if`/`match` branches, loop exits, and `?` early-return propagation)
//! - `ensures` postcondition checks immediately before returning

use std::fmt::{self, Write};
use std::sync::Arc;

use avocet_diag::{ByteSpan, SourceFile};
use avocet_hir::{EnumId, FloatUnaryOp, FnId, LocalId, StructId, Ty};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};
use serde::{Deserialize, Serialize};

pub use crate::cfg_locals::MirCfgLocals;
use crate::control_flow::{ControlFlow, ControlFlowCache};
use crate::mir::{MirExpr, MirExprKind};

/// Identifier of a basic block within a [`MirCfgBody`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BlockId(pub usize);

impl fmt::Display for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bb{}", self.0)
    }
}

/// Identifier of a compiler-generated temporary register within a [`MirCfgBody`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TempId(pub usize);

impl fmt::Display for TempId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "_t{}", self.0)
    }
}

/// Metadata for a temporary value allocated during CFG lowering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirTempInfo {
    pub id: TempId,
    pub ty: Ty,
    #[serde(default)]
    pub stack_promoted: bool,
}

/// Storage location in CFG MIR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirPlace {
    Local {
        id: LocalId,
        name: String,
    },
    Temp(TempId),
    Field {
        base: Box<MirPlace>,
        field: String,
    },
    Index {
        base: Box<MirPlace>,
        index: Box<MirOperand>,
        /// Reads are checked before loading. (0, 0) denotes a synthetic projection.
        #[serde(default)]
        site: (u32, u32),
    },
    ReturnSlot,
}

impl fmt::Display for MirPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MirPlace::Local { name, .. } => write!(f, "{name}"),
            MirPlace::Temp(t) => write!(f, "{t}"),
            MirPlace::Field { base, field } => write!(f, "{base}.{field}"),
            MirPlace::Index { base, index, .. } => write!(f, "{base}[{index}]"),
            MirPlace::ReturnSlot => write!(f, "_ret"),
        }
    }
}

/// Pure operand consumed by a CFG MIR instruction or terminator.
/// Float literals use `ConstFloat` for `f64` and `ConstFloat32` for `f32`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirOperand {
    Place(MirPlace),
    ConstInt(String),
    ConstU64(String),
    ConstFloat(String),
    ConstFloat32(String),
    ConstStr(String),
    ConstBool(bool),
    ConstNone,
    ConstUnit,
    ConstRef { name: String, decl_span: ByteSpan },
    FnRef { id: FnId, name: String },
    EnumVariant { enum_id: EnumId, name: String },
}

/// Returns true only when literal clamp bounds prove the runtime precondition.
/// Unknown operands deliberately keep the dynamic check in every backend.
pub fn clamp_bounds_are_proven_valid(ty: &Ty, lo: &MirOperand, hi: &MirOperand) -> bool {
    match ty {
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 => {
            let (MirOperand::ConstInt(lo), MirOperand::ConstInt(hi)) = (lo, hi) else {
                return false;
            };
            matches!((lo.parse::<i64>(), hi.parse::<i64>()), (Ok(lo), Ok(hi)) if lo <= hi)
        }
        Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 => {
            let parse = |value: &MirOperand| match value {
                MirOperand::ConstInt(raw) | MirOperand::ConstU64(raw) => {
                    raw.replace('_', "").parse::<u64>().ok()
                }
                _ => None,
            };
            matches!((parse(lo), parse(hi)), (Some(lo), Some(hi)) if lo <= hi)
        }
        Ty::F32 => {
            let parse = |value: &MirOperand| match value {
                MirOperand::ConstFloat(raw) | MirOperand::ConstFloat32(raw) => {
                    raw.parse::<f32>().ok()
                }
                _ => None,
            };
            matches!((parse(lo), parse(hi)), (Some(lo), Some(hi)) if !lo.is_nan() && !hi.is_nan() && lo <= hi)
        }
        Ty::F64 => {
            let parse = |value: &MirOperand| match value {
                MirOperand::ConstFloat(raw) | MirOperand::ConstFloat32(raw) => {
                    raw.parse::<f64>().ok()
                }
                _ => None,
            };
            matches!((parse(lo), parse(hi)), (Some(lo), Some(hi)) if !lo.is_nan() && !hi.is_nan() && lo <= hi)
        }
        _ => false,
    }
}

impl fmt::Display for MirOperand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MirOperand::Place(p) => write!(f, "{p}"),
            MirOperand::ConstInt(v)
            | MirOperand::ConstU64(v)
            | MirOperand::ConstFloat(v)
            | MirOperand::ConstFloat32(v) => {
                write!(f, "{v}")
            }
            MirOperand::ConstStr(s) => write!(f, "{s:?}"),
            MirOperand::ConstBool(b) => write!(f, "{b}"),
            MirOperand::ConstNone => write!(f, "none"),
            MirOperand::ConstUnit => write!(f, "()"),
            MirOperand::ConstRef { name, .. } => write!(f, "const({name})"),
            MirOperand::FnRef { name, .. } => write!(f, "fn({name})"),
            MirOperand::EnumVariant { name, .. } => write!(f, "{name}"),
        }
    }
}

/// Call argument in CFG MIR, preserving MVS `mut` passing semantics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirCfgArg {
    pub operand: MirOperand,
    pub pass_by_mut: bool,
}

impl fmt::Display for MirCfgArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.pass_by_mut {
            write!(f, "mut {}", self.operand)
        } else {
            write!(f, "{}", self.operand)
        }
    }
}

/// Right-hand-side computation producing a value in CFG MIR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirRvalue {
    Use(MirOperand),
    NumericConvert {
        target: Ty,
        operand: MirOperand,
    },
    Unary {
        op: UnaryOp,
        operand: MirOperand,
    },
    Binary {
        op: BinaryOp,
        left: MirOperand,
        right: MirOperand,
    },
    Shift {
        op: BinaryOp,
        left: MirOperand,
        right: MirOperand,
        left_ty: Ty,
        right_ty: Ty,
    },
    FloatUnary {
        op: FloatUnaryOp,
        operand: MirOperand,
    },
    FloatMinMax {
        is_max: bool,
        left: MirOperand,
        right: MirOperand,
    },
    Call {
        callee: String,
        args: Vec<MirCfgArg>,
    },
    StructInit {
        struct_id: Option<StructId>,
        type_name: String,
        fields: Vec<(String, MirOperand)>,
    },
    /// Non-escaping struct promoted to the stack frame by Escape Analysis (0 heap alloc, 0 RC).
    StackStructInit {
        struct_id: Option<StructId>,
        type_name: String,
        fields: Vec<(String, MirOperand)>,
    },
    ListInit(Vec<MirOperand>),
    /// Non-escaping small list promoted to the stack frame by Escape Analysis (0 heap alloc, 0 RC).
    StackListInit(Vec<MirOperand>),
    TupleInit(Vec<MirOperand>),
    MapInit(Vec<(MirOperand, MirOperand)>),
    StringInterp {
        parts: Vec<MirOperand>,
        /// Native emitters without format-spec support must keep using tree MIR.
        has_format_spec: bool,
    },
    Lambda {
        params: Vec<String>,
    },
    UnwrapTry(MirOperand),
    PropagateTry(MirOperand),
    /// Discriminant of a non-null tagged box (`Result`: `Ok` 0 / `Err` 1; enum: variant index).
    VariantTag(MirOperand),
    /// Payload `index` of a non-null tagged box known to hold variant `variant`, numbered like
    /// the variants of its release plan (`Some`: 1, `Ok`: 0, `Err`: 1, enum: variant index).
    /// The variant decides the payload's offset. The result borrows from the box; Perceus duplicates it into an RC-managed destination.
    VariantField {
        operand: MirOperand,
        variant: usize,
        index: usize,
    },
    IterNext(MirOperand),
    AsyncSpawn(String),
    /// Perceus FBIP `drop_reuse(old)` returning a live reuse token (`!= 0`) if `rc == 1 && !pinned`.
    DropReuse {
        place: MirPlace,
        type_name: String,
    },
    /// Perceus FBIP `alloc_at(token, T)`:
    /// - `token: Some(tok)`: In-place Fast Path (`rc == 1`, 0 `malloc`/`free`, skips `preserved_fields`).
    /// - `token: None`: Copy-on-Write Slow Path (`rc > 1` or pinned, allocates fresh `T`).
    AllocAt {
        token: Option<MirOperand>,
        struct_id: Option<StructId>,
        type_name: String,
        fields: Vec<(String, MirOperand)>,
        preserved_fields: Vec<String>,
    },
    /// Concatenates strings, consuming the left reference and borrowing the right.
    StrAppendOwned {
        left: MirOperand,
        right: MirOperand,
    },
}

impl fmt::Display for MirRvalue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MirRvalue::Use(op) => write!(f, "{op}"),
            MirRvalue::NumericConvert { target, operand } => {
                write!(f, "numeric_convert<{target}>({operand})")
            }
            MirRvalue::Unary { op, operand } => write!(f, "{op:?}({operand})"),
            MirRvalue::Binary { op, left, right } => {
                write!(f, "{} {} {}", left, fmt_binop(*op), right)
            }
            MirRvalue::Shift {
                op, left, right, ..
            } => {
                write!(f, "{} {} {}", left, fmt_binop(*op), right)
            }
            MirRvalue::FloatUnary { op, operand } => write!(f, "float_{}({operand})", op.name()),
            MirRvalue::FloatMinMax {
                is_max,
                left,
                right,
            } => write!(
                f,
                "float_{}({left}, {right})",
                if *is_max { "max" } else { "min" }
            ),
            MirRvalue::StrAppendOwned { left, right } => {
                write!(f, "str_append_owned({left}, {right})")
            }
            MirRvalue::Call { callee, args } => {
                write!(f, "{callee}(")?;
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{a}")?;
                }
                write!(f, ")")
            }
            MirRvalue::StructInit {
                type_name, fields, ..
            } => {
                write!(f, "{type_name} {{ ")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, " }}")
            }
            MirRvalue::StackStructInit {
                type_name, fields, ..
            } => {
                write!(f, "stack {type_name} {{ ")?;
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, " }}")
            }
            MirRvalue::ListInit(elems) => {
                write!(f, "[")?;
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{e}")?;
                }
                write!(f, "]")
            }
            MirRvalue::StackListInit(elems) => {
                write!(f, "stack [")?;
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{e}")?;
                }
                write!(f, "]")
            }
            MirRvalue::TupleInit(elems) => {
                write!(f, "(")?;
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{e}")?;
                }
                write!(f, ")")
            }
            MirRvalue::MapInit(entries) => {
                write!(f, "{{")?;
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                write!(f, "}}")
            }
            MirRvalue::StringInterp { parts, .. } => {
                write!(f, "interp(")?;
                for (i, p) in parts.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ")")
            }
            MirRvalue::Lambda { params } => write!(f, "lambda(|{}| ...)", params.join(", ")),
            MirRvalue::UnwrapTry(op) => write!(f, "unwrap_try({op})"),
            MirRvalue::VariantTag(op) => write!(f, "variant_tag({op})"),
            MirRvalue::VariantField {
                operand,
                variant,
                index,
            } => {
                write!(f, "variant_field({operand}, {variant}, {index})")
            }
            MirRvalue::PropagateTry(op) => write!(f, "propagate_try({op})"),
            MirRvalue::IterNext(op) => write!(f, "iter_next({op})"),
            MirRvalue::AsyncSpawn(desc) => write!(f, "async({desc})"),
            MirRvalue::DropReuse { place, .. } => write!(f, "drop_reuse({place})"),
            MirRvalue::AllocAt {
                token,
                type_name,
                fields,
                preserved_fields,
                ..
            } => {
                match token {
                    Some(tok) => write!(f, "alloc_at({tok}, {type_name} {{ ")?,
                    None => write!(f, "alloc_at(cow, {type_name} {{ ")?,
                }
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {v}")?;
                }
                if !preserved_fields.is_empty() {
                    if !fields.is_empty() {
                        write!(f, " ")?;
                    }
                    write!(f, "/* preserved: {} */", preserved_fields.join(", "))?;
                }
                write!(f, " }})")
            }
        }
    }
}

/// Kind of runtime contract / invariant check embedded in CFG MIR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContractCheckKind {
    Requires,
    Ensures,
    Invariant {
        struct_name: String,
        phase: InvariantPhase,
    },
    Assert,
}

/// Program point where a struct `invariant` is verified.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvariantPhase {
    /// After a record is built.
    Construct,
    /// At the start of a function that the host of a WASM component calls.
    Entry,
    /// After an assignment, a `mut` argument or a mutating method changed a part of a record.
    FieldAssign,
}

impl fmt::Display for InvariantPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvariantPhase::Construct => write!(f, "construct"),
            InvariantPhase::Entry => write!(f, "entry"),
            InvariantPhase::FieldAssign => write!(f, "field_assign"),
        }
    }
}

/// A single straight-line instruction inside a [`BasicBlock`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirInst {
    StorageLive {
        local: LocalId,
        name: String,
    },
    StorageDead {
        local: LocalId,
        name: String,
    },
    Assign {
        place: MirPlace,
        rvalue: MirRvalue,
        span: ByteSpan,
    },
    CompoundAssign {
        place: MirPlace,
        op: AssignOp,
        operand: MirOperand,
        place_ty: Ty,
        operand_ty: Ty,
        span: ByteSpan,
    },
    /// Moves one element word between the compiler-owned merge-sort work lists without
    /// changing its reference count. Generated only by `sort_by` lowering.
    ListMove {
        dst: MirPlace,
        dst_index: MirOperand,
        src: MirPlace,
        src_index: MirOperand,
        /// Source location of the `sort_by` call used if either index is out of bounds.
        #[serde(default)]
        site: (u32, u32),
        /// Whether both indices are proven to be inside their lists (`merge_bounds.rs`). Code
        /// generation checks them otherwise.
        #[serde(default)]
        in_bounds: bool,
        span: ByteSpan,
    },
    ContractCheck {
        kind: ContractCheckKind,
        condition: String,
        target: Option<String>,
        /// The lowered condition, and the literal message of an `assert`, if any. A `requires`
        /// of a built-in function is checked at the call, and `target` names the function.
        #[serde(default)]
        operand: Option<MirOperand>,
        #[serde(default)]
        message: Option<String>,
        /// For an `invariant`, the expression that builds the record or names the changed part.
        #[serde(default)]
        site: Option<ByteSpan>,
        span: ByteSpan,
    },
    /// Marks execution of a registered `defer` cleanup entry (emitted in LIFO order).
    DeferCleanup {
        scope_depth: usize,
        defer_index: usize,
        summary: String,
        span: ByteSpan,
    },
    Eval {
        rvalue: MirRvalue,
        span: ByteSpan,
    },
    /// Perceus reference-count increment (`dup`) inserted on shared/escaping RC values.
    Dup {
        place: MirPlace,
        ty: Ty,
    },
    /// Perceus exact-liveness reference-count decrement/free (`drop`) inserted right after last use.
    Drop {
        place: MirPlace,
        ty: Ty,
    },
    /// MVS copy-on-write before an in-place update (`uniqueness.rs`): if the record, tuple or
    /// list in `place` is shared, `place` takes a copy of its own (holding a reference to each
    /// child) and releases the shared object. A unique object is left as it is.
    MakeUnique {
        place: MirPlace,
        ty: Ty,
    },
    /// Thread-boundary atomic RC promotion (`kind = 00 -> 01`, RFC-0001 §4.2) inserted right
    /// before `task.scope` / `s.spawn` / `task.timeout` for captured RC-managed object trees.
    PromoteAtomic {
        place: MirPlace,
        ty: Ty,
        promote_fn: String,
    },
    /// RFC-0004 pinning rule 1: sets `flags.pinned = 1` (nested pin count + 1) on a heap
    /// buffer right before it is handed to a foreign (`c:` / `py:`) call.
    FfiPin {
        place: MirPlace,
        ty: Ty,
        callee: String,
    },
    /// Releases the scope pin taken by the matching [`MirInst::FfiPin`] right after the foreign
    /// call returns. Perceus treats it as a use, so `drop` / `drop_reuse` of the pinned buffer
    /// is always scheduled *after* the foreign call boundary.
    FfiUnpin {
        place: MirPlace,
        ty: Ty,
        callee: String,
    },
}

impl MirInst {
    /// Whether the current poll returns and resumes after this instruction. Awaiting a
    /// callee polls it to completion on the calling thread.
    pub(crate) fn is_suspension_point(&self) -> bool {
        matches!(
            self,
            Self::Eval { rvalue: MirRvalue::Call { callee, .. }, .. } if callee == "task.sleep_ms"
        )
    }
}

impl fmt::Display for MirInst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MirInst::StorageLive { name, .. } => write!(f, "StorageLive({name})"),
            MirInst::StorageDead { name, .. } => write!(f, "StorageDead({name})"),
            MirInst::Assign { place, rvalue, .. } => write!(f, "{place} = {rvalue}"),
            MirInst::CompoundAssign {
                place, op, operand, ..
            } => write!(f, "{place} {} {operand}", fmt_assignop(*op)),
            MirInst::ListMove {
                dst,
                dst_index,
                src,
                src_index,
                in_bounds,
                ..
            } => {
                write!(f, "list_move({dst}[{dst_index}], {src}[{src_index}])")?;
                if *in_bounds {
                    write!(f, " in bounds")?;
                }
                Ok(())
            }
            MirInst::ContractCheck {
                kind,
                condition,
                target,
                ..
            } => match kind {
                ContractCheckKind::Requires => match target {
                    Some(callee) => write!(f, "check_requires[{callee}]({condition})"),
                    None => write!(f, "check_requires({condition})"),
                },
                ContractCheckKind::Ensures => write!(f, "check_ensures({condition})"),
                ContractCheckKind::Invariant { struct_name, phase } => {
                    write!(f, "check_invariant[{struct_name}@{phase}]({condition})")
                }
                ContractCheckKind::Assert => write!(f, "assert({condition})"),
            },
            MirInst::DeferCleanup {
                scope_depth,
                defer_index,
                summary,
                ..
            } => write!(
                f,
                "defer_run[scope={scope_depth}, #{defer_index}]: {summary}"
            ),
            MirInst::Eval { rvalue, .. } => write!(f, "eval {rvalue}"),
            MirInst::Dup { place, .. } => write!(f, "dup({place})"),
            MirInst::Drop { place, .. } => write!(f, "drop({place})"),
            MirInst::MakeUnique { place, .. } => write!(f, "make_unique({place})"),
            MirInst::PromoteAtomic {
                place, promote_fn, ..
            } => write!(f, "promote_atomic({place}, {promote_fn})"),
            MirInst::FfiPin { place, callee, .. } => write!(f, "ffi_pin({place}) // for {callee}"),
            MirInst::FfiUnpin { place, callee, .. } => {
                write!(f, "ffi_unpin({place}) // after {callee}")
            }
        }
    }
}

/// Control-flow terminator at the end of a [`BasicBlock`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirTerminator {
    Goto {
        target: BlockId,
    },
    SwitchBool {
        cond: MirOperand,
        then_bb: BlockId,
        else_bb: BlockId,
    },
    /// Branches on a `?` (`Result<T, E>` or `Option<T>`) propagation site.
    SwitchTry {
        scrutinee: MirOperand,
        ok_bb: BlockId,
        err_bb: BlockId,
    },
    /// Branches on a Perceus FBIP reuse token (`fast`: in-place reuse when `rc == 1`, `cow`: slow path).
    SwitchReuse {
        token: MirOperand,
        reuse_bb: BlockId,
        cow_bb: BlockId,
    },
    SwitchMatch {
        scrutinee: MirOperand,
        arms: Vec<(String, BlockId)>,
        otherwise: Option<BlockId>,
    },
    Return {
        value: Option<MirOperand>,
    },
    Unreachable,
}

impl MirTerminator {
    /// Returns all outgoing successor [`BlockId`]s referenced by this terminator.
    pub fn successors(&self) -> impl Iterator<Item = BlockId> + '_ {
        let (fixed, arms, otherwise) = match self {
            MirTerminator::Goto { target } => ([Some(*target), None], &[][..], None),
            MirTerminator::SwitchBool {
                then_bb, else_bb, ..
            } => ([Some(*then_bb), Some(*else_bb)], &[][..], None),
            MirTerminator::SwitchTry { ok_bb, err_bb, .. } => {
                ([Some(*ok_bb), Some(*err_bb)], &[][..], None)
            }
            MirTerminator::SwitchReuse {
                reuse_bb, cow_bb, ..
            } => ([Some(*reuse_bb), Some(*cow_bb)], &[][..], None),
            MirTerminator::SwitchMatch {
                arms, otherwise, ..
            } => ([None, None], &arms[..], *otherwise),
            MirTerminator::Return { .. } | MirTerminator::Unreachable => {
                ([None, None], &[][..], None)
            }
        };
        fixed
            .into_iter()
            .flatten()
            .chain(arms.iter().map(|(_, target)| *target))
            .chain(otherwise)
    }
}

impl fmt::Display for MirTerminator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MirTerminator::Goto { target } => write!(f, "goto -> {target}"),
            MirTerminator::SwitchBool {
                cond,
                then_bb,
                else_bb,
            } => write!(
                f,
                "switch_bool({cond}) -> [true: {then_bb}, false: {else_bb}]"
            ),
            MirTerminator::SwitchTry {
                scrutinee,
                ok_bb,
                err_bb,
            } => write!(f, "switch_try({scrutinee}) -> [ok: {ok_bb}, err: {err_bb}]"),
            MirTerminator::SwitchReuse {
                token,
                reuse_bb,
                cow_bb,
            } => write!(
                f,
                "switch_reuse({token}) -> [fast: {reuse_bb}, cow: {cow_bb}]"
            ),
            MirTerminator::SwitchMatch {
                scrutinee,
                arms,
                otherwise,
            } => {
                write!(f, "switch_match({scrutinee}) -> [")?;
                for (i, (pat, bb)) in arms.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{pat}: {bb}")?;
                }
                if let Some(bb) = otherwise {
                    if !arms.is_empty() {
                        write!(f, ", ")?;
                    }
                    write!(f, "_: {bb}")?;
                }
                write!(f, "]")
            }
            MirTerminator::Return { value: Some(v) } => write!(f, "return {v}"),
            MirTerminator::Return { value: None } => write!(f, "return"),
            MirTerminator::Unreachable => write!(f, "unreachable"),
        }
    }
}

/// A single basic block in a [`MirCfgBody`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasicBlock {
    pub id: BlockId,
    pub label: String,
    pub insts: Vec<MirInst>,
    pub terminator: MirTerminator,
}

/// Ownership calling convention inferred by Perceus Borrowing Inference (Week 18).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParamOwnership {
    /// Read-only parameter borrowed across the call boundary (0 RC ops at call site).
    #[default]
    Borrowed,
    /// Ownership transferred to the callee (callee is responsible for consuming/dropping).
    Owned,
    /// MVS exclusive mutable reference (`mut` parameter).
    MutRef,
}

/// Summary of Perceus RC instructions, FBIP reuse sites, and parameter ownership in a [`MirCfgBody`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RcStats {
    pub dup_count: usize,
    pub drop_count: usize,
    pub reuse_sites: usize,
    pub elided_rc_pairs: usize,
    pub stack_promotions: usize,
    pub promote_atomic_count: usize,
    /// RFC-0004 rule 1 scope pins (`ffi_pin`) inserted around foreign calls (Week 41).
    pub ffi_pin_count: usize,
    pub borrowed_params: usize,
    pub owned_params: usize,
    pub mut_params: usize,
}

impl RcStats {
    pub fn total_rc_ops(&self) -> usize {
        self.dup_count + self.drop_count
    }
}

/// A callee as the source spells it, for messages: `b#2.items.push` is `b.items.push`, and the
/// trait method `.lib--Named-label` is `.label`.
pub fn source_callee(callee: &str) -> String {
    if let Some(method) = callee.strip_prefix('.') {
        return format!(".{}", crate::source_method_name(method));
    }
    let mut parts = callee.split('#');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    out
}

/// Local variable metadata carried on a [`MirCfgBody`] for liveness and Perceus analysis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirCfgLocal {
    pub id: LocalId,
    /// Identifies one binding of the body: the source name, or `name#id` for a binding whose
    /// source name is taken (see [`source_callee`] for the way back).
    pub name: String,
    pub ty: Ty,
    pub is_mut: bool,
    pub is_param: bool,
    #[serde(default)]
    pub stack_promoted: bool,
    /// Holds a borrow, like a default parameter, and owns no reference. Perceus inserts
    /// no `dup`/`drop` for the binding and duplicates it only at an owning sink.
    #[serde(default)]
    pub borrowed: bool,
    /// Argument binding created by the MIR inliner and eligible for borrow inference.
    #[serde(default)]
    pub inline_arg: bool,
}

/// Parameter metadata for a [`MirCfgBody`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirCfgParam {
    pub local: LocalId,
    pub name: String,
    pub ty: Ty,
    pub is_mut: bool,
    #[serde(default)]
    pub ownership: ParamOwnership,
}

/// Complete CFG MIR body for one function, method, or inline `test`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirCfgBody {
    pub name: String,
    pub params: Vec<MirCfgParam>,
    #[serde(default)]
    pub locals: MirCfgLocals,
    pub return_type: Ty,
    pub temps: Vec<MirTempInfo>,
    pub blocks: Vec<BasicBlock>,
    #[serde(default)]
    pub elided_rc_pairs: usize,
    /// Read through [`MirCfgBody::control_flow`].
    #[serde(skip)]
    pub control_flow: ControlFlowCache,
    #[serde(skip)]
    pub source: BodySource,
}

/// The source file that the spans of a body index, for the positions in trap messages. The
/// bodies of one component can come from several modules.
///
/// It is no part of the body's value: it takes no part in equality and is not serialized. A
/// body without it reports no positions.
#[derive(Clone, Default)]
pub struct BodySource(Option<Arc<SourceFile>>);

impl BodySource {
    pub fn new(source: Arc<SourceFile>) -> Self {
        Self(Some(source))
    }

    /// The source file name, if this body carries a source.
    pub fn file_name(&self) -> Option<&str> {
        self.0.as_ref().map(|source| source.name())
    }

    /// The 1-based line and column where `span` starts, or `(0, 0)` when they are not known.
    pub fn site(&self, span: ByteSpan) -> (u32, u32) {
        self.0.as_ref().map_or((0, 0), |source| {
            let pos = source.line_col(span.start);
            (pos.line as u32, pos.col as u32)
        })
    }

    /// What a numeric trap of `expr`, a scalar expression that stays a tree in a `std.par`
    /// kernel, points at: the shift operator, the divisor, or else the expression. The
    /// instructions of a body have the same spans.
    pub fn numeric_trap_span(&self, expr: &MirExpr) -> ByteSpan {
        let MirExprKind::Binary {
            op, left, right, ..
        } = &expr.kind
        else {
            return expr.span;
        };
        let operator = match op {
            BinaryOp::Div | BinaryOp::Mod => return right.span,
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            _ => return expr.span,
        };
        self.0
            .as_ref()
            .and_then(|source| source.operator_span(left.span, right.span, operator))
            .unwrap_or(expr.span)
    }
}

impl PartialEq for BodySource {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for BodySource {}

impl std::fmt::Debug for BodySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.0.as_ref().map(|source| source.name());
        f.debug_tuple("BodySource").field(&name).finish()
    }
}

impl MirCfgBody {
    /// The binding or temporary that a callee spells as `name`: a local by its CFG name, or a
    /// temporary as `_tN`.
    pub fn named_place(&self, name: &str) -> Option<MirPlace> {
        if let Some(local) = self.locals.by_name(name) {
            return Some(MirPlace::Local {
                id: local.id,
                name: local.name.clone(),
            });
        }
        let id: usize = name.strip_prefix("_t")?.parse().ok()?;
        self.temps.get(id)?;
        let place = MirPlace::Temp(TempId(id));
        // Rejects other spellings of the number, such as `_t01`.
        (place.to_string() == name).then_some(place)
    }

    /// The edges between the blocks and the analyses that depend on them alone. Computed again
    /// only when the edges changed since the last request.
    pub fn control_flow(&self) -> Arc<ControlFlow> {
        self.control_flow.get(self.blocks.len(), || {
            self.blocks
                .iter()
                .enumerate()
                .flat_map(|(block, bb)| bb.terminator.successors().map(move |succ| (block, succ.0)))
        })
    }

    /// Verifies structural CFG well-formedness (valid entry block and successor IDs).
    pub fn verify(&self) -> Result<(), String> {
        if self.blocks.is_empty() {
            return Err(format!("CFG '{}' has no basic blocks", self.name));
        }
        let n = self.blocks.len();
        for (idx, bb) in self.blocks.iter().enumerate() {
            if bb.id.0 != idx {
                return Err(format!(
                    "CFG '{}' block index mismatch: expected bb{idx}, found {}",
                    self.name, bb.id
                ));
            }
            for succ in bb.terminator.successors() {
                if succ.0 >= n {
                    return Err(format!(
                        "CFG '{}' block {} jumps to out-of-range block {}",
                        self.name, bb.id, succ
                    ));
                }
            }
            for inst in &bb.insts {
                if let MirInst::ListMove {
                    dst,
                    dst_index,
                    src,
                    src_index,
                    ..
                } = inst
                {
                    let place_ty = |place: &MirPlace| match place {
                        MirPlace::Local { id, .. } => {
                            self.locals.by_id(*id).map(|local| &local.ty).or_else(|| {
                                self.params
                                    .iter()
                                    .find(|param| param.local == *id)
                                    .map(|param| &param.ty)
                            })
                        }
                        MirPlace::Temp(id) => self.temps.get(id.0).map(|temp| &temp.ty),
                        _ => None,
                    };
                    let index_is_i64 = |op: &MirOperand| match op {
                        MirOperand::Place(MirPlace::Local { id, .. }) => {
                            self.locals.by_id(*id).map(|local| &local.ty).or_else(|| {
                                self.params
                                    .iter()
                                    .find(|param| param.local == *id)
                                    .map(|param| &param.ty)
                            }) == Some(&Ty::I64)
                        }
                        MirOperand::Place(MirPlace::Temp(id)) => {
                            self.temps.get(id.0).is_some_and(|temp| temp.ty == Ty::I64)
                        }
                        MirOperand::ConstInt(_) => true,
                        _ => false,
                    };
                    let dst_ty = place_ty(dst);
                    let src_ty = place_ty(src);
                    if !matches!((dst_ty, src_ty), (Some(Ty::List(a)), Some(Ty::List(b))) if a == b && crate::needs_rc(a))
                        || !index_is_i64(dst_index)
                        || !index_is_i64(src_index)
                    {
                        return Err(format!(
                            "CFG '{}' has an invalid list_move in {bbid}",
                            self.name,
                            bbid = bb.id
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Counts Perceus RC operations (`dup`/`drop`), FBIP reuse sites, elided RC pairs,
    /// and parameter ownership modes in this CFG.
    pub fn rc_stats(&self) -> RcStats {
        let mut stats = RcStats {
            elided_rc_pairs: self.elided_rc_pairs,
            ..RcStats::default()
        };
        for p in &self.params {
            match p.ownership {
                ParamOwnership::Borrowed => stats.borrowed_params += 1,
                ParamOwnership::Owned => stats.owned_params += 1,
                ParamOwnership::MutRef => stats.mut_params += 1,
            }
        }
        for bb in &self.blocks {
            for inst in &bb.insts {
                match inst {
                    MirInst::Dup { .. } => stats.dup_count += 1,
                    MirInst::Drop { .. } => stats.drop_count += 1,
                    MirInst::PromoteAtomic { .. } => stats.promote_atomic_count += 1,
                    MirInst::FfiPin { .. } => stats.ffi_pin_count += 1,
                    MirInst::Assign {
                        rvalue: MirRvalue::DropReuse { .. },
                        ..
                    } => stats.reuse_sites += 1,
                    MirInst::Assign {
                        rvalue: MirRvalue::StackStructInit { .. } | MirRvalue::StackListInit(_),
                        ..
                    } => stats.stack_promotions += 1,
                    _ => {}
                }
            }
        }
        stats
    }

    /// Formats this CFG body into a deterministic textual MIR dump for snapshot testing.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let _ = write!(out, "fn {}(", self.name);
        for (i, p) in self.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            match p.ownership {
                ParamOwnership::MutRef => {
                    let _ = write!(out, "{}: mut {}", p.name, p.ty);
                }
                ParamOwnership::Owned => {
                    let _ = write!(out, "{}: owned {}", p.name, p.ty);
                }
                ParamOwnership::Borrowed => {
                    let _ = write!(out, "{}: {}", p.name, p.ty);
                }
            }
        }
        let _ = writeln!(out, ") -> {} {{", self.return_type);
        for bb in &self.blocks {
            let _ = writeln!(out, "  {} ({}):", bb.id, bb.label);
            for inst in &bb.insts {
                let _ = writeln!(out, "    {inst}");
            }
            let _ = writeln!(out, "    {}", bb.terminator);
        }
        out.push('}');
        out
    }
}

fn fmt_binop(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitXor => "^",
        BinaryOp::BitOr => "|",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Ge => ">=",
        BinaryOp::And => "and",
        BinaryOp::Or => "or",
        BinaryOp::Coalesce => "??",
    }
}

fn fmt_assignop(op: AssignOp) -> &'static str {
    match op {
        AssignOp::Assign => "=",
        AssignOp::AddAssign => "+=",
        AssignOp::SubAssign => "-=",
        AssignOp::MulAssign => "*=",
        AssignOp::DivAssign => "/=",
        AssignOp::ModAssign => "%=",
        AssignOp::BitAndAssign => "&=",
        AssignOp::BitXorAssign => "^=",
        AssignOp::BitOrAssign => "|=",
        AssignOp::ShlAssign => "<<=",
        AssignOp::ShrAssign => ">>=",
    }
}

impl MirPlace {
    /// Calls `f` on this place and on every place inside it: its bases and its indices.
    pub fn for_each_place(&self, f: &mut dyn FnMut(&MirPlace)) {
        f(self);
        match self {
            MirPlace::Field { base, .. } => base.for_each_place(f),
            MirPlace::Index { base, index, .. } => {
                base.for_each_place(f);
                index.for_each_place(f);
            }
            MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => {}
        }
    }
}

impl MirOperand {
    /// Calls `f` on every place this operand reads.
    pub fn for_each_place(&self, f: &mut dyn FnMut(&MirPlace)) {
        if let MirOperand::Place(place) = self {
            place.for_each_place(f);
        }
    }
}

impl MirRvalue {
    /// Calls `f` on every place an operand of this rvalue reads. A callee can also spell a
    /// place in its name (`xs[_t0].len`), which [`MirCfgBody::named_place`] resolves.
    pub fn for_each_read_place(&self, f: &mut dyn FnMut(&MirPlace)) {
        match self {
            MirRvalue::Use(op)
            | MirRvalue::Unary { operand: op, .. }
            | MirRvalue::NumericConvert { operand: op, .. }
            | MirRvalue::FloatUnary { operand: op, .. }
            | MirRvalue::UnwrapTry(op)
            | MirRvalue::PropagateTry(op)
            | MirRvalue::VariantTag(op)
            | MirRvalue::VariantField { operand: op, .. }
            | MirRvalue::IterNext(op) => op.for_each_place(f),
            MirRvalue::Binary { left, right, .. }
            | MirRvalue::FloatMinMax { left, right, .. }
            | MirRvalue::Shift { left, right, .. }
            | MirRvalue::StrAppendOwned { left, right } => {
                left.for_each_place(f);
                right.for_each_place(f);
            }
            MirRvalue::Call { args, .. } => {
                args.iter().for_each(|arg| arg.operand.for_each_place(f));
            }
            MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
                fields.iter().for_each(|(_, op)| op.for_each_place(f));
            }
            MirRvalue::AllocAt { token, fields, .. } => {
                token.iter().for_each(|op| op.for_each_place(f));
                fields.iter().for_each(|(_, op)| op.for_each_place(f));
            }
            MirRvalue::ListInit(ops)
            | MirRvalue::StackListInit(ops)
            | MirRvalue::TupleInit(ops)
            | MirRvalue::StringInterp { parts: ops, .. } => {
                ops.iter().for_each(|op| op.for_each_place(f));
            }
            MirRvalue::MapInit(entries) => entries.iter().for_each(|(key, value)| {
                key.for_each_place(f);
                value.for_each_place(f);
            }),
            MirRvalue::DropReuse { place, .. } => place.for_each_place(f),
            MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) => {}
        }
    }
}

impl MirInst {
    /// Calls `f` on every place this instruction reads. The binding or temporary that an
    /// `Assign` replaces as a whole is not read; the base of an assigned field or element is.
    /// See [`MirRvalue::for_each_read_place`] for the places a callee spells.
    pub fn for_each_read_place(&self, f: &mut dyn FnMut(&MirPlace)) {
        match self {
            MirInst::Assign { place, rvalue, .. } => {
                if matches!(place, MirPlace::Field { .. } | MirPlace::Index { .. }) {
                    place.for_each_place(f);
                }
                rvalue.for_each_read_place(f);
            }
            MirInst::CompoundAssign { place, operand, .. } => {
                place.for_each_place(f);
                operand.for_each_place(f);
            }
            MirInst::ListMove {
                dst,
                dst_index,
                src,
                src_index,
                ..
            } => {
                dst.for_each_place(f);
                dst_index.for_each_place(f);
                src.for_each_place(f);
                src_index.for_each_place(f);
            }
            MirInst::ContractCheck { operand, .. } => {
                operand.iter().for_each(|op| op.for_each_place(f));
            }
            MirInst::Eval { rvalue, .. } => rvalue.for_each_read_place(f),
            MirInst::Dup { place, .. }
            | MirInst::Drop { place, .. }
            | MirInst::MakeUnique { place, .. }
            | MirInst::PromoteAtomic { place, .. }
            | MirInst::FfiPin { place, .. }
            | MirInst::FfiUnpin { place, .. } => place.for_each_place(f),
            MirInst::StorageLive { .. }
            | MirInst::StorageDead { .. }
            | MirInst::DeferCleanup { .. } => {}
        }
    }
}

impl MirTerminator {
    /// Calls `f` on every place this terminator reads.
    pub fn for_each_read_place(&self, f: &mut dyn FnMut(&MirPlace)) {
        match self {
            MirTerminator::SwitchBool { cond: op, .. }
            | MirTerminator::SwitchTry { scrutinee: op, .. }
            | MirTerminator::SwitchReuse { token: op, .. }
            | MirTerminator::SwitchMatch { scrutinee: op, .. }
            | MirTerminator::Return { value: Some(op) } => op.for_each_place(f),
            MirTerminator::Goto { .. }
            | MirTerminator::Return { value: None }
            | MirTerminator::Unreachable => {}
        }
    }
}

/// Calls `f` on every operand of an instruction or terminator of `cfg`, and on the index
/// operands inside its places.
pub fn for_each_operand_mut(cfg: &mut MirCfgBody, f: &mut dyn FnMut(&mut MirOperand)) {
    fn place(p: &mut MirPlace, f: &mut dyn FnMut(&mut MirOperand)) {
        match p {
            MirPlace::Field { base, .. } => place(base, f),
            MirPlace::Index { base, index, .. } => {
                place(base, f);
                operand(index, f);
            }
            MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => {}
        }
    }
    fn operand(op: &mut MirOperand, f: &mut dyn FnMut(&mut MirOperand)) {
        f(op);
        if let MirOperand::Place(p) = op {
            place(p, f);
        }
    }
    fn rvalue(rv: &mut MirRvalue, f: &mut dyn FnMut(&mut MirOperand)) {
        match rv {
            MirRvalue::Use(op)
            | MirRvalue::Unary { operand: op, .. }
            | MirRvalue::NumericConvert { operand: op, .. }
            | MirRvalue::FloatUnary { operand: op, .. }
            | MirRvalue::UnwrapTry(op)
            | MirRvalue::PropagateTry(op)
            | MirRvalue::VariantTag(op)
            | MirRvalue::VariantField { operand: op, .. }
            | MirRvalue::IterNext(op) => f(op),
            MirRvalue::Binary { left, right, .. }
            | MirRvalue::FloatMinMax { left, right, .. }
            | MirRvalue::Shift { left, right, .. }
            | MirRvalue::StrAppendOwned { left, right } => {
                f(left);
                f(right);
            }
            MirRvalue::Call { args, .. } => args.iter_mut().for_each(|a| f(&mut a.operand)),
            MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
                fields.iter_mut().for_each(|(_, op)| f(op));
            }
            MirRvalue::AllocAt { token, fields, .. } => {
                token.iter_mut().for_each(&mut *f);
                fields.iter_mut().for_each(|(_, op)| f(op));
            }
            MirRvalue::ListInit(ops)
            | MirRvalue::StackListInit(ops)
            | MirRvalue::TupleInit(ops)
            | MirRvalue::StringInterp { parts: ops, .. } => ops.iter_mut().for_each(f),
            MirRvalue::MapInit(entries) => entries.iter_mut().for_each(|(k, v)| {
                f(k);
                f(v);
            }),
            MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) | MirRvalue::DropReuse { .. } => {}
        }
    }
    let f: &mut dyn FnMut(&mut MirOperand) = &mut |op| operand(op, f);
    for bb in &mut cfg.blocks {
        for inst in &mut bb.insts {
            match inst {
                MirInst::Assign {
                    place: p,
                    rvalue: rv,
                    ..
                } => {
                    place(p, f);
                    rvalue(rv, f);
                }
                MirInst::Eval { rvalue: rv, .. } => rvalue(rv, f),
                MirInst::CompoundAssign {
                    place: p, operand, ..
                } => {
                    place(p, f);
                    f(operand);
                }
                MirInst::ListMove {
                    dst,
                    dst_index,
                    src,
                    src_index,
                    ..
                } => {
                    place(dst, f);
                    f(dst_index);
                    place(src, f);
                    f(src_index);
                }
                MirInst::Dup { place: p, .. }
                | MirInst::Drop { place: p, .. }
                | MirInst::MakeUnique { place: p, .. }
                | MirInst::PromoteAtomic { place: p, .. }
                | MirInst::FfiPin { place: p, .. }
                | MirInst::FfiUnpin { place: p, .. } => place(p, f),
                MirInst::ContractCheck {
                    operand: Some(op), ..
                } => f(op),
                _ => {}
            }
        }
        match &mut bb.terminator {
            MirTerminator::SwitchBool { cond: op, .. }
            | MirTerminator::SwitchTry { scrutinee: op, .. }
            | MirTerminator::SwitchReuse { token: op, .. }
            | MirTerminator::SwitchMatch { scrutinee: op, .. }
            | MirTerminator::Return { value: Some(op) } => f(op),
            _ => {}
        }
    }
}
