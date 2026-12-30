//! The native build with the host's own C compiler: keys, checks before reuse, publishing,
//! several processes, and processes that end in the middle of a build.

use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use avocet_pkg::{
    BuiltLibrary, NativeBuildUnit, NativeLanguage, TargetOs, resolve_workspace_offline,
};

use super::cache::Fields;
use super::headers::{parse_make_rule, parse_source_dependencies};
use super::{Builder, LibraryFiles, Notes, Toolchain, build_native_libraries, check_target};

type Hook = Box<dyn FnMut(&str)>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// Calls the hook of this thread's test.
pub(super) fn fault(point: &str) {
    let hook = HOOK.with_borrow_mut(Option::take);
    if let Some(mut hook) = hook {
        hook(point);
        HOOK.with_borrow_mut(|slot| *slot = Some(hook));
    }
}

fn set_hook(hook: impl FnMut(&str) + 'static) {
    HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
}

/// Whether this host can build C sources.
fn has_toolchain() -> bool {
    has_compilers(&[NativeLanguage::C])
}

/// Whether this host can build sources of `languages`. CI sets a variable that makes a missing
/// compiler fail.
fn has_compilers(languages: &[NativeLanguage]) -> bool {
    if cfg!(target_os = "macos") {
        return false;
    }
    match Toolchain::find_languages(languages) {
        Ok(_) => true,
        Err(err) => {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_NATIVE").is_none(),
                "{err}"
            );
            false
        }
    }
}

const HEADER: &str = "#include \"value.h\"\n#ifdef _WIN32\n#define API __declspec(dllexport)\n#else\n#define API\n#endif\nAPI int answer(void);\n";

/// A workspace whose member `app` depends on the package `sys`, in a directory with a space and
/// non-ASCII letters.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .join(format!("avocet native {name} {}", std::process::id()))
            .join("한글");
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let tree = Self { root };
        tree.write(
            "app/Avocet.toml",
            "[package]\nname = \"app\"\n\n[dependencies]\nsys = { path = \"../sys\" }\n",
        );
        for package in ["app", "sys"] {
            tree.write(
                &format!("{package}/src/lib.avo"),
                "pub fn f() -> i64 {\n    return 1\n}\n",
            );
        }
        tree.declare("");
        tree.write("sys/c/answer.h", HEADER);
        tree.write("sys/c/value.h", "#define VALUE 1\n");
        tree.write(
            "sys/c/answer.c",
            "#include <stdio.h>\n#include \"answer.h\"\nint more(void);\nint answer(void) { return VALUE + more() + (int)(sizeof(FILE) - sizeof(FILE)); }\n",
        );
        // The same file name in another directory.
        tree.write("sys/c/more/answer.c", "int more(void) { return 1; }\n");
        tree
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn declare(&self, extra: &str) {
        self.write("sys/Avocet.toml", &format!("[package]\nname = \"sys\"\n\n[[native.build]]\nname = \"answer\"\nlanguage = \"c\"\nkind = \"shared\"\nsources = [\"c/answer.c\", \"c/more/answer.c\"]\n{extra}"));
    }

    fn units(&self) -> Vec<NativeBuildUnit> {
        resolve_workspace_offline(&self.root.join("app/Avocet.toml"))
            .unwrap()
            .native_builds(TargetOs::host())
            .unwrap()
    }

    fn app(&self) -> PathBuf {
        self.units();
        self.root.join("app")
    }

    fn builder(&self, release: bool) -> Builder {
        Builder {
            native_dir: self.app().join(".avocet/build/native"),
            toolchain: Toolchain::find(&self.units()).unwrap(),
            release,
            notes: Notes::Messages,
        }
    }

    /// Builds the library and says whether the existing one was used.
    fn build(&self) -> Result<(BuiltLibrary, bool), String> {
        build_one(&self.builder(false), &self.units()[0])
    }

    fn reused(&self) -> bool {
        self.build().unwrap().1
    }

    fn staging(&self) -> usize {
        let staging = self.root.join("app/.avocet/build/native/staging");
        let mut count = 0;
        for variant in fs::read_dir(staging).into_iter().flatten().flatten() {
            count += fs::read_dir(variant.path()).unwrap().count();
        }
        count
    }

    /// Every file of the package with its contents.
    fn package_files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut names = Vec::new();
        super::headers::list_files(&self.root.join("sys"), &mut names).unwrap();
        names.sort();
        names
            .into_iter()
            .map(|name| {
                let bytes = fs::read(self.root.join("sys").join(&name)).unwrap();
                (name, bytes)
            })
            .collect()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.root.parent().unwrap());
    }
}

fn build_one(builder: &Builder, unit: &NativeBuildUnit) -> Result<(BuiltLibrary, bool), String> {
    let (mut built, times) = builder.build(std::slice::from_ref(unit))?;
    Ok((built.libraries.remove(0), times[0].is_none()))
}

/// Loads the library and calls `answer`.
#[allow(unsafe_code)]
fn answer(library: &BuiltLibrary) -> i32 {
    // SAFETY: the library was built from this file's C sources, which declare `int answer(void)`
    // and have no initializers.
    unsafe {
        let library = libloading::Library::new(&library.runtime_path).unwrap();
        let function: libloading::Symbol<unsafe extern "C" fn() -> i32> =
            library.get(b"answer\0").unwrap();
        function()
    }
}

#[test]
fn a_library_is_built_outside_the_package_and_reused() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("reuse");
    let before = tree.package_files();
    let (built, reused) = tree.build().unwrap();
    assert!(!reused);
    assert_eq!(answer(&built), 2);
    let dir = tree.root.join("app/.avocet/build/native/sys");
    let variant = format!("{}-debug", super::host_triple());
    let file = LibraryFiles::new("answer", false).runtime;
    assert_eq!(built.runtime_path, dir.join(variant).join(file));
    assert!(built.link_path.is_file());
    let (again, reused) = tree.build().unwrap();
    assert!(reused);
    assert_eq!(again, built);
    // Release is a separate library; the debugger's file belongs to Debug.
    let (release, reused) = build_one(&tree.builder(true), &tree.units()[0]).unwrap();
    assert!(!reused);
    assert_ne!(release.result_key, built.result_key);
    assert_eq!(answer(&release), 2);
    let symbols =
        |library: &BuiltLibrary| library.runtime_path.with_file_name("answer.pdb").exists();
    assert_eq!((symbols(&built), symbols(&release)), (cfg!(windows), false));

    assert_eq!(tree.package_files(), before);
    assert_eq!(tree.staging(), 0);
}

#[test]
fn every_input_change_builds_again() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("inputs");
    assert_eq!(answer(&tree.build().unwrap().0), 2);
    let source = fs::read_to_string(tree.root.join("sys/c/answer.c")).unwrap();

    // A header that another header includes.
    tree.write("sys/c/value.h", "#define VALUE 5\n");
    assert_eq!(answer(&tree.build().unwrap().0), 6);
    // Only the last library is kept, so going back builds it again, at the same path.
    let files = |library: &BuiltLibrary| {
        fs::read_dir(library.runtime_path.parent().unwrap())
            .unwrap()
            .count()
    };
    let count = files(&tree.build().unwrap().0);
    tree.write("sys/c/value.h", "#define VALUE 1\n");
    let (first, reused) = tree.build().unwrap();
    assert!(!reused);
    assert_eq!(answer(&first), 2);
    assert_eq!(files(&first), count);

    tree.write("sys/c/answer.h", &format!("{HEADER}/* changed */\n"));
    assert!(!tree.reused());
    tree.write("sys/c/answer.c", &source.replace("VALUE +", "10 * VALUE +"));
    assert_eq!(answer(&tree.build().unwrap().0), 11);

    tree.declare("defines = [\"UNUSED\"]\n");
    assert!(!tree.reused());
    tree.declare("standard = \"c17\"\n");
    assert!(!tree.reused());

    // A new header that the compiler finds before the one it used.
    tree.write("sys/late/value.h", "#define VALUE 1\n");
    tree.write("sys/early/unrelated.h", "");
    tree.write(
        "sys/c/answer.h",
        &HEADER.replace("\"value.h\"", "<value.h>"),
    );
    tree.declare("include-dirs = [\"early\", \"late\"]\n");
    assert_eq!(answer(&tree.build().unwrap().0), 11);
    assert!(tree.reused());
    tree.write("sys/early/value.h", "#define VALUE 2\n");
    assert_eq!(answer(&tree.build().unwrap().0), 21);
}

#[test]
fn dependencies_may_not_include_files_of_other_directories() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("outside");
    tree.write("shared.h", "#define VALUE 7\n");
    tree.write("sys/c/value.h", "#include \"../../shared.h\"\n");
    let err = tree.build().unwrap_err();
    assert!(err.starts_with("NATIVE_INPUT_OUTSIDE_PACKAGE"), "{err}");
    assert!(err.contains("'sys'") && err.contains("shared.h"), "{err}");
    assert_eq!(tree.staging(), 0);

    // A workspace member may, and the file is tracked.
    let mut unit = tree.units().remove(0);
    unit.confined = false;
    let builder = tree.builder(false);
    assert_eq!(answer(&build_one(&builder, &unit).unwrap().0), 8);
    assert!(build_one(&builder, &unit).unwrap().1);
    tree.write("shared.h", "#define VALUE 8\n");
    assert_eq!(answer(&build_one(&builder, &unit).unwrap().0), 9);
}

#[test]
fn damaged_results_are_built_again() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("damage");
    let (built, _) = tree.build().unwrap();
    let info = built.runtime_path.with_file_name("answer.build-info.json");
    let intact = fs::read_to_string(&info).unwrap();
    let edited = intact.replace(&built.result_key, &"0".repeat(64));
    assert_ne!(edited, intact);
    let damage: [(&str, &dyn Fn()); 5] = [
        ("library contents", &|| {
            fs::write(&built.runtime_path, "x").unwrap();
        }),
        ("no library", &|| {
            fs::remove_file(&built.link_path).unwrap();
        }),
        ("cut info", &|| {
            fs::write(&info, &intact[..intact.len() / 2]).unwrap();
        }),
        ("edited info", &|| {
            fs::write(&info, &edited).unwrap();
        }),
        ("no info", &|| {
            fs::remove_file(&info).unwrap();
        }),
    ];
    for (what, apply) in damage {
        apply();
        let (again, reused) = tree.build().unwrap();
        assert!(!reused, "{what}");
        assert_eq!(again.runtime_path, built.runtime_path, "{what}");
        assert_eq!(answer(&again), 2, "{what}");
        assert!(tree.reused(), "{what}");
    }
    assert_eq!(tree.staging(), 0);
}

#[test]
fn inputs_that_change_during_the_build_are_not_published() {
    if !has_toolchain() {
        return;
    }
    for file in ["sys/c/answer.c", "sys/c/value.h", "sys/c/new.h"] {
        let tree = Tree::new("changing");
        let path = tree.root.join(file);
        let changed = path.clone();
        let mut calls = 0;
        set_hook(move |point| {
            calls += 1;
            if point == "compile" && calls == 1 {
                let old = fs::read_to_string(&changed).unwrap_or_default();
                fs::write(&changed, format!("{old}/* edited */\n")).unwrap();
            }
        });
        let err = tree.build().unwrap_err();
        HOOK.with_borrow_mut(Option::take);
        assert!(err.starts_with("NATIVE_INPUT_CHANGED"), "{file}: {err}");
        assert!(err.contains("package 'sys'"), "{file}: {err}");
        assert!(!tree.reused(), "{file}");

        // The files of a Git dependency never change. A new file counts only when it appears.
        if file.ends_with("new.h") {
            fs::remove_file(&path).unwrap();
        }
        let mut unit = tree.units().remove(0);
        unit.source_id = avocet_pkg::NativeSourceId::Git {
            url: "https://example.com/sys".into(),
            rev: "0".repeat(40),
        };
        set_hook(move |_| {
            let old = fs::read_to_string(&path).unwrap_or_default();
            fs::write(&path, format!("{old}/* again */\n")).unwrap();
        });
        let err = build_one(&tree.builder(false), &unit).unwrap_err();
        HOOK.with_borrow_mut(Option::take);
        assert!(err.starts_with("SOURCE_INTEGRITY"), "{file}: {err}");
    }
}

#[test]
fn tool_failures_show_the_tool_output() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("failures");
    let expect = |parts: &[&str]| {
        let err = tree.build().unwrap_err();
        assert!(
            err.starts_with("NATIVE_BUILD_FAILED: library 'answer' of package 'sys'"),
            "{err}"
        );
        for part in parts {
            assert!(err.contains(part), "{part}: {err}");
        }
        assert_eq!(tree.staging(), 0);
    };
    tree.write(
        "sys/c/more/answer.c",
        "int more(void) { return missing; }\n",
    );
    expect(&["missing", "한글"]);
    tree.write(
        "sys/c/more/answer.c",
        "int elsewhere(void);\nint more(void) { return elsewhere(); }\n",
    );
    expect(&["elsewhere"]);
    tree.write("sys/c/more/answer.c", "int more(void) { return 1; }\n");
    tree.declare("libs = [\"no_such_library_rfc29\"]\n");
    expect(&["no_such_library_rfc29"]);
    tree.declare("");
    if cfg!(windows) {
        tree.write(
            "sys/c/answer.h",
            &HEADER.replace("__declspec(dllexport)", ""),
        );
        expect(&["exports no symbols", "__declspec(dllexport)"]);
        tree.write("sys/c/answer.h", HEADER);
    }
    assert!(!tree.reused());
}

/// Not a test of its own: the processes of the tests below run it with the variables set.
#[test]
fn child_process() {
    let Some(root) = std::env::var_os("AVOCET_TEST_NATIVE_CHILD") else {
        return;
    };
    if let Ok(stop) = std::env::var("AVOCET_TEST_NATIVE_STOP") {
        set_hook(move |point| {
            if point == stop {
                std::process::exit(77);
            }
        });
    }
    // `Tree` removes its files when dropped, which only the parent may do.
    let tree = std::mem::ManuallyDrop::new(Tree {
        root: PathBuf::from(root),
    });
    let (library, reused) = tree.build().unwrap();
    assert_eq!(answer(&library), 2);
    println!("child: {}", if reused { "reused" } else { "built" });
}

fn child(tree: &Tree, stop: Option<&str>) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "native_build::tests::child_process",
            "--nocapture",
        ])
        .env("AVOCET_TEST_NATIVE_CHILD", &tree.root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(stop) = stop {
        command.env("AVOCET_TEST_NATIVE_STOP", stop);
    }
    command
}

#[test]
fn processes_building_the_same_library_share_one_result() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("processes");
    let children: Vec<_> = (0..4)
        .map(|_| child(&tree, None).spawn().unwrap())
        .collect();
    let mut built = 0;
    for running in children {
        let output = running.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(text.contains("child: "), "{text}");
        built += usize::from(text.contains("child: built"));
    }
    assert_eq!(built, 1);
    assert!(tree.reused());
    assert_eq!(tree.staging(), 0);
}

#[test]
fn a_build_that_was_cut_short_does_not_affect_the_next_one() {
    if !has_toolchain() {
        return;
    }
    for (stop, published) in [
        ("compile", false),
        ("publish", false),
        ("replace", false),
        ("published", true),
    ] {
        let tree = Tree::new(&format!("cut {stop}"));
        let output = child(&tree, Some(stop)).output().unwrap();
        assert_eq!(output.status.code(), Some(77), "{stop}: {output:?}");
        // `exit` runs no destructors: the directory stays, as after a kill.
        assert_eq!(tree.staging(), 1, "{stop}");
        let (library, reused) = tree.build().unwrap();
        assert_eq!(reused, published, "{stop}");
        assert_eq!(answer(&library), 2, "{stop}");

        // The same while an earlier library is replaced.
        tree.write("sys/c/value.h", "#define VALUE 5\n");
        assert_eq!(answer(&tree.build().unwrap().0), 6, "{stop}");
        tree.write("sys/c/value.h", "#define VALUE 1\n");
        let output = child(&tree, Some(stop)).output().unwrap();
        assert_eq!(output.status.code(), Some(77), "{stop}: {output:?}");
        let (library, reused) = tree.build().unwrap();
        assert_eq!(reused, published, "{stop}");
        assert_eq!(answer(&library), 2, "{stop}");
        // A build removes what the ended ones left.
        tree.write("sys/c/value.h", "#define VALUE 5\n");
        assert_eq!(answer(&tree.build().unwrap().0), 6, "{stop}");
        assert_eq!(tree.staging(), 0, "{stop}");
    }
}

/// A command that uses a library keeps it; another one that has to replace it waits and says so.
#[test]
fn a_library_is_not_replaced_while_a_command_uses_it() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("waiting");
    let builder = tree.builder(false);
    let (used, _) = builder.build(&tree.units()).unwrap();
    let digest = |library: &BuiltLibrary| super::cache::file_digest(&library.runtime_path).unwrap();
    let before = digest(&used.libraries[0]);
    // Commands that need no change use it at the same time.
    let output = child(&tree, None).output().unwrap();
    assert!(output.status.success(), "{output:?}");

    tree.write("sys/c/answer.h", &format!("{HEADER}/* changed */\n"));
    let mut waiting = child(&tree, None).spawn().unwrap();
    let mut said = String::new();
    BufReader::new(waiting.stderr.as_mut().unwrap())
        .read_line(&mut said)
        .unwrap();
    assert!(
        said.starts_with("note: waiting for another avocet"),
        "{said}"
    );
    assert_eq!(digest(&used.libraries[0]), before);
    assert!(waiting.try_wait().unwrap().is_none());
    drop(used);
    let output = waiting.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("child: built"), "{output:?}");
    assert!(tree.reused());
}

/// A program that loaded a library from this directory does not stop a build.
#[test]
#[allow(unsafe_code)]
fn a_loaded_library_is_moved_aside() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("loaded");
    let (library, _) = tree.build().unwrap();
    // SAFETY: as in `answer`.
    let loaded = unsafe { libloading::Library::new(&library.runtime_path) }.unwrap();
    tree.write("sys/c/value.h", "#define VALUE 5\n");
    assert!(!tree.reused());
    // SAFETY: as in `answer`.
    let old = unsafe {
        let function: libloading::Symbol<unsafe extern "C" fn() -> i32> =
            loaded.get(b"answer\0").unwrap();
        function()
    };
    assert_eq!(old, 2);
    drop(loaded);
    assert_eq!(answer(&tree.build().unwrap().0), 6);
    tree.write("sys/c/value.h", "#define VALUE 1\n");
    assert_eq!(answer(&tree.build().unwrap().0), 2);
    assert_eq!(tree.staging(), 0);
}

#[test]
fn option_variables_do_not_reach_the_tools() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("environment");
    let unit = tree.units().remove(0);
    let builder = tree.builder(false);
    let plan = builder.plan(&unit, &LibraryFiles::new("answer", false));
    for run in plan.compiles.iter().chain([&plan.link]) {
        let command = run.command(Path::new("/"));
        for name in [
            "CL",
            "_CL_",
            "LINK",
            "_LINK_",
            "CPATH",
            "C_INCLUDE_PATH",
            "LIBRARY_PATH",
        ] {
            assert!(
                command
                    .get_envs()
                    .any(|(key, value)| key == name && value.is_none()),
                "{name}"
            );
        }
    }
    // With the variables set, a process gets the result of one without them.
    let (built, _) = build_one(&builder, &unit).unwrap();
    let output = child(&tree, None)
        .env("CL", "/DVALUE=9")
        .env("_CL_", "/DVALUE=9")
        .env("LINK", "/NOENTRY")
        .env("CPATH", tree.root.join("sys/c"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("child: reused"), "{output:?}");
    fs::remove_dir_all(built.runtime_path.parent().unwrap()).unwrap();
    let output = child(&tree, None)
        .env("CL", "/DVALUE=9")
        .env("LINK", "/NOENTRY")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("child: built"), "{output:?}");
}

#[test]
fn unsupported_targets_are_reported_only_when_an_item_applies() {
    let tree = Tree::new("targets");
    let units = tree.units();
    check_target(&[], Some("riscv64gc-unknown-linux-gnu")).unwrap();
    let err = check_target(&units, Some("riscv64gc-unknown-linux-gnu")).unwrap_err();
    assert!(err.starts_with("NATIVE_TARGET_UNSUPPORTED"), "{err}");
    assert!(err.contains("'sys'") && err.contains("riscv64gc"), "{err}");
    let host = check_target(&units, None);
    assert_eq!(host.is_err(), cfg!(target_os = "macos"), "{host:?}");
    // Without items no tool is looked for.
    let none = build_native_libraries(&tree.root, &[], false, Notes::Messages).unwrap();
    assert!(none.libraries.is_empty() && none.lock.is_none());
}

#[test]
fn make_rules_are_read_with_their_escapes() {
    let parse = |rule: &str| parse_make_rule(rule.as_bytes());
    assert_eq!(
        parse("0.o: /src/a\\ b.c /inc/x\\ y.h \\\n /inc/cash$$.h /inc/h\\#.h \\\r\n  /inc/back\\slash.h /inc/two\\\\\\ .h\n\n/inc/phony.h:\n").unwrap(),
        [
            "/inc/x y.h",
            "/inc/cash$.h",
            "/inc/h#.h",
            "/inc/back\\slash.h",
            "/inc/two\\ .h"
        ]
        .map(PathBuf::from)
    );
    assert_eq!(parse("0.o: a.c").unwrap(), Vec::<PathBuf>::new());
    assert!(parse("").is_err());
    assert!(parse("0.o: \n").is_err());
}

#[test]
fn msvc_dependency_files_are_read() {
    let text = "\u{feff}{\"Version\":\"1.2\",\"Data\":{\"Source\":\"c:\\\\a.c\",\"Includes\":[\"c:\\\\한글\\\\x.h\"]}}";
    assert_eq!(
        parse_source_dependencies(text.as_bytes()).unwrap(),
        [PathBuf::from("c:\\한글\\x.h")]
    );
    assert!(parse_source_dependencies(b"{\"Data\":{}}").is_err());
    assert!(parse_source_dependencies(b"not json").is_err());
}

#[test]
fn keys_separate_their_fields() {
    let key = |fields: &[&str]| {
        let mut hash = Fields::new("test");
        for field in fields {
            hash.add(field);
        }
        hash.finish()
    };
    assert_eq!(key(&["ab", "c"]), key(&["ab", "c"]));
    assert_ne!(key(&["ab", "c"]), key(&["a", "bc"]));
    assert_ne!(key(&["ab"]), key(&["ab", ""]));
}

const CPP_HEADER: &str = "#ifdef _WIN32\n#define API __declspec(dllexport)\n#else\n#define API\n#endif\n#ifdef __cplusplus\nextern \"C\" {\n#endif\nAPI int answer(void);\nint part(void);\n#ifdef __cplusplus\n}\n#endif\n";

/// Turns the package `sys` into a C++ library with a C source. `answer()` adds 1 from a template
/// in a header, 1 from the C source and 1 from an exception that is caught in the library.
fn write_cpp(tree: &Tree, extra: &str) {
    tree.write("sys/Avocet.toml", &format!("[package]\nname = \"sys\"\n\n[[native.build]]\nname = \"answer\"\nlanguage = \"cpp\"\nkind = \"shared\"\nsources = [\"c/answer.cpp\", \"c/more/answer.cc\", \"c/part.c\"]\n{extra}"));
    tree.write("sys/c/answer.h", CPP_HEADER);
    tree.write(
        "sys/c/value.hpp",
        "#pragma once\ntemplate <class T> T value() { return T(1); }\n",
    );
    tree.write(
        "sys/c/answer.cpp",
        "#include \"answer.h\"\n#include \"value.hpp\"\n#include <mutex>\n#include <stdexcept>\n#include <string>\n#include <vector>\nint thrown(const std::string &text);\nint answer(void) {\n    static std::mutex lock;\n    std::lock_guard<std::mutex> guard(lock);\n    std::vector<int> all{value<int>(), part()};\n    try { all.push_back(thrown(\"x\")); } catch (const std::runtime_error &e) { all.push_back(int(std::string(e.what()).size())); }\n    int sum = 0;\n    for (int one : all) sum += one;\n    return sum;\n}\n",
    );
    tree.write(
        "sys/c/more/answer.cc",
        "#include <stdexcept>\n#include <string>\nint thrown(const std::string &text) { throw std::runtime_error(text); }\n",
    );
    tree.write(
        "sys/c/part.c",
        "#ifdef __cplusplus\n#error compiled as C++\n#endif\n#if __STDC_VERSION__ != 201112L\n#error not C11\n#endif\n#include \"answer.h\"\nint part(void) { return 1; }\n",
    );
}

#[test]
fn a_cpp_library_takes_c_sources_and_is_tracked() {
    if !has_compilers(&[NativeLanguage::C, NativeLanguage::Cpp]) {
        return;
    }
    let tree = Tree::new("cpp");
    write_cpp(&tree, "");
    let before = tree.package_files();
    let (built, reused) = tree.build().unwrap();
    assert!(!reused);
    assert_eq!(answer(&built), 3);
    assert!(tree.reused());
    let (release, _) = build_one(&tree.builder(true), &tree.units()[0]).unwrap();
    assert_eq!(answer(&release), 3);
    assert_eq!(tree.package_files(), before);

    // The C++ runtime is a shared library, as the C runtime is.
    let bytes = fs::read(&release.runtime_path).unwrap();
    let runtime: &[u8] = if cfg!(windows) {
        b"MSVCP140.dll"
    } else {
        b"libstdc++.so"
    };
    assert!(bytes.windows(runtime.len()).any(|part| part == runtime));

    // A header of a C++ source, and the C source.
    let header = fs::read_to_string(tree.root.join("sys/c/value.hpp")).unwrap();
    tree.write("sys/c/value.hpp", &header.replace("T(1)", "T(5)"));
    assert_eq!(answer(&tree.build().unwrap().0), 7);
    let part = fs::read_to_string(tree.root.join("sys/c/part.c")).unwrap();
    tree.write("sys/c/part.c", &part.replace("return 1", "return 10"));
    assert_eq!(answer(&tree.build().unwrap().0), 16);
    assert!(tree.reused());
}

#[test]
fn cpp_sources_use_the_declared_standard() {
    if !has_compilers(&[NativeLanguage::C, NativeLanguage::Cpp]) {
        return;
    }
    let tree = Tree::new("cpp standard");
    for (extra, version) in [
        ("", "201703L"),
        ("standard = \"c++17\"\n", "201703L"),
        ("standard = \"c++20\"\n", "202002L"),
    ] {
        write_cpp(&tree, extra);
        let source = fs::read_to_string(tree.root.join("sys/c/answer.cpp")).unwrap();
        tree.write(
            "sys/c/answer.cpp",
            &format!("static_assert(__cplusplus == {version});\n{source}"),
        );
        assert_eq!(answer(&tree.build().unwrap().0), 3, "{extra}");
    }
    // Code that is not C++17 is an error for every compiler.
    write_cpp(&tree, "");
    tree.write(
        "sys/c/more/answer.cc",
        "template <class T> concept Any = true;\n",
    );
    let err = tree.build().unwrap_err();
    assert!(err.starts_with("NATIVE_BUILD_FAILED"), "{err}");
    assert!(err.contains("answer.cc"), "{err}");
}

#[test]
fn a_cpp_item_does_not_change_the_key_of_a_c_library() {
    if !has_compilers(&[NativeLanguage::C, NativeLanguage::Cpp]) {
        return;
    }
    let tree = Tree::new("both languages");
    assert!(!tree.build().unwrap().1);
    let other = Tree::new("cpp beside c");
    write_cpp(&other, "");
    let mut units = tree.units();
    units.extend(other.units());
    let mut builder = tree.builder(false);
    builder.toolchain = Toolchain::find(&units).unwrap();
    assert!(build_one(&builder, &units[0]).unwrap().1);
}

#[cfg(windows)]
#[test]
fn a_cpp_library_without_exports_says_how_to_export() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("cpp exports");
    write_cpp(&tree, "");
    tree.write(
        "sys/c/answer.h",
        &CPP_HEADER.replace("__declspec(dllexport)", ""),
    );
    let err = tree.build().unwrap_err();
    assert!(
        err.contains("`extern \"C\" __declspec(dllexport)`"),
        "{err}"
    );
}
