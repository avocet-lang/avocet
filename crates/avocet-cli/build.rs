fn main() {
    println!("cargo:rerun-if-changed=avocet.rc");
    println!("cargo:rerun-if-changed=../../assets/avocet.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for("avocet.rc", ["avocet"], embed_resource::NONE)
            .manifest_required()
            .expect("failed to embed the Avocet icon");
        // The Debug compiler needs over 900 KiB of stack for an empty program and overflows the
        // 1 MiB Windows default on larger ones. Reserve what the main thread has on Linux.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=avocet=/STACK:8388608");
        }
    }
}
