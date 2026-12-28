fn main() {
    println!("cargo:rerun-if-changed=assets");
    winresource::WindowsResource::new()
        .set_icon("assets/wintab.ico")
        .set_manifest_file("assets/wintab.manifest")
        .compile()
        .expect("failed to embed icon and manifest");
}
