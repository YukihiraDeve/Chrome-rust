fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../assets/imagine.ico");
        winresource::WindowsResource::new()
            .set_icon("../../assets/imagine.ico")
            .set("ProductName", "Imagine")
            .set("FileDescription", "Imagine — Navigateur web léger en Rust")
            .compile()
            .expect("impossible d’intégrer les ressources Windows d’Imagine");
    }
}
