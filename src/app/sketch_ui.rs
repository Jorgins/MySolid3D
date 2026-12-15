//! Интерфейс 2D-редактора эскиза в 3D-окне и панель параметров фигур.

use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use glam::{DVec2, DVec3};

use crate::camera::Camera;
use crate::model::{
    bulge_through, segment_points, Dim, DimMode, DimRef, PathPoint, Pick, Plane, Relation, Sketch,
    SketchShape, MIN_SIZE,
};
use crate::sketch::{arc_center, arc_radius, cubic_points, OpKind, SnapKind, SnapTargets};

use super::{
    drag_value, draw_shape, fmt_mm, paint_region_fill, parse_number, sketch_ref_exists, App,
    ERROR_COLOR, SELECT_COLOR, SKETCH_COLOR,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Select,
    Line,
    Bezier,
    Arc,
    ArcCenter,
    Rect,
    Circle,
    Trim,
    Dimension,
    Regions,
}

#[derive(Clone, Copy)]
pub(super) enum ImageDrag {
    Move(DVec2),
    Scale(DVec2),
}

/// Перетаскивание одной вершины при выбранной «точке-якоре» (один маркер уже поставлен).
#[derive(Clone, Copy)]
pub(super) enum VertexDrag {
    /// Тянем за сам якорь — двигается вся фигура.
    Shape { si: usize, last: DVec2 },
    /// Тянем за другую вершину фигуры — якорь на месте, фигура растягивается.
    Resize { si: usize, pi: usize, anchor: DVec2 },
}

#[derive(Clone, Copy)]
pub(super) enum GroupDrag {
    Move(DVec2),
    Scale { anchor: DVec2, last: f64 },
}

#[derive(Clone, Copy)]
pub(super) struct LineChain {
    pub(super) tip: DVec2,
    pub(super) tip_pick: Option<Pick>,
    pub(super) origin: DVec2,
    pub(super) origin_pick: Option<Pick>,
}

pub(super) struct SketchEdit {
    pub(super) id: u64,
    pub(super) tool: Tool,
    pub(super) selected: Option<usize>,
    /// Индекс открытого контура, к которому пристраиваются новые сегменты (`Tool::Arc` / `Tool::Bezier`).
    pub(super) chain: Option<usize>,
    /// Текущая цепочка независимых отрезков для `Tool::Line`.
    pub(super) line_chain: Option<LineChain>,
    /// Индексы отрезков, добавленных в текущей цепочке `Tool::Line` (по порядку).
    pub(super) line_segments: Vec<usize>,
    /// Конец текущей дуги (третий щелчок задаёт её выпуклость).
    pub(super) arc_end: Option<DVec2>,
    /// Привязка конца дуги (сохраняется на втором щелчке для `Tool::Arc`).
    pub(super) arc_end_pick: Option<Pick>,
    /// Привязка начальной точки дуги (сохраняется на втором щелчке для `Tool::ArcCenter`).
    pub(super) arc_start_pick: Option<Pick>,
    /// Параметры интерактивного/числового построения дуги по центру, радиусу и углам.
    pub(super) arc_center_pt: Option<DVec2>,
    pub(super) arc_center_radius: Option<f64>,
    pub(super) arc_start_deg: Option<f64>,
    pub(super) arc_cx: f64,
    pub(super) arc_cy: f64,
    pub(super) arc_r: f64,
    pub(super) arc_a0: f64,
    pub(super) arc_a1: f64,
    pub(super) arc_ccw: bool,
    /// Накопленный угол дуги от начальной точки `(предыдущий_угол, знаковый_охват_град)` — позволяет вести дугу в обе стороны.
    pub(super) arc_sweep: Option<(f64, f64)>,
    pub(super) drag_start: Option<DVec2>,
    pub(super) move_last: Option<DVec2>,
    /// Первый выбранный элемент при постановке размера.
    pub(super) dim_first: Option<DimRef>,
    /// Размер, который пользователь прямо сейчас «ведёт» курсором, выбирая место размерной линии.
    pub(super) placing: Option<Dim>,
    /// Подписи размеров текущего кадра (для щелчка и перетаскивания мышью).
    pub(super) labels: Vec<(Rect, usize)>,
    /// Индекс перетаскиваемого в данный момент размера.
    pub(super) dragging_dim: Option<usize>,
    /// Перетаскиваемая точка контура: (индекс фигуры, индекс точки).
    pub(super) drag_vertex: Option<(usize, usize)>,
    /// Цель привязки под перетаскиваемой точкой (сцепляется при отпускании).
    pub(super) drag_vertex_snap: Option<Pick>,
    /// Вытягиваемые касательные векторы Безье при рисовании: (фигура, точка, замыкание_на_0).
    pub(super) bezier_drag: Option<(usize, usize, bool)>,
    /// Перетаскиваемая ручка вектора Безье в режиме выбора: (фигура, точка, это_out).
    pub(super) drag_handle: Option<(usize, usize, bool)>,
    /// Перетаскиваемый сегмент контура: (индекс фигуры, индекс сегмента, последняя точка).
    pub(super) drag_segment: Option<(usize, usize, DVec2)>,
    /// Перетаскиваемая дуга (меняется прогиб и радиус, концы держатся за привязки): (фигура, сегмент).
    pub(super) drag_arc: Option<(usize, usize)>,
    pub(super) handle_menu: Option<(usize, usize, bool)>,
    pub(super) line_menu: Option<(usize, usize)>,
    pub(super) point_menu: Option<DimRef>,
    pub(super) image_sel: bool,
    pub(super) image_drag: Option<ImageDrag>,
    /// Групповое выделение (Ctrl+A или Shift+щелчок): двигаются и масштабируются все вместе.
    pub(super) multi: Vec<usize>,
    pub(super) group_drag: Option<GroupDrag>,
    /// Выбранные вершины (1 — перенос/растяжка/замочек; 2 — наложить связь).
    pub(super) points_sel: Vec<Pick>,
    /// Выбранные линии/дуги/окружности (Ctrl+щелчок) для связей «Равенство», «Касательность» и др.
    pub(super) elem_sel: Vec<DimRef>,
    pub(super) vertex_drag: Option<VertexDrag>,
    /// Включён ли режим создания линий построения (штриховых).
    pub(super) construction_mode: bool,
    /// Ограниченные области, предвыбранные на чертеже для бобышки или выреза.
    pub(super) pre_regions: Vec<DVec2>,
    /// Открытая операция правки эскиза (окно поверх 3D-вида).
    pub(super) op: Option<OpKind>,
    pub(super) params: crate::sketch::OpParams,
    /// Отмеченные вершины для скругления/фаски выбранных углов.
    pub(super) corners: Vec<usize>,
}

impl SketchEdit {
    pub(super) fn new(id: u64) -> Self {
        Self {
            id,
            tool: Tool::Line,
            selected: None,
            chain: None,
            line_chain: None,
            line_segments: Vec::new(),
            arc_end: None,
            arc_end_pick: None,
            arc_start_pick: None,
            arc_center_pt: None,
            arc_center_radius: None,
            arc_start_deg: None,
            arc_cx: 0.0,
            arc_cy: 0.0,
            arc_r: 15.0,
            arc_a0: 0.0,
            arc_a1: 90.0,
            arc_ccw: true,
            arc_sweep: None,
            drag_start: None,
            move_last: None,
            dim_first: None,
            placing: None,
            labels: Vec::new(),
            dragging_dim: None,
            drag_vertex: None,
            drag_vertex_snap: None,
            bezier_drag: None,
            drag_handle: None,
            drag_segment: None,
            drag_arc: None,
            handle_menu: None,
            line_menu: None,
            point_menu: None,
            image_sel: false,
            image_drag: None,
            multi: Vec::new(),
            group_drag: None,
            points_sel: Vec::new(),
            elem_sel: Vec::new(),
            vertex_drag: None,
            construction_mode: false,
            pre_regions: Vec::new(),
            op: None,
            params: crate::sketch::OpParams::default(),
            corners: Vec::new(),
        }
    }

    pub(super) fn stop_chain(&mut self) {
        self.chain = None;
        self.line_chain = None;
        self.line_segments.clear();
        self.drag_vertex_snap = None;
        self.arc_end = None;
        self.arc_end_pick = None;
        self.bezier_drag = None;
    }

    pub(super) fn stop_arc_center(&mut self) {
        self.arc_center_pt = None;
        self.arc_center_radius = None;
        self.arc_start_deg = None;
        self.arc_start_pick = None;
        self.arc_sweep = None;
    }

    /// Отслеживает направление движения курсора от начального угла дуги по обе стороны.
    pub(super) fn update_arc_sweep(&mut self, a1: f64) {
        let Some((prev, sweep)) = self.arc_sweep else {
            return;
        };
        let step = (a1 - prev + 180.0).rem_euclid(360.0) - 180.0;
        let mut next = sweep + step;
        if next > 360.0 {
            next -= 360.0;
        } else if next < -360.0 {
            next += 360.0;
        }
        self.arc_sweep = Some((a1, next));
        if next.abs() > 1e-4 {
            self.arc_ccw = next >= 0.0;
        }
    }
}

pub(super) struct DimLabel {
    pub(super) rect: Rect,
    pub(super) dim: Dim,
    pub(super) index: usize,
}

pub(super) struct DimEdit {
    pub(super) dim: Dim,
    pub(super) stored: Option<usize>,
    pub(super) text: String,
    pub(super) pos: Pos2,
    pub(super) focus: bool,
    pub(super) place: Option<DVec2>,
}

/// Как в SolidWorks: пока курсор находится в вертикальной/горизонтальной полосе между двумя точками —
/// ставится прямой размер, иначе — смещение по одной из осей.
fn placing_mode(from: DVec2, to: DVec2, cursor: DVec2) -> DimMode {
    let min = from.min(to);
    let max = from.max(to);
    let in_x = cursor.x >= min.x && cursor.x <= max.x;
    let in_y = cursor.y >= min.y && cursor.y <= max.y;
    match (in_x, in_y) {
        (true, false) => DimMode::Horizontal,
        (false, true) => DimMode::Vertical,
        _ => DimMode::Aligned,
    }
}

/// Рисует компактный золотистый значок закрытого замочка в точке экрана `at`.
fn draw_lock_icon(painter: &Painter, at: Pos2) {
    let gold = Color32::from_rgb(255, 200, 60);
    let dark = Color32::from_rgb(35, 28, 12);
    let body = Rect::from_min_size(at + Vec2::new(-4.5, -1.5), Vec2::new(9.0, 7.0));
    painter.circle_stroke(at + Vec2::new(0.0, -2.5), 3.0, Stroke::new(1.5, gold));
    painter.rect_filled(body, 1.5, gold);
    painter.circle_filled(body.center(), 1.2, dark);
}

/// Значок взаимосвязи в маленькой плашке у элемента.
fn draw_rel_badge(painter: &Painter, at: Pos2, label: &str, color: Color32) {
    let r = Rect::from_center_size(at, Vec2::new(14.0, 14.0));
    painter.rect_filled(r, 3.0, Color32::from_rgba_unmultiplied(24, 34, 44, 220));
    painter.rect_stroke(r, 3.0, Stroke::new(1.0, color), egui::StrokeKind::Middle);
    painter.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(10.0),
        color,
    );
}

/// Чёткая вертикальная или горизонтальная полоска-обозначение рядом с выровненной линией.
fn draw_axis_badge(painter: &Painter, at: Pos2, horizontal: bool, color: Color32) {
    let r = Rect::from_center_size(at, Vec2::new(14.0, 14.0));
    painter.rect_filled(r, 3.0, Color32::from_rgba_unmultiplied(24, 34, 44, 220));
    painter.rect_stroke(r, 3.0, Stroke::new(1.0, color), egui::StrokeKind::Middle);
    let c = r.center();
    let half = if horizontal {
        Vec2::new(4.5, 0.0)
    } else {
        Vec2::new(0.0, 4.5)
    };
    painter.line_segment([c - half, c + half], Stroke::new(2.2, color));
}

/// Значок активной привязки под курсором и краткая подпись её типа.
fn draw_snap_marker(painter: &Painter, c: Pos2, kind: SnapKind) {
    let color = Color32::from_rgb(255, 210, 60);
    let stroke = Stroke::new(1.8, color);
    match kind {
        SnapKind::Vertex => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(10.0)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        SnapKind::Midpoint => {
            let r = 6.0;
            let diamond = vec![
                c + Vec2::new(0.0, -r),
                c + Vec2::new(r, 0.0),
                c + Vec2::new(0.0, r),
                c + Vec2::new(-r, 0.0),
            ];
            painter.add(egui::Shape::closed_line(diamond, stroke));
        }
        SnapKind::Center => {
            painter.circle_stroke(c, 5.5, stroke);
            painter.circle_filled(c, 2.0, color);
        }
        SnapKind::Quadrant => {
            let r = 6.0;
            let diamond = vec![
                c + Vec2::new(0.0, -r),
                c + Vec2::new(r, 0.0),
                c + Vec2::new(0.0, r),
                c + Vec2::new(-r, 0.0),
            ];
            painter.add(egui::Shape::closed_line(diamond, stroke));
            painter.circle_filled(c, 1.8, color);
        }
        SnapKind::OnLine => {
            let r = 4.5;
            painter.line_segment([c - Vec2::new(r, r), c + Vec2::new(r, r)], stroke);
            painter.line_segment([c + Vec2::new(-r, r), c + Vec2::new(r, -r)], stroke);
        }
        SnapKind::OnCircle => {
            painter.circle_stroke(c, 5.0, stroke);
        }
    }
    painter.text(
        c + Vec2::new(10.0, -10.0),
        Align2::LEFT_BOTTOM,
        kind.label(),
        FontId::proportional(11.0),
        color,
    );
}

/// Все незаблокированные точки фигуры `si` для передачи решателю при её перетаскивании.
pub(super) fn unlocked_shape_points(sketch: &Sketch, si: usize) -> Vec<(usize, usize)> {
    let Some(shape) = sketch.shapes.get(si) else {
        return vec![];
    };
    (0..shape.points().len())
        .filter(|&pi| !sketch.is_point_locked(si, pi))
        .map(|pi| (si, pi))
        .collect()
}

fn shape_has_any_lock(sketch: &Sketch, si: usize) -> bool {
    let Some(shape) = sketch.shapes.get(si) else {
        return false;
    };
    (0..shape.points().len()).any(|pi| sketch.is_point_locked(si, pi))
        || matches!(shape, SketchShape::Circle { .. } if sketch.is_locked(DimRef::Circle(si)))
}

const HANDLE_COLINEAR_COLOR: Color32 = Color32::from_rgb(255, 210, 80);
const HANDLE_ANGLE_COLOR: Color32 = Color32::from_rgb(75, 220, 175);

/// Проверяет попадание курсора в конец касательного вектора Безье.
fn hit_handle(
    sketch: &Sketch,
    p: DVec2,
    selected: Option<usize>,
    all: bool,
    tol: f64,
) -> Option<(usize, usize, bool)> {
    let mut best: Option<(f64, usize, usize, bool)> = None;
    for (si, shape) in sketch.shapes.iter().enumerate() {
        if !all && selected != Some(si) {
            continue;
        }
        let SketchShape::Path { points, .. } = shape else {
            continue;
        };
        for (pi, pt) in points.iter().enumerate() {
            for (is_out, vec, pos) in [
                (true, pt.out_vec, pt.out_handle()),
                (false, pt.in_vec, pt.in_handle()),
            ] {
                if vec == [0.0, 0.0] {
                    continue;
                }
                let d = (pos - p).length();
                if d < tol && best.is_none_or(|(bd, ..)| d < bd) {
                    best = Some((d, si, pi, is_out));
                }
            }
        }
    }
    best.map(|(_, si, pi, is_out)| (si, pi, is_out))
}

/// Устанавливает вектор Безье `out_vec`/`in_vec` и при коллинеарности поворачивает противоположный.
fn set_bezier_handle(
    pt: &mut PathPoint,
    is_out: bool,
    v: DVec2,
    break_smooth: bool,
    sync_len: bool,
) {
    let cur = [v.x, v.y];
    if is_out {
        pt.out_vec = cur;
    } else {
        pt.in_vec = cur;
    }
    if break_smooth {
        pt.smooth_vec = false;
        return;
    }
    if !pt.smooth_vec {
        return;
    }
    let dir = v.try_normalize();
    let opp = if is_out {
        &mut pt.in_vec
    } else {
        &mut pt.out_vec
    };
    let opp_v = DVec2::from(*opp);
    if sync_len {
        *opp = [-v.x, -v.y];
    } else if let Some(u) = dir {
        let len = opp_v.length();
        if len > 1e-9 {
            let aligned = -u * len;
            *opp = [aligned.x, aligned.y];
        }
    }
}

/// Выравнивает оба касательных вектора вершины по одной прямой (коллинеарно).
fn align_handles_collinear(pt: &mut PathPoint, prefer_out: Option<bool>) {
    pt.smooth_vec = true;
    let inv = DVec2::from(pt.in_vec);
    let outv = DVec2::from(pt.out_vec);
    let in_len = inv.length();
    let out_len = outv.length();
    let dir = match prefer_out {
        Some(true) if out_len > 1e-9 => outv / out_len,
        Some(false) if in_len > 1e-9 => -inv / in_len,
        _ => {
            if out_len > 1e-9 && in_len > 1e-9 {
                (outv - inv).try_normalize().unwrap_or(outv / out_len)
            } else if out_len > 1e-9 {
                outv / out_len
            } else if in_len > 1e-9 {
                -inv / in_len
            } else {
                DVec2::X
            }
        }
    };
    let l_out = if out_len > 1e-9 {
        out_len
    } else {
        in_len.max(8.0)
    };
    let l_in = if in_len > 1e-9 {
        in_len
    } else {
        out_len.max(8.0)
    };
    let new_out = dir * l_out;
    let new_in = -dir * l_in;
    pt.out_vec = [new_out.x, new_out.y];
    pt.in_vec = [new_in.x, new_in.y];
}

/// Задаёт вершине контура начальные касательные векторы Безье (коллинеарные или под углом).
fn add_vertex_handles(points: &mut [PathPoint], pi: usize, closed: bool, smooth: bool) {
    let n = points.len();
    if n < 2 || pi >= n {
        return;
    }
    let has_prev = closed || pi > 0;
    let has_next = closed || pi + 1 < n;
    let prev = (pi + n - 1) % n;
    let next = (pi + 1) % n;
    let p = points[pi].pos();
    let d_in = if has_prev {
        (p - points[prev].pos()) / 3.0
    } else {
        DVec2::ZERO
    };
    let d_out = if has_next {
        (points[next].pos() - p) / 3.0
    } else {
        DVec2::ZERO
    };
    if smooth {
        let dir = (d_in + d_out)
            .try_normalize()
            .or_else(|| d_out.try_normalize())
            .or_else(|| d_in.try_normalize())
            .unwrap_or(DVec2::X);
        if has_prev {
            let v = -dir * d_in.length().max(6.0);
            points[pi].in_vec = [v.x, v.y];
            points[prev].bulge = 0.0;
        } else {
            points[pi].in_vec = [0.0, 0.0];
        }
        if has_next {
            let v = dir * d_out.length().max(6.0);
            points[pi].out_vec = [v.x, v.y];
            points[pi].bulge = 0.0;
        } else {
            points[pi].out_vec = [0.0, 0.0];
        }
        points[pi].smooth_vec = true;
    } else {
        if has_prev {
            let n_in = d_in
                .try_normalize()
                .map(|u| -u * d_in.length().max(6.0))
                .unwrap_or(DVec2::new(-8.0, 0.0));
            // Небольшой излом по нормали, чтобы сразу была видна кривизна под углом.
            let perp = DVec2::new(-n_in.y, n_in.x) * 0.35;
            let v = n_in + perp;
            points[pi].in_vec = [v.x, v.y];
            points[prev].bulge = 0.0;
        }
        if has_next {
            let n_out = d_out
                .try_normalize()
                .map(|u| u * d_out.length().max(6.0))
                .unwrap_or(DVec2::new(8.0, 0.0));
            let perp = DVec2::new(-n_out.y, n_out.x) * 0.35;
            let v = n_out + perp;
            points[pi].out_vec = [v.x, v.y];
            points[pi].bulge = 0.0;
        }
        points[pi].smooth_vec = false;
    }
}

/// Переводит фигуру (прямоугольник, дугу или окружность) в линии построения (штриховые).
fn make_shape_construction(shape: &mut SketchShape) {
    if let SketchShape::Circle { cx, cy, r } = *shape {
        *shape = SketchShape::Path {
            points: vec![
                PathPoint {
                    id: 0,
                    x: cx + r,
                    y: cy,
                    bulge: 1.0,
                    construction: true,
                    ..Default::default()
                },
                PathPoint {
                    id: 0,
                    x: cx - r,
                    y: cy,
                    bulge: 1.0,
                    construction: true,
                    ..Default::default()
                },
            ],
            closed: true,
        };
        return;
    }
    shape.make_path();
    if let SketchShape::Path { points, .. } = shape {
        for pt in points {
            pt.construction = true;
        }
    }
}

impl App {
    pub(super) fn sketch_mode(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        painter: &Painter,
        rect: Rect,
        edit: &mut SketchEdit,
    ) -> bool {
        self.part.refresh_ext(edit.id, &self.mesh);
        let Some(plane) = self.part.sketch(edit.id).map(|s| s.plane) else {
            return true;
        };
        let img_info = self.part.sketch(edit.id).and_then(|s| s.image.clone());
        let image_aspect = img_info.as_ref().and_then(|img| {
            self.image_texture(ui.ctx(), &img.path)
                .map(|(_, a)| a as f64)
        });
        if let Some(img) = &img_info {
            self.draw_image(painter, rect, img, &plane);
        }
        self.draw_grid(painter, rect, &plane);
        let section = self.plane_section(plane);
        let cam = self.cam.clone();
        let mesh = self.mesh.clone();
        let snap_targets = self.snap_targets(edit.id, &plane);
        let SnapTargets {
            points: extra_points,
            ext_points,
            ext_lines: ext_seg_lines,
            lines: ext_lines,
            circles: ext_circles,
            body_points,
            body_lines,
        } = &snap_targets;
        let hidden = |p: DVec3| {
            let dir = cam.dir_to_eye(rect, p);
            mesh.pick_hit(p + dir * 0.05, dir).is_some()
        };
        let fixed_points: Vec<DVec2> = extra_points
            .iter()
            .copied()
            .filter(|p| p.length() > 1e-6)
            .chain(
                section
                    .vertices
                    .iter()
                    .copied()
                    .filter(|p| p.length() > 1e-6),
            )
            .chain(
                section
                    .midpoints
                    .iter()
                    .copied()
                    .filter(|p| p.length() > 1e-6),
            )
            .chain(
                body_points
                    .iter()
                    .filter(|(_, p3)| !hidden(*p3))
                    .map(|(q, _)| *q),
            )
            .collect();
        // Когда плоскость эскиза рассекает деталь — показываем лёгкую штриховку и контур среза.
        if !section.hatch_lines.is_empty() || !section.edges.is_empty() {
            let hatch_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(145, 205, 255, 70));
            for &(a, b) in &section.hatch_lines {
                let sa = cam.project(rect, plane.to_world(a));
                let sb = cam.project(rect, plane.to_world(b));
                painter.line_segment([sa, sb], hatch_stroke);
            }
            let edge_stroke = Stroke::new(1.7, Color32::from_rgba_unmultiplied(145, 215, 255, 210));
            for &(a, b) in &section.edges {
                let sa = cam.project(rect, plane.to_world(a));
                let sb = cam.project(rect, plane.to_world(b));
                painter.line_segment([sa, sb], edge_stroke);
            }
        }
        let step = self.effective_grid_step(rect);
        let snap = self.snap;
        let ctrl_no_snap = ui.input(|i| i.modifiers.ctrl);
        let snap_objects = self.snap_objects && !ctrl_no_snap;
        let Some(sketch) = self.part.sketch_mut(edit.id) else {
            return true;
        };
        sketch.sync_dim_targets();

        let px = 1.0 / cam.scale;
        let pointer = ui.ctx().pointer_latest_pos().filter(|p| rect.contains(*p));
        let press = ui
            .input(|i| i.pointer.press_origin())
            .filter(|p| rect.contains(*p));
        let raw_at = |p: Pos2| cam.screen_to_plane(rect, p, &plane);

        // Поиск ближайшей объектной точки для привязки + её идентификатор `Pick` для авто-совпадения.
        let mut own_points: Vec<(DVec2, SnapKind, Option<Pick>, Option<usize>)> = Vec::new();
        let mut own_circles: Vec<(DVec2, f64)> = Vec::new();
        let mut own_seg_lines: Vec<(DVec2, DVec2, DimRef)> = Vec::new();
        let mut own_lines: Vec<(Vec<DVec2>, usize)> = Vec::new();
        for (si, s) in sketch.shapes.iter().enumerate() {
            for (pi, pt) in s.points().into_iter().enumerate() {
                let (kind, pick) = match s {
                    SketchShape::Circle { .. } if pi == 0 => {
                        (SnapKind::Center, Pick::Ref(DimRef::Circle(si)))
                    }
                    _ => (SnapKind::Vertex, Pick::Ref(DimRef::Point(si, pi))),
                };
                own_points.push((pt, kind, Some(pick), Some(si)));
            }
            if let SketchShape::Circle { cx, cy, r } = *s {
                let c = DVec2::new(cx, cy);
                own_circles.push((c, r));
                for q in [
                    c + DVec2::new(r, 0.0),
                    c - DVec2::new(r, 0.0),
                    c + DVec2::new(0.0, r),
                    c - DVec2::new(0.0, r),
                ] {
                    own_points.push((q, SnapKind::Quadrant, None, Some(si)));
                }
            }
            let mut k = 0;
            while let Some((a, b, bulge)) = s.segment(k) {
                if bulge.abs() <= 1e-9 {
                    own_seg_lines.push((a, b, DimRef::Segment(si, k)));
                } else {
                    let mut pts = vec![a];
                    segment_points(a, b, bulge, &mut pts);
                    own_lines.push((pts, si));
                }
                if let Some(mid) = sketch.pick_pos(Pick::Mid(si, k)) {
                    own_points.push((mid, SnapKind::Midpoint, Some(Pick::Mid(si, k)), Some(si)));
                }
                if bulge.abs() > 1e-9 && (b - a).length() > 1e-9 {
                    own_points.push((arc_center(a, b, bulge), SnapKind::Center, None, Some(si)));
                }
                k += 1;
            }
        }
        own_points.push((
            DVec2::ZERO,
            SnapKind::Vertex,
            Some(Pick::Ref(DimRef::Origin)),
            None,
        ));
        let shape_meta: Vec<(bool, usize)> = sketch
            .shapes
            .iter()
            .map(|s| (matches!(s, SketchShape::Circle { .. }), s.points().len()))
            .collect();
        let coincident_pairs: Vec<(DimRef, DimRef)> = sketch
            .relations
            .iter()
            .filter(|rel| rel.kind == Relation::Coincident && !rel.a_mid && !rel.b_mid)
            .map(|rel| (rel.a, rel.b))
            .collect();

        let closest_on_seg = |a: DVec2, b: DVec2, p: DVec2| -> Option<(DVec2, f64)> {
            let d = b - a;
            let len2 = d.length_squared();
            if len2 < 1e-18 {
                return None;
            }
            let t = ((p - a).dot(d) / len2).clamp(0.0, 1.0);
            let q = a + d * t;
            Some((q, (q - p).length()))
        };

        #[derive(Clone, Copy)]
        enum SnapExclude {
            None,
            Point(usize, usize),
            Segment(usize, usize),
            Shape(usize),
        }

        let nearest_snap_ex = |raw: DVec2,
                               exclude: SnapExclude|
         -> Option<(DVec2, Option<Pick>, SnapKind)> {
            if !snap_objects {
                return None;
            }
            let same_or_coincident = |self_ref: DimRef, r: DimRef| -> bool {
                r == self_ref
                    || coincident_pairs
                        .iter()
                        .any(|&(a, b)| (a == self_ref && b == r) || (b == self_ref && a == r))
            };
            let is_excluded = |pk: Option<Pick>, owner: Option<usize>| -> bool {
                match exclude {
                    SnapExclude::None => false,
                    SnapExclude::Shape(es) => owner == Some(es),
                    SnapExclude::Point(es, ep) => {
                        let (is_circ, n) = shape_meta.get(es).copied().unwrap_or((false, 0));
                        match pk {
                            Some(Pick::Ref(r)) => {
                                let self_ref = if is_circ && ep == 0 {
                                    DimRef::Circle(es)
                                } else {
                                    DimRef::Point(es, ep)
                                };
                                same_or_coincident(self_ref, r)
                            }
                            Some(Pick::Mid(ms, mseg)) if ms == es => {
                                mseg == ep || (n > 0 && (mseg + 1) % n == ep)
                            }
                            _ => false,
                        }
                    }
                    SnapExclude::Segment(es, eseg) => {
                        let (_, n) = shape_meta.get(es).copied().unwrap_or((false, 0));
                        let end = if n > 0 { (eseg + 1) % n } else { 0 };
                        match pk {
                            Some(Pick::Mid(ms, mseg)) => ms == es && mseg == eseg,
                            Some(Pick::Ref(r)) => {
                                same_or_coincident(DimRef::Point(es, eseg), r)
                                    || same_or_coincident(DimRef::Point(es, end), r)
                            }
                            _ => false,
                        }
                    }
                }
            };
            let pt_r = 14.0 * px;
            let pt_hit = own_points
                .iter()
                .copied()
                .filter(|&(_, _, pk, owner)| !is_excluded(pk, owner))
                .map(|(q, kind, pk, _)| (q, kind, pk))
                .chain(
                    ext_points
                        .iter()
                        .map(|&(q, kind, ext_ref)| (q, kind, Some(Pick::Ref(ext_ref)))),
                )
                .chain(
                    section
                        .vertices
                        .iter()
                        .map(|&q| (q, SnapKind::Vertex, Some(Pick::Fixed(q)))),
                )
                .chain(
                    section
                        .midpoints
                        .iter()
                        .map(|&q| (q, SnapKind::Midpoint, Some(Pick::Fixed(q)))),
                )
                .chain(
                    body_points
                        .iter()
                        .filter(|(_, p3)| !hidden(*p3))
                        .map(|(q, _)| (*q, SnapKind::Vertex, Some(Pick::Fixed(*q)))),
                )
                .map(|(q, kind, pk)| ((q, pk, kind), (q - raw).length()))
                .filter(|(_, d)| *d < pt_r)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(item, _)| item);
            if pt_hit.is_some() {
                return pt_hit;
            }
            // Если характерной точки рядом нет — привязываемся к ближайшей точке на окружности или линии
            // (своей, другого закрытого эскиза или видимого ребра тела).
            let curve_r = 10.0 * px;
            let mut best: Option<(f64, DVec2, Option<Pick>, SnapKind)> = None;
            let mut consider = |dist: f64, pt: DVec2, pk: Option<Pick>, kind: SnapKind| {
                if dist < curve_r && best.is_none_or(|(bd, _, _, _)| dist < bd) {
                    best = Some((dist, pt, pk, kind));
                }
            };
            for &(c, r) in ext_circles.iter().chain(own_circles.iter()) {
                if r > 1e-6 {
                    let v = raw - c;
                    let len = v.length();
                    let q = if len > 1e-9 {
                        c + v / len * r
                    } else {
                        c + DVec2::X * r
                    };
                    consider((len - r).abs(), q, None, SnapKind::OnCircle);
                }
            }
            for &(a, b, seg_ref) in ext_seg_lines.iter().chain(own_seg_lines.iter()) {
                let skip_seg = match exclude {
                    SnapExclude::None => false,
                    SnapExclude::Point(es, _) | SnapExclude::Shape(es) => {
                        matches!(seg_ref, DimRef::Segment(ss, _) if ss == es)
                    }
                    SnapExclude::Segment(es, eseg) => {
                        matches!(seg_ref, DimRef::Segment(ss, sseg) if ss == es && sseg == eseg)
                    }
                };
                if skip_seg {
                    continue;
                }
                if let Some((q, d)) = closest_on_seg(a, b, raw) {
                    consider(d, q, Some(Pick::Ref(seg_ref)), SnapKind::OnLine);
                }
            }
            for poly in ext_lines {
                for w in poly.windows(2) {
                    if let Some((q, d)) = closest_on_seg(w[0], w[1], raw) {
                        consider(d, q, None, SnapKind::OnLine);
                    }
                }
            }
            for (poly, si) in &own_lines {
                if matches!(exclude, SnapExclude::Shape(es) | SnapExclude::Point(es, _) if *si == es)
                {
                    continue;
                }
                for w in poly.windows(2) {
                    if let Some((q, d)) = closest_on_seg(w[0], w[1], raw) {
                        consider(d, q, None, SnapKind::OnLine);
                    }
                }
            }
            for &(a, b) in &section.edges {
                if let Some((q, d)) = closest_on_seg(a, b, raw) {
                    consider(d, q, None, SnapKind::OnLine);
                }
            }
            for poly in body_lines {
                for w in poly.windows(2) {
                    if !hidden((w[0].1 + w[1].1) * 0.5) {
                        if let Some((q, d)) = closest_on_seg(w[0].0, w[1].0, raw) {
                            consider(d, q, None, SnapKind::OnLine);
                        }
                    }
                }
            }
            best.map(|(_, q, pk, kind)| (q, pk, kind))
        };
        let snap_pt_ex = |raw: DVec2, exclude: SnapExclude| {
            if let Some((q, _, _)) = nearest_snap_ex(raw, exclude) {
                return q;
            }
            if snap {
                (raw / step).round() * step
            } else {
                raw
            }
        };
        let snap_pt = |raw: DVec2| snap_pt_ex(raw, SnapExclude::None);
        let pick_at_exact = |pt: DVec2, exclude: Option<(usize, usize)>| -> Option<Pick> {
            if !snap_objects {
                return None;
            }
            own_points
                .iter()
                .copied()
                .map(|(q, kind, pk, _)| (q, kind, pk))
                .filter(|(_, _, pk)| match (exclude, pk) {
                    (Some((es, ep)), Some(Pick::Ref(DimRef::Point(s, p)))) => {
                        !(*s == es && *p == ep)
                    }
                    _ => true,
                })
                .chain(
                    ext_points
                        .iter()
                        .map(|&(q, kind, ext_ref)| (q, kind, Some(Pick::Ref(ext_ref)))),
                )
                .find(|(q, _, pk)| pk.is_some() && (*q - pt).length() < 1e-4)
                .and_then(|(_, _, pk)| pk)
        };
        let snap_with_pick_ex =
            |raw: DVec2, exclude: Option<(usize, usize)>| -> (DVec2, Option<Pick>) {
                let ex = exclude.map_or(SnapExclude::None, |(es, ep)| SnapExclude::Point(es, ep));
                if let Some((q, pk, _)) = nearest_snap_ex(raw, ex) {
                    return (q, pk);
                }
                let pt = if snap {
                    (raw / step).round() * step
                } else {
                    raw
                };
                let pk = pick_at_exact(pt, exclude);
                (pt, pk)
            };
        let snap_with_pick = |raw: DVec2| snap_with_pick_ex(raw, None);

        let primary = egui::PointerButton::Primary;
        let no_focus = ui.memory(|m| m.focused().is_none());

        let finish_chain = |edit: &mut SketchEdit| {
            edit.stop_chain();
        };
        if no_focus && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.dim_edit.is_some() {
                self.dim_edit = None;
            } else if edit.placing.is_some() || edit.dim_first.is_some() {
                edit.placing = None;
                edit.dim_first = None;
                self.status.clear();
            } else if edit.arc_center_pt.is_some() {
                edit.stop_arc_center();
                self.status.clear();
            } else if edit.chain.is_some() || edit.line_chain.is_some() {
                finish_chain(edit);
            } else {
                self.exit_sketch();
                return true;
            }
        }
        if no_focus
            && ui.input(|i| i.key_pressed(egui::Key::Backspace))
            && edit.line_chain.is_some()
        {
            pop_last_line_segment(sketch, edit);
        }

        // Перетаскивание подписи размера за саму подпись — в любом инструменте.
        if resp.drag_started_by(primary) {
            if let Some(p) = press {
                edit.dragging_dim = edit
                    .labels
                    .iter()
                    .find(|(r, _)| r.expand(4.0).contains(p))
                    .map(|&(_, i)| i);
            }
        }
        if let Some(i) = edit.dragging_dim {
            if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                edit.dragging_dim = None;
            } else if let (Some(cur), Some(&dim)) = (pointer.and_then(raw_at), sketch.dims.get(i)) {
                sketch.set_dim_place(dim, cur);
            }
        }
        let dragging_label = edit.dragging_dim.is_some();

        let clicked = resp.clicked_by(primary) && !dragging_label;
        let mut preview: Option<SketchShape> = None;
        let mut chain_preview: Option<Vec<DVec2>> = None;
        let mut custom_readout: Option<String> = None;

        // Удаление незавершённых пустых контуров (одна точка без отрезков).
        if edit.chain.is_none() {
            let empty_at = sketch
                .shapes
                .iter()
                .position(|s| matches!(s, SketchShape::Path { points, .. } if points.len() < 2));
            if let Some(i) = empty_at {
                sketch.remove_shape(i);
                if edit.selected == Some(i) {
                    edit.selected = None;
                }
            }
        }
        if no_focus && ui.input(|i| i.key_pressed(egui::Key::Delete)) && !edit.multi.is_empty() {
            let mut group = std::mem::take(&mut edit.multi);
            group.sort_unstable_by(|a, b| b.cmp(a));
            group.dedup();
            for i in group {
                sketch.remove_shape(i);
            }
            edit.selected = None;
            edit.dim_first = None;
            self.dim_edit = None;
        } else if no_focus && ui.input(|i| i.key_pressed(egui::Key::Delete)) {
            if edit.line_chain.is_some() {
                if edit.line_segments.is_empty() {
                    edit.stop_chain();
                    edit.selected = None;
                } else {
                    pop_last_line_segment(sketch, edit);
                    edit.stop_chain();
                    edit.selected = None;
                }
                self.dim_edit = None;
                edit.dim_first = None;
            } else {
                edit.stop_chain();
                if let Some(i) = edit.selected.take().filter(|&i| i < sketch.shapes.len()) {
                    sketch.remove_shape(i);
                    self.dim_edit = None;
                    edit.dim_first = None;
                }
            }
        }

        // Инструмент «Выбор ограниченных областей»: рисуем и выбираем области прямо на чертеже.
        let mut extrude_from_sketch: Option<bool> = None;
        if edit.tool == Tool::Regions {
            let regs = sketch.extract_regions();
            edit.pre_regions
                .retain(|pt| regs.iter().any(|r| r.contains_point(*pt)));
            let cursor_2d = pointer.and_then(raw_at);
            let hovered = cursor_2d.and_then(|p| regs.iter().position(|r| r.contains_point(p)));
            if clicked {
                if let Some(hi) = hovered {
                    if let Some(at) = edit
                        .pre_regions
                        .iter()
                        .position(|&pt| regs[hi].contains_point(pt))
                    {
                        edit.pre_regions.remove(at);
                    } else {
                        edit.pre_regions.push(regs[hi].anchor);
                    }
                }
            }
            for (ri, r) in regs.iter().enumerate() {
                let selected = edit.pre_regions.iter().any(|&pt| r.contains_point(pt));
                let is_hov = hovered == Some(ri);
                if selected || is_hov {
                    let fill = if selected {
                        Color32::from_rgba_unmultiplied(255, 185, 70, 95)
                    } else {
                        Color32::from_rgba_unmultiplied(180, 220, 255, 60)
                    };
                    let stroke = if selected {
                        Stroke::new(2.5, SELECT_COLOR)
                    } else {
                        Stroke::new(1.5, Color32::WHITE)
                    };
                    let outer_s: Vec<Pos2> = r
                        .outer_poly
                        .iter()
                        .map(|q| cam.project(rect, plane.to_world(*q)))
                        .collect();
                    let holes_s: Vec<Vec<Pos2>> = r
                        .hole_polys
                        .iter()
                        .map(|hp| {
                            hp.iter()
                                .map(|q| cam.project(rect, plane.to_world(*q)))
                                .collect()
                        })
                        .collect();
                    paint_region_fill(painter, &outer_s, &holes_s, fill, stroke);
                }
            }
            egui::Area::new(egui::Id::unique("sketch_regions_bar"))
                .fixed_pos(rect.center_top() + Vec2::new(-160.0, 10.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(format!("Областей выбрано: {}", edit.pre_regions.len()));
                            if ui.button("Бобышка").on_hover_text("Вытянуть выбранные области").clicked() {
                                extrude_from_sketch = Some(false);
                            }
                            if ui.button("Вырез").on_hover_text("Вырезать выбранные области").clicked() {
                                extrude_from_sketch = Some(true);
                            }
                            if !edit.pre_regions.is_empty() && ui.small_button("Сброс").clicked() {
                                edit.pre_regions.clear();
                            }
                        });
                        if regs.is_empty() {
                            ui.weak("Замкнутых областей не найдено.");
                        } else {
                            ui.weak("Щёлкните по любой замкнутой области на чертеже (в т.ч. между пересечениями).");
                        }
                    });
                });
        }

        // Окно точного ввода для «Дуги по центру и углам».
        if edit.tool == Tool::ArcCenter {
            let mut build_arc = false;
            egui::Area::new(egui::Id::unique("arc_center_panel"))
                .fixed_pos(rect.left_top() + Vec2::new(10.0, 10.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.strong("Дуга: центр, радиус и углы");
                        egui::Grid::new("arc_center_grid")
                            .num_columns(4)
                            .show(ui, |ui| {
                                ui.label("Центр X");
                                ui.add(
                                    drag_value(&mut edit.arc_cx)
                                        .speed(0.25)
                                        .max_decimals(1)
                                        .suffix(" мм"),
                                );
                                ui.label("Y");
                                ui.add(
                                    drag_value(&mut edit.arc_cy)
                                        .speed(0.25)
                                        .max_decimals(1)
                                        .suffix(" мм"),
                                );
                                ui.end_row();
                                ui.label("Радиус");
                                ui.add(
                                    drag_value(&mut edit.arc_r)
                                        .speed(0.25)
                                        .range(MIN_SIZE..=1e5)
                                        .max_decimals(1)
                                        .suffix(" мм"),
                                );
                                let prev_ccw = edit.arc_ccw;
                                ui.checkbox(&mut edit.arc_ccw, "Против час.");
                                if edit.arc_ccw != prev_ccw {
                                    if let Some((prev, sweep)) = edit.arc_sweep {
                                        let swapped = if edit.arc_ccw {
                                            let m = sweep.rem_euclid(360.0);
                                            if m < 1e-3 {
                                                360.0
                                            } else {
                                                m
                                            }
                                        } else {
                                            let m = (-sweep).rem_euclid(360.0);
                                            -if m < 1e-3 { 360.0 } else { m }
                                        };
                                        edit.arc_sweep = Some((prev, swapped));
                                    }
                                }
                                ui.end_row();
                                ui.label("Угол нач.");
                                ui.add(
                                    drag_value(&mut edit.arc_a0)
                                        .speed(1.0)
                                        .max_decimals(1)
                                        .suffix("°"),
                                );
                                ui.label("кон.");
                                ui.add(
                                    drag_value(&mut edit.arc_a1)
                                        .speed(1.0)
                                        .max_decimals(1)
                                        .suffix("°"),
                                );
                                ui.end_row();
                            });
                        ui.horizontal(|ui| {
                            build_arc = ui.button("Построить").clicked();
                            if edit.arc_center_pt.is_some() && ui.button("Сброс клика").clicked()
                            {
                                edit.stop_arc_center();
                            }
                        });
                        ui.weak("Или 3 щелчка на чертеже: центр → начало → конец дуги.");
                    });
                });
            if build_arc {
                let c = DVec2::new(edit.arc_cx, edit.arc_cy);
                match SketchShape::arc_from_center(
                    c,
                    edit.arc_r,
                    edit.arc_a0,
                    edit.arc_a1,
                    edit.arc_ccw,
                ) {
                    Ok(mut shape) => {
                        if edit.construction_mode {
                            make_shape_construction(&mut shape);
                        }
                        sketch.shapes.push(shape);
                        edit.selected = Some(sketch.shapes.len() - 1);
                        edit.stop_arc_center();
                        self.status.clear();
                    }
                    Err(e) => self.status = e,
                }
            }
        }

        // Автоматическая привязка `Coincident` для только что поставленной точки (при рисовании).
        let auto_bind =
            |sketch: &mut Sketch, shape_idx: usize, pt_idx: usize, target: Option<Pick>| {
                bind_sketch_point(sketch, shape_idx, pt_idx, target);
            };

        // Пока тащат подпись размера, инструменты рисования не работают.
        match if dragging_label {
            Tool::Dimension
        } else {
            edit.tool
        } {
            Tool::Line => {
                let target_info = pointer.and_then(raw_at).map(|raw| {
                    if let Some(lc) = edit.line_chain.filter(|_| edit.line_segments.len() >= 2) {
                        if (lc.origin - raw).length() < 14.0 * px {
                            return (lc.origin, lc.origin_pick);
                        }
                    }
                    snap_with_pick(raw)
                });
                let target = target_info.map(|(p, _)| p);

                if let (true, Some((p, snap_pk))) = (clicked, target_info) {
                    push_line_segment(sketch, edit, p, snap_pk);
                }
                if resp.double_clicked()
                    || (no_focus && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    finish_chain(edit);
                }
                if let (Some(lc), Some(t)) = (edit.line_chain, target) {
                    chain_preview = Some(vec![lc.tip, t]);
                }
            }
            Tool::Arc => {
                let min_loop = 2;
                let ends = |sketch: &Sketch, chain: usize| match sketch.shapes.get(chain) {
                    Some(SketchShape::Path { points, .. }) if !points.is_empty() => Some((
                        points[0].pos(),
                        points[points.len() - 1].pos(),
                        points.len(),
                    )),
                    _ => None,
                };
                // Рядом с началом контура (или вершиной петли) курсор «прилипает» к нему для замыкания.
                let loop_snap = |sketch: &Sketch, raw: DVec2| -> Option<DVec2> {
                    let c = edit.chain?;
                    let SketchShape::Path { points, .. } = sketch.shapes.get(c)? else {
                        return None;
                    };
                    if points.len() < min_loop {
                        return None;
                    }
                    points[..=points.len() - min_loop]
                        .iter()
                        .map(|pt| (pt.pos(), (pt.pos() - raw).length()))
                        .filter(|(_, d)| *d < 14.0 * px)
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(p, _)| p)
                };
                let target_info =
                    pointer
                        .and_then(raw_at)
                        .map(|raw| match loop_snap(sketch, raw) {
                            Some(pt) => (pt, None),
                            None => snap_with_pick(raw),
                        });
                let target = target_info.map(|(p, _)| p);

                if let (true, Some((p, snap_pk))) = (clicked, target_info) {
                    match edit.chain.and_then(|c| ends(sketch, c).map(|e| (c, e))) {
                        None => {
                            sketch.shapes.push(SketchShape::Path {
                                points: vec![PathPoint {
                                    id: 0,
                                    x: p.x,
                                    y: p.y,
                                    bulge: 0.0,
                                    construction: edit.construction_mode,
                                    ..Default::default()
                                }],
                                closed: false,
                            });
                            let ci = sketch.shapes.len() - 1;
                            edit.chain = Some(ci);
                            edit.selected = edit.chain;
                            edit.arc_end = None;
                            edit.arc_end_pick = None;
                            auto_bind(sketch, ci, 0, snap_pk);
                        }
                        Some((c, (_first, last, _n))) => {
                            let close_at = |sketch: &Sketch, end: DVec2| -> Option<usize> {
                                let SketchShape::Path { points, .. } = sketch.shapes.get(c)? else {
                                    return None;
                                };
                                if points.len() < min_loop {
                                    return None;
                                }
                                (0..=points.len() - min_loop)
                                    .find(|&k| (end - points[k].pos()).length() < 1e-9)
                            };
                            if let Some(end) = edit.arc_end.take() {
                                let end_pick = edit.arc_end_pick.take();
                                let end_bulge = bulge_through(last, end, p);
                                match close_at(sketch, end) {
                                    Some(0) => {
                                        if let Some(SketchShape::Path { points, closed }) =
                                            sketch.shapes.get_mut(c)
                                        {
                                            let last_i = points.len() - 1;
                                            points[last_i].bulge = end_bulge;
                                            points[last_i].construction = edit.construction_mode;
                                            *closed = true;
                                        }
                                        edit.stop_chain();
                                    }
                                    Some(k) => {
                                        if let Some(new_idx) = sketch.split_closed_loop(
                                            c,
                                            k,
                                            end_bulge,
                                            edit.construction_mode,
                                        ) {
                                            edit.selected = Some(new_idx);
                                        }
                                    }
                                    None => {
                                        if let Some(SketchShape::Path { points, .. }) =
                                            sketch.shapes.get_mut(c)
                                        {
                                            let last_i = points.len() - 1;
                                            points[last_i].bulge = end_bulge;
                                            points[last_i].construction = edit.construction_mode;
                                            points.push(PathPoint {
                                                id: 0,
                                                x: end.x,
                                                y: end.y,
                                                bulge: 0.0,
                                                construction: edit.construction_mode,
                                                ..Default::default()
                                            });
                                            let pi = points.len() - 1;
                                            auto_bind(sketch, c, pi, end_pick);
                                        }
                                    }
                                }
                            } else if (p - last).length() > MIN_SIZE {
                                edit.arc_end = Some(p);
                                edit.arc_end_pick = snap_pk;
                            }
                        }
                    }
                }
                if resp.double_clicked()
                    || (no_focus && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    finish_chain(edit);
                }

                if let (Some((_, last, _)), Some(t)) =
                    (edit.chain.and_then(|c| ends(sketch, c)), target)
                {
                    let mut pts = vec![last];
                    match edit.arc_end {
                        Some(end) => {
                            segment_points(last, end, bulge_through(last, end, t), &mut pts)
                        }
                        None => pts.push(t),
                    }
                    chain_preview = Some(pts);
                }
            }
            Tool::Bezier => {
                // Полилиния с кривизной на касательных векторах Безье:
                // клик = острый угол, зажать и потянуть = коллинеарные векторы, Alt + потянуть = под углом.
                let min_loop = |points: &[PathPoint]| {
                    if points.iter().any(|q| q.has_handles()) {
                        2
                    } else {
                        3
                    }
                };
                let loop_snap =
                    |sketch: &Sketch, chain: Option<usize>, raw: DVec2| -> Option<DVec2> {
                        let c = chain?;
                        let SketchShape::Path { points, .. } = sketch.shapes.get(c)? else {
                            return None;
                        };
                        let ml = min_loop(points);
                        if points.len() < ml {
                            return None;
                        }
                        points[..=points.len() - ml]
                            .iter()
                            .map(|pt| (pt.pos(), (pt.pos() - raw).length()))
                            .filter(|(_, d)| *d < 14.0 * px)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(p, _)| p)
                    };
                let close_at = |sketch: &Sketch, c: usize, end: DVec2| -> Option<usize> {
                    let SketchShape::Path { points, .. } = sketch.shapes.get(c)? else {
                        return None;
                    };
                    let ml = min_loop(points);
                    if points.len() < ml {
                        return None;
                    }
                    (0..=points.len() - ml).find(|&k| (end - points[k].pos()).length() < 1e-9)
                };
                let press_pt = if resp.drag_started_by(primary) {
                    press
                        .and_then(raw_at)
                        .map(|raw| match loop_snap(sketch, edit.chain, raw) {
                            Some(pt) => (pt, None),
                            None => snap_with_pick(raw),
                        })
                } else {
                    None
                };
                let click_pt = if clicked
                    && edit.bezier_drag.is_none()
                    && !resp.dragged_by(primary)
                    && !resp.drag_stopped_by(primary)
                {
                    pointer
                        .and_then(raw_at)
                        .map(|raw| match loop_snap(sketch, edit.chain, raw) {
                            Some(pt) => (pt, None),
                            None => snap_with_pick(raw),
                        })
                } else {
                    None
                };

                if resp.drag_started_by(primary) {
                    edit.bezier_drag = None;
                }
                if let Some(((p, snap_pk), start_drag)) = press_pt
                    .map(|x| (x, true))
                    .or_else(|| click_pt.map(|x| (x, false)))
                {
                    match edit.chain {
                        None => {
                            sketch.shapes.push(SketchShape::Path {
                                points: vec![PathPoint {
                                    id: 0,
                                    x: p.x,
                                    y: p.y,
                                    bulge: 0.0,
                                    construction: edit.construction_mode,
                                    smooth_vec: start_drag,
                                    ..Default::default()
                                }],
                                closed: false,
                            });
                            let ci = sketch.shapes.len() - 1;
                            edit.chain = Some(ci);
                            edit.selected = Some(ci);
                            if start_drag {
                                edit.bezier_drag = Some((ci, 0, false));
                            }
                            auto_bind(sketch, ci, 0, snap_pk);
                        }
                        Some(c) => match close_at(sketch, c, p) {
                            Some(0) => {
                                if let Some(SketchShape::Path { closed, .. }) =
                                    sketch.shapes.get_mut(c)
                                {
                                    *closed = true;
                                }
                                if start_drag {
                                    edit.bezier_drag = Some((c, 0, true));
                                } else {
                                    edit.stop_chain();
                                }
                            }
                            Some(k) => {
                                if let Some(new_idx) =
                                    sketch.split_closed_loop(c, k, 0.0, edit.construction_mode)
                                {
                                    edit.selected = Some(new_idx);
                                }
                            }
                            None => {
                                let last = sketch
                                    .shapes
                                    .get(c)
                                    .and_then(|s| s.points().last().copied());
                                if last.is_some_and(|l| (p - l).length() > MIN_SIZE) {
                                    if let Some(SketchShape::Path { points, .. }) =
                                        sketch.shapes.get_mut(c)
                                    {
                                        points.push(PathPoint {
                                            id: 0,
                                            x: p.x,
                                            y: p.y,
                                            bulge: 0.0,
                                            construction: edit.construction_mode,
                                            smooth_vec: start_drag,
                                            ..Default::default()
                                        });
                                        let pi = points.len() - 1;
                                        if start_drag {
                                            edit.bezier_drag = Some((c, pi, false));
                                        }
                                        auto_bind(sketch, c, pi, snap_pk);
                                    }
                                }
                            }
                        },
                    }
                }

                if let Some((c, pi, closing)) = edit.bezier_drag {
                    let alt = ui.input(|i| i.modifiers.alt);
                    if let Some(cur) = pointer.and_then(raw_at).map(snap_pt) {
                        if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(c) {
                            if let Some(pt) = points.get_mut(pi) {
                                let v = cur - pt.pos();
                                if v.length() > 1e-6 {
                                    if alt {
                                        pt.smooth_vec = false;
                                        if closing {
                                            pt.in_vec = [-v.x, -v.y];
                                        } else {
                                            pt.out_vec = [v.x, v.y];
                                        }
                                    } else {
                                        pt.smooth_vec = true;
                                        pt.out_vec = [v.x, v.y];
                                        pt.in_vec = [-v.x, -v.y];
                                    }
                                    let ang = v.y.atan2(v.x).to_degrees();
                                    let kind = if pt.smooth_vec {
                                        "коллинеарно"
                                    } else {
                                        "под углом (Alt)"
                                    };
                                    custom_readout = Some(format!(
                                        "L{} · {}° ({kind})",
                                        fmt_mm(v.length()),
                                        fmt_mm(ang)
                                    ));
                                }
                            }
                        }
                    }
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.bezier_drag = None;
                        if closing {
                            edit.stop_chain();
                        }
                    }
                }

                if resp.double_clicked()
                    || (no_focus && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    finish_chain(edit);
                }

                if edit.bezier_drag.is_none() {
                    if let (Some(c), Some(raw)) = (edit.chain, pointer.and_then(raw_at)) {
                        let t = loop_snap(sketch, Some(c), raw).unwrap_or_else(|| snap_pt(raw));
                        if let Some(SketchShape::Path {
                            points,
                            closed: false,
                        }) = sketch.shapes.get(c)
                        {
                            if let Some(last) = points.last() {
                                let a = last.pos();
                                let c1 = last.out_handle();
                                let mut c2 = t;
                                if let Some(first) = points.first() {
                                    if points.len() >= min_loop(points)
                                        && (t - first.pos()).length() < 1e-9
                                    {
                                        c2 = first.in_handle();
                                    }
                                }
                                let mut pts = vec![a];
                                if (c1 - a).length() > 1e-9 || (c2 - t).length() > 1e-9 {
                                    cubic_points(a, c1, c2, t, 24, &mut pts);
                                } else {
                                    pts.push(t);
                                }
                                chain_preview = Some(pts);
                                if custom_readout.is_none() {
                                    custom_readout = Some(fmt_mm((t - a).length()));
                                }
                            }
                        }
                    }
                }
            }
            Tool::ArcCenter => {
                let target_info = pointer.and_then(raw_at).map(snap_with_pick);
                let target = target_info.map(|(p, _)| p);
                if let (Some(c), Some(p)) = (edit.arc_center_pt, target) {
                    if edit.arc_center_radius.is_some() && edit.arc_start_deg.is_some() {
                        let a1 = (p.y - c.y).atan2(p.x - c.x).to_degrees();
                        edit.update_arc_sweep(a1);
                    }
                }
                if let (true, Some((p, snap_pk))) = (clicked, target_info) {
                    if let Some(c) = edit.arc_center_pt {
                        if let (Some(r), Some(a0)) = (edit.arc_center_radius, edit.arc_start_deg) {
                            let a1 = (p.y - c.y).atan2(p.x - c.x).to_degrees();
                            edit.arc_a1 = a1;
                            let start_pick = edit.arc_start_pick.take();
                            if let Ok(mut shape) =
                                SketchShape::arc_from_center(c, r, a0, a1, edit.arc_ccw)
                            {
                                if edit.construction_mode {
                                    make_shape_construction(&mut shape);
                                }
                                sketch.shapes.push(shape);
                                let si = sketch.shapes.len() - 1;
                                edit.selected = Some(si);
                                auto_bind(sketch, si, 0, start_pick);
                                auto_bind(sketch, si, 1, snap_pk);
                            }
                            edit.stop_arc_center();
                        } else {
                            let r = (p - c).length();
                            if r >= MIN_SIZE {
                                let a0 = (p.y - c.y).atan2(p.x - c.x).to_degrees();
                                edit.arc_center_radius = Some(r);
                                edit.arc_start_deg = Some(a0);
                                edit.arc_start_pick = snap_pk;
                                edit.arc_sweep = Some((a0, 0.0));
                                edit.arc_r = r;
                                edit.arc_a0 = a0;
                            }
                        }
                    } else {
                        edit.arc_center_pt = Some(p);
                        edit.arc_cx = p.x;
                        edit.arc_cy = p.y;
                        edit.arc_center_radius = None;
                        edit.arc_start_deg = None;
                        edit.arc_start_pick = None;
                        edit.arc_sweep = None;
                    }
                }
                if let (Some(c), Some(p)) = (edit.arc_center_pt, target) {
                    let sc = cam.project(rect, plane.to_world(c));
                    painter.circle_filled(sc, 3.5, Color32::WHITE);
                    if let (Some(r), Some(a0)) = (edit.arc_center_radius, edit.arc_start_deg) {
                        let a1 = (p.y - c.y).atan2(p.x - c.x).to_degrees();
                        if let Ok(shape) = SketchShape::arc_from_center(c, r, a0, a1, edit.arc_ccw)
                        {
                            preview = Some(shape);
                        }
                        painter.line_segment(
                            [sc, cam.project(rect, plane.to_world(p))],
                            Stroke::new(1.0, Color32::from_gray(160)),
                        );
                    } else {
                        painter.line_segment(
                            [sc, cam.project(rect, plane.to_world(p))],
                            Stroke::new(1.0, Color32::WHITE),
                        );
                    }
                }
            }
            Tool::Select => {
                // Сначала проверяем касательные векторы Безье выбранной фигуры.
                if resp.drag_started_by(primary) {
                    edit.drag_handle = press
                        .and_then(raw_at)
                        .and_then(|p| hit_handle(sketch, p, edit.selected, false, 9.0 * px));
                }
                if let Some((si, pi, is_out)) = edit.drag_handle {
                    edit.selected = Some(si);
                    if sketch.is_point_locked(si, pi) {
                        self.status = "Вершина зафиксирована замочком".into();
                    } else if let Some(cur) = pointer.and_then(raw_at).map(snap_pt) {
                        let alt = ui.input(|i| i.modifiers.alt);
                        let sync_len = ui.input(|i| i.modifiers.shift);
                        if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                            if let Some(pt) = points.get_mut(pi) {
                                let v = cur - pt.pos();
                                set_bezier_handle(pt, is_out, v, alt, sync_len);
                                let ang = v.y.atan2(v.x).to_degrees();
                                let kind = if pt.smooth_vec {
                                    "коллинеарно"
                                } else {
                                    "под углом"
                                };
                                let txt =
                                    format!("L{} · {}° ({kind})", fmt_mm(v.length()), fmt_mm(ang));
                                self.status = txt.clone();
                                custom_readout = Some(txt);
                            }
                        }
                        sketch.solve_relations(&[(si, pi)]);
                    }
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.drag_handle = None;
                    }
                }
                // Одна вершина выбрана (якорь): за неё тянется вся фигура, а за другую вершину той же фигуры
                // меняется размер — якорь остаётся на месте (Shift — пропорционально).
                if resp.drag_started_by(primary) {
                    edit.vertex_drag = None;
                    if edit.drag_handle.is_none() {
                        if let ([Pick::Ref(DimRef::Point(s0, p0))], Some(p)) =
                            (&edit.points_sel[..], press.and_then(raw_at))
                        {
                            let (s0, p0) = (*s0, *p0);
                            if let Some(pts) = sketch.shapes.get(s0).map(|s| s.points()) {
                                let near = pts
                                    .iter()
                                    .enumerate()
                                    .map(|(i, q)| (i, (*q - p).length()))
                                    .filter(|(_, d)| *d < 8.0 * px)
                                    .min_by(|a, b| a.1.total_cmp(&b.1))
                                    .map(|(i, _)| i);
                                if let (Some(pi), Some(anchor)) = (near, pts.get(p0).copied()) {
                                    edit.vertex_drag = Some(if pi == p0 {
                                        VertexDrag::Shape {
                                            si: s0,
                                            last: anchor,
                                        }
                                    } else {
                                        VertexDrag::Resize { si: s0, pi, anchor }
                                    });
                                }
                            }
                        }
                    }
                }
                if let Some(vd) = edit.vertex_drag {
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.vertex_drag = None;
                    } else if let Some(raw_cur) = pointer.and_then(raw_at) {
                        let cur = match vd {
                            VertexDrag::Shape { si, .. } => {
                                snap_pt_ex(raw_cur, SnapExclude::Shape(si))
                            }
                            VertexDrag::Resize { si, pi, .. } => {
                                snap_pt_ex(raw_cur, SnapExclude::Point(si, pi))
                            }
                        };
                        match vd {
                            VertexDrag::Shape { si, last } => {
                                edit.selected = Some(si);
                                if shape_has_any_lock(sketch, si) {
                                    self.status = "Часть фигуры зафиксирована замочком".into();
                                } else if let Some(shape) = sketch.shapes.get_mut(si) {
                                    shape.translate(cur - last);
                                    edit.vertex_drag = Some(VertexDrag::Shape { si, last: cur });
                                    let pinned = unlocked_shape_points(sketch, si);
                                    sketch.solve_relations(&pinned);
                                }
                            }
                            VertexDrag::Resize { si, pi, anchor } => {
                                edit.selected = Some(si);
                                if sketch.is_point_locked(si, pi) {
                                    self.status = "Вершина зафиксирована замочком".into();
                                } else {
                                    let proportional = ui.input(|i| i.modifiers.shift);
                                    if let Some(shape) = sketch.shapes.get_mut(si) {
                                        if let Some(v) = shape.points().get(pi).copied() {
                                            let (old, new) = (v - anchor, cur - anchor);
                                            let ratio = |n: f64, o: f64| {
                                                if o.abs() > 1e-9 {
                                                    n / o
                                                } else {
                                                    1.0
                                                }
                                            };
                                            let (mut sx, mut sy) =
                                                (ratio(new.x, old.x), ratio(new.y, old.y));
                                            if proportional && old.length() > 1e-9 {
                                                sx = new.length() / old.length();
                                                sy = sx;
                                            }
                                            if sx.is_finite()
                                                && sy.is_finite()
                                                && sx.abs() > 0.01
                                                && sy.abs() > 0.01
                                            {
                                                shape.stretch(anchor, sx, sy);
                                            }
                                        }
                                    }
                                    sketch.solve_relations(&[(si, pi)]);
                                }
                            }
                        }
                    }
                }
                // Сначала пробуем схватить точку контура (или центр круга), иначе — фигуру целиком.
                if resp.drag_started_by(primary)
                    && edit.drag_handle.is_none()
                    && edit.vertex_drag.is_none()
                {
                    edit.drag_vertex_snap = None;
                    edit.drag_vertex = press.and_then(raw_at).and_then(|p| {
                        sketch
                            .shapes
                            .iter()
                            .enumerate()
                            .find_map(|(si, s)| match s {
                                SketchShape::Path { points, .. } => points
                                    .iter()
                                    .position(|q| (q.pos() - p).length() < 8.0 * px)
                                    .map(|pi| (si, pi)),
                                SketchShape::Circle { cx, cy, .. }
                                    if (DVec2::new(*cx, *cy) - p).length() < 8.0 * px =>
                                {
                                    Some((si, 0))
                                }
                                _ => None,
                            })
                    });
                }
                if let Some((si, pi)) = edit.drag_vertex {
                    edit.selected = Some(si);
                    if sketch.is_point_locked(si, pi) {
                        self.status = "Элемент зафиксирован замочком".into();
                    } else if let Some((cur, snap_pk)) = pointer
                        .and_then(raw_at)
                        .map(|raw| snap_with_pick_ex(raw, Some((si, pi))))
                    {
                        edit.drag_vertex_snap = snap_pk;
                        match sketch.shapes.get_mut(si) {
                            Some(SketchShape::Path { points, .. }) => {
                                if let Some(point) = points.get_mut(pi) {
                                    (point.x, point.y) = (cur.x, cur.y);
                                }
                            }
                            Some(SketchShape::Circle { cx, cy, .. }) if pi == 0 => {
                                (*cx, *cy) = (cur.x, cur.y);
                            }
                            _ => {}
                        }
                        sketch.solve_relations(&[(si, pi)]);
                    }
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        let snap_pk = edit.drag_vertex_snap.take();
                        if resp.drag_stopped_by(primary) && snap_pk.is_some() {
                            bind_sketch_point(sketch, si, pi, snap_pk);
                            sketch.solve_relations(&[]);
                        }
                        edit.drag_vertex = None;
                    }
                }
                let mut dragging_vertex = edit.drag_handle.is_some()
                    || edit.drag_vertex.is_some()
                    || edit.vertex_drag.is_some();
                let pick = |sketch: &Sketch, p: DVec2| {
                    sketch
                        .shapes
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (i, s.outline_distance(p)))
                        .filter(|(_, d)| *d < 8.0 * px)
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(i, _)| i)
                };
                // Картинка-подложка: щелчок выбирает её, перетаскивание сдвигает, угловые маркеры меняют размер.
                let image_box = sketch.image.as_ref().zip(image_aspect).map(|(i, a)| {
                    (
                        DVec2::new(i.x, i.y),
                        DVec2::new(i.x + i.width, i.y + i.width * a),
                    )
                });
                let on_image = |p: DVec2| {
                    image_box.is_some_and(|(lo, hi)| p.cmpge(lo).all() && p.cmple(hi).all())
                };
                let handle_hit = |p: DVec2, sel: bool| {
                    let (lo, hi) = image_box?;
                    if !sel {
                        return None;
                    }
                    let corners = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)];
                    corners
                        .iter()
                        .position(|c| (*c - p).length() < 10.0 * px)
                        .map(|i| corners[(i + 2) % 4])
                };
                if resp.drag_started_by(primary) && !dragging_vertex {
                    edit.image_drag = None;
                    if let Some(p) = press.and_then(raw_at) {
                        if let Some(anchor) = handle_hit(p, edit.image_sel) {
                            edit.image_drag = Some(ImageDrag::Scale(anchor));
                        } else if on_image(p) && pick(sketch, p).is_none() {
                            edit.image_sel = true;
                            edit.selected = None;
                            edit.image_drag = Some(ImageDrag::Move(p));
                        }
                    }
                } else if clicked {
                    let p = pointer.and_then(raw_at);
                    edit.image_sel = p.is_some_and(|p| {
                        pick(sketch, p).is_none()
                            && (on_image(p) || handle_hit(p, edit.image_sel).is_some())
                    });
                }
                if let Some(drag) = edit.image_drag {
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.image_drag = None;
                    } else if let (Some(cur), Some(img), Some(aspect)) = (
                        pointer.and_then(raw_at),
                        sketch.image.as_mut(),
                        image_aspect,
                    ) {
                        match drag {
                            ImageDrag::Move(last) => {
                                img.x += cur.x - last.x;
                                img.y += cur.y - last.y;
                                edit.image_drag = Some(ImageDrag::Move(cur));
                            }
                            ImageDrag::Scale(anchor) => {
                                let d = cur - anchor;
                                let width = ((d.x.abs() + d.y.abs() / aspect) / 2.0).max(MIN_SIZE);
                                img.width = width;
                                img.x = if d.x >= 0.0 {
                                    anchor.x
                                } else {
                                    anchor.x - width
                                };
                                img.y = if d.y >= 0.0 {
                                    anchor.y
                                } else {
                                    anchor.y - width * aspect
                                };
                            }
                        }
                    }
                }
                // Скругление или фаска угла: щелчок по вершине выбранной фигуры отмечает её (или снимает отметку).
                let corner_mode =
                    matches!(edit.op, Some(OpKind::CornerFillet | OpKind::CornerChamfer));
                let mut corner_click = false;
                if corner_mode && clicked && !dragging_vertex {
                    let hit = edit
                        .selected
                        .zip(pointer.and_then(raw_at))
                        .and_then(|(si, p)| {
                            sketch
                                .shapes
                                .get(si)?
                                .points()
                                .iter()
                                .position(|q| (*q - p).length() < 9.0 * px)
                        });
                    if let Some(vi) = hit {
                        match edit.corners.iter().position(|&c| c == vi) {
                            Some(at) => drop(edit.corners.remove(at)),
                            None => edit.corners.push(vi),
                        }
                        corner_click = true;
                    }
                }
                let clicked = clicked && !corner_click;
                // Щелчок по точке контура, центру круга или началу координат отмечает её (замок или связь),
                // а Ctrl+щелчок (или второй клик при одном выбранном элементе) выбирает линию/окружность.
                if clicked && !dragging_vertex {
                    let ctrl = ui.input(|i| i.modifiers.command);
                    let pos_raw = pointer.and_then(raw_at);
                    let pt_hit = (!ctrl).then_some(pos_raw).flatten().and_then(|p| {
                        sketch.pick_point(p, 8.0 * px).or_else(|| {
                            fixed_points
                                .iter()
                                .map(|q| ((*q - p).length(), *q))
                                .filter(|(d, _)| *d < 8.0 * px)
                                .min_by(|a, b| a.0.total_cmp(&b.0))
                                .map(|(_, q)| Pick::Fixed(q))
                        })
                    });
                    let elem_hit = pos_raw.and_then(|p| match sketch.pick_ref(p, 8.0 * px) {
                        Some(
                            r @ (DimRef::Segment(..)
                            | DimRef::Circle(_)
                            | DimRef::Ext(_, _, _, true)),
                        ) => Some(r),
                        _ => None,
                    });
                    if ctrl || (pt_hit.is_none() && edit.elem_sel.len() == 1 && elem_hit.is_some())
                    {
                        if let Some(r) = elem_hit {
                            edit.points_sel.clear();
                            if edit.elem_sel.contains(&r) {
                                edit.elem_sel.retain(|x| *x != r);
                            } else {
                                if edit.elem_sel.len() >= 2 {
                                    edit.elem_sel.clear();
                                }
                                edit.elem_sel.push(r);
                            }
                        } else {
                            edit.elem_sel.clear();
                        }
                    } else {
                        edit.elem_sel.clear();
                        match pt_hit {
                            Some(r) if edit.points_sel.contains(&r) => {
                                edit.points_sel.retain(|x| *x != r)
                            }
                            Some(r) => {
                                if edit.points_sel.len() >= 2 {
                                    edit.points_sel.clear();
                                }
                                edit.points_sel.push(r);
                            }
                            None => edit.points_sel.clear(),
                        }
                    }
                }
                // Группа фигур: рамка с угловыми маркерами; протяжка за любую фигуру группы двигает всю группу.
                edit.multi.retain(|&i| i < sketch.shapes.len());
                if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::A)) && no_focus {
                    edit.multi = (0..sketch.shapes.len()).collect();
                    edit.selected = None;
                }
                let group_box = (!edit.multi.is_empty()).then(|| {
                    edit.multi
                        .iter()
                        .flat_map(|&i| sketch.shapes[i].outline())
                        .fold(
                            (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)),
                            |(lo, hi), p| (lo.min(p), hi.max(p)),
                        )
                });
                let on_member = |sketch: &Sketch, multi: &[usize], p: DVec2| {
                    multi
                        .iter()
                        .any(|&i| sketch.shapes[i].outline_distance(p) < 8.0 * px)
                };
                let group_handle = |p: DVec2| {
                    let (lo, hi) = group_box?;
                    let corners = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)];
                    corners
                        .iter()
                        .position(|c| (*c - p).length() < 10.0 * px)
                        .map(|i| corners[(i + 2) % 4])
                };
                if group_box.is_some() && edit.image_drag.is_none() {
                    if resp.drag_started_by(primary) && !dragging_vertex {
                        edit.group_drag = None;
                        if let Some(p) = press.and_then(raw_at) {
                            if let Some(anchor) = group_handle(p) {
                                edit.group_drag = Some(GroupDrag::Scale {
                                    anchor,
                                    last: (p - anchor).length().max(1e-9),
                                });
                            } else if on_member(sketch, &edit.multi, p) {
                                edit.group_drag = Some(GroupDrag::Move(p));
                            }
                        }
                    } else if clicked {
                        let p = pointer.and_then(raw_at);
                        let shift = ui.input(|i| i.modifiers.shift);
                        if shift {
                            if let Some(i) = p.and_then(|p| pick(sketch, p)) {
                                match edit.multi.iter().position(|&m| m == i) {
                                    Some(at) => drop(edit.multi.remove(at)),
                                    None => edit.multi.push(i),
                                }
                            }
                        } else if p.is_some_and(|p| {
                            group_handle(p).is_none() && !on_member(sketch, &edit.multi, p)
                        }) {
                            edit.multi.clear();
                        }
                    }
                } else if clicked && ui.input(|i| i.modifiers.shift) {
                    if let Some(i) = pointer.and_then(raw_at).and_then(|p| pick(sketch, p)) {
                        edit.multi = edit
                            .selected
                            .into_iter()
                            .filter(|&s| s != i)
                            .chain([i])
                            .collect();
                    }
                }
                if let Some(drag) = edit.group_drag {
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.group_drag = None;
                    } else if let Some(cur) = pointer.and_then(raw_at) {
                        match drag {
                            GroupDrag::Move(last) => {
                                let mut g_pinned = Vec::new();
                                for &i in &edit.multi {
                                    if !shape_has_any_lock(sketch, i) {
                                        sketch.shapes[i].translate(cur - last);
                                        g_pinned.extend(unlocked_shape_points(sketch, i));
                                    }
                                }
                                sketch.solve_relations(&g_pinned);
                                edit.group_drag = Some(GroupDrag::Move(cur));
                            }
                            GroupDrag::Scale { anchor, last } => {
                                let now = (cur - anchor).length();
                                let factor = now / last;
                                if now > 1e-6
                                    && factor.is_finite()
                                    && (0.05..20.0).contains(&factor)
                                {
                                    let mut g_pinned = Vec::new();
                                    for &i in &edit.multi {
                                        if !shape_has_any_lock(sketch, i) {
                                            let _ = sketch.shapes[i].scale(anchor, factor);
                                            g_pinned.extend(unlocked_shape_points(sketch, i));
                                        }
                                    }
                                    sketch.solve_relations(&g_pinned);
                                    edit.group_drag = Some(GroupDrag::Scale { anchor, last: now });
                                }
                            }
                        }
                    }
                }
                // Пока тянут картинку или группу, отдельные фигуры не трогаем.
                dragging_vertex |= edit.image_drag.is_some() || edit.group_drag.is_some();
                if dragging_vertex {
                    edit.move_last = None;
                    edit.drag_segment = None;
                    edit.drag_arc = None;
                } else if resp.drag_started_by(primary) {
                    edit.drag_segment = None;
                    edit.drag_arc = None;
                    edit.move_last = None;
                    if let Some(p) = press.and_then(raw_at) {
                        let whole_shape = ui.input(|i| i.modifiers.command);
                        if !whole_shape {
                            if let Some((si, seg)) = sketch.nearest_arc(p, 9.0 * px) {
                                edit.selected = Some(si);
                                edit.drag_arc = Some((si, seg));
                            } else if let Some((si, seg)) = sketch.nearest_line(p, 8.0 * px) {
                                edit.selected = Some(si);
                                let anchor = if snap_objects {
                                    if let Some(mid) = sketch
                                        .pick_pos(Pick::Mid(si, seg))
                                        .filter(|m| (*m - p).length() < 14.0 * px)
                                    {
                                        mid
                                    } else if let Some((a, b, _)) =
                                        sketch.shapes.get(si).and_then(|s| s.segment(seg))
                                    {
                                        closest_on_seg(a, b, p)
                                            .map_or_else(|| snap_pt(p), |(q, _)| q)
                                    } else {
                                        snap_pt(p)
                                    }
                                } else {
                                    snap_pt(p)
                                };
                                edit.drag_segment = Some((si, seg, anchor));
                            }
                        }
                        if edit.drag_segment.is_none() && edit.drag_arc.is_none() {
                            edit.selected = pick(sketch, p);
                            edit.move_last = edit.selected.map(|si| {
                                if snap_objects {
                                    if let Some((q, _, _, _)) = own_points
                                        .iter()
                                        .copied()
                                        .filter(|&(_, _, _, owner)| owner == Some(si))
                                        .map(|item| (item, (item.0 - p).length()))
                                        .filter(|(_, d)| *d < 14.0 * px)
                                        .min_by(|a, b| a.1.total_cmp(&b.1))
                                        .map(|(item, _)| item)
                                    {
                                        return q;
                                    }
                                }
                                snap_pt(p)
                            });
                        }
                    }
                } else if clicked {
                    edit.selected = pointer.and_then(raw_at).and_then(|p| {
                        hit_handle(sketch, p, edit.selected, false, 9.0 * px)
                            .map(|(si, ..)| si)
                            .or_else(|| pick(sketch, p))
                    });
                }
                if let Some((si, seg)) = edit.drag_arc {
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.drag_arc = None;
                    } else if let Some(cur) = pointer.and_then(raw_at).map(snap_pt) {
                        if sketch.is_locked(DimRef::Segment(si, seg)) {
                            self.status = "Дуга зафиксирована замочком".into();
                        } else if let Some(seg_pts) =
                            sketch.shapes.get(si).and_then(|s| s.segment(seg))
                        {
                            let (a, b, _) = seg_pts;
                            let new_bulge = bulge_through(a, b, cur);
                            if new_bulge.abs() > 1e-6 && (b - a).length() > 1e-9 {
                                let mut edited: Option<(usize, f64)> = None;
                                if let Some(shape) = sketch.shapes.get_mut(si) {
                                    shape.make_path();
                                    if let SketchShape::Path { points, .. } = shape {
                                        let n = points.len();
                                        let next = (seg + 1) % n;
                                        if seg < n {
                                            points[seg].bulge = new_bulge;
                                            edited = Some((next, arc_radius(a, b, new_bulge)));
                                        }
                                    }
                                }
                                if let Some((next, new_r)) = edited {
                                    let size_dim = Dim::Size(DimRef::Segment(si, seg));
                                    if sketch.dims.contains(&size_dim)
                                        && !sketch.is_driven(&size_dim)
                                    {
                                        sketch.set_dim_target(size_dim, new_r);
                                    }
                                    let has_rel = |pi: usize| {
                                        let pr = DimRef::Point(si, pi);
                                        sketch.relations.iter().any(|r| r.a == pr || r.b == pr)
                                    };
                                    let mut pinned = Vec::new();
                                    if !has_rel(seg) {
                                        pinned.push((si, seg));
                                    }
                                    if !has_rel(next) {
                                        pinned.push((si, next));
                                    }
                                    sketch.solve_relations(&pinned);
                                    self.status = format!("R{new_r:.2}");
                                }
                            }
                        }
                    }
                }
                if let Some((si, seg, last)) = edit.drag_segment {
                    if resp.drag_stopped_by(primary) || !resp.dragged_by(primary) {
                        edit.drag_segment = None;
                    } else if let Some(cur) = pointer
                        .and_then(raw_at)
                        .map(|raw| snap_pt_ex(raw, SnapExclude::Segment(si, seg)))
                    {
                        let d = cur - last;
                        if d.length_squared() > 1e-20 {
                            let n_pts = sketch.shapes.get(si).map_or(0, |s| s.points().len());
                            let next = if n_pts > 0 { (seg + 1) % n_pts } else { 0 };
                            if seg < n_pts
                                && (sketch.is_point_locked(si, seg)
                                    || sketch.is_point_locked(si, next)
                                    || sketch.is_locked(DimRef::Segment(si, seg)))
                            {
                                self.status = "Сегмент или его концы зафиксированы замочком".into();
                            } else if let Some(shape) = sketch.shapes.get_mut(si) {
                                shape.make_path();
                                if let SketchShape::Path { points, .. } = shape {
                                    let n = points.len();
                                    let next = (seg + 1) % n;
                                    if seg < n {
                                        points[seg].x += d.x;
                                        points[seg].y += d.y;
                                        points[next].x += d.x;
                                        points[next].y += d.y;
                                        sketch.solve_relations(&[(si, seg), (si, next)]);
                                        edit.drag_segment = Some((si, seg, cur));
                                    }
                                }
                            }
                        }
                    }
                }
                if resp.dragged_by(primary)
                    && edit.drag_segment.is_none()
                    && edit.drag_arc.is_none()
                {
                    let cur = edit
                        .selected
                        .zip(pointer.and_then(raw_at))
                        .map(|(i, raw)| snap_pt_ex(raw, SnapExclude::Shape(i)));
                    if let (Some(last), Some(i), Some(cur)) = (edit.move_last, edit.selected, cur) {
                        let d = cur - last;
                        if d.length_squared() > 1e-20 {
                            if shape_has_any_lock(sketch, i) {
                                self.status = "Часть фигуры зафиксирована замочком — перетаскивайте только свободные вершины".into();
                            } else {
                                sketch.shapes[i].translate(d);
                                let pinned = unlocked_shape_points(sketch, i);
                                sketch.solve_relations(&pinned);
                                edit.move_last = Some(cur);
                            }
                        }
                    }
                }
                if resp.drag_stopped_by(primary) {
                    edit.move_last = None;
                    edit.drag_segment = None;
                    edit.drag_arc = None;
                }
            }
            Tool::Rect | Tool::Circle => {
                if resp.drag_started_by(primary) {
                    let s = press.and_then(raw_at).map(snap_with_pick);
                    edit.drag_start = s.map(|(p, _)| p);
                }
                let cur_info = pointer.and_then(raw_at).map(snap_with_pick);
                let cur = cur_info.map(|(p, _)| p);
                if let (Some(a), Some(b)) = (edit.drag_start, cur) {
                    let (mut shape, valid) = if edit.tool == Tool::Rect {
                        let (lo, size) = (a.min(b), (b - a).abs());
                        (
                            SketchShape::Rect {
                                x: lo.x,
                                y: lo.y,
                                w: size.x,
                                h: size.y,
                            },
                            size.x >= MIN_SIZE && size.y >= MIN_SIZE,
                        )
                    } else {
                        let mut r = (b - a).length();
                        if snap {
                            r = (r / step).round() * step;
                        }
                        (
                            SketchShape::Circle {
                                cx: a.x,
                                cy: a.y,
                                r,
                            },
                            r >= MIN_SIZE,
                        )
                    };
                    if edit.construction_mode {
                        make_shape_construction(&mut shape);
                    }
                    if resp.drag_stopped_by(primary) {
                        edit.drag_start = None;
                        if valid {
                            let is_circle = matches!(shape, SketchShape::Circle { .. });
                            sketch.shapes.push(shape);
                            let idx = sketch.shapes.len() - 1;
                            edit.selected = Some(idx);
                            if is_circle {
                                if let Some((_, Some(pk))) =
                                    press.and_then(raw_at).map(snap_with_pick)
                                {
                                    auto_bind(sketch, idx, 0, Some(pk));
                                }
                            }
                        }
                    } else if valid {
                        preview = Some(shape);
                    }
                } else if resp.drag_stopped_by(primary) {
                    edit.drag_start = None;
                }
            }
            Tool::Dimension | Tool::Regions | Tool::Trim => {}
        }

        // Инструмент «Обрезать»: подсветка обрезаемого фрагмента при наведении и обрезка по клику/протяжке.
        if edit.tool == Tool::Trim && !dragging_label {
            if let Some(p) = pointer.and_then(raw_at) {
                if let Some(poly) = sketch.trim_preview(p, 10.0 * px) {
                    let screen_pts: Vec<Pos2> = poly
                        .iter()
                        .map(|q| cam.project(rect, plane.to_world(*q)))
                        .collect();
                    painter.line(screen_pts, Stroke::new(4.0, ERROR_COLOR));
                }
                if clicked || resp.dragged_by(primary) {
                    match sketch.trim_at(p, 10.0 * px) {
                        Ok(true) => {
                            edit.selected = None;
                            edit.dim_first = None;
                            self.dim_edit = None;
                        }
                        Ok(false) => {}
                        Err(e) => self.status = e,
                    }
                }
            }
        }

        // Правая кнопка: сначала вектор Безье, затем точка (замочек + сопряжение + связи), иначе отрезок.
        if resp.secondary_clicked() && !dragging_label {
            edit.handle_menu = None;
            edit.point_menu = None;
            edit.line_menu = None;
            if let Some(p) = pointer.and_then(raw_at) {
                if let Some((s, pi, is_out)) = hit_handle(
                    sketch,
                    p,
                    edit.selected,
                    edit.tool == Tool::Bezier,
                    9.0 * px,
                ) {
                    edit.handle_menu = Some((s, pi, is_out));
                    edit.selected = Some(s);
                } else if let Some(r @ (DimRef::Point(..) | DimRef::Circle(_))) =
                    sketch.pick_ref(p, 8.0 * px)
                {
                    edit.point_menu = Some(r);
                    let s = match r {
                        DimRef::Point(s, _) | DimRef::Circle(s) => s,
                        _ => 0,
                    };
                    edit.selected = Some(s);
                } else {
                    edit.line_menu = sketch.nearest_line(p, 8.0 * px);
                    edit.selected = edit.line_menu.map(|(s, _)| s).or(edit.selected);
                }
            }
        }
        let mut menu_result: Option<Result<(), String>> = None;
        let mut open_angle_at: Option<(Dim, Option<DVec2>)> = None;
        let menu_popup_pos = pointer.unwrap_or(rect.center()) + Vec2::new(14.0, 14.0);
        resp.context_menu(|ui| {
            if let Some((si, pi, is_out)) = edit.handle_menu {
                let smooth = matches!(
                    sketch.shapes.get(si),
                    Some(SketchShape::Path { points, .. }) if points.get(pi).is_some_and(|pt| pt.smooth_vec)
                );
                if ui.button(if smooth { "✓ Векторы коллинеарные (гладко)" } else { "Векторы коллинеарные (гладко)" }).clicked() {
                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                        if let Some(pt) = points.get_mut(pi) {
                            align_handles_collinear(pt, Some(is_out));
                        }
                    }
                    ui.close();
                }
                if ui.button(if !smooth { "✓ Векторы под углом (излом)" } else { "Векторы под углом (излом)" }).clicked() {
                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                        if let Some(pt) = points.get_mut(pi) {
                            pt.smooth_vec = false;
                        }
                    }
                    ui.close();
                }
                if ui.button("Убрать этот вектор").clicked() {
                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                        if let Some(pt) = points.get_mut(pi) {
                            if is_out {
                                pt.out_vec = [0.0, 0.0];
                            } else {
                                pt.in_vec = [0.0, 0.0];
                            }
                            pt.smooth_vec = false;
                        }
                    }
                    ui.close();
                }
                if ui.button("Убрать оба вектора вершины").clicked() {
                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                        if let Some(pt) = points.get_mut(pi) {
                            pt.in_vec = [0.0, 0.0];
                            pt.out_vec = [0.0, 0.0];
                            pt.smooth_vec = false;
                        }
                    }
                    ui.close();
                }
                return;
            }
            if let Some(r) = edit.point_menu {
                let locked = sketch.is_locked(r);
                if ui.button(if locked { "🔓 Снять замок с точки" } else { "🔒 Зафиксировать точку (замок)" }).clicked() {
                    sketch.toggle_lock(r);
                    sketch.solve_relations(&[]);
                    ui.close();
                }
                if let DimRef::Point(si, pi) = r {
                    if let Some(SketchShape::Path { points, closed }) = sketch.shapes.get(si) {
                        if let Some(pt) = points.get(pi) {
                            let has_h = pt.has_handles();
                            let smooth = pt.smooth_vec;
                            let closed = *closed;
                            if has_h {
                                let label = if smooth {
                                    "Векторы кривизны: под углом (излом)"
                                } else {
                                    "Векторы кривизны: коллинеарные"
                                };
                                if ui.button(label).clicked() {
                                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                                        if let Some(p) = points.get_mut(pi) {
                                            if smooth {
                                                p.smooth_vec = false;
                                            } else {
                                                align_handles_collinear(p, None);
                                            }
                                        }
                                    }
                                    ui.close();
                                }
                                if ui.button("Убрать векторы Безье").clicked() {
                                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                                        if let Some(p) = points.get_mut(pi) {
                                            p.in_vec = [0.0, 0.0];
                                            p.out_vec = [0.0, 0.0];
                                            p.smooth_vec = false;
                                        }
                                    }
                                    ui.close();
                                }
                            } else {
                                if ui.button("Задать коллинеарные векторы").clicked() {
                                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                                        add_vertex_handles(points, pi, closed, true);
                                    }
                                    ui.close();
                                }
                                if ui.button("Задать векторы под углом").clicked() {
                                    if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(si) {
                                        add_vertex_handles(points, pi, closed, false);
                                    }
                                    ui.close();
                                }
                            }
                        }
                    }
                }
                if let Some((s1, s2)) = sketch.vertex_smooth_pair(r) {
                    let same_pair = |rel: &crate::sketch::StoredRelation| {
                        rel.kind == Relation::Tangent
                            && ((rel.a == s1.0 && rel.b == s2.0) || (rel.a == s2.0 && rel.b == s1.0))
                    };
                    let has_tangent = sketch.relations.iter().any(same_pair);
                    if ui.button("✨ Гладкое сопряжение").clicked() {
                        menu_result = Some(sketch.smooth_vertex(r));
                        ui.close();
                    }
                    if has_tangent && ui.button("Убрать гладкое сопряжение").clicked() {
                        sketch.relations.retain(|rel| !same_pair(rel));
                        sketch.solve_relations(&[]);
                        menu_result = Some(Ok(()));
                        ui.close();
                    }
                }
                let has_rels = sketch.relations.iter().any(|rel| rel.a == r || rel.b == r);
                if has_rels && ui.button("Удалить связи этой точки").clicked() {
                    sketch.relations.retain(|rel| rel.a != r && rel.b != r);
                    sketch.solve_relations(&[]);
                    ui.close();
                }
                return;
            }
            let Some((si, seg)) = edit.line_menu else {
                ui.close();
                return;
            };
            let seg_ref = DimRef::Segment(si, seg);
            let locked = sketch.is_locked(seg_ref);
            if ui.button(if locked { "🔓 Снять замок с линии" } else { "🔒 Зафиксировать линию (замок)" }).clicked() {
                sketch.toggle_lock(seg_ref);
                sketch.solve_relations(&[]);
                ui.close();
            }
            let on = sketch.shapes.get(si).is_some_and(|s| s.segment_construction(seg));
            let mut result = Ok(());
            if ui.button(if on { "Сделать обычной линией" } else { "Линия построения (штриховая)" }).clicked() {
                result = sketch.set_construction(si, seg, !on);
                ui.close();
            }
            if ui.button("Горизонтальная").clicked() {
                result = sketch.make_axis(si, seg, true);
                ui.close();
            }
            if ui.button("Вертикальная").clicked() {
                result = sketch.make_axis(si, seg, false);
                ui.close();
            }
            if sketch.dim_value(&Dim::Angle(seg_ref, DimRef::Origin)).is_some()
                && ui.button("📐 Задать угол (к горизонту)...").clicked()
            {
                let mid = sketch.ref_outline(seg_ref).first().copied();
                open_angle_at = Some((Dim::Angle(seg_ref, DimRef::Origin), mid));
                ui.close();
            }
            let has_rels = sketch.relations.iter().any(|rel| rel.a == seg_ref || rel.b == seg_ref);
            if has_rels && ui.button("Удалить связи этой линии").clicked() {
                sketch.relations.retain(|rel| rel.a != seg_ref && rel.b != seg_ref);
                sketch.solve_relations(&[]);
                ui.close();
            }
            if let Err(e) = result {
                menu_result = Some(Err(e));
            }
        });
        match menu_result {
            Some(Ok(())) => self.status.clear(),
            Some(Err(e)) => self.status = e,
            None => {}
        }
        if let Some((dim, place)) = open_angle_at {
            let stored = sketch.dims.iter().position(|d| *d == dim);
            let place = sketch.dim_place(&dim).or(place);
            self.dim_edit = Some(DimEdit {
                dim,
                stored,
                text: String::new(),
                pos: menu_popup_pos,
                focus: true,
                place,
            });
        }

        // При выборе замкнутого контура закрашиваем ограниченную им область.
        if edit.tool != Tool::Regions {
            let fill = Color32::from_rgba_unmultiplied(255, 185, 70, 72);
            for (i, s) in sketch.shapes.iter().enumerate() {
                let is_sel = edit.selected == Some(i) || edit.multi.contains(&i);
                if is_sel && s.is_closed() && !s.is_construction() {
                    let outer: Vec<Pos2> = s
                        .outline()
                        .into_iter()
                        .map(|q| cam.project(rect, plane.to_world(q)))
                        .collect();
                    paint_region_fill(painter, &outer, &[], fill, Stroke::NONE);
                }
            }
        }

        // Отрисовка фигур эскиза.
        let conflicts = sketch.conflict_refs();
        for (i, s) in sketch.shapes.iter().enumerate() {
            let color = if edit.selected == Some(i) {
                SELECT_COLOR
            } else {
                SKETCH_COLOR
            };
            draw_shape(painter, &cam, rect, &plane, s, Stroke::new(2.0, color));
            // Конфликтующие линии, окружности и точки подсвечиваем красным.
            if matches!(s, SketchShape::Circle { .. }) && conflicts.contains(&DimRef::Circle(i)) {
                draw_shape(
                    painter,
                    &cam,
                    rect,
                    &plane,
                    s,
                    Stroke::new(2.8, ERROR_COLOR),
                );
                if let SketchShape::Circle { cx, cy, .. } = s {
                    let pos = cam.project(rect, plane.to_world(DVec2::new(*cx, *cy)));
                    painter.circle_filled(pos, 4.5, ERROR_COLOR);
                    painter.circle_stroke(pos, 6.5, Stroke::new(1.5, ERROR_COLOR));
                }
            } else {
                let mut seg = 0;
                while let Some((a, b, bulge)) = s.segment(seg) {
                    if conflicts.contains(&DimRef::Segment(i, seg)) {
                        if bulge == 0.0 && (b - a).length() < 1e-4 {
                            let pos = cam.project(rect, plane.to_world(a));
                            painter.circle_filled(pos, 4.5, ERROR_COLOR);
                            painter.circle_stroke(pos, 6.5, Stroke::new(1.5, ERROR_COLOR));
                        } else {
                            let mut pts = vec![a];
                            s.segment_outline(seg, &mut pts);
                            let line: Vec<Pos2> = pts
                                .into_iter()
                                .map(|q| cam.project(rect, plane.to_world(q)))
                                .collect();
                            if s.segment_construction(seg) {
                                painter.extend(egui::Shape::dashed_line(
                                    &line,
                                    Stroke::new(2.4, ERROR_COLOR),
                                    8.0,
                                    5.0,
                                ));
                            } else {
                                painter.line(line, Stroke::new(2.8, ERROR_COLOR));
                            }
                        }
                    }
                    seg += 1;
                }
            }
            if let SketchShape::Path { points, closed } = s {
                let show_handles =
                    edit.selected == Some(i) || edit.chain == Some(i) || edit.tool == Tool::Bezier;
                for (pi, p) in points.iter().enumerate() {
                    let pos = cam.project(rect, plane.to_world(p.pos()));
                    if show_handles {
                        let hc = if p.smooth_vec {
                            HANDLE_COLINEAR_COLOR
                        } else {
                            HANDLE_ANGLE_COLOR
                        };
                        for (vec, handle) in
                            [(p.in_vec, p.in_handle()), (p.out_vec, p.out_handle())]
                        {
                            if vec != [0.0, 0.0] {
                                let hp = cam.project(rect, plane.to_world(handle));
                                painter.line_segment([pos, hp], Stroke::new(1.3, hc));
                                painter.circle_filled(hp, 4.0, hc);
                                painter.circle_stroke(
                                    hp,
                                    4.5,
                                    Stroke::new(1.0, Color32::from_rgb(20, 24, 30)),
                                );
                            }
                        }
                    }
                    if conflicts.contains(&DimRef::Point(i, pi)) {
                        painter.circle_filled(pos, 4.5, ERROR_COLOR);
                        painter.circle_stroke(pos, 6.5, Stroke::new(1.5, ERROR_COLOR));
                    } else {
                        painter.circle_filled(pos, 3.0, color);
                        if pi == 0 && !closed {
                            painter.circle_stroke(pos, 7.0, Stroke::new(1.0, color));
                        }
                    }
                }
            } else {
                for (pi, p) in s.points().into_iter().enumerate() {
                    if conflicts.contains(&DimRef::Point(i, pi)) {
                        let pos = cam.project(rect, plane.to_world(p));
                        painter.circle_filled(pos, 4.5, ERROR_COLOR);
                        painter.circle_stroke(pos, 6.5, Stroke::new(1.5, ERROR_COLOR));
                    }
                }
            }
        }
        if conflicts.contains(&DimRef::Origin) {
            let pos = cam.project(rect, plane.to_world(DVec2::ZERO));
            painter.circle_filled(pos, 4.5, ERROR_COLOR);
            painter.circle_stroke(pos, 7.5, Stroke::new(1.5, ERROR_COLOR));
        }
        for (q, r) in sketch.arc_special_points() {
            if conflicts.contains(&r) {
                let pos = cam.project(rect, plane.to_world(q));
                painter.circle_filled(pos, 4.5, ERROR_COLOR);
                painter.circle_stroke(pos, 6.5, Stroke::new(1.5, ERROR_COLOR));
            }
        }

        // Значки замочков и постоянных взаимосвязей прямо на чертеже.
        for &lk in &sketch.locks {
            match lk {
                DimRef::Point(s, i) => {
                    if let Some(q) = sketch
                        .shapes
                        .get(s)
                        .and_then(|sh| sh.points().get(i).copied())
                    {
                        let c = cam.project(rect, plane.to_world(q));
                        draw_lock_icon(painter, c + Vec2::new(8.0, -9.0));
                    }
                }
                DimRef::Circle(s) => {
                    if let Some(SketchShape::Circle { cx, cy, .. }) = sketch.shapes.get(s) {
                        let c = cam.project(rect, plane.to_world(DVec2::new(*cx, *cy)));
                        draw_lock_icon(painter, c + Vec2::new(8.0, -9.0));
                    }
                }
                DimRef::Segment(s, i) => {
                    if let Some(q) = sketch.pick_pos(Pick::Mid(s, i)) {
                        let c = cam.project(rect, plane.to_world(q));
                        draw_lock_icon(painter, c + Vec2::new(0.0, -10.0));
                    }
                }
                _ => {}
            }
        }
        let green_rel = Color32::from_rgb(100, 225, 165);
        let rel_anchor = |r: DimRef, offset: Vec2| -> Option<Pos2> {
            match r {
                DimRef::Segment(s, i) => sketch
                    .pick_pos(Pick::Mid(s, i))
                    .map(|q| cam.project(rect, plane.to_world(q)) + offset),
                DimRef::Circle(s) => match sketch.shapes.get(s) {
                    Some(SketchShape::Circle { cx, cy, r }) => {
                        Some(cam.project(rect, plane.to_world(DVec2::new(*cx, *cy + *r))) + offset)
                    }
                    _ => None,
                },
                DimRef::Point(..) => sketch
                    .pick_pos(Pick::Ref(r))
                    .map(|q| cam.project(rect, plane.to_world(q)) + offset),
                _ => None,
            }
        };
        for (ri, rel) in sketch.relations.iter().enumerate() {
            let rel_color = if sketch.conflict_rels.contains(&ri) {
                ERROR_COLOR
            } else {
                green_rel
            };
            match rel.kind {
                Relation::Coincident => {
                    for (r, mid) in [(rel.a, rel.a_mid), (rel.b, rel.b_mid)] {
                        if let Some(q) = match (r, mid) {
                            (DimRef::Segment(s, i), true) => sketch.pick_pos(Pick::Mid(s, i)),
                            (DimRef::Point(..) | DimRef::Circle(_), false) => {
                                sketch.pick_pos(Pick::Ref(r))
                            }
                            _ => None,
                        } {
                            let c = cam.project(rect, plane.to_world(q));
                            painter.circle_stroke(c, 5.5, Stroke::new(1.3, rel_color));
                        }
                    }
                }
                Relation::Horizontal | Relation::Vertical => {
                    // Рисуем чёткую полоску-обозначение рядом со средней точкой выровненной линии.
                    if let (DimRef::Point(sa, ia), DimRef::Point(sb, ib)) = (rel.a, rel.b) {
                        if sa == sb {
                            if let Some(sh) = sketch.shapes.get(sa) {
                                let n = sh.points().len();
                                if n > 0 && ((ia + 1) % n == ib || (ib + 1) % n == ia) {
                                    let seg = if (ia + 1) % n == ib { ia } else { ib };
                                    if let Some((a, b, _)) = sh.segment(seg) {
                                        let sa_s = cam.project(rect, plane.to_world(a));
                                        let sb_s = cam.project(rect, plane.to_world(b));
                                        let c = sa_s + (sb_s - sa_s) * 0.5;
                                        let dir = sb_s - sa_s;
                                        let horizontal = rel.kind == Relation::Horizontal;
                                        let mut perp = unit(
                                            Vec2::new(-dir.y, dir.x),
                                            if horizontal { Vec2::Y } else { Vec2::X },
                                        );
                                        if horizontal {
                                            if perp.y < 0.0 {
                                                perp = -perp;
                                            }
                                        } else if perp.x < 0.0 {
                                            perp = -perp;
                                        }
                                        draw_axis_badge(
                                            painter,
                                            c + perp * 13.0,
                                            horizontal,
                                            rel_color,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                Relation::Parallel | Relation::Perpendicular | Relation::Collinear => {
                    let sym = match rel.kind {
                        Relation::Parallel => "∥",
                        Relation::Perpendicular => "⊥",
                        Relation::Collinear => "≡",
                        _ => "",
                    };
                    for r in [rel.a, rel.b] {
                        if let Some(pos) = rel_anchor(r, Vec2::new(11.0, 10.0)) {
                            draw_rel_badge(painter, pos, sym, rel_color);
                        }
                    }
                }
                Relation::Equal => {
                    for r in [rel.a, rel.b] {
                        if let Some(pos) = rel_anchor(r, Vec2::new(-11.0, 10.0)) {
                            draw_rel_badge(painter, pos, "=", rel_color);
                        }
                    }
                }
                Relation::Tangent => {
                    for r in [rel.a, rel.b] {
                        if let Some(pos) = rel_anchor(r, Vec2::new(0.0, -12.0)) {
                            draw_rel_badge(painter, pos, "T", rel_color);
                        }
                    }
                }
                Relation::Midpoint => {
                    for r in [rel.a, rel.b] {
                        if matches!(r, DimRef::Point(..) | DimRef::Circle(_)) {
                            if let Some(pos) = rel_anchor(r, Vec2::new(10.0, 10.0)) {
                                draw_rel_badge(painter, pos, "△", rel_color);
                            }
                        }
                    }
                }
            }
        }

        if let (true, Some(img), Some(aspect)) =
            (edit.image_sel, sketch.image.as_ref(), image_aspect)
        {
            let (lo, hi) = (
                DVec2::new(img.x, img.y),
                DVec2::new(img.x + img.width, img.y + img.width * aspect),
            );
            let corners = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)]
                .map(|c| cam.project(rect, plane.to_world(c)));
            let stroke = Stroke::new(1.5, SELECT_COLOR);
            painter.add(egui::Shape::closed_line(corners.to_vec(), stroke));
            for c in corners {
                painter.rect_filled(
                    Rect::from_center_size(c, Vec2::splat(9.0)),
                    1.0,
                    SELECT_COLOR,
                );
            }
        }
        if !edit.multi.is_empty() && edit.tool == Tool::Select {
            let (lo, hi) = edit
                .multi
                .iter()
                .filter_map(|&i| sketch.shapes.get(i))
                .flat_map(|s| s.outline())
                .fold(
                    (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)),
                    |(lo, hi), p| (lo.min(p), hi.max(p)),
                );
            if lo.is_finite() && hi.is_finite() {
                let corners = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)]
                    .map(|c| cam.project(rect, plane.to_world(c)));
                let color = Color32::from_rgb(255, 170, 60);
                let mut closed = corners.to_vec();
                closed.push(corners[0]);
                painter.extend(egui::Shape::dashed_line(
                    &closed,
                    Stroke::new(1.5, color),
                    7.0,
                    5.0,
                ));
                for c in corners {
                    painter.rect_filled(Rect::from_center_size(c, Vec2::splat(9.0)), 1.0, color);
                }
                for &i in &edit.multi {
                    if let Some(shape) = sketch.shapes.get(i) {
                        draw_shape(painter, &cam, rect, &plane, shape, Stroke::new(2.0, color));
                    }
                }
            }
        }
        if matches!(edit.op, Some(OpKind::CornerFillet | OpKind::CornerChamfer)) {
            edit.corners.retain(|_| edit.selected.is_some());
            if let Some(shape) = edit.selected.and_then(|i| sketch.shapes.get(i)) {
                for (vi, q) in shape.points().into_iter().enumerate() {
                    let c = cam.project(rect, plane.to_world(q));
                    if edit.corners.contains(&vi) {
                        painter.circle_filled(c, 4.0, Color32::from_rgb(255, 170, 60));
                        painter.circle_stroke(
                            c,
                            9.0,
                            Stroke::new(2.0, Color32::from_rgb(255, 170, 60)),
                        );
                    } else {
                        painter.circle_stroke(c, 6.0, Stroke::new(1.5, Color32::WHITE));
                    }
                }
            }
        }
        // Точки, выбранные стрелкой: кольца и панель (замок + связи между двумя точками + удаление связей).
        edit.points_sel.retain(|r| sketch_ref_exists(sketch, *r));
        if edit.tool == Tool::Select {
            for (si, shape) in sketch.shapes.iter().enumerate() {
                for k in (0..).take_while(|&k| shape.segment(k).is_some()) {
                    let Some(q) = sketch.pick_pos(Pick::Mid(si, k)) else {
                        continue;
                    };
                    let c = cam.project(rect, plane.to_world(q));
                    if rect.contains(c) && !edit.points_sel.contains(&Pick::Mid(si, k)) {
                        let r = 3.5;
                        let diamond = vec![
                            c + Vec2::new(0.0, -r),
                            c + Vec2::new(r, 0.0),
                            c + Vec2::new(0.0, r),
                            c + Vec2::new(-r, 0.0),
                        ];
                        painter.add(egui::Shape::closed_line(
                            diamond,
                            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 150)),
                        ));
                    }
                }
            }
            for q in &fixed_points {
                let c = cam.project(rect, plane.to_world(*q));
                if rect.contains(c) && !edit.points_sel.contains(&Pick::Fixed(*q)) {
                    let r = 4.0;
                    let diamond = vec![
                        c + Vec2::new(0.0, -r),
                        c + Vec2::new(r, 0.0),
                        c + Vec2::new(0.0, r),
                        c + Vec2::new(-r, 0.0),
                    ];
                    painter.add(egui::Shape::closed_line(
                        diamond,
                        Stroke::new(1.5, Color32::from_rgb(110, 190, 255)),
                    ));
                }
            }
        }
        for r in &edit.points_sel {
            if let Some(q) = sketch.pick_pos(*r) {
                painter.circle_stroke(
                    cam.project(rect, plane.to_world(q)),
                    8.0,
                    Stroke::new(2.0, SELECT_COLOR),
                );
            }
        }
        edit.elem_sel.retain(|r| !sketch.ref_outline(*r).is_empty());
        for &r in &edit.elem_sel {
            let pts: Vec<Pos2> = sketch
                .ref_outline(r)
                .into_iter()
                .map(|p| cam.project(rect, plane.to_world(p)))
                .collect();
            if pts.len() >= 2 {
                painter.line(pts, Stroke::new(3.5, SELECT_COLOR));
            }
        }
        let mut elem_relation = None;
        let mut elem_toggle_lock: Option<DimRef> = None;
        let mut elem_remove_rel: Option<usize> = None;
        let mut elem_open_angle: Option<Dim> = None;
        let mut elem_make_axis: Option<(usize, usize, bool)> = None;
        if edit.tool == Tool::Select && !edit.elem_sel.is_empty() {
            let sel = edit.elem_sel.clone();
            egui::Area::new(egui::Id::unique("elem_relations"))
                .fixed_pos(rect.center_top() + Vec2::new(-210.0, 10.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if let [a, b] = sel[..] {
                                let rels = sketch.all_relations(a, b);
                                if sketch.dim_value(&Dim::Angle(a, b)).is_some()
                                    && ui.button("📐 Угол (°)").clicked()
                                {
                                    elem_open_angle = Some(Dim::Angle(a, b));
                                }
                                if rels.is_empty() {
                                    ui.weak("Нет доступных связей для этой пары");
                                } else {
                                    for r in rels {
                                        if ui.button(r.name()).clicked() {
                                            elem_relation = Some((a, b, r));
                                        }
                                    }
                                }
                            } else if let [r] = sel[..] {
                                let locked = sketch.is_locked(r);
                                if ui
                                    .button(if locked {
                                        "🔓 Снять замок"
                                    } else {
                                        "🔒 Закрепить (замок)"
                                    })
                                    .clicked()
                                {
                                    elem_toggle_lock = Some(r);
                                }
                                if let DimRef::Segment(si, seg) = r {
                                    if sketch
                                        .shapes
                                        .get(si)
                                        .and_then(|s| s.segment(seg))
                                        .is_some_and(|(_, _, b)| b == 0.0)
                                    {
                                        if ui.button("— Горизонт.").clicked() {
                                            elem_make_axis = Some((si, seg, true));
                                        }
                                        if ui.button("| Вертик.").clicked() {
                                            elem_make_axis = Some((si, seg, false));
                                        }
                                    }
                                    if sketch.dim_value(&Dim::Angle(r, DimRef::Origin)).is_some()
                                        && ui.button("📐 Угол к X (°)").clicked()
                                    {
                                        elem_open_angle = Some(Dim::Angle(r, DimRef::Origin));
                                    }
                                }
                                for (ri, rel) in sketch.relations.iter().enumerate() {
                                    if rel.a == r || rel.b == r {
                                        if ui
                                            .small_button(format!("✕ {}", rel.kind.name()))
                                            .clicked()
                                        {
                                            elem_remove_rel = Some(ri);
                                        }
                                    }
                                }
                                ui.weak("или выберите второй отрезок/дугу/круг для связи");
                            }
                            if ui.small_button("✕").on_hover_text("Снять выбор").clicked()
                            {
                                edit.elem_sel.clear();
                            }
                        });
                    });
                });
        }
        if let Some((si, seg, hor)) = elem_make_axis {
            if let Err(e) = sketch.make_axis(si, seg, hor) {
                self.status = e;
            }
        }
        if let Some(dim) = elem_open_angle {
            let stored = sketch.dims.iter().position(|d| *d == dim);
            let place = sketch.dim_place(&dim).or_else(|| {
                sketch
                    .ref_outline(match dim {
                        Dim::Angle(a, _) => a,
                        _ => DimRef::Origin,
                    })
                    .first()
                    .copied()
            });
            self.dim_edit = Some(DimEdit {
                dim,
                stored,
                text: String::new(),
                pos: rect.center_top() + Vec2::new(-40.0, 48.0),
                focus: true,
                place,
            });
        }
        if let Some(r) = elem_toggle_lock {
            let locked = sketch.toggle_lock(r);
            sketch.solve_relations(&[]);
            self.status = if locked {
                "Элемент зафиксирован замочком".into()
            } else {
                "Замок снят".into()
            };
        }
        if let Some(ri) = elem_remove_rel {
            if ri < sketch.relations.len() {
                sketch.relations.remove(ri);
                sketch.solve_relations(&[]);
            }
        }
        if let Some((a, b, r)) = elem_relation {
            if let Err(e) = sketch.apply_relation(a, b, r) {
                self.status = e;
            }
            edit.elem_sel.clear();
        }
        let mut point_relation = None;
        let mut toggle_lock_ref: Option<DimRef> = None;
        let mut remove_rel_idx: Option<usize> = None;
        if edit.tool == Tool::Select && !edit.points_sel.is_empty() {
            let mut pair = edit.points_sel.clone();
            if pair.len() == 2 && pair[1] == Pick::Ref(DimRef::Origin) {
                pair.swap(0, 1);
            }
            egui::Area::new(egui::Id::unique("point_relations"))
                .fixed_pos(rect.center_top() + Vec2::new(-180.0, 10.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if let [a, b] = pair[..] {
                                for r in [Relation::Coincident, Relation::Horizontal, Relation::Vertical] {
                                    if ui.button(r.name()).clicked() {
                                        point_relation = Some((a, b, r));
                                    }
                                }
                            } else if let [Pick::Ref(r @ (DimRef::Point(..) | DimRef::Circle(_)))] = pair[..] {
                                let locked = sketch.is_locked(r);
                                if ui
                                    .button(if locked { "🔓 Снять замок" } else { "🔒 Закрепить (замок)" })
                                    .clicked()
                                {
                                    toggle_lock_ref = Some(r);
                                }
                                for (ri, rel) in sketch.relations.iter().enumerate() {
                                    if rel.a == r || rel.b == r {
                                        if ui.small_button(format!("✕ {}", rel.kind.name())).clicked() {
                                            remove_rel_idx = Some(ri);
                                        }
                                    }
                                }
                                ui.weak("или выберите вторую точку");
                            } else {
                                ui.weak("Выберите вторую точку: вершину, середину (ромбик) или начало координат");
                            }
                            if ui.small_button("✕").on_hover_text("Снять выбор точек").clicked() {
                                edit.points_sel.clear();
                            }
                        });
                    });
                });
        }
        if let Some(r) = toggle_lock_ref {
            let locked = sketch.toggle_lock(r);
            sketch.solve_relations(&[]);
            self.status = if locked {
                "Точка зафиксирована замочком".into()
            } else {
                "Замок снят".into()
            };
        }
        if let Some(ri) = remove_rel_idx {
            if ri < sketch.relations.len() {
                sketch.relations.remove(ri);
                sketch.solve_relations(&[]);
            }
        }
        if let Some((a, b, r)) = point_relation {
            if let Err(e) = sketch.align(a, b, r) {
                self.status = e;
            }
            edit.points_sel.clear();
        }
        sketch.prune_dim_places();
        let mut labels = Vec::new();
        for (i, dim) in sketch.dims.iter().enumerate() {
            draw_dim(
                painter,
                &cam,
                rect,
                &plane,
                sketch,
                dim,
                sketch.dim_place(dim),
                i,
                &mut labels,
            );
        }
        // Подсказка величин при рисовании.
        if let Some(lc) = edit.line_chain {
            let tip_s = cam.project(rect, plane.to_world(lc.tip));
            painter.circle_filled(tip_s, 3.5, SELECT_COLOR);
            if edit.line_segments.len() >= 2 {
                let org_s = cam.project(rect, plane.to_world(lc.origin));
                painter.circle_stroke(org_s, 6.0, Stroke::new(1.2, SELECT_COLOR));
            }
        }
        let mut readout = custom_readout;
        if let Some(pts) = chain_preview {
            if readout.is_none() {
                if let [a, b] = pts[..] {
                    let d = b - a;
                    let ang = d.y.atan2(d.x).to_degrees();
                    readout = Some(format!("{} мм · {}°", fmt_mm(d.length()), fmt_mm(ang)));
                }
            }
            let line: Vec<Pos2> = pts
                .iter()
                .map(|p| cam.project(rect, plane.to_world(*p)))
                .collect();
            painter.line(line, Stroke::new(1.5, Color32::WHITE));
        }
        if let Some(s) = &preview {
            draw_shape(
                painter,
                &cam,
                rect,
                &plane,
                s,
                Stroke::new(1.5, Color32::WHITE),
            );
            readout = match s {
                SketchShape::Rect { w, h, .. } => Some(format!("{} × {}", fmt_mm(*w), fmt_mm(*h))),
                SketchShape::Circle { r, .. } => Some(format!("Ø{}", fmt_mm(r * 2.0))),
                SketchShape::Path { points, .. } if edit.tool == Tool::ArcCenter => {
                    if let (Some(r), Some(a0), Some(b)) =
                        (edit.arc_center_radius, edit.arc_start_deg, points.get(1))
                    {
                        let c = edit.arc_center_pt.unwrap_or(DVec2::ZERO);
                        let a1 = (b.y - c.y).atan2(b.x - c.x).to_degrees();
                        Some(format!(
                            "R{} · {}° → {}°",
                            fmt_mm(r),
                            fmt_mm(a0),
                            fmt_mm(a1)
                        ))
                    } else {
                        None
                    }
                }
                SketchShape::Path { .. } => None,
            };
        } else if edit.tool == Tool::ArcCenter {
            if let (Some(c), Some(p)) = (edit.arc_center_pt, pointer.and_then(raw_at).map(snap_pt))
            {
                if edit.arc_center_radius.is_none() {
                    let r = (p - c).length();
                    let ang = (p.y - c.y).atan2(p.x - c.x).to_degrees();
                    readout = Some(format!("R{} · {}°", fmt_mm(r), fmt_mm(ang)));
                }
            }
        }
        if let (Some(text), Some(p)) = (readout, pointer) {
            let at = p + Vec2::new(16.0, 16.0);
            painter.text(
                at,
                Align2::LEFT_TOP,
                text,
                FontId::proportional(13.0),
                Color32::from_gray(200),
            );
        }

        // Опорные точки привязки.
        let dot_at = |q: DVec2| {
            let pos = cam.project(rect, plane.to_world(q));
            rect.contains(pos).then_some(pos)
        };
        let drawing = matches!(
            edit.tool,
            Tool::Line
                | Tool::Bezier
                | Tool::Arc
                | Tool::ArcCenter
                | Tool::Rect
                | Tool::Circle
                | Tool::Select
        );
        if drawing && snap_objects {
            for pos in extra_points.iter().filter_map(|q| dot_at(*q)).take(3000) {
                painter.circle_filled(
                    pos,
                    2.5,
                    Color32::from_rgba_unmultiplied(120, 190, 255, 150),
                );
            }
            for pos in section
                .vertices
                .iter()
                .chain(section.midpoints.iter())
                .filter_map(|q| dot_at(*q))
            {
                painter.circle_filled(
                    pos,
                    2.5,
                    Color32::from_rgba_unmultiplied(145, 220, 255, 190),
                );
            }
            let visible_body = body_points
                .iter()
                .filter_map(|(q, p3)| dot_at(*q).map(|pos| (pos, *p3)))
                .take(400)
                .filter(|(_, p3)| !hidden(*p3))
                .map(|(pos, _)| pos);
            for pos in visible_body {
                painter.circle_filled(
                    pos,
                    2.5,
                    Color32::from_rgba_unmultiplied(120, 190, 255, 150),
                );
            }
            for (q, _, _, _) in &own_points {
                if let Some(pos) = dot_at(*q) {
                    painter.circle_filled(
                        pos,
                        2.5,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 170),
                    );
                }
            }
        }
        if edit.tool == Tool::Dimension {
            let pale = Color32::from_rgba_unmultiplied(120, 190, 255, 170);
            for (&(_, _, _, seg), (a, b)) in sketch.ext_cache.iter().take(4000) {
                if seg {
                    let line: Vec<Pos2> = [*a, *b]
                        .iter()
                        .map(|q| cam.project(rect, plane.to_world(*q)))
                        .collect();
                    painter.extend(egui::Shape::dashed_line(
                        &line,
                        Stroke::new(1.0, pale),
                        5.0,
                        4.0,
                    ));
                } else if let Some(pos) = dot_at(*a) {
                    painter.circle_filled(pos, 3.0, pale);
                }
            }
            for q in sketch.shapes.iter().flat_map(|shape| shape.points()) {
                if let Some(pos) = dot_at(q) {
                    painter.circle_stroke(pos, 5.0, Stroke::new(1.5, SKETCH_COLOR));
                }
            }
            for (q, _) in sketch.arc_special_points() {
                if let Some(pos) = dot_at(q) {
                    painter.circle_filled(pos, 2.0, SKETCH_COLOR);
                    painter.circle_stroke(pos, 5.0, Stroke::new(1.5, SKETCH_COLOR));
                }
            }
        }
        if let Some(pos) = dot_at(DVec2::ZERO) {
            let stroke = Stroke::new(1.5, Color32::from_rgb(255, 210, 60));
            painter.circle_stroke(pos, 6.0, stroke);
            painter.line_segment(
                [pos - Vec2::new(9.0, 0.0), pos + Vec2::new(9.0, 0.0)],
                stroke,
            );
            painter.line_segment(
                [pos - Vec2::new(0.0, 9.0), pos + Vec2::new(0.0, 9.0)],
                stroke,
            );
        }
        let show_snap = matches!(
            edit.tool,
            Tool::Line | Tool::Bezier | Tool::Arc | Tool::ArcCenter | Tool::Rect | Tool::Circle
        ) || (edit.tool == Tool::Select
            && (edit.drag_vertex.is_some()
                || edit.drag_handle.is_some()
                || edit.drag_segment.is_some()
                || edit.drag_arc.is_some()
                || edit.vertex_drag.is_some()));
        if show_snap {
            let show_exclude = if let Some((si, pi)) = edit.drag_vertex {
                SnapExclude::Point(si, pi)
            } else if let Some((si, seg, _)) = edit.drag_segment {
                SnapExclude::Segment(si, seg)
            } else if let Some(VertexDrag::Shape { si, .. }) = edit.vertex_drag {
                SnapExclude::Shape(si)
            } else if edit.move_last.is_some() {
                edit.selected.map_or(SnapExclude::None, SnapExclude::Shape)
            } else {
                SnapExclude::None
            };
            if let Some((q, _, kind)) = pointer
                .and_then(raw_at)
                .and_then(|raw| nearest_snap_ex(raw, show_exclude))
            {
                let c = cam.project(rect, plane.to_world(q));
                draw_snap_marker(painter, c, kind);
            }
        }
        let dim_pick = |p: DVec2, first: Option<DimRef>| -> Option<DimRef> {
            if matches!(first, Some(DimRef::Segment(..) | DimRef::Ext(.., true))) {
                if let Some(pt) = sketch.pick_ref(p, 5.5 * px) {
                    return Some(pt);
                }
                if let Some(line) = sketch
                    .pick_line_ref(p, 8.5 * px)
                    .filter(|l| Some(*l) != first)
                {
                    return Some(line);
                }
            }
            sketch.pick_ref(p, 8.0 * px)
        };
        let dim_tool = edit.tool == Tool::Dimension;
        let mut request: Option<(Dim, Option<usize>, Pos2)> = None;
        edit.labels = labels.iter().map(|l| (l.rect, l.index)).collect();
        if resp.clicked() {
            if let Some(l) =
                pointer.and_then(|p| labels.iter().find(|l| l.rect.expand(4.0).contains(p)))
            {
                request = Some((
                    l.dim,
                    Some(l.index),
                    l.rect.left_top() - Vec2::new(8.0, 6.0),
                ));
                edit.dim_first = None;
            }
        }
        let mut req_place: Option<DVec2> = None;
        if let Some(mut dim) = edit.placing {
            let cursor = pointer.and_then(raw_at);
            if let (Dim::Distance(a, b, _), Some(p)) = (dim, cursor) {
                if sketch.dim_has_modes(&dim) {
                    if let Some((from, to)) =
                        sketch.dim_span(&Dim::Distance(a, b, DimMode::Aligned))
                    {
                        dim = Dim::Distance(a, b, placing_mode(from, to, p));
                        edit.placing = Some(dim);
                    }
                }
            }
            if resp.clicked() && request.is_none() {
                let hit = cursor.and_then(|p| dim_pick(p, edit.dim_first));
                let pairs = edit
                    .dim_first
                    .zip(hit)
                    .is_some_and(|(f, h)| f != h && sketch.pair_dim(f, h).is_some());
                if !pairs {
                    let pos = pointer.unwrap_or(rect.center()) + Vec2::new(14.0, 14.0);
                    request = Some((dim, None, pos));
                    req_place = cursor;
                    edit.placing = None;
                    edit.dim_first = None;
                }
            }
        }
        if dim_tool && resp.clicked() && request.is_none() {
            let hit = pointer
                .and_then(raw_at)
                .and_then(|p| dim_pick(p, edit.dim_first));
            let pair = edit
                .dim_first
                .zip(hit)
                .filter(|(a, b)| a != b)
                .and_then(|(a, b)| sketch.pair_dim(a, b));
            edit.dim_first = None;
            edit.placing = None;
            self.dim_edit = None;
            self.status.clear();
            match (pair, hit) {
                (Some(dim), _) => {
                    edit.placing = Some(dim);
                    self.status = if matches!(dim, Dim::Angle(..)) {
                        "Угол: щёлкните там, где поставить размерную дугу".into()
                    } else if sketch.dim_has_modes(&dim) {
                        "Ведите курсор: по горизонтали, по вертикали или вдоль линии между точками — щелчок ставит размер".into()
                    } else {
                        "Щёлкните там, где должна стоять размерная линия".into()
                    };
                }
                (None, Some(r)) => {
                    edit.dim_first = Some(r);
                    match sketch.element_dim(r) {
                        Some(dim) => {
                            edit.placing = Some(dim);
                            self.status = "Щёлкните там, где поставить размер, или укажите второй элемент (второй отрезок для угла)".into();
                        }
                        None => self.status = "Укажите второй элемент — точку или отрезок".into(),
                    }
                }
                (None, None) => {}
            }
        }
        if let Some((dim, stored, pos)) = request {
            self.dim_edit = Some(DimEdit {
                dim,
                stored,
                text: String::new(),
                pos,
                focus: true,
                place: req_place,
            });
        }

        let to_screen = |p: DVec2| cam.project(rect, plane.to_world(p));
        let mark = |r: DimRef, stroke: Stroke| {
            let pts: Vec<Pos2> = sketch.ref_outline(r).into_iter().map(to_screen).collect();
            if pts.len() == 1 {
                painter.circle_stroke(pts[0], 6.0, stroke);
            } else {
                painter.line(pts, stroke);
            }
        };
        if dim_tool {
            let hover_hit = resp
                .hover_pos()
                .and_then(raw_at)
                .and_then(|p| dim_pick(p, edit.dim_first));
            if let Some(r) = hover_hit {
                mark(r, Stroke::new(3.0, Color32::WHITE));
            }
            if let Some(r) = edit.dim_first {
                mark(r, Stroke::new(3.0, SELECT_COLOR));
            }
            let hover_pair = edit
                .dim_first
                .zip(hover_hit)
                .filter(|(a, b)| a != b)
                .and_then(|(a, b)| sketch.pair_dim(a, b));
            if let Some(dim) = hover_pair.or(edit.placing) {
                match dim {
                    Dim::Size(r) => mark(r, Stroke::new(3.0, SELECT_COLOR)),
                    Dim::Distance(a, b, _) | Dim::Angle(a, b) => {
                        mark(a, Stroke::new(3.0, SELECT_COLOR));
                        mark(b, Stroke::new(3.0, SELECT_COLOR));
                    }
                }
                if let Some(p) = pointer.and_then(raw_at) {
                    draw_dim(
                        painter,
                        &cam,
                        rect,
                        &plane,
                        sketch,
                        &dim,
                        Some(p),
                        usize::MAX,
                        &mut Vec::new(),
                    );
                }
            }
        }
        if let Some(de) = &self.dim_edit {
            let stroke = Stroke::new(3.0, SELECT_COLOR);
            match de.dim {
                Dim::Size(r) => mark(r, stroke),
                Dim::Distance(a, b, _) | Dim::Angle(a, b) => {
                    mark(a, stroke);
                    mark(b, stroke);
                }
            }
            if de.stored.is_none() {
                draw_dim(
                    painter,
                    &cam,
                    rect,
                    &plane,
                    sketch,
                    &de.dim,
                    de.place,
                    usize::MAX,
                    &mut Vec::new(),
                );
            }
        }
        if !sketch.conflict_dims.is_empty() || !sketch.conflict_rels.is_empty() {
            let msg = format!(
                "⚠ Переопределён эскиз: конфликтующих размеров — {}, связей — {} (выделены красным)",
                sketch.conflict_dims.len(),
                sketch.conflict_rels.len(),
            );
            let galley = painter.layout_no_wrap(msg, FontId::proportional(13.0), ERROR_COLOR);
            let pos = rect.left_bottom() + Vec2::new(14.0, -34.0);
            let r = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(6.0, 3.0));
            painter.rect_filled(r, 4.0, Color32::from_rgba_unmultiplied(45, 18, 18, 225));
            painter.rect_stroke(
                r,
                4.0,
                Stroke::new(1.0, ERROR_COLOR),
                egui::StrokeKind::Middle,
            );
            painter.galley(pos, galley, ERROR_COLOR);
        }
        if let Some(cut) = extrude_from_sketch {
            let mut next_edit = SketchEdit::new(edit.id);
            next_edit.pre_regions = std::mem::take(&mut edit.pre_regions);
            self.sketch = Some(next_edit);
            self.add_extrude(cut);
            return true;
        }
        false
    }

    pub(super) fn dim_edit_popup(&mut self, ui: &egui::Ui) {
        let Some(de) = &mut self.dim_edit else { return };
        let sketch = self.sketch.as_ref().and_then(|e| self.part.sketch(e.id));
        let Some((sketch, value)) = sketch.and_then(|s| Some((s, s.dim_value(&de.dim)?))) else {
            self.dim_edit = None;
            return;
        };
        let modes = sketch.dim_has_modes(&de.dim);
        let hint = fmt_mm(value);
        let (pair, unit) = match de.dim {
            Dim::Size(_) => (None, "мм"),
            Dim::Distance(a, b, _) => (Some((a, b)), "мм"),
            Dim::Angle(a, b) => (Some((a, b)), "°"),
        };
        let relations = pair
            .map(|(a, b)| sketch.all_relations(a, b))
            .unwrap_or_default();
        let stored = de.stored.filter(|i| *i < sketch.dims.len());
        let mut driven = sketch.is_driven(&de.dim);
        let mut driven_toggled = None;
        let alt_angle_dim = sketch.toggle_angle_dim(&de.dim);
        let mut switched_mode = false;
        let (mut relation, mut remove) = (None, false);
        let area = egui::Area::new(egui::Id::unique("dim_edit"))
            .fixed_pos(de.pos)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .show(ui, |ui| {
                        let field = ui
                            .horizontal(|ui| {
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut de.text)
                                        .hint_text(hint)
                                        .desired_width(70.0),
                                );
                                ui.weak(unit);
                                if let (true, Dim::Distance(_, _, mode)) = (modes, &mut de.dim) {
                                    for (m, name) in [
                                        (DimMode::Horizontal, "По X"),
                                        (DimMode::Vertical, "По Y"),
                                        (DimMode::Aligned, "Напрямую"),
                                    ] {
                                        if ui.selectable_value(mode, m, name).clicked() {
                                            switched_mode = true;
                                        }
                                    }
                                }
                                if let Some(alt) = alt_angle_dim {
                                    let btn = if matches!(de.dim, Dim::Angle(..)) {
                                        "📏 В мм"
                                    } else {
                                        "📐 Угол (°)"
                                    };
                                    if ui.button(btn).clicked() {
                                        de.dim = alt;
                                        de.text.clear();
                                        switched_mode = true;
                                    }
                                }
                                r
                            })
                            .inner;
                        if stored.is_some() {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut driven, "Справочный (в скобках)").changed()
                                {
                                    driven_toggled = Some(driven);
                                }
                                remove = ui.button("Удалить размер").clicked();
                            });
                        } else {
                            if ui.checkbox(&mut driven, "Справочный (в скобках)").changed()
                            {
                                driven_toggled = Some(driven);
                            }
                            ui.weak("Enter — поставить размер · Esc — отмена");
                        }
                        if !relations.is_empty() {
                            ui.horizontal(|ui| {
                                for &r in &relations {
                                    if ui.button(r.name()).clicked() {
                                        relation = Some(r);
                                    }
                                }
                            });
                        }
                        field
                    })
                    .inner
            });
        let field = area.inner;
        let inside = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|p| area.response.rect.contains(p));
        let (mut apply, mut close) = (false, relation.is_some() || remove);
        if de.focus || switched_mode {
            field.request_focus();
            de.focus = false;
        } else if field.lost_focus() {
            let (enter, esc) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::Enter),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            apply = enter;
            close |= enter || esc || !inside;
            de.focus = !close;
        }
        let mut dim = de.dim;
        let place = de.place;
        let text = de.text.trim().replace(',', ".");
        let sketch = self
            .sketch
            .as_ref()
            .and_then(|e| self.part.sketch_mut(e.id));
        let mut result = None;
        if let Some(sketch) = sketch {
            if remove {
                if let Some(i) = stored {
                    sketch.remove_dim(i);
                }
            } else if let Some(new_driven) = driven_toggled {
                if stored.is_none() {
                    let i = sketch.store_dim(dim);
                    dim = sketch.dims[i];
                    de.dim = dim;
                    de.stored = Some(i);
                    if let Some(place) = place {
                        sketch.set_dim_place(dim, place);
                    }
                }
                sketch.set_driven(dim, new_driven);
                sketch.solve_relations(&[]);
            } else if let (Some(relation), Some((a, b))) = (relation, pair) {
                result = Some(sketch.apply_relation(a, b, relation));
            } else if apply {
                match stored {
                    Some(i) => {
                        let was_driven = sketch.is_driven(&sketch.dims[i]);
                        let old = std::mem::replace(&mut sketch.dims[i], dim);
                        sketch.rekey_dim_place(old, dim);
                        if was_driven {
                            sketch.set_driven(old, false);
                            sketch.set_driven(dim, true);
                        }
                    }
                    None => {
                        let i = sketch.store_dim(dim);
                        dim = sketch.dims[i];
                        if let Some(place) = place {
                            sketch.set_dim_place(dim, place);
                        }
                    }
                }
                if !text.is_empty() {
                    if driven {
                        sketch.set_driven(dim, false);
                    }
                    result = Some(match parse_number(&text) {
                        Some(v) => sketch.set_dim(&dim, (v * 100.0).round() / 100.0),
                        _ => Err("введите число".into()),
                    });
                }
            }
        }
        match result {
            Some(Ok(())) => self.status.clear(),
            Some(Err(e)) => self.status = format!("Размер не изменён: {e}"),
            None => {}
        }
        if close {
            self.dim_edit = None;
            if let Some(e) = &mut self.sketch {
                e.dim_first = None;
            }
        }
    }
}

/// Автоматическая привязка `Coincident` для точки фигуры при рисовании.
fn bind_sketch_point(sketch: &mut Sketch, shape_idx: usize, pt_idx: usize, target: Option<Pick>) {
    let Some(pk) = target else { return };
    let self_pick = match sketch.shapes.get(shape_idx) {
        Some(SketchShape::Circle { .. }) => Pick::Ref(DimRef::Circle(shape_idx)),
        _ => Pick::Ref(DimRef::Point(shape_idx, pt_idx)),
    };
    if pk == self_pick {
        return;
    }
    if let Pick::Ref(DimRef::Point(ts, _)) = pk {
        if ts == shape_idx {
            return;
        }
    }
    if let Pick::Ref(DimRef::Segment(ts, seg)) = pk {
        if ts == shape_idx {
            let n = sketch.shapes.get(shape_idx).map_or(0, |s| s.points().len());
            if seg == pt_idx || (n > 0 && (seg + 1) % n == pt_idx) {
                return;
            }
        }
    }
    let _ = sketch.align(pk, self_pick, Relation::Coincident);
}

/// Добавляет независимый 2-точечный отрезок в цепочке `Tool::Line`, связывая его концы через `Coincident`.
fn push_line_segment(sketch: &mut Sketch, edit: &mut SketchEdit, p: DVec2, snap_pk: Option<Pick>) {
    let Some(mut lc) = edit.line_chain else {
        edit.line_chain = Some(LineChain {
            tip: p,
            tip_pick: snap_pk,
            origin: p,
            origin_pick: snap_pk,
        });
        edit.line_segments.clear();
        return;
    };
    if (p - lc.tip).length() <= MIN_SIZE {
        return;
    }
    let closing = edit.line_segments.len() >= 2 && (p - lc.origin).length() < 1e-9;
    let ci = sketch.shapes.len();
    sketch.shapes.push(SketchShape::Path {
        points: vec![
            PathPoint {
                id: 0,
                x: lc.tip.x,
                y: lc.tip.y,
                bulge: 0.0,
                construction: edit.construction_mode,
                ..Default::default()
            },
            PathPoint {
                id: 0,
                x: p.x,
                y: p.y,
                bulge: 0.0,
                construction: edit.construction_mode,
                ..Default::default()
            },
        ],
        closed: false,
    });
    bind_sketch_point(sketch, ci, 0, lc.tip_pick);
    let end_pick = if closing {
        snap_pk.or(lc.origin_pick)
    } else {
        snap_pk
    };
    bind_sketch_point(sketch, ci, 1, end_pick);
    if edit.line_segments.is_empty() && lc.origin_pick.is_none() {
        lc.origin_pick = Some(Pick::Ref(DimRef::Point(ci, 0)));
    }
    edit.line_segments.push(ci);
    edit.selected = Some(ci);
    if closing {
        edit.stop_chain();
    } else {
        lc.tip = p;
        lc.tip_pick = Some(Pick::Ref(DimRef::Point(ci, 1)));
        edit.line_chain = Some(lc);
    }
}

/// Удаляет только последний отрезок текущей цепочки `Tool::Line`, возвращая курсор к предыдущей точке.
fn pop_last_line_segment(sketch: &mut Sketch, edit: &mut SketchEdit) {
    let Some(mut lc) = edit.line_chain else {
        return;
    };
    let Some(last_ci) = edit.line_segments.pop() else {
        edit.stop_chain();
        return;
    };
    sketch.remove_shape(last_ci);
    for s in &mut edit.line_segments {
        *s -= usize::from(*s > last_ci);
    }
    if let Some(&prev_ci) = edit.line_segments.last() {
        if let Some(prev_end) = sketch
            .shapes
            .get(prev_ci)
            .and_then(|s| s.points().get(1).copied())
        {
            lc.tip = prev_end;
        }
        lc.tip_pick = Some(Pick::Ref(DimRef::Point(prev_ci, 1)));
        edit.selected = Some(prev_ci);
    } else {
        lc.tip = lc.origin;
        lc.tip_pick = lc.origin_pick;
        edit.selected = None;
    }
    edit.line_chain = Some(lc);
}

/// Параметры фигур эскиза в панели свойств. Возвращает (изменено, удалена фигура).
pub(super) fn shapes_ui(
    ui: &mut egui::Ui,
    sketch: &mut Sketch,
    selected: Option<usize>,
) -> (bool, bool) {
    let mut changed = false;
    let mut changed_shape = None;
    let mut remove = None;
    if sketch.shapes.is_empty() {
        ui.weak("В эскизе пока нет фигур.");
    }
    for i in 0..sketch.shapes.len() {
        let shape_locked = shape_has_any_lock(sketch, i);
        let mut toggle_shape_lock = false;
        let mut lock_toggle_point: Option<usize> = None;
        let shape = &mut sketch.shapes[i];
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                let title = match shape {
                    SketchShape::Rect { .. } => "Прямоугольник",
                    SketchShape::Circle { .. } => "Окружность",
                    SketchShape::Path { closed: true, .. } => "Контур",
                    SketchShape::Path {
                        points,
                        closed: false,
                    } if points.len() == 2
                        && points[0].bulge == 0.0
                        && !points[0].has_handles()
                        && !points[1].has_handles() =>
                    {
                        "Отрезок"
                    }
                    SketchShape::Path { closed: false, .. } => "Контур (не замкнут)",
                };
                if selected == Some(i) {
                    ui.colored_label(SELECT_COLOR, title);
                } else {
                    ui.strong(title);
                }
                if ui
                    .small_button(if shape_locked { "🔓" } else { "🔒" })
                    .on_hover_text(if shape_locked {
                        "Снять замок с фигуры"
                    } else {
                        "Зафиксировать фигуру (замок)"
                    })
                    .clicked()
                {
                    toggle_shape_lock = true;
                }
                if ui.small_button("Удалить").clicked() {
                    remove = Some(i);
                }
            });
            egui::Grid::new(("shape", i)).num_columns(2).show(ui, |ui| {
                let mut row =
                    |ui: &mut egui::Ui, label: &str, v: &mut f64, min: f64, enabled: bool| {
                        ui.label(label);
                        let drag = drag_value(v)
                            .speed(0.25)
                            .range(min..=1.0e5)
                            .max_decimals(1)
                            .suffix(" мм");
                        if ui.add_enabled(enabled, drag).changed() {
                            changed = true;
                            changed_shape = Some(i);
                        }
                        ui.end_row();
                    };
                match shape {
                    SketchShape::Rect { x, y, w, h } => {
                        row(ui, "Ширина", w, MIN_SIZE, !shape_locked);
                        row(ui, "Высота", h, MIN_SIZE, !shape_locked);
                        row(ui, "X угла", x, -1.0e5, !shape_locked);
                        row(ui, "Y угла", y, -1.0e5, !shape_locked);
                    }
                    SketchShape::Circle { cx, cy, r } => {
                        let mut d = *r * 2.0;
                        row(ui, "Диаметр", &mut d, MIN_SIZE, !shape_locked);
                        *r = d / 2.0;
                        row(ui, "X центра", cx, -1.0e5, !shape_locked);
                        row(ui, "Y центра", cy, -1.0e5, !shape_locked);
                    }
                    SketchShape::Path { points, .. } => {
                        for (pi, p) in points.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                if ui
                                    .small_button("🔒")
                                    .on_hover_text("Переключить замочек вершины")
                                    .clicked()
                                {
                                    lock_toggle_point = Some(pi);
                                }
                                ui.label(format!("Точка {} — X", pi + 1));
                            });
                            let drag_x = drag_value(&mut p.x)
                                .speed(0.25)
                                .range(-1.0e5..=1.0e5)
                                .max_decimals(1)
                                .suffix(" мм");
                            if ui.add_enabled(!shape_locked, drag_x).changed() {
                                changed = true;
                                changed_shape = Some(i);
                            }
                            ui.end_row();
                            ui.label(format!("Точка {} — Y", pi + 1));
                            let drag_y = drag_value(&mut p.y)
                                .speed(0.25)
                                .range(-1.0e5..=1.0e5)
                                .max_decimals(1)
                                .suffix(" мм");
                            if ui.add_enabled(!shape_locked, drag_y).changed() {
                                changed = true;
                                changed_shape = Some(i);
                            }
                            ui.end_row();
                        }
                    }
                }
            });
        });
        if toggle_shape_lock {
            let n = sketch.shapes[i].points().len();
            if shape_locked {
                sketch.locks.retain(|r| !matches!(*r, DimRef::Point(s, _) | DimRef::Segment(s, _) | DimRef::Circle(s) if s == i));
            } else if matches!(sketch.shapes[i], SketchShape::Circle { .. }) {
                sketch.set_lock(DimRef::Circle(i), true);
            } else {
                for pi in 0..n {
                    sketch.set_lock(DimRef::Point(i, pi), true);
                }
            }
            sketch.solve_relations(&[]);
        } else if let Some(pi) = lock_toggle_point {
            sketch.toggle_lock(DimRef::Point(i, pi));
            sketch.solve_relations(&[]);
        }
    }
    if let Some(si) = changed_shape {
        let pinned = unlocked_shape_points(sketch, si);
        sketch.solve_relations(&pinned);
    }
    if let Some(i) = remove {
        sketch.remove_shape(i);
        changed = true;
    }
    (changed, remove.is_some())
}

/// Стрелка с остриём в `tip`; `dir` — единичное направление движения к острию.
fn arrow(painter: &Painter, tip: Pos2, dir: Vec2, color: Color32) {
    let back = tip - dir * 9.0;
    let side = Vec2::new(-dir.y, dir.x) * 3.2;
    painter.add(egui::Shape::convex_polygon(
        vec![tip, back + side, back - side],
        color,
        Stroke::NONE,
    ));
}

fn unit(v: Vec2, fallback: Vec2) -> Vec2 {
    if v.length() > 1e-3 {
        v.normalized()
    } else {
        fallback
    }
}

/// Рисует размер, как в SolidWorks: выносные линии, размерная линия со стрелками там, куда её поставил
/// пользователь (`place`), выноска для радиуса и диаметра, дуга для угла. Запоминает область подписи.
#[allow(clippy::too_many_arguments)]
fn draw_dim(
    painter: &Painter,
    cam: &Camera,
    rect: Rect,
    plane: &Plane,
    sketch: &Sketch,
    dim: &Dim,
    place: Option<DVec2>,
    index: usize,
    labels: &mut Vec<DimLabel>,
) {
    let Some(value) = sketch.dim_value(dim) else {
        return;
    };
    let to_screen = |p: DVec2| cam.project(rect, plane.to_world(p));
    let px = 1.0 / cam.scale;
    let is_driven = sketch.is_driven(dim);
    let is_conflict = index != usize::MAX && sketch.conflict_dims.contains(&index);
    let color = if is_conflict {
        ERROR_COLOR
    } else if is_driven {
        Color32::from_gray(145)
    } else {
        Color32::from_gray(200)
    };
    let stroke = Stroke::new(1.0, color);
    let anchor = |r: DimRef| -> Option<DVec2> {
        let o = sketch.ref_outline(r);
        match o.len() {
            0 => None,
            1 => Some(o[0]),
            2 => Some((o[0] + o[1]) * 0.5),
            n => Some(o[n / 2]),
        }
    };
    let linear = |a: DVec2, b: DVec2, dir: DVec2, at: DVec2| -> Pos2 {
        let perp = DVec2::new(-dir.y, dir.x);
        let p1 = a + perp * (at - a).dot(perp);
        let p2 = b + perp * (at - b).dot(perp);
        let (sa, sb, s1, s2) = (to_screen(a), to_screen(b), to_screen(p1), to_screen(p2));
        for (from, to) in [(sa, s1), (sb, s2)] {
            let d = to - from;
            if d.length() > 1.0 {
                let u = d.normalized();
                painter.line_segment([from + u * 3.0, to + u * 4.0], stroke);
            }
        }
        let l = s2 - s1;
        let u = unit(l, Vec2::X);
        if l.length() >= 26.0 {
            painter.line_segment([s1, s2], stroke);
            arrow(painter, s1, -u, color);
            arrow(painter, s2, u, color);
        } else {
            painter.line_segment([s1 - u * 16.0, s1], stroke);
            painter.line_segment([s2, s2 + u * 16.0], stroke);
            arrow(painter, s1, u, color);
            arrow(painter, s2, -u, color);
        }
        s1 + l * 0.5
    };
    let side = |dir: DVec2| DVec2::new(-dir.y, dir.x) * 20.0 * px;
    let (pos, text) = match *dim {
        Dim::Distance(a, b, mode) => {
            let (Some(pa), Some(pb)) = (anchor(a), anchor(b)) else {
                return;
            };
            let fallback = if mode == DimMode::Vertical {
                DVec2::Y
            } else {
                DVec2::X
            };
            let dir = sketch
                .dim_span(dim)
                .map(|(from, to)| to - from)
                .filter(|d| d.length() > 1e-9)
                .map_or(fallback, |d| d.normalize());
            let at = place.unwrap_or_else(|| (pa + pb) * 0.5 + side(dir));
            (linear(pa, pb, dir, at), fmt_mm(value))
        }
        Dim::Angle(a, b) => {
            let (oa, ob) = (sketch.ref_outline(a), sketch.ref_outline(b));
            let ends = |o: &[DVec2]| (o.len() >= 2).then(|| (o[0], o[o.len() - 1]));
            let arc = (|| -> Option<Pos2> {
                let (a0, a1) = ends(&oa)?;
                let da = (a1 - a0).normalize();
                if b == DimRef::Origin {
                    let v = a0;
                    let db = DVec2::X;
                    let radius = place.map_or(40.0 * px, |p| (p - v).length()).max(12.0 * px);
                    let ref_end = v + db * (radius * 1.15);
                    let ref_line = [to_screen(v), to_screen(ref_end)];
                    painter.extend(egui::Shape::dashed_line(
                        &ref_line,
                        Stroke::new(1.0, color.gamma_multiply(0.75)),
                        5.0,
                        4.0,
                    ));
                    let delta = db.perp_dot(da).atan2(db.dot(da));
                    if delta.abs() < 1e-4 {
                        return Some(to_screen(v + db * radius) + Vec2::new(0.0, -14.0));
                    }
                    let pts: Vec<Pos2> = (0..=24)
                        .map(|k| {
                            let (sin, cos) = (delta * k as f64 / 24.0).sin_cos();
                            let dir = DVec2::new(db.x * cos - db.y * sin, db.x * sin + db.y * cos);
                            to_screen(v + dir * radius)
                        })
                        .collect();
                    painter.line(pts.clone(), stroke);
                    arrow(painter, pts[0], unit(pts[0] - pts[1], Vec2::X), color);
                    arrow(painter, pts[24], unit(pts[24] - pts[23], Vec2::X), color);
                    return Some(pts[12]);
                }
                let (b0, b1) = ends(&ob)?;
                let (d1, d2) = (a1 - a0, b1 - b0);
                let cross = d1.perp_dot(d2);
                if cross.abs() < 1e-9 {
                    return None;
                }
                let v = a0 + d1 * ((b0 - a0).perp_dot(d2) / cross);
                let db = d2.normalize();
                let bisector = ((a0 + a1) * 0.5 - v).normalize_or_zero()
                    + ((b0 + b1) * 0.5 - v).normalize_or_zero();
                let guess = if bisector.length() > 1e-9 {
                    bisector.normalize()
                } else {
                    da
                };
                let u = place
                    .map(|p| p - v)
                    .filter(|d| d.length() > 1e-9)
                    .map_or(guess, |d| d.normalize());
                let wanted = value.to_radians();
                let pairs: Vec<(DVec2, DVec2)> = [(da, db), (-da, -db), (da, -db), (-da, db)]
                    .into_iter()
                    .filter(|(s1, s2)| (s1.dot(*s2).clamp(-1.0, 1.0).acos() - wanted).abs() < 0.01)
                    .collect();
                let inside = |&&(s1, s2): &&(DVec2, DVec2)| {
                    let c = s1.perp_dot(s2);
                    s1.perp_dot(u) * c > 0.0 && u.perp_dot(s2) * c > 0.0
                };
                let (s1, s2) = *pairs.iter().find(inside).or(pairs.first())?;
                let radius = place.map_or(40.0 * px, |p| (p - v).length()).max(12.0 * px);
                let delta = s1.perp_dot(s2).atan2(s1.dot(s2));
                let pts: Vec<Pos2> = (0..=24)
                    .map(|k| {
                        let (sin, cos) = (delta * k as f64 / 24.0).sin_cos();
                        let dir = DVec2::new(s1.x * cos - s1.y * sin, s1.x * sin + s1.y * cos);
                        to_screen(v + dir * radius)
                    })
                    .collect();
                painter.line(pts.clone(), stroke);
                arrow(painter, pts[0], unit(pts[0] - pts[1], Vec2::X), color);
                arrow(painter, pts[24], unit(pts[24] - pts[23], Vec2::X), color);
                Some(pts[12])
            })();
            let pos = arc.unwrap_or_else(|| {
                let pts: Vec<Pos2> = oa.iter().chain(&ob).map(|p| to_screen(*p)).collect();
                let sum = pts.iter().fold(Vec2::ZERO, |acc, p| acc + p.to_vec2());
                let center = (sum / pts.len().max(1) as f32).to_pos2();
                match place.map(to_screen) {
                    Some(at) => {
                        painter.line_segment([center, at], stroke);
                        at
                    }
                    None => center,
                }
            });
            (pos, format!("{}°", fmt_mm(value)))
        }
        Dim::Size(r) => {
            let o = sketch.ref_outline(r);
            if o.len() == 2 {
                let (a, b) = (o[0], o[1]);
                let dir = if (b - a).length() > 1e-9 {
                    (b - a).normalize()
                } else {
                    DVec2::X
                };
                let at = place.unwrap_or_else(|| (a + b) * 0.5 + side(dir));
                (linear(a, b, dir, at), fmt_mm(value))
            } else if o.len() > 2 {
                let centroid = o.iter().fold(DVec2::ZERO, |sum, p| sum + *p) / o.len() as f64;
                let is_circle = matches!(r, DimRef::Circle(_));
                let tip = match place {
                    Some(at) => *o
                        .iter()
                        .min_by(|x, y| (**x - at).length().total_cmp(&(**y - at).length()))
                        .unwrap(),
                    None => o[if is_circle { o.len() / 8 } else { o.len() / 2 }],
                };
                let outward = (tip - centroid).try_normalize().unwrap_or(DVec2::X);
                let at = place.unwrap_or(tip + outward * 28.0 * px);
                let (st, sa) = (to_screen(tip), to_screen(at));
                painter.line_segment([st, sa], stroke);
                arrow(painter, st, unit(st - sa, Vec2::X), color);
                let prefix = if is_circle { "Ø" } else { "R" };
                (sa, format!("{prefix}{}", fmt_mm(value)))
            } else {
                return;
            }
        }
    };
    let text = if is_driven { format!("({text})") } else { text };
    let text_color = if is_conflict {
        ERROR_COLOR
    } else if is_driven {
        Color32::from_gray(185)
    } else {
        Color32::WHITE
    };
    let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), text_color);
    let r = Align2::CENTER_CENTER.anchor_size(pos, galley.size());
    painter.rect_filled(
        r.expand2(Vec2::new(4.0, 2.0)),
        3.0,
        Color32::from_rgba_unmultiplied(20, 24, 32, 230),
    );
    painter.galley(r.min, galley, text_color);
    labels.push(DimLabel {
        rect: r,
        dim: *dim,
        index,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Plane;

    #[test]
    fn sequential_line_segments_are_independent_and_delete_individually() {
        let mut sketch = Sketch::new(Plane::TOP, Vec::new());
        let mut edit = SketchEdit::new(1);

        // Рисуем подряд 4 точки -> 3 независимых отрезка: (0,0)-(10,0), (10,0)-(10,8), (10,8)-(0,8).
        for pt in [
            DVec2::new(0.0, 0.0),
            DVec2::new(10.0, 0.0),
            DVec2::new(10.0, 8.0),
            DVec2::new(0.0, 8.0),
        ] {
            push_line_segment(&mut sketch, &mut edit, pt, None);
        }
        assert_eq!(
            sketch.shapes.len(),
            3,
            "каждый отрезок должен быть отдельной фигурой"
        );
        assert!(sketch
            .shapes
            .iter()
            .all(|s| !s.is_closed() && s.points().len() == 2));
        assert_eq!(edit.selected, Some(2));
        assert_eq!(
            sketch
                .relations
                .iter()
                .filter(|r| r.kind == Relation::Coincident)
                .count(),
            2
        );

        // Удаляем последний отрезок через pop_last_line_segment — первые два остаются, курсор возвращается в (10, 8).
        pop_last_line_segment(&mut sketch, &mut edit);
        assert_eq!(sketch.shapes.len(), 2);
        assert_eq!(edit.selected, Some(1));
        assert_eq!(edit.line_chain.unwrap().tip, DVec2::new(10.0, 8.0));

        // Дорисовываем 3-й и 4-й замыкающий отрезок в (0, 0): цепочка замыкается и сбрасывается.
        push_line_segment(&mut sketch, &mut edit, DVec2::new(0.0, 8.0), None);
        push_line_segment(&mut sketch, &mut edit, DVec2::new(0.0, 0.0), None);
        assert!(edit.line_chain.is_none());
        assert_eq!(sketch.shapes.len(), 4);
        assert_eq!(
            sketch.extract_regions().len(),
            1,
            "4 независимых отрезка образуют замкнутую область"
        );

        // Удаление одного выбранного отрезка убирает только его, не затрагивая остальные 3.
        sketch.remove_shape(1);
        assert_eq!(sketch.shapes.len(), 3);
        assert!(sketch.extract_regions().is_empty());
    }

    #[test]
    fn nearby_points_bind_coincident_and_narrow_sketch_uses_02_grid() {
        // 1. При постановке нового отрезка рядом с концом существующего (через Pick) ставится Coincident и контур замыкается.
        let mut sketch = Sketch::new(Plane::TOP, Vec::new());
        let mut edit = SketchEdit::new(1);
        push_line_segment(&mut sketch, &mut edit, DVec2::new(0.0, 0.0), None);
        push_line_segment(&mut sketch, &mut edit, DVec2::new(5.0, 0.0), None);
        push_line_segment(&mut sketch, &mut edit, DVec2::new(5.0, 5.0), None);
        edit.stop_chain();

        // Рисуем с задержкой новый отрезок от вершины второго, перетаскиваем/привязываем к началу первого:
        push_line_segment(
            &mut sketch,
            &mut edit,
            DVec2::new(5.0, 5.0),
            Some(Pick::Ref(DimRef::Point(1, 1))),
        );
        push_line_segment(
            &mut sketch,
            &mut edit,
            DVec2::new(0.0, 0.0),
            Some(Pick::Ref(DimRef::Point(0, 0))),
        );
        assert_eq!(sketch.shapes.len(), 3);
        assert!(sketch
            .relations
            .iter()
            .any(|r| r.kind == Relation::Coincident
                && r.a == DimRef::Point(0, 0)
                && r.b == DimRef::Point(2, 1)));
        assert_eq!(
            sketch.extract_regions().len(),
            1,
            "сцепленные отрезки должны образовывать замкнутую область"
        );

        // Перетаскивание свободной точки на соседнюю и сцепление через bind_sketch_point держит их вместе при решении.
        let mut sk2 = Sketch::new(Plane::TOP, Vec::new());
        sk2.shapes.push(SketchShape::Path {
            points: vec![
                PathPoint::new(DVec2::ZERO),
                PathPoint::new(DVec2::new(4.0, 0.0)),
            ],
            closed: false,
        });
        sk2.shapes.push(SketchShape::Path {
            points: vec![
                PathPoint::new(DVec2::new(4.05, 0.02)),
                PathPoint::new(DVec2::new(8.0, 2.0)),
            ],
            closed: false,
        });
        bind_sketch_point(&mut sk2, 1, 0, Some(Pick::Ref(DimRef::Point(0, 1))));
        assert!((sk2.shapes[1].points()[0] - DVec2::new(4.0, 0.0)).length() < 1e-9);

        // 2. Шаг сетки и привязки: при ширине < 10 мм шаг 1 мм заменяется на 0.2 мм.
        assert!((crate::app::viewport::grid_step_for_width(1.0, Some(9.5)) - 0.2).abs() < 1e-9);
        assert!((crate::app::viewport::grid_step_for_width(1.0, Some(10.0)) - 1.0).abs() < 1e-9);
        assert!((crate::app::viewport::grid_step_for_width(0.5, Some(5.0)) - 0.5).abs() < 1e-9);
    }
}
