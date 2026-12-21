//! LSP 3.17 language features powered by Avocet's shared `salsa` HIR/MIR/Index queries.

use std::collections::{HashMap, HashSet};

use avocet_diag::{ByteSpan, Diagnostic, Severity, SourceFile, SpanRole};
use avocet_hir::{
    ApiStatus, HirFn, HirProgram, LocalInfo, ModuleIndex, ProjectSymbolIndex, SymbolKind,
    SymbolQueryMatch, Ty,
};
use avocet_parser::{Item, Program, TypeKind};
use serde_json::{Value, json};

use crate::protocol::{
    LspPosition, LspRange, byte_span_to_lsp_range, full_document_range, lsp_pos_to_byte_offset,
    one_based_to_lsp_pos,
};

const AVOCET_KEYWORDS: &[&str] = &[
    "pub",
    "fn",
    "extern",
    "async",
    "await",
    "let",
    "mut",
    "const",
    "struct",
    "enum",
    "trait",
    "impl",
    "use",
    "as",
    "requires",
    "ensures",
    "invariant",
    "old",
    "result",
    "match",
    "if",
    "else",
    "while",
    "for",
    "in",
    "defer",
    "return",
    "test",
    "assert",
    "and",
    "or",
    "not",
    "true",
    "false",
    "none",
    "Ok",
    "Err",
    "Some",
];

const AVOCET_PRIMITIVES: &[&str] = &[
    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "bool", "str", "Option",
    "Result",
];

/// Another file that a diagnostic span or patch edit points into.
pub struct RelatedFile {
    pub uri: String,
    /// The file's text when the server has it; columns are converted against it.
    pub source: Option<SourceFile>,
}

/// URI and range of the 1-based span `start..end` (`(line, column)` pairs) in `file`.
/// Columns count characters, so they are converted to UTF-16 against the file that contains
/// them: the open document, another file the server has, or (without its text) as BMP text.
fn file_range<F>(
    uri: &str,
    source: &SourceFile,
    file: &str,
    start: (usize, usize),
    end: (usize, usize),
    resolve_file: &F,
) -> (String, LspRange)
where
    F: Fn(&str) -> RelatedFile,
{
    let range_in = |text: &SourceFile| LspRange {
        start: one_based_to_lsp_pos(text, start.0, start.1),
        end: one_based_to_lsp_pos(text, end.0, end.1),
    };
    if file == source.name() || file.is_empty() {
        return (uri.to_string(), range_in(source));
    }
    let related = resolve_file(file);
    let range = related.source.as_ref().map_or_else(
        || {
            let pos = |(line, col): (usize, usize)| LspPosition {
                line: line.saturating_sub(1) as u32,
                character: col.saturating_sub(1) as u32,
            };
            LspRange {
                start: pos(start),
                end: pos(end),
            }
        },
        range_in,
    );
    (related.uri, range)
}

/// Converts Avocet AI-JSON [`Diagnostic`]s into LSP `Diagnostic` JSON objects.
pub fn to_lsp_diagnostics<F>(
    uri: &str,
    source: &SourceFile,
    diags: &[Diagnostic],
    resolve_file_uri: F,
) -> Vec<Value>
where
    F: Fn(&str) -> RelatedFile,
{
    diags
        .iter()
        .map(|d| single_lsp_diagnostic(uri, source, d, &resolve_file_uri))
        .collect()
}

fn single_lsp_diagnostic<F>(
    uri: &str,
    source: &SourceFile,
    diag: &Diagnostic,
    resolve_file_uri: &F,
) -> Value
where
    F: Fn(&str) -> RelatedFile,
{
    let primary = diag
        .spans
        .iter()
        .find(|s| s.role == SpanRole::Primary)
        .or_else(|| diag.spans.first());

    let range = primary
        .map(|s| LspRange {
            start: one_based_to_lsp_pos(source, s.line, s.col_start),
            end: one_based_to_lsp_pos(source, s.line, s.col_end.max(s.col_start)),
        })
        .unwrap_or_default();

    let severity = match diag.severity {
        Severity::Error => 1,
        Severity::Warning => 2,
    };

    let related: Vec<Value> = diag
        .spans
        .iter()
        .filter(|s| s.role != SpanRole::Primary)
        .map(|s| {
            let (rel_uri, rel_range) = file_range(
                uri,
                source,
                &s.file,
                (s.line, s.col_start),
                (s.line, s.col_end.max(s.col_start)),
                resolve_file_uri,
            );
            json!({
                "location": {
                    "uri": rel_uri,
                    "range": rel_range
                },
                "message": s.label.clone().unwrap_or_else(|| diag.message.clone())
            })
        })
        .collect();

    let mut obj = json!({
        "range": range,
        "severity": severity,
        "code": diag.code,
        "source": "avocet",
        "message": diag.message,
        "data": {
            "diag_id": diag.id,
            "category": diag.category
        }
    });

    if !related.is_empty()
        && let Some(map) = obj.as_object_mut()
    {
        map.insert("relatedInformation".to_string(), Value::Array(related));
    }
    if diag.code == "W4025"
        && let Some(map) = obj.as_object_mut()
    {
        // DiagnosticTag.Deprecated: editors strike the use through.
        map.insert("tags".to_string(), json!([2]));
    }

    obj
}

/// Converts deterministic AI-JSON patches from overlapping diagnostics into LSP Quick Fix
/// `CodeAction` items.
pub fn build_code_actions<F>(
    uri: &str,
    source: &SourceFile,
    diags: &[Diagnostic],
    request_range: LspRange,
    resolve_file_uri: F,
) -> Vec<Value>
where
    F: Fn(&str) -> RelatedFile,
{
    let mut actions = Vec::new();

    for diag in diags {
        let diag_range = diag
            .spans
            .iter()
            .find(|s| s.role == SpanRole::Primary)
            .or_else(|| diag.spans.first())
            .map(|s| LspRange {
                start: one_based_to_lsp_pos(source, s.line, s.col_start),
                end: one_based_to_lsp_pos(source, s.line, s.col_end.max(s.col_start)),
            })
            .unwrap_or_default();

        if !diag_range.overlaps(request_range) {
            continue;
        }

        let lsp_diag = single_lsp_diagnostic(uri, source, diag, &resolve_file_uri);

        for patch in &diag.patches {
            if patch.edits.is_empty() {
                continue;
            }
            let mut changes: HashMap<String, Vec<Value>> = HashMap::new();
            for edit in &patch.edits {
                let (target_uri, edit_range) = file_range(
                    uri,
                    source,
                    &edit.file,
                    (edit.line_start, edit.col_start),
                    (edit.line_end, edit.col_end),
                    &resolve_file_uri,
                );
                changes.entry(target_uri).or_default().push(json!({
                    "range": edit_range,
                    "newText": edit.replacement
                }));
            }

            actions.push(json!({
                "title": format!("[{}] {}", diag.code, patch.title),
                "kind": "quickfix",
                "isPreferred": patch.safe_auto_apply,
                "diagnostics": [lsp_diag],
                "edit": {
                    "changes": changes
                }
            }));
        }
    }

    actions
}

/// Emits executable LSP CodeLens items above every inline `test "<name>" { ... }` block.
pub fn build_code_lenses(uri: &str, source: &SourceFile, ast: &Program) -> Vec<Value> {
    let mut lenses = Vec::new();
    for item in &ast.items {
        if let Item::Test(t) = item {
            let line_start = source.line_col(t.span.start);
            let name_end = source.line_col(t.name_span.end);
            let range = LspRange {
                start: one_based_to_lsp_pos(source, line_start.line, line_start.col),
                end: one_based_to_lsp_pos(source, name_end.line, name_end.col),
            };
            lenses.push(json!({
                "range": range,
                "command": {
                    "title": format!("▶ Run test \"{}\"", t.name),
                    "command": "avocet.runTest",
                    "arguments": [uri, t.name]
                }
            }));
        }
    }
    lenses
}

/// Computes Markdown hover information (inferred types, signatures, contracts, invariants,
/// fields/variants, and usage examples) for the symbol under `pos`.
pub fn build_hover(
    source: &SourceFile,
    hir: &HirProgram,
    mod_index: &ModuleIndex,
    project_index: &ProjectSymbolIndex,
    program: &Program,
    pos: LspPosition,
) -> Option<Value> {
    let offset = lsp_pos_to_byte_offset(source, pos);
    let (word, word_span) = extract_word_at(source.content(), offset)?;
    let hover_range = byte_span_to_lsp_range(source, word_span);

    if let Some((qualified_name, signature)) =
        declared_member_at(source, program, &mod_index.module_name, word_span)
    {
        let mut markdown = format!("```avocet\n{signature}\n```");
        if let Some(documentation) = project_index.documentation(&qualified_name) {
            markdown.push_str("\n\n");
            markdown.push_str(documentation);
        }
        return Some(hover_value(markdown, hover_range));
    }

    let prefix_chain = extract_dot_prefix_before(source.content(), word_span.start);

    // 1. Dot-member hover (`obj.field`, `obj.method`, `Enum.Variant`, `mod.sym`)
    if let Some(prefix) = &prefix_chain {
        // 1a. Resolve imported module alias (`alias.symbol` -> `full_mod.symbol`)
        let resolved_mod = resolve_import_alias(mod_index, prefix);
        let qualified_try = format!("{resolved_mod}.{word}");
        if let Some(sym) = find_exact_symbol(project_index, &qualified_try, &mod_index.module_name)
        {
            return Some(hover_value(
                format_symbol_markdown(&sym, project_index),
                hover_range,
            ));
        }

        // 1b. Resolve receiver variable type (`var.field` or `var.method`)
        if let Some(local) = find_enclosing_local(hir, offset, prefix)
            && let Some(type_name) = named_type_of(&local.ty)
        {
            let method_q = format!("{type_name}.{word}");
            if let Some(sym) = find_exact_symbol(project_index, &method_q, &mod_index.module_name) {
                return Some(hover_value(
                    format_symbol_markdown(&sym, project_index),
                    hover_range,
                ));
            }
            if let Some(owner) = find_exact_symbol(project_index, type_name, &mod_index.module_name)
                && let Some(member) = owner.members.iter().find(|m| m.name == word)
            {
                let mut md = format!(
                    "```avocet\n// {} of {}\n{}\n```",
                    member.kind, owner.name, member.signature
                );
                if !member.contracts.is_empty() {
                    md.push_str("\n\n**Contracts**\n");
                    for c in &member.contracts {
                        md.push_str(&format!("- `{c}`\n"));
                    }
                }
                if let Some(documentation) =
                    project_index.documentation(&format!("{}.{}", owner.qualified_name, word))
                {
                    md.push_str("\n\n");
                    md.push_str(documentation);
                }
                return Some(hover_value(md, hover_range));
            }
        }

        // 1c. Enum variant (`EnumName.Variant`)
        if let Some(owner) = find_exact_symbol(project_index, prefix, &mod_index.module_name)
            && let Some(member) = owner.members.iter().find(|m| m.name == word)
        {
            let md = format!(
                "```avocet\n{}.{}\n```\n\nMember `{}` of `{}` (`{}`).",
                owner.name, member.signature, member.kind, owner.qualified_name, owner.file
            );
            let mut md = md;
            if let Some(documentation) =
                project_index.documentation(&format!("{}.{}", owner.qualified_name, word))
            {
                md.push_str("\n\n");
                md.push_str(documentation);
            }
            return Some(hover_value(md, hover_range));
        }
    }

    // 2. Local variable or function parameter in the enclosing function / test
    if let Some(local) = find_enclosing_local(hir, offset, &word) {
        let mut_kw = if local.is_mut { "mut " } else { "" };
        let decl = match local.origin {
            avocet_hir::BindingOrigin::Let { .. } => {
                format!("let {mut_kw}{}: {}", local.name, local.ty)
            }
            avocet_hir::BindingOrigin::Param { .. } => {
                format!("param {}: {mut_kw}{}", local.name, local.ty)
            }
        };
        let md = format!("```avocet\n{decl}\n```");
        return Some(hover_value(md, hover_range));
    }

    // 3. Project or stdlib symbol lookup (`withdraw`, `Temperature`, `Unit`, `MAX`, etc.)
    if let Some(sym) = find_exact_symbol(project_index, &word, &mod_index.module_name) {
        return Some(hover_value(
            format_symbol_markdown(&sym, project_index),
            hover_range,
        ));
    }

    None
}

fn declared_member_at(
    source: &SourceFile,
    program: &Program,
    module_name: &str,
    word_span: ByteSpan,
) -> Option<(String, String)> {
    for item in &program.items {
        let member = match item {
            Item::Struct(declaration) => declaration.fields.iter().find_map(|field| {
                (field.name.span == word_span).then(|| {
                    (
                        format!(
                            "{module_name}.{}.{}",
                            declaration.name.name, field.name.name
                        ),
                        source.slice(field.span).trim().to_string(),
                    )
                })
            }),
            Item::Enum(declaration) => declaration.variants.iter().find_map(|variant| {
                let avocet_parser::EnumVariantKind::Struct(fields) = &variant.kind else {
                    return None;
                };
                fields.iter().find_map(|field| {
                    (field.name.span == word_span).then(|| {
                        (
                            format!(
                                "{module_name}.{}.{}.{}",
                                declaration.name.name, variant.name.name, field.name.name
                            ),
                            source.slice(field.span).trim().to_string(),
                        )
                    })
                })
            }),
            Item::Trait(declaration) => declaration.methods.iter().find_map(|method| {
                (method.name.span == word_span).then(|| {
                    (
                        format!(
                            "{module_name}.{}.{}",
                            declaration.name.name, method.name.name
                        ),
                        source.slice(method.span).trim().to_string(),
                    )
                })
            }),
            Item::Impl(declaration) => {
                let owner = match &declaration.target_type.kind {
                    TypeKind::Named { path, .. } => {
                        path.segments.last().map(|segment| segment.name.as_str())
                    }
                    _ => None,
                };
                owner.and_then(|owner| {
                    declaration.methods.iter().find_map(|method| {
                        (method.name.span == word_span).then(|| {
                            (
                                format!("{module_name}.{owner}.{}", method.name.name),
                                source.slice(method.span).trim().to_string(),
                            )
                        })
                    })
                })
            }
            _ => None,
        };
        if member.is_some() {
            return member;
        }
    }
    None
}

/// Computes LSP completion items (dot-member completions for structs/enums/modules, plus
/// in-scope locals, project symbols, keywords, and primitive types).
pub fn build_completion(
    source: &SourceFile,
    hir: &HirProgram,
    mod_index: &ModuleIndex,
    project_index: &ProjectSymbolIndex,
    pos: LspPosition,
) -> Vec<Value> {
    let offset = lsp_pos_to_byte_offset(source, pos);
    let content = source.content();

    // Determine partial word currently being typed and optional `<prefix>.` before it.
    let mut word_start = offset;
    let bytes = content.as_bytes();
    while word_start > 0 && is_ident_byte(bytes[word_start - 1]) {
        word_start -= 1;
    }
    let partial = content[word_start..offset].to_ascii_lowercase();
    let dot_prefix = extract_dot_prefix_before(content, word_start);

    let mut items: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Mode A: Dot completion (`module.`, `var.`, `Enum.`)
    if let Some(prefix) = dot_prefix {
        // A1. Local variable / param receiver -> fields & impl methods of its type
        if let Some(local) = find_enclosing_local(hir, offset, &prefix)
            && let Some(type_name) = named_type_of(&local.ty)
            && let Some(owner) = find_exact_symbol(project_index, type_name, &mod_index.module_name)
        {
            for member in &owner.members {
                if !partial.is_empty() && !member.name.to_ascii_lowercase().starts_with(&partial) {
                    continue;
                }
                if seen.insert(member.name.clone()) {
                    let kind = match member.kind.as_str() {
                        "field" => 5,
                        "variant" => 20,
                        _ => 2, // Method
                    };
                    items.push(completion_item(
                        &member.name,
                        kind,
                        &member.signature,
                        &completion_documentation(
                            project_index,
                            &format!("{}.{}", owner.qualified_name, member.name),
                            &member.contracts,
                            &[],
                        ),
                    ));
                }
            }
            return items;
        }

        // A2. Enum or Struct static members (`Unit.` -> variants; `Pool.` -> associated methods)
        if let Some(owner) = find_exact_symbol(project_index, &prefix, &mod_index.module_name)
            && !owner.members.is_empty()
        {
            for member in &owner.members {
                if !partial.is_empty() && !member.name.to_ascii_lowercase().starts_with(&partial) {
                    continue;
                }
                if seen.insert(member.name.clone()) {
                    let kind = match member.kind.as_str() {
                        "variant" => 20,
                        "field" => 5,
                        _ => 2,
                    };
                    items.push(completion_item(
                        &member.name,
                        kind,
                        &member.signature,
                        &completion_documentation(
                            project_index,
                            &format!("{}.{}", owner.qualified_name, member.name),
                            &member.contracts,
                            &[],
                        ),
                    ));
                }
            }
            if !items.is_empty() {
                return items;
            }
        }

        // A3. Imported module or `std.*` module members (`domain.` / `std.par.`)
        let resolved_mod = resolve_import_alias(mod_index, &prefix);
        let q = project_index.query(&resolved_mod, 1);
        for m in q.matches {
            if m.module != resolved_mod {
                continue;
            }
            let short = m.name.as_str();
            if short.contains('.') {
                continue;
            }
            if !partial.is_empty() && !short.to_ascii_lowercase().starts_with(&partial) {
                continue;
            }
            if seen.insert(short.to_string()) {
                let doc = completion_documentation(
                    project_index,
                    &m.qualified_name,
                    &m.contracts,
                    &m.invariants,
                );
                let doc = join_docs(api_status_markdown(m.api_status.as_ref()), doc);
                items.push(tag_deprecated(
                    completion_item(short, lsp_completion_kind(m.kind), &m.signature, &doc),
                    m.api_status.as_ref(),
                ));
            }
        }
        return items;
    }

    // Mode B: General scope completion
    // B1. Locals & params in enclosing function / test
    if let Some(locals) = enclosing_locals(hir, offset) {
        for loc in locals {
            if !partial.is_empty() && !loc.name.to_ascii_lowercase().starts_with(&partial) {
                continue;
            }
            if seen.insert(loc.name.clone()) {
                let mut_tag = if loc.is_mut { "mut " } else { "" };
                items.push(completion_item(
                    &loc.name,
                    6, // Variable
                    &format!("{mut_tag}{}", loc.ty),
                    "",
                ));
            }
        }
    }

    // B2. Symbols in current module
    for sym in &mod_index.symbols {
        if sym.kind == SymbolKind::Method {
            continue;
        }
        if !partial.is_empty() && !sym.name.to_ascii_lowercase().starts_with(&partial) {
            continue;
        }
        if seen.insert(sym.name.clone()) {
            let doc = completion_documentation(
                project_index,
                &sym.qualified_name,
                &sym.contracts,
                &sym.invariants,
            );
            let doc = join_docs(api_status_markdown(sym.api_status.as_ref()), doc);
            items.push(tag_deprecated(
                completion_item(
                    &sym.name,
                    lsp_completion_kind(sym.kind),
                    &sym.signature,
                    &doc,
                ),
                sym.api_status.as_ref(),
            ));
        }
    }

    // B3. Imported module aliases
    for imp in &mod_index.imports {
        if !partial.is_empty() && !imp.alias.to_ascii_lowercase().starts_with(&partial) {
            continue;
        }
        if seen.insert(imp.alias.clone()) {
            items.push(completion_item(
                &imp.alias,
                9, // Module
                &format!("use {}", imp.path),
                "",
            ));
        }
    }

    // B4. Primitive types & keywords
    for &ty_name in AVOCET_PRIMITIVES {
        if !partial.is_empty() && !ty_name.to_ascii_lowercase().starts_with(&partial) {
            continue;
        }
        if seen.insert(ty_name.to_string()) {
            items.push(completion_item(ty_name, 25, "built-in type", ""));
        }
    }
    for &kw in AVOCET_KEYWORDS {
        if !partial.is_empty() && !kw.to_ascii_lowercase().starts_with(&partial) {
            continue;
        }
        if seen.insert(kw.to_string()) {
            items.push(completion_item(kw, 14, "keyword", ""));
        }
    }

    items
}

/// Computes `textDocument/documentSymbol` outline symbols for a file.
pub fn build_document_symbols(
    source: &SourceFile,
    mod_index: &ModuleIndex,
    ast: &Program,
) -> Vec<Value> {
    let mut out = Vec::new();
    for sym in &mod_index.symbols {
        let range = byte_span_to_lsp_range(source, sym.span);
        out.push(json!({
            "name": sym.name,
            "detail": sym.signature,
            "kind": lsp_symbol_kind(sym.kind),
            "range": range,
            "selectionRange": range
        }));
    }
    for item in &ast.items {
        if let Item::Test(t) = item {
            let range = byte_span_to_lsp_range(source, t.span);
            let sel = byte_span_to_lsp_range(source, t.name_span);
            out.push(json!({
                "name": format!("test \"{}\"", t.name),
                "kind": 12,
                "range": range,
                "selectionRange": sel
            }));
        }
    }
    out
}

pub(crate) fn lsp_symbol_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Function => 12,
        SymbolKind::Method => 6,
        SymbolKind::Struct => 23,
        SymbolKind::Enum => 10,
        SymbolKind::Trait => 11,
        SymbolKind::Const => 14,
    }
}

/// Computes canonical `avocet fmt` edits for `textDocument/formatting`.
pub fn build_formatting_edits(source: &SourceFile) -> Vec<Value> {
    match avocet_parser::format_source(source) {
        Ok(formatted) if formatted != source.content() => {
            vec![json!({
                "range": full_document_range(source.content()),
                "newText": formatted
            })]
        }
        _ => Vec::new(),
    }
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn hover_value(markdown: String, range: LspRange) -> Value {
    json!({
        "contents": {
            "kind": "markdown",
            "value": markdown
        },
        "range": range
    })
}

pub(crate) fn location_json(uri: &str, range: LspRange) -> Value {
    json!({
        "uri": uri,
        "range": range
    })
}

/// `**Deprecated** ...` / `**Experimental** ...` lines of an RFC-0020 API status.
fn api_status_markdown(status: Option<&ApiStatus>) -> String {
    let Some(status) = status else {
        return String::new();
    };
    [
        ("Deprecated", &status.deprecated),
        ("Experimental", &status.experimental),
    ]
    .into_iter()
    .filter_map(|(label, state)| {
        let summary = state.as_ref()?.summary();
        Some(if summary.is_empty() {
            format!("**{label}**")
        } else {
            format!("**{label}** {summary}")
        })
    })
    .collect::<Vec<_>>()
    .join("\n\n")
}

/// Marks a completion item for a deprecated declaration with `CompletionItemTag.Deprecated`.
fn tag_deprecated(mut item: Value, status: Option<&ApiStatus>) -> Value {
    if status.is_some_and(|s| s.deprecated.is_some())
        && let Some(map) = item.as_object_mut()
    {
        map.insert("tags".to_string(), json!([1]));
    }
    item
}

fn format_symbol_markdown(sym: &SymbolQueryMatch, project_index: &ProjectSymbolIndex) -> String {
    let mut md = format!("```avocet\n{}\n```", sym.signature);
    let status = api_status_markdown(sym.api_status.as_ref());
    if !status.is_empty() {
        md.push_str("\n\n");
        md.push_str(&status);
    }
    if let Some(documentation) = project_index.documentation(&sym.qualified_name) {
        md.push_str("\n\n");
        md.push_str(documentation);
    }
    if !sym.contracts.is_empty() {
        md.push_str("\n\n**Contracts**\n");
        for c in &sym.contracts {
            md.push_str(&format!("- `{c}`\n"));
        }
    }
    if !sym.invariants.is_empty() {
        md.push_str("\n\n**Invariants**\n");
        for inv in &sym.invariants {
            md.push_str(&format!("- `{inv}`\n"));
        }
    }
    if !sym.members.is_empty() {
        md.push_str("\n\n**Members**\n");
        for m in sym.members.iter().take(8) {
            md.push_str(&format!("- `{}`\n", m.signature));
            if let Some(documentation) =
                project_index.documentation(&format!("{}.{}", sym.qualified_name, m.name))
            {
                md.push_str(&format!("  {documentation}\n"));
            }
        }
    }
    if let Some(ex) = sym.usage_examples.first() {
        md.push_str(&format!("\n\n**Example**\n```avocet\n{ex}\n```"));
    }
    md
}

fn completion_documentation(
    project_index: &ProjectSymbolIndex,
    qualified_name: &str,
    contracts: &[String],
    invariants: &[String],
) -> String {
    let mut parts = Vec::new();
    if let Some(documentation) = project_index.documentation(qualified_name) {
        parts.push(documentation.to_string());
    }
    for contract in contracts {
        parts.push(format!("**Contract**\n```avocet\n{contract}\n```"));
    }
    for invariant in invariants {
        parts.push(format!("**Invariant**\n```avocet\n{invariant}\n```"));
    }
    parts.join("\n\n")
}

fn join_docs(status: String, docs: String) -> String {
    match (status.is_empty(), docs.is_empty()) {
        (true, _) => docs,
        (false, true) => status,
        (false, false) => format!("{status}\n\n{docs}"),
    }
}

fn completion_item(label: &str, kind: u32, detail: &str, docs: &str) -> Value {
    let mut item = json!({
        "label": label,
        "kind": kind,
        "detail": detail
    });
    if !docs.is_empty()
        && let Some(map) = item.as_object_mut()
    {
        map.insert(
            "documentation".to_string(),
            json!({
                "kind": "markdown",
                "value": docs
            }),
        );
    }
    item
}

const fn lsp_completion_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Function => 3,
        SymbolKind::Method => 2,
        SymbolKind::Struct => 22,
        SymbolKind::Enum => 13,
        SymbolKind::Trait => 8,
        SymbolKind::Const => 21,
    }
}

fn resolve_import_alias(mod_index: &ModuleIndex, prefix: &str) -> String {
    if let Some((head, tail)) = prefix.split_once('.') {
        if let Some(imp) = mod_index.imports.iter().find(|i| i.alias == head) {
            return format!("{}.{tail}", imp.path);
        }
    } else if let Some(imp) = mod_index.imports.iter().find(|i| i.alias == prefix) {
        return imp.path.clone();
    }
    prefix.to_string()
}

fn find_exact_symbol(
    project_index: &ProjectSymbolIndex,
    query: &str,
    current_module: &str,
) -> Option<SymbolQueryMatch> {
    let resp = project_index.query(query, 1);
    // Prefer exact match in current module, then exact qualified/name match in workspace, then std.
    if let Some(m) = resp
        .matches
        .iter()
        .find(|m| m.module == current_module && (m.name == query || m.qualified_name == query))
    {
        return Some(m.clone());
    }
    if let Some(m) = resp
        .matches
        .iter()
        .find(|m| !m.is_builtin_std && (m.qualified_name == query || m.name == query))
    {
        return Some(m.clone());
    }
    resp.matches
        .into_iter()
        .find(|m| m.qualified_name == query || m.name == query)
}

fn find_enclosing_local<'a>(
    hir: &'a HirProgram,
    offset: usize,
    name: &str,
) -> Option<&'a LocalInfo> {
    let locals = enclosing_locals(hir, offset)?;
    locals.iter().rev().find(|l| l.name == name)
}

fn enclosing_locals(hir: &HirProgram, offset: usize) -> Option<&[LocalInfo]> {
    for f in &hir.functions {
        if fn_contains_offset(f, offset) {
            return Some(&f.locals);
        }
    }
    for imp in &hir.impls {
        for m in &imp.methods {
            if fn_contains_offset(m, offset) {
                return Some(&m.locals);
            }
        }
    }
    for t in &hir.tests {
        if offset >= t.span.start && offset <= t.span.end {
            return Some(&t.locals);
        }
    }
    None
}

fn fn_contains_offset(f: &HirFn, offset: usize) -> bool {
    let start = f.sig.span.start;
    let end = f.body.span.end.max(f.sig.span.end);
    offset >= start && offset <= end
}

fn named_type_of(ty: &Ty) -> Option<&str> {
    match ty {
        Ty::Named { name, .. } => Some(name.as_str()),
        Ty::Optional(inner) => named_type_of(inner),
        _ => None,
    }
}

fn extract_word_at(text: &str, offset: usize) -> Option<(String, ByteSpan)> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut pos = offset.min(bytes.len());
    if pos == bytes.len() || !is_ident_byte(bytes[pos]) {
        if pos > 0 && is_ident_byte(bytes[pos - 1]) {
            pos -= 1;
        } else {
            return None;
        }
    }
    let mut start = pos;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = pos;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    if start < end {
        Some((text[start..end].to_string(), ByteSpan::new(start, end)))
    } else {
        None
    }
}

/// If `word_start` is immediately preceded by `<ident>[.<ident>]* .`, returns `<ident>[.<ident>]*`.
fn extract_dot_prefix_before(text: &str, word_start: usize) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = word_start;
    if i == 0 || bytes[i - 1] != b'.' {
        return None;
    }
    i -= 1; // step before `.`
    let end = i;
    while i > 0 && (is_ident_byte(bytes[i - 1]) || bytes[i - 1] == b'.') {
        i -= 1;
    }
    let slice = text[i..end].trim_matches('.');
    if slice.is_empty() {
        None
    } else {
        Some(slice.to_string())
    }
}

const fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}
