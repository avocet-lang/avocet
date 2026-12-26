use std::{fs, process::Command};

#[test]
fn different_optional_depth_is_rejected_by_all_commands() {
    let dir = std::env::temp_dir().join(format!("avocet_optional_depth_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.avo");
    fs::write(
        &source,
        r#"
struct Box<T> { value: T }
struct Flag { value: bool }
fn id<T>(x: T) -> T { x }
fn wrap<T>(x: T) -> T? { Some(x) }
pub fn main() {
    let x: i64? = Some(1)
    let y: Option<Option<i64>> = Some(x)
    let mut xs = [1]
    println(x == 1)
    println(1 != x)
    println(y == x)
    println(x != y)
    println(xs.remove(0) == 1)
    println(id<i64?>(x) == 1)
    println(wrap<i64?>(x) == x)
    let a: (i64?, i64) = (x, 1)
    let b: (i64, i64) = (1, 1)
    println(a == b)
    let c: [i64?] = [x]
    let d: [i64] = [1]
    println(c == d)
    let e: Box<i64?> = Box { value: x }
    let f: Box<i64> = Box { value: 1 }
    println(e == f)
    let _tuple = (x == 1, 0)
    let _list = [x != 1]
    let _record = Flag { value: x == 1 }
}
"#,
    )
    .unwrap();
    let mut reports = Vec::new();
    for args in [
        vec!["check"],
        vec!["run"],
        vec!["build"],
        vec!["build", "--release"],
        vec!["build", "--target", "wasm32-wasip2"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
            .args(args)
            .args(["--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 13, "{report}");
        assert!(
            diagnostics.iter().all(|diag| diag["code"] == "E4001"),
            "{report}"
        );
        reports.push(report);
    }
    assert!(reports.windows(2).all(|pair| pair[0] == pair[1]));
    fs::write(
        &source,
        r#"
fn same<T>(a: T, b: T) -> bool { a == b }
pub fn main() {
    let x: i64? = Some(1)
    let y: Option<Option<i64>> = Some(x)
    assert(x == Some(1))
    assert(x != none)
    assert(none != x)
    assert(y != none)
    assert(same<i64?>(x, Some(1)))
    assert((x, 1) == (Some(1), 1))
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(dir).unwrap();
}
