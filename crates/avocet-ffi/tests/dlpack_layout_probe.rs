use std::{path::Path, process::Command};

#[test]
fn dlpack_layout_matches_the_host_c_compiler() {
    let compiler = if cfg!(windows) { "gcc" } else { "cc" };
    if !Command::new(compiler)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_NATIVE").is_none(),
            "missing C compiler"
        );
        return;
    }
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let dir = std::env::temp_dir().join(format!("avocet_dlpack_layout_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("probe.c");
    std::fs::write(&source, "#include <stdio.h>\n#include <stddef.h>\n#include \"dlpack.h\"\nint main(void) { printf(\"%u %u %u %u %u %u %u %u %u\\n\", (unsigned)sizeof(DLTensor), (unsigned)_Alignof(DLTensor), (unsigned)offsetof(DLTensor,data), (unsigned)offsetof(DLTensor,device), (unsigned)offsetof(DLTensor,ndim), (unsigned)offsetof(DLTensor,dtype), (unsigned)offsetof(DLTensor,shape), (unsigned)offsetof(DLTensor,strides), (unsigned)offsetof(DLTensor,byte_offset)); return 0; }\n").unwrap();
    let exe = dir.join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(compiler)
        .arg("-I")
        .arg(&fixture)
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let measured = Command::new(exe).output().unwrap();
    assert!(measured.status.success());
    let c_values: Vec<u64> = String::from_utf8(measured.stdout)
        .unwrap()
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();

    let header =
        avocet_ffi::load_c_header_for(&fixture.join("dlpack.h"), &[fixture], None).unwrap();
    let layout = header
        .struct_layout("DLTensor")
        .expect("DLTensor projection");
    let mut scanned = vec![layout.size, layout.align];
    for field in [
        "data",
        "device",
        "ndim",
        "dtype",
        "shape",
        "strides",
        "byte_offset",
    ] {
        scanned.push(
            layout
                .fields
                .iter()
                .find(|f| f.name == field)
                .unwrap()
                .offset,
        );
    }
    assert_eq!(
        scanned, c_values,
        "DLPack DLTensor scanner vs host C compiler"
    );
    let _ = std::fs::remove_dir_all(dir);
}
