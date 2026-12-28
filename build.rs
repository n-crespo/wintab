fn main() {
    println!("cargo:rerun-if-changed=assets");
    winresource::WindowsResource::new()
        .set_icon("assets/win-tab.ico")
        .set_manifest_file("assets/win-tab.manifest")
        .compile()
        .expect("failed to embed icon and manifest");
}
