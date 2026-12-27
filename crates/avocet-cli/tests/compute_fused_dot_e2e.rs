//! `par.reduce(par.zip_map(a, b, |x, y| x * y), ...)` keeps its inputs alive until the reduce has
//! read them. The compiler once released lists that the program did not use afterwards.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXPECTED: &str = "13 999000 20 18\n40 -1 18 17\n17 -1 50\n";

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass/fused_dot_inputs.avo")
}

fn stdout(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn fused_dot_products_release_their_inputs_once_in_the_jit() {
    let output = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(source())
        .output()
        .unwrap();
    assert!(stdout(&output).contains("3 passed; 0 failed"), "{output:?}");
}

#[test]
fn fused_dot_products_match_in_debug_and_release() {
    let dir = std::env::temp_dir().join(format!("avocet_fused_dot_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (name, flags) in [
        ("debug", &[][..]),
        ("release", &["--release", "--allow-cranelift-fallback"][..]),
    ] {
        let executable = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(source())
            .output()
            .unwrap();
        assert!(build.status.success(), "{name}: {build:?}");
        let run = Command::new(&executable).output().unwrap();
        assert_eq!(stdout(&run), EXPECTED, "{name}");
    }
    fs::remove_dir_all(dir).unwrap();
}
