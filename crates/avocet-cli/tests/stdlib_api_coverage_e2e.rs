//! Counts which contracts of the public standard library have a test.
//!
//! The API list comes from `avocet doc --stdlib`, the method tables of the compiler, and
//! `extra_apis` in the evidence file. The obligations of an API follow from its signature:
//! every API needs a test of its result, `Result` one of `Err`, `T?` one of `none`, and
//! `requires` one of the trap. `extra_contracts` adds what a signature does not show.
//!
//! The evidence is chosen by reading the tests. These checks keep it from going stale, but
//! cannot tell whether a test asserts enough.
//!
//! After a change, set `AVOCET_UPDATE_STDLIB_COVERAGE=1` to rewrite the report.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const EVIDENCE: &str = "tests/stdlib-api-coverage.json";
const REPORT: &str = "docs/reports/stdlib-api-coverage.md";
const KINDS: [&str; 4] = ["result", "err", "none", "trap"];
/// `(tested, all)` for each of [`KINDS`].
type Cells = [(usize, usize); 4];

struct Evidence {
    /// Public names that neither `avocet doc` nor the method tables list.
    extra_apis: BTreeSet<String>,
    /// Names in the method tables that are not public API, with the reason.
    excluded: BTreeMap<String, String>,
    /// Kind of contract to the APIs that have it although their signature does not show it.
    extra_contracts: BTreeMap<String, BTreeSet<String>>,
    /// Listed APIs that programs cannot use, with a statement that reports `E4002`.
    not_callable: BTreeMap<String, String>,
    /// Test files that need more than the toolchain, with the requirement.
    conditional: BTreeMap<String, String>,
    /// API to kind of contract to `file::test`.
    evidence: BTreeMap<String, BTreeMap<String, String>>,
}

impl Evidence {
    fn load() -> Self {
        let mut file: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(&read(EVIDENCE)).unwrap();
        let mut take = |key: &str| file.remove(key).unwrap_or_else(|| panic!("no '{key}'"));
        let evidence = Self {
            extra_apis: serde_json::from_value(take("extra_apis")).unwrap(),
            excluded: serde_json::from_value(take("excluded")).unwrap(),
            extra_contracts: serde_json::from_value(take("extra_contracts")).unwrap(),
            not_callable: serde_json::from_value(take("not_callable")).unwrap(),
            conditional: serde_json::from_value(take("conditional")).unwrap(),
            evidence: serde_json::from_value(take("evidence")).unwrap(),
        };
        assert!(file.is_empty(), "unknown keys: {:?}", file.keys());
        evidence
    }
}

struct Coverage {
    evidence: Evidence,
    /// API to the kinds of contract it has.
    apis: BTreeMap<String, BTreeSet<&'static str>>,
    /// Built-in names that the generated documentation does not mention.
    undocumented: Vec<String>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    fs::read_to_string(root().join(path))
        .unwrap_or_else(|error| panic!("{path}: {error}"))
        .replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_api_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.current_dir(root());
    command
}

/// The name after `fn`, or the name of a field.
fn member_name(declaration: &str) -> &str {
    let rest = match declaration.split_once("fn ") {
        Some((_, rest)) => rest,
        None => declaration.trim_start_matches("pub "),
    };
    rest.split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap()
}

/// The part of `text` before the first `stop` outside brackets.
fn until(text: &str, stop: char) -> &str {
    let mut depth = 0;
    let mut previous = ' ';
    for (index, c) in text.char_indices() {
        if depth == 0 && c == stop {
            return &text[..index];
        }
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' => depth -= 1,
            '>' if previous != '-' => depth -= 1,
            _ => {}
        }
        previous = c;
    }
    text
}

/// The contracts that a function or field declaration shows.
fn contracts(declaration: &str) -> BTreeSet<&'static str> {
    let returned = if let Some((_, after)) = declaration.split_once("fn ") {
        let parameters = &after[until(after, '(').len() + 1..];
        let after = &parameters[until(parameters, ')').len() + 1..];
        after.trim().trim_end_matches('}').trim()
    } else {
        declaration.split_once(": ").map_or("", |(_, ty)| ty)
    };
    let returned = returned.trim_start_matches("->").trim();
    let mut kinds = BTreeSet::from(["result"]);
    let value = match returned.strip_prefix("Result<") {
        Some(arguments) => {
            kinds.insert("err");
            until(arguments, ',')
        }
        None => returned,
    };
    if value.ends_with('?') {
        kinds.insert("none");
    }
    kinds
}

/// The APIs that `avocet doc --stdlib` lists.
fn documented(text: &str) -> BTreeMap<String, BTreeSet<&'static str>> {
    let mut apis = BTreeMap::new();
    for section in text.split("\n### `").skip(1) {
        let section = section.split("\n## ").next().unwrap();
        let (name, rest) = section.split_once("`\n").unwrap();
        let signature = rest
            .split("```avocet\n")
            .nth(1)
            .unwrap()
            .split("\n```")
            .next()
            .unwrap();
        if until(signature, '(').contains("fn ") || signature.starts_with("impl ") {
            let mut kinds = contracts(signature);
            if rest.contains("\nContract: `requires ") {
                kinds.insert("trap");
            }
            apis.insert(name.to_owned(), kinds);
            continue;
        }
        let members: Vec<_> = rest
            .lines()
            .filter_map(|line| line.strip_prefix("- `pub ")?.split('`').next())
            .collect();
        for member in &members {
            let api = format!("{name}.{}", member_name(member));
            apis.insert(api, contracts(member));
        }
        if members.is_empty() {
            apis.insert(name.to_owned(), BTreeSet::from(["result"]));
        }
    }
    apis
}

/// The methods in one of the compiler's tables.
fn method_table(source: &str, table: &str) -> Vec<String> {
    let start = format!("const {table}: &[&str] = &[");
    let (_, rest) = source.split_once(&start).unwrap();
    let names = rest.split_once("];").unwrap().0.split('"');
    names.skip(1).step_by(2).map(str::to_owned).collect()
}

fn coverage(name: &str) -> Coverage {
    let evidence = Evidence::load();
    let dir = scratch(name);
    let output = avocet()
        .args(["doc", "--stdlib", "-o"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = fs::read_to_string(dir.join("llms.txt"))
        .unwrap()
        .replace("\r\n", "\n");
    fs::remove_dir_all(&dir).unwrap();

    let mut apis = documented(&text);
    let methods = read("crates/avocet-hir/src/lower/core_methods.rs");
    let mut builtins = evidence.extra_apis.clone();
    for (table, receiver) in [
        ("STR_METHODS", "str"),
        ("LIST_METHODS", "[T]"),
        ("NUMBER_METHODS", "number"),
    ] {
        builtins.extend(
            method_table(&methods, table)
                .iter()
                .map(|method| format!("{receiver}.{method}")),
        );
    }
    for name in evidence.excluded.keys() {
        assert!(builtins.remove(name), "excluded '{name}' does not exist");
    }
    let undocumented = builtins
        .iter()
        .filter(|name| {
            let short = name.rsplit('.').next().unwrap();
            !text.contains(&format!("`{short}`")) && !text.contains(&format!("`{name}`"))
        })
        .cloned()
        .collect();
    for name in builtins {
        let previous = apis.insert(name.clone(), BTreeSet::from(["result"]));
        assert!(previous.is_none(), "'{name}' is listed twice");
    }
    for (kind, names) in &evidence.extra_contracts {
        let kind = KINDS.iter().find(|known| *known == kind).unwrap();
        for name in names {
            let kinds = apis.get_mut(name).unwrap_or_else(|| panic!("no '{name}'"));
            assert!(kinds.insert(kind), "'{name}' already shows '{kind}'");
        }
    }
    Coverage {
        evidence,
        apis,
        undocumented,
    }
}

/// Everything that runs `.avo` test files: the Rust tests and the CI workflows.
fn runners() -> String {
    let mut text = String::new();
    let mut directories = vec![root().join(".github/workflows")];
    for entry in fs::read_dir(root().join("crates")).unwrap() {
        directories.push(entry.unwrap().path().join("tests"));
    }
    for directory in directories.iter().filter(|directory| directory.is_dir()) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let this = path.ends_with("stdlib_api_coverage_e2e.rs");
            if path.is_file() && !this {
                text.push_str(&fs::read_to_string(path).unwrap());
            }
        }
    }
    text
}

#[test]
fn evidence_names_existing_contracts_and_tests() {
    let Coverage { evidence, apis, .. } = coverage("evidence");
    let runners = runners();
    let mut problems = Vec::new();
    for (api, tests) in &evidence.evidence {
        let Some(kinds) = apis.get(api) else {
            problems.push(format!("{api}: not a public API"));
            continue;
        };
        if evidence.not_callable.contains_key(api) {
            problems.push(format!("{api}: listed in not_callable"));
        }
        for (kind, location) in tests {
            if !kinds.contains(kind.as_str()) {
                problems.push(format!("{api}: has no '{kind}' contract"));
            }
            let Some((file, test)) = location.split_once("::") else {
                problems.push(format!("{api}: '{location}' is not 'file::test'"));
                continue;
            };
            let Ok(source) = fs::read_to_string(root().join(file)) else {
                problems.push(format!("{api}: no file {file}"));
                continue;
            };
            let short = api.rsplit('.').next().unwrap();
            if !source.contains(&format!("fn {test}("))
                && !source.contains(&format!("test \"{test}\""))
            {
                problems.push(format!("{api}: no test '{test}' in {file}"));
            }
            // Marker traits and fields have no call, so only the name is checked.
            if !source
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == short)
            {
                problems.push(format!("{api}: {file} does not use '{short}'"));
            }
            let stem = Path::new(file).file_stem().unwrap().to_str().unwrap();
            let named = [
                format!("/{stem}.avo"),
                format!("\"{stem}.avo"),
                format!("\"{stem}\""),
            ];
            if file.ends_with(".avo") && !named.iter().any(|name| runners.contains(name)) {
                problems.push(format!("{api}: nothing runs {file}"));
            }
        }
    }
    for file in evidence.conditional.keys() {
        let mut locations = evidence.evidence.values().flat_map(BTreeMap::values);
        if !locations.any(|location| location.starts_with(&format!("{file}::"))) {
            problems.push(format!("conditional {file} is not used"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A listed API that becomes usable has to leave `not_callable` and get tests.
#[test]
fn apis_marked_not_callable_are_undefined() {
    let Coverage { evidence, apis, .. } = coverage("not_callable");
    let dir = scratch("not_callable_sources");
    let source = dir.join("main.avo");
    for (api, statement) in &evidence.not_callable {
        assert!(apis.contains_key(api), "'{api}' is not a listed API");
        let program =
            format!("use std.par\nuse std.arena\npub fn main() {{\n    {statement}\n}}\n");
        fs::write(&source, program).unwrap();
        let output = avocet()
            .args(["check", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let code = &report["diagnostics"][0]["code"];
        assert_eq!(code, "E4002", "{api} is defined: {report}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The module or built-in type of an API.
fn group(api: &str) -> &str {
    match api.strip_prefix("std.") {
        Some(rest) => &api[..4 + rest.find('.').unwrap()],
        None => api.rsplit_once('.').map_or("print, println", |(ty, _)| ty),
    }
}

fn render(coverage: &Coverage) -> String {
    let Coverage {
        evidence,
        apis,
        undocumented,
    } = coverage;
    let location = |api: &str, kind: &str| evidence.evidence.get(api)?.get(kind);
    let condition = |api: &str, kind: &str| {
        let (file, _) = location(api, kind)?.split_once("::")?;
        evidence.conditional.get(file)
    };
    // The number of APIs and the counts, for each group and in total.
    let mut groups: BTreeMap<&str, (usize, Cells)> = BTreeMap::new();
    let mut missing: [BTreeMap<&str, Vec<&str>>; 4] = Default::default();
    let mut complete = 0;
    for (api, kinds) in apis {
        for name in [group(api), ""] {
            let (count, cells) = groups.entry(name).or_default();
            *count += 1;
            for (kind, cell) in KINDS.iter().zip(cells) {
                cell.0 += usize::from(location(api, kind).is_some());
                cell.1 += usize::from(kinds.contains(kind));
            }
        }
        for (kind, missing) in KINDS.iter().zip(&mut missing) {
            if kinds.contains(kind) && location(api, kind).is_none() {
                missing.entry(group(api)).or_default().push(api);
            }
        }
        complete += usize::from(kinds.iter().all(|kind| location(api, kind).is_some()));
    }
    let (total, cells) = groups.remove("").unwrap();
    let percent = |(tested, all): (usize, usize)| {
        format!(
            "{tested}/{all} ({:.1}%)",
            100.0 * tested as f64 / all as f64
        )
    };
    let failures = cells[1..]
        .iter()
        .fold((0, 0), |sum, cell| (sum.0 + cell.0, sum.1 + cell.1));

    let mut out = String::from(
        "# 표준 라이브러리 API 계약 검증 범위\n\n\
         공개 API마다 계약을 확인하는 테스트가 있는지 센 결과다. \
         [`stdlib_api_coverage_e2e.rs`](../../crates/avocet-cli/tests/stdlib_api_coverage_e2e.rs)가 \
         [증거 목록](../../tests/stdlib-api-coverage.json)에서 만든다. 직접 고치지 않고 다시 만든다. \
         집계 기준은 [테스트 전략](../quality/testing-strategy.md#표준-라이브러리-api-범위)에 있다.\n\n\
         ## 결론\n\n",
    );
    let _ = write!(
        out,
        "- 공개 API: {total}개\n\
         - 정상 결과를 확인하는 테스트가 있는 API: {}\n\
         - 실패 계약(`Err`, `none`, 트랩)의 검증: {}\n\
         - 계약이 모두 검증된 API: {}\n\
         - 목록에는 있지만 호출할 수 없는 API: {}개\n\n\
         ## 모듈별 결과\n\n\
         각 칸은 `테스트가 있는 계약 수/전체 계약 수`다. 해당 계약이 없으면 `–`로 적는다.\n\n\
         | 모듈·타입 | API | 정상 결과 | `Err` | `none` | 트랩 |\n\
         | --- | --- | --- | --- | --- | --- |\n",
        percent(cells[0]),
        percent(failures),
        percent((complete, total)),
        evidence.not_callable.len(),
    );
    let mut row = |name: &str, count: usize, cells: Cells| {
        let _ = write!(out, "| {name} | {count} |");
        for (tested, all) in cells {
            let _ = match all {
                0 => write!(out, " – |"),
                _ => write!(out, " {tested}/{all} |"),
            };
        }
        out.push('\n');
    };
    for (name, (count, cells)) in groups {
        row(&format!("`{name}`"), count, cells);
    }
    row("**합계**", total, cells);

    out.push_str("\n## 테스트가 없는 계약\n");
    let titles = ["정상 결과", "`Err`", "`none`", "트랩"];
    for (title, missing) in titles.iter().zip(&missing) {
        let count: usize = missing.values().map(Vec::len).sum();
        let _ = write!(out, "\n### {title}: {count}개\n\n");
        if count == 0 {
            out.push_str("없음\n");
        }
        for (name, apis) in missing {
            let names: Vec<_> = apis
                .iter()
                .map(|api| {
                    let short = api.strip_prefix(name).map_or(*api, |rest| &rest[1..]);
                    format!("`{short}`")
                })
                .collect();
            let _ = writeln!(out, "- `{name}`: {}", names.join(", "));
        }
    }

    let list = |names: &mut dyn Iterator<Item = &String>| {
        names
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = write!(
        out,
        "\n## 호출할 수 없는 API\n\n\
         `avocet doc --stdlib`에 나오지만 사용하면 `E4002`가 난다. 위의 수치에는 테스트가 없는 API로 포함했다.\n\n\
         {}\n\n\
         ## 생성 문서에 이름이 없는 API\n\n\
         동작하는 내장 API {}개의 이름이 `avocet doc --stdlib`에 나오지 않는다. \
         다른 타입에 같은 이름이 있으면 세지 않으므로 실제로는 더 많을 수 있다.\n\n\
         {}\n\n\
         ## 조건부 증거\n\n\
         다음 테스트는 외부 환경이 있을 때만 실행된다. 위의 수치에는 검증된 계약으로 포함했다.\n\n",
        list(&mut evidence.not_callable.keys()),
        undocumented.len(),
        list(&mut undocumented.iter()),
    );
    for (file, requirement) in &evidence.conditional {
        let only: Vec<_> = apis
            .iter()
            .flat_map(|(api, kinds)| kinds.iter().map(move |kind| (api, *kind)))
            .filter(|(api, kind)| {
                condition(api, kind).is_some()
                    && location(api, kind).unwrap().starts_with(file.as_str())
            })
            .map(|(api, kind)| {
                let title = titles[KINDS.iter().position(|known| *known == kind).unwrap()];
                format!("`{api}`({title})")
            })
            .collect();
        let _ = writeln!(
            out,
            "- [`{file}`](../../{file}), {requirement}: {}",
            only.join(", ")
        );
    }
    out
}

#[test]
fn report_matches_the_evidence() {
    let expected = render(&coverage("report"));
    if std::env::var_os("AVOCET_UPDATE_STDLIB_COVERAGE").is_some() {
        fs::write(root().join(REPORT), &expected).unwrap();
        return;
    }
    assert!(
        read(REPORT) == expected,
        "{REPORT} is out of date. Add the tests to {EVIDENCE}, then run\n\
         AVOCET_UPDATE_STDLIB_COVERAGE=1 cargo test -p avocet-cli --test stdlib_api_coverage_e2e"
    );
}

/// Modules whose functions all depend on something outside their arguments or change it.
const IMPURE_MODULES: [&str; 10] = [
    "std.db.",
    "std.env.",
    "std.fs.",
    "std.http.",
    "std.io.",
    "std.net.",
    "std.par.",
    "std.process.",
    "std.task.",
    "std.tensor.",
];
const IMPURE_APIS: [&str; 8] = [
    "print",
    "println",
    "std.arena.Pool.new",
    "std.arena.Pool.with_capacity",
    "std.time.Instant.elapsed",
    "std.time.now",
    "std.time.sleep",
    "std.time.unix_ms",
];
/// Listed names of pure modules that are not calls: fields and marker traits.
const NOT_CALLS: [&str; 15] = [
    "std.arena.ArenaSlot.generation",
    "std.arena.ArenaSlot.value",
    "std.arena.Id.generation",
    "std.arena.Id.index",
    "std.json.Deserialize",
    "std.json.JsonError.column",
    "std.json.JsonError.line",
    "std.json.JsonError.msg",
    "std.json.Serialize",
    "std.url.Url.fragment",
    "std.url.Url.host",
    "std.url.Url.path",
    "std.url.Url.port",
    "std.url.Url.query",
    "std.url.Url.scheme",
];

/// A new API has to be allowed in contract clauses, or listed above as one that is not.
#[test]
fn contract_clauses_classify_every_api() {
    let Coverage { apis, .. } = coverage("contract_calls");
    let allowed: BTreeSet<&str> = avocet_hir::PURE_BUILTINS
        .iter()
        .chain(avocet_hir::LOCAL_MUTATION_BUILTINS)
        .copied()
        .collect();
    let mut problems = Vec::new();
    for api in apis.keys().map(String::as_str) {
        let classes = [
            allowed.contains(api),
            IMPURE_APIS.contains(&api) || IMPURE_MODULES.iter().any(|m| api.starts_with(m)),
            NOT_CALLS.contains(&api),
        ];
        if classes.iter().filter(|class| **class).count() != 1 {
            problems.push(format!("{api}: allowed, impure, not a call = {classes:?}"));
        }
    }
    for api in allowed.into_iter().chain(IMPURE_APIS).chain(NOT_CALLS) {
        if !apis.contains_key(api) {
            problems.push(format!("{api}: not a public API"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
