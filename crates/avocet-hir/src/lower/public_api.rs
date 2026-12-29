//! `E4028`: a public function signature names a private type of its module.
//!
//! The check reads the declared types, so a report points at the name inside a nested type and the
//! implicit `self` type is not part of it. A private type of another module is `E4011` already.

use avocet_diag::Patch;

use super::*;

/// A private struct or enum: its keyword and the span of its name.
#[derive(Clone, Copy)]
struct PrivateType {
    keyword: &'static str,
    decl: ByteSpan,
    name: ByteSpan,
}

/// The declaration whose `pub` makes a signature public.
struct Owner<'p> {
    description: String,
    /// The start of the declaration and of its name; `pub` stands between them.
    decl: ByteSpan,
    name: ByteSpan,
    /// Type parameters in scope. They shadow types of the same name.
    generics: Vec<&'p ast::Ident>,
}

impl Lowerer<'_> {
    pub(super) fn check_public_signatures(&mut self, program: &ast::Program) {
        let mut private: HashMap<&str, PrivateType> = HashMap::new();
        for item in &program.items {
            let (is_pub, keyword, name, decl) = match item {
                ast::Item::Struct(s) => (s.is_pub, "struct", &s.name, s.span),
                ast::Item::Enum(e) => (e.is_pub, "enum", &e.name, e.span),
                _ => continue,
            };
            if !is_pub {
                private.entry(&name.name).or_insert(PrivateType {
                    keyword,
                    decl,
                    name: name.span,
                });
            }
        }
        if private.is_empty() {
            return;
        }
        for item in &program.items {
            match item {
                ast::Item::Fn(f) if f.is_pub => {
                    let owner = Owner {
                        description: format!("Public function '{}'", f.name.name),
                        decl: f.span,
                        name: f.name.span,
                        generics: f.generic_params.iter().collect(),
                    };
                    self.check_signature(&owner, &f.params, f.return_type.as_ref(), &private);
                }
                ast::Item::Trait(t) if t.is_pub => {
                    for m in &t.methods {
                        let owner = Owner {
                            description: format!(
                                "Method '{}' of public trait '{}'",
                                m.name.name, t.name.name
                            ),
                            decl: t.span,
                            name: t.name.span,
                            generics: t.generic_params.iter().chain(&m.generic_params).collect(),
                        };
                        self.check_signature(&owner, &m.params, m.return_type.as_ref(), &private);
                    }
                }
                ast::Item::Impl(imp) => {
                    // Other modules cannot reach the methods of a private type.
                    let generics: Vec<_> = imp.generic_params.iter().collect();
                    let mut target = Vec::new();
                    collect_private(&imp.target_type, &generics, &private, &mut target);
                    if !target.is_empty() {
                        continue;
                    }
                    for m in imp.methods.iter().filter(|m| m.is_pub) {
                        let owner = Owner {
                            description: format!("Public method '{}'", m.name.name),
                            decl: m.span,
                            name: m.name.span,
                            generics: generics.iter().copied().chain(&m.generic_params).collect(),
                        };
                        self.check_signature(&owner, &m.params, m.return_type.as_ref(), &private);
                    }
                }
                _ => {}
            }
        }
    }

    /// Reports each private type once per signature, at its first occurrence.
    fn check_signature(
        &mut self,
        owner: &Owner<'_>,
        params: &[ast::Param],
        return_type: Option<&ast::TypeExpr>,
        private: &HashMap<&str, PrivateType>,
    ) {
        let mut found = Vec::new();
        for ty in params
            .iter()
            .filter(|p| !p.is_self)
            .map(|p| &p.ty)
            .chain(return_type)
        {
            collect_private(ty, &owner.generics, private, &mut found);
        }
        let mut seen = HashSet::new();
        for ident in found {
            if !seen.insert(ident.name.as_str()) {
                continue;
            }
            let ty = private[ident.name.as_str()];
            let name = &ident.name;
            let mut diagnostic = Diagnostic::builder(
                ErrorCode::E4028,
                format!(
                    "{} uses private {} '{name}' in its signature.",
                    owner.description, ty.keyword
                ),
            )
            .with_span(self.source.diagnostic_span(
                ident.span,
                SpanRole::Primary,
                Some(format!("'{name}' is not visible outside this module")),
                true,
            ))
            .with_span(self.source.diagnostic_span(
                ty.name,
                SpanRole::Secondary,
                Some(format!("'{name}' is declared private here")),
                false,
            ));
            if let Some(at) = self.last_word(ty.keyword, ty.decl.start, ty.name.start) {
                diagnostic = diagnostic.with_patch(self.visibility_patch(
                    format!("Make '{name}' public ('pub {} {name}')", ty.keyword),
                    "add_pub_modifier",
                    "Other modules can then use the type and its public fields.",
                    ByteSpan::point(at),
                    "pub ",
                ));
            }
            if let Some(at) = self.last_word("pub", owner.decl.start, owner.name.start) {
                diagnostic = diagnostic.with_patch(self.visibility_patch(
                    format!("Make '{}' private", self.source.slice(owner.name)),
                    "remove_pub_modifier",
                    "Other modules can then no longer use it.",
                    ByteSpan::new(at, at + "pub ".len()),
                    "",
                ));
            }
            self.diagnostics.push(diagnostic.build());
        }
    }

    /// The last `word ` before a declaration's name; attributes and comments come earlier.
    fn last_word(&self, word: &str, start: usize, end: usize) -> Option<usize> {
        let text = self.source.slice(ByteSpan::new(start, end));
        let at = text.rfind(&format!("{word} "))?;
        Some(start + at)
    }

    fn visibility_patch(
        &self,
        title: String,
        strategy: &str,
        hint: &str,
        span: ByteSpan,
        text: &str,
    ) -> Patch {
        Patch {
            patch_id: String::new(),
            title,
            strategy: strategy.to_string(),
            confidence: 0.8,
            // Either change alters the public API, so the author has to choose.
            safe_auto_apply: false,
            hint: Some(hint.to_string()),
            edits: vec![self.source.text_edit(span, text)],
        }
    }
}

/// Collects the names of private types in `ty`, in source order.
fn collect_private<'t>(
    ty: &'t ast::TypeExpr,
    generics: &[&ast::Ident],
    private: &HashMap<&str, PrivateType>,
    out: &mut Vec<&'t ast::Ident>,
) {
    let mut visit = |ty: &'t ast::TypeExpr| collect_private(ty, generics, private, out);
    match &ty.kind {
        ast::TypeKind::Named { path, generic_args } => {
            if let [ident] = path.segments.as_slice()
                && let Some(def) = private.get(ident.name.as_str())
                && !generics.iter().any(|g| g.name == ident.name)
                && !names_builtin(&ident.name, generic_args.len(), def.keyword)
            {
                out.push(ident);
            }
            for arg in generic_args {
                collect_private(arg, generics, private, out);
            }
        }
        ast::TypeKind::List(inner) | ast::TypeKind::Optional(inner) | ast::TypeKind::Mut(inner) => {
            visit(inner)
        }
        ast::TypeKind::Map { key, value } => {
            visit(key);
            visit(value);
        }
        ast::TypeKind::Tuple(items) => items.iter().for_each(visit),
        ast::TypeKind::Fn {
            params,
            return_type,
        } => params.iter().chain(return_type.as_deref()).for_each(visit),
        ast::TypeKind::SelfType | ast::TypeKind::Error => {}
    }
}

/// Whether `resolve_type` reads the name as a built-in type although the module declares it too.
fn names_builtin(name: &str, args: usize, keyword: &str) -> bool {
    match (name, args) {
        ("Option", 1) | ("Result", 2) => true,
        ("Pool" | "Id", 1) | ("Duration" | "Instant", 0) => keyword == "enum",
        _ => args == 0 && Ty::from_primitive_name(name).is_some(),
    }
}
