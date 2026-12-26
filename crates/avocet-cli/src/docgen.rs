use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use avocet_diag::SourceFile;
use avocet_hir::{HirProgram, ModuleIndex, ProjectSymbolIndex};
use avocet_parser::Program;
use pulldown_cmark::{Event, Parser as MarkdownParser, Tag, TagEnd, html};

pub(crate) fn index_module(
    module_name: &str,
    source: &SourceFile,
    parsed: &Program,
    hir: &HirProgram,
) -> ModuleIndex {
    let mut index = avocet_hir::build_module_index(source, hir);
    index.documentation = avocet_hir::index_module_documentation(module_name, source, parsed);
    if index.module_name != module_name {
        let previous = index.module_name.clone();
        index.module_name = module_name.to_string();
        for symbol in &mut index.symbols {
            if symbol.module == previous {
                symbol.qualified_name = symbol
                    .qualified_name
                    .strip_prefix(&format!("{previous}."))
                    .map(|suffix| format!("{module_name}.{suffix}"))
                    .unwrap_or_else(|| format!("{module_name}.{}", symbol.name));
                symbol.module = module_name.to_string();
            }
        }
    }
    for declaration in &parsed.items {
        let avocet_parser::Item::ExternFn(declaration) = declaration else {
            continue;
        };
        let signature = source.slice(declaration.span).trim().to_string();
        let name = declaration.signature.name.name.clone();
        let module = module_name.to_string();
        index.symbols.push(avocet_hir::IndexedSymbol {
            kind: avocet_hir::SymbolKind::Function,
            name: name.clone(),
            qualified_name: format!("{module}.{name}"),
            module,
            file: source.name().replace('\\', "/"),
            line: source.line_col(declaration.span.start).line,
            end_line: source.line_col(declaration.span.end).line,
            is_pub: declaration.is_pub,
            signature: signature.clone(),
            compact_decl: signature.clone(),
            contracts: declaration
                .signature
                .contracts
                .iter()
                .map(|contract| contract.raw_text.clone())
                .collect(),
            invariants: Vec::new(),
            members: Vec::new(),
            usage_examples: Vec::new(),
            direct_calls: Vec::new(),
            referenced_types: Vec::new(),
            referenced_consts: Vec::new(),
            source_text: signature,
            span: declaration.span,
            is_builtin_std: false,
            api_status: hir
                .api_status
                .get(&avocet_hir::ApiKey::ExternFn(name.clone()).as_key())
                .cloned(),
            member_api_status: BTreeMap::new(),
        });
    }
    index
}

pub(crate) fn generate(
    modules: &[ModuleIndex],
    output: &Path,
    include_std: bool,
) -> Result<usize, String> {
    let documentation: BTreeMap<_, _> = modules
        .iter()
        .flat_map(|module| module.documentation.clone())
        .collect();
    let modules: Vec<_> = modules
        .iter()
        .map(|module| std::sync::Arc::new(module.clone()))
        .collect();
    let index = ProjectSymbolIndex::build(&modules);
    let builtin_index = ProjectSymbolIndex::build(&[]);
    let builtin_symbols: std::collections::HashMap<_, _> = builtin_index
        .query("std", 1)
        .matches
        .into_iter()
        .map(|symbol| (symbol.qualified_name.clone(), symbol))
        .collect();
    let mut grouped = BTreeMap::<String, Vec<_>>::new();
    if include_std {
        // The HIR index includes compiler-provided APIs as well as source declarations.
        for symbol in index.query("std", 1).matches {
            if symbol.is_pub {
                grouped
                    .entry(symbol.module.clone())
                    .or_default()
                    .push(symbol);
            }
        }
    }
    for module in index.public_api_index().modules {
        grouped
            .entry(module.module)
            .or_default()
            .extend(module.symbols);
    }
    for symbols in grouped.values_mut() {
        for symbol in symbols.iter_mut() {
            let Some(builtin) = builtin_symbols.get(&symbol.qualified_name) else {
                continue;
            };
            for example in &builtin.usage_examples {
                if !symbol.usage_examples.contains(example) {
                    symbol.usage_examples.push(example.clone());
                }
            }
            if symbol.contracts.is_empty() {
                symbol.contracts.clone_from(&builtin.contracts);
            }
            if symbol.invariants.is_empty() {
                symbol.invariants.clone_from(&builtin.invariants);
            }
            if symbol.members.is_empty() {
                symbol.members.clone_from(&builtin.members);
            }
        }
        symbols.sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        symbols.dedup_by(|a, b| a.qualified_name == b.qualified_name);
    }
    fs::create_dir_all(output).map_err(|error| {
        format!(
            "failed to create documentation directory '{}': {error}",
            output.display()
        )
    })?;

    let mut links = Vec::new();
    let mut filenames = BTreeSet::from(["index.html".to_string()]);
    let mut llms_sections = String::new();
    let mut count = 0usize;
    if include_std {
        for (module, body, llms_body) in intrinsic_module_docs() {
            let filename = module_filename(module, &mut filenames);
            links.push((module.to_string(), filename.clone()));
            llms_sections.push_str(&format!("\n## `{module}`\n\n{llms_body}\n"));
            fs::write(output.join(filename), render_intrinsic_module(module, body))
                .map_err(|error| format!("failed to write {module} documentation: {error}"))?;
            count += body
                .iter()
                .map(|(_, methods)| methods.split(',').count())
                .sum::<usize>();
        }
    }
    for (module, symbols) in &grouped {
        if symbols.is_empty() {
            continue;
        }
        count += symbols.len();
        let filename = module_filename(module, &mut filenames);
        links.push((module.clone(), filename.clone()));
        let html = render_module(module, symbols, &documentation);
        fs::write(output.join(&filename), html).map_err(|error| {
            format!(
                "failed to write '{}': {error}",
                output.join(&filename).display()
            )
        })?;
        render_llms_module(&mut llms_sections, module, symbols, &documentation);
    }
    fs::write(output.join("index.html"), render_index(&links))
        .map_err(|error| format!("failed to write documentation index: {error}"))?;
    let mut llms = String::from("# Avocet API\n\nGenerated by `avocet doc`.\n\n## Modules\n\n");
    for (module, filename) in &links {
        llms.push_str(&format!("- [{module}]({filename})\n"));
    }
    llms.push_str(&llms_sections);
    fs::write(output.join("llms.txt"), llms)
        .map_err(|error| format!("failed to write llms.txt: {error}"))?;
    Ok(count)
}

fn module_filename(module: &str, used: &mut BTreeSet<String>) -> String {
    let stem = module.replace('.', "_");
    let mut filename = format!("{stem}.html");
    for suffix in 2.. {
        if used.insert(filename.to_ascii_lowercase()) {
            break;
        }
        filename = format!("{stem}_{suffix}.html");
    }
    filename
}

type IntrinsicModuleDoc = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
);

fn intrinsic_module_docs() -> [IntrinsicModuleDoc; 3] {
    [
        (
            "std.core",
            &[
                (
                    "str",
                    "len, is_empty, contains, starts_with, ends_with, find, trim, trim_start, trim_end, to_upper, to_lower, replace, repeat, split, lines, chars, slice, compare, parse_int, parse_float, pad_left, pad_right",
                ),
                (
                    "numbers",
                    "to_str, abs, min, max, clamp; floats also provide to_fixed, sqrt",
                ),
            ],
            "Built-in receiver methods (no `use` required).\n\n- `str`: `len`, `trim`, `split`, `parse_int`, `parse_float`, and related string methods.\n- Numbers: `to_str`, `abs`, `min`, `max`, `clamp`; floats also provide `to_fixed` and `sqrt`.",
        ),
        (
            "std.collections",
            &[(
                "[T]",
                "len, is_empty, push, get, first, last, contains, index_of, slice, concat, reversed, sorted, sort_by, sum, min, max, join, map, filter, any, all, count, find, fold",
            )],
            "Built-in list receiver methods (no `use` required). Every list method returns a new value except `push`, which mutates the receiver. Sorting and closure restrictions are described in the language specification.",
        ),
        (
            "std.math",
            &[("f32, f64", "sqrt(x) -> same type")],
            "`std.math.sqrt(x)` returns the IEEE square root of an `f32` or `f64`; `x.sqrt()` is equivalent.",
        ),
    ]
}

fn render_intrinsic_module(module: &str, groups: &[(&str, &str)]) -> String {
    let rows = groups
        .iter()
        .map(|(receiver, methods)| {
            format!(
                "<tr><th><code>{}</code></th><td><code>{}</code></td></tr>",
                escape_html(receiver),
                escape_html(methods)
            )
        })
        .collect::<String>();
    format!(
        "<!doctype html>\n<html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{}</title><body><main><p><a href=\"index.html\">All modules</a></p><h1>{}</h1><p>Compiler-provided intrinsic methods; no module import is required.</p><table><thead><tr><th>Receiver</th><th>Methods</th></tr></thead><tbody>{rows}</tbody></table></main></body></html>\n",
        escape_html(module),
        escape_html(module)
    )
}

fn render_index(links: &[(String, String)]) -> String {
    let list = links
        .iter()
        .map(|(module, filename)| {
            format!(
                "<li><a href=\"{}\">{}</a></li>",
                escape_html(filename),
                escape_html(module)
            )
        })
        .collect::<String>();
    format!(
        "<!doctype html>\n<html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>Avocet API</title><body><main><h1>Avocet API</h1><nav><ul>{list}</ul></nav><p><a href=\"llms.txt\">LLM-readable API index</a></p></main></body></html>\n"
    )
}

fn render_module(
    module: &str,
    symbols: &[avocet_hir::SymbolQueryMatch],
    documentation: &BTreeMap<String, String>,
) -> String {
    let mut body = String::new();
    for symbol in symbols {
        body.push_str(&format!(
            "<section id=\"{}\"><h2>{}</h2><pre><code>{}</code></pre>",
            escape_html(&symbol.name),
            escape_html(&symbol.qualified_name),
            escape_html(&symbol.signature)
        ));
        for (label, detail) in api_status_lines(symbol.api_status.as_ref()) {
            body.push_str(&format!(
                "<p class=\"api-status\"><strong>{label}</strong>{}</p>",
                escape_html(&detail)
            ));
        }
        if let Some(description) = documentation.get(&symbol.qualified_name) {
            body.push_str(&format!(
                "<div class=\"description\">{}</div>",
                render_markdown(description)
            ));
        }
        for contract in &symbol.contracts {
            body.push_str(&format!(
                "<p><strong>Contract</strong></p><pre><code>{}</code></pre>",
                escape_html(contract)
            ));
        }
        for invariant in &symbol.invariants {
            body.push_str(&format!(
                "<p><strong>Invariant</strong></p><pre><code>{}</code></pre>",
                escape_html(invariant)
            ));
        }
        let public_members: Vec<_> = symbol
            .members
            .iter()
            .filter(|member| {
                member.signature.starts_with("pub ")
                    || (symbol.kind == avocet_hir::SymbolKind::Enum && member.kind == "variant")
                    || (symbol.kind == avocet_hir::SymbolKind::Trait && member.kind == "method")
            })
            .collect();
        if !public_members.is_empty() {
            body.push_str("<h3>Members</h3><ul>");
            for member in public_members {
                body.push_str(&format!(
                    "<li><code>{}</code>",
                    escape_html(&member.signature)
                ));
                for (label, detail) in api_status_lines(symbol.member_api_status.get(&member.name))
                {
                    body.push_str(&format!(
                        "<br><strong>{label}</strong>{}",
                        escape_html(&detail)
                    ));
                }
                let member_key = format!("{}.{}", symbol.qualified_name, member.name);
                if let Some(description) = documentation.get(&member_key) {
                    body.push_str(&render_markdown(description));
                }
                for (field_key, description) in documentation
                    .iter()
                    .filter(|(key, _)| key.starts_with(&format!("{member_key}.")))
                {
                    let field_name = field_key.trim_start_matches(&format!("{member_key}."));
                    body.push_str(&format!(
                        "<div><code>{}</code>{}</div>",
                        escape_html(field_name),
                        render_markdown(description)
                    ));
                }
                for contract in &member.contracts {
                    body.push_str(&format!("<br><small>{}</small>", escape_html(contract)));
                }
                body.push_str("</li>");
            }
            body.push_str("</ul>");
        }
        for example in &symbol.usage_examples {
            body.push_str(&format!(
                "<h3>Example</h3><pre><code>{}</code></pre>",
                escape_html(example)
            ));
        }
        body.push_str("</section>\n");
    }
    format!(
        "<!doctype html>\n<html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{}</title><body><main><p><a href=\"index.html\">All modules</a></p><h1>{}</h1>{}</main></body></html>\n",
        escape_html(module),
        escape_html(module),
        body
    )
}

fn render_llms_module(
    out: &mut String,
    module: &str,
    symbols: &[avocet_hir::SymbolQueryMatch],
    documentation: &BTreeMap<String, String>,
) {
    out.push_str(&format!("\n## `{module}`\n"));
    for symbol in symbols {
        out.push_str(&format!(
            "\n### `{}`\n\n```avocet\n{}\n```\n",
            symbol.qualified_name, symbol.signature
        ));
        for (label, detail) in api_status_lines(symbol.api_status.as_ref()) {
            out.push_str(&format!("\n{label}{detail}\n"));
        }
        if let Some(description) = documentation.get(&symbol.qualified_name) {
            out.push_str(&format!("\n{description}\n"));
        }
        for contract in &symbol.contracts {
            out.push_str(&format!("\nContract: `{contract}`\n"));
        }
        for invariant in &symbol.invariants {
            out.push_str(&format!("\nInvariant: `{invariant}`\n"));
        }
        for member in symbol.members.iter().filter(|member| {
            member.signature.starts_with("pub ")
                || (symbol.kind == avocet_hir::SymbolKind::Enum && member.kind == "variant")
                || (symbol.kind == avocet_hir::SymbolKind::Trait && member.kind == "method")
        }) {
            out.push_str(&format!("\n- `{}`\n", member.signature));
            for (label, detail) in api_status_lines(symbol.member_api_status.get(&member.name)) {
                out.push_str(&format!("  {label}{detail}\n"));
            }
            let member_key = format!("{}.{}", symbol.qualified_name, member.name);
            if let Some(description) = documentation.get(&member_key) {
                out.push_str(&format!("  {description}\n"));
            }
            for (field_key, description) in documentation
                .iter()
                .filter(|(key, _)| key.starts_with(&format!("{member_key}.")))
            {
                let field_name = field_key.trim_start_matches(&format!("{member_key}."));
                out.push_str(&format!("  - `{field_name}`: {description}\n"));
            }
            for contract in &member.contracts {
                out.push_str(&format!("  - Contract: `{contract}`\n"));
            }
        }
        for example in &symbol.usage_examples {
            out.push_str(&format!("\nExample:\n\n```avocet\n{example}\n```\n"));
        }
    }
}

/// `(label, detail)` lines for a declaration's `@deprecated` / `@experimental` status, in
/// the order of the RFC-0020 warning text: since, note, replacement. A non-empty detail
/// starts with its separator from the label.
fn api_status_lines(status: Option<&avocet_hir::ApiStatus>) -> Vec<(&'static str, String)> {
    let Some(status) = status else {
        return Vec::new();
    };
    [
        ("Deprecated", &status.deprecated),
        ("Experimental", &status.experimental),
    ]
    .into_iter()
    .filter_map(|(label, state)| {
        let summary = state.as_ref()?.summary();
        let detail = if summary.is_empty() {
            String::new()
        } else {
            format!(" {summary}")
        };
        Some((label, detail))
    })
    .collect()
}

fn render_markdown(markdown: &str) -> String {
    #[derive(Copy, Clone, PartialEq, Eq)]
    enum Container {
        Link,
        Image,
    }

    let mut containers = Vec::<(Container, bool)>::new();
    let parser = MarkdownParser::new(markdown).map(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        event @ Event::Start(Tag::Link { .. }) => {
            let unsafe_url = match &event {
                Event::Start(Tag::Link { dest_url, .. }) => !is_safe_markdown_url(dest_url),
                _ => false,
            };
            containers.push((Container::Link, unsafe_url));
            if unsafe_url {
                Event::Text(String::new().into())
            } else {
                event
            }
        }
        event @ Event::Start(Tag::Image { .. }) => {
            let unsafe_url = match &event {
                Event::Start(Tag::Image { dest_url, .. }) => !is_safe_markdown_url(dest_url),
                _ => false,
            };
            containers.push((Container::Image, unsafe_url));
            if unsafe_url {
                Event::Text(String::new().into())
            } else {
                event
            }
        }
        event @ Event::End(TagEnd::Link) => {
            if containers
                .pop()
                .is_some_and(|(kind, unsafe_url)| kind == Container::Link && unsafe_url)
            {
                Event::Text(String::new().into())
            } else {
                event
            }
        }
        event @ Event::End(TagEnd::Image) => {
            if containers
                .pop()
                .is_some_and(|(kind, unsafe_url)| kind == Container::Image && unsafe_url)
            {
                Event::Text(String::new().into())
            } else {
                event
            }
        }
        _ => event,
    });
    let mut output = String::new();
    html::push_html(&mut output, parser);
    output
}

fn is_safe_markdown_url(url: &str) -> bool {
    let url = url.trim();
    if url.starts_with('#')
        || url.starts_with('/')
        || url.starts_with("./")
        || url.starts_with("../")
    {
        return true;
    }
    let Some((scheme, _)) = url.split_once(':') else {
        return true;
    };
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "mailto"
    )
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
