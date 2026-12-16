//! Week 89 (GEN-3, GEN-4, P1, P10): type arguments inferred from the expected type and from
//! list, tuple and optional arguments; uninferred parameters named in `E4001`; trait bounds
//! of another module; records with enum fields, tuples with optional, enum or record elements
//! and enums with other enums as payloads.
//!
//! - Every position that gives an expected type (`let`, `return`, field, list element,
//!   argument, `if`/`match` branch, default) infers a generic call without type arguments, in
//!   every backend and under the strict allocation audit.
//! - The Elm example without type arguments produces the same MIR as with them (P1).
//! - A parameter nothing binds is reported by name, with a patch that writes the type
//!   arguments; a conflict with an argument stays a type mismatch.
//! - A generic function of a library calls the implementation of its bound in the app (P10).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_w89_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Checks `args`, runs its tests under the strict audit and returns the stdout of `run`, a
/// Debug build and a Release build.
fn every_backend(
    args: &[&std::ffi::OsStr],
    dir: &Path,
    passed: &str,
) -> Vec<(&'static str, String)> {
    let check = avocet().arg("check").args(args).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(text(&test).contains(passed), "{}", text(&test));

    let stdout = |output: &Output| String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let run = avocet().arg("run").args(args).output().unwrap();
    assert!(run.status.success(), "run: {}", text(&run));
    let mut runs = vec![("run", stdout(&run))];
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .args(args)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success(), "{profile} run: {}", text(&run));
        runs.push((profile, stdout(&run)));
    }
    runs
}

#[test]
fn expected_types_infer_generic_calls_in_every_backend() {
    let fixture = repo().join("tests/ui/pass/generic_expected_type.avo");
    let dir = scratch("gen3");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "4 passed; 0 failed") {
        assert_eq!(
            stdout, "page=200 pick=3 show=4\nfirst=5 left=7 or=8\n",
            "{backend}"
        );
    }
}

#[test]
fn records_with_enum_fields_run_in_every_backend() {
    let fixture = repo().join("tests/ui/pass/record_enum_fields.avo");
    let dir = scratch("records");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "6 passed; 0 failed") {
        assert_eq!(
            stdout, "root=go kids=1 x=5 t=none\nuser=bob:3 says=a+ wrap=go\n",
            "{backend}"
        );
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The MIR of a workspace, without the source text of `assert` statements.
fn mir(manifest: &Path) -> String {
    let check = avocet()
        .args(["check", "--dump-mir", "--manifest-path"])
        .arg(manifest)
        .output()
        .unwrap();
    assert!(check.status.success(), "{}", text(&check));
    String::from_utf8_lossy(&check.stdout)
        .lines()
        .filter(|line| !line.trim_start().starts_with("assert("))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn elm_example_without_type_arguments_matches_the_explicit_form() {
    // Both forms are checked in copies: other tests run the example itself, and `check` may
    // rewrite its lock file.
    let inferred = scratch("elm_inferred");
    copy_dir(&repo().join("docs/examples/elm"), &inferred);
    let main = fs::read_to_string(inferred.join("counter/src/main.avo")).unwrap();
    assert!(
        !main.contains("<Msg>("),
        "the example is written without type arguments"
    );

    let explicit = scratch("elm_explicit");
    copy_dir(&inferred, &explicit);
    let mut written = main;
    for (call, typed) in [
        ("ui.column(", "ui.column<Msg>("),
        ("ui.text(", "ui.text<Msg>("),
        ("ui.button(", "ui.button<Msg>("),
        ("ui.buttons(", "ui.buttons<Msg>("),
        ("ui.render(", "ui.render<Msg>("),
        ("replay(app,", "replay<Model, Msg>(app,"),
        ("return App {", "return App<Model, Msg> {"),
    ] {
        assert!(written.contains(call), "{call}");
        written = written.replace(call, typed);
    }
    write(&explicit.join("counter/src/main.avo"), &written);

    let inferred_mir = mir(&inferred.join("Avocet.toml"));
    assert!(
        inferred_mir.contains("ui.column$counter_2eMsg("),
        "{inferred_mir}"
    );
    assert_eq!(inferred_mir, mir(&explicit.join("Avocet.toml")));
}

fn check_fails(source: &str, name: &str) -> (String, String) {
    let dir = scratch(name);
    let path = dir.join("main.avo");
    write(&path, source);
    let check = avocet().arg("check").arg(&path).output().unwrap();
    assert!(!check.status.success(), "{}", text(&check));
    let json = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    (text(&check), text(&json))
}

const NODES: &str = "enum Node<M> {\n    Empty\n    Text(str)\n    Button(str, M)\n}\n\nenum Msg {\n    Inc\n}\n\nenum Other {\n    X\n}\n\nstruct Holder<T> {\n    items: [T]\n}\n\nfn text<M>(s: str) -> Node<M> {\n    return Node.Text(s)\n}\n\nfn button<M>(label: str, msg: M) -> Node<M> {\n    return Node.Button(label, msg)\n}\n\n";

#[test]
fn uninferred_type_parameters_are_named_with_a_patch() {
    let (out, json) = check_fails(
        &format!(
            "{NODES}fn main() {{\n    let a = text(\"x\")\n    let b = Node.Text(\"y\")\n    let c = Node.Empty\n    let d = Holder {{ items: [] }}\n}}\n"
        ),
        "uninferred",
    );
    assert!(
        out.contains(
            "Cannot infer type parameter 'M' of 'text' from the arguments or the expected type."
        ),
        "{out}"
    );
    assert!(out.contains("write the type arguments: 'text<M>'"), "{out}");
    assert_eq!(
        out.matches(
            "Cannot infer type parameter 'M' of 'Node' from the arguments or the expected type."
        )
        .count(),
        2,
        "{out}"
    );
    assert!(
        out.contains(
            "Cannot infer type parameter 'T' of 'Holder' from the arguments or the expected type."
        ),
        "{out}"
    );
    assert!(!out.contains("<error>"), "{out}");
    assert!(
        json.contains("\"explicit_type_arguments\"") && json.contains("\"text<M>\""),
        "{json}"
    );
}

#[test]
fn expected_types_and_explicit_arguments_agree_or_conflict() {
    let (out, _) = check_fails(
        &format!(
            "{NODES}fn main() {{\n    let a: Node<Msg> = text(\"x\")\n    let b = text<Msg>(\"y\")\n    let c: Node<Msg> = b\n    let d: Node<Msg> = button(\"z\", Other.X)\n}}\n"
        ),
        "conflict",
    );
    assert!(out.contains("E4001"), "{out}");
    assert_eq!(out.matches("error[").count(), 1, "{out}");
    assert!(out.contains("main.avo:31:"), "{out}");
    assert!(out.contains("Node<Other>"), "{out}");
}

#[test]
fn library_bounds_call_the_app_implementations_in_every_backend() {
    let dir = scratch("p10");
    write(
        &dir.join("Avocet.toml"),
        "[workspace]\nmembers = [\"lib\", \"app\"]\n",
    );
    write(
        &dir.join("lib/Avocet.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    write(
        &dir.join("lib/src/lib.avo"),
        "pub trait Named {\n    fn name(self) -> str\n}\n\npub struct Tag {\n    pub label: str\n}\n\nimpl Named for Tag {\n    fn name(self) -> str {\n        return self.label\n    }\n}\n\npub fn first_name<T: Named>(x: T) -> str {\n    return x.name()\n}\n",
    );
    write(
        &dir.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n",
    );
    write(
        &dir.join("app/src/main.avo"),
        "use lib\n\nstruct User {\n    id: i64\n}\n\nimpl lib.Named for User {\n    fn name(self) -> str {\n        return \"user{self.id}\"\n    }\n}\n\nfn local_name<T: lib.Named>(x: T) -> str {\n    return x.name()\n}\n\ntest \"p10\" {\n    assert lib.first_name(lib.Tag { label: \"t\" }) == \"t\"\n    assert lib.first_name(User { id: 3 }) == \"user3\"\n    assert local_name(User { id: 4 }) == \"user4\"\n    assert local_name(lib.Tag { label: \"u\" }) == \"u\"\n}\n\nfn main() {\n    println(lib.first_name(User { id: 7 }))\n    println(local_name(lib.Tag { label: \"x\" }))\n}\n",
    );
    let manifest = dir.join("Avocet.toml");
    for (backend, stdout) in every_backend(
        &["--manifest-path".as_ref(), manifest.as_os_str()],
        &dir,
        "1 passed; 0 failed",
    ) {
        assert_eq!(stdout, "user7\nx\n", "{backend}");
    }
}
