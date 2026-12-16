// Встраивает иконку в mysolid3d.exe и увеличивает номер сборки при каждой новой сборке.
fn bump_build_number() -> u64 {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default();
    let path = std::path::Path::new(&manifest_dir).join(".build_number");
    let current = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let next = current + 1;
    let _ = std::fs::write(&path, format!("{next}\n"));
    next
}

fn main() {
    let build_num = bump_build_number();
    println!("cargo:rustc-env=MYSOLID3D_BUILD={build_num}");
    // Несуществующий маркер заставляет Cargo запускать скрипт при каждой новой сборке.
    println!("cargo:rerun-if-changed=.always_bump_build");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=иконка не встроена в exe: {e}");
        }
    }
}
