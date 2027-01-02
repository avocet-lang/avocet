//! Counts which contracts of the public standard library have a test.
//!
//! The API list comes from the declarations that the compiler, `avocet doc --stdlib`, the LSP and
//! the MCP server share, and `extra_apis` in the evidence file. The obligations of an API follow from its signature:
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

use avocet_hir::Ty;
use avocet_hir::stdlib::catalog;
use avocet_parser::ContractKind;

const EVIDENCE: &str = "tests/stdlib-api-coverage.json";
const REPORT: &str = "docs/reports/stdlib-api-coverage.md";
const KINDS: [&str; 4] = ["result", "err", "none", "trap"];
/// `(tested, all)` for each of [`KINDS`].
type Cells = [(usize, usize); 4];

struct Evidence {
    /// Public names that have no declaration, such as `println`.
    extra_apis: BTreeSet<String>,
    /// Kind of contract to the APIs that have it although their signature does not show it.
    extra_contracts: BTreeMap<String, BTreeSet<String>>,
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
            extra_contracts: serde_json::from_value(take("extra_contracts")).unwrap(),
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

/// The contracts that a result of this type shows.
fn contracts(returned: &Ty) -> BTreeSet<&'static str> {
    let mut kinds = BTreeSet::from(["result"]);
    let value = match returned {
        Ty::Result { ok, .. } => {
            kinds.insert("err");
            ok
        }
        value => value,
    };
    if matches!(value, Ty::Optional(_)) {
        kinds.insert("none");
    }
    kinds
}

/// The APIs that the compiler declares.
fn declared() -> BTreeMap<String, BTreeSet<&'static str>> {
    let library = catalog();
    let mut apis: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let mut add = |name: String, kinds| apis.entry(name).or_default().extend::<BTreeSet<_>>(kinds);
    for module in library.modules() {
        for f in module.functions.iter().filter(|f| f.is_pub) {
            let mut kinds = contracts(&f.ret);
            if f.contracts.iter().any(|c| c.kind == ContractKind::Requires) {
                kinds.insert("trap");
            }
            add(f.qualified_name(), kinds);
        }
        for ty in module.types.iter().filter(|ty| ty.def.is_pub) {
            for field in ty.def.fields.iter().filter(|field| field.is_pub) {
                add(
                    format!("{}.{}", ty.def.name, field.name),
                    contracts(&field.ty),
                );
            }
        }
        for name in &module.traits {
            add(name.clone(), BTreeSet::from(["result"]));
        }
    }
    for receiver in library.receivers() {
        // The further methods of `f32` and `f64` belong to the same documentation.
        let name = receiver.name.replace("float", "number");
        for method in &receiver.methods {
            add(format!("{name}.{}", method.name), contracts(&method.ret));
        }
    }
    for (f, _) in library.namespace_functions() {
        add(f.qualified_name(), contracts(&f.ret));
    }
    apis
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

    let mut apis = declared();
    for name in &evidence.extra_apis {
        let previous = apis.insert(name.clone(), BTreeSet::from(["result"]));
        assert!(previous.is_none(), "'{name}' is listed twice");
    }
    let undocumented = apis
        .keys()
        .filter(|name| {
            let short = name.rsplit('.').next().unwrap();
            ![
                format!("`{short}`"),
                format!("`{name}`"),
                format!("fn {short}"),
                format!("pub {short}:"),
            ]
            .iter()
            .any(|mention| text.contains(mention))
        })
        .cloned()
        .collect();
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
         - 계약이 모두 검증된 API: {}\n\n\
         ## 모듈별 결과\n\n\
         각 칸은 `테스트가 있는 계약 수/전체 계약 수`다. 해당 계약이 없으면 `–`로 적는다.\n\n\
         | 모듈·타입 | API | 정상 결과 | `Err` | `none` | 트랩 |\n\
         | --- | --- | --- | --- | --- | --- |\n",
        percent(cells[0]),
        percent(failures),
        percent((complete, total)),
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
        "\n## 생성 문서에 이름이 없는 API\n\n\
         동작하는 내장 API {}개의 이름이 `avocet doc --stdlib`에 나오지 않는다{}{}\n\n\
         ## 조건부 증거\n\n\
         다음 테스트는 외부 환경이 있을 때만 실행된다. 위의 수치에는 검증된 계약으로 포함했다.\n\n",
        undocumented.len(),
        if undocumented.is_empty() { "." } else { ": " },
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
const IMPURE_MODULES: [&str; 11] = [
    "std.db.",
    "std.env.",
    "std.fs.",
    "std.http.",
    "std.io.",
    "std.net.",
    "std.par.",
    "std.process.",
    "TaskScope.",
    "std.tensor.",
    "task.",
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
const NOT_CALLS: [&str; 13] = [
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
