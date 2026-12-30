use std::{
    io::Write,
    process::{Command, Stdio},
};

// Conditions from the reported clang comparison, kept verbatim for regression coverage.
const CONDITIONS: &[&str] = &[
    "defined(__linux__)",
    "defined(__unix__)",
    "defined(WIN32)",
    "defined(_WIN64)",
    "defined(__x86_64)",
    "defined(__amd64__)",
    "defined(_M_AMD64)",
    "defined(_LP64)",
    "defined(__LP64__)",
    "defined(__GNUC__)",
    "__GNUC__ >= 4",
    "defined(_MSC_VER)",
    "defined(__clang__)",
    "__BYTE_ORDER__ == __ORDER_BIG_ENDIAN__",
    "__BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__",
    "__SIZEOF_SIZE_T__ == 8",
    "__SIZEOF_SHORT__ == 2",
    "__SIZEOF_WCHAR_T__ == 2",
    "INC UINTPTR_MAX > 0xffffffff",
    "INC UINTPTR_MAX == 0xffffffffffffffff",
    "INC SIZE_MAX > 0xffffffffu",
    "LIM INT_MAX == 2147483647",
    "LIM LONG_MAX > 2147483647",
    "LIM CHAR_BIT == 8",
    "__has_include(<stdint.h>)",
    "defined(__has_include)",
    "defined(__has_attribute)",
    "__STDC_VERSION__ >= 199901L",
    "__STDC_VERSION__ >= 202311L",
    "-1 > 0u",
    "(2 || 1/0)",
    "~0u == 0xffffffffffffffff",
    "1 ? 2 : 0",
    "'A' == 65",
    "RAW #if(1)",
    "RAW #if!defined(ZZ)",
    "RAW # if 1",
    "RAW #ifdef __linux__ /* c */",
    "RAW #if defined __linux__ && \\\n 1",
    "RAW #if 0\n#elif(1)",
    "RAW #if 0\n#elifdef _WIN32",
    "INC defined(UINT64_MAX) && UINT64_MAX == 0xffffffffffffffffu",
    "INC INTPTR_MAX == INT64_MAX",
    "LIM ULONG_MAX == 0xffffffffUL",
    "LIM UINT_MAX > 0xffff",
    "LIM LLONG_MAX > 0",
    "LIM SCHAR_MIN < 0",
    "LIM CHAR_MIN < 0",
    "INC WCHAR_MAX > 0xffff",
    "__has_attribute(packed)",
    "__GNUC__ > 4 || (__GNUC__ == 4 && __GNUC_MINOR__ >= 2)",
    "_MSC_VER >= 1900",
    "defined(__APPLE__)",
    "defined(__aarch64__)",
    "defined(__arm64__)",
    "__riscv_xlen == 64",
    "defined(_M_ARM64)",
    "defined(__WCHAR_UNSIGNED__)",
    "defined(__CHAR_UNSIGNED__)",
    "defined(__STDC_NO_THREADS__)",
    "__SIZEOF_LONG_DOUBLE__ == 16",
    "__SIZEOF_INT128__ == 16",
    "(-1)/2u > 1",
    "1 << 3 == 8",
    "(3 > 2) == 1",
    "defined __x86_64__ || defined(__aarch64__)",
    "(-1 >> 1) == -1",
    "5 % 3 == 2",
    "!defined(FOO) && !FOO",
    "0x7fffffffffffffff + 0 > 0",
];

fn clang() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("AVOCET_LLVM_CLANG") {
        candidates.push(path);
    }
    candidates.push("clang".into());
    if cfg!(windows) {
        candidates.push("C:/Program Files/LLVM/bin/clang.exe".into());
    }
    for path in candidates {
        if Command::new(&path)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Some(path);
        }
    }
    assert!(
        std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "clang is required"
    );
    None
}

/// The rows of the predefined macro table for `target`: name, stability and replacement.
fn table_rows(target: &str) -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    include_str!("../src/clang_predefined.txt")
        .lines()
        .filter_map(move |line| {
            let mut fields = line.splitn(4, '\t');
            (fields.next()? == target).then_some(())?;
            Some((fields.next()?, fields.next()?, fields.next().unwrap_or("")))
        })
}

#[test]
fn reported_conditions_match_clang_for_each_target() {
    let Some(clang) = clang() else { return };
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ];
    let dir = std::env::temp_dir().join(format!("avocet_clang_conditions_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("condition.h");
    let mut differences = Vec::new();
    for target in targets {
        let release_dependent: Vec<_> = table_rows(target)
            .filter(|(_, kind, _)| matches!(*kind, "v" | "p"))
            .map(|(name, _, _)| name)
            .collect();
        for original in CONDITIONS {
            let (pre, c) = if let Some(c) = original.strip_prefix("INC ") {
                ("#include <stdint.h>\n", c)
            } else if let Some(c) = original.strip_prefix("LIM ") {
                ("#include <limits.h>\n", c)
            } else {
                ("", *original)
            };
            let directive = c
                .strip_prefix("RAW ")
                .map_or_else(|| format!("#if {c}"), str::to_string);
            let source = format!("{pre}{directive}\n#define R 1\n#else\n#define R 2\n#endif\n");
            std::fs::write(&path, &source).unwrap();
            let actual = avocet_ffi::load_c_header_for(&path, &[], Some(target));
            let mut command = Command::new(&clang);
            command.args([
                "-target",
                &target.replace("riscv64gc", "riscv64"),
                "-std=c17",
                "-x",
                "c",
                "-E",
                "-P",
                "-",
            ]);
            if !target.contains("windows") {
                command.arg("-ffreestanding");
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            write!(child.stdin.take().unwrap(), "{source}\nRES R\n").unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "clang {target}: {original}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout = String::from_utf8(output.stdout).unwrap();
            let expected: i64 = stdout
                .lines()
                .find_map(|s| s.trim().strip_prefix("RES "))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            match actual {
                Ok(header) if header.constant("R") == Some(expected) => {}
                // The answer depends on the compiler release, so any answer would be a guess.
                Err(_) if release_dependent.iter().any(|name| c.contains(name)) => {}
                other => differences.push(format!(
                    "{target}: {original}: clang={expected}, avocet={other:?}"
                )),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn missing_includes_never_define_cplusplus_and_are_named() {
    let c_only = "#include <missing_a.h>\n#ifdef __cplusplus\nextern \"C\" {\n#endif\nint f(void);\n#if defined(__cplusplus) || __cplusplus >= 201103L\n}\n#endif\n";
    let h = avocet_ffi::parse_c_header_for_triple(c_only, "x86_64-unknown-linux-gnu");
    assert!(h.scan_error.is_none(), "{:?}", h.scan_error);
    assert!(h.function("f").is_some());

    let unknown = "#include <missing_a.h>\n#include \"missing_b.h\"\n#if FEATURE\nint yes(void);\n#else\nint no(void);\n#endif\n#include <later.h>\n";
    let h = avocet_ffi::parse_c_header_for_triple(unknown, "x86_64-unknown-linux-gnu");
    let error = h.scan_error.expect("FEATURE is unknown");
    assert!(
        error.contains("headers not found: <missing_a.h>, \"missing_b.h\"")
            && !error.contains("later.h"),
        "{error}"
    );
}

#[test]
fn platform_macros_stay_known_after_a_missing_include() {
    let targets = [
        ("x86_64-pc-windows-msvc", 1),
        ("aarch64-pc-windows-msvc", 1),
        ("x86_64-unknown-linux-gnu", 2),
        ("aarch64-unknown-linux-gnu", 2),
        ("aarch64-apple-darwin", 2),
        ("riscv64gc-unknown-linux-gnu", 2),
        ("wasm32-wasip2", 2),
    ];
    let export = "#ifdef _WIN32\n#define API __declspec(dllexport)\n#define R 1\n#else\n#define API\n#define R 2\n#endif\nAPI int f(int x);\n";
    for (target, expected) in targets {
        for include in ["<stdbool.h>", "<stdio.h>", "\"config.h\""] {
            let source = format!("#include {include}\n{export}");
            let h = avocet_ffi::parse_c_header_for_triple(&source, target);
            assert_eq!(
                h.constant("R"),
                Some(expected),
                "{target}: {include}: {:?}",
                h.scan_error
            );
            assert!(h.function("f").is_some(), "{target}: {include}");
        }
    }
    let linux = "x86_64-unknown-linux-gnu";
    let missing = "#include <missing.h>\n";
    for (source, expected) in [
        ("#if defined(_MSC_VER) && _MSC_VER >= 1900", Some(2)),
        ("#if defined(__APPLE__) || defined(__aarch64__)", Some(2)),
        ("#if __riscv_xlen == 64", Some(2)),
        ("#if defined(__linux__) && defined(__GNUC__)", Some(1)),
        // A header may define these.
        ("#ifdef FEATURE", None),
        ("#ifdef __GLIBC__", None),
        ("#ifdef WIN32", None),
        // The missing header does not change what depends on options.
        ("#ifdef __AVX2__", None),
        // A visible definition still counts.
        ("#define _WIN32 1\n#ifdef _WIN32", Some(1)),
    ] {
        let full = format!("{missing}{source}\n#define R 1\n#else\n#define R 2\n#endif\n");
        let h = avocet_ffi::parse_c_header_for_triple(&full, linux);
        assert_eq!(h.constant("R"), expected, "{source}: {:?}", h.scan_error);
        assert_eq!(h.scan_error.is_some(), expected.is_none(), "{source}");
    }
}

#[test]
fn headers_with_fixed_macros_match_clang() {
    let cases = [
        "#include <stdbool.h>\n#if defined(bool) && true && !false && __bool_true_false_are_defined",
        "#include <stdbool.h>\n#ifdef FEATURE",
        "#include <stdbool.h>\n#if bool",
        "#include <stdalign.h>\n#if defined(alignas) && defined(alignof) && __alignas_is_defined && __alignof_is_defined",
        "#include <stdnoreturn.h>\n#if defined(noreturn) && !defined(FEATURE)",
        "#include <iso646.h>\n#if (1 and 0) or not 0 and (6 bitand 3) not_eq (6 bitor 3) and (6 xor 3) == 5 and compl 0 == -1",
        "#include <iso646.h>\n#if defined(and_eq) && defined(or_eq) && defined(xor_eq) && !defined(FEATURE)",
        // Without the header these are ordinary identifiers in C17.
        "#if true || defined(bool)",
    ];
    let clang = clang();
    for target in [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ] {
        for (case, expected) in cases.iter().zip([1, 2, 2, 1, 1, 1, 1, 2]) {
            let source = format!("{case}\n#define R 1\n#else\n#define R 2\n#endif\n");
            let h = avocet_ffi::parse_c_header_for_triple(&source, target);
            assert!(
                h.scan_error.is_none(),
                "{target}: {case}: {:?}",
                h.scan_error
            );
            assert_eq!(h.constant("R"), Some(expected), "{target}: {case}");
            let Some(clang) = &clang else { continue };
            let mut child = Command::new(clang)
                .args([
                    "-target",
                    &target.replace("riscv64gc", "riscv64"),
                    "-std=c17",
                    "-ffreestanding",
                    "-w",
                    "-x",
                    "c",
                    "-E",
                    "-P",
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            write!(child.stdin.take().unwrap(), "{source}\nRES R\n").unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "clang {target}: {case}");
            assert!(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .lines()
                    .any(|line| line.trim() == format!("RES {expected}")),
                "clang {target}: {case}"
            );
        }
    }
}

#[test]
fn uncertain_versions_and_missing_includes_do_not_pick_a_branch() {
    let target = "x86_64-pc-windows-msvc";
    for (condition, expected) in [
        ("defined(_MSC_VER) && defined(__clang_major__)", Some(1)),
        ("_MSC_VER >= 1600", Some(1)),
        ("_MSC_VER < 1300", Some(2)),
        ("(_MSC_VER) >= (-1)", Some(1)),
        ("_MSC_VER >= 1930", None),
        ("_MSC_VER == 1930", None),
        ("__clang_major__ >= 17", Some(1)),
        ("__clang_major__ >= 99", None),
        ("(_MSC_VER >= 1930) && 0", Some(2)),
        ("(_MSC_VER >= 1930) || 1", Some(1)),
        ("__has_include(<not_found_avocet.h>)", None),
    ] {
        let src = format!("#if {condition}\n#define R 1\n#else\n#define R 2\n#endif\n");
        let header = avocet_ffi::parse_c_header_for_triple(&src, target);
        assert_eq!(
            header.constant("R"),
            expected,
            "{condition}: {:?}",
            header.scan_error
        );
        assert_eq!(
            header.scan_error.is_some(),
            expected.is_none(),
            "{condition}"
        );
    }
    let isa = avocet_ffi::parse_c_header_for_triple(
        "#ifdef __PIC__\nint yes(void);\n#else\nint no(void);\n#endif\n",
        "x86_64-unknown-linux-gnu",
    );
    assert!(isa.scan_error.is_some());
    let short_circuit = avocet_ffi::parse_c_header_for_triple(
        "#define F(x) (x)\n#if F(1) || 1\n#define R 1\n#else\n#define R 2\n#endif\n",
        target,
    );
    assert_eq!(short_circuit.constant("R"), Some(1));
    let dir = std::env::temp_dir().join(format!("avocet_missing_include_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("root.h");
    std::fs::write(dir.join("present.h"), "#define PRESENT 1\n").unwrap();
    std::fs::write(dir.join("angle.h"), "#define ANGLE 1\n").unwrap();
    std::fs::write(&root, "#include\"present.h\"\n#include<angle.h>\n#include<missing_avocet.h>\n#ifndef GUARD\n#define GUARD 1\n#endif\n#ifndef CONFIG\n#define CONFIG 7\n#endif\n#if PRESENT && ANGLE && CONFIG == 7\nint good(void);\n#endif\n").unwrap();
    let header =
        avocet_ffi::load_c_header_for(&root, std::slice::from_ref(&dir), Some(target)).unwrap();
    assert!(header.function("good").is_some());
    std::fs::write(
        &root,
        "#include <missing_avocet.h>\n#if FEATURE\nint yes(void);\n#else\nint no(void);\n#endif\n",
    )
    .unwrap();
    assert!(avocet_ffi::load_c_header_for(&root, &[], Some(target)).is_err());
    std::fs::write(&root, "#include <missing_avocet.h>\n#if FEATURE\nint same(void);\n#else\nint same(void);\n#endif\n").unwrap();
    assert!(
        avocet_ffi::load_c_header_for(&root, &[], Some(target))
            .unwrap()
            .function("same")
            .is_some()
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn conditional_layout_and_compiler_declarations_match_clang() {
    let Some(clang) = clang() else { return };
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ];
    let source = "#if __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__\ntypedef struct Record { int a; long b; } Record;\n#else\ntypedef struct Record { long b; int a; } Record;\n#endif\n#if defined(_MSC_VER)\n__pragma(warning(disable: 4996)) __declspec(dllimport) int __cdecl exported(int);\n#else\n__extension__ __attribute__((visibility(\"default\"))) int exported(int) __asm__(\"exported_alias\");\n__inline int inline_decl(int);\n#endif\n";
    for target in targets {
        let h = avocet_ffi::parse_c_header_for_triple(source, target);
        assert!(h.scan_error.is_none(), "{target}: {:?}", h.scan_error);
        assert!(h.function("exported").is_some(), "{target}");
        if !target.contains("windows") {
            assert!(h.function("inline_decl").is_some(), "{target}");
        }
        let layout = h.struct_layout("Record").unwrap();
        let assertions = format!(
            "{source}\n_Static_assert(sizeof(Record) == {}, \"size\");\n_Static_assert(_Alignof(Record) == {}, \"alignment\");\n_Static_assert(__builtin_offsetof(Record, b) == {}, \"offset\");\n",
            layout.size,
            layout.align,
            layout.fields.iter().find(|f| f.name == "b").unwrap().offset
        );
        let mut child = Command::new(&clang)
            .args([
                "-target",
                &target.replace("riscv64gc", "riscv64"),
                "-std=c17",
                "-x",
                "c",
                "-fsyntax-only",
                "-",
            ])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(assertions.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn translation_phases_chars_and_predefined_names() {
    let target = "x86_64-unknown-linux-gnu";
    let cases = [
        ("#if 1 /* a\n b */ && 0", 2),
        ("#if '\\x41' == 65", 1),
        ("#if '\\377' < 0", 1),
        ("#if '\\n' == 10 && '\\a' == 7 && '\\?' == 63", 1),
        ("#if 'AB' == 0x4142", 1),
        ("#if L'A' == 65 && u'A' == 65 && U'A' == 65", 1),
        (
            "#if defined(__ELF__) && defined(__INT64_TYPE__) && __LITTLE_ENDIAN__",
            1,
        ),
        ("%:if 1", 1),
        ("#define D defined(__linux__)\n#if D", 1),
        ("#if 1\\\n && 0", 2),
        ("#if 1 // comment \\\n && 0", 1),
        ("#define JOIN 1 /* a\n b */ + 1\n#if JOIN == 2", 1),
    ];
    for (condition, expected) in cases {
        let src = format!("{condition}\n#define R 1\n#else\n#define R 2\n#endif\n");
        let result = avocet_ffi::parse_c_header_for_triple(&src, target);
        assert_eq!(
            result.constant("R"),
            Some(expected),
            "{condition}: {:?}",
            result.scan_error
        );
    }
    for (target, condition) in [
        ("x86_64-unknown-linux-gnu", "defined(__PIC__)"),
        ("x86_64-pc-windows-msvc", "defined(__PIC__)"),
        ("aarch64-apple-darwin", "defined(__PIC__)"),
        ("x86_64-unknown-linux-gnu", "defined(__STRICT_ANSI__)"),
        ("x86_64-unknown-linux-gnu", "defined(__EXCEPTIONS)"),
        ("x86_64-pc-windows-msvc", "defined(__OPTIMIZE__)"),
        ("x86_64-pc-windows-msvc", "defined(__AVX2__)"),
        ("x86_64-pc-windows-msvc", "defined(_MT)"),
        ("x86_64-unknown-linux-gnu", "u8'A' == 65"),
    ] {
        let src = format!("#if {condition}\nint a(void);\n#else\nint b(void);\n#endif\n");
        assert!(
            avocet_ffi::parse_c_header_for_triple(&src, target)
                .scan_error
                .is_some(),
            "{target}: {condition}"
        );
    }
    let dir =
        std::env::temp_dir().join(format!("avocet_translation_phases_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("included.h"), "#define FROM_INCLUDE 7\n").unwrap();
    let path = dir.join("root.h");
    std::fs::write(&path, "#include /* start\n end */ \"included.h\"\n#define N 1 /* start\n end */ + 1\n#if 0\n#define R 0\n#else /* start\n end */\n#if N == 2 && FROM_INCLUDE == 7\n#define R 1\n#endif\n#endif\n").unwrap();
    let header = avocet_ffi::load_c_header_for(&path, &[], Some(target)).unwrap();
    assert_eq!(header.constant("R"), Some(1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn complete_macro_vocabulary_and_option_variations_match_clang() {
    use std::collections::BTreeMap;
    let Some(clang) = clang() else { return };
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ];
    for target in targets {
        let expected: BTreeMap<_, _> = table_rows(target)
            .map(|(name, kind, value)| (name, (kind, value)))
            .collect();
        let dump = |flags: &[&str]| {
            let mut cmd = Command::new(&clang);
            cmd.args([
                "-target",
                &target.replace("riscv64gc", "riscv64"),
                "-std=c17",
            ]);
            cmd.args(flags)
                .args(["-dM", "-E", "-x", "c", "-"])
                .stdin(Stdio::null());
            let out = cmd.output().unwrap();
            if !out.status.success() {
                return None;
            }
            let mut map = BTreeMap::new();
            for line in String::from_utf8(out.stdout).unwrap().lines() {
                let Some(rest) = line.strip_prefix("#define ") else {
                    continue;
                };
                let (head, value) = rest.split_once(' ').unwrap_or((rest, ""));
                let name = head.split('(').next().unwrap();
                map.insert(
                    name.to_owned(),
                    if head.contains('(') {
                        "__avocet_function_macro__".to_owned()
                    } else {
                        value.to_owned()
                    },
                );
            }
            Some(map)
        };
        let base = dump(&[]).unwrap();
        for (name, (kind, _)) in &expected {
            if matches!(*kind, "D" | "v") {
                assert!(
                    base.contains_key(*name),
                    "{target}: {name} is not defined by this clang, but the table marks it {kind}"
                );
            }
        }
        for (name, value) in &base {
            let Some((kind, recorded)) = expected.get(name.as_str()) else {
                eprintln!("new clang predefined macro for {target}: {name}");
                continue;
            };
            if *kind == "D"
                && !matches!(
                    name.as_str(),
                    "__clang_major__"
                        | "__clang_minor__"
                        | "__clang_patchlevel__"
                        | "__clang_version__"
                        | "__VERSION__"
                        | "_MSC_VER"
                        | "_MSC_FULL_VER"
                        | "_MSC_BUILD"
                )
            {
                assert_eq!(value, recorded, "{target}: {name}");
            }
        }
        let arch_flag = if target.starts_with("x86_64") {
            "-march=x86-64-v3"
        } else if target.starts_with("aarch64") {
            "-march=armv8.2-a"
        } else {
            "-march=rv64imac"
        };
        let mut changed = std::collections::BTreeSet::new();
        for flag in [
            "-std=gnu17",
            "-O2",
            "-fPIC",
            "-fno-pic",
            "-fexceptions",
            "-fno-exceptions",
            "-pthread",
            "-ffreestanding",
            arch_flag,
            // Clang rejects or ignores it for the other targets.
            "-mmacosx-version-min=11.0",
        ] {
            let Some(other) = dump(&[flag]) else { continue };
            for name in base.keys().chain(other.keys()) {
                if base.get(name) != other.get(name) {
                    changed.insert(name.clone());
                    if let Some((kind, _)) = expected.get(name.as_str()) {
                        assert!(
                            matches!(*kind, "P" | "p")
                                || (matches!(*kind, "V" | "v")
                                    && base.contains_key(name)
                                    && other.contains_key(name)),
                            "{target}: {flag} changes {name} but table marks {kind}"
                        );
                    } else {
                        eprintln!("new option-dependent macro for {target}: {name}");
                    }
                }
            }
        }
        for (name, (kind, _)) in &expected {
            if *kind == "P" || *kind == "V" {
                if matches!(*name, "__PIC__" | "__pic__")
                    && (target.contains("windows") || target.contains("apple"))
                {
                    continue;
                }
                assert!(
                    changed.contains(*name),
                    "{target}: option variability for {name} is not reproduced"
                );
            }
        }
    }
}

#[test]
fn macros_that_depend_on_the_compiler_release_are_not_guessed() {
    let msvc = "x86_64-pc-windows-msvc";
    let linux = "x86_64-unknown-linux-gnu";
    let apple = "aarch64-apple-darwin";
    let riscv = "riscv64gc-unknown-linux-gnu";
    for (target, source, expected) in [
        // Defined only by some clang releases, or only for some MSVC releases.
        (msvc, "#ifdef __STDC_NO_THREADS__", None),
        (msvc, "#ifdef _MSVC_TRADITIONAL", None),
        (linux, "#ifdef __WCHAR_MIN__", None),
        (linux, "#ifdef __INT64_C", None),
        ("aarch64-pc-windows-msvc", "#ifdef __WINT_MIN__", None),
        ("wasm32-wasip2", "#ifdef __SIG_ATOMIC_MIN__", None),
        // Always defined, with a value that changed.
        (linux, "#ifdef __BOOL_WIDTH__", Some(1)),
        (linux, "#if __BOOL_WIDTH__ == 1", None),
        ("wasm32-wasip2", "#if __BOOL_WIDTH__ == 1", None),
        (riscv, "#if __BITINT_MAXWIDTH__ > 128", None),
        (linux, "#if __BITINT_MAXWIDTH__ > 128", Some(1)),
        // The header's own definition wins.
        (linux, "#undef __WCHAR_MIN__\n#ifdef __WCHAR_MIN__", Some(2)),
        (
            linux,
            "#define __WCHAR_MIN__ 3\n#if __WCHAR_MIN__ == 3",
            Some(1),
        ),
        // Zero whether or not the release defines it.
        (apple, "#if TARGET_OS_IPHONE", Some(2)),
        (
            apple,
            "#include <Missing/Missing.h>\n#if TARGET_OS_IPHONE",
            Some(2),
        ),
        (apple, "#ifdef TARGET_OS_IPHONE", None),
        (apple, "#if TARGET_OS_MAC", None),
        // The SDK header defines them for every release.
        (
            apple,
            "#include <TargetConditionals.h>\n#if TARGET_OS_MAC && TARGET_OS_OSX && defined(TARGET_OS_IPHONE) && !TARGET_OS_IPHONE",
            Some(1),
        ),
        // The standard header limits do not need the newer predefined macros.
        (
            linux,
            "#include <stdint.h>\n#if WINT_MIN == 0 && WCHAR_MIN < 0 && SIG_ATOMIC_MIN < 0",
            Some(1),
        ),
        (
            apple,
            "#include <stdint.h>\n#if WINT_MIN < 0 && SIG_ATOMIC_MIN + 1 == -SIG_ATOMIC_MAX",
            Some(1),
        ),
        (
            msvc,
            "#include <stdint.h>\n#if WINT_MIN == 0 && WINT_MIN - 1 < 0 && WCHAR_MIN == 0",
            Some(1),
        ),
    ] {
        let full = format!("{source}\n#define R 1\n#else\n#define R 2\n#endif\n");
        let h = avocet_ffi::parse_c_header_for_triple(&full, target);
        assert_eq!(
            h.constant("R"),
            expected,
            "{target}: {source}: {:?}",
            h.scan_error
        );
        assert_eq!(
            h.scan_error.is_some(),
            expected.is_none(),
            "{target}: {source}"
        );
    }
}

#[test]
fn macos_deployment_target_is_not_guessed() {
    for target in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
        for name in [
            "__ENVIRONMENT_MAC_OS_X_VERSION_MIN_REQUIRED__",
            "__ENVIRONMENT_OS_VERSION_MIN_REQUIRED__",
        ] {
            for (source, expected) in [
                (format!("#ifdef {name}"), Some(1)),
                (format!("#if {name} >= 101200"), None),
                (format!("#if {name} == 1040"), None),
                // The header's own definition wins.
                (
                    format!("#undef {name}\n#define {name} 110000\n#if {name} >= 101200"),
                    Some(1),
                ),
            ] {
                let full = format!("{source}\n#define R 1\n#else\n#define R 2\n#endif\n");
                let h = avocet_ffi::parse_c_header_for_triple(&full, target);
                assert_eq!(
                    h.constant("R"),
                    expected,
                    "{target}: {source}: {:?}",
                    h.scan_error
                );
                assert_eq!(
                    h.scan_error.is_some(),
                    expected.is_none(),
                    "{target}: {source}"
                );
            }
        }
    }
    let h = avocet_ffi::parse_c_header_for_triple(
        "#ifdef __ENVIRONMENT_OS_VERSION_MIN_REQUIRED__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "x86_64-unknown-linux-gnu",
    );
    assert_eq!(h.constant("R"), Some(2));
}

#[test]
fn seeded_preprocessor_expressions_never_choose_a_different_branch() {
    let Some(clang) = clang() else { return };
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ];
    let atoms = [
        "0",
        "1",
        "2u",
        "017",
        "0x10UL",
        "0xffffffff",
        "0xffffffffL",
        "'A'",
        "'\\x41'",
        "'\\377'",
        "'AB'",
        "L'A'",
        "u'A'",
        "U'A'",
        "defined(__linux__)",
        "defined(__ELF__)",
        "defined(__INT64_TYPE__)",
        "defined(NEVER_DEFINED)",
        "REC",
        "ALIAS",
        "F(1)",
        "__clang_major__ >= 99",
        "(-1 < 0)",
        "(1u > 0)",
        "(0xffffffffffffffffULL > 0)",
        "(-1)",
    ];
    let mut seed = 0x8a7c_9912_4f6d_53b1u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut conditions = vec![
        "1 /* start\n end */ && 0".to_string(),
        "1\\\n && 0".to_string(),
        "defined(__LITTLE_ENDIAN__)".to_string(),
        "'\\377\\377\\377\\377' == 0xffffffffU".to_string(),
        "'\\377\\377\\377\\377' == 0xffffffffffffffffULL".to_string(),
        "1 ? 0 : 0 || 1".to_string(),
        "0 ? 1 : 1 && 0".to_string(),
        "1 || 0 ? 0 : 1".to_string(),
        "0xffffffff < -1".to_string(),
        "0xffffffffL > -1".to_string(),
    ];
    for _ in 0..240 {
        let a = atoms[(next() as usize) % atoms.len()];
        let b = atoms[(next() as usize) % atoms.len()];
        let condition = match next() % 14 {
            0 => format!("({a}) && ({b})"),
            1 => format!("({a}) || ({b})"),
            2 => format!("({a}) == ({b})"),
            3 => format!("({a}) != ({b})"),
            4 => format!("({a}) < ({b})"),
            5 => format!("({a}) >= ({b})"),
            6 => format!("(({a}) & 7) == (({b}) & 7)"),
            7 => format!("(({a}) | ({b})) != 0"),
            8 => format!("({a}) ? 1 : 0"),
            9 => format!("!({a})"),
            10 => format!("(({a}) + ({b})) > 2"),
            11 => format!("(({a}) % 3) == 1"),
            12 => format!("(({a}) << 1) == 4"),
            _ => format!("0 && (1 / 0) || ({b})"),
        };
        conditions.push(condition);
    }
    let prelude = "#define REC REC\n#define ALIAS 2\n#define F(x) (x)\n#if 0\n#if (1, / broken)\n#error skipped\n#endif\n#endif\n";
    for target in targets {
        let mut source = prelude.to_string();
        for (i, expr) in conditions.iter().enumerate() {
            source.push_str(&format!(
                "#if {expr}\n#define R{i} 1\n#else\n#define R{i} 2\n#endif\n"
            ));
        }
        for i in 0..conditions.len() {
            source.push_str(&format!("CMP{i} R{i}\n"));
        }
        let mut cmd = Command::new(&clang);
        cmd.args([
            "-target",
            &target.replace("riscv64gc", "riscv64"),
            "-std=c17",
            "-w",
            "-x",
            "c",
            "-E",
            "-P",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{target}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let expected: Vec<i64> = stdout
            .lines()
            .filter_map(|l| {
                l.strip_prefix("CMP")
                    .and_then(|l| l.split_once(' '))
                    .and_then(|(_, v)| v.trim().parse().ok())
            })
            .collect();
        assert_eq!(expected.len(), conditions.len(), "{target}");
        let mut wrong = Vec::new();
        let mut decided = 0usize;
        for (i, expr) in conditions.iter().enumerate() {
            let src = format!("{prelude}#if {expr}\n#define R 1\n#else\n#define R 2\n#endif\n");
            let result = avocet_ffi::parse_c_header_for_triple(&src, target);
            if result.scan_error.is_none() {
                decided += 1;
            }
            if result.scan_error.is_none() && result.constant("R") != Some(expected[i]) {
                wrong.push(format!(
                    "{target}: {expr}: clang={} avocet={:?}",
                    expected[i],
                    result.constant("R")
                ));
            }
        }
        eprintln!(
            "{target}: {decided} decided, {} indeterminate",
            conditions.len() - decided
        );
        assert!(decided >= 100, "{target}: too few decided expressions");
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}

#[test]
fn empty_macros_dynamic_builtins_trigraphs_msvc_defaults_and_function_macros() {
    let linux = "x86_64-unknown-linux-gnu";
    let msvc = "x86_64-pc-windows-msvc";
    let all_targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ];

    // 1. Empty object-like macros: valid expressions and syntax errors.
    for (src, expected) in [
        ("#define E\n#if defined E && !(E + 0)", Some(1)),
        ("#define E\n#if E + 1", Some(1)),
        ("#define E\n#if E - 1", Some(1)),
        ("#define E\n#if (E + 0) == 0", Some(1)),
        ("#define E\n#if E ! 0", Some(1)),
        ("#define E\n#if (E ~ 0) == -1", Some(1)),
        ("#define E\n#if (1 - E - 1) == 2", Some(1)),
        ("#define E\n#if (1 + E + 1) == 2", Some(1)),
        ("#define E\n#if (E 1)", Some(1)),
        ("#define E\n#if (1 E + 2) == 3", Some(1)),
        (
            "#define E\n#define E2 E\n#if defined(E2) && !(E2 + 0)",
            Some(1),
        ),
        ("#define E /* empty */\n#if !(E + 0)", Some(1)),
        ("#define A 1\n#define A\n#if !(A + 0)", Some(1)),
        ("#define E\n#undef E\n#if !defined(E) && E == 0", Some(1)),
        ("#define E\n#define F(x) (x + 0)\n#if !(F(E))", Some(1)),
        ("#define E\n#define F(x) (x + 1)\n#if F(E) == 1", Some(1)),
        ("#if (__USER_LABEL_PREFIX__ + 0) == 0", Some(1)),
        // Syntax errors after empty expansion must stay indeterminate, never false.
        ("#define E\n#if E", None),
        ("#define E\n#if (E)", None),
        ("#define E\n#if !E", None),
        ("#define E\n#if 1 + E", None),
        ("#define E\n#if 1 == E", None),
        ("#define E\n#if 0 && E", None),
        ("#define E\n#if 1 || E", None),
        ("#define E\n#if 1 || (E)", None),
        ("#define E\n#if 1 = E = 1", None),
        ("#define E\n#if 1 < E = 2", None),
        ("#define E\n#if 1 & E & 1", None),
        ("#define E\n#if 1 | E | 1", None),
        ("#define E\n#define F(x) (x)\n#if F(E)", None),
        ("#define E\n#if __clang_major__ >= 17 || E", None),
        ("#define E\n#if __clang_major__ >= 17 || (E)", None),
        ("#if 1 -- 1", None),
        ("#if 0x1e+1", None),
    ] {
        let full = format!("{src}\n#define R 1\n#else\n#define R 2\n#endif\n");
        let h = avocet_ffi::parse_c_header_for_triple(&full, linux);
        assert_eq!(h.constant("R"), expected, "{src}: {:?}", h.scan_error);
        assert_eq!(h.scan_error.is_some(), expected.is_none(), "{src}");
    }

    // 2. Dynamic built-in macros: defined with unknown values, honoring #undef and redefinition.
    let dynamic_macros = [
        "__DATE__",
        "__TIME__",
        "__FILE__",
        "__LINE__",
        "__TIMESTAMP__",
        "__COUNTER__",
        "__INCLUDE_LEVEL__",
        "__BASE_FILE__",
        "__FILE_NAME__",
    ];
    for target in all_targets {
        for name in dynamic_macros {
            for (src, expected) in [
                (format!("#ifdef {name}"), Some(1)),
                (format!("#ifndef {name}"), Some(2)),
                (format!("#if defined({name})"), Some(1)),
                (format!("#if defined {name}"), Some(1)),
                (format!("#if defined({name}) || {name} > 0"), Some(1)),
                (format!("#if !defined({name}) && {name} > 0"), Some(2)),
                (format!("#if {name}"), None),
                (format!("#if {name} > 0"), None),
                (format!("#undef {name}\n#ifdef {name}"), Some(2)),
                (
                    format!("#undef {name}\n#if !defined({name}) && {name} == 0"),
                    Some(1),
                ),
                (
                    format!(
                        "#undef {name}\n#define {name} 42\n#if defined({name}) && {name} == 42"
                    ),
                    Some(1),
                ),
                (format!("#define {name} 7\n#if {name} == 7"), Some(1)),
                (
                    format!("#define {name}\n#if defined({name}) && !({name} + 0)"),
                    Some(1),
                ),
            ] {
                let full = format!("{src}\n#define R 1\n#else\n#define R 2\n#endif\n");
                let h = avocet_ffi::parse_c_header_for_triple(&full, target);
                assert_eq!(
                    h.constant("R"),
                    expected,
                    "{target}: {src}: {:?}",
                    h.scan_error
                );
                assert_eq!(
                    h.scan_error.is_some(),
                    expected.is_none(),
                    "{target}: {src}"
                );
            }
        }
    }

    // 3. C17 Phase 1 trigraphs: directives, line splicing, operators, char literals, declarations.
    for (src, expected) in [
        (
            "??=if 1\n??=define R 1\n??=else\n??=define R 2\n??=endif\n",
            1,
        ),
        (
            "??=define A 1\n??=ifdef A\n??=define R 1\n??=else\n??=define R 2\n??=endif\n",
            1,
        ),
        (
            "#if 1 ??/\n && 1\n#define R 1\n#else\n#define R 2\n#endif\n",
            1,
        ),
        (
            "#if 1 ??/\r\n && 0\n#define R 1\n#else\n#define R 2\n#endif\n",
            2,
        ),
        (
            "??=if 1 ??/\n && 1\n??=define R 1\n??=else\n??=define R 2\n??=endif\n",
            1,
        ),
        (
            "#if 1 // comment ??/\n && 0\n#define R 1\n#else\n#define R 2\n#endif\n",
            1,
        ),
        (
            "#if (0 ??!??! 1) && (??-0 == -1) && ((3 ??' 1) == 2)\n#define R 1\n#else\n#define R 2\n#endif\n",
            1,
        ),
        (
            "#if '??/n' == 10 && '??/?' == 63\n#define R 1\n#else\n#define R 2\n#endif\n",
            1,
        ),
        (
            "#if 0\n??=if 1\n#define BAD 1\n??=endif\n#else\n#define R 1\n#endif\n",
            1,
        ),
    ] {
        let h = avocet_ffi::parse_c_header_for_triple(src, linux);
        assert_eq!(h.constant("R"), Some(expected), "{src}: {:?}", h.scan_error);
        assert!(h.scan_error.is_none(), "{src}");
    }
    let trigraph_struct = avocet_ffi::parse_c_header_for_triple(
        "typedef struct S ??< int32_t a??(4??); ??> S;\n",
        linux,
    );
    assert_eq!(trigraph_struct.struct_layout("S").unwrap().size, 16);

    // 4. Windows MSVC default mode: __GNUC__ / __STDC__ false, _MSC_EXTENSIONS true.
    for triple in [msvc, "aarch64-pc-windows-msvc"] {
        for (condition, expected) in [
            ("defined(__GNUC__)", 2),
            ("__GNUC__ >= 4", 2),
            ("defined(__GNUC_MINOR__)", 2),
            ("__GNUC__ > 4 || (__GNUC__ == 4 && __GNUC_MINOR__ >= 2)", 2),
            ("defined(__STDC__)", 2),
            ("defined(_MSC_EXTENSIONS)", 1),
            ("_MSC_EXTENSIONS == 1", 1),
            ("defined(__STDC_HOSTED__)", 1),
        ] {
            let full = format!("#if {condition}\n#define R 1\n#else\n#define R 2\n#endif\n");
            let h = avocet_ffi::parse_c_header_for_triple(&full, triple);
            assert_eq!(
                h.constant("R"),
                Some(expected),
                "{triple}: {condition}: {:?}",
                h.scan_error
            );
        }
        let win_decl = avocet_ffi::parse_c_header_for_triple(
            "#ifdef __GNUC__\n__attribute__((visibility(\"default\"))) int gnu_fn(int x);\n#else\n__declspec(dllimport) int win_fn(int x);\n#endif\n",
            triple,
        );
        assert!(
            win_decl.scan_error.is_none(),
            "{triple}: {:?}",
            win_decl.scan_error
        );
        assert!(win_decl.function("win_fn").is_some(), "{triple}");
        assert!(win_decl.function("gnu_fn").is_none(), "{triple}");
    }
    let hosted_value = avocet_ffi::parse_c_header_for_triple(
        "#if __STDC_HOSTED__ == 1\n#define R 1\n#else\n#define R 2\n#endif\n",
        msvc,
    );
    assert!(hosted_value.scan_error.is_some());

    // 5. Function-like macro invocation in #if conditions.
    for (src, expected) in [
        (
            "#define V(a,b,c) ((a)*10000+(b)*100+(c))\n#if V(1,2,3) >= V(1,2,0)",
            Some(1),
        ),
        (
            "#define V(a,b,c) ((a)*10000+(b)*100+(c))\n#if V(1,2,0) >= V(1,2,3)",
            Some(2),
        ),
        (
            "#define V(a,b,c) ((a)*10000+(b)*100+(c))\n#define MAJ 2\n#if V(MAJ, 1, 0) == 20100",
            Some(1),
        ),
        (
            "#define ADD(a,b) ((a)+(b))\n#if ADD(ADD(1,2), ADD(3,4)) == 10",
            Some(1),
        ),
        (
            "#define A(x) B((x)+1)\n#define B(y) ((y)*2)\n#if A(3) == 8",
            Some(1),
        ),
        (
            "#define ZERO() 0\n#define ONE() 1\n#if ONE() && !ZERO()",
            Some(1),
        ),
        ("#define ADD0(x) (x + 0)\n#if ADD0() == 0", Some(1)),
        ("#define NOOP(x)\n#if !(NOOP(9) + 0)", Some(1)),
        ("#define F(x) ((x) + 1)\n#if F == 0", Some(1)),
        ("#define F(x) ((x) + 1)\n#if defined(F)", Some(1)),
        (
            "#define CALL(f, x) f(x)\n#define INC(x) ((x) + 1)\n#if CALL(INC, 4) == 5",
            Some(1),
        ),
        (
            "#define V(a, b) ((a) + (b))\n#define W V\n#if W(2, 3) == 5",
            Some(1),
        ),
        (
            "#define A 1\n#define B 2\n#define PAIR A, B\n#define ADD(x, y) ((x) + (y))\n#define CALL_ADD(args) ADD(args)\n#if CALL_ADD(PAIR) == 3",
            Some(1),
        ),
        ("#define IS_A(c) ((c) == 'A')\n#if IS_A(65)", Some(1)),
        (
            "#define CHECK_CLANG(m) (__clang_major__ >= (m))\n#if CHECK_CLANG(17)",
            Some(1),
        ),
        (
            "#define WINAPI_PARTITION_DESKTOP 1\n#define WINAPI_FAMILY_PARTITION(Partitions) (Partitions)\n#if WINAPI_FAMILY_PARTITION(WINAPI_PARTITION_DESKTOP)",
            Some(1),
        ),
        (
            "#define F(x) ((x) + 1)\n#undef F\n#if !defined(F) && F == 0",
            Some(1),
        ),
        (
            "#define F(x) ((x) + 1)\n#define F(x) ((x) + 2)\n#if F(1) == 3",
            Some(1),
        ),
        ("#define CAT(a, b) a##b\n#if CAT(1, 2) || 1", Some(1)),
        ("#define CAT(a, b) a##b\n#if CAT(1, 2) && 0", Some(2)),
        // Unsupported/uncertain forms must remain indeterminate.
        ("#define STR(x) #x\n#if STR(1)", None),
        ("#define CAT(a, b) a##b\n#if CAT(1, 2) == 12", None),
        ("#define VA(a, ...) (a)\n#if VA(1, 2)", None),
        ("#define HAS(x) defined(x)\n#if HAS(FOO)", None),
        ("#define V(a, b) ((a) + (b))\n#if V(1)", None),
        ("#define V(a, b) ((a) + (b))\n#if V(1, 2, 3)", None),
        ("#define REC(x) REC(x)\n#if REC(1)", None),
        ("#define ID(x) x\n#if ID(ID)(1)", None),
        (
            "#define CHECK_CLANG(m) (__clang_major__ >= (m))\n#if CHECK_CLANG(99)",
            None,
        ),
        ("#if __clang_major__ >= 99 == 0", None),
    ] {
        let full = format!("{src}\n#define R 1\n#else\n#define R 2\n#endif\n");
        let h = avocet_ffi::parse_c_header_for_triple(&full, linux);
        assert_eq!(h.constant("R"), expected, "{src}: {:?}", h.scan_error);
        assert_eq!(h.scan_error.is_some(), expected.is_none(), "{src}");
    }
}

#[test]
fn new_edge_cases_match_clang_across_targets() {
    let Some(clang) = clang() else { return };
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ];
    let cases = [
        "#define E\n#if defined E && !(E + 0)\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#define E\n#if (E + 1) == 1 && (1 - E - 1) == 2\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __DATE__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __TIME__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __FILE__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __LINE__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __TIMESTAMP__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __COUNTER__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __INCLUDE_LEVEL__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __BASE_FILE__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __FILE_NAME__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef _Pragma\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __pragma\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __building_module\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __is_target_os\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#ifdef __FLT_EVAL_METHOD__\n#define R 1\n#else\n#define R 2\n#endif\n",
        "??=if 1 ??/\n && 1\n??=define R 1\n??=else\n??=define R 2\n??=endif\n",
        "#if (0 ??!??! 1) && '??/n' == 10\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#if defined(__GNUC__)\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#if defined(__STDC__)\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#if defined(_MSC_EXTENSIONS)\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#define V(a,b,c) ((a)*10000+(b)*100+(c))\n#if V(1,2,3) >= V(1,2,0)\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#define V(a,b,c) ((a)*10000+(b)*100+(c))\n#if V(1,2,0) >= V(1,2,3)\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#define ADD(a,b) ((a)+(b))\n#if ADD(ADD(1,2), ADD(3,4)) == 10\n#define R 1\n#else\n#define R 2\n#endif\n",
        "#define E\n#define ADD0(x) (x + 0)\n#if !(ADD0(E)) && ADD0() == 0\n#define R 1\n#else\n#define R 2\n#endif\n",
    ];
    let mut differences = Vec::new();
    for target in targets {
        for source in cases {
            // Clang keeps trigraphs as written for MSVC targets.
            if source.contains("??") && target.contains("msvc") {
                continue;
            }
            let mut child = Command::new(&clang)
                .args([
                    "-target",
                    &target.replace("riscv64gc", "riscv64"),
                    "-std=c17",
                    "-w",
                    "-x",
                    "c",
                    "-E",
                    "-P",
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            write!(child.stdin.take().unwrap(), "{source}\nRES R\n").unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "clang {target}: {source}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout = String::from_utf8(output.stdout).unwrap();
            let expected: i64 = stdout
                .lines()
                .find_map(|s| s.trim().strip_prefix("RES "))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let actual = avocet_ffi::parse_c_header_for_triple(source, target);
            if actual.scan_error.is_some() || actual.constant("R") != Some(expected) {
                differences.push(format!(
                    "{target}: {source:?}: clang={expected}, avocet={:?} err={:?}",
                    actual.constant("R"),
                    actual.scan_error
                ));
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
