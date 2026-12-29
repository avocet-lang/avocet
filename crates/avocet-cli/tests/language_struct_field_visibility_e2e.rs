//! RFC-0028: every command and target reports a private field of another module in the same way,
//! in a program of files, in a package, and in the WIT interface of a component.
use std::{fs, path::Path, path::PathBuf, process::Command};

const LIB: &str = "pub struct Counter {\n    count: i64\n    pub tag: i64 = 0\n}\nimpl Counter { pub fn read(self) -> i64 { return self.count } }\npub fn make(n: i64) -> Counter { return Counter { count: n } }\n";

fn avocet(args: &[&str], path: &Path) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    (output.status.success(), text.into_owned())
}

struct Case(PathBuf);

impl Case {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("avocet_field_visibility_{name}_{id}"));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn every_command_and_target_reports_a_private_field() {
    let main = "use lib\npub fn main() {\n    let c = lib.make(7)\n    println(\"{c.count}\")\n}\ntest \"t\" { assert true }\n";
    let case = Case::new("commands", &[("lib.avo", LIB), ("main.avo", main)]);
    let file = case.path("main.avo");
    let out = case.path("out.bin");
    let out = out.to_str().unwrap();
    for args in [
        &["check"][..],
        &["check", "--target", "wasm32-wasip2"],
        &["build", "-o", out],
        &["build", "--release", "-o", out],
        &["build", "--target", "wasm32-wasip2", "-o", out],
        &["run"],
        &["test"],
    ] {
        let (ok, text) = avocet(args, &file);
        assert!(!ok, "{args:?}: {text}");
        assert_eq!(text.matches("error[").count(), 1, "{args:?}: {text}");
        assert!(text.contains("error[E4011]"), "{args:?}: {text}");
        assert!(text.contains("main.avo:4:17"), "{args:?}: {text}");
        assert!(
            text.contains("'count' of 'lib.Counter'"),
            "{args:?}: {text}"
        );
        assert!(!case.path("out.bin").exists(), "{args:?}");
    }

    fs::write(&file, main.replace("c.count", "c.read() + c.tag")).unwrap();
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &file);
        assert!(ok && text.contains('7'), "{args:?}: {text}");
    }
}

#[test]
fn a_package_cannot_reach_the_private_fields_of_another() {
    let case = Case::new(
        "packages",
        &[
            (
                "lib/Avocet.toml",
                "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
            ),
            ("lib/src/lib.avo", LIB),
            (
                "app/Avocet.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n",
            ),
            (
                "app/src/main.avo",
                "use lib\npub fn main() {\n    let c = lib.Counter { count: 1 }\n    println(\"{c.tag}\")\n}\n",
            ),
        ],
    );
    let (ok, text) = avocet(&["check"], &case.path("app"));
    assert!(!ok, "{text}");
    assert_eq!(text.matches("error[").count(), 1, "{text}");
    assert!(text.contains("error[E4011]"), "{text}");
    assert!(text.contains("main.avo:3:27"), "{text}");
}

#[cfg(feature = "mlir")]
#[test]
fn a_component_does_not_export_a_struct_with_a_private_field() {
    // The source of the entry module, and the line of its error if it has one.
    let cases = [
        ("pub struct Own { key: str }\npub fn main() {}\n", Some(1)),
        (
            "use lib\npub fn get() -> lib.Counter { return lib.make(1) }\npub fn main() {}\n",
            Some(2),
        ),
        (
            "use lib\npub fn all(xs: [lib.Counter?]) {}\npub fn main() {}\n",
            Some(2),
        ),
        (
            "use lib\npub struct Page { pub c: lib.Counter }\npub fn main() {}\n",
            Some(2),
        ),
        (
            "use lib\npub fn get() -> i64 { return lib.make(1).read() }\npub fn main() {}\n",
            None,
        ),
        (
            "struct Own { key: str }\npub fn main() { println(Own { key: \"k\" }.key) }\n",
            None,
        ),
    ];
    for (index, (source, line)) in cases.into_iter().enumerate() {
        let case = Case::new(
            &format!("wit{index}"),
            &[("lib.avo", LIB), ("main.avo", source)],
        );
        let file = case.path("main.avo");
        let out = case.path("out.wasm");
        let mut seen = Vec::new();
        for args in [
            &["check", "--target", "wasm32-wasip2"][..],
            &[
                "build",
                "--target",
                "wasm32-wasip2",
                "-o",
                out.to_str().unwrap(),
            ],
        ] {
            let (ok, text) = avocet(args, &file);
            assert_eq!(ok, line.is_none(), "{source}: {args:?}: {text}");
            if let Some(line) = line {
                assert_eq!(text.matches("error[").count(), 1, "{source}: {text}");
                assert!(text.contains("error[E4017]"), "{source}: {text}");
                assert!(
                    text.contains(&format!("main.avo:{line}:")),
                    "{source}: {text}"
                );
                assert!(text.contains("private field '"), "{source}: {text}");
                assert!(
                    text.contains("keep the struct out of the WIT interface"),
                    "{source}: {text}"
                );
                seen.push(text);
            }
        }
        seen.dedup();
        assert!(seen.len() <= 1, "{source}: {seen:#?}");
        let (ok, text) = avocet(&["check"], &file);
        assert!(ok, "the native target accepts {source}: {text}");
    }
}
