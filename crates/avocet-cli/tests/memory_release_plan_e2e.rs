//! RFC-0025 / ADR-0025 (`0.1.6-w3`) unified `ReleasePlan` E2E regression tests across
//! Cranelift JIT (`avocet run`), Cranelift Debug (`avocet build --debug`), and real LLVM Release
//! (`avocet build --release`, zero Cranelift fallback) under `AVOCET_STRICT_ALLOC_AUDIT=1`.

use std::{fs, path::PathBuf, process::Command};

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("avocet_release_plan_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn text(out: &std::process::Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn assert_all_functions_use_llvm(build: &std::process::Output) {
    let summary = String::from_utf8_lossy(&build.stdout);
    let counts = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|counts| counts.split_once('/'))
        .unwrap_or_else(|| panic!("no LLVM function count\n{}", text(build)));
    assert_eq!(
        counts.0,
        counts.1,
        "unexpected Cranelift fallback\n{}",
        text(build)
    );
}

fn run_across_all_native_backends(
    name: &str,
    code: &str,
    expected_stdout: &str,
    require_all_llvm: bool,
) {
    let dir = scratch(name);
    let source = dir.join(format!("{name}.avo"));
    let debug_exe = dir.join(format!("{name}_debug{}", std::env::consts::EXE_SUFFIX));
    let release_exe = dir.join(format!("{name}_release{}", std::env::consts::EXE_SUFFIX));
    fs::write(&source, code).unwrap();

    // 1. `avocet check` must accept with zero errors.
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "check failed\n{}", text(&check));

    // 2. Cranelift JIT (`avocet run`) with strict allocation audit.
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "JIT run failed\n{}", text(&jit));
    assert_eq!(
        String::from_utf8_lossy(&jit.stdout).trim(),
        expected_stdout,
        "JIT stdout mismatch\n{}",
        text(&jit)
    );

    // 3. Cranelift Debug AOT (`avocet build --debug`).
    let build_dbg = avocet()
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&debug_exe)
        .output()
        .unwrap();
    assert!(
        build_dbg.status.success(),
        "Debug build failed\n{}",
        text(&build_dbg)
    );
    let run_dbg = Command::new(&debug_exe).output().unwrap();
    assert!(
        run_dbg.status.success(),
        "Debug binary failed\n{}",
        text(&run_dbg)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_dbg.stdout).trim(),
        expected_stdout,
        "Debug stdout mismatch\n{}",
        text(&run_dbg)
    );

    // 4. Real LLVM Release (`avocet build --release`).
    let build_rel = avocet()
        .env("AVOCET_TEST_REQUIRE_LLVM", "1")
        .arg("build")
        .arg("--release")
        .arg(&source)
        .arg("-o")
        .arg(&release_exe)
        .output()
        .unwrap();
    assert!(
        build_rel.status.success(),
        "Release build failed\n{}",
        text(&build_rel)
    );
    if require_all_llvm {
        assert_all_functions_use_llvm(&build_rel);
    }
    let run_rel = Command::new(&release_exe).output().unwrap();
    assert!(
        run_rel.status.success(),
        "Release binary failed\n{}",
        text(&run_rel)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_rel.stdout).trim(),
        expected_stdout,
        "Release stdout mismatch\n{}",
        text(&run_rel)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn duration_and_instant_in_tuples_and_enum_payloads_match_across_backends() {
    run_across_all_native_backends(
        "time_tuple_enum",
        r#"
use std.time

enum Timed {
    Delay(time.Duration)
    Stamp(time.Instant)
    Empty
}

fn inspect_timed(t: Timed) -> i64 {
    return match t {
        Timed.Delay(d) => d.as_millis(),
        Timed.Stamp(s) => {
            let elapsed = s.elapsed().as_nanos()
            if elapsed >= 0 { 1 } else { -1 }
        }
        Timed.Empty => 0,
    }
}

fn pair_first(p: (i64, time.Duration)) -> i64 {
    return p.0
}

fn is_delay(t: Timed) -> i64 {
    return match t {
        Timed.Delay(_) => 1,
        Timed.Stamp(_) => 0,
        Timed.Empty => 0,
    }
}

fn main() {
    let pair = (10, time.ms(3))
    let stamp = time.now()
    let pair2 = (stamp, time.ms(7))
    let e1 = Timed.Delay(time.ms(42))
    let e2 = Timed.Stamp(pair2.0)
    let e3 = Timed.Empty
    let sum = pair_first(pair) + pair.1.as_millis() + pair2.1.as_millis() + inspect_timed(e1) + inspect_timed(e2) + inspect_timed(e3) + is_delay(e1)
    println(sum)
}
"#,
        "64",
        false,
    );
}

#[test]
fn narrow_int_optionals_and_results_in_enums_and_pools_match_across_backends() {
    run_across_all_native_backends(
        "narrow_opt_enum_pool",
        r#"
use std.arena

enum SmallBox {
    Byte(u8?)
    Wide(i32?)
    Res(Result<u8, str>)
}

fn read_small(b: SmallBox) -> i64 {
    return match b {
        SmallBox.Byte(Some(v)) => i64(v),
        SmallBox.Byte(none) => 0,
        SmallBox.Wide(Some(v)) => i64(v),
        SmallBox.Wide(none) => 0,
        SmallBox.Res(Ok(v)) => i64(v),
        SmallBox.Res(Err(msg)) => msg.len,
    }
}

fn main() {
    let b1 = SmallBox.Byte(Some(u8(5)))
    let b2 = SmallBox.Byte(none)
    let w1 = SmallBox.Wide(Some(i32(100)))
    let r1 = SmallBox.Res(Ok(u8(12)))
    let r2 = SmallBox.Res(Err("err"))

    let mut p_u8: arena.Pool<u8?> = arena.Pool.new()
    let id1 = p_u8.insert(Some(u8(7)))
    let id2 = p_u8.insert(none)
    let mut p_i32: arena.Pool<i32?> = arena.Pool.new()
    let id3 = p_i32.insert(Some(i32(30)))
    let mut p_res: arena.Pool<Result<u8, str>> = arena.Pool.new()
    let id4 = p_res.insert(Ok(u8(9)))
    let id5 = p_res.insert(Err("nope"))

    let mut total = read_small(b1) + read_small(b2) + read_small(w1) + read_small(r1) + read_small(r2)
    total += match p_u8.get(id1) {
        Some(Some(v)) => i64(v),
        _ => 0,
    }
    total += match p_u8.get(id2) {
        Some(none) => 1,
        _ => 0,
    }
    total += match p_i32.get(id3) {
        Some(Some(v)) => i64(v),
        _ => 0,
    }
    total += match p_res.get(id4) {
        Some(Ok(v)) => i64(v),
        _ => 0,
    }
    total += match p_res.get(id5) {
        Some(Err(m)) => m.len,
        _ => 0,
    }
    println(total)
}
"#,
        "171",
        true,
    );
}

#[test]
fn generic_record_optionals_and_results_in_fields_and_enums_match_across_backends() {
    run_across_all_native_backends(
        "generic_record_opt_field_enum",
        r#"
struct Gen<T> {
    value: T
}

struct Holder {
    g: Gen<i64>?
    r: Result<Gen<str>, str>
}

enum Wrap {
    Opt(Gen<i64>?)
    Res(Result<Gen<str>, str>)
}

fn score_wrap(w: Wrap) -> i64 {
    return match w {
        Wrap.Opt(Some(g)) => g.value,
        Wrap.Opt(none) => 0,
        Wrap.Res(Ok(g)) => g.value.len,
        Wrap.Res(Err(e)) => e.len,
    }
}

fn main() {
    let h = Holder {
        g: Some(Gen { value: 25 }),
        r: Ok(Gen { value: "hello" }),
    }
    let h_empty = Holder {
        g: none,
        r: Err("no"),
    }
    let mut sum = 0
    sum += match h.g {
        Some(g) => g.value,
        none => 0,
    }
    sum += match h.r {
        Ok(g) => g.value.len,
        Err(_) => 0,
    }
    sum += match h_empty.r {
        Ok(_) => 0,
        Err(e) => e.len,
    }
    sum += score_wrap(Wrap.Opt(Some(Gen { value: 10 })))
    sum += score_wrap(Wrap.Opt(none))
    sum += score_wrap(Wrap.Res(Ok(Gen { value: "world!" })))
    sum += score_wrap(Wrap.Res(Err("x")))
    println(sum)
}
"#,
        "49",
        false,
    );
}

#[test]
fn nested_box_lists_and_managed_lists_drop_cleanly_across_backends() {
    run_across_all_native_backends(
        "nested_box_lists",
        r#"
fn main() {
    let mut pair_rows: [[(i64, str)]] = [
        [(1, "alpha"), (2, "beta")],
        [(3, "gamma")],
    ]
    pair_rows.push([(4, "delta")])
    let mut opt_rows: [[i64?]] = [
        [Some(10), none, Some(20)],
        [none, Some(30)],
    ]
    opt_rows.push([Some(40)])

    let mut maps: [{str: i64}] = [
        {"a": 5, "b": 6},
        {"c": 7},
    ]
    maps.push({"d": 8})

    let mut cubes: [[[i64]]] = [[[1, 2], [3]], [[4]]]

    let mut total = 0
    for row in pair_rows {
        for item in row {
            total += item.0 + item.1.len
        }
    }
    for row in opt_rows {
        for item in row {
            total += match item {
                Some(v) => v,
                none => 0,
            }
        }
    }
    total += maps[0]["a"] + maps[0]["b"] + maps[1]["c"] + maps[2]["d"]
    total += cubes[0][0][0] + cubes[0][0][1] + cubes[0][1][0] + cubes[1][0][0]
    println(total)
}
"#,
        "165",
        true,
    );
}

/// RFC-0025 §4 (`0.1.6-w6`): scope-bound values stored in a box or container are rejected by
/// the front end (`E6010` for FFI types, `E2044` for task types) before native code generation
/// would report `E4017`, in `check` and `build` alike. `ffi.Ptr<T>?` stays allowed.
#[test]
fn check_and_build_reject_stored_scoped_capabilities_in_the_front_end() {
    let dir = scratch("reject_scoped");
    let cases = [
        (
            "opt_view.avo",
            "fn f(v: ffi.View<u8>?) -> i64 { return 0 }\nfn main() { println(f(none)) }\n",
            "E6010",
        ),
        (
            "res_view.avo",
            "fn f(v: Result<ffi.View<u8>, i64>) -> i64 { return 0 }\nfn main() { println(f(Err(1))) }\n",
            "E6010",
        ),
        (
            "opt_pin_guard.avo",
            "fn f(g: ffi.PinGuard<u8>?) -> i64 { return 0 }\nfn main() { println(f(none)) }\n",
            "E6010",
        ),
        (
            "tuple_view.avo",
            "fn f(v: ffi.View<u8>) -> i64 {\n    let t = (v, 1)\n    return t.1\n}\nfn main() { println(0) }\n",
            "E6010",
        ),
        (
            "opt_task_handle.avo",
            "fn f(h: TaskHandle<i64>?) -> i64 { return 0 }\nfn main() { println(f(none)) }\n",
            "E2044",
        ),
        (
            "list_task_scope.avo",
            "fn f(s: [TaskScope]) -> i64 { return 0 }\nfn main() { println(0) }\n",
            "E2044",
        ),
        (
            "pool_of_task_handle.avo",
            "use std.arena\nfn f(p: arena.Pool<TaskHandle<i64>>) -> i64 { return 0 }\nfn main() { println(0) }\n",
            "E2044",
        ),
    ];
    for (file, code, expected) in cases {
        let path = dir.join(file);
        fs::write(&path, code).unwrap();
        let mut reports = Vec::new();
        for command in ["check", "build"] {
            let out = avocet()
                .args([command, "--error-format", "ai-json"])
                .arg(&path)
                .output()
                .unwrap();
            let combined = text(&out);
            assert_eq!(out.status.code(), Some(1), "{command} {file}\n{combined}");
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let codes: Vec<&str> = report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["code"].as_str().unwrap())
                .collect();
            assert_eq!(codes, [expected], "{command} {file}: {report}");
            reports.push(report);
        }
        // Same code, message, and source location from `check` and `build`.
        assert_eq!(reports[0], reports[1], "{file}: check vs build");
    }

    let ptr = dir.join("opt_ptr.avo");
    fs::write(
        &ptr,
        "fn f(p: ffi.Ptr<u8>?) -> i64 { return 0 }\nfn main() { println(f(none)) }\n",
    )
    .unwrap();
    let out = avocet().arg("check").arg(&ptr).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let _ = fs::remove_dir_all(&dir);
}
