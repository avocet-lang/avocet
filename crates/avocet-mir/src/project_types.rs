//! The types one module of a workspace sees from the others, named as that module spells
//! them. Cranelift and LLVM workspace builds share these definitions so both lay out a record
//! of another module, and the records inside it, the same way.

use std::collections::HashSet;

use avocet_hir::{HirEnum, HirEnumVariantKind, HirStruct, Ty};

use crate::MirProgram;

/// `ty` as another module spells it: a struct or enum `local` to `module` becomes
/// `module.Name`.
pub fn qualify_ty(ty: &Ty, module: &str, local: &HashSet<&str>) -> Ty {
    let q = |t: &Ty| Box::new(qualify_ty(t, module, local));
    match ty {
        Ty::Named { name, args } => Ty::Named {
            name: if local.contains(name.as_str()) {
                format!("{module}.{name}")
            } else {
                name.clone()
            },
            args: args.iter().map(|a| qualify_ty(a, module, local)).collect(),
        },
        Ty::List(elem) => Ty::List(q(elem)),
        Ty::Optional(inner) => Ty::Optional(q(inner)),
        Ty::Mut(inner) => Ty::Mut(q(inner)),
        Ty::Map { key, value } => Ty::Map {
            key: q(key),
            value: q(value),
        },
        Ty::Tuple(elems) => Ty::Tuple(elems.iter().map(|e| qualify_ty(e, module, local)).collect()),
        Ty::Result { ok, err } => Ty::Result {
            ok: q(ok),
            err: q(err),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|p| qualify_ty(p, module, local))
                .collect(),
            ret: q(ret),
        },
        other => other.clone(),
    }
}

/// `ty` as module `own_module` spells it, given how `from_module` spells it:
/// a struct or enum `from_local` to `from_module` becomes `from_module.Name`, and any
/// `own_module.Local` referring to a type in `own_local` becomes `Local`.
pub fn qualify_ty_for_module(
    ty: &Ty,
    from_module: &str,
    from_local: &HashSet<&str>,
    own_module: &str,
    own_local: &HashSet<&str>,
) -> Ty {
    let q = |t: &Ty| {
        Box::new(qualify_ty_for_module(
            t,
            from_module,
            from_local,
            own_module,
            own_local,
        ))
    };
    match ty {
        Ty::Named { name, args } => {
            let qualified = if from_local.contains(name.as_str()) {
                format!("{from_module}.{name}")
            } else {
                name.clone()
            };
            let resolved = match qualified
                .strip_prefix(own_module)
                .and_then(|rest| rest.strip_prefix('.'))
            {
                Some(short) if own_local.contains(short) => short.to_string(),
                _ => qualified,
            };
            Ty::Named {
                name: resolved,
                args: args
                    .iter()
                    .map(|a| {
                        qualify_ty_for_module(a, from_module, from_local, own_module, own_local)
                    })
                    .collect(),
            }
        }
        Ty::List(elem) => Ty::List(q(elem)),
        Ty::Optional(inner) => Ty::Optional(q(inner)),
        Ty::Mut(inner) => Ty::Mut(q(inner)),
        Ty::Map { key, value } => Ty::Map {
            key: q(key),
            value: q(value),
        },
        Ty::Tuple(elems) => Ty::Tuple(
            elems
                .iter()
                .map(|e| qualify_ty_for_module(e, from_module, from_local, own_module, own_local))
                .collect(),
        ),
        Ty::Result { ok, err } => Ty::Result {
            ok: q(ok),
            err: q(err),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|p| qualify_ty_for_module(p, from_module, from_local, own_module, own_local))
                .collect(),
            ret: q(ret),
        },
        other => other.clone(),
    }
}

/// The struct and enum names `mir` defines.
pub fn local_types(mir: &MirProgram) -> HashSet<&str> {
    mir.structs
        .iter()
        .map(|s| s.name.as_str())
        .chain(mir.enums.iter().map(|e| e.name.as_str()))
        .collect()
}

pub const RUNTIME_RECORDS: &[&str] = &[
    "std.json.JsonError",
    "std.io.IoError",
    "std.url.Url",
    "std.process.ProcessOutput",
];

pub fn is_runtime_record(name: &str) -> bool {
    RUNTIME_RECORDS.contains(&name)
}

/// The structs and enums of every module of `modules` but `own`, under qualified names with
/// field and payload types expressed in `own`'s module view (other modules' locals qualified,
/// and `own`'s own types normalized back to their unqualified local names). Runtime records
/// and C structs are left out: each module already sees them under their own names.
pub fn foreign_types(
    own: usize,
    modules: &[(&str, &MirProgram)],
) -> (Vec<HirStruct>, Vec<HirEnum>) {
    let (own_module, own_mir) = modules[own];
    let own_local = local_types(own_mir);
    let mut structs = Vec::new();
    let mut enums = Vec::new();
    for (idx, (module, mir)) in modules.iter().enumerate() {
        if idx == own {
            continue;
        }
        let local = local_types(mir);
        for s in &mir.structs {
            if is_runtime_record(&s.name) || s.name.starts_with(avocet_ffi::C_MODULE_PREFIX) {
                continue;
            }
            let mut s = s.clone();
            s.name = format!("{module}.{}", s.name);
            for field in &mut s.fields {
                field.ty = qualify_ty_for_module(&field.ty, module, &local, own_module, &own_local);
            }
            structs.push(s);
        }
        for e in &mir.enums {
            let mut e = e.clone();
            e.name = format!("{module}.{}", e.name);
            for variant in &mut e.variants {
                match &mut variant.kind {
                    HirEnumVariantKind::Unit => {}
                    HirEnumVariantKind::Tuple(tys) => {
                        for t in tys {
                            *t = qualify_ty_for_module(t, module, &local, own_module, &own_local);
                        }
                    }
                    HirEnumVariantKind::Struct(fields) => {
                        for f in fields {
                            f.ty = qualify_ty_for_module(
                                &f.ty, module, &local, own_module, &own_local,
                            );
                        }
                    }
                }
            }
            enums.push(e);
        }
    }
    (structs, enums)
}
