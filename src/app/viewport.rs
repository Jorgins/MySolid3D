//! 3D-вид, навигация, выбор граней/рёбер/плоскостей, палитра материалов и работа с подложками.

use super::{
    draw_shape, fmt_mm, paint_region_fill, point_in_quad, screen_segment_distance, swatch, App,
    Selection, BASE_PLANES, ERROR_COLOR, PALETTE, PLANE_NAMES, SELECT_COLOR, SKETCH_COLOR,
};
use crate::model::{
    DatumPlane, DimRef, ExtrudeStart, Feature, FeatureKind, Material, Plane, SketchImage,
    SketchShape,
};
use crate::render::{DrawParams, ImageItem};
use crate::sketch::{
    arc_center, arc_mid, segment_points, shape_snap_points, SnapKind, SnapTargets,
    EXT_ARC_CENTER_BASE, EXT_MID_BASE, EXT_QUAD_BASE,
};
use eframe::egui::{
    self, Align2, Color32, FontId, Painter, PointerButton, Pos2, Rect, Stroke, Vec2,
};
use eframe::egui_glow;
use glam::{DVec2, DVec3};
use std::sync::Arc;

/// Выбирает шаг сетки и привязки: при ширине эскиза < 10 мм вместо стандартного шага 1 мм использует 0.2 мм.
pub(super) fn grid_step_for_width(base_step: f64, view_width_mm: Option<f64>) -> f64 {
    let base = base_step.max(0.1);
    if (base - 1.0).abs() < 1e-6 && view_width_mm.is_some_and(|w| w < 10.0) {
        0.2
    } else {
        base
    }
}

impl App {
    pub(super) fn add_image(&mut self) {
        let Some(id) = self.sketch.as_ref().map(|e| e.id) else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Картинка", &["png", "jpg", "jpeg"])
            .pick_file()
        else {
            return;
        };
        match image::image_dimensions(&path) {
            Ok((w, h)) if w > 0 && h > 0 => {
                // Полный путь — чтобы картинка находилась при открытии детали из другой папки.
                let path = std::path::absolute(&path).unwrap_or(path);
                let width = 100.0;
                let height = width * h as f64 / w as f64;
                if let Some(sketch) = self.part.sketch_mut(id) {
                    sketch.image = Some(SketchImage {
                        path: path.display().to_string(),
                        x: -width / 2.0,
                        y: -height / 2.0,
                        width,
                        opacity: 0.5,
                    });
                }
                self.status = "Картинка добавлена: инструментом «Выбрать» щёлкните по ней, тяните — сдвиг, угловые маркеры — размер (числа — в свойствах эскиза)".into();
            }
            Ok(_) => self.status = "В картинке нет пикселей".into(),
            Err(e) => self.status = format!("Не удалось прочитать картинку: {e}"),
        }
    }

    /// Текстура картинки-подложки (грузится один раз на путь) и отношение высоты к ширине.
    pub(super) fn image_texture(
        &mut self,
        ctx: &egui::Context,
        path: &str,
    ) -> Option<(egui::TextureId, f32)> {
        if !self.image_tex.contains_key(path) {
            let loaded = match image::open(path) {
                Ok(pic) => {
                    // Огромные картинки уменьшаем: текстуре хватает 2048 пикселей.
                    let pic = if pic.width().max(pic.height()) > 2048 {
                        pic.resize(2048, 2048, image::imageops::FilterType::Triangle)
                    } else {
                        pic
                    };
                    let rgba = pic.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    let tex = ctx.load_texture(
                        format!("sketch_image_{path}"),
                        color,
                        egui::TextureOptions::LINEAR,
                    );
                    Some((tex, rgba.height() as f32 / rgba.width() as f32))
                }
                Err(e) => {
                    self.status = format!("Не удалось открыть картинку {path}: {e}");
                    None
                }
            };
            self.image_tex.insert(path.to_string(), loaded);
        }
        self.image_tex
            .get(path)
            .and_then(|t| t.as_ref())
            .map(|(tex, aspect)| (tex.id(), *aspect))
    }

    /// Рисует подложку эскиза на его плоскости.
    pub(super) fn draw_image(
        &mut self,
        painter: &Painter,
        rect: Rect,
        img: &SketchImage,
        plane: &Plane,
    ) {
        let Some((tex, aspect)) = self.image_texture(painter.ctx(), &img.path) else {
            return;
        };
        let height = img.width * aspect as f64;
        let corner = |dx: f64, dy: f64| {
            self.cam
                .project(rect, plane.to_world(DVec2::new(img.x + dx, img.y + dy)))
        };
        let color = Color32::from_white_alpha((img.opacity.clamp(0.0, 1.0) * 255.0) as u8);
        let vertex = |pos: Pos2, u: f32, v: f32| egui::epaint::Vertex {
            pos,
            uv: Pos2::new(u, v),
            color,
        };
        let mut mesh = egui::Mesh::with_texture(tex);
        mesh.vertices.push(vertex(corner(0.0, height), 0.0, 0.0));
        mesh.vertices
            .push(vertex(corner(img.width, height), 1.0, 0.0));
        mesh.vertices.push(vertex(corner(img.width, 0.0), 1.0, 1.0));
        mesh.vertices.push(vertex(corner(0.0, 0.0), 0.0, 1.0));
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));
    }

    /// Пока выбрана бобышка, вращение, спираль или вырез — показываем ограниченные области и ось операции.
    fn draw_regions(&self, painter: &Painter, rect: Rect, hover_pos: Option<Pos2>) {
        let Selection::Feature(id) = self.selection else {
            return;
        };
        let (sketch, axis_3d, extrude_start) = match self.part.feature(id).map(|f| &f.kind) {
            Some(
                FeatureKind::Boss { sketch, start, .. }
                | FeatureKind::ThinBoss { sketch, start, .. }
                | FeatureKind::Cut { sketch, start, .. },
            ) => (*sketch, None, Some(*start)),
            Some(FeatureKind::Revolve { sketch, axis, .. }) => {
                let ax = self
                    .part
                    .sketch(*sketch)
                    .and_then(|sk| self.part.revolve_axis_3d(Some(id), sk, *axis).ok());
                (*sketch, ax, None)
            }
            Some(FeatureKind::Helix { sketch, axis, .. }) => {
                let ax = self
                    .part
                    .sketch(*sketch)
                    .and_then(|sk| self.part.helix_axis_3d(Some(id), sk, *axis).ok())
                    .map(|(o, d, _)| (o, d));
                (*sketch, ax, None)
            }
            Some(FeatureKind::Sweep {
                sketch,
                path_sketch,
                path_shape,
                ..
            }) => {
                if let Ok((psk, psh)) = self.part.sweep_path(Some(id), *path_sketch, *path_shape) {
                    draw_shape(
                        painter,
                        &self.cam,
                        rect,
                        &psk.plane,
                        psh,
                        Stroke::new(3.0, Color32::from_rgb(255, 195, 70)),
                    );
                }
                (*sketch, None, None)
            }
            _ => return,
        };
        let Some(sk) = self.part.sketch(sketch) else {
            return;
        };
        if let Some((o3, d3)) = axis_3d {
            let reach = self
                .mesh
                .bounds
                .map_or(40.0, |(lo, hi)| (hi - lo).length().max(25.0));
            let a = self.cam.project(rect, o3 - d3 * reach);
            let b = self.cam.project(rect, o3 + d3 * reach);
            painter.extend(egui::Shape::dashed_line(
                &[a, b],
                Stroke::new(1.8, Color32::from_rgb(255, 195, 70)),
                8.0,
                5.0,
            ));
        }
        let regs = sk.extract_regions();
        if regs.is_empty() {
            return;
        }
        let active = sk.active_region_indices(id, &regs);
        let hovered_pt = hover_pos.and_then(|p| self.cam.screen_to_plane(rect, p, &sk.plane));
        let hovered_reg = hovered_pt.and_then(|pt| regs.iter().position(|r| r.contains_point(pt)));
        for (ri, r) in regs.iter().enumerate() {
            let is_active = active.contains(&ri);
            let is_hovered = self.region_hover == Some(ri) || hovered_reg == Some(ri);
            let fill = if is_hovered {
                Color32::from_rgba_unmultiplied(255, 225, 140, 110)
            } else if is_active {
                Color32::from_rgba_unmultiplied(255, 185, 70, 95)
            } else if regs.len() > 1 {
                Color32::from_rgba_unmultiplied(120, 170, 255, 22)
            } else {
                Color32::TRANSPARENT
            };
            let stroke = if is_hovered {
                Stroke::new(3.0, Color32::WHITE)
            } else if is_active {
                Stroke::new(2.2, SELECT_COLOR)
            } else {
                Stroke::new(1.2, Color32::from_gray(140))
            };
            let outer_s: Vec<Pos2> = r
                .outer_poly
                .iter()
                .map(|q| self.cam.project(rect, sk.plane.to_world(*q)))
                .collect();
            let holes_s: Vec<Vec<Pos2>> = r
                .hole_polys
                .iter()
                .map(|hp| {
                    hp.iter()
                        .map(|q| self.cam.project(rect, sk.plane.to_world(*q)))
                        .collect()
                })
                .collect();
            if fill != Color32::TRANSPARENT {
                paint_region_fill(painter, &outer_s, &holes_s, fill, stroke);
            } else {
                painter.add(egui::Shape::closed_line(outer_s, stroke));
            }
        }
        // Если задано смещение стартовой плоскости (на размер или до вершины) — показываем сдвинутый контур и опорную вершину.
        if let Some(start) = extrude_start {
            let start_off = start.resolve_offset(&sk.plane).unwrap_or(0.0);
            let teal = Color32::from_rgb(120, 225, 210);
            if start_off.abs() > 1e-6 {
                let shifted = sk.plane.shifted(start_off);
                let dashed_stroke = Stroke::new(1.8, teal);
                for &ri in &active {
                    let Some(r) = regs.get(ri) else { continue };
                    let pts: Vec<Pos2> = r
                        .outer_poly
                        .iter()
                        .map(|q| self.cam.project(rect, shifted.to_world(*q)))
                        .collect();
                    if pts.len() >= 2 {
                        painter.extend(egui::Shape::dashed_line(&pts, dashed_stroke, 7.0, 4.0));
                    }
                }
            }
            if let ExtrudeStart::Vertex(Some(pt)) = start {
                let s_pt = self.cam.project(rect, pt);
                let on_start =
                    sk.plane.to_world(sk.plane.to_local(pt)) + sk.plane.normal() * start_off;
                let s_on = self.cam.project(rect, on_start);
                painter.extend(egui::Shape::dashed_line(
                    &[s_pt, s_on],
                    Stroke::new(1.4, teal.gamma_multiply(0.8)),
                    5.0,
                    4.0,
                ));
                painter.circle_filled(s_pt, 5.0, teal);
                painter.circle_stroke(s_pt, 7.5, Stroke::new(1.5, Color32::WHITE));
            }
        }
    }

    /// Проверяет попадание клика по ограниченной области эскиза выбранной бобышки/выреза.
    fn try_click_region(&mut self, rect: Rect, pos: Pos2) -> bool {
        let Selection::Feature(op_id) = self.selection else {
            return false;
        };
        let Some(
            FeatureKind::Boss { sketch, .. }
            | FeatureKind::ThinBoss { sketch, .. }
            | FeatureKind::Revolve { sketch, .. }
            | FeatureKind::Helix { sketch, .. }
            | FeatureKind::Sweep { sketch, .. }
            | FeatureKind::Cut { sketch, .. },
        ) = self.part.feature(op_id).map(|f| &f.kind)
        else {
            return false;
        };
        let sk_id = *sketch;
        let Some(plane) = self.part.sketch(sk_id).map(|s| s.plane) else {
            return false;
        };
        let Some(pt2) = self.cam.screen_to_plane(rect, pos, &plane) else {
            return false;
        };
        let toggled = self
            .part
            .sketch_mut(sk_id)
            .is_some_and(|sk| sk.toggle_region_anchor(op_id, pt2));
        if toggled {
            self.dirty = true;
        }
        toggled
    }

    /// Картинки эскизов на 3D-виде рисуются в сцене OpenGL (редактируемый эскиз рисует сам режим эскиза):
    /// так деталь, вытянутая перед рисунком, его закрывает. В видеокарту загружается только при изменении набора.
    pub(super) fn sync_gl_images(&mut self, frame: &eframe::Frame) {
        let editing = self.sketch.as_ref().map(|e| e.id);
        let wanted: Vec<(SketchImage, Plane)> = self
            .part
            .features
            .iter()
            .filter(|f| Some(f.id) != editing)
            .filter_map(|f| match &f.kind {
                FeatureKind::Sketch(s) => s.image.clone().map(|i| (i, s.plane)),
                _ => None,
            })
            .collect();
        let key = format!("{wanted:?}");
        if key == self.gl_images_key {
            return;
        }
        let mut items = Vec::new();
        for (img, plane) in &wanted {
            if !self.decoded_images.contains_key(&img.path) {
                let decoded = image::open(&img.path).ok().map(|pic| {
                    // Огромные картинки уменьшаем: текстуре хватает 2048 пикселей.
                    let pic = if pic.width().max(pic.height()) > 2048 {
                        pic.resize(2048, 2048, image::imageops::FilterType::Triangle)
                    } else {
                        pic
                    };
                    let rgba = pic.to_rgba8();
                    (rgba.width(), rgba.height(), Arc::new(rgba.into_raw()))
                });
                self.decoded_images.insert(img.path.clone(), decoded);
            }
            let Some((w, h, pixels)) = self.decoded_images.get(&img.path).and_then(|d| d.clone())
            else {
                continue;
            };
            let height = img.width * h as f64 / w as f64;
            let at = |dx: f64, dy: f64| {
                let p = plane.to_world(DVec2::new(img.x + dx, img.y + dy));
                [p.x as f32, p.y as f32, p.z as f32]
            };
            items.push(ImageItem {
                corners: [
                    at(0.0, 0.0),
                    at(img.width, 0.0),
                    at(img.width, height),
                    at(0.0, height),
                ],
                size: (w, h),
                rgba: pixels,
                alpha: img.opacity.clamp(0.0, 1.0),
            });
        }
        if let Some(gl) = frame.gl() {
            self.renderer.lock().unwrap().set_images(gl, &items);
            self.gl_images_key = key;
        }
    }

    pub(super) fn viewport(&mut self, ui: &mut egui::Ui) {
        let (resp, painter) =
            ui.allocate_painter(ui.available_size(), egui::Sense::click_and_drag());
        let rect = resp.rect;
        self.view_rect = rect;
        self.cam.flat = self.sketch.is_some();
        self.cam.min_dist = self
            .mesh
            .bounds
            .map_or(0.0, |(min, max)| (max - min).length() * 0.75);
        if self.need_fit {
            self.cam.fit(rect, self.mesh.bounds);
            self.need_fit = false;
        }

        // Навигация: средняя кнопка — вращение, правая (или Shift+средняя) — сдвиг, колесо — масштаб.
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.dragged_by(PointerButton::Middle) && !shift {
            self.cam.orbit(resp.drag_delta());
        } else if resp.dragged_by(PointerButton::Middle)
            || resp.dragged_by(PointerButton::Secondary)
        {
            self.cam.pan(resp.drag_delta());
        }
        if let Some(pos) = resp.hover_pos() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.cam.zoom(rect, pos, (scroll as f64 * 0.005).exp());
            }
        }

        // Фон — вертикальный градиент.
        let (top, bottom) = (Color32::from_rgb(58, 66, 82), Color32::from_rgb(24, 27, 34));
        let mut bg = egui::Mesh::default();
        bg.colored_vertex(rect.left_top(), top);
        bg.colored_vertex(rect.right_top(), top);
        bg.colored_vertex(rect.right_bottom(), bottom);
        bg.colored_vertex(rect.left_bottom(), bottom);
        bg.add_triangle(0, 1, 2);
        bg.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(bg));

        // Выбор граней (только вне эскиза и вне создания вспомогательной плоскости).
        let navigating = resp.dragged();
        self.navigating = navigating;
        self.hover_face = None;
        self.hover_edge = None;
        if self.sketch.is_none()
            && self.plane_create.is_none()
            && self.pick_extrude_vertex.is_none()
        {
            if resp.secondary_clicked() {
                self.datum_menu = match self.pick_datum_plane(rect, resp.interact_pointer_pos()) {
                    Some(Selection::Feature(pid)) => Some(pid),
                    _ => None,
                };
            }
            resp.context_menu(|ui| {
                let Some(pid) = self.datum_menu else {
                    ui.close();
                    return;
                };
                let Some(FeatureKind::Plane(dp)) = self.part.feature_mut(pid).map(|f| &mut f.kind)
                else {
                    self.datum_menu = None;
                    ui.close();
                    return;
                };
                if ui
                    .button(if dp.visible {
                        "Скрыть плоскость"
                    } else {
                        "Показать плоскость"
                    })
                    .clicked()
                {
                    dp.visible = !dp.visible;
                    self.datum_menu = None;
                    ui.close();
                }
                if ui.button("Создать эскиз на плоскости").clicked() {
                    self.selection = Selection::Feature(pid);
                    self.start_sketch();
                    self.datum_menu = None;
                    ui.close();
                }
            });
            if let Some(pos) = resp.hover_pos().filter(|_| !navigating) {
                let (o, d) = self.cam.ray(rect, pos);
                let hit = self.mesh.pick_hit(o, d);
                // Ребро рядом с курсором важнее грани под ним.
                self.hover_edge = self.pick_edge(rect, pos);
                if self.hover_edge.is_none() {
                    self.hover_face = hit.map(|(face, _)| face);
                }
            }
            let mut clicked_region = false;
            if resp.clicked() {
                clicked_region = resp
                    .interact_pointer_pos()
                    .is_some_and(|p| self.try_click_region(rect, p));
                if !clicked_region {
                    let ctrl = ui.input(|i| i.modifiers.command);
                    self.selection = match (self.hover_edge, self.hover_face) {
                        (Some(e), _) => {
                            let mut list = match &self.selection {
                                Selection::Edges(list) if ctrl => list.clone(),
                                _ => vec![],
                            };
                            match list.iter().position(|&i| i == e) {
                                Some(at) => drop(list.remove(at)),
                                None => list.push(e),
                            }
                            if list.is_empty() {
                                Selection::None
                            } else {
                                Selection::Edges(list)
                            }
                        }
                        (None, Some(f)) if ctrl => {
                            let mut list = match &self.selection {
                                Selection::Face(i) => vec![*i],
                                Selection::Faces(list) => list.clone(),
                                _ => vec![],
                            };
                            match list.iter().position(|&i| i == f) {
                                Some(at) => drop(list.remove(at)),
                                None => list.push(f),
                            }
                            match list.len() {
                                0 => Selection::None,
                                1 => Selection::Face(list[0]),
                                _ => Selection::Faces(list),
                            }
                        }
                        (None, Some(f)) => Selection::Face(f),
                        (None, None) => self
                            .pick_datum_plane(rect, resp.interact_pointer_pos())
                            .unwrap_or_else(|| {
                                self.pick_base_plane(rect, resp.interact_pointer_pos())
                            }),
                    };
                }
            }
            if resp.double_clicked()
                && !clicked_region
                && self.hover_edge.is_none()
                && self.hover_face.is_none()
            {
                let picked = self
                    .pick_datum_plane(rect, resp.interact_pointer_pos())
                    .unwrap_or_else(|| self.pick_base_plane(rect, resp.interact_pointer_pos()));
                if matches!(picked, Selection::Plane(_))
                    || matches!(picked, Selection::Feature(pid) if self.part.datum_plane(pid).is_some())
                {
                    self.selection = picked;
                    self.start_sketch();
                }
            }
        }

        // Тело — через OpenGL.
        let depth_range = match self.mesh.bounds {
            Some((min, max)) => {
                ((min + max) * 0.5 - self.cam.target).length() + (max - min).length() + 10.0
            }
            None => 1000.0,
        };
        let params = DrawParams {
            view_proj: self.cam.view_proj(rect, depth_range),
            normal_mat: self.cam.normal_matrix(),
            viewport: [rect.width(), rect.height()],
            mode: self.render_mode,
        };
        let hover_face = self.hover_face;
        let selected_faces: Vec<usize> = match &self.selection {
            Selection::Face(i) => vec![*i],
            Selection::Faces(list) => list.clone(),
            _ => vec![],
        };
        let hover_edge = self.hover_edge;
        let selected_edges: Vec<usize> = match &self.selection {
            Selection::Edges(list) => list.clone(),
            _ => vec![],
        };
        let feature_hl = match self.selection {
            Selection::Feature(id) => self
                .part
                .feature_side_faces(id, &self.mesh)
                .unwrap_or_default(),
            _ => (Vec::new(), false),
        };
        let mesh = self.mesh.clone();
        let renderer = self.renderer.clone();
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_info, painter| {
                let gl = painter.gl();
                let mut r = renderer.lock().unwrap();
                r.sync_face_highlights(
                    gl,
                    hover_face,
                    &selected_faces,
                    (&feature_hl.0, feature_hl.1),
                );
                r.sync_edge_highlights(gl, &mesh, hover_edge, &selected_edges);
                r.paint(gl, &params);
            })),
        });

        self.draw_regions(&painter, rect, resp.hover_pos());
        // Ребро под курсором: его длина рядом с курсором.
        if let (Some(i), Some(pos)) = (self.hover_edge, resp.hover_pos()) {
            if let Some(edge) = self.mesh.edges.get(i) {
                let len: f64 = edge.points.windows(2).map(|w| (w[1] - w[0]).length()).sum();
                let galley = painter.layout_no_wrap(
                    format!("Длина {} мм", fmt_mm(len)),
                    FontId::proportional(13.0),
                    Color32::WHITE,
                );
                let at = pos + Vec2::new(14.0, 14.0);
                painter.rect_filled(
                    Rect::from_min_size(at, galley.size()).expand(4.0),
                    4.0,
                    Color32::from_black_alpha(190),
                );
                painter.galley(at, galley, Color32::WHITE);
            }
        }
        self.draw_errors(&painter, rect);
        let selected_plane = if self.sketch.is_none() && !self.mesh.indices.is_empty() {
            match self.selection {
                Selection::Plane(i) => BASE_PLANES.get(i).copied(),
                Selection::Feature(pid) => self
                    .part
                    .datum_plane(pid)
                    .filter(|dp| dp.visible)
                    .map(|dp| dp.plane),
                _ => None,
            }
        } else {
            None
        };
        let preview_section = selected_plane.map(|pl| (pl, self.plane_section(pl)));
        self.draw_base_planes(&painter, rect);
        self.draw_datum_planes(&painter, rect);
        if let Some((pl, sec)) = preview_section {
            let hatch_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(145, 205, 255, 70));
            for (a, b) in sec.hatch_lines {
                painter.line_segment(
                    [
                        self.cam.project(rect, pl.to_world(a)),
                        self.cam.project(rect, pl.to_world(b)),
                    ],
                    hatch_stroke,
                );
            }
            let edge_stroke = Stroke::new(1.7, Color32::from_rgba_unmultiplied(145, 215, 255, 210));
            for (a, b) in sec.edges {
                painter.line_segment(
                    [
                        self.cam.project(rect, pl.to_world(a)),
                        self.cam.project(rect, pl.to_world(b)),
                    ],
                    edge_stroke,
                );
            }
        }
        self.draw_sketches(&painter, rect);
        if let Some(mut edit) = self.sketch.take() {
            if !self.sketch_mode(ui, &resp, &painter, rect, &mut edit) {
                self.sketch = Some(edit);
            }
        }
        self.draw_axes(&painter, rect);
        self.plane_create_mode(ui, &resp, &painter, rect);
        self.extrude_vertex_pick_mode(ui, &resp, &painter, rect);
        self.dim_edit_popup(ui);
        if self.sketch.is_some() && super::exit_button(ui, rect) {
            self.exit_sketch();
        }
        self.color_palette(ui, rect);
    }

    /// Панель цветов в углу вида: красит выбранную грань, а если грань не выбрана — деталь целиком.
    fn color_palette(&mut self, ui: &egui::Ui, rect: Rect) {
        if !self.show_palette || self.sketch.is_some() || self.mesh.indices.is_empty() {
            return;
        }
        let faces: Vec<(DVec3, DVec3)> = match &self.selection {
            Selection::Face(i) => self
                .mesh
                .faces
                .get(*i)
                .map(|f| (f.origin, f.normal))
                .into_iter()
                .collect(),
            Selection::Faces(list) => list
                .iter()
                .filter_map(|&i| self.mesh.faces.get(i))
                .map(|f| (f.origin, f.normal))
                .collect(),
            _ => vec![],
        };
        // Выбрали грань — по умолчанию красится она; сняли выбор — вся деталь. Переключатель решает вручную.
        if faces.is_empty() == self.had_faces {
            self.paint_part = faces.is_empty();
            self.had_faces = !faces.is_empty();
        }
        let part_mode = self.paint_part;
        let mut pick: Option<Option<[u8; 3]>> = None;
        let mut pick_material: Option<Material> = None;
        let mut set_glow: Option<f32> = None;
        let cur_glow = if part_mode {
            self.part.glow
        } else if let Some((pt, _)) = faces.first() {
            self.part.face_glow(*pt)
        } else {
            self.part.glow
        };
        let mut glowing = cur_glow > 0.001;
        let mut strength = if glowing {
            cur_glow
        } else {
            self.glow_strength
        };
        let mut first_swatch_x = 0.0f32;
        let mut mode = part_mode;
        egui::Area::new(egui::Id::unique("color_palette"))
            .fixed_pos(rect.left_top() + Vec2::splat(8.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.weak("Красить:");
                        if ui
                            .selectable_label(!mode, "Грань")
                            .on_hover_text("Выберите грань (Ctrl+щелчок — несколько) и цвет")
                            .clicked()
                        {
                            mode = false;
                        }
                        if ui
                            .selectable_label(mode, "Деталь")
                            .on_hover_text("Покрасить весь объект")
                            .clicked()
                        {
                            mode = true;
                        }
                        ui.separator();
                        first_swatch_x = ui.next_widget_position().x;
                        for c in PALETTE {
                            if swatch(ui, c) {
                                pick = Some(Some(c));
                            }
                        }
                        let tip = if part_mode {
                            "Вернуть стандартный цвет детали и всех граней"
                        } else {
                            "Вернуть выбранным граням цвет детали"
                        };
                        if ui.small_button("Сброс").on_hover_text(tip).clicked() {
                            pick = Some(None);
                        }
                        let arrow = if self.palette_open { "▴" } else { "▾" };
                        if ui
                            .small_button(arrow)
                            .on_hover_text("Переходные цвета между основными")
                            .clicked()
                        {
                            self.palette_open = !self.palette_open;
                        }
                        if ui
                            .small_button("✕")
                            .on_hover_text("Спрятать палитру")
                            .clicked()
                        {
                            self.show_palette = false;
                        }
                    });
                    if self.palette_open {
                        // Раскладушка: ряд ниже, и под щелью между двумя соседними цветами — их середина.
                        ui.horizontal(|ui| {
                            let half = (16.0 + ui.spacing().item_spacing.x) / 2.0;
                            ui.add_space(first_swatch_x - ui.next_widget_position().x + half);
                            for pair in PALETTE.windows(2) {
                                let mix = |k: usize| {
                                    ((pair[0][k] as u16 + pair[1][k] as u16 + 1) / 2) as u8
                                };
                                if swatch(ui, [mix(0), mix(1), mix(2)]) {
                                    pick = Some(Some([mix(0), mix(1), mix(2)]));
                                }
                            }
                        });
                    }
                    ui.set_max_width(540.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.weak("Материал:");
                        for m in Material::ALL {
                            let tip = match m {
                                Material::Plastic => "Матовый пластик (по умолчанию)",
                                Material::Metal => {
                                    "Шлифованный металл с направленной текстурой риски"
                                }
                                Material::PolishedMetal => {
                                    "Полированный зеркальный металл без текстуры"
                                }
                                Material::Glass => "Прозрачное бесцветное/лёгкое стекло",
                                Material::ColoredGlass => {
                                    "Цветное тонированное полупрозрачное стекло — цвет из палитры"
                                }
                                Material::Stone => "Матовый камень с крапом: цвет — оттенок камня",
                                Material::Wood => {
                                    "Дерево: волокна и годовые кольца с лёгким полуматовым лаком"
                                }
                                Material::Paper => "Бумага: мягкая матовая поверхность без бликов",
                                Material::Cardboard => {
                                    "Картон: матовая волокнистая текстура и лёгкая гофрировка"
                                }
                                Material::Porcelain => {
                                    "Фарфор: плотная цветная основа с глянцевой глазурью"
                                }
                                Material::Rubber => {
                                    "Резина: глубокий матовый материал с микрозерном"
                                }
                                Material::Leather => {
                                    "Кожа: крупнозернистая фактура с мягким сатиновым блеском"
                                }
                                Material::Fabric => {
                                    "Ткань: плетёная фактура нитей с мягким бархатистым краем"
                                }
                                Material::Fur => {
                                    "Мех: пушистая текстура ворса с мягкой объёмной подсветкой"
                                }
                                Material::Shagreen => {
                                    "Шагрень: выраженная пупырчатая фактура порошкового покрытия"
                                }
                            };
                            if ui
                                .add(
                                    egui::Button::new(m.name())
                                        .selected(part_mode && self.part.material == m),
                                )
                                .on_hover_text(tip)
                                .clicked()
                            {
                                pick_material = Some(m);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        let cb = ui.checkbox(&mut glowing, "Светящийся цвет").on_hover_text(
                            "Включает самосвечение выбранного цвета у детали или выделенных граней",
                        );
                        let sl = ui.add_enabled(
                            glowing,
                            egui::Slider::new(&mut strength, 0.1..=3.0)
                                .step_by(0.05)
                                .text("Сила"),
                        );
                        if cb.changed() || sl.changed() {
                            if strength >= 0.05 {
                                self.glow_strength = strength;
                            }
                            set_glow = Some(if glowing { strength } else { 0.0 });
                        }
                    });
                    if !part_mode && faces.is_empty() {
                        ui.colored_label(
                            SELECT_COLOR,
                            "Щёлкните по грани детали, которую нужно покрасить",
                        );
                    }
                });
            });
        self.paint_part = mode;
        if let Some(g) = set_glow {
            if part_mode {
                self.part.paint_part_glow(g);
            } else if faces.is_empty() {
                self.status = "Сначала выберите грань (Ctrl+щелчок — несколько) или переключитесь на «Деталь»".into();
            } else {
                let own = ((g - self.part.glow).abs() > 1e-4).then_some(g);
                for (point, normal) in faces {
                    self.part.set_face_glow(point, normal, own);
                }
            }
            self.colors_dirty = true;
        } else if let Some(material) = pick_material {
            if part_mode {
                self.part.paint_part_material(material);
            } else if faces.is_empty() {
                self.status = "Сначала выберите грань (Ctrl+щелчок — несколько) или переключитесь на «Деталь»".into();
            } else {
                // «Пластик» у грани — это материал детали, а не отдельная запись.
                let own = (material != self.part.material).then_some(material);
                for (point, normal) in faces {
                    self.part.set_face_material(point, normal, own);
                }
                self.selection = Selection::None;
            }
            self.colors_dirty = true;
        } else if let Some(color) = pick {
            if part_mode {
                // Красим весь объект — прежние цвета отдельных граней больше не нужны.
                self.part.paint_part_color(color);
            } else if faces.is_empty() {
                self.status = "Сначала выберите грань (Ctrl+щелчок — несколько) или переключитесь на «Деталь»".into();
            } else {
                for (point, normal) in faces {
                    self.part.set_face_color(point, normal, color);
                }
                // Снимаем выделение — иначе подсветка выбора закрывает новый цвет.
                self.selection = Selection::None;
            }
            self.colors_dirty = true;
        }
    }

    /// Закрыта ли точка тела самой деталью: на пути от неё к глазу есть грань.
    fn point_hidden(&self, rect: Rect, p: DVec3) -> bool {
        let dir = self.cam.dir_to_eye(rect, p);
        // Чуть отступаем от поверхности — точка ребра лежит на ней (сетка приближённая).
        self.mesh.pick_hit(p + dir * 0.05, dir).is_some()
    }

    /// Видимое ребро в пределах нескольких пикселей от курсора; скрытые деталью рёбра не выбираются.
    fn pick_edge(&self, rect: Rect, pos: Pos2) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        let proj = self.cam.projector(rect);
        let mut screen = Vec::new();
        for (index, edge) in self.mesh.edges.iter().enumerate() {
            screen.clear();
            screen.extend(edge.points.iter().map(|p| proj.project(*p)));
            // Ломаная целиком далеко от курсора — отрезки не проверяем.
            let (lo, hi) = screen.iter().fold(
                (Pos2::new(f32::MAX, f32::MAX), Pos2::new(f32::MIN, f32::MIN)),
                |(lo, hi), p| {
                    (
                        Pos2::new(lo.x.min(p.x), lo.y.min(p.y)),
                        Pos2::new(hi.x.max(p.x), hi.y.max(p.y)),
                    )
                },
            );
            if pos.x < lo.x - 6.0 || pos.x > hi.x + 6.0 || pos.y < lo.y - 6.0 || pos.y > hi.y + 6.0
            {
                continue;
            }
            for (k, w) in edge.points.windows(2).enumerate() {
                let (a, b) = (screen[k], screen[k + 1]);
                let dist = screen_segment_distance(a, b, pos);
                if dist > 6.0 || best.is_some_and(|(d, _)| d <= dist) {
                    continue;
                }
                // Ближайшая к курсору точка отрезка — её и проверяем на закрытость.
                let ab = b - a;
                let len2 = ab.length_sq();
                let t = if len2 < 1e-6 {
                    0.0
                } else {
                    ((pos - a).dot(ab) / len2).clamp(0.0, 1.0)
                } as f64;
                if self.point_hidden(rect, w[0] + (w[1] - w[0]) * t) {
                    continue;
                }
                best = Some((dist, index));
            }
        }
        best.map(|(_, index)| index)
    }

    /// Рисует ломаную тела только там, где она видна (скрытые деталью отрезки пропускаются).
    fn draw_visible_polyline(
        &self,
        painter: &Painter,
        rect: Rect,
        pts: &[DVec3],
        stroke: Stroke,
        budget: &mut usize,
    ) {
        let mut run: Vec<Pos2> = Vec::new();
        let proj = self.cam.projector(rect);
        for w in pts.windows(2) {
            let hidden = *budget > 0 && {
                *budget -= 1;
                self.point_hidden(rect, (w[0] + w[1]) * 0.5)
            };
            if hidden {
                if run.len() > 1 {
                    painter.line(std::mem::take(&mut run), stroke);
                }
                run.clear();
                continue;
            }
            if run.is_empty() {
                run.push(proj.project(w[0]));
            }
            run.push(proj.project(w[1]));
        }
        if run.len() > 1 {
            painter.line(run, stroke);
        }
    }

    /// Что не удалось построить, показывается красным прямо на детали: рёбра и точки несработавших
    /// скруглений и фасок, контуры эскизов несработавших бобышек и вырезов.
    fn draw_errors(&self, painter: &Painter, rect: Rect) {
        if self.sketch.is_some() || self.building {
            return;
        }
        let stroke = Stroke::new(3.0, ERROR_COLOR);
        let mut budget = if self.navigating { 0 } else { 400 };
        for feature in self.part.features.iter().filter(|f| f.error.is_some()) {
            match &feature.kind {
                FeatureKind::Fillet { edges, .. } | FeatureKind::Chamfer { edges, .. } => {
                    for mid in edges {
                        if let Some(edge) =
                            self.mesh.edge_at(*mid).and_then(|i| self.mesh.edges.get(i))
                        {
                            self.draw_visible_polyline(
                                painter,
                                rect,
                                &edge.points,
                                stroke,
                                &mut budget,
                            );
                        }
                        if self.navigating || !self.point_hidden(rect, *mid) {
                            painter.circle_filled(self.cam.project(rect, *mid), 5.0, ERROR_COLOR);
                        }
                    }
                }
                FeatureKind::Boss { sketch, .. }
                | FeatureKind::ThinBoss { sketch, .. }
                | FeatureKind::Revolve { sketch, .. }
                | FeatureKind::Helix { sketch, .. }
                | FeatureKind::Sweep { sketch, .. }
                | FeatureKind::Cut { sketch, .. } => {
                    if let Some(sketch) = self.part.sketch(*sketch) {
                        for shape in &sketch.shapes {
                            draw_shape(painter, &self.cam, rect, &sketch.plane, shape, stroke);
                        }
                    }
                }
                FeatureKind::Sketch(_)
                | FeatureKind::Plane(_)
                | FeatureKind::Boolean { .. }
                | FeatureKind::ImportBody { .. }
                | FeatureKind::ImportSolidWorks { .. }
                | FeatureKind::LinearPattern { .. }
                | FeatureKind::CircularPattern { .. }
                | FeatureKind::Mirror { .. } => {}
            }
        }
    }

    fn base_plane_size(&self) -> f64 {
        match self.mesh.bounds {
            Some((min, max)) => ((max - min).length() * 0.6).max(20.0),
            None => 40.0,
        }
    }

    fn base_plane_quad(&self, rect: Rect, plane: &Plane) -> [Pos2; 4] {
        let h = self.base_plane_size();
        [(-h, -h), (h, -h), (h, h), (-h, h)]
            .map(|(x, y)| self.cam.project(rect, plane.to_world(DVec2::new(x, y))))
    }

    fn planes_visible(&self) -> bool {
        self.sketch.is_none() && self.mesh.indices.is_empty()
    }

    fn pick_base_plane(&self, rect: Rect, pos: Option<Pos2>) -> Selection {
        let (Some(pos), true) = (pos, self.planes_visible()) else {
            return Selection::None;
        };
        let f = self.cam.forward();
        (0..3)
            .filter(|&i| point_in_quad(&self.base_plane_quad(rect, &BASE_PLANES[i]), pos))
            .max_by(|&a, &b| {
                let facing = |i: usize| BASE_PLANES[i].normal().dot(f).abs();
                facing(a).total_cmp(&facing(b))
            })
            .map_or(Selection::None, Selection::Plane)
    }

    fn draw_base_planes(&self, painter: &Painter, rect: Rect) {
        if self.sketch.is_some() {
            return;
        }
        for (i, plane) in BASE_PLANES.iter().enumerate() {
            let selected = self.selection == Selection::Plane(i);
            if !selected && !self.planes_visible() {
                continue;
            }
            let quad = self.base_plane_quad(rect, plane);
            let (fill, stroke) = if selected {
                (
                    Color32::from_rgba_unmultiplied(255, 185, 70, 40),
                    Stroke::new(1.5, SELECT_COLOR),
                )
            } else {
                (
                    Color32::from_rgba_unmultiplied(120, 170, 255, 14),
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(140, 180, 255, 110)),
                )
            };
            painter.add(egui::Shape::convex_polygon(quad.to_vec(), fill, stroke));
            painter.text(
                quad[3] + Vec2::new(4.0, 4.0),
                Align2::LEFT_TOP,
                PLANE_NAMES[i],
                FontId::proportional(12.0),
                stroke.color,
            );
        }
    }

    fn pick_datum_plane(&self, rect: Rect, pos: Option<Pos2>) -> Option<Selection> {
        let pos = pos?;
        if self.sketch.is_some() {
            return None;
        }
        let f = self.cam.forward();
        self.part
            .features
            .iter()
            .filter_map(|feat| match &feat.kind {
                FeatureKind::Plane(dp)
                    if dp.visible && point_in_quad(&self.base_plane_quad(rect, &dp.plane), pos) =>
                {
                    Some((feat.id, dp.plane.normal().dot(f).abs()))
                }
                _ => None,
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| Selection::Feature(id))
    }

    fn draw_datum_planes(&self, painter: &Painter, rect: Rect) {
        if self.sketch.is_some() {
            return;
        }
        let teal = Color32::from_rgb(130, 220, 210);
        for f in &self.part.features {
            let FeatureKind::Plane(dp) = &f.kind else {
                continue;
            };
            if !dp.visible {
                continue;
            }
            let selected = self.selection == Selection::Feature(f.id);
            let quad = self.base_plane_quad(rect, &dp.plane);
            let (fill, stroke) = if selected {
                (
                    Color32::from_rgba_unmultiplied(255, 185, 70, 48),
                    Stroke::new(1.8, SELECT_COLOR),
                )
            } else {
                (
                    Color32::from_rgba_unmultiplied(100, 210, 200, 24),
                    Stroke::new(1.2, teal),
                )
            };
            painter.add(egui::Shape::convex_polygon(quad.to_vec(), fill, stroke));
            painter.text(
                quad[3] + Vec2::new(4.0, 4.0),
                Align2::LEFT_TOP,
                &f.name,
                FontId::proportional(12.0),
                stroke.color,
            );
        }
    }

    /// Интерактивное создание вспомогательной плоскости по 3 точкам или по точке и прямой линии в 3D-виде.
    /// Собирает доступные 3D-точки и прямые линии (вершины тела, начало координат, вершины и отрезки эскизов).
    fn collect_3d_points_and_lines(&self) -> (Vec<DVec3>, Vec<(DVec3, DVec3)>) {
        let mut pts_3d: Vec<DVec3> = vec![DVec3::ZERO];
        let mut push_pt = |p: DVec3| {
            if !pts_3d.iter().any(|q| (*q - p).length() < 1e-4) {
                pts_3d.push(p);
            }
        };
        let mut lines_3d: Vec<(DVec3, DVec3)> = Vec::new();
        for edge in &self.mesh.edges {
            if let (Some(&a), Some(&b)) = (edge.points.first(), edge.points.last()) {
                push_pt(a);
                push_pt(b);
                if (b - a).length() > 1e-6 {
                    let dir = (b - a).normalize();
                    if edge
                        .points
                        .iter()
                        .all(|p| (*p - a).cross(dir).length() < 1e-3)
                    {
                        lines_3d.push((a, b));
                    }
                }
            }
        }
        for f in &self.part.features {
            let FeatureKind::Sketch(sk) = &f.kind else {
                continue;
            };
            for sh in &sk.shapes {
                for q in sh.points() {
                    push_pt(sk.plane.to_world(q));
                }
                let mut i = 0;
                while let Some((a, b, bulge)) = sh.segment(i) {
                    if bulge == 0.0 && (b - a).length() > 1e-6 {
                        lines_3d.push((sk.plane.to_world(a), sk.plane.to_world(b)));
                    }
                    i += 1;
                }
            }
        }
        (pts_3d, lines_3d)
    }

    /// Выбор 3D-вершины для смещения стартовой плоскости у бобышки или выреза.
    fn extrude_vertex_pick_mode(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        painter: &Painter,
        rect: Rect,
    ) {
        let Some(fid) = self.pick_extrude_vertex else {
            return;
        };
        if self.sketch.is_some()
            || self.plane_create.is_some()
            || self.selection != Selection::Feature(fid)
        {
            self.pick_extrude_vertex = None;
            return;
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pick_extrude_vertex = None;
            return;
        }

        let sketch_plane = self
            .part
            .feature(fid)
            .and_then(Feature::sketch_ref)
            .and_then(|sk_id| self.part.sketch(sk_id).map(|s| s.plane));
        let (pts_3d, _) = self.collect_3d_points_and_lines();
        let proj = self.cam.projector(rect);
        let pointer = resp.hover_pos().filter(|p| rect.contains(*p));
        let hover_pt = pointer.and_then(|cur| {
            pts_3d
                .iter()
                .copied()
                .map(|p| (p, (proj.project(p) - cur).length()))
                .filter(|(_, d)| *d < 10.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(p, _)| p)
        });

        for &p in &pts_3d {
            let s = proj.project(p);
            if rect.contains(s) {
                painter.circle_filled(s, 3.2, Color32::from_rgba_unmultiplied(130, 225, 210, 180));
            }
        }
        if let Some(p) = hover_pt {
            let s = proj.project(p);
            painter.circle_stroke(s, 7.5, Stroke::new(2.0, Color32::WHITE));
            let off_txt = sketch_plane
                .map(|pl| {
                    format!(
                        " · смещение {} мм",
                        fmt_mm((p - pl.origin).dot(pl.normal()))
                    )
                })
                .unwrap_or_default();
            let text = format!(
                "({}; {}; {}){off_txt}",
                fmt_mm(p.x),
                fmt_mm(p.y),
                fmt_mm(p.z)
            );
            let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), Color32::WHITE);
            let at = s + Vec2::new(12.0, -18.0);
            painter.rect_filled(
                Rect::from_min_size(at, galley.size()).expand(4.0),
                4.0,
                Color32::from_black_alpha(195),
            );
            painter.galley(at, galley, Color32::WHITE);
        }

        if resp.clicked() {
            if let Some(p) = hover_pt {
                if let Some(f) = self.part.feature_mut(fid) {
                    match &mut f.kind {
                        FeatureKind::Boss { start, .. } | FeatureKind::Cut { start, .. } => {
                            *start = ExtrudeStart::Vertex(Some(p));
                            self.dirty = true;
                        }
                        _ => {}
                    }
                }
                self.pick_extrude_vertex = None;
                return;
            }
        }

        let mut cancel = false;
        egui::Area::new(egui::Id::unique("extrude_vertex_pick_panel"))
            .fixed_pos(rect.center_top() + Vec2::new(-180.0, 10.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.strong("Выбор вершины для плоскости старта");
                    ui.weak("Щёлкните по вершине тела, эскиза или началу координат.");
                    if ui.button("Отмена (Esc)").clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.pick_extrude_vertex = None;
        }
    }

    fn plane_create_mode(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        painter: &Painter,
        rect: Rect,
    ) {
        let Some(mut pc) = self.plane_create.take() else {
            return;
        };
        if self.sketch.is_some() {
            return;
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.status.clear();
            return;
        }

        let (pts_3d, lines_3d) = self.collect_3d_points_and_lines();

        let proj = self.cam.projector(rect);
        let pointer = resp.hover_pos().filter(|p| rect.contains(*p));
        let hover_pt = pointer.and_then(|cur| {
            pts_3d
                .iter()
                .copied()
                .map(|p| (p, (proj.project(p) - cur).length()))
                .filter(|(_, d)| *d < 10.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(p, _)| p)
        });
        let hover_line = if hover_pt.is_none() {
            pointer.and_then(|cur| {
                lines_3d
                    .iter()
                    .copied()
                    .map(|(a, b)| {
                        (
                            (a, b),
                            screen_segment_distance(proj.project(a), proj.project(b), cur),
                        )
                    })
                    .filter(|(_, d)| *d < 8.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(l, _)| l)
            })
        } else {
            None
        };

        if resp.clicked() {
            if let Some(p) = hover_pt {
                if let Some(at) = pc.points.iter().position(|q| (*q - p).length() < 1e-4) {
                    pc.points.remove(at);
                } else {
                    if pc.line.is_some() {
                        pc.points.clear();
                    } else if pc.points.len() >= 3 {
                        pc.points.remove(0);
                    }
                    pc.points.push(p);
                }
            } else if let Some((a, b)) = hover_line {
                pc.line = Some((a, b));
                if pc.points.len() > 1 {
                    pc.points.truncate(1);
                }
            }
        }

        // Рисуем доступные 3D-точки, выбранные опорные элементы и предпросмотр будущей плоскости.
        for &p in &pts_3d {
            let s = proj.project(p);
            if rect.contains(s) {
                painter.circle_filled(s, 3.0, Color32::from_rgba_unmultiplied(150, 210, 255, 160));
            }
        }
        if let Some(p) = hover_pt {
            painter.circle_stroke(proj.project(p), 7.0, Stroke::new(2.0, Color32::WHITE));
        }
        if let Some((a, b)) = hover_line {
            painter.line_segment(
                [proj.project(a), proj.project(b)],
                Stroke::new(3.0, Color32::WHITE),
            );
        }
        for (idx, &p) in pc.points.iter().enumerate() {
            let s = proj.project(p);
            painter.circle_filled(s, 5.0, SELECT_COLOR);
            painter.text(
                s + Vec2::new(7.0, -7.0),
                Align2::LEFT_BOTTOM,
                format!("P{}", idx + 1),
                FontId::proportional(11.0),
                SELECT_COLOR,
            );
        }
        if let Some((a, b)) = pc.line {
            painter.line_segment(
                [proj.project(a), proj.project(b)],
                Stroke::new(3.5, SELECT_COLOR),
            );
        }

        let preview = pc
            .build_def()
            .and_then(|def| DatumPlane::from_def(def).ok());
        if let Some(dp) = &preview {
            let quad = self.base_plane_quad(rect, &dp.plane);
            let teal = Color32::from_rgb(130, 220, 210);
            painter.add(egui::Shape::convex_polygon(
                quad.to_vec(),
                Color32::from_rgba_unmultiplied(100, 210, 200, 45),
                Stroke::new(2.0, teal),
            ));
        }

        let mut create = false;
        let mut cancel = false;
        let mut reset = false;
        egui::Area::new(egui::Id::unique("plane_create_panel"))
            .fixed_pos(rect.center_top() + Vec2::new(-185.0, 10.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.strong("Построение вспомогательной плоскости");
                    ui.horizontal(|ui| {
                        ui.label(format!("Точек: {}", pc.points.len()));
                        ui.label(if pc.line.is_some() {
                            "· Линия выбрана"
                        } else {
                            "· Линия: нет"
                        });
                    });
                    ui.weak("Укажите 3 точки ИЛИ 1 точку и прямую линию (ребро/отрезок).");
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(preview.is_some(), egui::Button::new("Создать плоскость"))
                            .clicked()
                        {
                            create = true;
                        }
                        if ui.button("Сброс").clicked() {
                            reset = true;
                        }
                        if ui.button("Отмена").clicked() {
                            cancel = true;
                        }
                    });
                });
            });

        if cancel {
            self.status.clear();
            return;
        }
        if reset {
            self.plane_create = Some(super::PlaneCreate::default());
            return;
        }
        if create {
            if let Some(dp) = preview {
                let id = self.part.add("Плоскость", FeatureKind::Plane(dp));
                self.selection = Selection::Feature(id);
                self.dirty = true;
                self.status =
                    "Вспомогательная плоскость создана — можно создать на ней эскиз".into();
                return;
            }
        }
        self.plane_create = Some(pc);
    }

    /// Эскизы вне режима редактирования: показываем выбранный чертёж (с рамкой плоскости и заливкой контуров),
    /// исходный эскиз выбранной операции, неиспользованные эскизы, а во время правки — остальные для привязки.
    fn draw_sketches(&self, painter: &Painter, rect: Rect) {
        let editing = self.sketch.as_ref().map(|e| e.id);
        let active_op_sketch = match self.selection {
            Selection::Feature(id) => self.part.feature(id).and_then(Feature::sketch_ref),
            _ => None,
        };
        let active_helix_axis_sketch = match self.selection {
            Selection::Feature(id) => match self.part.feature(id).map(|f| &f.kind) {
                Some(FeatureKind::Revolve {
                    axis: crate::model::RevolveAxis::OtherSketchSegment(oid, _, _),
                    ..
                })
                | Some(FeatureKind::Helix {
                    axis: crate::model::HelixAxis::OtherSketchSegment(oid, _, _),
                    ..
                }) => Some(*oid),
                Some(FeatureKind::Sweep { path_sketch, .. }) => Some(*path_sketch),
                _ => None,
            },
            _ => None,
        };
        for f in &self.part.features {
            let FeatureKind::Sketch(sketch) = &f.kind else {
                continue;
            };
            if editing == Some(f.id) {
                continue;
            }
            let selected = self.selection == Selection::Feature(f.id);
            let used_by_selected =
                active_op_sketch == Some(f.id) || active_helix_axis_sketch == Some(f.id);
            if editing.is_none() && !selected && !used_by_selected && self.part.is_sketch_used(f.id)
            {
                continue;
            }
            if selected {
                let quad = self.base_plane_quad(rect, &sketch.plane);
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    Color32::from_rgba_unmultiplied(110, 195, 255, 22),
                    Stroke::new(1.2, SKETCH_COLOR.gamma_multiply(0.55)),
                ));
                let ax_len = (self.base_plane_size() * 0.22).max(6.0);
                let o = self.cam.project(rect, sketch.plane.origin);
                let px = self
                    .cam
                    .project(rect, sketch.plane.origin + sketch.plane.x * ax_len);
                let py = self
                    .cam
                    .project(rect, sketch.plane.origin + sketch.plane.y * ax_len);
                painter.line_segment(
                    [o, px],
                    Stroke::new(1.5, Color32::from_rgba_unmultiplied(235, 110, 100, 190)),
                );
                painter.line_segment(
                    [o, py],
                    Stroke::new(1.5, Color32::from_rgba_unmultiplied(110, 215, 130, 190)),
                );
                for r in sketch
                    .extract_regions()
                    .into_iter()
                    .filter(|r| r.depth % 2 == 0)
                {
                    let outer_s: Vec<Pos2> = r
                        .outer_poly
                        .iter()
                        .map(|q| self.cam.project(rect, sketch.plane.to_world(*q)))
                        .collect();
                    let holes_s: Vec<Vec<Pos2>> = r
                        .hole_polys
                        .iter()
                        .map(|hp| {
                            hp.iter()
                                .map(|q| self.cam.project(rect, sketch.plane.to_world(*q)))
                                .collect()
                        })
                        .collect();
                    paint_region_fill(
                        painter,
                        &outer_s,
                        &holes_s,
                        Color32::from_rgba_unmultiplied(255, 185, 70, 80),
                        Stroke::NONE,
                    );
                }
                let backing = Stroke::new(4.6, Color32::from_rgba_unmultiplied(12, 16, 24, 190));
                for s in &sketch.shapes {
                    draw_shape(painter, &self.cam, rect, &sketch.plane, s, backing);
                }
            }
            let stroke = if editing.is_some() {
                Stroke::new(1.25, Color32::from_rgba_unmultiplied(120, 175, 225, 120))
            } else if selected {
                Stroke::new(2.6, SELECT_COLOR)
            } else if used_by_selected {
                Stroke::new(1.8, SELECT_COLOR.gamma_multiply(0.60))
            } else {
                Stroke::new(1.5, SKETCH_COLOR.gamma_multiply(0.8))
            };
            for s in &sketch.shapes {
                draw_shape(painter, &self.cam, rect, &sketch.plane, s, stroke);
            }
        }
    }

    fn draw_axes(&self, painter: &Painter, rect: Rect) {
        let o = self.cam.project(rect, DVec3::ZERO);
        let len = 34.0 / self.cam.scale;
        let axes = [
            (DVec3::X, "X", Color32::from_rgb(235, 90, 80)),
            (DVec3::Y, "Y", Color32::from_rgb(110, 205, 100)),
            (DVec3::Z, "Z", Color32::from_rgb(90, 150, 250)),
        ];
        // Линии пересечения базовых плоскостей — едва заметным пунктиром в обе стороны от начала координат.
        let reach = self.cam.target.length()
            + 2.0 * rect.width().max(rect.height()) as f64 / self.cam.scale;
        for (axis, _, color) in axes {
            let Some((a, b)) = self.cam.clip_to_view(rect, axis * -reach, axis * reach) else {
                continue;
            };
            let ends = [self.cam.project(rect, a), self.cam.project(rect, b)];
            if ends.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
                painter.extend(egui::Shape::dashed_line(
                    &ends,
                    Stroke::new(1.0, color.gamma_multiply(0.3)),
                    7.0,
                    6.0,
                ));
            }
        }
        for (axis, name, color) in axes {
            let end = self.cam.project(rect, axis * len);
            painter.line_segment([o, end], Stroke::new(1.5, color));
            let dir = (end - o).normalized();
            if dir.is_finite() && (end - o).length() > 6.0 {
                painter.text(
                    end + dir * 8.0,
                    Align2::CENTER_CENTER,
                    name,
                    FontId::proportional(11.0),
                    color,
                );
            }
        }
    }

    /// Видимая ширина эскиза на экране в миллиметрах (по параллельной или перспективной проекции).
    pub(super) fn sketch_view_width(&self, rect: Rect) -> Option<f64> {
        let w = rect.width() as f64;
        if w <= 1.0 || self.cam.scale <= 1e-9 {
            return None;
        }
        Some(w / self.cam.scale)
    }

    /// Действующий шаг сетки и привязки: при ширине эскиза < 10 мм автоматически переключает 1 мм на 0.2 мм.
    pub(super) fn effective_grid_step(&self, rect: Rect) -> f64 {
        grid_step_for_width(self.grid_step, self.sketch_view_width(rect))
    }

    pub(super) fn draw_grid(&self, painter: &Painter, rect: Rect, plane: &Plane) {
        let corners = [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
        let pts: Vec<DVec2> = corners
            .iter()
            .filter_map(|c| self.cam.screen_to_plane(rect, *c, plane))
            .collect();
        if pts.len() < 4 {
            return;
        }
        let min = pts
            .iter()
            .fold(DVec2::splat(f64::INFINITY), |a, b| a.min(*b));
        let max = pts
            .iter()
            .fold(DVec2::splat(f64::NEG_INFINITY), |a, b| a.max(*b));

        let mut step = self.effective_grid_step(rect);
        let mut by_five = true;
        while step * self.cam.scale < 8.0 {
            step *= if by_five { 5.0 } else { 2.0 };
            by_five = !by_five;
        }
        if (max.x - min.x) / step > 400.0 || (max.y - min.y) / step > 400.0 {
            return;
        }
        let line = |a: DVec2, b: DVec2, stroke: Stroke| {
            let (a, b) = (plane.to_world(a), plane.to_world(b));
            painter.line_segment(
                [self.cam.project(rect, a), self.cam.project(rect, b)],
                stroke,
            );
        };
        let thin = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 12));
        let axis = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 70));
        for i in (min.x / step).ceil() as i64..=(max.x / step).floor() as i64 {
            let x = i as f64 * step;
            line(
                DVec2::new(x, min.y),
                DVec2::new(x, max.y),
                if i == 0 { axis } else { thin },
            );
        }
        for i in (min.y / step).ceil() as i64..=(max.y / step).floor() as i64 {
            let y = i as f64 * step;
            line(
                DVec2::new(min.x, y),
                DVec2::new(max.x, y),
                if i == 0 { axis } else { thin },
            );
        }
    }

    /// Что видно в плоскости эскиза `id` и подходит для привязки со всех других закрытых эскизов и тела.
    pub(super) fn snap_targets(&self, id: u64, plane: &Plane) -> SnapTargets {
        let mut out = SnapTargets {
            points: vec![DVec2::ZERO],
            ..Default::default()
        };
        let cur_n = plane.normal();
        for feature in &self.part.features {
            if feature.id == id {
                continue;
            }
            let FeatureKind::Sketch(other) = &feature.kind else {
                continue;
            };
            let local = |p: DVec2| plane.to_local(other.plane.to_world(p));
            let parallel = other.plane.normal().dot(cur_n).abs() > 0.999;
            for (s, shape) in other.shapes.iter().enumerate() {
                out.points
                    .extend(shape_snap_points(shape).into_iter().map(local));
                let is_circle = matches!(shape, SketchShape::Circle { .. });
                for (pi, p) in shape.points().into_iter().enumerate() {
                    let kind = if is_circle && pi == 0 {
                        SnapKind::Center
                    } else {
                        SnapKind::Vertex
                    };
                    out.ext_points
                        .push((local(p), kind, DimRef::Ext(feature.id, s, pi, false)));
                }
                if let SketchShape::Circle { cx, cy, r } = *shape {
                    let c = DVec2::new(cx, cy);
                    if parallel {
                        out.circles.push((local(c), r));
                    } else {
                        out.lines
                            .push(shape.outline().into_iter().map(local).collect());
                    }
                    let quads = [
                        c + DVec2::new(r, 0.0),
                        c - DVec2::new(r, 0.0),
                        c + DVec2::new(0.0, r),
                        c - DVec2::new(0.0, r),
                    ];
                    for (qi, qp) in quads.into_iter().enumerate() {
                        out.ext_points.push((
                            local(qp),
                            SnapKind::Quadrant,
                            DimRef::Ext(feature.id, s, EXT_QUAD_BASE + qi, false),
                        ));
                    }
                }
                let mut seg = 0;
                while let Some((a, b, bulge)) = shape.segment(seg) {
                    if bulge.abs() <= 1e-9 {
                        out.ext_lines.push((
                            local(a),
                            local(b),
                            DimRef::Ext(feature.id, s, seg, true),
                        ));
                    } else if !is_circle {
                        let mut pts = vec![a];
                        segment_points(a, b, bulge, &mut pts);
                        out.lines.push(pts.into_iter().map(local).collect());
                    }
                    let mid = if bulge == 0.0 {
                        (a + b) * 0.5
                    } else {
                        arc_mid(a, b, bulge)
                    };
                    out.ext_points.push((
                        local(mid),
                        SnapKind::Midpoint,
                        DimRef::Ext(feature.id, s, EXT_MID_BASE + seg, false),
                    ));
                    if bulge.abs() > 1e-9 && (b - a).length() > 1e-9 {
                        out.ext_points.push((
                            local(arc_center(a, b, bulge)),
                            SnapKind::Center,
                            DimRef::Ext(feature.id, s, EXT_ARC_CENTER_BASE + seg, false),
                        ));
                    }
                    seg += 1;
                }
            }
        }
        for edge in &self.mesh.edges {
            if let (Some(a), Some(b)) = (edge.points.first(), edge.points.last()) {
                out.body_points
                    .extend([*a, *b, edge.mid].map(|p| (plane.to_local(p), p)));
            }
            out.body_lines.push(
                edge.points
                    .iter()
                    .map(|p| (plane.to_local(*p), *p))
                    .collect(),
            );
        }
        out
    }
}
