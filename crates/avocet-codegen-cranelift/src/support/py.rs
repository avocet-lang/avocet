//! RFC-0004 §3 Python FFI code generation helpers (Week 43), shared by the JIT and AOT backends.
//!
//! Python calls compile to calls into `avocet-rt`'s CPython glue, which loads `libpython` at
//! run time: native binaries never link against Python, and the JIT needs no symbol loading.

use avocet_ffi::{PY_ERROR, PY_OBJECT};
use avocet_hir::{HirStruct, Ty};
use avocet_mir::{MirCfgArg, MirCfgBody, MirInst, MirOperand, MirRvalue};
use avocet_rt::{
    PY_KIND_BOOL, PY_KIND_F32, PY_KIND_F64, PY_KIND_I8, PY_KIND_I16, PY_KIND_I32, PY_KIND_I64,
    PY_KIND_LIST, PY_KIND_OBJECT, PY_KIND_STR, PY_KIND_STRINGIFY, PY_KIND_U8, PY_KIND_U16,
    PY_KIND_U32, PY_KIND_U64, PY_KIND_UNIT,
};

/// Adds the runtime element kind and narrow return kinds before the native CFG widens its
/// narrow integers to words.
pub(crate) fn preserve_buffer_element_kinds(
    cfg: &mut MirCfgBody,
    structs: &[HirStruct],
    imported_structs: &[HirStruct],
) {
    let struct_field = |name: &str, field: &str| {
        structs
            .iter()
            .chain(imported_structs)
            .find(|s| s.name == name)?
            .fields
            .iter()
            .find(|f| f.name == field)
            .map(|f| f.ty.clone())
    };
    let py_local = cfg.locals.iter().any(|l| l.name == "py");
    let mut blocks = std::mem::take(&mut cfg.blocks);
    for inst in blocks.iter_mut().flat_map(|block| &mut block.insts) {
        let (dest, rvalue) = match inst {
            MirInst::Assign { place, rvalue, .. } => (Some(place as &avocet_mir::MirPlace), rvalue),
            MirInst::Eval { rvalue, .. } => (None, rvalue),
            _ => continue,
        };
        if let MirRvalue::Call { callee, args } = rvalue {
            if !py_local
                && matches!(callee.as_str(), "py.as_buffer" | "py.as_writable_buffer")
                && let [
                    MirCfgArg {
                        operand: MirOperand::Place(place),
                        ..
                    },
                ] = args.as_slice()
                && let Some(Ty::List(element)) =
                    crate::support::ownership::cfg_place_ty_with(cfg, place, &struct_field)
            {
                args.push(MirCfgArg {
                    operand: MirOperand::ConstInt(py_kind(&element).to_string()),
                    pass_by_mut: false,
                });
            } else if (!py_local || callee.starts_with("py.__call$"))
                && module_call(callee).is_some()
                && let Some(place) = dest
                && let Some(Ty::Result { ok, .. }) =
                    crate::support::ownership::cfg_place_ty_with(cfg, place, &struct_field)
                && matches!(
                    ok.as_ref(),
                    Ty::I8 | Ty::I16 | Ty::I32 | Ty::U8 | Ty::U16 | Ty::U32
                )
            {
                *callee = format!("py.__ret${}${callee}", py_kind(&ok));
            }
        }
    }
    cfg.blocks = blocks;
}

fn named_is(ty: &Ty, name: &str) -> bool {
    matches!(ty, Ty::Named { name: n, .. } if n == name)
}

/// Runtime conversion kind (`avocet_rt::PY_KIND_*`) of an Avocet type.
pub(crate) fn py_kind(ty: &Ty) -> i64 {
    match ty {
        Ty::I64 => PY_KIND_I64,
        Ty::F64 => PY_KIND_F64,
        Ty::F32 => PY_KIND_F32,
        Ty::Bool => PY_KIND_BOOL,
        Ty::Str => PY_KIND_STR,
        Ty::Unit => PY_KIND_UNIT,
        Ty::I32 => PY_KIND_I32,
        Ty::I16 => PY_KIND_I16,
        Ty::I8 => PY_KIND_I8,
        Ty::U8 => PY_KIND_U8,
        Ty::U16 => PY_KIND_U16,
        Ty::U32 => PY_KIND_U32,
        Ty::U64 => PY_KIND_U64,
        Ty::List(inner) => PY_KIND_LIST | (py_kind(inner) & 0xFF),
        _ => PY_KIND_OBJECT,
    }
}

/// `T` of a `Result<T, PyError>` call type.
pub(crate) fn result_ok(ty: &Ty) -> &Ty {
    match ty {
        Ty::Result { ok, .. } => ok,
        other => other,
    }
}

pub(crate) fn module_call(callee: &str) -> Option<(&str, &str)> {
    module_call_with_ret_kind(callee).map(|(module, path, _)| (module, path))
}

pub(crate) fn module_call_with_ret_kind(callee: &str) -> Option<(&str, &str, Option<i64>)> {
    let (inner, ret_kind) = if let Some(rest) = callee.strip_prefix("py.__ret$") {
        let (kind_str, inner) = rest.split_once('$')?;
        let kind = kind_str.parse::<i64>().ok()?;
        (inner, Some(kind))
    } else {
        (callee, None)
    };
    let (module, path) = if inner == "py.eval" {
        ("builtins", "eval")
    } else {
        inner.strip_prefix("py.__call$")?.split_once('$')?
    };
    Some((module, path, ret_kind))
}

pub(crate) fn argument_supported(ty: &Ty) -> bool {
    match ty {
        Ty::List(elem) => !matches!(elem.as_ref(), Ty::List(_)) && argument_supported(elem),
        Ty::Named { name, .. } => name == PY_OBJECT,
        _ => matches!(
            ty,
            Ty::I8
                | Ty::I16
                | Ty::I32
                | Ty::I64
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::F64
                | Ty::F32
                | Ty::Str
                | Ty::Bool
                | Ty::Unit
        ),
    }
}

pub(crate) fn method(receiver: &Ty, name: &str) -> Option<(&'static str, Option<i64>)> {
    if named_is(receiver, PY_ERROR) {
        return match name {
            ".type_name" => Some(("avocet_py_err_type", None)),
            ".message" => Some(("avocet_py_err_message", None)),
            _ => None,
        };
    }
    if !named_is(receiver, PY_OBJECT) {
        return None;
    }
    let kind = match name {
        ".attr" => return Some(("avocet_py_getattr", None)),
        ".len" => return Some(("avocet_py_len", None)),
        ".to_f64" => PY_KIND_F64,
        ".to_f32" => PY_KIND_F32,
        ".to_i64" => PY_KIND_I64,
        ".to_bool" => PY_KIND_BOOL,
        ".to_str" => PY_KIND_STRINGIFY,
        ".to_f64_list" => PY_KIND_LIST | PY_KIND_F64,
        ".to_i64_list" => PY_KIND_LIST | PY_KIND_I64,
        _ => return None,
    };
    Some(("avocet_py_convert", Some(kind)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_match_the_runtime_contract() {
        assert_eq!(py_kind(&Ty::F64), PY_KIND_F64);
        assert_eq!(
            py_kind(&Ty::List(Box::new(Ty::F32))),
            PY_KIND_LIST | PY_KIND_F32
        );
        assert_eq!(
            py_kind(&Ty::Named {
                name: PY_OBJECT.to_string(),
                args: Vec::new()
            }),
            PY_KIND_OBJECT
        );
        assert_eq!(py_kind(&Ty::Str), PY_KIND_STR);
    }
}
