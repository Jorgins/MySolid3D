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

fn copy_tools_to_target() {
    use std::fs;
    use std::path::Path;

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());

    let src_dir = Path::new(&manifest_dir).join("tools");
    let target_exe_dir = Path::new(&manifest_dir).join("target").join(&profile);
    let dst_dir = target_exe_dir.join("tools");

    // Создать директорию tools рядом с exe
    let _ = fs::create_dir_all(&dst_dir);

    // Копировать Python скрипты
    for entry in fs::read_dir(&src_dir).unwrap_or_else(|_| fs::read_dir(&src_dir).unwrap()) {
        if let Ok(entry) = entry {
            let path = entry.path();
            if path.extension().map_or(false, |ext| ext == "py") {
                let file_name = path.file_name().unwrap();
                let dst = dst_dir.join(file_name);
                if let Err(e) = fs::copy(&path, &dst) {
                    println!("cargo:warning=не удалось скопировать {:?}: {}", path, e);
                }
            }
        }
    }
}

fn main() {
    let build_num = bump_build_number();
    println!("cargo:rustc-env=MYSOLID3D_BUILD={build_num}");
    // Несуществующий маркер заставляет Cargo запускать скрипт при каждой новой сборке.
    println!("cargo:rerun-if-changed=.always_bump_build");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=tools/");

    copy_tools_to_target();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=иконка не встроена в exe: {e}");
        }
    }
}
