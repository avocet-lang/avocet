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
/// qualified field and payload types. Runtime records and C structs are left out: each
/// module already sees them under their own names.
pub fn foreign_types(
    own: usize,
    modules: &[(&str, &MirProgram)],
) -> (Vec<HirStruct>, Vec<HirEnum>) {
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
                field.ty = qualify_ty(&field.ty, module, &local);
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
                            *t = qualify_ty(t, module, &local);
                        }
                    }
                    HirEnumVariantKind::Struct(fields) => {
                        for f in fields {
                            f.ty = qualify_ty(&f.ty, module, &local);
                        }
                    }
                }
            }
            enums.push(e);
        }
    }
    (structs, enums)
}
