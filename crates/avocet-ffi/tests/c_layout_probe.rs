//! Week 91 (FFI-6): the `c_layout` the header scanner computes for the by-value test structs
//! of `tests/ffi_data/ffi_data.h` agrees with the host C compiler's `sizeof`, `_Alignof` and
//! `offsetof`.

use std::path::Path;
use std::process::Command;

/// The by-value structs of the test header and their members, in declaration order.
const STRUCTS: &[(&str, &[&str])] = &[
    ("Vec2i", &["x", "y"]),
    ("Vec3f", &["x", "y", "z"]),
    ("Mixed", &["d", "n", "flag"]),
    ("Big", &["a", "b", "c", "id"]),
    ("Tiny", &["a", "b"]),
    ("Rect", &["min", "max"]),
    ("Named", &["name", "len"]),
    ("Padded", &["tag", "value", "code"]),
];

#[test]
fn scanned_layouts_match_the_c_compiler() {
    let compiler = if cfg!(windows) { "gcc" } else { "cc" };
    if !Command::new(compiler)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_NATIVE").is_none(),
            "missing C compiler"
        );
        return;
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ffi_data");
    let dir = std::env::temp_dir().join(format!("avocet_c_layout_probe_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut probe = String::from(
        "#include <stdio.h>\n#include <stddef.h>\n#include \"ffi_data.h\"\nint main(void) {\n",
    );
    for (name, fields) in STRUCTS {
        probe.push_str(&format!(
            "    printf(\"{name} %u %u\", (unsigned)sizeof({name}), (unsigned)_Alignof({name}));\n"
        ));
        for field in *fields {
            probe.push_str(&format!(
                "    printf(\" %u\", (unsigned)offsetof({name}, {field}));\n"
            ));
        }
        probe.push_str("    printf(\"\\n\");\n");
    }
    probe.push_str("    return 0;\n}\n");
    let source = dir.join("probe.c");
    std::fs::write(&source, probe).unwrap();
    let exe = dir.join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(compiler)
        .arg("-I")
        .arg(&fixtures)
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let ran = Command::new(&exe).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let measured = String::from_utf8(ran.stdout).unwrap();

    let header = avocet_ffi::load_c_header(&fixtures.join("ffi_data.h"), &[]).unwrap();
    for line in measured.lines() {
        let mut parts = line.split_whitespace();
        let name = parts.next().unwrap();
        let numbers: Vec<u64> = parts.map(|n| n.parse().unwrap()).collect();
        let layout = header
            .by_value_struct(name)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut scanned = vec![layout.size, layout.align];
        scanned.extend(layout.fields.iter().map(|f| f.offset));
        assert_eq!(scanned, numbers, "{name}: scanner vs C compiler");
    }
    assert_eq!(measured.lines().count(), STRUCTS.len());
    for (name, reason) in [
        ("Bits", "a bitfield"),
        ("Arr", "fixed-length array field 'xs'"),
        ("Un", "a union member"),
    ] {
        let err = header.by_value_struct(name).unwrap_err();
        assert!(err.contains(reason), "{name}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
