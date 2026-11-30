//! Панели интерфейса: верхняя панель инструментов, дерево построения, свойства и диалоговые окна.

use super::{
    drag_value, eye_button, fmt_mm, mm, name_cell, palette_button, regions_ui, revolve_button, tool_button, App,
    Selection, ERROR_COLOR, PLANE_NAMES, SKETCH_COLOR,
};
use crate::model::{FeatureKind, Plane, TreeItem, MIN_SIZE};
use crate::render::RenderMode;
use crate::sketch::{apply_sketch_op, OpKind, OpParams};
use eframe::egui::{self, Align, Align2, Layout, Vec2};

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
        });
    }

    fn part_tools(&mut self, ui: &mut egui::Ui) {
        if tool_button(ui, &self.icons.new_file, "Новая деталь", false) {
            self.new_part();
        }
        if tool_button(ui, &self.icons.open_file, "Открыть деталь…", false) {
            self.open();
        }
        if tool_button(ui, &self.icons.save_file, "Сохранить в текущий файл (Ctrl+S)", false) {
            self.save();
        }
        if tool_button(ui, &self.icons.save_as, "Сохранить как… (Ctrl+Shift+S)", false) {
            self.save_as();
        }
        ui.menu_button("Файл", |ui| {
            if ui.button("Сохранить как…").clicked() {
                self.save_as();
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
            if ui
                .button("Журнал действий…")
                .on_hover_text("Запись ваших действий и их результатов: правки, ошибки, снимки окна, заметки")
                .clicked()
            {
                self.journal.window = true;
                ui.close();
            }
            ui.separator();
            if ui.button("Экспорт STL (для печати)…").clicked() {
                self.export(false);
                ui.close();
            }
            if ui.button("Экспорт STEP…").clicked() {
                self.export(true);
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
        if tool_button(ui, &self.icons.sketch, "Эскиз: новый эскиз на выбранной плоскости или плоской грани", false) {
            self.start_sketch();
        }
        let plane_on = self.plane_create.is_some();
        if ui
            .add(egui::Button::new("Плоскость").selected(plane_on))
            .on_hover_text("Вспомогательная плоскость: задайте 3 точки или 1 точку и прямую линию в 3D-виде")
            .clicked()
        {
            self.plane_create = if plane_on { None } else { Some(super::PlaneCreate::default()) };
            if self.plane_create.is_some() {
                self.status = "Выберите в 3D-виде 3 точки ИЛИ точку и прямую линию (ребро/отрезок)".into();
            } else {
                self.status.clear();
            }
        }
        if tool_button(ui, &self.icons.extrude_boss, "Бобышка-вытянуть: вытянуть эскиз в тело", false) {
            self.add_extrude(false);
        }
        if revolve_button(ui) {
            self.add_revolve();
        }
        if tool_button(ui, &self.icons.extrude_cut, "Вырез-вытянуть: вырезать эскизом из тела", false) {
            self.add_extrude(true);
        }
        if tool_button(ui, &self.icons.fillet, "Скругление выбранных рёбер", false) {
            self.add_edge_feature(false);
        }
        if tool_button(ui, &self.icons.chamfer, "Фаска на выбранных рёбрах", false) {
            self.add_edge_feature(true);
        }
        ui.separator();
        if palette_button(ui, self.show_palette) {
            self.show_palette = !self.show_palette;
        }
    }

    fn sketch_tools(&mut self, ui: &mut egui::Ui) {
        let icons = &self.icons;
        let Some(edit) = self.sketch.as_mut() else { return };
        let mut add_image = false;
        ui.strong("Эскиз");

        macro_rules! tool {
            ($tool:expr, $icon:ident, $tip:expr) => {
                if tool_button(ui, &icons.$icon, $tip, edit.tool == $tool) {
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
        tool!(super::sketch_ui::Tool::Line, line, "Линия: щелчками задавайте точки контура; щелчок по первой точке замыкает его");
        tool!(super::sketch_ui::Tool::Arc, arc, "Дуга по 3 точкам: щелчок — конец дуги, второй щелчок — точка на дуге");
        if ui
            .add(egui::Button::new("Дуга (R,α)").selected(edit.tool == super::sketch_ui::Tool::ArcCenter))
            .on_hover_text("Дуга окружности через задание центра, радиуса и углов начала и конца")
            .clicked()
        {
            edit.tool = super::sketch_ui::Tool::ArcCenter;
        }
        tool!(super::sketch_ui::Tool::Rect, rect, "Прямоугольник: протяжкой от угла до угла");
        tool!(super::sketch_ui::Tool::Circle, circle, "Окружность: протяжкой от центра");
        if ui
            .add(egui::Button::new("Обрезать").selected(edit.tool == super::sketch_ui::Tool::Trim))
            .on_hover_text("Обрезка линий, дуг и окружностей до ближайшего пересечения (щёлкайте или проведите зажатой мышью)")
            .clicked()
        {
            edit.tool = super::sketch_ui::Tool::Trim;
            edit.stop_chain();
            edit.stop_arc_center();
        }
        tool!(
            super::sketch_ui::Tool::Dimension,
            dimension,
            "Размер: укажите элемент (или два), выберите способ измерения и нажмите Enter.\n\
             Щелчок по отрезку, дуге или окружности — длина, радиус или диаметр.\n\
             Щелчок по двум элементам (точки, отрезки, центр окружности, начало координат) — расстояние \
             или угол и взаимосвязи: параллельность, перпендикулярность, коллинеарность, совпадение.\n\
             Поставленные размеры и сцепления удерживаются решателем."
        );
        if ui
            .add(egui::Button::new("Области").selected(edit.tool == super::sketch_ui::Tool::Regions))
            .on_hover_text("Выбрать замкнутые ограниченные области прямо на чертеже для бобышки или выреза")
            .clicked()
        {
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
        op!(OpKind::CornerFillet, corner_fillet, "Скругление углов контура");
        op!(OpKind::CornerChamfer, corner_chamfer, "Фаска на углах контура");
        op!(OpKind::PatternGrid, pattern_grid, "Массив копий сеткой");
        op!(OpKind::PatternCircle, pattern_circle, "Массив копий по кругу");
        if tool_button(ui, &icons.delete, "Удалить выбранную фигуру (Del)", false) {
            if let Some(i) = edit.selected.take() {
                if let Some(sketch) = self.part.sketch_mut(edit.id) {
                    sketch.remove_shape(i);
                }
                edit.dim_first = None;
                edit.op = None;
                self.dim_edit = None;
            }
        }
        ui.separator();
        add_image = ui.button("Картинка").on_hover_text(
            "Вставить картинку-подложку: по ней удобно обводить контуры. Размер и положение — в свойствах эскиза.",
        ).clicked() || add_image;
        let import_svg = ui
            .button("SVG")
            .on_hover_text(
                "Импорт контуров из SVG-файла в этот эскиз (путь, прямоугольник, окружность, линия, многоугольник).\n\
                 Размеры берутся в миллиметрах, центр рисунка — в начале координат.\n\
                 Импортированное выбрано группой: тяните — сдвиг, угловые маркеры — масштаб.",
            )
            .clicked();
        ui.separator();
        ui.checkbox(&mut edit.construction_mode, "Для построения")
            .on_hover_text("Рисовать штриховые вспомогательные линии (не входят в тело)");
        ui.checkbox(&mut self.snap, "Привязка к сетке");
        ui.checkbox(&mut self.snap_objects, "Привязка к объектам")
            .on_hover_text("К точкам и линиям этого и более ранних эскизов, к рёбрам и вершинам тела");
        ui.add(drag_value(&mut self.grid_step).speed(0.1).range(0.1..=100.0).suffix(" мм"))
            .on_hover_text("Шаг сетки");
        if add_image {
            self.add_image();
        }
        if import_svg {
            self.import_svg();
        }
    }

    /// Импорт контуров из SVG в редактируемый эскиз; импортированное выбирается группой.
    fn import_svg(&mut self) {
        let Some(id) = self.sketch.as_ref().map(|e| e.id) else { return };
        let Some(path) = rfd::FileDialog::new().add_filter("SVG", &["svg"]).pick_file() else { return };
        let shapes = std::fs::read_to_string(&path).map_err(|e| format!("Не удалось прочитать файл: {e}")).and_then(|t| crate::svg::parse(&t));
        match shapes {
            Ok(shapes) => {
                let Some(sketch) = self.part.sketch_mut(id) else { return };
                let first = sketch.shapes.len();
                let count = shapes.len();
                sketch.shapes.extend(shapes);
                if let Some(edit) = self.sketch.as_mut() {
                    edit.multi = (first..first + count).collect();
                    edit.selected = None;
                    edit.tool = super::sketch_ui::Tool::Select;
                }
                self.status = format!("Импортировано контуров: {count}. Тяните — сдвиг, угловые маркеры — масштаб");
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
        let tip = if self.cam.perspective { "Перспектива включена" } else { "Перспектива выключена" };
        ui.menu_button("Перспектива", |ui| {
            ui.checkbox(&mut self.cam.perspective, "Включить перспективу").on_hover_text(tip);
            ui.add_enabled_ui(self.cam.perspective, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Угол обзора");
                    ui.add(egui::Slider::new(&mut self.cam.fov, 10.0..=100.0).suffix("°"));
                });
            });
            ui.weak("Чем больше угол, тем сильнее перспектива.\nВ эскизе вид всегда параллельный.");
        });
        if tool_button(ui, &self.icons.solid_view, "Тело с рёбрами", self.render_mode == RenderMode::Solid) {
            self.render_mode = RenderMode::Solid;
        }
        if tool_button(ui, &self.icons.wireframe, "Каркас: только рёбра", self.render_mode == RenderMode::Wireframe) {
            self.render_mode = RenderMode::Wireframe;
        }
        ui.menu_button("Отрисовка", |ui| {
            for mode in RenderMode::ALL {
                if ui.selectable_label(self.render_mode == mode, mode.name()).clicked() {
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
            .map_or("новая деталь".into(), |n| n.to_string_lossy().into_owned());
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

    /// Окно параметров операции над выбранной фигурой эскиза.
    pub(super) fn sketch_op_window(&mut self, ctx: &egui::Context) {
        let Some(edit) = self.sketch.as_mut() else { return };
        let Some(kind) = edit.op else { return };
        let id = edit.id;
        let Some(index) = edit.selected else {
            edit.op = None;
            return;
        };
        let corner_total = self.part.sketch(id).and_then(|s| s.shapes.get(index)).map_or(0, |s| s.points().len());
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
                            ui.add(drag_value(&mut p.angle).speed(1.0).max_decimals(1).suffix("°"));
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
                        egui::ComboBox::from_label("Ось").selected_text(names[p.mirror_axis.min(3)]).show_ui(
                            ui,
                            |ui| {
                                for (i, name) in names.iter().enumerate() {
                                    ui.selectable_value(&mut p.mirror_axis, i, *name);
                                }
                            },
                        );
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
                            ui.label(if kind == OpKind::CornerFillet { "Радиус" } else { "Размер фаски" });
                            ui.add(mm(&mut p.size).range(MIN_SIZE..=1.0e4));
                        });
                        ui.label(format!("Отмечено вершин: {}", edit.corners.len()));
                        ui.horizontal(|ui| {
                            if ui.small_button("Все").on_hover_text("Отметить все вершины фигуры").clicked() {
                                edit.corners = (0..corner_total).collect();
                            }
                            if ui.small_button("Снять").clicked() {
                                edit.corners.clear();
                            }
                        });
                        ui.weak("Щёлкните по вершинам фигуры на виде — обработаются только отмеченные.");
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
                            ui.add(drag_value(&mut p.sweep).speed(1.0).range(1.0..=360.0).suffix("°"));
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
                if ui.selectable_label(self.selection == Selection::Plane(i), *name).clicked() {
                    self.selection = Selection::Plane(i);
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.weak("Элементы");
                let any = !self.checked.is_empty();
                let group = ui
                    .add_enabled(any, egui::Button::new("В группу").small())
                    .on_hover_text("Собрать отмеченные галочками элементы в группу");
                let ungroup = ui
                    .add_enabled(any, egui::Button::new("Из группы").small())
                    .on_hover_text("Вынуть отмеченные элементы из групп");
                if group.clicked() {
                    self.part.add_group(&self.checked);
                    self.checked.clear();
                } else if ungroup.clicked() {
                    self.part.ungroup(&self.checked);
                    self.checked.clear();
                }
            });
            if self.part.features.is_empty() {
                ui.weak("(пусто)");
            }
            let (mut delete, mut disband, mut open_sketch, mut toggle_plane_vis, mut sketch_on_plane) =
                (None, None, None, None, None);
            for (target, nested) in self.part.tree_rows() {
                ui.horizontal(|ui| {
                    if nested {
                        ui.add_space(14.0);
                    }
                    match target {
                        TreeItem::Group(id) => {
                            let Some(g) = self.part.groups.iter_mut().find(|g| g.id == id) else { return };
                            let (sign, tip) = if g.collapsed { ("+", "Развернуть группу") } else { ("−", "Свернуть группу") };
                            if ui.add(egui::Button::new(sign).small().min_size(Vec2::splat(18.0))).on_hover_text(tip).clicked() {
                                g.collapsed = !g.collapsed;
                            }
                            let name = format!("{} ({})", g.name, g.members.len());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("×").on_hover_text("Расформировать группу (элементы остаются)").clicked() {
                                    disband = Some(id);
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let editing_name = self.rename.as_ref().is_some_and(|r| r.target == target);
                                    let shown = if editing_name { g.name.as_str() } else { name.as_str() };
                                    let hint = Some("Правая кнопка — переименовать".to_string());
                                    let (_, _, renamed, _) =
                                        name_cell(ui, &mut self.rename, target, shown, None, false, hint, true);
                                    // Правка только что открылась — править нужно само имя, без счётчика.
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
                            let color = match (&f.error, &f.kind) {
                                (Some(_), _) => Some(ERROR_COLOR),
                                (None, FeatureKind::Plane(dp)) if dp.visible => Some(egui::Color32::from_rgb(130, 220, 210)),
                                (None, FeatureKind::Plane(_)) => Some(egui::Color32::from_gray(135)),
                                (None, FeatureKind::Sketch(_)) => Some(SKETCH_COLOR),
                                _ => None,
                            };
                            let is_sketch = matches!(f.kind, FeatureKind::Sketch(_));
                            let is_plane = plane_visible.is_some();
                            let hint = if is_sketch {
                                "Двойной щелчок — открыть эскиз · правая кнопка — переименовать"
                            } else if is_plane {
                                "Вспомогательная плоскость · правая кнопка — меню (показать/скрыть, эскиз, переименовать)"
                            } else {
                                "Правая кнопка — переименовать"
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
                                    if let (Some(vis), Some(resp)) = (plane_visible, label_resp) {
                                        resp.context_menu(|ui| {
                                            let vis_label = if vis { "Скрыть плоскость" } else { "Показать плоскость" };
                                            if ui.button(vis_label).clicked() {
                                                toggle_plane_vis = Some(id);
                                                ui.close();
                                            }
                                            if ui.button("Создать эскиз на плоскости").clicked() {
                                                sketch_on_plane = Some(id);
                                                ui.close();
                                            }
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
                if ui.button("Создать эскиз").clicked() {
                    self.start_sketch();
                }
            }
            Selection::Face(i) => {
                if self.mesh.faces.get(i).is_some_and(|f| f.planar) {
                    ui.label("Плоская грань");
                    if ui.button("Создать эскиз на грани").clicked() {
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
                let fillet = ui.button("Скругление").clicked();
                let chamfer = ui.button("Фаска").clicked();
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
                let fillet = ui.button("Скругление").clicked();
                let chamfer = ui.button("Фаска").clicked();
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
        // Области эскиза для вытягивания: (индекс элементарной области, подпись, включена).
        let regions: Option<(u64, Vec<crate::sketch::SketchRegion>, Vec<(usize, String, bool)>)> =
            match self.part.feature(id).map(|f| &f.kind) {
                Some(
                    FeatureKind::Boss { sketch, .. }
                    | FeatureKind::Revolve { sketch, .. }
                    | FeatureKind::Cut { sketch, .. },
                ) => {
                    self.part.sketch(*sketch).map(|sk| {
                        let regs = sk.extract_regions();
                        let active = sk.active_region_indices(id, &regs);
                        let rows = regs
                            .iter()
                            .enumerate()
                            .map(|(k, r)| {
                                (k, format!("{}. Область ({} мм²)", k + 1, fmt_mm(r.area)), active.contains(&k))
                            })
                            .collect();
                        (*sketch, regs, rows)
                    })
                }
                _ => None,
            };
        let revolve_axes: Vec<(crate::model::RevolveAxis, String)> = match self.part.feature(id).map(|f| &f.kind) {
            Some(FeatureKind::Revolve { sketch, .. }) => {
                let mut opts = vec![
                    (crate::model::RevolveAxis::SketchY, "Ось Y эскиза".to_string()),
                    (crate::model::RevolveAxis::SketchX, "Ось X эскиза".to_string()),
                ];
                if let Some(sk) = self.part.sketch(*sketch) {
                    for (si, sh) in sk.shapes.iter().enumerate() {
                        let mut seg = 0;
                        while let Some((a, b, bulge)) = sh.segment(seg) {
                            if bulge == 0.0 && (b - a).length() > MIN_SIZE {
                                let label = if sh.segment_construction(seg) {
                                    format!("Фигура {}, сегмент {} (осевая)", si + 1, seg + 1)
                                } else {
                                    format!("Фигура {}, сегмент {}", si + 1, seg + 1)
                                };
                                opts.push((crate::model::RevolveAxis::Segment(si, seg), label));
                            }
                            seg += 1;
                        }
                    }
                }
                opts
            }
            _ => vec![],
        };
        let (mut region_toggle, mut region_reset, mut region_hover) = (None, false, None);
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
        ui.separator();

        let depth_row = |ui: &mut egui::Ui, depth: &mut f64, enabled: bool| {
            ui.horizontal(|ui| {
                ui.label("Глубина");
                ui.add_enabled(
                    enabled,
                    drag_value(depth).speed(0.25).range(MIN_SIZE..=1.0e4).max_decimals(1).suffix(" мм"),
                )
                .changed()
            })
            .inner
        };
        match &mut feature.kind {
            FeatureKind::Plane(dp) => {
                let how = match &dp.def {
                    crate::model::PlaneDef::ThreePoints(_) => "Задана по 3 точкам",
                    crate::model::PlaneDef::PointAndLine { .. } => "Задана по точке и линии",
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
                if ui.button("Создать эскиз на плоскости").clicked() {
                    start_sketch_here = true;
                }
            }
            FeatureKind::Sketch(sketch) => {
                if editing != Some(id) && ui.button("Редактировать эскиз").clicked() {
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
                    let name = std::path::Path::new(&img.path).file_name().map(|n| n.to_string_lossy().into_owned());
                    ui.weak(name.unwrap_or_default()).on_hover_text(&img.path);
                    egui::Grid::new("sketch_image").num_columns(2).show(ui, |ui| {
                        let row = |ui: &mut egui::Ui, label: &str, v: &mut f64, min: f64| {
                            ui.label(label);
                            let drag = drag_value(v).speed(0.5).range(min..=1.0e5).max_decimals(1).suffix(" мм");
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
            FeatureKind::Boss { depth, flip, .. } => {
                changed |= depth_row(ui, depth, true);
                changed |= ui.checkbox(flip, "Обратное направление").changed();
                if let Some((_, _, rows)) = &regions {
                    regions_ui(ui, rows, &mut region_toggle, &mut region_reset, &mut region_hover);
                    if rows.len() >= 2 {
                        ui.weak("Также можно щёлкать прямо по областям на чертеже в 3D-виде.");
                    }
                }
            }
            FeatureKind::Revolve { angle, axis, flip, .. } => {
                ui.horizontal(|ui| {
                    ui.label("Угол");
                    changed |= ui
                        .add(drag_value(angle).speed(1.0).range(1.0..=360.0).max_decimals(1).suffix("°"))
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
                egui::ComboBox::from_label("Ось")
                    .selected_text(cur_label)
                    .show_ui(ui, |ui| {
                        for (opt_axis, label) in &revolve_axes {
                            if ui.selectable_value(axis, *opt_axis, label).changed() {
                                changed = true;
                            }
                        }
                    });
                changed |= ui.checkbox(flip, "Обратное направление").changed();
                ui.weak("Осевую удобно нарисовать штриховой линией («Для построения») или выбрать сторону контура.");
                if let Some((_, _, rows)) = &regions {
                    regions_ui(ui, rows, &mut region_toggle, &mut region_reset, &mut region_hover);
                }
            }
            FeatureKind::Cut { depth, through_all, flip, .. } => {
                changed |= ui.checkbox(through_all, "Насквозь").changed();
                changed |= depth_row(ui, depth, !*through_all);
                changed |= ui.checkbox(flip, "Обратное направление").changed();
                if let Some((_, _, rows)) = &regions {
                    regions_ui(ui, rows, &mut region_toggle, &mut region_reset, &mut region_hover);
                    if rows.len() >= 2 {
                        ui.weak("Также можно щёлкать прямо по областям на чертеже в 3D-виде.");
                    }
                }
            }
            FeatureKind::Fillet { edges, radius: size } | FeatureKind::Chamfer { edges, distance: size } => {
                ui.horizontal(|ui| {
                    ui.label("Размер");
                    let drag =
                        drag_value(size).speed(0.1).range(MIN_SIZE..=1.0e3).max_decimals(1).suffix(" мм");
                    changed |= ui.add(drag).changed();
                });
                ui.weak(format!("Рёбер: {}", edges.len()));
            }
        }
        if changed {
            match &feature.kind {
                FeatureKind::Boss { depth, .. } | FeatureKind::Cut { depth, .. } => self.last_depth = *depth,
                FeatureKind::Fillet { radius, .. } => self.last_fillet = *radius,
                FeatureKind::Chamfer { distance, .. } => self.last_chamfer = *distance,
                FeatureKind::Revolve { .. } | FeatureKind::Sketch(_) | FeatureKind::Plane(_) => {}
            }
        }
        if editing.is_none() {
            ui.separator();
            delete = ui.button("Удалить элемент").clicked();
        }
        self.region_hover = region_hover;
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
            }
            if region_toggle.is_some() || region_reset {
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
