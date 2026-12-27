//! Same-named methods can borrow, consume, or mutate their receiver independently.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const READER: &str = r#"
struct Reader { value: i64
    label: str }
impl Reader {
    fn step(self, divisor: i64) -> i64 { return self.value / divisor }
}
"#;

const COUNTER: &str = r#"
struct Counter { value: i64
    label: str }
impl Counter {
    fn step(self) -> Counter {
        return Counter { value: self.value + 1, label: self.label }
    }
}
"#;

const CASES: &str = r#"
struct Writer { value: i64 }
impl Writer {
    fn step(mut self) { self.value += 1 }
}
struct Wrapped { counter: Counter }

fn shared(n: i64) -> i64 {
    let reader = Reader { value: 10, label: "reader{n}" }
    let counter = Counter { value: n, label: "value{n}" }
    let wrapped = Wrapped { counter: counter }
    let next = wrapped.counter.step()
    let mut writer = Writer { value: 2 }
    writer.step()
    assert reader.label == "reader5"
    assert counter.label == "value5"
    assert next.label == counter.label
    return reader.step(1) + counter.value + next.value + next.label.len + writer.value
}

fn replace(n: i64) -> i64 {
    let mut counter = Counter { value: n, label: "unique{n}" }
    counter = counter.step()
    assert counter.label == "unique{n}"
    return counter.value
}

fn division(divisor: i64) -> i64 {
    let reader = Reader { value: 10, label: "" }
    return reader.step(divisor)
}

fn values() -> i64 {
    let results = {0: shared(5)}
    assert replace(9223372036854775806) == 9223372036854775807
    return results[0]
}
"#;

const MAIN: &str = r#"
use std.io

fn chosen() -> str {
    match io.read_line() {
        Ok(line) => { return line ?? "" }
        Err(_) => { return "" }
    }
}

pub fn main() {
    let case = chosen().trim()
    if case == "divide" {
        println(division(0))
    } else if case == "overflow" {
        println(replace(9223372036854775807))
    } else {
        println(values())
    }
}
"#;

const TRAPS: [(&str, &str, &str); 2] = [
    ("divide", "division(0)", "E3020"),
    ("overflow", "replace(9223372036854775807)", "E3021"),
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_impl_ownership_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sources() -> [String; 2] {
    [
        format!("{READER}{COUNTER}{CASES}"),
        format!("{COUNTER}{READER}{CASES}"),
    ]
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn impl_method_ownership_in_jit() {
    let dir = scratch("jit");
    let file = dir.join("methods.avo");
    for source in sources() {
        fs::write(
            &file,
            format!("{source}\ntest \"values\" {{ assert values() == 30 }}\n"),
        )
        .unwrap();
        let mir = avocet()
            .args(["check", "--dump-mir"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(mir.status.success(), "{mir:?}");
        let mir = stdout(&mir);
        assert!(
            mir.contains("fn Reader.step(self: Reader, divisor: i64)"),
            "{mir}"
        );
        assert!(
            mir.contains("fn Counter.step(self: owned Counter)"),
            "{mir}"
        );
        assert!(mir.contains("drop_reuse(self)"), "{mir}");
        let output = avocet()
            .arg("test")
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            output.status.success() && stdout(&output).contains("1 passed; 0 failed"),
            "{output:?}"
        );

        for (name, call, code) in TRAPS {
            fs::write(
                &file,
                format!("{source}\ntest \"{name}\" {{ println({call}) }}\n"),
            )
            .unwrap();
            let output = avocet()
                .args(["test", "--error-format=ai-json"])
                .arg(&file)
                .output()
                .unwrap();
            assert!(!output.status.success(), "{name}: {output:?}");
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["diagnostics"][0]["code"], code, "{name}: {report}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

fn check_executable(name: &str, flags: &[&str], extension: &str, run: impl Fn(&Path) -> Command) {
    let dir = scratch(name);
    for (order, source) in sources().into_iter().enumerate() {
        let file = dir.join(format!("methods{order}.avo"));
        let executable = dir.join(format!("methods{order}{extension}"));
        fs::write(&file, format!("{MAIN}{source}")).unwrap();
        let output = avocet()
            .args(["build", "--verbose"])
            .args(flags)
            .arg(&file)
            .arg("-o")
            .arg(&executable)
            .output()
            .unwrap();
        if name == "release" {
            let build = stdout(&output);
            if format!("{build}{}", String::from_utf8_lossy(&output.stderr))
                .contains("LLVM compiler unavailable")
                && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            {
                fs::remove_dir_all(dir).unwrap();
                return;
            }
            assert!(build.contains("llvm-fns=9/9"), "{name}: {output:?}");
        }
        assert!(output.status.success(), "{name}, order {order}: {output:?}");

        let input = dir.join("input.txt");
        let execute = |case: &str| {
            fs::write(&input, format!("{case}\n")).unwrap();
            run(&executable)
                .env("AVOCET_DUMP_MAP_COUNTERS", "1")
                .stdin(fs::File::open(&input).unwrap())
                .output()
                .unwrap()
        };
        let output = execute("values");
        assert!(output.status.success(), "{name}, order {order}: {output:?}");
        assert_eq!(stdout(&output), "30\n", "{name}, order {order}");
        // The Map in values() enables the runtime's exit counters when built with this feature.
        #[cfg(feature = "map-counters")]
        if name != "wasm" {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let counters = stderr
                .lines()
                .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
                .unwrap_or_else(|| panic!("missing counters: {stderr}"));
            let counts: serde_json::Value = serde_json::from_str(counters).unwrap();
            assert!(
                counts["alloc_count"].as_u64().unwrap() > 0,
                "{name}: {counts}"
            );
            assert_eq!(
                counts["alloc_count"], counts["free_count"],
                "{name}: {counts}"
            );
            assert_eq!(counts["live_objects"], 0, "{name}: {counts}");
            assert_eq!(counts["live_bytes"], 0, "{name}: {counts}");
        }

        for (case, _, code) in TRAPS {
            let output = execute(case);
            assert!(!output.status.success(), "{name}, {case}: {output:?}");
            assert!(output.stdout.is_empty(), "{name}, {case}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(code),
                "{name}, {case}: {output:?}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn impl_method_ownership_in_debug() {
    check_executable("debug", &[], std::env::consts::EXE_SUFFIX, |path| {
        Command::new(path)
    });
}

#[cfg(feature = "mlir")]
#[test]
fn impl_method_ownership_in_llvm_release() {
    check_executable(
        "release",
        &["--release"],
        std::env::consts::EXE_SUFFIX,
        |path| Command::new(path),
    );
}

#[cfg(feature = "mlir")]
#[test]
fn impl_method_ownership_in_wasm() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if available {
        check_executable("wasm", &["--target=wasm32-wasip2"], ".wasm", |path| {
            let mut run = Command::new("wasmtime");
            run.args(["run", "-C", "cache=n"])
                .arg(path.with_extension("component.wasm"));
            run
        });
    }
}
