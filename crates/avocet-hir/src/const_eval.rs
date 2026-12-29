//! Evaluation of scalar constant initializers before backend lowering.

use std::collections::{BTreeSet, HashMap};

use avocet_diag::{
    ByteSpan, Diagnostic, SourceFile, build_division_by_zero, build_integer_overflow,
    build_invalid_clamp_bounds, build_invalid_shift_count,
};
use avocet_parser::{BinaryOp, UnaryOp};

use crate::hir::FloatUnaryOp;
use crate::{HirCallee, HirConst, HirExpr, HirExprKind, HirStruct, Ty, int_literal_value};

#[derive(Clone, Debug)]
pub enum ConstVal {
    Int(i64),
    F32(f32),
    F64(f64),
    Str(String),
    /// A value of type `T?`: `none` or `Some(value)`.
    Optional(Option<Box<ConstVal>>),
}

fn const_value_text(value: &ConstVal, ty: &Ty) -> String {
    match value {
        ConstVal::Int(value) if *ty == Ty::U64 => (*value as u64).to_string(),
        ConstVal::Int(value) => value.to_string(),
        ConstVal::F32(value) => value.to_string(),
        ConstVal::F64(value) => value.to_string(),
        ConstVal::Str(value) => value.clone(),
        ConstVal::Optional(None) => "none".into(),
        ConstVal::Optional(Some(value)) => match ty {
            Ty::Optional(inner) => const_value_text(value, inner),
            _ => const_value_text(value, ty),
        },
    }
}

#[derive(Debug)]
pub enum ConstEvalError {
    Overflow {
        span: ByteSpan,
        ty: Ty,
    },
    DivisionByZero {
        span: ByteSpan,
    },
    InvalidShiftCount {
        span: ByteSpan,
        left_end: usize,
        right_start: usize,
        op: &'static str,
        left_ty: Ty,
        count_ty: Ty,
        count: i128,
    },
    InvalidClampBounds {
        span: ByteSpan,
        ty: Ty,
        lo: String,
        hi: String,
    },
    Unsupported(String),
}

impl ConstEvalError {
    pub(crate) fn arithmetic_diagnostic(&self, source: &SourceFile) -> Option<Diagnostic> {
        match self {
            Self::Overflow { span, ty } => {
                Some(build_integer_overflow(source, *span, &ty.to_string()))
            }
            Self::DivisionByZero { span } => Some(build_division_by_zero(source, *span)),
            Self::InvalidShiftCount {
                span,
                left_end,
                right_start,
                op,
                left_ty,
                count_ty,
                count,
            } => {
                let op_span = source
                    .content()
                    .get(*left_end..*right_start)
                    .and_then(|gap| {
                        gap.find(op)
                            .map(|at| ByteSpan::new(*left_end + at, *left_end + at + op.len()))
                    })
                    .unwrap_or(*span);
                Some(build_invalid_shift_count(
                    source,
                    op_span,
                    &left_ty.to_string(),
                    int_width(left_ty),
                    &count_ty.to_string(),
                    &count.to_string(),
                ))
            }
            Self::InvalidClampBounds { span, ty, lo, hi } => Some(build_invalid_clamp_bounds(
                source,
                *span,
                &ty.to_string(),
                &ty.to_string(),
                lo,
                &ty.to_string(),
                hi,
            )),
            Self::Unsupported(_) => None,
        }
    }
}

impl From<String> for ConstEvalError {
    fn from(message: String) -> Self {
        Self::Unsupported(message)
    }
}

impl std::fmt::Display for ConstEvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Overflow { ty, .. } => {
                write!(f, "E3021: integer overflow in const expression ({ty})")
            }
            Self::DivisionByZero { .. } => {
                f.write_str("E3020: integer division by zero in const expression")
            }
            Self::InvalidShiftCount {
                left_ty,
                count_ty,
                count,
                ..
            } => write!(
                f,
                "E3024: invalid shift count {count} ({count_ty}) for {left_ty} ({}-bit integer)",
                int_width(left_ty)
            ),
            Self::InvalidClampBounds { ty, lo, hi, .. } => {
                write!(f, "E3025: invalid clamp bounds for {ty}: lo={lo}, hi={hi}")
            }
            Self::Unsupported(message) => f.write_str(message),
        }
    }
}

// Evaluate source integer constants mathematically before placing them in a word.
// A two-word intermediate suffices for any representable result; checked multiplication
// also rejects a u64 product that does not fit the signed intermediate.
fn const_integer_value(value: i64, ty: &Ty) -> i128 {
    if *ty == Ty::U64 {
        i128::from(value as u64)
    } else {
        i128::from(value)
    }
}

#[allow(clippy::result_large_err)]
fn checked_const_word(value: Option<i128>, expr: &HirExpr) -> Result<i64, ConstEvalError> {
    let ty = &expr.ty;
    let (min, max) = if *ty == Ty::U64 {
        (0, i128::from(u64::MAX))
    } else if let Some((min, max)) = ty.narrow_int_range() {
        (i128::from(min), i128::from(max))
    } else {
        (i128::from(i64::MIN), i128::from(i64::MAX))
    };
    value
        .filter(|v| (min..=max).contains(v))
        .map(|v| v as i64)
        .ok_or_else(|| ConstEvalError::Overflow {
            span: expr.span,
            ty: ty.clone(),
        })
}

fn int_width(ty: &Ty) -> u32 {
    match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        Ty::I64 | Ty::U64 => 64,
        _ => 64,
    }
}

fn int_bits(value: i64, ty: &Ty) -> u64 {
    let width = int_width(ty);
    (value as u64)
        & if width == 64 {
            u64::MAX
        } else {
            (1_u64 << width) - 1
        }
}

fn from_int_bits(bits: u64, ty: &Ty) -> i64 {
    let width = int_width(ty);
    let bits = bits
        & if width == 64 {
            u64::MAX
        } else {
            (1_u64 << width) - 1
        };
    if ty.is_int() && !matches!(ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64) && width < 64 {
        ((bits << (64 - width)) as i64) >> (64 - width)
    } else {
        bits as i64
    }
}

#[allow(clippy::result_large_err)]
pub fn eval_const_expr(
    expr: &HirExpr,
    resolve: &impl Fn(&str, ByteSpan) -> Option<ConstVal>,
) -> Result<ConstVal, ConstEvalError> {
    match &expr.kind {
        HirExprKind::IntLit(raw) => Ok(ConstVal::Int(parse_int_literal(raw)?)),
        HirExprKind::FloatLit(raw) => {
            if expr.ty == Ty::F32 {
                Ok(ConstVal::F32(parse_float_literal(raw)?))
            } else {
                Ok(ConstVal::F64(parse_float_literal(raw)?))
            }
        }
        HirExprKind::BoolLit(b) => Ok(ConstVal::Int(i64::from(*b))),
        HirExprKind::StringLit(s) => Ok(ConstVal::Str(s.clone())),
        HirExprKind::NoneLit => Ok(ConstVal::Optional(None)),
        HirExprKind::Call {
            callee: HirCallee::BuiltinSome,
            args,
        } if args.len() == 1 => {
            let value = eval_const_expr(&args[0], resolve)?;
            Ok(ConstVal::Optional(Some(Box::new(value))))
        }
        HirExprKind::Binary {
            op: BinaryOp::Coalesce,
            left,
            right,
        } => match eval_const_expr(left, resolve)? {
            ConstVal::Optional(Some(value)) => Ok(*value),
            ConstVal::Optional(None) => eval_const_expr(right, resolve),
            _ => Err("'??' requires an optional constant".to_string().into()),
        },
        HirExprKind::ConstRef { name, decl_span } => resolve(name, *decl_span)
            .ok_or_else(|| format!("unknown constant '{name}' in const expression").into()),
        HirExprKind::Unary { op, operand } => {
            let v = eval_const_expr(operand, resolve)?;
            match (op, v) {
                (UnaryOp::Neg, ConstVal::Int(n)) => Ok(ConstVal::Int(checked_const_word(
                    const_integer_value(n, &operand.ty).checked_neg(),
                    expr,
                )?)),
                (UnaryOp::Neg, ConstVal::F32(f)) => Ok(ConstVal::F32(-f)),
                (UnaryOp::Neg, ConstVal::F64(f)) => Ok(ConstVal::F64(-f)),
                (UnaryOp::Not, ConstVal::Int(n)) => Ok(ConstVal::Int(i64::from(n == 0))),
                (UnaryOp::BitNot, ConstVal::Int(n)) => Ok(ConstVal::Int(from_int_bits(
                    !int_bits(n, &operand.ty),
                    &operand.ty,
                ))),
                _ => Err("unsupported unary op in const expression"
                    .to_string()
                    .into()),
            }
        }
        HirExprKind::Binary { op, left, right } => {
            let l = eval_const_expr(left, resolve)?;
            if matches!((op, &l), (BinaryOp::And, ConstVal::Int(0)))
                || matches!((op, &l), (BinaryOp::Or, ConstVal::Int(1)))
            {
                return Ok(l);
            }
            let r = eval_const_expr(right, resolve)?;
            match (l, r) {
                (ConstVal::Str(mut a), ConstVal::Str(b)) if *op == BinaryOp::Add => {
                    a.push_str(&b);
                    Ok(ConstVal::Str(a))
                }
                (ConstVal::Int(a), ConstVal::Int(b)) => {
                    let a = const_integer_value(a, &left.ty);
                    let b = const_integer_value(b, &right.ty);
                    Ok(ConstVal::Int(match op {
                        BinaryOp::Add => checked_const_word(a.checked_add(b), expr)?,
                        BinaryOp::Sub => checked_const_word(a.checked_sub(b), expr)?,
                        BinaryOp::Mul => checked_const_word(a.checked_mul(b), expr)?,
                        BinaryOp::Div | BinaryOp::Mod if b == 0 => {
                            return Err(ConstEvalError::DivisionByZero { span: expr.span });
                        }
                        BinaryOp::Div => checked_const_word(a.checked_div(b), expr)?,
                        BinaryOp::Mod => checked_const_word(a.checked_rem(b), expr)?,
                        BinaryOp::Eq => i64::from(a == b),
                        BinaryOp::Ne => i64::from(a != b),
                        BinaryOp::Lt => i64::from(a < b),
                        BinaryOp::Le => i64::from(a <= b),
                        BinaryOp::Gt => i64::from(a > b),
                        BinaryOp::Ge => i64::from(a >= b),
                        BinaryOp::BitAnd => from_int_bits(
                            int_bits(a as i64, &left.ty) & int_bits(b as i64, &left.ty),
                            &left.ty,
                        ),
                        BinaryOp::BitXor => from_int_bits(
                            int_bits(a as i64, &left.ty) ^ int_bits(b as i64, &left.ty),
                            &left.ty,
                        ),
                        BinaryOp::BitOr => from_int_bits(
                            int_bits(a as i64, &left.ty) | int_bits(b as i64, &left.ty),
                            &left.ty,
                        ),
                        BinaryOp::Shl | BinaryOp::Shr => {
                            let width = int_width(&left.ty);
                            if b < 0 || b >= i128::from(width) {
                                return Err(ConstEvalError::InvalidShiftCount {
                                    span: expr.span,
                                    left_end: left.span.end,
                                    right_start: right.span.start,
                                    op: if *op == BinaryOp::Shl { "<<" } else { ">>" },
                                    left_ty: left.ty.clone(),
                                    count_ty: right.ty.clone(),
                                    count: b,
                                });
                            }
                            let bits = int_bits(a as i64, &left.ty);
                            let shifted = if *op == BinaryOp::Shl {
                                bits.wrapping_shl(b as u32)
                            } else if matches!(left.ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64) {
                                bits >> (b as u32)
                            } else {
                                (from_int_bits(bits, &left.ty) >> (b as u32)) as u64
                            };
                            from_int_bits(shifted, &left.ty)
                        }
                        BinaryOp::And => i64::from(a != 0 && b != 0),
                        BinaryOp::Or => i64::from(a != 0 || b != 0),
                        // Evaluated above, before the right operand.
                        BinaryOp::Coalesce => {
                            return Err("'??' requires an optional constant".to_string().into());
                        }
                    }))
                }
                (ConstVal::F64(a), ConstVal::F64(b)) => Ok(match op {
                    BinaryOp::Add => ConstVal::F64(a + b),
                    BinaryOp::Sub => ConstVal::F64(a - b),
                    BinaryOp::Mul => ConstVal::F64(a * b),
                    BinaryOp::Div => ConstVal::F64(a / b),
                    BinaryOp::Eq => ConstVal::Int(i64::from(a == b)),
                    BinaryOp::Ne => ConstVal::Int(i64::from(a != b)),
                    BinaryOp::Lt => ConstVal::Int(i64::from(a < b)),
                    BinaryOp::Le => ConstVal::Int(i64::from(a <= b)),
                    BinaryOp::Gt => ConstVal::Int(i64::from(a > b)),
                    BinaryOp::Ge => ConstVal::Int(i64::from(a >= b)),
                    _ => return Err("unsupported float op in const".to_string().into()),
                }),
                (ConstVal::F32(a), ConstVal::F32(b)) => Ok(match op {
                    BinaryOp::Add => ConstVal::F32(a + b),
                    BinaryOp::Sub => ConstVal::F32(a - b),
                    BinaryOp::Mul => ConstVal::F32(a * b),
                    BinaryOp::Div => ConstVal::F32(a / b),
                    BinaryOp::Eq => ConstVal::Int(i64::from(a == b)),
                    BinaryOp::Ne => ConstVal::Int(i64::from(a != b)),
                    BinaryOp::Lt => ConstVal::Int(i64::from(a < b)),
                    BinaryOp::Le => ConstVal::Int(i64::from(a <= b)),
                    BinaryOp::Gt => ConstVal::Int(i64::from(a > b)),
                    BinaryOp::Ge => ConstVal::Int(i64::from(a >= b)),
                    _ => return Err("unsupported f32 op in const".to_string().into()),
                }),
                _ => Err("mismatched operand types in const expression"
                    .to_string()
                    .into()),
            }
        }
        HirExprKind::Call {
            callee: HirCallee::BuiltinCast(target_ty),
            args,
        } => {
            let arg = args
                .first()
                .ok_or_else(|| "cast in contract requires 1 argument".to_string())?;
            let val = eval_const_expr(arg, resolve)?;
            if *target_ty == Ty::U64 {
                let value = match val {
                    ConstVal::Int(n) => Some(const_integer_value(n, &arg.ty)),
                    ConstVal::F32(f) if (0.0..18446744073709551616.0_f32).contains(&f) => {
                        Some(i128::from(f as u64))
                    }
                    ConstVal::F64(f) if (0.0..18446744073709551616.0_f64).contains(&f) => {
                        Some(i128::from(f as u64))
                    }
                    _ => None,
                };
                return Ok(ConstVal::Int(checked_const_word(value, expr)?));
            }
            if *target_ty == Ty::I64 {
                if let ConstVal::Int(n) = val {
                    let value = const_integer_value(n, &arg.ty);
                    return Ok(ConstVal::Int(checked_const_word(Some(value), expr)?));
                }
            }
            if target_ty.narrow_int_range().is_some() {
                let value = match val {
                    ConstVal::Int(n) => Some(const_integer_value(n, &arg.ty)),
                    ConstVal::F32(f) => Some(i128::from(f as i64)),
                    ConstVal::F64(f) => Some(i128::from(f as i64)),
                    ConstVal::Str(_) | ConstVal::Optional(_) => None,
                };
                return Ok(ConstVal::Int(checked_const_word(value, expr)?));
            }
            Ok(match (val, target_ty) {
                (ConstVal::Int(n), Ty::F64) if arg.ty == Ty::U64 => {
                    ConstVal::F64((n as u64) as f64)
                }
                (ConstVal::Int(n), Ty::F32) if arg.ty == Ty::U64 => {
                    ConstVal::F32((n as u64) as f32)
                }
                (ConstVal::Int(n), Ty::F64) => ConstVal::F64(n as f64),
                (ConstVal::Int(n), Ty::F32) => ConstVal::F32(n as f32),
                (ConstVal::F64(f), t) if t.is_int() => ConstVal::Int(f as i64),
                (ConstVal::F32(f), t) if t.is_int() => ConstVal::Int(f as i64),
                (ConstVal::F32(f), Ty::F64) => ConstVal::F64(f64::from(f)),
                (ConstVal::F64(f), Ty::F32) => ConstVal::F32(f as f32),
                (v, _) => v,
            })
        }
        HirExprKind::Call {
            callee: HirCallee::BuiltinFloatUnary(op, receiver),
            args,
        } => {
            if !args.is_empty() {
                return Err(format!("float {} takes no arguments", op.name()).into());
            }
            Ok(match (eval_const_expr(receiver, resolve)?, op) {
                (ConstVal::F32(value), FloatUnaryOp::Abs) => ConstVal::F32(value.abs()),
                (ConstVal::F64(value), FloatUnaryOp::Abs) => ConstVal::F64(value.abs()),
                (ConstVal::F32(value), FloatUnaryOp::Sqrt) => ConstVal::F32(value.sqrt()),
                (ConstVal::F64(value), FloatUnaryOp::Sqrt) => ConstVal::F64(value.sqrt()),
                _ => return Err(format!("float {} requires a float", op.name()).into()),
            })
        }
        HirExprKind::Call {
            callee: HirCallee::BuiltinFloatMinMax { receiver, is_max },
            args,
        } => {
            let value = eval_const_expr(receiver, resolve)?;
            let other_expr = args
                .first()
                .ok_or_else(|| "float min/max requires an argument".to_string())?;
            let other = eval_const_expr(other_expr, resolve)?;
            Ok(match (value, other) {
                (ConstVal::F32(x), ConstVal::F32(y)) => {
                    let selected = if x.is_nan() {
                        x
                    } else if y.is_nan() {
                        y
                    } else if x == 0.0 && y == 0.0 {
                        if *is_max { 0.0 } else { -0.0 }
                    } else if (*is_max && x >= y) || (!*is_max && x <= y) {
                        x
                    } else {
                        y
                    };
                    ConstVal::F32(selected)
                }
                (ConstVal::F64(x), ConstVal::F64(y)) => {
                    let selected = if x.is_nan() {
                        x
                    } else if y.is_nan() {
                        y
                    } else if x == 0.0 && y == 0.0 {
                        if *is_max { 0.0 } else { -0.0 }
                    } else if (*is_max && x >= y) || (!*is_max && x <= y) {
                        x
                    } else {
                        y
                    };
                    ConstVal::F64(selected)
                }
                _ => {
                    return Err("float min/max requires matching float operands"
                        .to_string()
                        .into());
                }
            })
        }
        HirExprKind::Call {
            callee: HirCallee::BuiltinClamp(receiver),
            args,
        } => {
            let value = eval_const_expr(receiver, resolve)?;
            let lo_expr = args
                .first()
                .ok_or_else(|| "clamp requires lo".to_string())?;
            let hi_expr = args.get(1).ok_or_else(|| "clamp requires hi".to_string())?;
            let lo = eval_const_expr(lo_expr, resolve)?;
            let hi = eval_const_expr(hi_expr, resolve)?;
            let invalid = match (&lo, &hi) {
                (ConstVal::F32(lo), ConstVal::F32(hi)) => lo.is_nan() || hi.is_nan() || lo > hi,
                (ConstVal::F64(lo), ConstVal::F64(hi)) => lo.is_nan() || hi.is_nan() || lo > hi,
                (ConstVal::Int(lo), ConstVal::Int(hi)) => {
                    const_integer_value(*lo, &lo_expr.ty) > const_integer_value(*hi, &hi_expr.ty)
                }
                _ => true,
            };
            if invalid {
                return Err(ConstEvalError::InvalidClampBounds {
                    span: expr.span,
                    ty: receiver.ty.clone(),
                    lo: const_value_text(&lo, &lo_expr.ty),
                    hi: const_value_text(&hi, &hi_expr.ty),
                });
            }
            Ok(match (value, lo, hi) {
                (ConstVal::F32(value), ConstVal::F32(lo), ConstVal::F32(hi)) => {
                    ConstVal::F32(if value < lo {
                        lo
                    } else if value > hi {
                        hi
                    } else {
                        value
                    })
                }
                (ConstVal::F64(value), ConstVal::F64(lo), ConstVal::F64(hi)) => {
                    ConstVal::F64(if value < lo {
                        lo
                    } else if value > hi {
                        hi
                    } else {
                        value
                    })
                }
                (ConstVal::Int(value), ConstVal::Int(lo), ConstVal::Int(hi)) => {
                    let value_cmp = const_integer_value(value, &receiver.ty);
                    let lo_cmp = const_integer_value(lo, &lo_expr.ty);
                    let hi_cmp = const_integer_value(hi, &hi_expr.ty);
                    ConstVal::Int(if value_cmp < lo_cmp {
                        lo
                    } else if value_cmp > hi_cmp {
                        hi
                    } else {
                        value
                    })
                }
                _ => {
                    return Err("mismatched clamp types in const expression"
                        .to_string()
                        .into());
                }
            })
        }
        other => Err(format!("unsupported const expression: {other:?}").into()),
    }
}

/// Calls `visit` with the name of each constant that the initializer `expr` reads.
fn each_const_ref<'a>(expr: &'a HirExpr, visit: &mut impl FnMut(&'a str)) {
    match &expr.kind {
        HirExprKind::ConstRef { name, .. } => visit(name),
        HirExprKind::Unary { operand, .. } => each_const_ref(operand, visit),
        HirExprKind::Binary { left, right, .. } => {
            each_const_ref(left, visit);
            each_const_ref(right, visit);
        }
        HirExprKind::Call { callee, args } => {
            if let HirCallee::BuiltinClamp(receiver)
            | HirCallee::BuiltinFloatUnary(_, receiver)
            | HirCallee::BuiltinFloatMinMax { receiver, .. } = callee
            {
                each_const_ref(receiver, visit);
            }
            args.iter().for_each(|arg| each_const_ref(arg, visit));
        }
        _ => {}
    }
}

/// The constants of a module in the order in which their values can be computed.
pub(crate) struct ConstOrder {
    /// Positions such that every constant follows the ones it reads. Constants without a
    /// dependency between them keep their source order.
    pub sorted: Vec<usize>,
    /// The remaining constants, which are on a cycle or read one that is.
    pub unresolved: Vec<usize>,
    /// Each cycle once, from the constant that is declared first.
    pub cycles: Vec<Vec<usize>>,
}

pub(crate) fn const_order(consts: &[HirConst]) -> ConstOrder {
    let index: HashMap<&str, usize> = consts
        .iter()
        .enumerate()
        .map(|(at, c)| (c.name.as_str(), at))
        .collect();
    let mut reads = vec![Vec::new(); consts.len()];
    let mut readers = vec![Vec::new(); consts.len()];
    for (at, c) in consts.iter().enumerate() {
        each_const_ref(&c.value, &mut |name| {
            if let Some(&read) = index.get(name) {
                reads[at].push(read);
                readers[read].push(at);
            }
        });
    }
    let mut waiting: Vec<usize> = reads.iter().map(Vec::len).collect();
    let mut ready: BTreeSet<usize> = (0..consts.len()).filter(|&at| waiting[at] == 0).collect();
    let mut sorted = Vec::with_capacity(consts.len());
    while let Some(at) = ready.pop_first() {
        sorted.push(at);
        for &reader in &readers[at] {
            waiting[reader] -= 1;
            if waiting[reader] == 0 {
                ready.insert(reader);
            }
        }
    }
    // A constant that still waits reads another one that does, so following these reads always
    // ends in a cycle.
    let unresolved: Vec<usize> = (0..consts.len()).filter(|&at| waiting[at] > 0).collect();
    let mut cycles = Vec::new();
    let mut walk_of = vec![usize::MAX; consts.len()];
    for &start in &unresolved {
        let mut path = Vec::new();
        let mut at = start;
        while walk_of[at] == usize::MAX {
            walk_of[at] = start;
            path.push(at);
            at = *reads[at]
                .iter()
                .find(|&&read| waiting[read] > 0)
                .expect("a waiting constant reads a waiting constant");
        }
        if walk_of[at] == start {
            let mut cycle = path.split_off(path.iter().position(|&p| p == at).unwrap_or(0));
            let first = (0..cycle.len()).min_by_key(|&i| cycle[i]).unwrap_or(0);
            cycle.rotate_left(first);
            cycles.push(cycle);
        }
    }
    ConstOrder {
        sorted,
        unresolved,
        cycles,
    }
}

/// The value of each constant of `consts`, a list in which every constant follows the ones it
/// uses. A constant without a value is left out.
pub fn eval_consts<'a>(
    consts: impl IntoIterator<Item = &'a HirConst>,
) -> HashMap<String, ConstVal> {
    let mut values = HashMap::new();
    for c in consts {
        if let Ok(value) = eval_const_expr(&c.value, &|name, _| values.get(name).cloned()) {
            values.insert(c.name.clone(), value);
        }
    }
    values
}

/// Replaces the constants a struct `invariant` names with their values. Another module checks
/// the invariant too, where the same name can mean a different constant.
pub fn inline_invariant_consts(def: &mut HirStruct, values: &HashMap<String, ConstVal>) {
    for invariant in &mut def.invariants {
        inline_consts(&mut invariant.condition, values);
    }
}

/// Replaces the constants a contract condition names with their literals.
pub fn inline_consts(expr: &mut HirExpr, values: &HashMap<String, ConstVal>) {
    match &mut expr.kind {
        HirExprKind::ConstRef { name, .. } => {
            if let Some(literal) = values.get(name).and_then(|v| const_literal(v, &expr.ty)) {
                expr.kind = literal.kind;
            }
        }
        HirExprKind::Unary { operand, .. }
        | HirExprKind::Try(operand)
        | HirExprKind::Old { inner: operand, .. } => inline_consts(operand, values),
        HirExprKind::Binary { left, right, .. } => {
            inline_consts(left, values);
            inline_consts(right, values);
        }
        HirExprKind::Call { callee, args } => {
            if let HirCallee::Method { receiver, .. } = callee {
                inline_consts(receiver, values);
            }
            args.iter_mut().for_each(|arg| inline_consts(arg, values));
        }
        HirExprKind::Field { base, .. } => inline_consts(base, values),
        HirExprKind::Index { base, index } => {
            inline_consts(base, values);
            inline_consts(index, values);
        }
        _ => {}
    }
}

/// The literal expression of type `ty` that evaluates to `value`; `None` when the two do not
/// match. It carries no source location, so it can stand for a constant of another module.
pub(crate) fn const_literal(value: &ConstVal, ty: &Ty) -> Option<HirExpr> {
    let kind = match (value, ty) {
        (ConstVal::Int(n), Ty::Bool) => HirExprKind::BoolLit(*n != 0),
        (ConstVal::Int(_), ty) if ty.is_int() => HirExprKind::IntLit(const_value_text(value, ty)),
        (ConstVal::F32(n), Ty::F32) => HirExprKind::FloatLit(format!("{n:?}")),
        (ConstVal::F64(n), Ty::F64) => HirExprKind::FloatLit(format!("{n:?}")),
        (ConstVal::Str(s), Ty::Str) => HirExprKind::StringLit(s.clone()),
        (ConstVal::Optional(None), Ty::Optional(_)) => HirExprKind::NoneLit,
        (ConstVal::Optional(Some(value)), Ty::Optional(inner)) => HirExprKind::Call {
            callee: HirCallee::BuiltinSome,
            args: vec![const_literal(value, inner)?],
        },
        _ => return None,
    };
    Some(HirExpr {
        kind,
        ty: ty.clone(),
        span: ByteSpan::default(),
    })
}

/// The 64-bit word of an integer literal: `i64::MIN..=u64::MAX`, with `u64` values above
/// `i64::MAX` as their bit pattern (HIR has checked the literal against its type).
pub fn parse_int_literal(raw: &str) -> Result<i64, String> {
    match int_literal_value(raw) {
        Some(v) if i64::try_from(v).is_ok() => Ok(v as i64),
        Some(v) if u64::try_from(v).is_ok() => Ok(v as u64 as i64),
        _ => Err(format!(
            "invalid integer literal '{raw}': outside i64::MIN..=u64::MAX"
        )),
    }
}

pub fn parse_float_literal<F: std::str::FromStr<Err = std::num::ParseFloatError>>(
    raw: &str,
) -> Result<F, String> {
    let cleaned = raw.replace('_', "");
    cleaned
        .parse()
        .map_err(|e| format!("invalid float literal '{raw}': {e}"))
}
