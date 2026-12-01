fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rerun-if-changed=thumb.def");
        println!("cargo:rustc-link-arg=/DEF:{dir}\\thumb.def");
    }
}
