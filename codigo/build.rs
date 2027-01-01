fn main() {
    println!("cargo:rerun-if-changed=src/fortune.ico");
    println!("cargo:rerun-if-changed=src/app.rc");
    embed_resource::compile("src/app.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
