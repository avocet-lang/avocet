fn main() {
    println!("cargo:rerun-if-changed=avocet.rc");
    println!("cargo:rerun-if-changed=../../assets/avocet.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for("avocet.rc", ["avocet"], embed_resource::NONE)
            .manifest_required()
            .expect("failed to embed the Avocet icon");
    }
}
