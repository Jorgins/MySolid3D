//! Панели интерфейса: верхняя панель инструментов, дерево построения, свойства и диалоговые окна.

use super::{
    drag_value, eye_button, fmt_mm, icon_text_button, mm, name_cell, palette_button, regions_ui,
    tool_button, App, Selection, ERROR_COLOR, PLANE_NAMES, SELECT_COLOR, SKETCH_COLOR,
};
use crate::model::{
    BooleanOp, ExtrudeStart, Feature, FeatureKind, HelixAxis, HelixMode, Part, Plane, RevolveAxis,
    TreeItem, MIN_SIZE,
};
use crate::render::RenderMode;
use crate::sketch::{apply_sketch_op, OpKind, OpParams};
use eframe::egui::{self, Align, Align2, Layout, Vec2};
use glam::DVec3;

fn tool_button_tinted(
    ui: &mut egui::Ui,
    icon: &egui::TextureHandle,
    tint: egui::Color32,
    tip: &str,
    selected: bool,
) -> bool {
    let image = egui::Image::from_texture(icon)
        .fit_to_exact_size(Vec2::splat(24.0))
        .tint(tint);
    ui.add(egui::Button::image(image).selected(selected))
        .on_hover_text(tip)
        .clicked()
}

fn dir_preset_row(ui: &mut egui::Ui, label: &str, v: &mut DVec3) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (txt, d) in [
            ("+X", DVec3::X),
            ("-X", -DVec3::X),
            ("+Y", DVec3::Y),
            ("-Y", -DVec3::Y),
            ("+Z", DVec3::Z),
            ("-Z", -DVec3::Z),
        ] {
            let active = v.length() > 1e-6 && v.normalize().dot(d) > 0.999;
            if ui.selectable_label(active, txt).clicked() {
                *v = d;
                changed = true;
            }
        }
    });
    changed
}

fn dvec3_edit_row(ui: &mut egui::Ui, label: &str, v: &mut DVec3, suffix: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        for (ax, val) in [("X", &mut v.x), ("Y", &mut v.y), ("Z", &mut v.z)] {
            ui.label(ax);
            changed |= ui
                .add(drag_value(val).speed(0.25).max_decimals(2).suffix(suffix))
                .changed();
        }
    });
    changed
}

fn extrude_start_ui(
    ui: &mut egui::Ui,
    feature_id: u64,
    start: &mut ExtrudeStart,
    sketch_plane: Option<Plane>,
    pick_vertex: &mut Option<u64>,
) -> bool {
    let mut changed = false;
    let cur_kind = match start {
        ExtrudeStart::SketchPlane => 0,
        ExtrudeStart::Offset(_) => 1,
        ExtrudeStart::Vertex(_) => 2,
    };
    let labels = ["Плоскость эскиза", "Смещение", "До вершины"];
    let mut next_kind = cur_kind;
    egui::ComboBox::from_label("От плоскости")
        .selected_text(labels[cur_kind])
        .show_ui(ui, |ui| {
            for (k, text) in labels.iter().enumerate() {
                ui.selectable_value(&mut next_kind, k, *text);
            }
        });
    if next_kind != cur_kind {
        *start = match next_kind {
            0 => {
                *pick_vertex = None;
                ExtrudeStart::SketchPlane
            }
            1 => {
                *pick_vertex = None;
                let seed = sketch_plane
                    .and_then(|pl| start.resolve_offset(&pl).ok())
                    .unwrap_or(0.0);
                ExtrudeStart::Offset(seed)
            }
            _ => {
                *pick_vertex = Some(feature_id);
                ExtrudeStart::Vertex(None)
            }
        };
        changed = true;
    }
    match start {
        ExtrudeStart::SketchPlane => {}
        ExtrudeStart::Offset(off) => {
            ui.horizontal(|ui| {
                ui.label("Смещение");
                changed |= ui
                    .add(
                        drag_value(off)
                            .speed(0.25)
                            .range(-1.0e4..=1.0e4)
                            .max_decimals(1)
                            .suffix(" мм"),
                    )
                    .changed();
                if off.abs() > 1e-4
                    && ui
                        .small_button("⇄")
                        .on_hover_text("В обратную сторону")
                        .clicked()
                {
                    *off = -*off;
                    changed = true;
                }
            });
        }
        ExtrudeStart::Vertex(pt) => {
            let picking = *pick_vertex == Some(feature_id);
            if let Some(p) = *pt {
                let off_txt = sketch_plane
                    .map(|pl| {
                        format!(
                            " (смещение {} мм)",
                            fmt_mm((p - pl.origin).dot(pl.normal()))
                        )
                    })
                    .unwrap_or_default();
                ui.weak(format!(
                    "Вершина ({}; {}; {}){off_txt}",
                    fmt_mm(p.x),
                    fmt_mm(p.y),
                    fmt_mm(p.z)
                ));
            }
            ui.horizontal(|ui| {
                let btn_text = if picking {
                    "Отменить выбор"
                } else if pt.is_some() {
                    "Выбрать другую вершину"
                } else {
                    "Выбрать вершину в 3D"
                };
                if ui.button(btn_text).clicked() {
                    *pick_vertex = if picking { None } else { Some(feature_id) };
                }
            });
            if picking {
                ui.weak("Щёлкните по вершине тела, эскиза или началу координат в 3D-виде (Esc — отмена).");
            }
        }
    }
    changed
}

impl App {
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let (mut undo, mut redo) = (false, false);
            ui.add_enabled_ui(!self.undo.is_empty(), |ui| {
                undo = tool_button(ui, &self.icons.undo, "Отменить (Ctrl+Z)", false);
            });
            ui.add_enabled_ui(!self.redo.is_empty(), |ui| {
                redo = tool_button(ui, &self.icons.redo, "Повторить (Ctrl+Y)", false);
            });
            if undo {
                self.undo();
            }
            if redo {
                self.redo();
            }
            ui.separator();
            if self.sketch.is_some() {
                self.sketch_tools(ui);
            } else {
                self.part_tools(ui);
            }
            ui.separator();
            self.view_tools(ui);
            if self.building || self.dirty {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spinner();
                    let label = if self.build_label.is_empty() {
                        "Перерисовка…".to_string()
                    } else {
                        format!("Пересчёт: {}", self.build_label)
                    };
                    ui.colored_label(SELECT_COLOR, label)
                        .on_hover_text("Идёт построение 3D-геометрии и сетки");
                });
            }
        });
    }

    fn part_tools(&mut self, ui: &mut egui::Ui) {
        if tool_button(ui, &self.icons.new_file, "Новая деталь", false) {
            self.new_part();
        }
        if tool_button(ui, &self.icons.open_file, "Открыть деталь…", false) {
            self.open();
        }
        if tool_button(
            ui,
            &self.icons.save_file,
            "Сохранить в текущий файл (Ctrl+S)",
            false,
        ) {
            self.save();
        }
        if tool_button(
            ui,
            &self.icons.save_as,
            "Сохранить как… (Ctrl+Shift+S)",
            false,
        ) {
            self.save_as();
        }
        ui.menu_button("Файл", |ui| {
            if ui.button("Сохранить как…").clicked() {
                self.save_as();
                ui.close();
            }
            if ui
                .button("Импорт из SolidWorks (.sldprt, .sldasm)…")
                .on_hover_text("Открыть 3D-модель из файла SolidWorks 2015+ для просмотра, доработки и экспорта")
                .clicked()
            {
                self.import_solidworks_file();
                ui.close();
            }
            if ui
                .button("Добавить объект из файла (.ms3d, .sldprt)…")
                .on_hover_text("Вставить тело из файла .ms3d или SolidWorks (.sldprt/.sldasm) как отдельный объект")
                .clicked()
            {
                self.import_part_object();
                ui.close();
            }
            ui.separator();
            let mut api_on = self.api.is_some();
            if ui
                .checkbox(&mut api_on, "API для нейросетей")
                .on_hover_text(format!(
                    "Локальный сервер http://127.0.0.1:{}/ — через него нейросети и скрипты строят детали.\nИнструкция открывается по этому адресу.",
                    self.api_port
                ))
                .changed()
            {
                let ctx = ui.ctx().clone();
                self.api_set_enabled(&ctx, api_on);
            }
            let mut mcp_on = self.mcp_child.is_some();
            if ui
                .checkbox(&mut mcp_on, "MCP для Claude Desktop / Claude Code")
                .on_hover_text("Нейросеть через Claude Desktop/Code будет иметь инструменты create_box, create_cylinder, create_hole и т.д.\nТребует Python в PATH. Убедитесь, что API также включён.")
                .changed()
            {
                let ctx = ui.ctx().clone();
                self.mcp_set_enabled(&ctx, mcp_on);
            }
            if ui
                .button("Журнал действий…")
                .on_hover_text("Запись ваших действий и их результатов: правки, ошибки, снимки окна, заметки")
                .clicked()
            {
                self.journal.window = true;
                ui.close();
            }
            ui.separator();
            ui.menu_button("Экспорт", |ui| {
                for fmt in crate::export::ExportFormat::ALL {
                    if ui.button(fmt.menu_label()).clicked() {
                        self.export(fmt);
                        ui.close();
                    }
                }
            });
            #[cfg(target_os = "windows")]
            if ui
                .button("Зарегистрировать .ms3d (иконка и мини-эскиз в Windows)…")
                .on_hover_text("Назначить иконку, миниатюры 3D-деталей в Проводнике и открытие двойным кликом для файлов .ms3d")
                .clicked()
            {
                self.status = match crate::win_assoc::ensure_registered(true) {
                    Ok(_) => "Иконка, мини-эскизы и открытие .ms3d зарегистрированы в системе".into(),
                    Err(e) => format!("Не удалось зарегистрировать .ms3d: {e}"),
                };
                ui.close();
            }
            if !self.recent.is_empty() {
                ui.separator();
                ui.weak("Последние файлы");
                for path in self.recent.clone() {
                    let name = path
                        .file_name()
                        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                    if ui.button(name).on_hover_text(path.display().to_string()).clicked() {
                        self.load(&path);
                        ui.close();
                    }
                }
            }
        });
        ui.separator();
        if tool_button(
            ui,
            &self.icons.sketch,
            "Эскиз: новый эскиз на выбранной плоскости или плоской грани",
            false,
        ) {
            self.start_sketch();
        }
        let plane_on = self.plane_create.is_some();
        if tool_button(
            ui,
            &self.icons.datum_plane,
            "Вспомогательная плоскость: задайте 3 точки или 1 точку и прямую линию в 3D-виде",
            plane_on,
        ) {
            self.plane_create = if plane_on {
                None
            } else {
                Some(super::PlaneCreate::default())
            };
            if self.plane_create.is_some() {
                self.pick_extrude_vertex = None;
                self.status =
                    "Выберите в 3D-виде 3 точки ИЛИ точку и прямую линию (ребро/отрезок)".into();
            } else {
                self.status.clear();
            }
        }
        let cut_tint = egui::Color32::from_rgb(255, 165, 150);
        let thin_tint = egui::Color32::from_rgb(175, 225, 255);
        if tool_button(
            ui,
            &self.icons.extrude_boss,
            "Бобышка-вытянуть: вытянуть эскиз в тело",
            false,
        ) {
            self.add_extrude(false);
        }
        if tool_button_tinted(
            ui,
            &self.icons.extrude_boss,
            thin_tint,
            "Тонкостенная бобышка: вытянуть контур стенкой заданной толщины",
            false,
        ) {
            self.add_thin_extrude(false);
        }
        if tool_button(
            ui,
            &self.icons.revolve_boss,
            "Бобышка-вращать: построить тело вращением замкнутого контура эскиза вокруг оси",
            false,
        ) {
            self.add_revolve(false);
        }
        if tool_button(
            ui,
            &self.icons.helix,
            "Спираль: построить винтовую спираль по окружности или профилю вдоль оси (в том числе на другом эскизе)",
            false,
        ) {
            self.add_helix();
        }
        if tool_button(
            ui,
            &self.icons.sweep,
            "По траектории: протянуть замкнутый контур эскиза вдоль кривой/отрезков другого эскиза",
            false,
        ) {
            self.add_sweep(false);
        }
        ui.separator();
        if tool_button(
            ui,
            &self.icons.extrude_cut,
            "Вырез-вытянуть: вырезать эскизом из тела (односторонний, сквозной или в обе стороны)",
            false,
        ) {
            self.add_extrude(true);
        }
        if tool_button_tinted(
            ui,
            &self.icons.extrude_cut,
            thin_tint,
            "Тонкостенный вырез: прорезать паз стенкой заданной толщины вдоль контура",
            false,
        ) {
            self.add_thin_extrude(true);
        }
        if tool_button_tinted(
            ui,
            &self.icons.sweep,
            cut_tint,
            "Вырез по траектории: вырезать контуром вдоль кривой/траектории другого эскиза",
            false,
        ) {
            self.add_sweep(true);
        }
        if tool_button_tinted(
            ui,
            &self.icons.revolve_boss,
            cut_tint,
            "Вырез-вращать: вырезать вращением замкнутого контура вокруг оси",
            false,
        ) {
            self.add_revolve(true);
        }
        ui.separator();
        if tool_button(
            ui,
            &self.icons.pattern_grid,
            "Линейный массив: размножить элемент или тело вдоль одного или двух направлений",
            false,
        ) {
            self.add_linear_pattern();
        }
        if tool_button(
            ui,
            &self.icons.pattern_circle,
            "Круговой массив: размножить элемент или тело по кругу вокруг оси",
            false,
        ) {
            self.add_circular_pattern();
        }
        if tool_button(
            ui,
            &self.icons.mirror,
            "Зеркальное отражение: отразить элемент или тело относительно плоскости",
            false,
        ) {
            self.add_mirror();
        }
        if tool_button(ui, &self.icons.fillet, "Скругление выбранных рёбер", false)
        {
            self.add_edge_feature(false);
        }
        if tool_button(ui, &self.icons.chamfer, "Фаска на выбранных рёбрах", false)
        {
            self.add_edge_feature(true);
        }
        ui.separator();
        if tool_button(
            ui,
            &self.icons.bool_union,
            "Булево сложение: объединить два тела (отметьте галочками в дереве или выберите тело)",
            false,
        ) {
            self.add_boolean(BooleanOp::Union);
        }
        if tool_button(
            ui,
            &self.icons.bool_subtract,
            "Булево вычитание: вычесть второе тело (или эскиз) из первого",
            false,
        ) {
            self.add_boolean(BooleanOp::Subtract);
        }
        if tool_button(
            ui,
            &self.icons.bool_intersect,
            "Булево пересечение: оставить общую часть двух тел",
            false,
        ) {
            self.add_boolean(BooleanOp::Intersect);
        }
        ui.separator();
        if palette_button(ui, self.show_palette) {
            self.show_palette = !self.show_palette;
        }
    }

    fn sketch_tools(&mut self, ui: &mut egui::Ui) {
        let icons = &self.icons;
        let Some(edit) = self.sketch.as_mut() else {
            return;
        };
        let mut add_image = false;
        ui.strong("Эскиз");

        macro_rules! tool {
            ($tool:expr, $icon:ident, $tip:expr) => {
                if tool_button(ui, &icons.$icon, $tip, edit.tool == $tool) {
                    if edit.tool != $tool {
                        edit.stop_chain();
                        edit.stop_arc_center();
                    }
                    edit.tool = $tool;
                }
            };
        }
        tool!(
            super::sketch_ui::Tool::Select,
            select,
            "Выбор / перенос: щелчок выбирает фигуру, протяжка переносит её или её точку.\n\
             Щёлкните по вершине, чтобы отметить её: потом за неё тянется вся фигура, а за другую вершину \
             меняется размер фигуры — отмеченная вершина остаётся на месте (Shift — пропорционально)."
        );
        tool!(
            super::sketch_ui::Tool::Line,
            line,
            "Линия: щелчками рисуйте последовательные отрезки (каждый редактируется и удаляется отдельно); Enter/Esc — завершить, Backspace — отменить последний"
        );
        tool!(
            super::sketch_ui::Tool::Arc,
            arc,
            "Дуга по 3 точкам: щелчок — конец дуги, второй щелчок — точка на дуге"
        );
        tool!(
            super::sketch_ui::Tool::ArcCenter,
            arc_center,
            "Дуга (R,α): центр → первая точка → вторая точка (или точный ввод радиуса и углов)"
        );
        tool!(
            super::sketch_ui::Tool::Bezier,
            bezier,
            "Кривая Безье: полилиния, где кривизна задаётся векторами.\n\
             Щелчок — острый угол, протяжка — гладкие коллинеарные векторы, Alt+протяжка — векторы под углом.\n\
             Двойной щелчок / Enter / Esc завершает линию, щелчок по первой точке замыкает контур."
        );
        tool!(
            super::sketch_ui::Tool::Rect,
            rect,
            "Прямоугольник: протяжкой от угла до угла"
        );
        tool!(
            super::sketch_ui::Tool::Circle,
            circle,
            "Окружность: протяжкой от центра"
        );
        if tool_button(
            ui,
            &icons.trim,
            "Обрезать: обрезка линий, дуг и окружностей до ближайшего пересечения (щёлкайте или проведите зажатой мышью)",
            edit.tool == super::sketch_ui::Tool::Trim,
        ) {
            edit.tool = super::sketch_ui::Tool::Trim;
            edit.stop_chain();
            edit.stop_arc_center();
        }
        tool!(
            super::sketch_ui::Tool::Dimension,
            dimension,
            "Размер: укажите элемент (или два), выберите способ измерения и нажмите Enter.\n\
             Щелчок по отрезку, дуге или окружности — длина (переключается в угол в градусах к горизонту), радиус или диаметр.\n\
             Щелчок по двум отрезкам — угол между ними в градусах (или расстояние, если параллельны — можно переключить на угол).\n\
             Щелчок по двум точкам или точке и отрезку — расстояние и взаимосвязи.\n\
             Поставленные размеры и сцепления удерживаются решателем."
        );
        if tool_button(
            ui,
            &icons.regions,
            "Области: выбрать замкнутые ограниченные области прямо на чертеже для бобышки или выреза",
            edit.tool == super::sketch_ui::Tool::Regions,
        ) {
            edit.tool = if edit.tool == super::sketch_ui::Tool::Regions {
                super::sketch_ui::Tool::Select
            } else {
                super::sketch_ui::Tool::Regions
            };
        }
        ui.separator();

        macro_rules! op {
            ($kind:expr, $icon:ident, $tip:expr) => {
                if tool_button(ui, &icons.$icon, concat!($tip, "\n(действует на выбранную фигуру)"), edit.op == Some($kind)) {
                    if edit.selected.is_none() {
                        self.status = "Сначала выберите фигуру инструментом «Выбор»".into();
                    } else {
                        edit.op = if edit.op == Some($kind) { None } else { Some($kind) };
                        // Углы отмечаются щелчком стрелкой по вершинам.
                        if matches!(edit.op, Some(OpKind::CornerFillet | OpKind::CornerChamfer)) {
                            edit.tool = super::sketch_ui::Tool::Select;
                            edit.corners.clear();
                        }
                    }
                }
            };
        }
        op!(OpKind::Rotate, rotate, "Поворот");
        op!(OpKind::Scale, scale, "Масштаб");
        op!(OpKind::Mirror, mirror, "Зеркальное отражение");
        op!(OpKind::Copy, copy, "Копия со сдвигом");
        op!(OpKind::Offset, offset, "Смещение контура наружу или внутрь");
        op!(
            OpKind::CornerFillet,
            corner_fillet,
            "Скругление углов контура"
        );
        op!(
            OpKind::CornerChamfer,
            corner_chamfer,
            "Фаска на углах контура"
        );
        op!(OpKind::PatternGrid, pattern_grid, "Массив копий сеткой");
        op!(
            OpKind::PatternCircle,
            pattern_circle,
            "Массив копий по кругу"
        );
        if tool_button(
            ui,
            &icons.delete,
            "Удалить выбранную фигуру или сегмент (Del)",
            false,
        ) {
            if let Some(i) = edit.selected.take() {
                edit.stop_chain();
                if let Some(sketch) = self.part.sketch_mut(edit.id) {
                    sketch.remove_shape(i);
                }
                edit.dim_first = None;
                edit.op = None;
                self.dim_edit = None;
            }
        }
        ui.separator();
        add_image = tool_button(
            ui,
            &icons.image_bg,
            "Картинка-подложка: по ней удобно обводить контуры (размер и положение — в свойствах эскиза)",
            false,
        ) || add_image;
        let import_svg = tool_button(
            ui,
            &icons.import_svg,
            "Импорт SVG: загрузить контуры (путь, прямоугольник, окружность, линия, многоугольник) из SVG-файла.\n\
             Размеры берутся в миллиметрах, центр рисунка — в начале координат.\n\
             Импортированное выбрано группой: тяните — сдвиг, угловые маркеры — масштаб.",
            false,
        );
        ui.separator();
        ui.checkbox(&mut edit.construction_mode, "Для построения")
            .on_hover_text("Рисовать штриховые вспомогательные линии (не входят в тело)");
        ui.checkbox(&mut self.snap, "Привязка к сетке");
        ui.checkbox(&mut self.snap_objects, "Привязка к объектам")
            .on_hover_text(
                "К точкам и линиям этого и более ранних эскизов, к рёбрам и вершинам тела",
            );
        ui.add(
            drag_value(&mut self.grid_step)
                .speed(0.1)
                .range(0.1..=100.0)
                .suffix(" мм"),
        )
        .on_hover_text(
            "Шаг сетки (при ширине эскиза < 10 мм вместо 1 мм автоматически используется 0.2 мм)",
        );
        let eff_step = self.effective_grid_step(self.view_rect);
        if (eff_step - self.grid_step.max(0.1)).abs() > 1e-6 {
            ui.weak(format!("({} мм)", fmt_mm(eff_step))).on_hover_text(
                "Ширина видимого эскиза < 10 мм — сетка и привязка уменьшены до 0.2 мм",
            );
        }
        if add_image {
            self.add_image();
        }
        if import_svg {
            self.import_svg();
        }
    }

    /// Импорт контуров из SVG в редактируемый эскиз; импортированное выбирается группой.
    fn import_svg(&mut self) {
        let Some(id) = self.sketch.as_ref().map(|e| e.id) else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("SVG", &["svg"])
            .pick_file()
        else {
            return;
        };
        let shapes = std::fs::read_to_string(&path)
            .map_err(|e| format!("Не удалось прочитать файл: {e}"))
            .and_then(|t| crate::svg::parse(&t));
        match shapes {
            Ok(shapes) => {
                let Some(sketch) = self.part.sketch_mut(id) else {
                    return;
                };
                let first = sketch.shapes.len();
                let count = shapes.len();
                sketch.shapes.extend(shapes);
                if let Some(edit) = self.sketch.as_mut() {
                    edit.multi = (first..first + count).collect();
                    edit.selected = None;
                    edit.tool = super::sketch_ui::Tool::Select;
                }
                self.status = format!(
                    "Импортировано контуров: {count}. Тяните — сдвиг, угловые маркеры — масштаб"
                );
            }
            Err(e) => self.status = format!("SVG не импортирован: {e}"),
        }
    }

    fn view_tools(&mut self, ui: &mut egui::Ui) {
        if tool_button(ui, &self.icons.view_iso, "Изометрия", false) {
            self.cam.set_iso();
        }
        if tool_button(ui, &self.icons.view_front, "Вид спереди", false) {
            self.cam.look_at_plane(&Plane::FRONT);
        }
        if tool_button(ui, &self.icons.view_top, "Вид сверху", false) {
            self.cam.look_at_plane(&Plane::TOP);
        }
        if tool_button(ui, &self.icons.view_right, "Вид справа", false) {
            self.cam.look_at_plane(&Plane::RIGHT);
        }
        if tool_button(ui, &self.icons.fit_view, "Вписать деталь в окно", false) {
            self.need_fit = true;
        }
        let (rect, center) = (self.view_rect, self.view_rect.center());
        if tool_button(ui, &self.icons.zoom_in, "Приблизить", false) {
            self.cam.zoom(rect, center, 1.25);
        }
        if tool_button(ui, &self.icons.zoom_out, "Отдалить", false) {
            self.cam.zoom(rect, center, 0.8);
        }
        let tip = if self.cam.perspective {
            "Перспектива включена"
        } else {
            "Перспектива выключена"
        };
        ui.menu_button("Перспектива", |ui| {
            ui.checkbox(&mut self.cam.perspective, "Включить перспективу")
                .on_hover_text(tip);
            ui.add_enabled_ui(self.cam.perspective, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Угол обзора");
                    ui.add(egui::Slider::new(&mut self.cam.fov, 10.0..=100.0).suffix("°"));
                });
            });
            ui.weak("Чем больше угол, тем сильнее перспектива.\nВ эскизе вид всегда параллельный.");
        });
        if tool_button(
            ui,
            &self.icons.solid_view,
            "Тело с рёбрами",
            self.render_mode == RenderMode::Solid,
        ) {
            self.render_mode = RenderMode::Solid;
        }
        if tool_button(
            ui,
            &self.icons.wireframe,
            "Каркас: только рёбра",
            self.render_mode == RenderMode::Wireframe,
        ) {
            self.render_mode = RenderMode::Wireframe;
        }
        ui.menu_button("Отрисовка", |ui| {
            for mode in RenderMode::ALL {
                if ui
                    .selectable_label(self.render_mode == mode, mode.name())
                    .clicked()
                {
                    self.render_mode = mode;
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(format!("Режим отрисовки: {}", self.render_mode.name()));
    }

    /// Вопрос при закрытии программы, если есть несохранённые изменения.
    pub(super) fn exit_question(&mut self, ctx: &egui::Context) {
        if !self.ask_exit {
            return;
        }
        let name = self
            .file
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or("новая деталь".into(), |n| {
                n.to_string_lossy().into_owned()
            });
        let (mut save, mut discard, mut cancel) = (false, false, false);
        egui::Window::new("Закрытие программы")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!("В детали «{name}» есть несохранённые изменения."));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    save = ui.button("Сохранить и выйти").clicked();
                    discard = ui.button("Выйти без сохранения").clicked();
                    cancel = ui.button("Отмена").clicked();
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if save {
            match self.file.clone() {
                Some(path) => self.write_to(&path),
                None => self.save_as(),
            }
            // Закрываем, только если файл действительно записан (диалог могли отменить).
            if self.part.content_hash() == self.saved_hash {
                discard = true;
            }
        }
        if discard {
            self.allow_close = true;
            self.ask_exit = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if cancel {
            self.ask_exit = false;
        }
    }

    /// Диалог выбора режима импорта файла `.ms3d` / `.sldprt` (единый объект или дерево создания).
    pub(super) fn import_choice_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.import_prompt.as_ref() else {
            return;
        };
        let path = prompt.path.clone();
        let into_current = prompt.into_current;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("файл детали");
        let is_sw = super::is_solidworks_file(&path);
        let mut choice: Option<bool> = None;
        let mut cancel = false;
        let title = if is_sw {
            "Импорт из SolidWorks"
        } else {
            "Импорт детали MySolid3D"
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.label(format!("Файл: «{file_name}»"));
                ui.add_space(4.0);
                let tree_desc = if into_current {
                    "• Встроить деревом создания — все эскизы и операции добавятся в текущую деталь и соберутся в папку с именем файла."
                } else {
                    "• Дерево создания — эскизы, вытягивания, вырезы, скругления и фаски для редактирования."
                };
                ui.label(format!(
                    "Выберите способ импорта:\n\
                     • Одним объектом — цельное 3D-тело (можно сдвинуть, повернуть или объединить булевой операцией).\n\
                     {tree_desc}"
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Одним объектом").clicked() {
                        choice = Some(false);
                    }
                    let tree_btn = if into_current {
                        "Встроить деревом создания"
                    } else {
                        "Дерево создания"
                    };
                    if ui.button(tree_btn).clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Отмена").clicked() {
                        cancel = true;
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if let Some(as_tree) = choice {
            self.import_prompt = None;
            self.execute_import(&path, as_tree, into_current);
        } else if cancel {
            self.import_prompt = None;
        }
    }

    /// Окно параметров операции над выбранной фигурой эскиза.
    pub(super) fn sketch_op_window(&mut self, ctx: &egui::Context) {
        let Some(edit) = self.sketch.as_mut() else {
            return;
        };
        let Some(kind) = edit.op else { return };
        let id = edit.id;
        let Some(index) = edit.selected else {
            edit.op = None;
            return;
        };
        let corner_total = self
            .part
            .sketch(id)
            .and_then(|s| s.shapes.get(index))
            .map_or(0, |s| s.points().len());
        let (mut apply, mut close) = (false, false);
        egui::Window::new(kind.title())
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::LEFT_TOP, Vec2::new(250.0, 56.0))
            .show(ctx, |ui| {
                let p = &mut edit.params;
                let pivot_choice = |ui: &mut egui::Ui, p: &mut OpParams| {
                    ui.checkbox(&mut p.about_origin, "Вокруг начала координат")
                        .on_hover_text("Иначе — вокруг центра фигуры");
                };
                match kind {
                    OpKind::Rotate => {
                        ui.horizontal(|ui| {
                            ui.label("Угол");
                            ui.add(
                                drag_value(&mut p.angle)
                                    .speed(1.0)
                                    .max_decimals(1)
                                    .suffix("°"),
                            );
                        });
                        pivot_choice(ui, p);
                    }
                    OpKind::Scale => {
                        ui.horizontal(|ui| {
                            ui.label("Коэффициент");
                            ui.add(drag_value(&mut p.factor).speed(0.02).range(0.01..=100.0));
                        });
                        pivot_choice(ui, p);
                    }
                    OpKind::Mirror => {
                        let names = [
                            "Вертикаль через центр фигуры",
                            "Горизонталь через центр фигуры",
                            "Ось Y (x = 0)",
                            "Ось X (y = 0)",
                        ];
                        egui::ComboBox::from_label("Ось")
                            .selected_text(names[p.mirror_axis.min(3)])
                            .show_ui(ui, |ui| {
                                for (i, name) in names.iter().enumerate() {
                                    ui.selectable_value(&mut p.mirror_axis, i, *name);
                                }
                            });
                        ui.checkbox(&mut p.keep, "Оставить исходную фигуру");
                    }
                    OpKind::Copy => {
                        ui.horizontal(|ui| {
                            ui.label("Сдвиг X");
                            ui.add(mm(&mut p.dx));
                            ui.label("Y");
                            ui.add(mm(&mut p.dy));
                        });
                    }
                    OpKind::Offset => {
                        ui.horizontal(|ui| {
                            ui.label("Расстояние");
                            ui.add(mm(&mut p.dist));
                        });
                        ui.weak("Плюс — наружу, минус — внутрь. Получится новая фигура.");
                    }
                    OpKind::CornerFillet | OpKind::CornerChamfer => {
                        ui.horizontal(|ui| {
                            ui.label(if kind == OpKind::CornerFillet {
                                "Радиус"
                            } else {
                                "Размер фаски"
                            });
                            ui.add(mm(&mut p.size).range(MIN_SIZE..=1.0e4));
                        });
                        ui.label(format!("Отмечено вершин: {}", edit.corners.len()));
                        ui.horizontal(|ui| {
                            if ui
                                .small_button("Все")
                                .on_hover_text("Отметить все вершины фигуры")
                                .clicked()
                            {
                                edit.corners = (0..corner_total).collect();
                            }
                            if ui.small_button("Снять").clicked() {
                                edit.corners.clear();
                            }
                        });
                        ui.weak(
                            "Щёлкните по вершинам фигуры на виде — обработаются только отмеченные.",
                        );
                    }
                    OpKind::PatternGrid => {
                        ui.horizontal(|ui| {
                            ui.label("Столбцов");
                            ui.add(drag_value(&mut p.cols).range(1..=100));
                            ui.label("Рядов");
                            ui.add(drag_value(&mut p.rows).range(1..=100));
                        });
                        ui.horizontal(|ui| {
                            ui.label("Шаг X");
                            ui.add(mm(&mut p.dx));
                            ui.label("Y");
                            ui.add(mm(&mut p.dy));
                        });
                    }
                    OpKind::PatternCircle => {
                        ui.horizontal(|ui| {
                            ui.label("Фигур всего");
                            ui.add(drag_value(&mut p.count).range(2..=1000));
                        });
                        ui.horizontal(|ui| {
                            ui.label("Сектор");
                            ui.add(
                                drag_value(&mut p.sweep)
                                    .speed(1.0)
                                    .range(1.0..=360.0)
                                    .suffix("°"),
                            );
                        });
                        pivot_choice(ui, p);
                    }
                }
                ui.horizontal(|ui| {
                    apply = ui.button("Применить").clicked();
                    close = ui.button("Закрыть").clicked();
                });
            });
        if close {
            edit.op = None;
        }
        if apply {
            let mut params = edit.params.clone();
            params.corners = edit.corners.clone();
            let result = self
                .part
                .sketch_mut(id)
                .ok_or_else(|| "эскиз не найден".to_string())
                .and_then(|sk| apply_sketch_op(sk, index, kind, &params));
            match result {
                Ok((select, message)) => {
                    // Номера вершин после скругления сдвинулись.
                    edit.corners.clear();
                    if let Some(i) = select {
                        edit.selected = Some(i);
                    }
                    edit.op = None;
                    edit.dim_first = None;
                    self.status = message;
                }
                Err(e) => self.status = e,
            }
        }
    }

    pub(super) fn tree(&mut self, ui: &mut egui::Ui) {
        ui.heading("Дерево построения");
        ui.add_space(4.0);
        let editing = self.sketch.as_ref().map(|e| e.id);
        ui.add_enabled_ui(editing.is_none(), |ui| {
            ui.weak("Плоскости");
            for (i, name) in PLANE_NAMES.iter().enumerate() {
                let resp = ui
                    .selectable_label(self.selection == Selection::Plane(i), *name)
                    .on_hover_text("Щелчок — выбрать · двойной щелчок — создать и открыть эскиз");
                if resp.clicked() {
                    self.selection = Selection::Plane(i);
                }
                if resp.double_clicked() {
                    self.selection = Selection::Plane(i);
                    self.start_sketch();
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.weak("Элементы");
                let any = !self.checked.is_empty();
                let group = ui
                    .add_enabled(any, egui::Button::new("В папку").small())
                    .on_hover_text("Собрать отмеченные галочками элементы в папку (группу)");
                let ungroup = ui
                    .add_enabled(any, egui::Button::new("Из папки").small())
                    .on_hover_text("Вынуть отмеченные элементы из папок");
                if group.clicked() {
                    let name = format!("Папка{}", self.part.groups.len() + 1);
                    self.part.add_named_group(name, &self.checked);
                    self.checked.clear();
                } else if ungroup.clicked() {
                    self.part.ungroup(&self.checked);
                    self.checked.clear();
                }
            });
            if self.part.features.is_empty() {
                ui.weak("(пусто)");
            } else {
                ui.horizontal(|ui| {
                    if self.rollback_after.is_some() {
                        if ui.small_button("◀").on_hover_text("Шаг назад в дереве").clicked() {
                            if let Some(stop_id) = self.rollback_stop_id() {
                                let pos = self.part.features.iter().position(|f| f.id == stop_id).unwrap_or(0);
                                self.rollback_after = if pos <= 1 {
                                    Some(0)
                                } else {
                                    Some(self.part.features[pos - 2].id)
                                };
                                self.dirty = true;
                            }
                        }
                        if ui.small_button("▶").on_hover_text("Включить следующий элемент").clicked() {
                            if let Some(stop_id) = self.rollback_stop_id() {
                                let pos = self.part.features.iter().position(|f| f.id == stop_id).unwrap_or(0);
                                if pos + 1 >= self.part.features.len() {
                                    self.rollback_after = None;
                                } else {
                                    self.rollback_after = Some(stop_id);
                                }
                                self.dirty = true;
                            }
                        }
                        if ui.small_button("Показать всё").clicked() {
                            self.rollback_after = None;
                            self.dirty = true;
                        }
                    } else if ui
                        .small_button("По шагам")
                        .on_hover_text("Откатить дерево к первому элементу и включать по одному")
                        .clicked()
                    {
                        let first_op = self
                            .part
                            .features
                            .iter()
                            .find(|f| !matches!(f.kind, FeatureKind::Sketch(_) | FeatureKind::Plane(_)))
                            .or_else(|| self.part.features.first())
                            .map(|f| f.id);
                        if let Some(fid) = first_op {
                            self.rollback_after = Some(fid);
                            self.dirty = true;
                        }
                    }
                    if self.part.features.iter().any(|f| f.suppressed)
                        && ui.small_button("Вкл все").on_hover_text("Включить все погашенные элементы").clicked()
                    {
                        for f in &mut self.part.features {
                            f.suppressed = false;
                        }
                        self.dirty = true;
                    }
                    if self.part.features.iter().any(|f| {
                        !f.suppressed && !matches!(f.kind, FeatureKind::Sketch(_) | FeatureKind::Plane(_))
                    }) && ui.small_button("Выкл все").on_hover_text("Погасить все операции (для пошаговой проверки галочками)").clicked()
                    {
                        for f in &mut self.part.features {
                            if !matches!(f.kind, FeatureKind::Sketch(_) | FeatureKind::Plane(_)) {
                                f.suppressed = true;
                            }
                        }
                        self.dirty = true;
                    }
                });
            }
            let stop_id = self.rollback_stop_id();
            let stop_pos = stop_id
                .and_then(|sid| self.part.features.iter().position(|f| f.id == sid));
            let folders: Vec<(u64, String)> = self
                .part
                .groups
                .iter()
                .map(|g| (g.id, g.name.clone()))
                .collect();
            let (
                mut delete,
                mut disband,
                mut delete_group,
                mut open_sketch,
                mut toggle_plane_vis,
                mut sketch_on_plane,
                mut new_folder_for,
                mut move_to_folder,
                mut ungroup_one,
                mut set_rollback,
                mut toggle_suppressed,
            ) = (None, None, None, None, None, None, None, None, None, None, None);
            egui::ScrollArea::vertical()
                .id_salt("tree_features_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (target, nested) in self.part.tree_rows() {
                ui.horizontal(|ui| {
                    if nested {
                        ui.add_space(14.0);
                    }
                    match target {
                        TreeItem::Group(id) => {
                            let Some(g) = self.part.groups.iter_mut().find(|g| g.id == id) else { return };
                            let (sign, tip) = if g.collapsed { ("▸", "Развернуть папку") } else { ("▾", "Свернуть папку") };
                            if ui.add(egui::Button::new(sign).small().min_size(Vec2::splat(18.0))).on_hover_text(tip).clicked() {
                                g.collapsed = !g.collapsed;
                            }
                            let folder_color = egui::Color32::from_rgb(235, 185, 85);
                            let name = format!("[П] {} ({})", g.name, g.members.len());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("×").on_hover_text("Расформировать папку (элементы остаются)").clicked() {
                                    disband = Some(id);
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let editing_name = self.rename.as_ref().is_some_and(|r| r.target == target);
                                    let shown = if editing_name { g.name.as_str() } else { name.as_str() };
                                    let hint = Some("Правая кнопка — действия с папкой".to_string());
                                    let (_, _, renamed, resp) =
                                        name_cell(ui, &mut self.rename, target, shown, Some(folder_color), false, hint, true);
                                    if let Some(resp) = resp {
                                        resp.context_menu(|ui| {
                                            if ui.button("Переименовать").clicked() {
                                                self.rename = Some(super::Rename {
                                                    target,
                                                    text: g.name.clone(),
                                                    focus: true,
                                                });
                                                ui.close();
                                            }
                                            if ui.button("Расформировать папку (оставить элементы)").clicked() {
                                                disband = Some(id);
                                                ui.close();
                                            }
                                            if ui.button("Удалить папку вместе с элементами").clicked() {
                                                delete_group = Some(id);
                                                ui.close();
                                            }
                                        });
                                    }
                                    if let Some(r) = self.rename.as_mut().filter(|r| r.target == target && !editing_name) {
                                        r.text = g.name.clone();
                                    }
                                    if let Some(new_name) = renamed {
                                        g.name = new_name;
                                    }
                                });
                            });
                        }
                        TreeItem::Feature(id) => {
                            let rolled_off = stop_pos.is_some_and(|sp| {
                                self.part
                                    .features
                                    .iter()
                                    .position(|f| f.id == id)
                                    .is_some_and(|p| p >= sp)
                            });
                            let in_group = self.part.groups.iter().find(|g| g.members.contains(&id)).map(|g| g.id);
                            let Some(f) = self.part.feature_mut(id) else { return };
                            let mut on = self.checked.contains(&id);
                            if ui.checkbox(&mut on, "").changed() {
                                self.checked.retain(|c| *c != id);
                                if on {
                                    self.checked.push(id);
                                }
                            }
                            let plane_visible = match &f.kind {
                                FeatureKind::Plane(dp) => Some(dp.visible),
                                _ => None,
                            };
                            let suppressed = f.suppressed;
                            let is_sketch = matches!(f.kind, FeatureKind::Sketch(_));
                            let is_plane = plane_visible.is_some();
                            let color = if rolled_off || suppressed {
                                Some(egui::Color32::from_gray(95))
                            } else {
                                match (&f.error, &f.kind) {
                                    (Some(_), _) => Some(ERROR_COLOR),
                                    (None, FeatureKind::Plane(dp)) if dp.visible => Some(egui::Color32::from_rgb(130, 220, 210)),
                                    (None, FeatureKind::Plane(_)) => Some(egui::Color32::from_gray(135)),
                                    (None, FeatureKind::Sketch(_)) => Some(SKETCH_COLOR),
                                    _ => None,
                                }
                            };
                            let hint = if is_sketch {
                                "Двойной щелчок — открыть эскиз · правая кнопка — папка / переименовать"
                            } else if is_plane {
                                "Двойной щелчок — создать и открыть эскиз · правая кнопка — меню"
                            } else {
                                "Правая кнопка — папка / переименовать"
                            };
                            let hover = Some(match &f.error {
                                Some(e) => format!("Ошибка: {e}\n{hint}"),
                                None => hint.to_string(),
                            });
                            let name = f.name.clone();
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("×").on_hover_text("Удалить элемент").clicked() {
                                    delete = Some(id);
                                }
                                if let Some(vis) = plane_visible {
                                    if eye_button(ui, vis) {
                                        toggle_plane_vis = Some(id);
                                    }
                                } else if !is_sketch {
                                    let mut active = !suppressed && !rolled_off;
                                    let tip = if rolled_off {
                                        "За границей отката — нажмите ▶ или «Показать всё»"
                                    } else {
                                        "Включить или погасить элемент в 3D-построении"
                                    };
                                    if ui
                                        .add_enabled(!rolled_off, egui::Checkbox::without_text(&mut active))
                                        .on_hover_text(tip)
                                        .changed()
                                    {
                                        toggle_suppressed = Some((id, !active));
                                    }
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let selected = self.selection == Selection::Feature(id);
                                    let (clicked, double, renamed, label_resp) = name_cell(
                                        ui,
                                        &mut self.rename,
                                        target,
                                        &name,
                                        color,
                                        selected,
                                        hover,
                                        !is_plane,
                                    );
                                    if let Some(resp) = label_resp {
                                        resp.context_menu(|ui| {
                                            if let Some(vis) = plane_visible {
                                                let vis_label = if vis { "Скрыть плоскость" } else { "Показать плоскость" };
                                                if ui.button(vis_label).clicked() {
                                                    toggle_plane_vis = Some(id);
                                                    ui.close();
                                                }
                                                if ui.button("Создать эскиз на плоскости").clicked() {
                                                    sketch_on_plane = Some(id);
                                                    ui.close();
                                                }
                                                ui.separator();
                                            }
                                            if ui.button("В новую папку").clicked() {
                                                new_folder_for = Some(id);
                                                ui.close();
                                            }
                                            for (gid, gname) in &folders {
                                                if Some(*gid) != in_group
                                                    && ui.button(format!("В папку «{gname}»")).clicked()
                                                {
                                                    move_to_folder = Some((id, *gid));
                                                    ui.close();
                                                }
                                            }
                                            if in_group.is_some()
                                                && ui.button("Вынуть из папки").clicked()
                                            {
                                                ungroup_one = Some(id);
                                                ui.close();
                                            }
                                            ui.separator();
                                            if !is_plane && !is_sketch {
                                                let lbl = if suppressed { "Включить элемент" } else { "Погасить элемент" };
                                                if ui.button(lbl).clicked() {
                                                    toggle_suppressed = Some((id, !suppressed));
                                                    ui.close();
                                                }
                                            }
                                            if ui.button("Откатить дерево до сюда").clicked() {
                                                set_rollback = Some(Some(id));
                                                ui.close();
                                            }
                                            if self.rollback_after.is_some()
                                                && ui.button("Показать всё дерево").clicked()
                                            {
                                                set_rollback = Some(None);
                                                ui.close();
                                            }
                                            ui.separator();
                                            if ui.button("Переименовать").clicked() {
                                                self.rename = Some(super::Rename {
                                                    target,
                                                    text: name.clone(),
                                                    focus: true,
                                                });
                                                ui.close();
                                            }
                                            if ui.button("Удалить").clicked() {
                                                delete = Some(id);
                                                ui.close();
                                            }
                                        });
                                    }
                                    if clicked {
                                        self.selection = Selection::Feature(id);
                                    }
                                    if double && is_sketch {
                                        open_sketch = Some(id);
                                    } else if double && is_plane {
                                        sketch_on_plane = Some(id);
                                    }
                                    if let Some(new_name) = renamed {
                                        f.name = new_name;
                                    }
                                });
                            });
                        }
                    }
                });
            }
                });
            if let Some((fid, sup)) = toggle_suppressed {
                if let Some(f) = self.part.feature_mut(fid) {
                    f.suppressed = sup;
                }
                self.dirty = true;
            }
            if let Some(rb) = set_rollback {
                self.rollback_after = rb;
                self.dirty = true;
            }
            if let Some(id) = new_folder_for {
                let name = format!("Папка{}", self.part.groups.len() + 1);
                self.part.add_named_group(name, &[id]);
            }
            if let Some((fid, gid)) = move_to_folder {
                self.part.move_to_group(fid, gid);
            }
            if let Some(id) = ungroup_one {
                self.part.ungroup(&[id]);
            }
            if let Some(id) = toggle_plane_vis {
                if let Some(f) = self.part.feature_mut(id) {
                    if let FeatureKind::Plane(dp) = &mut f.kind {
                        dp.visible = !dp.visible;
                    }
                }
            }
            if let Some(id) = sketch_on_plane.filter(|id| delete != Some(*id)) {
                self.selection = Selection::Feature(id);
                self.start_sketch();
            }
            if let Some(id) = disband {
                self.part.remove_group(id);
            }
            if let Some(gid) = delete_group {
                self.part.remove_group_and_features(gid);
                let part = &self.part;
                self.checked.retain(|c| part.feature(*c).is_some());
                self.rename = None;
                if matches!(self.selection, Selection::Feature(s) if part.feature(s).is_none()) {
                    self.selection = Selection::None;
                }
                self.dirty = true;
            }
            if let Some(id) = open_sketch.filter(|id| delete != Some(*id)) {
                self.rename = None;
                self.enter_sketch(id);
            }
            if let Some(id) = delete {
                self.part.remove(id);
                let part = &self.part;
                self.checked.retain(|c| part.feature(*c).is_some());
                self.rename = None;
                if matches!(self.selection, Selection::Feature(s) if part.feature(s).is_none()) {
                    self.selection = Selection::None;
                }
                self.dirty = true;
            }
        });
    }

    pub(super) fn properties(&mut self, ui: &mut egui::Ui) {
        ui.heading("Свойства");
        ui.add_space(4.0);
        match self.selection {
            Selection::None => {
                ui.weak("Ничего не выбрано.");
                ui.add_space(8.0);
                ui.weak(
                    "Порядок работы:\n1. Выберите плоскость в дереве.\n2. «Эскиз» — нарисуйте контур.\n\
                     3. «Выйти из эскиза».\n4. «Бобышка-вытянуть».\n5. Щёлкните по грани, снова «Эскиз», затем «Вырез-вытянуть».",
                );
            }
            Selection::Plane(i) => {
                ui.label(format!("Плоскость «{}»", PLANE_NAMES[i]));
                if icon_text_button(ui, &self.icons.sketch, "Создать эскиз", "") {
                    self.start_sketch();
                }
            }
            Selection::Face(i) => {
                if self.mesh.faces.get(i).is_some_and(|f| f.planar) {
                    ui.label("Плоская грань");
                    if icon_text_button(ui, &self.icons.sketch, "Создать эскиз на грани", "")
                    {
                        self.start_sketch();
                    }
                    ui.weak("Ctrl+щелчок — выбрать несколько граней для скругления или фаски.");
                } else {
                    ui.label("Криволинейная грань");
                    ui.weak("Эскиз можно создать только на плоской грани.");
                }
            }
            Selection::Faces(ref list) => {
                ui.label(format!("Выбрано граней: {}", list.len()));
                ui.weak("Ctrl+щелчок — добавить или убрать грань. Скругление и фаска берут все рёбра выбранных граней.");
                ui.add_space(4.0);
                let fillet = icon_text_button(
                    ui,
                    &self.icons.fillet,
                    "Скругление",
                    "Скругление выбранных рёбер",
                );
                let chamfer = icon_text_button(
                    ui,
                    &self.icons.chamfer,
                    "Фаска",
                    "Фаска на выбранных рёбрах",
                );
                if fillet || chamfer {
                    self.add_edge_feature(chamfer);
                }
            }
            Selection::Edges(ref list) => {
                ui.label(format!("Выбрано рёбер: {}", list.len()));
                // Длина каждого выбранного ребра (у кривых — по ломаной, чуть меньше настоящей).
                let lengths: Vec<f64> = list
                    .iter()
                    .filter_map(|&i| self.mesh.edges.get(i))
                    .map(|e| e.points.windows(2).map(|w| (w[1] - w[0]).length()).sum())
                    .collect();
                for (k, len) in lengths.iter().enumerate().take(12) {
                    ui.label(format!("Ребро {}: длина {} мм", k + 1, fmt_mm(*len)));
                }
                if lengths.len() > 12 {
                    ui.weak(format!("… и ещё {}", lengths.len() - 12));
                }
                if lengths.len() > 1 {
                    ui.strong(format!("Сумма длин: {} мм", fmt_mm(lengths.iter().sum())));
                }
                ui.weak("Ctrl+щелчок — добавить или убрать ребро.");
                ui.add_space(4.0);
                let fillet = icon_text_button(
                    ui,
                    &self.icons.fillet,
                    "Скругление",
                    "Скругление выбранных рёбер",
                );
                let chamfer = icon_text_button(
                    ui,
                    &self.icons.chamfer,
                    "Фаска",
                    "Фаска на выбранных рёбрах",
                );
                if fillet || chamfer {
                    self.add_edge_feature(chamfer);
                }
            }
            Selection::Feature(id) => self.feature_properties(ui, id),
        }
    }

    fn feature_properties(&mut self, ui: &mut egui::Ui, id: u64) {
        let editing = self.sketch.as_ref().map(|e| e.id);
        let selected_shape = self.sketch.as_ref().and_then(|e| e.selected);
        let sketch_icon = self.icons.sketch.clone();
        let delete_icon = self.icons.delete.clone();
        // Области эскиза для вытягивания: (индекс элементарной области, подпись, включена).
        let regions: Option<(
            u64,
            Vec<crate::sketch::SketchRegion>,
            Vec<(usize, String, bool)>,
        )> = match self.part.feature(id).map(|f| &f.kind) {
            Some(
                FeatureKind::Boss { sketch, .. }
                | FeatureKind::ThinBoss { sketch, .. }
                | FeatureKind::Revolve { sketch, .. }
                | FeatureKind::Helix { sketch, .. }
                | FeatureKind::Sweep { sketch, .. }
                | FeatureKind::Cut { sketch, .. },
            ) => self.part.sketch(*sketch).map(|sk| {
                let regs = sk.extract_regions();
                let active = sk.active_region_indices(id, &regs);
                let rows = regs
                    .iter()
                    .enumerate()
                    .map(|(k, r)| {
                        let indent = if r.depth > 0 {
                            "  ↳ ".repeat(r.depth.min(3))
                        } else {
                            String::new()
                        };
                        (
                            k,
                            format!("{indent}{}. Область ({} мм²)", k + 1, fmt_mm(r.area)),
                            active.contains(&k),
                        )
                    })
                    .collect();
                (*sketch, regs, rows)
            }),
            _ => None,
        };
        let revolve_axes: Vec<(RevolveAxis, String)> = match self.part.feature(id).map(|f| &f.kind)
        {
            Some(FeatureKind::Revolve { sketch, .. }) => {
                collect_sketch_axes(&self.part, id, *sketch)
                    .into_iter()
                    .filter_map(|(ax, label)| RevolveAxis::try_from(ax).ok().map(|ra| (ra, label)))
                    .collect()
            }
            _ => vec![],
        };
        let helix_axes: Vec<(HelixAxis, String)> = match self.part.feature(id).map(|f| &f.kind) {
            Some(FeatureKind::Helix { sketch, .. }) => collect_sketch_axes(&self.part, id, *sketch),
            _ => vec![],
        };
        let sweep_paths: Vec<((u64, usize), String)> = match self.part.feature(id).map(|f| &f.kind)
        {
            Some(FeatureKind::Sweep { sketch, .. }) => {
                let mut opts = Vec::new();
                for pass_other in [true, false] {
                    for pass_open in [true, false] {
                        for sk_f in self.part.features.iter().take_while(|f| f.id != id) {
                            let is_other = sk_f.id != *sketch;
                            if is_other != pass_other {
                                continue;
                            }
                            let FeatureKind::Sketch(sk) = &sk_f.kind else {
                                continue;
                            };
                            for (si, sh) in sk.shapes.iter().enumerate() {
                                if (!sh.is_closed()) != pass_open {
                                    continue;
                                }
                                let kind_name = if sh.is_closed() {
                                    "контур"
                                } else {
                                    "кривая"
                                };
                                let prefix = if is_other {
                                    sk_f.name.as_str()
                                } else {
                                    "Текущий эскиз"
                                };
                                opts.push((
                                    (sk_f.id, si),
                                    format!("{prefix}: {kind_name} {}", si + 1),
                                ));
                            }
                        }
                    }
                }
                opts
            }
            _ => vec![],
        };
        let body_choices = self.part.available_bodies(Some(id));
        let mut source_choices: Vec<(Option<u64>, String)> =
            vec![(None, "Всё основное тело".to_string())];
        for f in self.part.features.iter().take_while(|f| f.id != id) {
            if matches!(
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
            ) {
                source_choices.push((Some(f.id), f.name.clone()));
            }
        }
        let mut plane_choices: Vec<(Option<u64>, String)> =
            vec![(None, "Заданная плоскость".to_string())];
        for f in self.part.features.iter().take_while(|f| f.id != id) {
            if matches!(f.kind, FeatureKind::Plane(_)) {
                plane_choices.push((Some(f.id), f.name.clone()));
            }
        }
        let sketch_choices: Vec<(u64, String)> = self
            .part
            .features
            .iter()
            .take_while(|f| f.id != id)
            .filter_map(|f| match &f.kind {
                FeatureKind::Sketch(_) => Some((f.id, f.name.clone())),
                _ => None,
            })
            .collect();
        let sketch_plane_for_op: Option<Plane> = self
            .part
            .feature(id)
            .and_then(Feature::sketch_ref)
            .and_then(|sk_id| self.part.sketch(sk_id).map(|s| s.plane));
        let mut pick_extrude_vertex = self.pick_extrude_vertex.filter(|&fid| fid == id);
        let (mut region_toggle, mut region_reset, mut region_set_all, mut region_hover) =
            (None, false, None, None);
        let Some(feature) = self.part.feature_mut(id) else {
            self.selection = Selection::None;
            return;
        };
        let (mut changed, mut edit, mut delete, mut removed_shape, mut start_sketch_here) =
            (false, false, false, false, false);

        ui.horizontal(|ui| {
            ui.label("Имя");
            ui.text_edit_singleline(&mut feature.name);
        });
        if let Some(e) = &feature.error {
            ui.colored_label(ERROR_COLOR, format!("Ошибка: {e}"));
        }
        let suggested_size: Option<f64> = feature
            .error
            .as_deref()
            .and_then(|e| e.split("размер до ").nth(1))
            .and_then(|rest| rest.split(" мм").next())
            .and_then(|s| s.replace(',', ".").parse::<f64>().ok());
        ui.separator();
        match &mut feature.kind {
            FeatureKind::Plane(dp) => {
                let how = match &dp.def {
                    crate::model::PlaneDef::ThreePoints(_) => "Задана по 3 точкам",
                    crate::model::PlaneDef::PointAndLine { .. } => "Задана по точке и линии",
                    crate::model::PlaneDef::Direct(_) => "Задана по матрице плоскости",
                };
                ui.label(how);
                ui.checkbox(&mut dp.visible, "Показывать в 3D-виде");
                let n = dp.plane.normal();
                ui.weak(format!(
                    "Начало: ({}, {}, {})\nНормаль: ({:.2}, {:.2}, {:.2})",
                    fmt_mm(dp.plane.origin.x),
                    fmt_mm(dp.plane.origin.y),
                    fmt_mm(dp.plane.origin.z),
                    n.x,
                    n.y,
                    n.z
                ));
                ui.add_space(4.0);
                if icon_text_button(ui, &sketch_icon, "Создать эскиз на плоскости", "")
                {
                    start_sketch_here = true;
                }
            }
            FeatureKind::Sketch(sketch) => {
                if editing != Some(id)
                    && icon_text_button(ui, &sketch_icon, "Редактировать эскиз", "")
                {
                    edit = true;
                }
                ui.add_space(4.0);
                let (c, r) = super::sketch_ui::shapes_ui(ui, sketch, selected_shape);
                changed |= c;
                removed_shape = r;
                let mut drop_image = false;
                if let Some(img) = &mut sketch.image {
                    ui.add_space(6.0);
                    ui.strong("Картинка-подложка");
                    let name = std::path::Path::new(&img.path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned());
                    ui.weak(name.unwrap_or_default()).on_hover_text(&img.path);
                    egui::Grid::new("sketch_image")
                        .num_columns(2)
                        .show(ui, |ui| {
                            let row = |ui: &mut egui::Ui, label: &str, v: &mut f64, min: f64| {
                                ui.label(label);
                                let drag = drag_value(v)
                                    .speed(0.5)
                                    .range(min..=1.0e5)
                                    .max_decimals(1)
                                    .suffix(" мм");
                                ui.add(drag);
                                ui.end_row();
                            };
                            row(ui, "Ширина", &mut img.width, MIN_SIZE);
                            row(ui, "X левого края", &mut img.x, -1.0e5);
                            row(ui, "Y нижнего края", &mut img.y, -1.0e5);
                            ui.label("Яркость");
                            ui.add(egui::Slider::new(&mut img.opacity, 0.05..=1.0));
                            ui.end_row();
                        });
                    drop_image = ui.button("Убрать картинку").clicked();
                }
                if drop_image {
                    sketch.image = None;
                }
            }
            FeatureKind::Boss {
                depth,
                flip,
                both,
                depth2,
                separate,
                start,
                ..
            } => {
                changed |=
                    extrude_start_ui(ui, id, start, sketch_plane_for_op, &mut pick_extrude_vertex);
                ui.separator();
                changed |= boss_controls_ui(
                    ui,
                    depth,
                    flip,
                    both,
                    depth2,
                    separate,
                    None,
                    &regions,
                    &mut region_toggle,
                    &mut region_reset,
                    &mut region_set_all,
                    &mut region_hover,
                );
            }
            FeatureKind::ThinBoss {
                depth,
                wall,
                flip,
                both,
                depth2,
                cut,
                separate,
                start,
                ..
            } => {
                changed |=
                    extrude_start_ui(ui, id, start, sketch_plane_for_op, &mut pick_extrude_vertex);
                ui.separator();
                if ui.checkbox(cut, "Вырез из основного тела").changed() {
                    if *cut {
                        *separate = false;
                    }
                    changed = true;
                }
                changed |= boss_controls_ui(
                    ui,
                    depth,
                    flip,
                    both,
                    depth2,
                    separate,
                    Some(wall),
                    &regions,
                    &mut region_toggle,
                    &mut region_reset,
                    &mut region_set_all,
                    &mut region_hover,
                );
            }
            FeatureKind::Revolve {
                sketch,
                angle,
                axis,
                flip,
                cut,
                separate,
            } => {
                let sk_label = sketch_choices
                    .iter()
                    .find(|(sid, _)| sid == sketch)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Эскиз");
                egui::ComboBox::from_label("Контур")
                    .selected_text(sk_label)
                    .show_ui(ui, |ui| {
                        for (sid, name) in &sketch_choices {
                            if ui.selectable_value(sketch, *sid, name).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    ui.label("Угол");
                    changed |= ui
                        .add(
                            drag_value(angle)
                                .speed(1.0)
                                .range(1.0..=360.0)
                                .max_decimals(1)
                                .suffix("°"),
                        )
                        .changed();
                    if (*angle - 360.0).abs() > 0.05 && ui.small_button("360°").clicked() {
                        *angle = 360.0;
                        changed = true;
                    }
                });
                let cur_label = revolve_axes
                    .iter()
                    .find(|(a, _)| a == axis)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Ось эскиза");
                egui::ComboBox::from_label("Ось вращения")
                    .selected_text(cur_label)
                    .show_ui(ui, |ui| {
                        for (opt_axis, label) in &revolve_axes {
                            if ui.selectable_value(axis, *opt_axis, label).changed() {
                                changed = true;
                            }
                        }
                    });
                changed |= ui.checkbox(flip, "Обратное направление").changed();
                if ui.checkbox(cut, "Вырез из основного тела").changed() {
                    if *cut {
                        *separate = false;
                    }
                    changed = true;
                }
                if !*cut {
                    changed |= ui
                        .checkbox(separate, "Как отдельное тело")
                        .on_hover_text("Не приклеивать к основному телу сразу — позволит выполнить булевы операции")
                        .changed();
                }
                ui.weak("Ось вращения можно задать в этом или другом эскизе; области контура выбираются здесь или кликом в 3D-виде.");
                if let Some((_, _, rows)) = &regions {
                    regions_ui(
                        ui,
                        rows,
                        &mut region_toggle,
                        &mut region_reset,
                        &mut region_set_all,
                        &mut region_hover,
                        true,
                    );
                }
            }
            FeatureKind::Helix {
                axis,
                mode,
                pitch,
                turns,
                section_diameter,
                flip,
                left_hand,
                cut,
                separate,
                ..
            } => {
                let mode_label = match *mode {
                    HelixMode::OnCircle => "На окружности (пружина)",
                    HelixMode::Profile => "Профиль из эскиза",
                };
                egui::ComboBox::from_label("Режим")
                    .selected_text(mode_label)
                    .show_ui(ui, |ui| {
                        changed |= ui
                            .selectable_value(mode, HelixMode::OnCircle, "На окружности (пружина)")
                            .changed();
                        changed |= ui
                            .selectable_value(mode, HelixMode::Profile, "Профиль из эскиза")
                            .changed();
                    });
                let ax_label = helix_axes
                    .iter()
                    .find(|(a, _)| a == axis)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Ось спирали");
                egui::ComboBox::from_label("Ось")
                    .selected_text(ax_label)
                    .show_ui(ui, |ui| {
                        for (opt_axis, label) in &helix_axes {
                            if ui.selectable_value(axis, *opt_axis, label).changed() {
                                changed = true;
                            }
                        }
                    });
                if *mode == HelixMode::OnCircle {
                    changed |= depth_row(ui, "Диаметр витка", section_diameter, true);
                }
                changed |= depth_row(ui, "Шаг спирали", pitch, true);
                ui.horizontal(|ui| {
                    ui.label("Число витков");
                    changed |= ui
                        .add(
                            drag_value(turns)
                                .speed(0.1)
                                .range(0.05..=200.0)
                                .max_decimals(2),
                        )
                        .changed();
                });
                let mut height = *pitch * *turns;
                ui.horizontal(|ui| {
                    ui.label("Высота");
                    if ui
                        .add(
                            drag_value(&mut height)
                                .speed(0.5)
                                .range(MIN_SIZE..=1.0e4)
                                .max_decimals(1)
                                .suffix(" мм"),
                        )
                        .changed()
                        && *pitch >= MIN_SIZE
                    {
                        *turns = (height / *pitch).clamp(0.05, 200.0);
                        changed = true;
                    }
                });
                changed |= ui
                    .checkbox(flip, "Обратное направление вдоль оси")
                    .changed();
                changed |= ui.checkbox(left_hand, "Левая спираль").changed();
                if ui.checkbox(cut, "Вырез из основного тела").changed() {
                    if *cut {
                        *separate = false;
                    }
                    changed = true;
                }
                if !*cut {
                    changed |= ui
                        .checkbox(separate, "Как отдельное тело")
                        .on_hover_text("Оставить спираль отдельным объектом для булевых операций")
                        .changed();
                }
                if let Some((_, _, rows)) = &regions {
                    regions_ui(
                        ui,
                        rows,
                        &mut region_toggle,
                        &mut region_reset,
                        &mut region_set_all,
                        &mut region_hover,
                        false,
                    );
                }
            }
            FeatureKind::Sweep {
                path_sketch,
                path_shape,
                frenet,
                cut,
                separate,
                ..
            } => {
                let mut cur_key = (*path_sketch, *path_shape);
                let cur_label = sweep_paths
                    .iter()
                    .find(|(k, _)| *k == cur_key)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Не выбрана");
                egui::ComboBox::from_label("Траектория")
                    .selected_text(cur_label)
                    .show_ui(ui, |ui| {
                        for (opt_key, label) in &sweep_paths {
                            if ui.selectable_value(&mut cur_key, *opt_key, label).changed() {
                                *path_sketch = cur_key.0;
                                *path_shape = cur_key.1;
                                changed = true;
                            }
                        }
                    });
                changed |= ui
                    .checkbox(frenet, "Режим Френе (поворот по кривизне)")
                    .on_hover_text("Включайте для пространственных/скрученных траекторий, если нужно ориентировать сечение вдоль нормали кривой")
                    .changed();
                if ui.checkbox(cut, "Вырез из основного тела").changed() {
                    if *cut {
                        *separate = false;
                    }
                    changed = true;
                }
                if !*cut {
                    changed |= ui
                        .checkbox(separate, "Как отдельное тело")
                        .on_hover_text("Оставить отдельным объектом для булевых операций")
                        .changed();
                }
                if let Some((_, _, rows)) = &regions {
                    regions_ui(
                        ui,
                        rows,
                        &mut region_toggle,
                        &mut region_reset,
                        &mut region_set_all,
                        &mut region_hover,
                        false,
                    );
                }
            }
            FeatureKind::Cut {
                depth,
                through_all,
                flip,
                both,
                through_all2,
                depth2,
                start,
                ..
            } => {
                changed |=
                    extrude_start_ui(ui, id, start, sketch_plane_for_op, &mut pick_extrude_vertex);
                ui.separator();
                changed |= ui
                    .checkbox(
                        through_all,
                        if *both {
                            "Насквозь в сторону 1"
                        } else {
                            "Насквозь"
                        },
                    )
                    .changed();
                changed |= depth_row(
                    ui,
                    if *both {
                        "Глубина 1"
                    } else {
                        "Глубина"
                    },
                    depth,
                    !*through_all,
                );
                changed |= ui.checkbox(flip, "Обратное направление").changed();
                if ui.checkbox(both, "В обе стороны").changed() {
                    if *both && *depth2 < MIN_SIZE {
                        *depth2 = *depth;
                    }
                    changed = true;
                }
                if *both {
                    changed |= ui
                        .checkbox(through_all2, "Насквозь в другую сторону")
                        .changed();
                    changed |= depth_row(ui, "В другую сторону", depth2, !*through_all2);
                    if !*through_all
                        && !*through_all2
                        && (*depth2 - *depth).abs() > 0.05
                        && ui.small_button("= Симметрично").clicked()
                    {
                        *depth2 = *depth;
                        changed = true;
                    }
                }
                if let Some((_, _, rows)) = &regions {
                    regions_ui(
                        ui,
                        rows,
                        &mut region_toggle,
                        &mut region_reset,
                        &mut region_set_all,
                        &mut region_hover,
                        false,
                    );
                    if rows.len() >= 2 {
                        ui.weak("Также можно щёлкать прямо по областям на чертеже в 3D-виде.");
                    }
                }
            }
            FeatureKind::Fillet {
                edges,
                radius: size,
            }
            | FeatureKind::Chamfer {
                edges,
                distance: size,
            } => {
                let r_drag = ui
                    .horizontal(|ui| {
                        ui.label("Размер");
                        let drag = drag_value(size)
                            .speed(0.1)
                            .range(MIN_SIZE..=1.0e3)
                            .max_decimals(1)
                            .suffix(" мм");
                        let resp = ui.add(drag);
                        changed |= resp.changed();
                        resp
                    })
                    .inner;
                let slider_max = if *size > 25.0 {
                    (*size * 1.5).ceil().min(1.0e3)
                } else {
                    25.0
                };
                let slider_resp = ui.add(
                    egui::Slider::new(size, MIN_SIZE..=slider_max)
                        .step_by(0.1)
                        .show_value(false)
                        .clamping(egui::SliderClamping::Always),
                );
                changed |= slider_resp.changed();
                if r_drag.hovered() || slider_resp.hovered() {
                    let scroll = ui.input_mut(|i| {
                        let y = i.smooth_scroll_delta.y;
                        if y != 0.0 {
                            i.smooth_scroll_delta.y = 0.0;
                        }
                        y
                    });
                    if scroll != 0.0 {
                        let step = if ui.input(|i| i.modifiers.shift) {
                            0.1
                        } else {
                            0.5
                        };
                        let delta = if scroll > 0.0 { step } else { -step };
                        *size = ((*size + delta).clamp(MIN_SIZE, 1.0e3) * 10.0).round() / 10.0;
                        changed = true;
                    }
                }
                if let Some(max_ok) = suggested_size {
                    if ui
                        .button(format!("Поставить макс. размер ({} мм)", fmt_mm(max_ok)))
                        .clicked()
                    {
                        *size = max_ok;
                        changed = true;
                    }
                }
                ui.weak("Колесо мыши по бегунку (Shift — шаг 0,1 мм)");
                ui.weak(format!("Рёбер: {}", edges.len()));
            }
            FeatureKind::Boolean {
                op,
                target,
                tool,
                separate,
            } => {
                egui::ComboBox::from_label("Операция")
                    .selected_text(op.label())
                    .show_ui(ui, |ui| {
                        for candidate in
                            [BooleanOp::Union, BooleanOp::Subtract, BooleanOp::Intersect]
                        {
                            if ui
                                .selectable_value(op, candidate, candidate.label())
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                let target_label = body_choices
                    .iter()
                    .find(|(bid, _)| *bid == *target)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Не выбрано");
                egui::ComboBox::from_label("Тело 1 (база)")
                    .selected_text(target_label)
                    .show_ui(ui, |ui| {
                        for (bid, name) in &body_choices {
                            if ui.selectable_value(target, *bid, name).changed() {
                                changed = true;
                            }
                        }
                    });
                let tool_label = body_choices
                    .iter()
                    .find_map(|(bid, s)| (*bid == Some(*tool)).then_some(s.as_str()))
                    .or_else(|| {
                        sketch_choices
                            .iter()
                            .find_map(|(sid, s)| (*sid == *tool).then_some(s.as_str()))
                    })
                    .unwrap_or("Не выбрано");
                egui::ComboBox::from_label("Тело 2 (инструмент)")
                    .selected_text(tool_label)
                    .show_ui(ui, |ui| {
                        for (bid, name) in &body_choices {
                            if let Some(tid) = *bid {
                                if ui.selectable_value(tool, tid, name).changed() {
                                    changed = true;
                                }
                            }
                        }
                        if !sketch_choices.is_empty() {
                            ui.separator();
                            for (sid, name) in &sketch_choices {
                                if ui
                                    .selectable_value(tool, *sid, format!("Эскиз: {name}"))
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        }
                    });
                if let Some(tid) = *target {
                    if ui.small_button("Поменять тела местами").clicked() {
                        *target = Some(*tool);
                        *tool = tid;
                        changed = true;
                    }
                }
                changed |= ui
                    .checkbox(separate, "Результат как отдельное тело")
                    .changed();
            }
            FeatureKind::ImportBody {
                offset, rotate_deg, ..
            } => {
                changed |= edit_transform_controls(ui, offset, rotate_deg);
            }
            FeatureKind::ImportSolidWorks {
                faces,
                separate,
                offset,
                rotate_deg,
            } => {
                ui.weak(format!("Граней SolidWorks: {}", faces.len()));
                changed |= ui
                    .checkbox(separate, "Результат как отдельное тело")
                    .changed();
                ui.add_space(4.0);
                changed |= edit_transform_controls(ui, offset, rotate_deg);
            }
            FeatureKind::LinearPattern {
                source,
                dir1,
                count1,
                spacing1,
                dir2,
                count2,
                spacing2,
            } => {
                let src_lbl = source_choices
                    .iter()
                    .find(|(sid, _)| sid == source)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Всё основное тело");
                egui::ComboBox::from_label("Элемент / тело")
                    .selected_text(src_lbl)
                    .show_ui(ui, |ui| {
                        for (sid, name) in &source_choices {
                            if ui.selectable_value(source, *sid, name).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.separator();
                changed |= dir_preset_row(ui, "Напр. 1", dir1);
                changed |= dvec3_edit_row(ui, "Вектор 1", dir1, "");
                ui.horizontal(|ui| {
                    ui.label("Кол-во 1");
                    let mut c = *count1 as i32;
                    if ui.add(egui::DragValue::new(&mut c).range(1..=100)).changed() {
                        *count1 = c.max(1) as u32;
                        changed = true;
                    }
                    ui.label("Шаг 1");
                    changed |= ui
                        .add(drag_value(spacing1).speed(0.5).range(0.0..=1e4).suffix(" мм"))
                        .changed();
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Кол-во 2");
                    let mut c = *count2 as i32;
                    if ui.add(egui::DragValue::new(&mut c).range(1..=100)).changed() {
                        *count2 = c.max(1) as u32;
                        changed = true;
                    }
                    ui.label("Шаг 2");
                    changed |= ui
                        .add_enabled(
                            *count2 > 1,
                            drag_value(spacing2).speed(0.5).range(0.0..=1e4).suffix(" мм"),
                        )
                        .changed();
                });
                if *count2 > 1 {
                    changed |= dir_preset_row(ui, "Напр. 2", dir2);
                    changed |= dvec3_edit_row(ui, "Вектор 2", dir2, "");
                }
            }
            FeatureKind::CircularPattern {
                source,
                axis_origin,
                axis_dir,
                count,
                angle,
                equal_spacing,
            } => {
                let src_lbl = source_choices
                    .iter()
                    .find(|(sid, _)| sid == source)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Всё основное тело");
                egui::ComboBox::from_label("Элемент / тело")
                    .selected_text(src_lbl)
                    .show_ui(ui, |ui| {
                        for (sid, name) in &source_choices {
                            if ui.selectable_value(source, *sid, name).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.separator();
                changed |= dir_preset_row(ui, "Ось", axis_dir);
                changed |= dvec3_edit_row(ui, "Направление", axis_dir, "");
                changed |= dvec3_edit_row(ui, "Точка оси", axis_origin, " мм");
                ui.horizontal(|ui| {
                    ui.label("Количество");
                    let mut c = *count as i32;
                    if ui.add(egui::DragValue::new(&mut c).range(1..=120)).changed() {
                        *count = c.max(1) as u32;
                        changed = true;
                    }
                    ui.label("Угол");
                    changed |= ui
                        .add(drag_value(angle).speed(1.0).range(1.0..=360.0).suffix("°"))
                        .changed();
                });
                changed |= ui.checkbox(equal_spacing, "Равный шаг").changed();
            }
            FeatureKind::Mirror {
                source,
                plane_id,
                plane_origin,
                plane_normal,
                merge,
            } => {
                let src_lbl = source_choices
                    .iter()
                    .find(|(sid, _)| sid == source)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Всё основное тело");
                egui::ComboBox::from_label("Элемент / тело")
                    .selected_text(src_lbl)
                    .show_ui(ui, |ui| {
                        for (sid, name) in &source_choices {
                            if ui.selectable_value(source, *sid, name).changed() {
                                changed = true;
                            }
                        }
                    });
                let pl_lbl = plane_choices
                    .iter()
                    .find(|(pid, _)| pid == plane_id)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("Заданная плоскость");
                egui::ComboBox::from_label("Плоскость")
                    .selected_text(pl_lbl)
                    .show_ui(ui, |ui| {
                        for (pid, name) in &plane_choices {
                            if ui.selectable_value(plane_id, *pid, name).changed() {
                                changed = true;
                            }
                        }
                    });
                if plane_id.is_none() {
                    ui.horizontal(|ui| {
                        ui.label("Базовая");
                        for (lbl, n) in [
                            ("YZ (X=0)", DVec3::X),
                            ("XZ (Y=0)", DVec3::Y),
                            ("XY (Z=0)", DVec3::Z),
                        ] {
                            let active = plane_normal.length() > 1e-6
                                && plane_normal.normalize().dot(n).abs() > 0.999;
                            if ui.selectable_label(active, lbl).clicked() {
                                *plane_normal = n;
                                changed = true;
                            }
                        }
                    });
                    changed |= dvec3_edit_row(ui, "Точка", plane_origin, " мм");
                    changed |= dvec3_edit_row(ui, "Нормаль", plane_normal, "");
                }
                changed |= ui.checkbox(merge, "Объединить твёрдые тела").changed();
            }
        }
        if changed {
            match &feature.kind {
                FeatureKind::Boss { depth, .. }
                | FeatureKind::ThinBoss { depth, .. }
                | FeatureKind::Cut { depth, .. } => {
                    self.last_depth = *depth
                }
                FeatureKind::Fillet { radius, .. } => self.last_fillet = *radius,
                FeatureKind::Chamfer { distance, .. } => self.last_chamfer = *distance,
                FeatureKind::Revolve { .. }
                | FeatureKind::Helix { .. }
                | FeatureKind::Sweep { .. }
                | FeatureKind::Sketch(_)
                | FeatureKind::Plane(_)
                | FeatureKind::Boolean { .. }
                | FeatureKind::ImportBody { .. }
                | FeatureKind::ImportSolidWorks { .. }
                | FeatureKind::LinearPattern { .. }
                | FeatureKind::CircularPattern { .. }
                | FeatureKind::Mirror { .. } => {}
            }
        }
        if editing.is_none() {
            ui.separator();
            delete = icon_text_button(ui, &delete_icon, "Удалить элемент", "");
        }
        self.region_hover = region_hover;
        self.pick_extrude_vertex = pick_extrude_vertex;
        if let Some((sketch, regs, _)) = &regions {
            if let Some(sk) = self.part.sketch_mut(*sketch) {
                if let Some(reg_idx) = region_toggle {
                    if let Some(r) = regs.get(reg_idx) {
                        sk.toggle_region_anchor(id, r.anchor);
                    }
                }
                if region_reset {
                    sk.reset_regions(id);
                }
                if let Some(select_all) = region_set_all {
                    sk.set_all_regions(id, select_all);
                }
            }
            if region_toggle.is_some() || region_reset || region_set_all.is_some() {
                self.dirty = true;
            }
        }
        if start_sketch_here {
            self.start_sketch();
        }

        if removed_shape {
            if let Some(e) = &mut self.sketch {
                e.selected = None;
                e.dim_first = None;
            }
            self.dim_edit = None;
        }
        if changed && editing != Some(id) {
            self.dirty = true;
        }
        if edit {
            self.enter_sketch(id);
        }
        if delete {
            self.part.remove(id);
            self.selection = Selection::None;
            self.dirty = true;
        }
    }
}

/// Собирает доступные оси вращения/спирали: линии других эскизов, линии текущего эскиза и базовые оси.
fn collect_sketch_axes(part: &Part, before_id: u64, sketch: u64) -> Vec<(HelixAxis, String)> {
    let mut opts = Vec::new();
    for pass_constr in [true, false] {
        for other_f in part.features.iter().take_while(|f| f.id != before_id) {
            if other_f.id == sketch {
                continue;
            }
            let FeatureKind::Sketch(other_sk) = &other_f.kind else {
                continue;
            };
            for (si, sh) in other_sk.shapes.iter().enumerate() {
                let mut seg = 0;
                while let Some((a, b, bulge)) = sh.segment(seg) {
                    if bulge.abs() <= 1e-6
                        && (b - a).length() > MIN_SIZE
                        && sh.segment_construction(seg) == pass_constr
                    {
                        let suffix = if pass_constr { " (осевая)" } else { "" };
                        opts.push((
                            HelixAxis::OtherSketchSegment(other_f.id, si, seg),
                            format!("{}: линия {}.{}{}", other_f.name, si + 1, seg + 1, suffix),
                        ));
                    }
                    seg += 1;
                }
            }
        }
    }
    if let Some(sk) = part.sketch(sketch) {
        for pass_constr in [true, false] {
            for (si, sh) in sk.shapes.iter().enumerate() {
                let mut seg = 0;
                while let Some((a, b, bulge)) = sh.segment(seg) {
                    if bulge.abs() <= 1e-6
                        && (b - a).length() > MIN_SIZE
                        && sh.segment_construction(seg) == pass_constr
                    {
                        let suffix = if pass_constr { " (осевая)" } else { "" };
                        opts.push((
                            HelixAxis::Segment(si, seg),
                            format!("Текущий эскиз: линия {}.{}{}", si + 1, seg + 1, suffix),
                        ));
                    }
                    seg += 1;
                }
            }
        }
    }
    opts.push((HelixAxis::SketchY, "Ось Y эскиза".to_string()));
    opts.push((HelixAxis::SketchX, "Ось X эскиза".to_string()));
    opts.push((HelixAxis::GlobalZ, "Глобальная ось Z".to_string()));
    opts
}

fn edit_transform_controls(ui: &mut egui::Ui, offset: &mut [f64; 3], rotate_deg: &mut [f64; 3]) -> bool {
    let mut changed = false;
    ui.strong("Смещение (мм)");
    for (axis_name, i) in [("X", 0usize), ("Y", 1), ("Z", 2)] {
        ui.horizontal(|ui| {
            ui.label(axis_name);
            changed |= ui
                .add(
                    drag_value(&mut offset[i])
                        .speed(0.5)
                        .max_decimals(2)
                        .suffix(" мм"),
                )
                .changed();
        });
    }
    ui.add_space(4.0);
    ui.strong("Поворот (°)");
    for (axis_name, i) in [("X", 0usize), ("Y", 1), ("Z", 2)] {
        ui.horizontal(|ui| {
            ui.label(axis_name);
            changed |= ui
                .add(
                    drag_value(&mut rotate_deg[i])
                        .speed(1.0)
                        .range(-360.0..=360.0)
                        .max_decimals(1)
                        .suffix("°"),
                )
                .changed();
        });
    }
    if ui.small_button("Сбросить положение").clicked() {
        *offset = [0.0; 3];
        *rotate_deg = [0.0; 3];
        changed = true;
    }
    changed
}

fn depth_row(ui: &mut egui::Ui, label: &str, depth: &mut f64, enabled: bool) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add_enabled(
            enabled,
            drag_value(depth)
                .speed(0.25)
                .range(MIN_SIZE..=1.0e4)
                .max_decimals(1)
                .suffix(" мм"),
        )
        .changed()
    })
    .inner
}

#[allow(clippy::too_many_arguments)]
fn boss_controls_ui(
    ui: &mut egui::Ui,
    depth: &mut f64,
    flip: &mut bool,
    both: &mut bool,
    depth2: &mut f64,
    separate: &mut bool,
    wall: Option<&mut f64>,
    regions: &Option<(
        u64,
        Vec<crate::sketch::SketchRegion>,
        Vec<(usize, String, bool)>,
    )>,
    region_toggle: &mut Option<usize>,
    region_reset: &mut bool,
    region_set_all: &mut Option<bool>,
    region_hover: &mut Option<usize>,
) -> bool {
    let mut changed = false;
    if let Some(w) = wall {
        changed |= depth_row(ui, "Толщина стенки", w, true);
    }
    changed |= depth_row(
        ui,
        if *both { "Глубина 1" } else { "Глубина" },
        depth,
        true,
    );
    changed |= ui.checkbox(flip, "Обратное направление").changed();
    if ui.checkbox(both, "В обе стороны").changed() {
        if *both && *depth2 < MIN_SIZE {
            *depth2 = *depth;
        }
        changed = true;
    }
    if *both {
        changed |= depth_row(ui, "В другую сторону", depth2, true);
        if (*depth2 - *depth).abs() > 0.05 && ui.small_button("= Симметрично").clicked() {
            *depth2 = *depth;
            changed = true;
        }
    }
    changed |= ui
        .checkbox(separate, "Как отдельное тело")
        .on_hover_text("Не приклеивать к основному телу сразу — позволит выполнить булевы операции (сложение, вычитание, пересечение)")
        .changed();
    if let Some((_, _, rows)) = regions {
        regions_ui(
            ui,
            rows,
            region_toggle,
            region_reset,
            region_set_all,
            region_hover,
            false,
        );
        if rows.len() >= 2 {
            ui.weak("Также можно щёлкать прямо по областям на чертеже в 3D-виде.");
        }
    }
    changed
}
