//! Интерфейс: панель инструментов, дерево построения, свойства и 3D-вид.

use crate::cad_worker::{CadUpdate, CadWorker};
use crate::camera::Camera;
use crate::model::{
    BooleanOp, FeatureKind, HelixAxis, HelixMode, Part, PathPoint, Pick, Plane, RenderMesh, RevolveAxis, Sketch,
    SketchShape, SketchSupport, TreeItem, MIN_SIZE,
};
use crate::render::{RenderMode, Renderer};
use eframe::egui::{self, Align, Color32, Layout, Painter, Pos2, Rect, Stroke, Vec2};
use glam::{DVec2, DVec3};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

mod api;
mod journal;
mod panels;
mod sketch_ui;
mod viewport;

use sketch_ui::{DimEdit, SketchEdit};

const PLANE_NAMES: [&str; 3] = ["Сверху", "Спереди", "Справа"];
const BASE_PLANES: [Plane; 3] = [Plane::TOP, Plane::FRONT, Plane::RIGHT];
const ERROR_COLOR: Color32 = Color32::from_rgb(240, 100, 90);
const SKETCH_COLOR: Color32 = Color32::from_rgb(120, 190, 255);
const SELECT_COLOR: Color32 = Color32::from_rgb(255, 185, 70);
/// Цвета для раскраски детали и граней.
const PALETTE: [[u8; 3]; 11] = [
    [179, 189, 204],
    [240, 240, 240],
    [16, 18, 22],
    [70, 74, 82],
    [214, 72, 62],
    [236, 142, 52],
    [238, 204, 70],
    [92, 178, 96],
    [64, 170, 180],
    [72, 124, 220],
    [150, 100, 200],
];

#[derive(Clone, PartialEq)]
enum Selection {
    None,
    Plane(usize),
    Face(usize),
    /// Несколько граней (Ctrl+щелчок), в том числе не соприкасающихся.
    Faces(Vec<usize>),
    /// Рёбра тела (индексы в `RenderMesh::edges`).
    Edges(Vec<usize>),
    Feature(u64),
}

/// Список областей эскиза с галочками: какие из них вытягивает операция.
fn regions_ui(
    ui: &mut egui::Ui,
    rows: &[(usize, String, bool)],
    toggle: &mut Option<usize>,
    reset: &mut bool,
    set_all: &mut Option<bool>,
    hover: &mut Option<usize>,
    always_show: bool,
) {
    if rows.is_empty() || (!always_show && rows.len() < 2) {
        return;
    }
    ui.add_space(4.0);
    ui.strong("Контуры / области");
    for (shape, label, on) in rows {
        let mut value = *on;
        let resp = ui.checkbox(&mut value, label.as_str());
        if resp.changed() {
            *toggle = Some(*shape);
        }
        if resp.hovered() {
            *hover = Some(*shape);
        }
    }
    if rows.len() >= 2 {
        ui.weak("Вложенные области без галочки становятся отверстиями; пересекающиеся можно выбирать по частям.");
        ui.horizontal(|ui| {
            if ui.small_button("Все").clicked() {
                *set_all = Some(true);
            }
            if ui.small_button("Снять все").clicked() {
                *set_all = Some(false);
            }
            if ui.small_button("По умолч.").clicked() {
                *reset = true;
            }
        });
    }
}

/// Элемент `r` ещё существует в эскизе (фигуру или точку могли удалить).
fn sketch_ref_exists(sketch: &Sketch, r: Pick) -> bool {
    sketch.pick_pos(r).is_some()
}

/// Все иконки действий (файлы `assets/icons/<имя>.png`, готовятся `tools/make_icons.py`).
macro_rules! icons {
    ($($name:ident),* $(,)?) => {
        #[allow(dead_code)]
        struct Icons {
            $($name: egui::TextureHandle,)*
        }

        impl Icons {
            fn load(ctx: &egui::Context) -> Result<Self, String> {
                let load = |name: &str, png: &[u8]| {
                    let icon =
                        eframe::icon_data::from_png_bytes(png).map_err(|e| format!("иконка «{name}»: {e}"))?;
                    let size = [icon.width as usize, icon.height as usize];
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
                    Ok::<_, String>(ctx.load_texture(name, image, egui::TextureOptions::LINEAR))
                };
                Ok(Self {
                    $($name: load(
                        stringify!($name),
                        include_bytes!(concat!("../../assets/icons/", stringify!($name), ".png")),
                    )?,)*
                })
            }
        }
    };
}

icons!(
    arc, arc_center, bezier, bool_intersect, bool_subtract, bool_union, chamfer, circle, copy, corner_chamfer,
    corner_fillet, datum_plane, delete, dimension, extrude_boss, extrude_cut, fillet, fit_view, helix, image_bg, import_svg,
    line, materials, mirror, new_file, offset, open_file, pattern_circle, pattern_grid, rect, redo, regions,
    revolve_boss, rotate, save_as, save_file, scale, select, sketch, solid_view, sweep, trim, undo, view_front, view_iso,
    view_right, view_top, wireframe, zoom_in, zoom_out,
);

/// Кнопка только с иконкой; что она делает — в подсказке при наведении.
fn tool_button(ui: &mut egui::Ui, icon: &egui::TextureHandle, tip: &str, selected: bool) -> bool {
    let image = egui::Image::from_texture(icon).fit_to_exact_size(Vec2::splat(24.0));
    ui.add(egui::Button::image(image).selected(selected)).on_hover_text(tip).clicked()
}

/// Кнопка с иконкой и текстом (для боковой панели свойств); `true` — по ней щёлкнули.
fn icon_text_button(ui: &mut egui::Ui, icon: &egui::TextureHandle, text: &str, tip: &str) -> bool {
    let image = egui::Image::from_texture(icon).fit_to_exact_size(Vec2::splat(18.0));
    let resp = ui.add(egui::Button::image_and_text(image, text));
    if tip.is_empty() { resp.clicked() } else { resp.on_hover_text(tip).clicked() }
}

/// Квадратик цвета в палитре; `true` — по нему щёлкнули.
fn swatch(ui: &mut egui::Ui, c: [u8; 3]) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r.expand(2.0), 4.0, Color32::WHITE);
    }
    ui.painter().rect_filled(r, 3.0, Color32::from_rgb(c[0], c[1], c[2]));
    resp.clicked()
}

/// Кнопка с иконкой палитры в верхней панели инструментов; `true` — по ней щёлкнули.
fn palette_button(ui: &mut egui::Ui, selected: bool) -> bool {
    let btn = egui::Button::new("").selected(selected).min_size(Vec2::splat(30.0));
    let resp = ui.add(btn).on_hover_text("Палитра: показать или спрятать панель цвета и материала");
    let c = resp.rect.center();
    let p = ui.painter();
    p.circle_filled(c, 10.5, Color32::from_rgb(215, 210, 198));
    p.circle_stroke(c, 10.5, Stroke::new(1.0, Color32::from_gray(90)));
    p.circle_filled(c + Vec2::new(-4.0, -4.0), 2.5, Color32::from_rgb(230, 75, 65));
    p.circle_filled(c + Vec2::new(4.0, -4.0), 2.5, Color32::from_rgb(245, 200, 60));
    p.circle_filled(c + Vec2::new(-4.5, 3.0), 2.5, Color32::from_rgb(75, 195, 110));
    p.circle_filled(c + Vec2::new(4.0, 3.5), 2.5, Color32::from_rgb(70, 145, 240));
    p.circle_filled(c + Vec2::new(0.0, 6.0), 1.8, Color32::from_gray(45));
    resp.clicked()
}

/// Красный крестик в правом верхнем углу вида: выйти из эскиза.
fn exit_button(ui: &egui::Ui, rect: Rect) -> bool {
    let mut clicked = false;
    egui::Area::new(egui::Id::unique("exit_sketch"))
        .fixed_pos(rect.right_top() + Vec2::new(-48.0, 12.0))
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(36.0), egui::Sense::click());
            let red = if resp.hovered() { Color32::from_rgb(255, 80, 70) } else { Color32::from_rgb(214, 52, 44) };
            ui.painter().circle_filled(r.center(), 17.0, red);
            let c = r.center();
            let stroke = Stroke::new(3.5, Color32::WHITE);
            ui.painter().line_segment([c + Vec2::new(-7.0, -7.0), c + Vec2::new(7.0, 7.0)], stroke);
            ui.painter().line_segment([c + Vec2::new(-7.0, 7.0), c + Vec2::new(7.0, -7.0)], stroke);
            clicked = resp.on_hover_text("Выйти из эскиза").clicked();
        });
    clicked
}

/// Число из текста поля: запятая как десятичный разделитель, пробелы, «мм» и «°» в конце не мешают.
fn parse_number(text: &str) -> Option<f64> {
    let clean: String = text
        .trim()
        .trim_end_matches(|c: char| c.is_alphabetic() || c == '°' || c.is_whitespace())
        .replace(',', ".")
        .replace('−', "-")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    clean.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Перетаскиваемое числовое поле, понимающее запятую вместо точки.
fn drag_value<N: egui::emath::Numeric>(v: &mut N) -> egui::DragValue<'_> {
    egui::DragValue::new(v).custom_parser(parse_number)
}

fn mm(v: &mut f64) -> egui::DragValue<'_> {
    drag_value(v).speed(0.25).max_decimals(1).suffix(" мм")
}

/// Сколько последних файлов показывать в меню «Файл».
const RECENT_COUNT: usize = 5;

/// Файл со списком последних открывавшихся деталей (по одному пути в строке).
fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join("MySolid3D"))
}

fn recent_list_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("recent.txt"))
}

fn prefs_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("prefs.json"))
}

fn load_recent() -> Vec<PathBuf> {
    let text = recent_list_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).take(RECENT_COUNT).collect()
}

/// Загрузить предпочтения (какие серверы включены).
fn load_prefs() -> (bool, bool) {
    // (api_enabled, mcp_enabled)
    if let Some(text) = prefs_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
            let api = val.get("api_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            let mcp = val.get("mcp_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            return (api, mcp);
        }
    }
    (false, false)
}

/// Сохранить предпочтения в конфиг.
fn save_prefs(api_enabled: bool, mcp_enabled: bool) {
    if let Some(path) = prefs_path() {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&PathBuf::from(".")));
        let prefs = serde_json::json!({
            "api_enabled": api_enabled,
            "mcp_enabled": mcp_enabled,
        });
        let _ = std::fs::write(&path, prefs.to_string());
    }
}

/// Состояние создания вспомогательной плоскости (по 3 точкам или по точке и линии).
#[derive(Clone, Default)]
pub(super) struct PlaneCreate {
    pub(super) points: Vec<DVec3>,
    pub(super) line: Option<(DVec3, DVec3)>,
}

impl PlaneCreate {
    pub(super) fn build_def(&self) -> Option<crate::model::PlaneDef> {
        if let (Some((a, b)), Some(&pt)) = (self.line, self.points.first()) {
            Some(crate::model::PlaneDef::PointAndLine { point: pt, line_a: a, line_b: b })
        } else if self.points.len() >= 3 {
            Some(crate::model::PlaneDef::ThreePoints([self.points[0], self.points[1], self.points[2]]))
        } else {
            None
        }
    }
}

/// Переименование строки дерева прямо в списке.
struct Rename {
    target: TreeItem,
    text: String,
    focus: bool,
}

/// Кнопка с иконкой глазика (включить/выключить видимость); `true` — по ней щёлкнули.
fn eye_button(ui: &mut egui::Ui, visible: bool) -> bool {
    let tip = if visible { "Скрыть плоскость в 3D-виде" } else { "Показать плоскость в 3D-виде" };
    let resp = ui.add(egui::Button::new("").small().min_size(Vec2::new(20.0, 18.0))).on_hover_text(tip);
    let c = resp.rect.center();
    let color = if visible { Color32::from_rgb(130, 220, 210) } else { Color32::from_gray(125) };
    let stroke = Stroke::new(1.3, color);
    let p = ui.painter();
    let pts_top = [
        c + Vec2::new(-6.5, 0.0),
        c + Vec2::new(-3.0, -3.5),
        c + Vec2::new(3.0, -3.5),
        c + Vec2::new(6.5, 0.0),
    ];
    let pts_bot = [
        c + Vec2::new(6.5, 0.0),
        c + Vec2::new(3.0, 3.5),
        c + Vec2::new(-3.0, 3.5),
        c + Vec2::new(-6.5, 0.0),
    ];
    p.line(pts_top.to_vec(), stroke);
    p.line(pts_bot.to_vec(), stroke);
    if visible {
        p.circle_filled(c, 2.2, color);
    } else {
        p.line_segment([c + Vec2::new(-5.5, 4.5), c + Vec2::new(5.5, -4.5)], Stroke::new(1.5, color));
    }
    resp.clicked()
}

/// Имя строки дерева: подпись либо поле переименования.
/// Возвращает `(щелчок, двойной щелчок, новое имя, Response подписи если не редактируется)`.
#[allow(clippy::too_many_arguments)]
fn name_cell(
    ui: &mut egui::Ui,
    rename: &mut Option<Rename>,
    target: TreeItem,
    name: &str,
    color: Option<Color32>,
    selected: bool,
    hover: Option<String>,
    right_rename: bool,
) -> (bool, bool, Option<String>, Option<egui::Response>) {
    if let Some(r) = rename.as_mut().filter(|r| r.target == target) {
        let resp = ui.add(egui::TextEdit::singleline(&mut r.text).desired_width(f32::INFINITY));
        let mut renamed = None;
        if r.focus {
            resp.request_focus();
            r.focus = false;
        } else if resp.lost_focus() {
            // Enter или щелчок в стороне — принять, Esc — отменить.
            let text = r.text.trim();
            if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !text.is_empty() {
                renamed = Some(text.to_string());
            }
            *rename = None;
        }
        return (false, false, renamed, None);
    }
    let mut text = egui::RichText::new(name);
    if let Some(color) = color {
        text = text.color(color);
    }
    let mut resp = ui.selectable_label(selected, text);
    if let Some(hover) = hover {
        resp = resp.on_hover_text(hover);
    }
    if right_rename && resp.secondary_clicked() {
        *rename = Some(Rename { target, text: name.to_string(), focus: true });
    }
    (resp.clicked(), resp.double_clicked(), None, Some(resp))
}

pub struct App {
    icons: Icons,
    part: Part,
    mesh: Arc<RenderMesh>,
    cad: CadWorker,
    cad_gen: u64,
    has_body: bool,
    mesh_dirty: bool,
    dirty: bool,
    cam: Camera,
    renderer: Arc<Mutex<Renderer>>,
    selection: Selection,
    hover_face: Option<usize>,
    hover_edge: Option<usize>,
    /// Идёт вращение или сдвиг вида: дорогие проверки видимости пропускаем, чтобы не тормозить.
    navigating: bool,
    /// Среднее время подготовки кадра, мс (показывается внизу окна).
    frame_ms: f32,
    sketch: Option<SketchEdit>,
    dim_edit: Option<DimEdit>,
    /// Элементы, отмеченные в дереве галочками (для объединения в группу).
    checked: Vec<u64>,
    rename: Option<Rename>,
    /// Последние открывавшиеся файлы, самый свежий — первый.
    recent: Vec<PathBuf>,
    /// Цвета изменились — их нужно заново передать в видеокарту.
    colors_dirty: bool,
    snap: bool,
    /// Привязка к точкам и линиям: текущего эскиза, более ранних эскизов и самого тела.
    snap_objects: bool,
    grid_step: f64,
    status: String,
    need_fit: bool,
    /// Как рисуется тело: с рёбрами, каркас, прозрачное и т.д.
    render_mode: RenderMode,
    /// Область 3D-вида на прошлом кадре (для кнопок масштаба).
    view_rect: Rect,
    /// Загруженная картинка-подложка: (путь, текстура и отношение высоты к ширине).
    image_tex: std::collections::HashMap<String, Option<(egui::TextureHandle, f32)>>,
    /// Картинки-подложки в сцене OpenGL: их набор на момент последней загрузки в видеокарту и готовые пиксели.
    gl_images_key: String,
    decoded_images: std::collections::HashMap<String, Option<(u32, u32, Arc<Vec<u8>>)>>,
    /// Сервер для управления программой извне (нейросети, скрипты) и очередь его запросов.
    api: Option<crate::server::ApiServer>,
    api_rx: Option<std::sync::mpsc::Receiver<crate::server::ApiRequest>>,
    api_port: u16,
    /// Область (номер фигуры или элементарной ячейки), на строку которой наведён курсор в свойствах.
    region_hover: Option<usize>,
    /// Режим создания вспомогательной плоскости по 3 точкам или по точке и линии.
    plane_create: Option<PlaneCreate>,
    /// Режим выбора 3D-вершины для смещения плоскости старта у бобышки/выреза (`feature_id`).
    pick_extrude_vertex: Option<u64>,
    /// Области, предвыбранные на чертеже внутри эскиза до нажатия «Бобышка»/«Вырез».
    sketch_pre_regions: Option<(u64, Vec<DVec2>)>,
    /// История для отмены и повтора: состояния детали до каждого изменения.
    undo: Vec<Part>,
    redo: Vec<Part>,
    /// Последнее зафиксированное в истории состояние детали и его хэш.
    base: Part,
    base_hash: u64,
    /// Идёт фоновое перестроение модели.
    /// Идёт фоновый пересчёт модели; при `build_clean` по его завершении база истории обновится сама.
    building: bool,
    /// Текст текущего шага пересчёта для индикатора вверху окна.
    build_label: String,
    /// Пока строится открытая деталь, подгоняем камеру.
    fit_while_building: bool,
    /// Перед перестроением деталь совпадала с историей (уточнение рёбер/плоскостей — не правка).
    build_clean: bool,
    /// Что красит палитра: всю деталь (иначе выбранные грани).
    paint_part: bool,
    had_faces: bool,
    /// Окно закрытия программы с несохранёнными изменениями: показан вопрос; закрытие разрешено.
    ask_exit: bool,
    allow_close: bool,
    /// Показывать ли плавающую панель палитры и раскраски граней.
    show_palette: bool,
    /// Раскрыта ли раскладушка с переходными цветами.
    palette_open: bool,
    /// Запомненная сила свечения при включении «Светящегося цвета».
    glow_strength: f32,
    /// Файл, в который сохраняется деталь (Ctrl+S), и хэш её состояния в момент сохранения.
    file: Option<PathBuf>,
    saved_hash: u64,
    title: String,
    /// Последние введённые размеры — подставляются в новые элементы.
    last_fillet: f64,
    last_chamfer: f64,
    last_depth: f64,
    /// Счётчик обновлений 3D-сетки и кэш сечения плоскостью эскиза.
    mesh_rev: u64,
    section_cache: Option<(u64, Plane, crate::mesh::PlaneSection)>,
    /// Вспомогательная плоскость, открытая в контекстном меню по ПКМ в 3D-виде.
    datum_menu: Option<u64>,
    /// Диалог выбора режима импорта `.ms3d` / `.sldprt` («одним объектом» или «встроить деревом создания»).
    import_prompt: Option<ImportPrompt>,
    /// Откат дерева построения: если задано, модель строится только до этого ID (включительно; `0` — пустая).
    pub(super) rollback_after: Option<u64>,
    /// Журнал действий пользователя и их результатов (см. `journal.rs`).
    journal: journal::Journal,
    /// MCP сервер для Claude Desktop / Claude Code (процесс Python).
    mcp_child: Option<std::process::Child>,
    /// Запомненное состояние API для сохранения в конфиг.
    api_enabled_pref: bool,
    /// Запомненное состояние MCP для сохранения в конфиг.
    mcp_enabled_pref: bool,
}

/// Ожидающий подтверждения импорт `.ms3d`/`.sldprt`/`.sldasm`.
pub(super) struct ImportPrompt {
    pub(super) path: PathBuf,
    /// `true` — добавить/встроить в текущую деталь («Добавить объект из файла…»),
    /// `false` — открыть как новую деталь.
    pub(super) into_current: bool,
}

fn is_solidworks_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "sldprt" | "sldasm"))
}

/// Размеры показываются и вводятся в миллиметрах с точностью до 0,1.
fn fmt_mm(v: f64) -> String {
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn draw_shape(painter: &Painter, cam: &Camera, rect: Rect, plane: &Plane, s: &SketchShape, stroke: Stroke) {
    let screen = |q: DVec2| cam.project(rect, plane.to_world(q));
    let has_construction = (0..).map_while(|i| s.segment(i).map(|_| i)).any(|i| s.segment_construction(i));
    if !has_construction {
        let pts: Vec<Pos2> = s.outline().iter().map(|p| screen(*p)).collect();
        painter.line(pts, stroke);
        return;
    }
    // Линии построения рисуются штрихами, остальные сегменты — сплошными.
    let mut i = 0;
    while let Some((a, _b, _bulge)) = s.segment(i) {
        let mut pts = vec![a];
        s.segment_outline(i, &mut pts);
        let line: Vec<Pos2> = pts.into_iter().map(screen).collect();
        if s.segment_construction(i) {
            painter.extend(egui::Shape::dashed_line(&line, Stroke::new(stroke.width * 0.75, stroke.color), 8.0, 5.0));
        } else {
            painter.line(line, stroke);
        }
        i += 1;
    }
}

/// Расстояние в пикселях от точки до отрезка на экране.
fn screen_segment_distance(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    let d = b - a;
    let len2 = d.length_sq();
    let t = if len2 < 1e-6 { 0.0 } else { ((p - a).dot(d) / len2).clamp(0.0, 1.0) };
    (a + d * t - p).length()
}

/// Рисует полупрозрачную заливку (с поддержкой невыпуклых фигур и дырок) и обводку контура области.
pub(super) fn paint_region_fill(
    painter: &Painter,
    outer: &[Pos2],
    holes: &[Vec<Pos2>],
    fill: Color32,
    stroke: Stroke,
) {
    let clean = |pts: &[Pos2]| -> Vec<Pos2> {
        let mut out: Vec<Pos2> = Vec::with_capacity(pts.len());
        for &p in pts {
            if out.last().is_none_or(|q| (*q - p).length_sq() > 0.25) {
                out.push(p);
            }
        }
        if out.len() > 2 && (out[0] - *out.last().unwrap()).length_sq() <= 0.25 {
            out.pop();
        }
        out
    };
    let area2 = |pts: &[Pos2]| -> f32 {
        let n = pts.len();
        if n < 3 {
            return 0.0;
        }
        (0..n).map(|i| pts[i].x * pts[(i + 1) % n].y - pts[(i + 1) % n].x * pts[i].y).sum()
    };

    let mut poly = clean(outer);
    if poly.len() < 3 {
        return;
    }
    if area2(&poly) < 0.0 {
        poly.reverse();
    }

    // Приводим отверстия к противоположной ориентации и вшиваем их во внешний контур мостом.
    let mut cleaned_holes: Vec<Vec<Pos2>> = holes
        .iter()
        .map(|h| {
            let mut hp = clean(h);
            if area2(&hp) > 0.0 {
                hp.reverse();
            }
            hp
        })
        .filter(|h| h.len() >= 3)
        .collect();
    cleaned_holes.sort_by(|a, b| {
        let max_x = |h: &[Pos2]| h.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        max_x(b).total_cmp(&max_x(a))
    });

    for hole in &cleaned_holes {
        let Some((mi, _)) = hole.iter().enumerate().max_by(|a, b| a.1.x.total_cmp(&b.1.x)) else {
            continue;
        };
        let m = hole[mi];
        // Ищем ближайшую вершину внешнего контура, к которой можно провести отрезок, не пересекающий грани.
        let best_v = (0..poly.len()).min_by(|&ia, &ib| (poly[ia] - m).length_sq().total_cmp(&(poly[ib] - m).length_sq()));
        let Some(vi) = best_v else { continue };
        let mut merged = Vec::with_capacity(poly.len() + hole.len() + 2);
        merged.extend_from_slice(&poly[..=vi]);
        for k in 0..=hole.len() {
            merged.push(hole[(mi + k) % hole.len()]);
        }
        merged.extend_from_slice(&poly[vi..]);
        poly = merged;
    }

    // Ear clipping для простого многоугольника.
    let cross = |a: Pos2, b: Pos2, c: Pos2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    let in_tri = |p: Pos2, a: Pos2, b: Pos2, c: Pos2| {
        cross(a, b, p) >= -1e-4 && cross(b, c, p) >= -1e-4 && cross(c, a, p) >= -1e-4
    };
    let mut indices: Vec<usize> = (0..poly.len()).collect();
    let mut mesh = egui::Mesh::default();
    for &p in &poly {
        mesh.colored_vertex(p, fill);
    }
    let mut guard = indices.len() * indices.len() + 16;
    let mut cursor = 0usize;
    let mut min_cross = 1e-4_f32;
    while indices.len() >= 3 && guard > 0 {
        guard -= 1;
        let len = indices.len();
        let i0 = indices[cursor % len];
        let i1 = indices[(cursor + 1) % len];
        let i2 = indices[(cursor + 2) % len];
        let (a, b, c) = (poly[i0], poly[i1], poly[i2]);
        let is_ear = cross(a, b, c) > min_cross
            && !indices.iter().any(|&k| k != i0 && k != i1 && k != i2 && in_tri(poly[k], a, b, c));
        if is_ear {
            mesh.add_triangle(i0 as u32, i1 as u32, i2 as u32);
            indices.remove((cursor + 1) % len);
            if indices.is_empty() {
                break;
            }
            cursor %= indices.len();
            min_cross = 1e-4;
        } else {
            cursor = (cursor + 1) % len;
            if cursor == 0 && min_cross > 0.0 {
                min_cross = -1e-6;
            }
        }
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
    if stroke.width > 0.0 {
        painter.add(egui::Shape::closed_line(clean(outer), stroke));
        for h in holes {
            let hc = clean(h);
            if hc.len() >= 3 {
                painter.add(egui::Shape::closed_line(hc, stroke));
            }
        }
    }
}

fn point_in_quad(q: &[Pos2; 4], p: Pos2) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (q[i], q[(i + 1) % 4]);
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign != 0.0 && cross.signum() != sign {
            return false;
        }
        sign = cross.signum();
    }
    sign != 0.0
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        let gl = cc.gl.as_ref().ok_or("не удалось получить контекст OpenGL")?;
        let renderer = Renderer::new(gl)?;
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let cad = CadWorker::start(cc.egui_ctx.clone());

        // Загрузить предпочтения из конфига
        let (api_enabled_pref, mcp_enabled_pref) = load_prefs();

        let mut app = Self {
            icons: Icons::load(&cc.egui_ctx)?,
            part: Part::default(),
            mesh: Arc::default(),
            cad,
            cad_gen: 0,
            has_body: false,
            mesh_dirty: false,
            dirty: false,
            cam: Camera::default(),
            renderer: Arc::new(Mutex::new(renderer)),
            selection: Selection::None,
            hover_face: None,
            hover_edge: None,
            navigating: false,
            frame_ms: 0.0,
            sketch: None,
            dim_edit: None,
            checked: Vec::new(),
            rename: None,
            recent: load_recent(),
            colors_dirty: false,
            snap: true,
            snap_objects: true,
            grid_step: 1.0,
            status: String::new(),
            need_fit: false,
            render_mode: RenderMode::Solid,
            view_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)),
            image_tex: Default::default(),
            region_hover: None,
            plane_create: None,
            pick_extrude_vertex: None,
            sketch_pre_regions: None,
            gl_images_key: String::new(),
            decoded_images: Default::default(),
            api: None,
            api_rx: None,
            api_port: 8765,
            undo: Vec::new(),
            redo: Vec::new(),
            base: Part::default(),
            base_hash: 0,
            building: false,
            build_label: String::new(),
            fit_while_building: false,
            build_clean: false,
            paint_part: true,
            had_faces: false,
            ask_exit: false,
            allow_close: false,
            show_palette: false,
            palette_open: false,
            glow_strength: 1.0,
            file: None,
            saved_hash: 0,
            title: String::new(),
            last_fillet: 2.0,
            last_chamfer: 1.0,
            last_depth: 10.0,
            mesh_rev: 0,
            section_cache: None,
            datum_menu: None,
            import_prompt: None,
            rollback_after: None,
            journal: journal::Journal::new(),
            mcp_child: None,
            api_enabled_pref,
            mcp_enabled_pref,
        };
        app.reset_history();
        let _ = crate::win_assoc::ensure_registered(false);
        // Файл детали можно передать аргументом командной строки (в т.ч. «Открыть с помощью»).
        // Ключ `--api` (или `--api=порт`) включает сервер для нейросетей.
        let mut api_on = api_enabled_pref;  // По умолчанию включить если было включено раньше
        let mut mcp_on = mcp_enabled_pref;
        let mut file = None;
        for arg in std::env::args_os().skip(1) {
            match arg.to_string_lossy().strip_prefix("--api") {
                Some(rest) => {
                    api_on = true;
                    if let Some(port) = rest.strip_prefix('=').and_then(|p| p.parse::<u16>().ok()) {
                        app.api_port = port;
                    }
                }
                None => match arg.to_string_lossy().strip_prefix("--mcp") {
                    Some(_rest) => {
                        mcp_on = true;
                    }
                    None => file = file.or(Some(arg)),
                },
            }
        }
        if let Some(path) = file {
            app.load(Path::new(&path));
        }
        if api_on {
            let ctx = cc.egui_ctx.clone();
            app.api_set_enabled(&ctx, true);
        }
        if mcp_on {
            let ctx = cc.egui_ctx.clone();
            app.mcp_set_enabled(&ctx, true);
        }
        Ok(app)
    }

    /// ID элемента, перед которым останавливается пересчёт (редактируемый эскиз или откат дерева).
    pub(super) fn rollback_stop_id(&self) -> Option<u64> {
        let after = self.rollback_after?;
        if after == 0 {
            return self.part.features.first().map(|f| f.id);
        }
        let idx = self.part.features.iter().position(|f| f.id == after)?;
        self.part.features.get(idx + 1).map(|f| f.id)
    }

    /// Ставит пересчёт модели в очередь фонового CAD-потока без блокировки интерфейса.
    fn request_rebuild(&mut self) {
        let stop = self
            .sketch
            .as_ref()
            .map(|e| e.id)
            .or_else(|| self.rollback_stop_id());
        if !self.building {
            self.build_clean = self.history_clean();
        }
        self.dirty = false;
        self.building = true;
        if self.build_label.is_empty() {
            self.build_label = "Пересчёт…".into();
        }
        self.cad_gen = self.cad_gen.wrapping_add(1);
        self.cad.request_rebuild(self.cad_gen, self.part.clone(), stop);
    }

    /// Принимает готовые обновления от фонового CAD-потока.
    fn poll_cad(&mut self) {
        let mut latest = None;
        while let Some(u) = self.cad.try_recv() {
            if u.gen_id == self.cad_gen {
                latest = Some(u);
            }
        }
        if let Some(u) = latest {
            self.apply_cad_update(u);
        }
    }

    fn apply_cad_update(&mut self, u: CadUpdate) {
        for (id, err) in u.errors {
            if let Some(f) = self.part.feature_mut(id) {
                f.error = err;
            }
        }
        for (id, edges) in u.feature_edges {
            if let Some(f) = self.part.feature_mut(id) {
                match &mut f.kind {
                    FeatureKind::Fillet { edges: e, .. } | FeatureKind::Chamfer { edges: e, .. } => *e = edges,
                    _ => {}
                }
            }
        }
        self.part.edge_dirs = u.edge_dirs;
        for (id, plane, support) in u.sketch_planes {
            if let Some(sk) = self.part.sketch_mut(id) {
                sk.plane = plane;
                sk.support = support;
            }
        }
        self.mesh = u.mesh;
        self.mesh_rev = self.mesh_rev.wrapping_add(1);
        self.section_cache = None;
        self.has_body = u.has_body;
        self.mesh_dirty = true;
        self.colors_dirty = true;
        self.hover_face = None;
        self.hover_edge = None;
        if matches!(self.selection, Selection::Face(_) | Selection::Faces(_) | Selection::Edges(_)) {
            self.selection = Selection::None;
        }
        match u.pending {
            Some((i, name)) => {
                let info = format!("{name} ({}/{})", i + 1, self.part.features.len());
                self.status = format!("Построение: {info}");
                self.build_label = info;
                self.building = true;
                if self.fit_while_building {
                    self.need_fit = true;
                }
            }
            None => {
                if self.building {
                    self.status.clear();
                    self.building = false;
                }
                self.build_label.clear();
                self.fit_while_building = false;
                if self.build_clean {
                    self.commit_base();
                }
            }
        }
    }

    /// Контур пересечения и штриховка 3D-тела плоскостью `plane` (с кэшем по версии сетки).
    pub(super) fn plane_section(&mut self, plane: Plane) -> crate::mesh::PlaneSection {
        if let Some((rev, cached_plane, ref sec)) = self.section_cache {
            if rev == self.mesh_rev && cached_plane == plane {
                return sec.clone();
            }
        }
        let sec = self.mesh.slice_plane(plane.origin, plane.x, plane.y);
        self.section_cache = Some((self.mesh_rev, plane, sec.clone()));
        sec
    }

    /// Синхронное перестроение (используется HTTP API перед формированием ответа).
    fn cad_sync_now(&mut self) {
        let stop = self
            .sketch
            .as_ref()
            .map(|e| e.id)
            .or_else(|| self.rollback_stop_id());
        self.cad_gen = self.cad_gen.wrapping_add(1);
        if let Some(u) = self.cad.rebuild_sync(self.cad_gen, self.part.clone(), stop) {
            self.apply_cad_update(u);
        }
        self.dirty = false;
        self.building = false;
        self.build_label.clear();
    }

    fn upload_colors(&mut self, frame: &eframe::Frame) {
        if let Some(gl) = frame.gl() {
            self.renderer.lock().unwrap().upload_colors(gl, &self.part.vertex_colors(&self.mesh, &[]));
        }
        self.colors_dirty = false;
    }

    // ---------- отмена и повтор ----------

    fn history_clean(&self) -> bool {
        self.part.content_hash() == self.base_hash
    }

    /// Текущее состояние детали становится «зафиксированным» без нового шага истории.
    fn commit_base(&mut self) {
        self.base = self.part.clone();
        self.base_hash = self.part.content_hash();
    }

    fn reset_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.commit_base();
        self.saved_hash = self.base_hash;
    }

    /// В конце кадра, когда кнопка мыши отпущена и ничего не вводится, запоминает сделанное изменение.
    fn track_history(&mut self, ctx: &egui::Context) {
        if self.dirty || self.building {
            return;
        }
        if ctx.input(|i| i.pointer.any_down()) || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let hash = self.part.content_hash();
        if hash != self.base_hash {
            let previous = std::mem::replace(&mut self.base, self.part.clone());
            self.journal_change(&previous);
            self.undo.push(previous);
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.base_hash = hash;
        }
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo.pop() {
            let current = std::mem::replace(&mut self.base, previous.clone());
            self.redo.push(current.clone());
            self.restore(previous);
            self.journal_after_rebuild("Отмена (Ctrl+Z)", Some(current));
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            let current = std::mem::replace(&mut self.base, next.clone());
            self.undo.push(current.clone());
            self.restore(next);
            self.journal_after_rebuild("Повтор (Ctrl+Y)", Some(current));
        }
    }

    fn restore(&mut self, part: Part) {
        self.part = part;
        self.base_hash = self.part.content_hash();
        self.dirty = true;
        self.rename = None;
        self.dim_edit = None;
        let part = &self.part;
        self.checked.retain(|c| part.feature(*c).is_some());
        if let Some(edit) = &mut self.sketch {
            if part.sketch(edit.id).is_some() {
                edit.selected = None;
                edit.dim_first = None;
                edit.op = None;
                edit.stop_chain();
            } else {
                self.sketch = None;
                self.cam.set_iso();
            }
        }
        self.selection = match self.selection {
            Selection::Feature(id) if self.part.feature(id).is_some() => Selection::Feature(id),
            Selection::Plane(i) => Selection::Plane(i),
            _ => Selection::None,
        };
    }

    // ---------- действия ----------

    fn start_sketch(&mut self) {
        let (plane, support) = match self.selection {
            Selection::Plane(i) => (BASE_PLANES[i], None),
            Selection::Feature(pid) if self.part.datum_plane(pid).is_some() => {
                let dp = self.part.datum_plane(pid).unwrap();
                (dp.plane, Some(SketchSupport::DatumPlane(pid)))
            }
            Selection::Face(i) => match self.mesh.faces.get(i) {
                Some(f) if f.planar => (
                    Plane::from_normal(f.origin, f.normal),
                    Some(SketchSupport::Face { point: f.origin, normal: f.normal }),
                ),
                _ => {
                    self.status = "Эскиз можно создать только на плоской грани".into();
                    return;
                }
            },
            _ => {
                self.status = "Сначала выберите базовую/вспомогательную плоскость (в дереве) или плоскую грань детали".into();
                return;
            }
        };
        self.plane_create = None;
        self.pick_extrude_vertex = None;
        let id = self.part.add("Эскиз", FeatureKind::Sketch(Sketch::with_support(plane, support)));
        self.enter_sketch(id);
    }

    fn enter_sketch(&mut self, id: u64) {
        let Some(plane) = self.part.sketch(id).map(|s| s.plane) else { return };
        self.plane_create = None;
        self.pick_extrude_vertex = None;
        self.cam.look_at_plane(&plane);
        let mut edit = SketchEdit::new(id);
        if let Some((sid, anchors)) = &self.sketch_pre_regions {
            if *sid == id {
                edit.pre_regions = anchors.clone();
            }
        }
        self.sketch = Some(edit);
        let name = self.part.feature(id).map_or(String::new(), |f| f.name.clone());
        self.journal_log(&format!("Вход в эскиз «{name}»"), &[], false);
        self.selection = Selection::Feature(id);
        self.status.clear();
        self.dirty = true;
    }

    fn exit_sketch(&mut self) {
        if let Some(edit) = &self.sketch {
            if edit.pre_regions.is_empty() {
                if self.sketch_pre_regions.as_ref().is_some_and(|(sid, _)| *sid == edit.id) {
                    self.sketch_pre_regions = None;
                }
            } else {
                self.sketch_pre_regions = Some((edit.id, edit.pre_regions.clone()));
            }
        }
        // Контуры из одной точки (начали и бросили) не сохраняем.
        if let Some(sketch) = self.sketch.as_ref().and_then(|e| self.part.sketch_mut(e.id)) {
            let stub = |s: &SketchShape| matches!(s, SketchShape::Path { points, .. } if points.len() < 2);
            while let Some(i) = sketch.shapes.iter().position(stub) {
                sketch.remove_shape(i);
            }
            if sketch.shapes.iter().any(|s| !s.is_closed() && !s.is_construction()) && !sketch.extract_regions().is_empty() == false {
                self.status = "В эскизе остался незамкнутый контур — вытянуть его не получится".into();
            }
        }
        if let Some(id) = self.sketch.as_ref().map(|e| e.id) {
            let name = self.part.feature(id).map_or(String::new(), |f| f.name.clone());
            self.journal_log(&format!("Выход из эскиза «{name}»"), &[], false);
        }
        self.sketch = None;
        self.dim_edit = None;
        self.cam.set_iso();
        self.need_fit = true;
        self.dirty = true;
    }

    fn pick_sketch_for_feature(&mut self) -> Option<u64> {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let selected = match self.selection {
            Selection::Feature(id) if self.part.sketch(id).is_some() => Some(id),
            _ => None,
        };
        let sketches = || self.part.features.iter().rev().filter(|f| matches!(f.kind, FeatureKind::Sketch(_)));
        let sketch = selected
            .or_else(|| sketches().find(|f| !self.part.is_sketch_used(f.id)).map(|f| f.id))
            .or_else(|| sketches().next().map(|f| f.id));
        if sketch.is_none() {
            self.status = "Сначала создайте эскиз".into();
        }
        sketch
    }

    fn finish_sketch_feature(&mut self, id: u64, sketch: u64) {
        if let Some((sid, anchors)) = self.sketch_pre_regions.take().filter(|(sid, _)| *sid == sketch) {
            if let Some(sk) = self.part.sketch_mut(sid) {
                sk.set_region_anchors(id, anchors);
            }
        }
        self.selection = Selection::Feature(id);
        self.status.clear();
        if self.part.sketch(sketch).is_some_and(|s| s.extract_regions().len() > 1 && s.region_anchors_of(id).is_none()) {
            self.status = "В эскизе несколько областей — выберите нужные прямо щелчком по областям на чертеже или в свойствах".into();
        }
        self.dirty = true;
    }

    fn add_extrude(&mut self, cut: bool) {
        let Some(sketch) = self.pick_sketch_for_feature() else { return };
        let id = if cut {
            self.part.add(
                "Вырез-Вытянуть",
                FeatureKind::Cut {
                    sketch,
                    depth: self.last_depth,
                    through_all: false,
                    flip: false,
                    both: false,
                    through_all2: false,
                    depth2: self.last_depth,
                    start: crate::model::ExtrudeStart::SketchPlane,
                },
            )
        } else {
            self.part.add(
                "Бобышка-Вытянуть",
                FeatureKind::Boss {
                    sketch,
                    depth: self.last_depth,
                    flip: false,
                    both: false,
                    depth2: self.last_depth,
                    separate: false,
                    start: crate::model::ExtrudeStart::SketchPlane,
                },
            )
        };
        self.finish_sketch_feature(id, sketch);
    }

    fn add_thin_extrude(&mut self, cut: bool) {
        let Some(sketch) = self.pick_sketch_for_feature() else { return };
        let title = if cut { "Вырез-Тонкостенный" } else { "Бобышка-Тонкостенная" };
        let id = self.part.add(
            title,
            FeatureKind::ThinBoss {
                sketch,
                depth: self.last_depth,
                wall: 1.5,
                flip: false,
                both: false,
                depth2: self.last_depth,
                cut,
                separate: false,
                start: crate::model::ExtrudeStart::SketchPlane,
            },
        );
        self.finish_sketch_feature(id, sketch);
    }

    fn add_revolve(&mut self, cut: bool) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let has_closed = |sk: &Sketch| !sk.extract_regions().is_empty() || sk.shapes.iter().any(|s| s.is_closed());
        let first_line_of = |sk: &Sketch, constr_only: bool| -> Option<(usize, usize)> {
            for (si, sh) in sk.shapes.iter().enumerate() {
                let mut seg = 0;
                while let Some((a, b, bulge)) = sh.segment(seg) {
                    if bulge.abs() <= 1e-6
                        && (b - a).length() >= MIN_SIZE
                        && (!constr_only || sh.segment_construction(seg))
                    {
                        return Some((si, seg));
                    }
                    seg += 1;
                }
            }
            None
        };
        let sel_id = match self.selection {
            Selection::Feature(id) => Some(id),
            _ => None,
        };
        let sketches: Vec<(u64, &Sketch)> = self
            .part
            .features
            .iter()
            .filter_map(|f| match &f.kind {
                FeatureKind::Sketch(s) => Some((f.id, s)),
                _ => None,
            })
            .collect();
        let sketch = sel_id
            .filter(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_closed(s)))
            .or_else(|| {
                self.checked
                    .iter()
                    .copied()
                    .find(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_closed(s)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .find(|&&(id, s)| !self.part.is_sketch_used(id) && has_closed(s))
                    .map(|&(id, _)| id)
            })
            .or_else(|| sketches.iter().rev().find(|&&(_, s)| has_closed(s)).map(|&(id, _)| id))
            .or_else(|| self.pick_sketch_for_feature());
        let Some(sketch) = sketch else {
            self.status = "Сначала создайте эскиз с контуром вращения".into();
            return;
        };

        let sk = self.part.sketch(sketch).unwrap();
        let axis = if let Some((si, seg)) = first_line_of(sk, true) {
            RevolveAxis::Segment(si, seg)
        } else {
            let other_line = sel_id
                .filter(|&id| id != sketch)
                .and_then(|id| {
                    self.part
                        .sketch(id)
                        .and_then(|s| first_line_of(s, true).or_else(|| first_line_of(s, false)))
                        .map(|(si, sg)| (id, si, sg))
                })
                .or_else(|| {
                    self.checked.iter().copied().filter(|&id| id != sketch).find_map(|id| {
                        self.part
                            .sketch(id)
                            .and_then(|s| first_line_of(s, true).or_else(|| first_line_of(s, false)))
                            .map(|(si, sg)| (id, si, sg))
                    })
                });
            if let Some((oid, si, sg)) = other_line {
                RevolveAxis::OtherSketchSegment(oid, si, sg)
            } else {
                sk.default_revolve_axis()
            }
        };
        let id = self.part.add(
            if cut { "Вырез-Вращать" } else { "Бобышка-Вращать" },
            FeatureKind::Revolve { sketch, angle: 360.0, axis, flip: false, cut, separate: false },
        );
        self.finish_sketch_feature(id, sketch);
    }

    fn add_helix(&mut self) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let has_circle = |sk: &Sketch| sk.shapes.iter().any(|s| matches!(s, SketchShape::Circle { .. }));
        let has_closed = |sk: &Sketch| !sk.extract_regions().is_empty() || sk.shapes.iter().any(|s| s.is_closed());
        let first_line_of = |sk: &Sketch| -> Option<(usize, usize)> {
            let mut fallback = None;
            for (si, sh) in sk.shapes.iter().enumerate() {
                let mut seg = 0;
                while let Some((a, b, bulge)) = sh.segment(seg) {
                    if bulge.abs() <= 1e-6 && (b - a).length() >= MIN_SIZE {
                        if sh.is_construction() {
                            return Some((si, seg));
                        }
                        if fallback.is_none() {
                            fallback = Some((si, seg));
                        }
                    }
                    seg += 1;
                }
            }
            fallback
        };

        let sel_id = match self.selection {
            Selection::Feature(id) => Some(id),
            _ => None,
        };
        let sketches: Vec<(u64, &Sketch)> = self
            .part
            .features
            .iter()
            .filter_map(|f| match &f.kind {
                FeatureKind::Sketch(s) => Some((f.id, s)),
                _ => None,
            })
            .collect();
        if sketches.is_empty() {
            self.status = "Сначала создайте эскиз с окружностью (и эскиз с осью спирали)".into();
            return;
        }

        // Выбираем эскиз с окружностью/профилем (учитывая выделение, галочки и неиспользованные эскизы).
        let sketch_id = sel_id
            .filter(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_closed(s)))
            .or_else(|| {
                self.checked
                    .iter()
                    .copied()
                    .find(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_circle(s)))
            })
            .or_else(|| {
                self.checked
                    .iter()
                    .copied()
                    .find(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_closed(s)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .find(|&&(id, s)| !self.part.is_sketch_used(id) && has_circle(s))
                    .map(|&(id, _)| id)
            })
            .or_else(|| sketches.iter().rev().find(|&&(_, s)| has_circle(s)).map(|&(id, _)| id))
            .or_else(|| sketches.iter().rev().find(|&&(_, s)| has_closed(s)).map(|&(id, _)| id))
            .unwrap_or_else(|| sketches.last().unwrap().0);

        let sk = self.part.sketch(sketch_id).unwrap();
        // Ищем ось: сперва прямой отрезок на другом эскизе (приоритет отмеченному/выделенному/неиспользованному).
        let other_axis = sel_id
            .filter(|&id| id != sketch_id)
            .and_then(|id| self.part.sketch(id).and_then(first_line_of).map(|(si, sg)| (id, si, sg)))
            .or_else(|| {
                self.checked
                    .iter()
                    .copied()
                    .filter(|&id| id != sketch_id)
                    .find_map(|id| self.part.sketch(id).and_then(first_line_of).map(|(si, sg)| (id, si, sg)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .filter(|&&(id, _)| id != sketch_id && !self.part.is_sketch_used(id))
                    .find_map(|&(id, s)| first_line_of(s).map(|(si, sg)| (id, si, sg)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .filter(|&&(id, _)| id != sketch_id)
                    .find_map(|&(id, s)| first_line_of(s).map(|(si, sg)| (id, si, sg)))
            });

        let axis = if let Some((oid, si, sg)) = other_axis {
            HelixAxis::OtherSketchSegment(oid, si, sg)
        } else if let Some((si, sg)) = first_line_of(sk) {
            HelixAxis::Segment(si, sg)
        } else if sk.plane.normal().z.abs() > 0.9 {
            HelixAxis::GlobalZ
        } else {
            HelixAxis::SketchY
        };

        let (axis_origin, axis_dir, axis_len) = self
            .part
            .helix_axis_3d(None, sk, axis)
            .unwrap_or((sk.plane.origin, sk.plane.y, 40.0));
        let circle = sk.shapes.iter().find_map(|s| match *s {
            SketchShape::Circle { cx, cy, r } => Some((DVec2::new(cx, cy), r)),
            _ => None,
        });
        let (mode, section_diameter, pitch, turns) = if let Some((c2, r)) = circle {
            let c3 = sk.plane.to_world(c2);
            let proj = axis_origin + axis_dir * (c3 - axis_origin).dot(axis_dir);
            if (c3 - proj).length() <= r * 1.05 {
                let d = (r * 0.25).clamp(1.0, 5.0);
                let p = (d * 2.5).max(8.0);
                let t = (axis_len / p).clamp(2.0, 12.0).round().max(2.0);
                (HelixMode::OnCircle, d, p, t)
            } else {
                (HelixMode::Profile, 3.0, 8.0, 3.0)
            }
        } else {
            (HelixMode::Profile, 3.0, 8.0, 3.0)
        };

        let id = self.part.add(
            "Спираль",
            FeatureKind::Helix {
                sketch: sketch_id,
                axis,
                mode,
                pitch,
                turns,
                section_diameter,
                flip: false,
                left_hand: false,
                cut: false,
                separate: false,
            },
        );
        self.finish_sketch_feature(id, sketch_id);
    }

    fn add_sweep(&mut self, cut: bool) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let has_closed = |sk: &Sketch| !sk.extract_regions().is_empty() || sk.shapes.iter().any(|s| s.is_closed());
        let first_path_of = |sk: &Sketch, allow_closed: bool| -> Option<usize> {
            // Сначала ищем незамкнутую не-вспомогательную траекторию, затем любую не-вспомогательную.
            sk.shapes
                .iter()
                .position(|s| !s.is_construction() && !s.is_closed())
                .or_else(|| {
                    if allow_closed {
                        sk.shapes.iter().position(|s| !s.is_construction())
                    } else {
                        None
                    }
                })
                .or_else(|| sk.shapes.iter().position(|s| !s.is_closed()))
        };
        let sel_id = match self.selection {
            Selection::Feature(id) => Some(id),
            _ => None,
        };
        let sketches: Vec<(u64, &Sketch)> = self
            .part
            .features
            .iter()
            .filter_map(|f| match &f.kind {
                FeatureKind::Sketch(s) => Some((f.id, s)),
                _ => None,
            })
            .collect();
        if sketches.is_empty() {
            self.status = "Сначала создайте эскиз профиля и эскиз траектории".into();
            return;
        }
        // Выбираем эскиз с замкнутым профилем.
        let sketch_id = sel_id
            .filter(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_closed(s)))
            .or_else(|| {
                self.checked
                    .iter()
                    .copied()
                    .find(|&id| sketches.iter().any(|&(sid, s)| sid == id && has_closed(s)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .find(|&&(id, s)| !self.part.is_sketch_used(id) && has_closed(s))
                    .map(|&(id, _)| id)
            })
            .or_else(|| sketches.iter().rev().find(|&&(_, s)| has_closed(s)).map(|&(id, _)| id))
            .unwrap_or_else(|| sketches.last().unwrap().0);

        // Ищем траекторию: в первую очередь на другом эскизе (предпочитая открытый путь).
        let other_path = sel_id
            .filter(|&id| id != sketch_id)
            .and_then(|id| self.part.sketch(id).and_then(|s| first_path_of(s, true)).map(|si| (id, si)))
            .or_else(|| {
                self.checked
                    .iter()
                    .copied()
                    .filter(|&id| id != sketch_id)
                    .find_map(|id| self.part.sketch(id).and_then(|s| first_path_of(s, true)).map(|si| (id, si)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .filter(|&&(id, _)| id != sketch_id)
                    .find_map(|&(id, s)| first_path_of(s, false).map(|si| (id, si)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .filter(|&&(id, _)| id != sketch_id && !self.part.is_sketch_used(id))
                    .find_map(|&(id, s)| first_path_of(s, true).map(|si| (id, si)))
            })
            .or_else(|| {
                sketches
                    .iter()
                    .rev()
                    .filter(|&&(id, _)| id != sketch_id)
                    .find_map(|&(id, s)| first_path_of(s, true).map(|si| (id, si)))
            });

        let Some((path_sketch, path_shape)) = other_path.or_else(|| {
            let sk = self.part.sketch(sketch_id)?;
            first_path_of(sk, false).map(|si| (sketch_id, si))
        }) else {
            self.status = "Не найдена траектория: нарисуйте кривую/отрезок/контур на другом эскизе".into();
            return;
        };

        let id = self.part.add(
            if cut { "Вырез по траектории" } else { "По траектории" },
            FeatureKind::Sweep {
                sketch: sketch_id,
                path_sketch,
                path_shape,
                frenet: false,
                cut,
                separate: false,
            },
        );
        self.finish_sketch_feature(id, sketch_id);
    }

    fn pick_pattern_source(&self) -> Option<u64> {
        let sel_id = match self.selection {
            Selection::Feature(id) => Some(id),
            _ => None,
        };
        let is_op = |id: u64| {
            self.part.feature(id).is_some_and(|f| {
                matches!(
                    f.kind,
                    FeatureKind::Boss { .. }
                        | FeatureKind::ThinBoss { .. }
                        | FeatureKind::Cut { .. }
                        | FeatureKind::Revolve { .. }
                        | FeatureKind::Helix { .. }
                        | FeatureKind::Sweep { .. }
                        | FeatureKind::Boolean { .. }
                        | FeatureKind::ImportBody { .. }
                        | FeatureKind::ImportSolidWorks { .. }
                )
            })
        };
        sel_id
            .filter(|&id| is_op(id))
            .or_else(|| self.checked.iter().copied().find(|&id| is_op(id)))
    }

    fn add_linear_pattern(&mut self) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let source = self.pick_pattern_source();
        let id = self.part.add(
            "Линейный массив",
            FeatureKind::LinearPattern {
                source,
                dir1: DVec3::X,
                count1: 3,
                spacing1: 10.0,
                dir2: DVec3::Y,
                count2: 1,
                spacing2: 10.0,
            },
        );
        self.finish_3d_feature(id);
    }

    fn add_circular_pattern(&mut self) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let source = self.pick_pattern_source();
        let id = self.part.add(
            "Круговой массив",
            FeatureKind::CircularPattern {
                source,
                axis_origin: DVec3::ZERO,
                axis_dir: DVec3::Z,
                count: 4,
                angle: 360.0,
                equal_spacing: true,
            },
        );
        self.finish_3d_feature(id);
    }

    fn add_mirror(&mut self) {
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let source = self.pick_pattern_source();
        let plane_id = self
            .checked
            .iter()
            .copied()
            .chain(match self.selection {
                Selection::Feature(id) => Some(id),
                _ => None,
            })
            .find(|&id| matches!(self.part.feature(id).map(|f| &f.kind), Some(FeatureKind::Plane(_))));
        let id = self.part.add(
            "Зеркальное отражение",
            FeatureKind::Mirror {
                source,
                plane_id,
                plane_origin: DVec3::ZERO,
                plane_normal: DVec3::X,
                merge: true,
            },
        );
        self.finish_3d_feature(id);
    }

    fn finish_3d_feature(&mut self, id: u64) {
        self.selection = Selection::Feature(id);
        self.status.clear();
        self.dirty = true;
    }

    fn add_boolean(&mut self, op: BooleanOp) {
        let bodies = self.part.available_bodies(None);
        let checked_bodies: Vec<Option<u64>> = self
            .checked
            .iter()
            .filter_map(|&cid| bodies.iter().find(|(bid, _)| *bid == Some(cid)).map(|(bid, _)| *bid))
            .collect();

        let (target, tool): (Option<u64>, Option<u64>) = if checked_bodies.len() >= 2 {
            (checked_bodies[0], checked_bodies[1])
        } else if checked_bodies.len() == 1 {
            let one = checked_bodies[0].unwrap();
            if bodies.iter().any(|(b, _)| b.is_none()) {
                (None, Some(one))
            } else if let Some((other, _)) = bodies.iter().find(|(b, _)| *b != Some(one) && b.is_some()) {
                (*other, Some(one))
            } else {
                (None, None)
            }
        } else if let Selection::Feature(sel) = self.selection {
            if bodies.iter().any(|(b, _)| *b == Some(sel)) && bodies.len() >= 2 {
                let first = bodies.iter().find(|(b, _)| *b != Some(sel)).unwrap().0;
                (first, Some(sel))
            } else if matches!(self.part.feature(sel).map(|f| &f.kind), Some(FeatureKind::Sketch(_)))
                && !bodies.is_empty()
            {
                (bodies[0].0, Some(sel))
            } else if bodies.len() >= 2 {
                (bodies[0].0, bodies[1].0)
            } else {
                (None, None)
            }
        } else if bodies.len() >= 2 {
            (bodies[0].0, bodies[1].0)
        } else {
            (None, None)
        };

        let Some(tool_id) = tool else {
            self.status = "Для булевой операции нужно два тела: включите «Как отдельное тело» у бобышки/вращения или добавьте объект через Файл → Добавить объект из .ms3d…".into();
            return;
        };
        let id = self.part.add(
            op.label(),
            FeatureKind::Boolean { op, target, tool: tool_id, separate: false },
        );
        self.checked.clear();
        self.selection = Selection::Feature(id);
        self.status.clear();
        self.dirty = true;
    }

    fn import_part_object(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Детали и сборки (MySolid3D, SolidWorks)", &["ms3d", "sldprt", "sldasm"])
            .add_filter("Деталь MySolid3D", &["ms3d"])
            .add_filter("SolidWorks (.sldprt, .sldasm)", &["sldprt", "sldasm"])
            .pick_file()
        else {
            return;
        };
        self.request_import(path, true);
    }

    /// Скругление или фаска на выбранных рёбрах; для выбранных граней — на всех их рёбрах.
    fn add_edge_feature(&mut self, chamfer: bool) {
        let face_edges = |list: &[usize]| {
            let mut out: Vec<DVec3> = Vec::new();
            for face in list.iter().filter_map(|&i| self.mesh.faces.get(i)) {
                for e in &face.edges {
                    if !out.iter().any(|o| (*o - *e).length() < 1e-4) {
                        out.push(*e);
                    }
                }
            }
            out
        };
        let edges: Vec<DVec3> = match &self.selection {
            Selection::Edges(list) => list.iter().filter_map(|&i| self.mesh.edges.get(i)).map(|e| e.mid).collect(),
            Selection::Face(i) => face_edges(&[*i]),
            Selection::Faces(list) => face_edges(list),
            _ => vec![],
        };
        if edges.is_empty() {
            self.status = "Сначала выберите рёбра или грани детали (Ctrl+щелчок — добавить к выбранным)".into();
            return;
        }
        let id = if chamfer {
            self.part.add("Фаска", FeatureKind::Chamfer { edges, distance: self.last_chamfer })
        } else {
            self.part.add("Скругление", FeatureKind::Fillet { edges, radius: self.last_fillet })
        };
        self.selection = Selection::Feature(id);
        self.status.clear();
        self.dirty = true;
    }

    fn new_part(&mut self) {
        self.part = Part::default();
        self.selection = Selection::None;
        self.sketch = None;
        self.dim_edit = None;
        self.plane_create = None;
        self.pick_extrude_vertex = None;
        self.sketch_pre_regions = None;
        self.rollback_after = None;
        self.checked.clear();
        self.rename = None;
        self.cam = Camera::default();
        self.status.clear();
        self.dirty = true;
        self.file = None;
        self.reset_history();
        self.journal_after_rebuild("Новая деталь", None);
    }

    /// «Сохранить» (Ctrl+S): в текущий файл; если файла ещё нет — как «Сохранить как…».
    fn save(&mut self) {
        match self.file.clone() {
            Some(path) => self.write_to(&path),
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) {
        let dir = self
            .file
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.recent.first().and_then(|p| p.parent().map(Path::to_path_buf)))
            .or_else(|| std::env::current_dir().ok());
        let name = match self.file.as_ref().and_then(|p| p.file_name()) {
            Some(n) => n.to_string_lossy().into_owned(),
            None => {
                let mut dirs = Vec::new();
                if let Some(d) = &dir {
                    dirs.push(d.clone());
                }
                if let Ok(cwd) = std::env::current_dir() {
                    if !dirs.contains(&cwd) {
                        dirs.push(cwd);
                    }
                }
                next_part_file_name(&dirs, &self.recent, "ms3d")
            }
        };
        let mut dialog = rfd::FileDialog::new().add_filter("Деталь MySolid3D", &["ms3d"]).set_file_name(name);
        if let Some(d) = dir {
            dialog = dialog.set_directory(d);
        }
        if let Some(path) = dialog.save_file() {
            self.write_to(&path);
        }
    }

    fn write_to(&mut self, path: &Path) {
        self.part.thumbnail_png = crate::thumb::render_thumbnail_base64(&self.mesh, &self.part);
        let result = serde_json::to_string_pretty(&self.part)
            .map_err(|e| e.to_string())
            .and_then(|json| std::fs::write(path, json).map_err(|e| e.to_string()));
        self.status = match result {
            Ok(()) => {
                self.remember_file(path, true);
                self.file = Some(std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
                self.saved_hash = self.part.content_hash();
                format!("Сохранено: {}", path.display())
            }
            Err(e) => format!("Не удалось сохранить: {e}"),
        };
    }

    /// Ставит файл первым в списке последних (или убирает его оттуда) и сохраняет список.
    fn remember_file(&mut self, path: &Path, keep: bool) {
        // Полный путь — чтобы файл находился при запуске из другой папки.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.recent.retain(|p| *p != path);
        if keep {
            self.recent.insert(0, path);
            self.recent.truncate(RECENT_COUNT);
        }
        if let Some(list) = recent_list_path() {
            let text: String = self.recent.iter().map(|p| format!("{}\n", p.display())).collect();
            // Список — удобство, а не данные: если записать не удалось, работу это не останавливает.
            let _ = list.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(list, text);
        }
    }

    fn open(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Все детали (MySolid3D, SolidWorks)", &["ms3d", "sldprt", "sldasm"])
            .add_filter("Деталь MySolid3D", &["ms3d"])
            .add_filter("SolidWorks (.sldprt, .sldasm)", &["sldprt", "sldasm"])
            .pick_file()
        {
            self.load(&path);
        }
    }

    pub(super) fn import_solidworks_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("SolidWorks (.sldprt, .sldasm)", &["sldprt", "sldasm"])
            .pick_file()
        {
            self.load(&path);
        }
    }

    pub(super) fn request_import(&mut self, path: PathBuf, into_current: bool) {
        self.import_prompt = Some(ImportPrompt { path, into_current });
    }

    pub(super) fn execute_import(&mut self, path: &Path, as_tree: bool, into_current: bool) {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(if into_current { "Объект" } else { "Деталь" })
            .to_string();

        if !is_solidworks_file(path) {
            let result = std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|json| serde_json::from_str::<Part>(&json).map_err(|e| e.to_string()));
            match result {
                Ok(mut part) => {
                    part.thumbnail_png = None;
                    if as_tree {
                        if into_current {
                            let count = part.features.len();
                            if let Some(id) = self.part.append_part_tree(part, Some(&name)) {
                                self.selection = Selection::Feature(id);
                            }
                            self.need_fit = true;
                            self.dirty = true;
                            self.status = format!(
                                "Встроено дерево «{name}» в папку (элементов: {count})"
                            );
                        } else {
                            self.new_part();
                            self.part = part;
                            self.reset_history();
                            self.file = Some(
                                std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
                            );
                            self.need_fit = true;
                            self.fit_while_building = true;
                            self.remember_file(path, true);
                            self.status = format!("Открыто: {}", path.display());
                        }
                    } else {
                        let id = self.part.add(
                            &name,
                            FeatureKind::ImportBody {
                                part: Box::new(part),
                                offset: [0.0; 3],
                                rotate_deg: [0.0; 3],
                            },
                        );
                        self.selection = Selection::Feature(id);
                        self.need_fit = true;
                        self.dirty = true;
                        self.status = format!(
                            "Добавлен объект: {name} (можно сместить в свойствах или объединить булевой операцией)"
                        );
                    }
                }
                Err(e) => {
                    self.status = format!("Не удалось импортировать {}: {e}", path.display());
                }
            }
            return;
        }

        if as_tree {
            match crate::sldprt::import_solidworks_tree(path) {
                Ok(tree) => {
                    let s = tree.summary;
                    let note = tree
                        .notes
                        .first()
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    if into_current {
                        if let Some(id) = self.part.append_part_tree(tree.part, Some(&name)) {
                            self.selection = Selection::Feature(id);
                        }
                        self.need_fit = true;
                        self.dirty = true;
                        self.status = format!(
                            "Встроено дерево SolidWorks «{name}» в папку: эскизов — {}, вытягиваний — {}, скруглений — {}, фасок — {}{note}",
                            s.sketches, s.extrudes, s.fillets, s.chamfers
                        );
                    } else {
                        self.new_part();
                        self.part = tree.part;
                        self.reset_history();
                        self.file = None;
                        self.title = format!("{name} — дерево SolidWorks");
                        self.need_fit = true;
                        self.fit_while_building = true;
                        self.remember_file(path, true);
                        self.status = format!(
                            "Импортировано дерево SolidWorks: {} (эскизов — {}, вытягиваний — {}, скруглений — {}, фасок — {}){note}",
                            path.display(),
                            s.sketches,
                            s.extrudes,
                            s.fillets,
                            s.chamfers
                        );
                        self.journal_after_rebuild(
                            &format!("Импорт дерева SolidWorks {}", path.display()),
                            None,
                        );
                    }
                }
                Err(e) => {
                    if !into_current {
                        self.remember_file(path, false);
                    }
                    self.status = format!("Не удалось импортировать дерево {}: {e}", path.display());
                }
            }
            return;
        }

        match crate::sldprt::import_solidworks(path) {
            Ok(imp) => {
                let n_faces = imp.faces.len();
                let n_tris = imp.mesh.triangles.len();
                if into_current {
                    let id = self.part.add(
                        &name,
                        FeatureKind::ImportSolidWorks {
                            faces: imp.faces,
                            separate: true,
                            offset: [0.0; 3],
                            rotate_deg: [0.0; 3],
                        },
                    );
                    self.selection = Selection::Feature(id);
                    self.need_fit = true;
                    self.dirty = true;
                    self.status = format!(
                        "Добавлен объект SolidWorks: {name} ({n_faces} граней, {n_tris} треуг.)"
                    );
                } else {
                    let mut part = Part::default();
                    part.add(
                        &name,
                        FeatureKind::ImportSolidWorks {
                            faces: imp.faces,
                            separate: false,
                            offset: [0.0; 3],
                            rotate_deg: [0.0; 3],
                        },
                    );
                    self.new_part();
                    self.part = part;
                    self.reset_history();
                    self.file = None;
                    self.title = format!("{name} — импорт SolidWorks");
                    self.need_fit = true;
                    self.fit_while_building = true;
                    self.remember_file(path, true);
                    self.status = format!(
                        "Импортирован 3D-объект SolidWorks: {} ({n_faces} граней, {n_tris} треуг.)",
                        path.display()
                    );
                    self.journal_after_rebuild(
                        &format!("Импорт SolidWorks {}", path.display()),
                        None,
                    );
                }
            }
            Err(e) => {
                if !into_current {
                    self.remember_file(path, false);
                }
                self.status = format!("Не удалось импортировать {}: {e}", path.display());
            }
        }
    }

    fn load(&mut self, path: &Path) {
        if is_solidworks_file(path) {
            self.request_import(path.to_path_buf(), false);
            return;
        }
        let result = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|json| serde_json::from_str::<Part>(&json).map_err(|e| e.to_string()));
        match result {
            Ok(part) => {
                self.new_part();
                self.part = part;
                self.reset_history();
                self.file = Some(std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
                self.need_fit = true;
                self.fit_while_building = true;
                self.remember_file(path, true);
                self.status = format!("Открыто: {}", path.display());
                self.journal_after_rebuild(&format!("Открыт файл {}", path.display()), None);
            }
            Err(e) => {
                // Файл пропал или испорчен — в списке последних ему не место.
                self.remember_file(path, false);
                self.status = format!("Не удалось открыть {}: {e}", path.display());
            }
        }
    }

    fn export(&mut self, format: crate::export::ExportFormat) {
        if !self.has_body {
            self.status = "Нет тела для экспорта".into();
            return;
        }
        let ext = format.ext();
        let name = format.filter_name();
        let dir = self
            .file
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.recent.first().and_then(|p| p.parent().map(Path::to_path_buf)))
            .or_else(|| std::env::current_dir().ok());
        let file_name = match self.file.as_ref().and_then(|p| p.file_stem()) {
            Some(stem) => format!("{}.{ext}", stem.to_string_lossy()),
            None => next_part_file_name(dir.as_slice(), &self.recent, ext),
        };
        let mut dialog = rfd::FileDialog::new().add_filter(name, &[ext]).set_file_name(file_name);
        if let Some(d) = dir {
            dialog = dialog.set_directory(d);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let stop = self.sketch.as_ref().map(|e| e.id);
        let result = self.cad.export(self.part.clone(), stop, path.to_string_lossy().into_owned(), format);
        self.status = match result {
            Ok(()) => format!("Экспортировано: {}", path.display()),
            Err(e) => format!("Ошибка экспорта: {e}"),
        };
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let started = std::time::Instant::now();
        // Ctrl+Z — отмена, Ctrl+Y или Ctrl+Shift+Z — повтор (когда не вводится текст).
        if ui.memory(|m| m.focused().is_none()) {
            use egui::{Key, Modifiers};
            if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)) {
                self.redo();
            } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Y)) {
                self.redo();
            } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
                self.undo();
            }
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::S)) {
            self.save_as();
        } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save();
        }
        let modified = self.dirty || self.building || self.base_hash != self.saved_hash;
        let name = self
            .file
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or("новая деталь".into(), |n| n.to_string_lossy().into_owned());
        if ui.ctx().input(|i| i.viewport().close_requested()) && modified && !self.allow_close {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_exit = true;
        }
        let title = format!(
            "MySolid3D v{} — {name}{}",
            crate::APP_VERSION,
            if modified { " *" } else { "" }
        );
        if title != self.title {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        self.poll_cad();
        self.api_poll();
        self.sync_gl_images(frame);
        if self.dirty {
            self.request_rebuild();
        }
        if self.mesh_dirty {
            if let Some(gl) = frame.gl() {
                self.renderer.lock().unwrap().upload(gl, &self.mesh);
                self.mesh_dirty = false;
            }
        }
        if self.colors_dirty {
            self.upload_colors(frame);
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(3.0);
            self.toolbar(ui);
            ui.add_space(3.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.sketch.is_some() {
                    ui.weak("Эскиз: «Линия» и «Дуга» — щелчками, щелчок по первой точке замыкает контур · прямоугольник и окружность — протяжкой · «Размер» — щелчок по элементу или по двум элементам, Enter — поставить размер · щелчок по размеру — изменить · Esc — закончить · Del — удалить");
                } else {
                    ui.weak("Колесо — масштаб · средняя кнопка — вращение · правая — сдвиг · щелчок — выбор грани или ребра (Ctrl — несколько рёбер)");
                }
                if !self.status.is_empty() {
                    ui.separator();
                    ui.colored_label(SELECT_COLOR, &self.status);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak(format!("кадр: {:.1} мс", self.frame_ms))
                        .on_hover_text("Время, которое программа тратит на подготовку кадра (без отрисовки видеокартой)");
                });
            });
        });
        egui::Panel::left("tree").exact_size(240.0).resizable(false).show(ui, |ui| self.tree(ui));
        egui::Panel::right("properties").exact_size(270.0).resizable(false).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.properties(ui));
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.viewport(ui));
        self.sketch_op_window(ui.ctx());
        self.import_choice_window(ui.ctx());
        self.exit_question(ui.ctx());
        self.journal_window(ui.ctx());
        self.track_history(ui.ctx());
        self.journal_frame(ui.ctx());

        let ms = started.elapsed().as_secs_f32() * 1000.0;
        self.frame_ms = if self.frame_ms == 0.0 { ms } else { self.frame_ms * 0.9 + ms * 0.1 };
    }
}

/// Подбирает имя вида `Деталь-1.<ext>`, `Деталь-2.<ext>`, … которого ещё нет в `dirs` и в списке `recent`.
fn next_part_file_name(dirs: &[PathBuf], recent: &[PathBuf], ext: &str) -> String {
    let mut existing = std::collections::HashSet::<String>::new();
    for p in recent {
        if let Some(n) = p.file_name() {
            existing.insert(n.to_string_lossy().to_lowercase());
        }
    }
    for d in dirs {
        if let Ok(entries) = std::fs::read_dir(d) {
            for e in entries.flatten() {
                existing.insert(e.file_name().to_string_lossy().to_lowercase());
            }
        }
    }
    let ext_low = ext.to_lowercase();
    for n in 1u32.. {
        let candidate = format!("Деталь-{n}.{ext}");
        let key = format!("деталь-{n}.{ext_low}");
        if !existing.contains(&key) && dirs.iter().all(|d| !d.join(&candidate).exists()) {
            return candidate;
        }
    }
    format!("Деталь-1.{ext}")
}

#[cfg(test)]
mod tests {
    use super::{next_part_file_name, parse_number};

    #[test]
    fn numbers_with_comma_and_units() {
        assert_eq!(parse_number("12,5"), Some(12.5));
        assert_eq!(parse_number(" 12.5 мм"), Some(12.5));
        assert_eq!(parse_number("−3,25"), Some(-3.25));
        assert_eq!(parse_number("45°"), Some(45.0));
        assert_eq!(parse_number("1 200,5"), Some(1200.5));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number(""), None);
    }

    #[test]
    fn auto_part_file_name_skips_existing_numbers() {
        let tmp = std::env::temp_dir().join(format!("mysolid3d_name_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        assert_eq!(next_part_file_name(&[tmp.clone()], &[], "ms3d"), "Деталь-1.ms3d");
        for i in 1..=5 {
            std::fs::write(tmp.join(format!("Деталь-{i}.ms3d")), b"").unwrap();
        }
        assert_eq!(next_part_file_name(&[tmp.clone()], &[], "ms3d"), "Деталь-6.ms3d");
        std::fs::write(tmp.join("деталь-6.ms3d"), b"").unwrap();
        assert_eq!(next_part_file_name(&[tmp.clone()], &[], "ms3d"), "Деталь-7.ms3d");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn arc_center_tracks_both_directions() {
        use crate::model::SketchShape;
        use crate::sketch::arc_mid;

        let mut edit = super::sketch_ui::SketchEdit::new(1);
        edit.arc_sweep = Some((0.0, 0.0));

        // Ведём от 0° по часовой стрелке (-20° -> -120° -> -210°).
        for ang in [-20.0, -120.0, -210.0] {
            edit.update_arc_sweep(ang);
            assert!(!edit.arc_ccw, "при угле {ang}° дуга должна идти по часовой стрелке");
        }
        let cw_shape = SketchShape::arc_from_center(glam::DVec2::ZERO, 10.0, 0.0, -210.0, edit.arc_ccw).unwrap();
        let (a, b, bulge) = cw_shape.segment(0).unwrap();
        assert!(bulge < 0.0);
        assert!(arc_mid(a, b, bulge).y < 0.0, "дуга по часовой от 0° до -210° проходит снизу");

        // Возвращаемся через 0° и ведём в другую сторону (+45°).
        for ang in [-100.0, -20.0, 45.0] {
            edit.update_arc_sweep(ang);
        }
        assert!(edit.arc_ccw, "после прохода через 0° к +45° дуга должна идти против часовой");
        let ccw_shape = SketchShape::arc_from_center(glam::DVec2::ZERO, 10.0, 0.0, 45.0, edit.arc_ccw).unwrap();
        let (a, b, bulge) = ccw_shape.segment(0).unwrap();
        assert!(bulge > 0.0);
        assert!(arc_mid(a, b, bulge).y > 0.0, "дуга против часовой от 0° до +45° проходит сверху");
    }
}
