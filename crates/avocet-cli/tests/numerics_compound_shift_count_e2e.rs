use std::{fs, process::Command};

#[test]
#[cfg(feature = "mlir")]
fn compound_shift_count_matches_binary() {
    let dir = std::env::temp_dir().join(format!("avocet_compound_shift_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("shift.avo");
    fs::write(
        &source,
        r#"
struct Boxed { value: u8 }
pub fn main() {
    let one: i64 = 1
    let count: u64 = 2
    let mut v = u8(5)
    assert (v << (one + 1)) == u8(20)
    v <<= one + 1
    assert v == u8(20)
    v >>= one + 1
    assert v == u8(5)
    v <<= 1
    assert v == (u8(5) << 1)
    v >>= count
    assert v == (u8(10) >> count)
    let mut b = Boxed { value: u8(5) }
    b.value <<= one + 1
    assert b.value == (u8(5) << (one + 1))
    b.value >>= one + 1
    assert b.value == u8(5)
    let mut t = (u8(5), 9)
    t.0 <<= one + 1
    assert t.0 == u8(20)
    t.0 >>= one + 1
    assert t.0 == u8(5)
    let mut xs = [u8(5)]
    xs[0] <<= one + 1
    assert xs[0] == u8(20)
    xs[0] >>= one + 1
    assert xs[0] == u8(5)
    let mut add = u8(5)
    add += 1
    assert add == u8(6)
}
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    for (name, args) in [
        ("debug", &[][..]),
        ("release", &["--release"][..]),
        ("wasm", &["--target=wasm32-wasip2"][..]),
    ] {
        if name == "release" && avocet_codegen_mlir::find_llvm_o3_compiler().is_none() {
            assert!(std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none());
            continue;
        }
        let output = dir.join(if name == "wasm" {
            "shift.wasm".to_string()
        } else {
            format!("shift_{name}{}", std::env::consts::EXE_SUFFIX)
        });
        let built = Command::new(env!("CARGO_BIN_EXE_avocet"))
            .arg("build")
            .args(args)
            .arg("-o")
            .arg(&output)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{name}: {} {}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        );
        if name == "release" {
            let summary = String::from_utf8_lossy(&built.stdout);
            let counts = summary
                .split("llvm-fns=")
                .nth(1)
                .and_then(|s| s.split([']', '\n']).next())
                .expect("LLVM summary");
            let (compiled, total) = counts.split_once('/').unwrap();
            assert_eq!(compiled, total, "{summary}");
        }
        if name == "wasm"
            && !Command::new("wasmtime")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        {
            assert!(std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none());
            continue;
        }
        let run = if name == "wasm" {
            Command::new("wasmtime")
                .args(["run", "-C", "cache=n"])
                .arg(&output)
                .output()
                .unwrap()
        } else {
            Command::new(&output).output().unwrap()
        };
        assert!(
            run.status.success(),
            "{name}: {} {}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compound_shift_literal_and_float_type_checks() {
    let dir = std::env::temp_dir().join(format!(
        "avocet_compound_shift_checks_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("shift.avo");
    for body in [
        "let mut v = u8(1)\n v <<= 300",
        "let mut v = u8(1)\n v >>= -1",
    ] {
        fs::write(&source, format!("pub fn main() {{ {body} }}")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
            .arg("check")
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    for body in ["let mut v = u8(1)\n v <<= 1.5", "let v = u8(1) << 1.5"] {
        fs::write(&source, format!("pub fn main() {{ {body} }}")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
            .arg("check")
            .arg(&source)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("E4001"));
    }
    fs::remove_dir_all(dir).unwrap();
}

fn shift_count_traps(name: &str, count: &str, op: &str, compound: bool) {
    let dir =
        std::env::temp_dir().join(format!("avocet_shift_count_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("shift.avo");
    let expr = if compound {
        format!("v {op}= {count}")
    } else {
        format!("println(v {op} {count})")
    };
    fs::write(
        &source,
        format!("pub fn main() {{ let mut v = u8(1)\n {expr} }}"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    let diagnostic = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{expr}");
    assert!(
        diagnostic.contains("E3024") && diagnostic.contains(&format!("{count} (i64)")),
        "{expr}: {diagnostic}"
    );
    fs::remove_dir_all(dir).unwrap();
}

macro_rules! shift_count_trap_tests {
    ($( $name:ident: ($count:expr, $op:expr, $compound:expr) ),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                shift_count_traps(stringify!($name), $count, $op, $compound);
            }
        )+
    };
}

shift_count_trap_tests! {
    shift_left_300: ("300", "<<", false),
    shift_left_assign_300: ("300", "<<", true),
    shift_right_300: ("300", ">>", false),
    shift_right_assign_300: ("300", ">>", true),
    shift_left_negative: ("-1", "<<", false),
    shift_left_assign_negative: ("-1", "<<", true),
    shift_right_negative: ("-1", ">>", false),
    shift_right_assign_negative: ("-1", ">>", true),
    shift_left_width: ("8", "<<", false),
    shift_left_assign_width: ("8", "<<", true),
    shift_right_width: ("8", ">>", false),
    shift_right_assign_width: ("8", ">>", true),
}
