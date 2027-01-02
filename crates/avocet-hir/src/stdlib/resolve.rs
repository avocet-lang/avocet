//! Resolves the types that standard library declarations name.
//!
//! These files name types of their own module, of other `std` modules they import, and built-in
//! types. They never see a user module, so the resolution does not depend on a program.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_parser as ast;

use crate::lower::py::{py_error_ty, py_object_ty};
use crate::ty::Ty;

/// Reports a problem: the location, the message, and the label of the location.
type Problems<'a> = dyn FnMut(ByteSpan, String, &str) + 'a;

/// The types of every module.
pub(super) struct Names {
    /// Qualified type name to its number of type parameters.
    types: HashMap<String, usize>,
    traits: Vec<String>,
    modules: Vec<String>,
}

impl Names {
    pub(super) fn collect<'a>(modules: impl Iterator<Item = (&'a str, &'a ast::Program)>) -> Self {
        let mut names = Self {
            types: HashMap::new(),
            traits: Vec::new(),
            modules: Vec::new(),
        };
        for (module, program) in modules {
            names.modules.push(module.to_string());
            for item in &program.items {
                match item {
                    ast::Item::Struct(s) | ast::Item::ExternStruct(s) => {
                        names
                            .types
                            .insert(format!("{module}.{}", s.name.name), s.generic_params.len());
                    }
                    ast::Item::Trait(t) => names.traits.push(format!("{module}.{}", t.name.name)),
                    _ => {}
                }
            }
        }
        names
    }

    /// The module that `use path` names.
    pub(super) fn import(&self, path: &ast::Path) -> Option<&str> {
        let name = dotted(path);
        self.modules
            .iter()
            .find(|m| **m == name)
            .map(String::as_str)
    }

    /// The names that a declaration of `module` with these type parameters can use.
    pub(super) fn scope<'a>(
        &'a self,
        module: &'a str,
        generics: impl IntoIterator<Item = &'a ast::Ident>,
    ) -> Scope<'a> {
        Scope {
            names: self,
            module,
            generics: generics.into_iter().map(|g| g.name.as_str()).collect(),
        }
    }
}

pub(super) struct Scope<'a> {
    names: &'a Names,
    module: &'a str,
    generics: Vec<&'a str>,
}

fn dotted(path: &ast::Path) -> String {
    let segments: Vec<_> = path.segments.iter().map(|s| s.name.as_str()).collect();
    segments.join(".")
}

impl Scope<'_> {
    pub(super) fn resolve(&self, ty: &ast::TypeExpr, problem: &mut Problems<'_>) -> Ty {
        let mut boxed = |ty: &ast::TypeExpr| Box::new(self.resolve(ty, problem));
        match &ty.kind {
            ast::TypeKind::List(elem) => Ty::List(boxed(elem)),
            ast::TypeKind::Map { key, value } => Ty::Map {
                key: boxed(key),
                value: boxed(value),
            },
            ast::TypeKind::Optional(inner) => Ty::Optional(boxed(inner)),
            ast::TypeKind::Tuple(elems) if elems.is_empty() => Ty::Unit,
            ast::TypeKind::Tuple(elems) => {
                Ty::Tuple(elems.iter().map(|e| self.resolve(e, problem)).collect())
            }
            ast::TypeKind::Fn {
                params,
                return_type,
            } => Ty::Fn {
                params: params.iter().map(|p| self.resolve(p, problem)).collect(),
                ret: return_type.as_ref().map_or_else(
                    || Box::new(Ty::Unit),
                    |ret| Box::new(self.resolve(ret, problem)),
                ),
            },
            ast::TypeKind::Named { path, generic_args } => {
                let args = generic_args
                    .iter()
                    .map(|a| self.resolve(a, problem))
                    .collect();
                self.named(path, args, ty.span, problem)
            }
            ast::TypeKind::Mut(_) | ast::TypeKind::SelfType | ast::TypeKind::Error => {
                problem(
                    ty.span,
                    "A standard library declaration cannot use this type.".to_string(),
                    "unsupported type",
                );
                Ty::Error
            }
        }
    }

    fn named(
        &self,
        path: &ast::Path,
        mut args: Vec<Ty>,
        span: ByteSpan,
        problem: &mut Problems<'_>,
    ) -> Ty {
        let name = dotted(path);
        let found = match (name.as_str(), args.len()) {
            (_, 0) if self.generics.contains(&name.as_str()) => Some(Ty::Named {
                name: name.clone(),
                args: Vec::new(),
            }),
            ("Result", 2) => {
                let err = Box::new(args.pop().expect("two arguments"));
                let ok = Box::new(args.pop().expect("two arguments"));
                return Ty::Result { ok, err };
            }
            ("Option", 1) => return Ty::Optional(Box::new(args.remove(0))),
            ("PyError", 0) => Some(py_error_ty()),
            ("py.Object", 0) => Some(py_object_ty()),
            (_, 0) if Ty::from_primitive_name(&name).is_some() => Ty::from_primitive_name(&name),
            _ => None,
        };
        if let Some(found) = found {
            return found;
        }
        // Names of the `task` namespace stay unqualified in HIR.
        if self.module == "task"
            && matches!(
                (name.as_str(), args.len()),
                ("TaskScope", 0) | ("TaskHandle", 1)
            )
        {
            return Ty::Named { name, args };
        }
        let qualified = if name.starts_with("std.") {
            name.clone()
        } else {
            format!("{}.{name}", self.module)
        };
        match self.names.types.get(&qualified) {
            Some(&arity) if arity == args.len() => Ty::Named {
                name: qualified,
                args,
            },
            Some(arity) => {
                problem(
                    span,
                    format!(
                        "Type '{qualified}' expects {arity} type argument(s), found {}.",
                        args.len()
                    ),
                    "wrong number of type arguments",
                );
                Ty::Error
            }
            None => {
                problem(
                    span,
                    format!("Undefined type '{name}' in module '{}'.", self.module),
                    "declare it as 'struct' or 'extern struct'",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn bounds(
        &self,
        bounds: &[ast::GenericBound],
        problem: &mut Problems<'_>,
    ) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for bound in bounds {
            for path in &bound.traits {
                // `get_json` needs the JSON traits of another module.
                let name = dotted(path);
                let own = format!("{}.{name}", self.module);
                let trait_name = self.names.traits.iter().find(|t| {
                    **t == own || **t == name || t.rsplit('.').next() == Some(name.as_str())
                });
                match trait_name {
                    Some(tr) => found.push((bound.param.name.clone(), tr.clone())),
                    None => problem(
                        path.span,
                        format!("Undefined trait '{name}'."),
                        "the standard library declares no such trait",
                    ),
                }
            }
        }
        found
    }
}
