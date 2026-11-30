//! 2D-эскиз: контуры, размеры, подложка, выбор областей вытягивания и привязка к грани.

pub mod constraints;
pub mod ops;
pub mod regions;
pub mod shape;

pub use constraints::{Dim, DimMode, DimRef, ExtKey, Pick, Relation, StoredRelation};
pub use ops::{apply_sketch_op, shape_snap_points, OpKind, OpParams, SnapKind, SnapTargets};
pub use regions::SketchRegion;
pub use shape::{arc_center, arc_mid};
#[cfg(test)]
pub use shape::arc_radius;
pub use shape::{bulge_through, segment_points, PathPoint, Plane, SketchShape, MIN_SIZE};

use glam::{DVec2, DVec3};
use opencascade::angle::Angle;
use opencascade::primitives::{Face, Shape, Wire};
use serde::{Deserialize, Serialize};

/// Ось вращения для бобышки по вращению контура.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum RevolveAxis {
    /// Прямой отрезок в этом эскизе (фигура, сегмент), в том числе штриховая осевая линия.
    Segment(usize, usize),
    /// Ось X плоскости эскиза (вдоль `plane.x` через начало координат).
    SketchX,
    /// Ось Y плоскости эскиза (вдоль `plane.y` через начало координат).
    SketchY,
}

/// Опора эскиза, если он создан на плоской грани тела или на вспомогательной плоскости.
/// При изменении предыдущих элементов плоскость эскиза обновляется вслед за опорой.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SketchSupport {
    Face {
        point: DVec3,
        normal: DVec3,
    },
    DatumPlane(u64),
}

/// Прямое ребро или вершина тела, к которым привязан размер эскиза. Хранится положением в мире на момент
/// привязки; при показе эскиза ищется заново среди рёбер тела в его плоскости (ребро — по направлению
/// и ближайшей середине, вершина — ближайшая), поэтому размер держится за ребро и после правки тела.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyRef {
    pub a: DVec3,
    pub b: DVec3,
    pub seg: bool,
}

/// «Номер эскиза» в ключах `ext_cache` для элементов тела (настоящие номера элементов начинаются с 1).
pub const BODY: u64 = 0;
/// С этого номера в `ext_cache` идут элементы тела, к которым ещё не привязан ни один размер.
pub const BODY_CANDIDATE: usize = 1 << 20;
/// Базовые смещения индекса точки в `ext_cache` для середин сегментов, квадрантов окружности и центров дуг.
pub const EXT_MID_BASE: usize = 1_000_000;
pub const EXT_QUAD_BASE: usize = 2_000_000;
pub const EXT_ARC_CENTER_BASE: usize = 3_000_000;

/// Картинка-подложка эскиза. В файле детали хранится только путь к ней.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SketchImage {
    pub path: String,
    /// Левый нижний угол картинки в координатах эскиза.
    pub x: f64,
    pub y: f64,
    /// Ширина в миллиметрах; высота получается из пропорций картинки.
    pub width: f64,
    pub opacity: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sketch {
    pub plane: Plane,
    /// Привязка к грани тела, на которой создан эскиз (если она есть).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<SketchSupport>,
    pub shapes: Vec<SketchShape>,
    /// Размеры, поставленные пользователем. Показывают текущее значение; ввод нового меняет геометрию.
    #[serde(default)]
    pub dims: Vec<Dim>,
    /// Зафиксированные целевые значения поставленных размеров (удерживаются решателем).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dim_targets: Vec<(Dim, f64)>,
    /// Справочные (ведомые) размеры: отображаются в скобках и не ограничивают геометрию.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub driven_dims: Vec<Dim>,
    /// Номера размеров и связей с невязкой (переопределённость/конфликт) после последнего решения.
    #[serde(skip)]
    pub conflict_dims: Vec<usize>,
    #[serde(skip)]
    pub conflict_rels: Vec<usize>,
    /// Постоянные взаимосвязи (совпадение, горизонтальность, вертикальность, параллельность и др.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<StoredRelation>,
    /// Зафиксированные в пространстве эскиза элементы («замочек»: вершины, отрезки, окружности).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<DimRef>,
    /// Картинка-подложка, по которой удобно обводить контуры.
    #[serde(default)]
    pub image: Option<SketchImage>,
    /// Старый формат положения размерной линии (абсолютные координаты эскиза).
    #[serde(default)]
    pub dim_places: Vec<(Dim, DVec2)>,
    /// Положение размерной линии относительно опорной точки размера (следует за геометрией).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dim_offsets: Vec<(Dim, DVec2)>,
    /// Какие области (номера фигур) вытягивает каждая операция (номер элемента); нет записи — области по умолчанию.
    #[serde(default)]
    pub region_sel: Vec<(u64, Vec<usize>)>,
    /// Выбранные элементарные области по внутренней опорной точке для каждой операции (поддерживает пересечения).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub region_anchors: Vec<(u64, Vec<DVec2>)>,
    /// Точки и отрезки более ранних эскизов в плоскости этого эскиза (обновляется перед показом; в файл не пишется).
    #[serde(skip)]
    pub ext_cache: std::collections::HashMap<ExtKey, (DVec2, DVec2)>,
    /// Рёбра и вершины тела, к которым привязаны размеры этого эскиза: `DimRef::Ext(BODY, номер, 0, это ребро)`.
    #[serde(default)]
    pub body_refs: Vec<BodyRef>,
    /// Рёбра и вершины тела в плоскости эскиза, к которым ещё ничего не привязано (обновляется перед показом):
    /// в `ext_cache` они под номерами `BODY_CANDIDATE + i`; при постановке размера переходят в `body_refs`.
    #[serde(skip)]
    pub body_candidates: Vec<BodyRef>,
}

impl Sketch {
    pub fn new(plane: Plane, shapes: Vec<SketchShape>) -> Self {
        Self {
            plane,
            support: None,
            shapes,
            dims: Vec::new(),
            dim_targets: Vec::new(),
            driven_dims: Vec::new(),
            conflict_dims: Vec::new(),
            conflict_rels: Vec::new(),
            relations: Vec::new(),
            locks: Vec::new(),
            image: None,
            dim_places: Vec::new(),
            dim_offsets: Vec::new(),
            region_sel: Vec::new(),
            region_anchors: Vec::new(),
            ext_cache: Default::default(),
            body_refs: Vec::new(),
            body_candidates: Vec::new(),
        }
    }

    pub fn with_support(plane: Plane, support: Option<SketchSupport>) -> Self {
        let mut s = Self::new(plane, Vec::new());
        s.support = support;
        s
    }

    /// Замкнутые фигуры, из которых можно выбирать области вытягивания (линии построения не в счёт).
    #[allow(dead_code)]
    pub fn region_candidates(&self) -> Vec<usize> {
        (0..self.shapes.len()).filter(|&i| !self.shapes[i].is_construction() && self.shapes[i].is_closed()).collect()
    }

    /// Области по умолчанию: внешние контуры и «острова» внутри отверстий (чётная вложенность).
    #[allow(dead_code)]
    pub fn default_regions(&self) -> Vec<usize> {
        let list = self.region_candidates();
        list.iter()
            .copied()
            .filter(|&i| list.iter().filter(|&&j| j != i && self.shapes[j].contains(&self.shapes[i])).count() % 2 == 0)
            .collect()
    }

    /// Области, выбранные для операции; `None` — по умолчанию.
    pub fn regions_of(&self, feature: u64) -> Option<&[usize]> {
        self.region_sel.iter().find(|(f, _)| *f == feature).map(|(_, l)| l.as_slice())
    }

    /// Области, которые вытянет операция: выбранные или по умолчанию.
    #[allow(dead_code)]
    pub fn active_regions(&self, feature: u64) -> Vec<usize> {
        self.regions_of(feature).map(<[usize]>::to_vec).unwrap_or_else(|| self.default_regions())
    }

    /// Включает или выключает область `shape` в операции `feature`.
    #[allow(dead_code)]
    pub fn toggle_region(&mut self, feature: u64, shape: usize) {
        let mut list = self.active_regions(feature);
        match list.iter().position(|&i| i == shape) {
            Some(at) => drop(list.remove(at)),
            None => list.push(shape),
        }
        list.sort_unstable();
        self.region_sel.retain(|(f, _)| *f != feature);
        if list != self.default_regions() {
            self.region_sel.push((feature, list));
        }
    }

    /// Возвращает операции области по умолчанию.
    pub fn reset_regions(&mut self, feature: u64) {
        self.region_sel.retain(|(f, _)| *f != feature);
        self.region_anchors.retain(|(f, _)| *f != feature);
    }

    /// Якори ограниченных областей, выбранных на чертеже для операции `feature`.
    pub fn region_anchors_of(&self, feature: u64) -> Option<&[DVec2]> {
        self.region_anchors.iter().find(|(f, _)| *f == feature).map(|(_, l)| l.as_slice())
    }

    /// Возвращает все минимальные замкнутые области эскиза (с учётом пересечений и вложений).
    pub fn extract_regions(&self) -> Vec<SketchRegion> {
        regions::extract_regions(self)
    }

    /// Участок кривой под курсором, который удалится при обрезке.
    pub fn trim_preview(&self, pt: DVec2, tol: f64) -> Option<Vec<DVec2>> {
        regions::trim_preview(self, pt, tol)
    }

    /// Обрезает отрезок, дугу или окружность у точки `pt` до ближайших пересечений.
    pub fn trim_at(&mut self, pt: DVec2, tol: f64) -> Result<bool, String> {
        regions::trim_at(self, pt, tol)
    }

    /// Индексы активных элементарных областей `regs` для операции `feature`.
    pub fn active_region_indices(&self, feature: u64, regs: &[SketchRegion]) -> Vec<usize> {
        if let Some(anchors) = self.region_anchors_of(feature) {
            return (0..regs.len())
                .filter(|&i| anchors.iter().any(|&pt| regs[i].contains_point(pt)))
                .collect();
        }
        if let Some(shape_ids) = self.regions_of(feature) {
            return (0..regs.len())
                .filter(|&i| shape_ids.iter().any(|&si| self.shapes.get(si).is_some_and(|sh| {
                    let o = sh.outline();
                    shape::point_in_polygon(&o, regs[i].anchor)
                })))
                .collect();
        }
        (0..regs.len()).filter(|&i| regs[i].depth % 2 == 0).collect()
    }

    /// Переключает выбор ограниченной области по клику в точке `point` эскиза.
    pub fn toggle_region_anchor(&mut self, feature: u64, point: DVec2) -> bool {
        let regs = self.extract_regions();
        let Some(hit) = regs.iter().position(|r| r.contains_point(point)) else {
            return false;
        };
        let mut active = self.active_region_indices(feature, &regs);
        match active.iter().position(|&i| i == hit) {
            Some(at) => drop(active.remove(at)),
            None => active.push(hit),
        }
        active.sort_unstable();
        let anchors: Vec<DVec2> = active.into_iter().map(|i| regs[i].anchor).collect();
        self.region_sel.retain(|(f, _)| *f != feature);
        self.region_anchors.retain(|(f, _)| *f != feature);
        self.region_anchors.push((feature, anchors));
        true
    }

    /// Явно задаёт список опорных точек выбранных ограниченных областей для операции `feature`.
    pub fn set_region_anchors(&mut self, feature: u64, anchors: Vec<DVec2>) {
        self.region_sel.retain(|(f, _)| *f != feature);
        self.region_anchors.retain(|(f, _)| *f != feature);
        if !anchors.is_empty() {
            self.region_anchors.push((feature, anchors));
        }
    }

    /// Определяет подходящую ось вращения по умолчанию: сначала штриховая линия построения,
    /// иначе ось Y/X эскиза, если все контуры лежат по одну сторону от неё, иначе первый прямой отрезок.
    pub fn default_revolve_axis(&self) -> RevolveAxis {
        for (si, sh) in self.shapes.iter().enumerate() {
            let mut seg = 0;
            while let Some((a, b, bulge)) = sh.segment(seg) {
                if sh.segment_construction(seg) && bulge == 0.0 && (b - a).length() > MIN_SIZE {
                    return RevolveAxis::Segment(si, seg);
                }
                seg += 1;
            }
        }
        let pts: Vec<DVec2> = self
            .shapes
            .iter()
            .filter(|s| !s.is_construction())
            .flat_map(|s| s.outline())
            .collect();
        if !pts.is_empty() {
            if pts.iter().all(|p| p.x >= -1e-4) || pts.iter().all(|p| p.x <= 1e-4) {
                return RevolveAxis::SketchY;
            }
            if pts.iter().all(|p| p.y >= -1e-4) || pts.iter().all(|p| p.y <= 1e-4) {
                return RevolveAxis::SketchX;
            }
        }
        for (si, sh) in self.shapes.iter().enumerate() {
            let mut seg = 0;
            while let Some((a, b, bulge)) = sh.segment(seg) {
                if bulge == 0.0 && (b - a).length() > MIN_SIZE {
                    return RevolveAxis::Segment(si, seg);
                }
                seg += 1;
            }
        }
        RevolveAxis::SketchY
    }

    /// Координаты 3D-оси `(начало, единичное направление)` для `axis` в плоскости этого эскиза.
    pub fn revolve_axis_3d(&self, axis: RevolveAxis) -> Result<(DVec3, DVec3), String> {
        match axis {
            RevolveAxis::SketchX => Ok((self.plane.origin, self.plane.x)),
            RevolveAxis::SketchY => Ok((self.plane.origin, self.plane.y)),
            RevolveAxis::Segment(s, i) => {
                let (a, b, bulge) = self
                    .shapes
                    .get(s)
                    .and_then(|sh| sh.segment(i))
                    .ok_or("выбранная ось вращения больше не существует в эскизе")?;
                if bulge != 0.0 {
                    return Err("осью вращения может быть только прямой отрезок, а не дуга".into());
                }
                let d = b - a;
                if d.length() < 1e-6 {
                    return Err("длина оси вращения слишком мала".into());
                }
                let wa = self.plane.to_world(a);
                let wb = self.plane.to_world(b);
                Ok((wa, (wb - wa).normalize()))
            }
        }
    }

    /// Строит тела вращения для операции `feature` вокруг оси `(axis_origin, axis_dir)` на угол `angle_deg` (0..=360°).
    pub fn revolves_for_feature(
        &self,
        axis_origin: DVec3,
        axis_dir: DVec3,
        angle_deg: f64,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        if !angle_deg.is_finite() || angle_deg <= 0.0 || angle_deg > 360.0 {
            return Err("угол вращения должен быть от 0° до 360°".into());
        }
        let dir = axis_dir.try_normalize().ok_or("ось вращения имеет нулевую длину")?;
        let o2 = self.plane.to_local(axis_origin);
        let d2 = DVec2::new(dir.dot(self.plane.x), dir.dot(self.plane.y));
        let in_plane_axis = d2.length() > 1e-6 && (axis_origin - self.plane.origin).dot(self.plane.normal()).abs() < 1e-3;
        let check_side = |pts: &[DVec2]| -> Result<(), String> {
            if !in_plane_axis {
                return Ok(());
            }
            let n2 = DVec2::new(-d2.y, d2.x).normalize();
            let mut has_pos = false;
            let mut has_neg = false;
            for &p in pts {
                let signed = (p - o2).dot(n2);
                if signed > 1e-3 {
                    has_pos = true;
                } else if signed < -1e-3 {
                    has_neg = true;
                }
                if has_pos && has_neg {
                    return Err("ось вращения пересекает контур профиля — сдвиньте ось на край или за пределы контура".into());
                }
            }
            Ok(())
        };

        let profiles = self.selected_profiles_for_feature(feature)?;
        let angle = if angle_deg >= 359.999 { None } else { Some(Angle::Degrees(angle_deg)) };
        let mut out = Vec::new();
        for (outer_wire, outer_pts, holes) in profiles {
            check_side(&outer_pts)?;
            let face = Face::from_wire(&outer_wire);
            let mut solid: Shape = face.revolve(axis_origin, dir, angle).into();
            for (hole_wire, hole_pts) in holes {
                check_side(&hole_pts)?;
                let hole_face = Face::from_wire(&hole_wire);
                let hole: Shape = hole_face.revolve(axis_origin, dir, angle).into();
                solid = solid.subtract(&hole).shape;
            }
            out.push(solid);
        }
        Ok(out)
    }

    /// Выбирает замкнутые контуры и их отверстия по правилам `region_anchors` / `regions` / пересечений.
    #[allow(clippy::type_complexity)]
    fn selected_profiles_for_feature(
        &self,
        feature: u64,
    ) -> Result<Vec<(Wire, Vec<DVec2>, Vec<(Wire, Vec<DVec2>)>)>, String> {
        let use_regions = self.region_anchors_of(feature).is_some()
            || (self.regions_of(feature).is_none() && self.has_crossings_between_shapes());
        if use_regions {
            let regs = self.extract_regions();
            if regs.is_empty() {
                return Err("в эскизе нет ни одной замкнутой ограниченной области".into());
            }
            let chosen: Vec<usize> = match self.region_anchors_of(feature) {
                Some(list) => {
                    if list.is_empty() {
                        return Err("не выбрано ни одной области эскиза".into());
                    }
                    (0..regs.len())
                        .filter(|&i| list.iter().any(|&pt| regs[i].contains_point(pt)))
                        .collect()
                }
                None => (0..regs.len()).filter(|&i| regs[i].depth % 2 == 0).collect(),
            };
            if chosen.is_empty() {
                return Err("не выбрано ни одной области эскиза".into());
            }
            let mut out = Vec::new();
            for &i in &chosen {
                let outer_w = SketchRegion::wire_for(&regs[i].outer, &self.plane)?;
                let mut holes = Vec::new();
                for (hk, hole_segs) in regs[i].holes.iter().enumerate() {
                    let hole_selected = chosen.iter().any(|&cj| {
                        regs[cj].depth == regs[i].depth + 1
                            && shape::point_in_polygon(&regs[i].hole_polys[hk], regs[cj].anchor)
                    });
                    if !hole_selected {
                        holes.push((
                            SketchRegion::wire_for(hole_segs, &self.plane)?,
                            regs[i].hole_polys[hk].clone(),
                        ));
                    }
                }
                out.push((outer_w, regs[i].outer_poly.clone(), holes));
            }
            return Ok(out);
        }

        let list: Vec<(usize, &SketchShape)> =
            self.shapes.iter().enumerate().filter(|(_, s)| !s.is_construction()).collect();
        if list.is_empty() {
            return Err("эскиз пуст".into());
        }
        if list.iter().any(|(_, s)| !s.is_closed()) {
            return Err("в эскизе есть незамкнутый контур — завершите его щелчком по первой точке".into());
        }
        let n = list.len();
        let depth: Vec<usize> = (0..n)
            .map(|i| (0..n).filter(|&j| j != i && list[j].1.contains(list[i].1)).count())
            .collect();
        let regions = self.regions_of(feature);
        let chosen: Vec<usize> = (0..n)
            .filter(|&i| match regions {
                None => depth[i] % 2 == 0,
                Some(r) => r.contains(&list[i].0),
            })
            .collect();
        if chosen.is_empty() {
            return Err("не выбрано ни одной области эскиза".into());
        }
        let mut out = Vec::new();
        for i in chosen {
            let outer_w = list[i].1.wire(&self.plane)?;
            let mut holes = Vec::new();
            for k in 0..n {
                if depth[k] == depth[i] + 1 && list[i].1.contains(list[k].1) {
                    holes.push((list[k].1.wire(&self.plane)?, list[k].1.outline()));
                }
            }
            out.push((outer_w, list[i].1.outline(), holes));
        }
        Ok(out)
    }

    /// Строит тела-призмы для операции `feature`: если для неё задан выбор ограниченных областей
    /// на чертеже (`region_anchors`) или контуры эскиза пересекаются — использует планарное разбиение `regions`.
    pub fn prisms_for_feature(&self, dir: DVec3, feature: u64) -> Result<Vec<Shape>, String> {
        if let Some(anchors) = self.region_anchors_of(feature) {
            if anchors.is_empty() {
                return Err("не выбрано ни одной области эскиза".into());
            }
            return self.prisms_from_anchors(dir, Some(anchors));
        }
        if let Some(sel) = self.regions_of(feature) {
            return self.prisms(dir, Some(sel));
        }
        match self.prisms(dir, None) {
            Ok(shapes) => {
                // Если отдельные фигуры без выбора на самом деле пересекаются, строим тоже корректно?
                // Пока возвращаем штатный результат для непересекающихся, но проверяем: если фигур >= 2 и есть пересечения — лучше использовать regions.
                if self.has_crossings_between_shapes() {
                    return self.prisms_from_anchors(dir, None);
                }
                Ok(shapes)
            }
            Err(err) => {
                if self.shapes.len() > 1 && self.has_crossings_between_shapes() {
                    if let Ok(shapes) = self.prisms_from_anchors(dir, None) {
                        return Ok(shapes);
                    }
                }
                Err(err)
            }
        }
    }

    fn has_crossings_between_shapes(&self) -> bool {
        let non_constr: Vec<&SketchShape> = self.shapes.iter().filter(|s| !s.is_construction()).collect();
        if non_constr.len() < 2 {
            return false;
        }
        let regs = self.extract_regions();
        // Если число элементарных ограниченных областей больше числа замкнутых фигур (или есть отсекающие открытые линии), значит есть разбиение.
        let closed_count = non_constr.iter().filter(|s| s.is_closed()).count();
        !regs.is_empty() && (regs.len() > closed_count || non_constr.iter().any(|s| !s.is_closed()))
    }

    fn prisms_from_anchors(&self, dir: DVec3, anchors: Option<&[DVec2]>) -> Result<Vec<Shape>, String> {
        let regs = self.extract_regions();
        if regs.is_empty() {
            return Err("в эскизе нет ни одной замкнутой ограниченной области".into());
        }
        let chosen: Vec<usize> = match anchors {
            Some(list) => (0..regs.len())
                .filter(|&i| list.iter().any(|&pt| regs[i].contains_point(pt)))
                .collect(),
            None => (0..regs.len()).filter(|&i| regs[i].depth % 2 == 0).collect(),
        };
        if chosen.is_empty() {
            return Err("не выбрано ни одной области эскиза".into());
        }
        let dir_unit = dir.normalize();
        let hole_plane = self.plane.shifted(-dir_unit.dot(self.plane.normal()));
        let hole_dir = dir + dir_unit * 2.0;

        let mut out = Vec::new();
        for &i in &chosen {
            let wire = SketchRegion::wire_for(&regs[i].outer, &self.plane)?;
            let face = Face::from_wire(&wire);
            let mut solid: Shape = face.extrude(dir).into();
            for (hk, hole_segs) in regs[i].holes.iter().enumerate() {
                // Если вложенная дырка тоже выбрана — не вырезаем её, чтобы не плодить лишних стыков.
                let hole_selected = chosen.iter().any(|&cj| {
                    regs[cj].depth == regs[i].depth + 1
                        && shape::point_in_polygon(&regs[i].hole_polys[hk], regs[cj].anchor)
                });
                if hole_selected {
                    continue;
                }
                let hole_wire = SketchRegion::wire_for(hole_segs, &hole_plane)?;
                let hole_face = Face::from_wire(&hole_wire);
                let hole: Shape = hole_face.extrude(hole_dir).into();
                solid = solid.subtract(&hole).shape;
            }
            out.push(solid);
        }
        Ok(out)
    }

    /// Тела-призмы из выбранных областей эскиза: область — фигура без вложенных в неё фигур (они — отверстия).
    /// `regions` — номера фигур; `None` — по умолчанию.
    pub fn prisms(&self, dir: DVec3, regions: Option<&[usize]>) -> Result<Vec<Shape>, String> {
        // Линии построения в тело не входят.
        let list: Vec<(usize, &SketchShape)> =
            self.shapes.iter().enumerate().filter(|(_, s)| !s.is_construction()).collect();
        if list.is_empty() {
            return Err("эскиз пуст".into());
        }
        if list.iter().any(|(_, s)| !s.is_closed()) {
            return Err("в эскизе есть незамкнутый контур — завершите его щелчком по первой точке".into());
        }
        let n = list.len();
        let depth: Vec<usize> = (0..n)
            .map(|i| (0..n).filter(|&j| j != i && list[j].1.contains(list[i].1)).count())
            .collect();
        let chosen: Vec<usize> = (0..n)
            .filter(|&i| match regions {
                None => depth[i] % 2 == 0,
                Some(r) => r.contains(&list[i].0),
            })
            .collect();
        if chosen.is_empty() {
            return Err("не выбрано ни одной области эскиза".into());
        }
        let dir_unit = dir.normalize();
        // Отверстия вытягиваем с запасом в обе стороны, чтобы булева операция была устойчивой.
        let hole_plane = self.plane.shifted(-dir_unit.dot(self.plane.normal()));
        let hole_dir = dir + dir_unit * 2.0;

        let mut out = Vec::new();
        for i in chosen {
            let face = Face::from_wire(&list[i].1.wire(&self.plane)?);
            let mut solid: Shape = face.extrude(dir).into();
            for k in 0..n {
                if depth[k] == depth[i] + 1 && list[i].1.contains(list[k].1) {
                    let hole_face = Face::from_wire(&list[k].1.wire(&hole_plane)?);
                    let hole: Shape = hole_face.extrude(hole_dir).into();
                    solid = solid.subtract(&hole).shape;
                }
            }
            out.push(solid);
        }
        Ok(out)
    }
}
