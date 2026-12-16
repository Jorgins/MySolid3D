// Не открываем чёрное консольное окно рядом с программой.
#![windows_subsystem = "windows"]

mod app;
mod cad_worker;
mod camera;
mod commands;
mod export;
mod sldprt;
mod mesh;
mod model;
mod render;
mod server;
mod sketch;
mod svg;
mod textures;
mod thumb;
mod win_assoc;

use eframe::egui;

/// Полная версия программы с автоувеличивающимся номером сборки (`major.minor.patch.build`).
pub const APP_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), ".", env!("MYSOLID3D_BUILD"));

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("MySolid3D v{APP_VERSION}"))
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([800.0, 500.0]);
    // Иконка окна и панели задач.
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/app_icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        multisampling: 4,
        depth_buffer: 24,
        ..Default::default()
    };
    eframe::run_native("MySolid3D", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)?))))
}

#[cfg(test)]
mod tests {
    use super::APP_VERSION;

    #[test]
    fn app_version_has_build_number() {
        let pkg = env!("CARGO_PKG_VERSION");
        let suffix = APP_VERSION
            .strip_prefix(pkg)
            .and_then(|s| s.strip_prefix('.'))
            .expect("версия должна иметь вид <major.minor.patch>.<build>");
        let build: u64 = suffix.parse().expect("номер сборки должен быть целым числом");
        assert!(build >= 1);
    }
}
