use std::{fs, process::Command};

#[test]
fn same_local_passed_by_value_and_twice_by_address() {
    let dir = std::env::temp_dir().join(format!("avocet_ffi_alias_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("alias.h"), "void update_pair(long long value, long long *a, long long *b);\nvoid record_value(long long *a);\nlong long read_record(void);\n").unwrap();
    let c = dir.join("alias.c");
    fs::write(&c, "static long long saved;\nvoid update_pair(long long v, long long *a, long long *b) { *a = v + 1; *b += 10; }\nvoid record_value(long long *a) { *a += 2; saved = *a; }\nlong long read_record(void) { return saved; }\n").unwrap();
    let obj = dir.join("alias.o");
    let compiler = std::env::var_os("AVOCET_LLVM_CLANG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            if cfg!(windows) {
                r"C:\Program Files\LLVM\bin\clang.exe".into()
            } else {
                "cc".into()
            }
        });
    let out = Command::new(&compiler)
        .arg("-c")
        .arg(&c)
        .arg("-o")
        .arg(&obj)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = if cfg!(windows) {
        Command::new(compiler.with_file_name("llvm-lib.exe"))
            .arg(format!("/out:{}", dir.join("alias.lib").display()))
            .arg(&obj)
            .output()
            .unwrap()
    } else {
        Command::new("ar")
            .arg("rcs")
            .arg(dir.join("libalias.a"))
            .arg(&obj)
            .output()
            .unwrap()
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let source = dir.join("alias.avo");
    fs::write(&source, "use c \"alias.h\" as c\nfn on_exit() {\n    let mut x: i64 = 11\n    defer ffi { c.record_value(ffi.addr_of(x)) }\n}\nfn main() {\n    let mut value: i64 = 7\n    ffi { c.update_pair(value, ffi.addr_of(value), ffi.addr_of(value)) }\n    println(value)\n    on_exit()\n    println(ffi { c.read_record() })\n}\n").unwrap();
    for release in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
        command.arg("run");
        if release {
            command.arg("--release");
        }
        let out = command
            .arg(&source)
            .arg("-I")
            .arg(&dir)
            .arg("-L")
            .arg(&dir)
            .args(["-l", "alias"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "release={release}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "18\n13\n"
        );
    }
    let asynchronous = dir.join("async.avo");
    fs::write(&asynchronous, "use c \"alias.h\" as c\nasync fn task() {\n    let mut x: i64 = 0\n    ffi { c.record_value(ffi.addr_of(x)) }\n}\nfn main() {}\n").unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["build", "--release"])
        .arg(&asynchronous)
        .arg("-I")
        .arg(&dir)
        .arg("-L")
        .arg(&dir)
        .args(["-l", "alias"])
        .arg("-o")
        .arg(dir.join("async.exe"))
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        diagnostic.contains("E4017") || diagnostic.contains("ffi.addr_of"),
        "{diagnostic}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn c_string_literal_argument_compiles_with_llvm() {
    let dir = std::env::temp_dir().join(format!("avocet_ffi_literal_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("literal.h"), "int atoi(const char *s);\n").unwrap();
    let source = dir.join("literal.avo");
    fs::write(&source, "use c \"literal.h\" as c\nfn main() {\n    println(i64(ffi { c.atoi(\"42\".as_c_str()) }))\n}\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["run", "--release"])
        .arg(&source)
        .arg("-I")
        .arg(&dir)
        .args(["-l", if cfg!(windows) { "ucrt" } else { "c" }])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        "42\n"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn signed_c_scalar_output_has_its_declared_value() {
    let dir = std::env::temp_dir().join(format!("avocet_ffi_scalar_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("scalar.h"), "double frexp(double x, int *exp);\n").unwrap();
    let source = dir.join("scalar.avo");
    fs::write(&source, "use c \"scalar.h\" as c\nfn main() {\n    let mut exp: i32 = 0\n    let mut i = 0\n    while i < 3 {\n        let x = ffi { c.frexp(0.03125, ffi.addr_of(exp)) }\n        i += 1\n    }\n    if i == 3 {\n        println(i64(exp))\n    }\n    let mut wide: i64 = 4294967296\n    let y = ffi { c.frexp(0.03125, ffi.addr_of(wide)) }\n    println(wide)\n    let mut unsigned: u32 = 0\n    let z = ffi { c.frexp(0.03125, ffi.addr_of(unsigned)) }\n    println(i64(unsigned))\n}\n").unwrap();
    for release in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
        command.arg("run");
        if release {
            command.arg("--release");
        }
        let out = command
            .arg(&source)
            .arg("-I")
            .arg(&dir)
            .args(["-l", if cfg!(windows) { "ucrt" } else { "m" }])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "release={release}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "-4\n8589934588\n4294967292\n"
        );
    }
    let ir = dir.join("scalar.ll");
    let binary = dir.join(format!("scalar{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir)
        .arg(&source)
        .arg("-I")
        .arg(&dir)
        .args(["-l", if cfg!(windows) { "ucrt" } else { "m" }])
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let llvm = fs::read_to_string(ir).unwrap();
    let address = llvm
        .lines()
        .find(|line| line.contains("getelementptr i8, ptr %slot_l"))
        .unwrap();
    let slot_name = address
        .split("getelementptr i8, ptr ")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    let slot = llvm
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with(&format!("{slot_name} = alloca "))
        })
        .unwrap();
    assert!(slot.contains("alloca ptr, align 8"), "{slot}");
    assert!(llvm.find(slot).unwrap() < llvm.find("bb1:").unwrap());
    assert!(
        llvm.lines()
            .any(|line| line.contains("load i64, ptr") && line.contains(slot_name))
    );
    assert_eq!(
        llvm.lines()
            .filter(|line| line.contains(slot_name) && line.contains("alloca "))
            .count(),
        1
    );
    for line in llvm.lines().filter(|line| {
        line.contains(slot_name) && (line.contains("load ") || line.contains("store "))
    }) {
        assert!(
            !line.contains("!tbaa") && !line.contains("!invariant"),
            "{line}"
        );
    }
    let calls: Vec<_> = llvm
        .lines()
        .filter(|line| line.contains("@frexp") && line.contains("call "))
        .collect();
    assert!(!calls.is_empty());
    for line in calls {
        assert!(
            !line.contains("noalias") && !line.contains("readonly") && !line.contains("nocapture"),
            "{line}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn c_pointer_output_is_visible_after_call() {
    let dir = std::env::temp_dir().join(format!("avocet_addr_of_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("addr.h"),
        "long strtol(const char *s, char **end, int base);\n",
    )
    .unwrap();
    let source = dir.join("case.avo");
    fs::write(
        &source,
        r#"use c "addr.h" as c
fn main() {
    let mut end: ffi.Ptr<i8>? = none
    let value = ffi { c.strtol("42xyz".as_c_str(), ffi.addr_of(end), 10) }
    let p = end ?? return
    println("{value}")
    println(ffi.c_str_view(p).to_owned())
}
"#,
    )
    .unwrap();
    for release in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
        command.arg("run");
        if release {
            command.arg("--release");
        }
        let out = command
            .arg(&source)
            .arg("-I")
            .arg(&dir)
            .args(["-l", if cfg!(windows) { "ucrt" } else { "c" }])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "release={release}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "42\nxyz\n"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
