//! 2D-эскиз: контуры, размеры, подложка, выбор областей вытягивания и привязка к грани.

pub mod constraints;
pub mod ops;
pub mod regions;
pub mod shape;

pub use constraints::{Dim, DimMode, DimRef, ExtKey, Pick, Relation, StoredRelation};
pub use ops::{apply_sketch_op, shape_snap_points, OpKind, OpParams, SnapKind, SnapTargets};
pub use regions::SketchRegion;
pub use shape::{
    arc_center, arc_mid, arc_radius, bulge_through, cubic_points, segment_points, PathPoint, Plane,
    SketchShape, MIN_SIZE,
};

use glam::{DVec2, DVec3};
use opencascade::angle::Angle;
use opencascade::primitives::{Edge, Face, Shape, Wire};
use serde::{Deserialize, Serialize};

/// Ось вращения для бобышки по вращению контура.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum RevolveAxis {
    /// Прямой отрезок на другом эскизе: `(id_эскиза, индекс_фигуры, индекс_сегмента)`.
    OtherSketchSegment(u64, usize, usize),
    /// Прямой отрезок в этом эскизе (фигура, сегмент), в том числе штриховая осевая линия.
    Segment(usize, usize),
    /// Ось X плоскости эскиза (вдоль `plane.x` через начало координат).
    SketchX,
    /// Ось Y плоскости эскиза (вдоль `plane.y` через начало координат).
    SketchY,
    /// Глобальная ось Z через начало эскиза.
    GlobalZ,
}

impl From<RevolveAxis> for HelixAxis {
    fn from(ax: RevolveAxis) -> Self {
        match ax {
            RevolveAxis::OtherSketchSegment(id, si, sg) => {
                HelixAxis::OtherSketchSegment(id, si, sg)
            }
            RevolveAxis::Segment(si, sg) => HelixAxis::Segment(si, sg),
            RevolveAxis::SketchX => HelixAxis::SketchX,
            RevolveAxis::SketchY => HelixAxis::SketchY,
            RevolveAxis::GlobalZ => HelixAxis::GlobalZ,
        }
    }
}

impl TryFrom<HelixAxis> for RevolveAxis {
    type Error = ();
    fn try_from(ax: HelixAxis) -> Result<Self, ()> {
        Ok(match ax {
            HelixAxis::OtherSketchSegment(id, si, sg) => {
                RevolveAxis::OtherSketchSegment(id, si, sg)
            }
            HelixAxis::Segment(si, sg) => RevolveAxis::Segment(si, sg),
            HelixAxis::SketchX => RevolveAxis::SketchX,
            HelixAxis::SketchY => RevolveAxis::SketchY,
            HelixAxis::GlobalZ => RevolveAxis::GlobalZ,
        })
    }
}

/// Ось построения спирали (в том числе отрезок, нарисованный на другом эскизе).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum HelixAxis {
    /// Прямой отрезок на другом эскизе: `(id_эскиза, индекс_фигуры, индекс_сегмента)`.
    OtherSketchSegment(u64, usize, usize),
    /// Прямой отрезок в том же эскизе: `(индекс_фигуры, индекс_сегмента)`.
    Segment(usize, usize),
    /// Ось X плоскости исходного эскиза.
    SketchX,
    /// Ось Y плоскости исходного эскиза.
    SketchY,
    /// Глобальная ось Z через центр окружности / профиля.
    GlobalZ,
}

/// Режим построения спирали по эскизу.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HelixMode {
    /// Базовая окружность задаёт цилиндр спирали, проволока имеет круглый диаметр `section_diameter`.
    #[default]
    OnCircle,
    /// Выбранный контур эскиза является сечением витка, закручиваемым вокруг оси.
    Profile,
}

/// Опора эскиза, если он создан на плоской грани тела или на вспомогательной плоскости.
/// При изменении предыдущих элементов плоскость эскиза обновляется вслед за опорой.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SketchSupport {
    Face { point: DVec3, normal: DVec3 },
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
        (0..self.shapes.len())
            .filter(|&i| !self.shapes[i].is_construction() && self.shapes[i].is_closed())
            .collect()
    }

    /// Области по умолчанию: внешние контуры и «острова» внутри отверстий (чётная вложенность).
    #[allow(dead_code)]
    pub fn default_regions(&self) -> Vec<usize> {
        let list = self.region_candidates();
        list.iter()
            .copied()
            .filter(|&i| {
                list.iter()
                    .filter(|&&j| j != i && self.shapes[j].contains(&self.shapes[i]))
                    .count()
                    % 2
                    == 0
            })
            .collect()
    }

    /// Области, выбранные для операции; `None` — по умолчанию.
    pub fn regions_of(&self, feature: u64) -> Option<&[usize]> {
        self.region_sel
            .iter()
            .find(|(f, _)| *f == feature)
            .map(|(_, l)| l.as_slice())
    }

    /// Области, которые вытянет операция: выбранные или по умолчанию.
    #[allow(dead_code)]
    pub fn active_regions(&self, feature: u64) -> Vec<usize> {
        self.regions_of(feature)
            .map(<[usize]>::to_vec)
            .unwrap_or_else(|| self.default_regions())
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
        self.region_anchors
            .iter()
            .find(|(f, _)| *f == feature)
            .map(|(_, l)| l.as_slice())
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
                .filter(|&i| {
                    shape_ids.iter().any(|&si| {
                        self.shapes.get(si).is_some_and(|sh| {
                            let o = sh.outline();
                            shape::point_in_polygon(&o, regs[i].anchor)
                        })
                    })
                })
                .collect();
        }
        (0..regs.len())
            .filter(|&i| regs[i].depth % 2 == 0)
            .collect()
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

    /// Отмечает все элементарные области эскиза для операции `feature` (или очищает выбор при `select == false`).
    pub fn set_all_regions(&mut self, feature: u64, select: bool) {
        self.region_sel.retain(|(f, _)| *f != feature);
        self.region_anchors.retain(|(f, _)| *f != feature);
        let anchors = if select {
            self.extract_regions()
                .into_iter()
                .map(|r| r.anchor)
                .collect()
        } else {
            Vec::new()
        };
        self.region_anchors.push((feature, anchors));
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
            RevolveAxis::OtherSketchSegment(..) => {
                Err("ось вращения задана на другом эскизе".into())
            }
            RevolveAxis::GlobalZ => Ok((self.plane.origin, DVec3::Z)),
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
        let dir = axis_dir
            .try_normalize()
            .ok_or("ось вращения имеет нулевую длину")?;
        let o2 = self.plane.to_local(axis_origin);
        let d2 = DVec2::new(dir.dot(self.plane.x), dir.dot(self.plane.y));
        let in_plane_axis = d2.length() > 1e-6
            && (axis_origin - self.plane.origin)
                .dot(self.plane.normal())
                .abs()
                < 1e-3;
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
        let angle = if angle_deg >= 359.999 {
            None
        } else {
            Some(Angle::Degrees(angle_deg))
        };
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

    /// Возвращает активные окружности эскиза `(cx, cy, r)` для построения спирали в режиме `OnCircle`.
    pub fn active_circles_for_feature(&self, feature: u64) -> Vec<(f64, f64, f64)> {
        let mut all: Vec<(usize, f64, f64, f64)> = self
            .shapes
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| match *s {
                SketchShape::Circle { cx, cy, r } => Some((idx, cx, cy, r)),
                _ => None,
            })
            .collect();
        if all.is_empty() {
            return Vec::new();
        }
        if let Some(anchors) = self.region_anchors_of(feature) {
            let regs = self.extract_regions();
            let chosen: Vec<usize> = (0..regs.len())
                .filter(|&i| anchors.iter().any(|&pt| regs[i].contains_point(pt)))
                .collect();
            let matched: Vec<(f64, f64, f64)> = all
                .iter()
                .filter(|(_, cx, cy, r)| {
                    chosen.iter().any(|&ri| {
                        let pts = &regs[ri].outer_poly;
                        !pts.is_empty() && {
                            let c = DVec2::new(*cx, *cy);
                            pts.iter().all(|p| ((*p - c).length() - *r).abs() < 0.25)
                        }
                    })
                })
                .map(|&(_, cx, cy, r)| (cx, cy, r))
                .collect();
            if !matched.is_empty() {
                return matched;
            }
        }
        if let Some(sel) = self.regions_of(feature) {
            let filtered: Vec<(f64, f64, f64)> = all
                .iter()
                .filter(|(idx, ..)| sel.contains(idx))
                .map(|&(_, cx, cy, r)| (cx, cy, r))
                .collect();
            if !filtered.is_empty() {
                return filtered;
            }
        }
        // Если одна окружность — берём её (даже если она помечена как вспомогательная),
        // иначе отдаём приоритет не-вспомогательным.
        let non_constr: Vec<(f64, f64, f64)> = all
            .iter()
            .filter(|(idx, ..)| !self.shapes[*idx].is_construction())
            .map(|&(_, cx, cy, r)| (cx, cy, r))
            .collect();
        if non_constr.is_empty() {
            all.drain(..)
                .take(1)
                .map(|(_, cx, cy, r)| (cx, cy, r))
                .collect()
        } else {
            non_constr
        }
    }

    /// Строит одно или несколько тел винтовой спирали для операции `feature` вдоль оси `(axis_origin, axis_dir)`.
    pub fn helices_for_feature(
        &self,
        axis_origin: DVec3,
        axis_dir: DVec3,
        mode: HelixMode,
        pitch: f64,
        turns: f64,
        section_diameter: f64,
        left_hand: bool,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        if !pitch.is_finite() || pitch < MIN_SIZE {
            return Err("шаг спирали должен быть больше нуля".into());
        }
        if !turns.is_finite() || turns < 0.05 || turns > 200.0 {
            return Err("число витков должно быть от 0.05 до 200".into());
        }
        let dir = axis_dir
            .try_normalize()
            .ok_or("ось спирали имеет нулевую длину")?;

        match mode {
            HelixMode::OnCircle => {
                if !section_diameter.is_finite() || section_diameter < MIN_SIZE {
                    return Err("диаметр сечения должен быть больше нуля".into());
                }
                if section_diameter >= pitch - 1e-4 {
                    return Err(
                        "диаметр сечения должен быть меньше шага спирали (иначе витки перекроются)"
                            .into(),
                    );
                }
                let circles = self.active_circles_for_feature(feature);
                if circles.is_empty() {
                    return Err(
                        "в эскизе не найдена окружность — нарисуйте окружность или выберите режим «Профиль из эскиза»"
                            .into(),
                    );
                }
                let proj_x = self.plane.x - dir * self.plane.x.dot(dir);
                let proj_y = self.plane.y - dir * self.plane.y.dot(dir);
                let base_u = proj_x
                    .try_normalize()
                    .or_else(|| proj_y.try_normalize())
                    .unwrap_or_else(|| any_perp_unit(dir));
                let mut out = Vec::new();
                for (cx, cy, r) in circles {
                    if section_diameter * 0.5 >= r - 1e-4 {
                        return Err(
                            "радиус сечения должен быть меньше радиуса базовой окружности".into(),
                        );
                    }
                    let c3 = self.plane.to_world(DVec2::new(cx, cy));
                    let axis_p0 = axis_origin + dir * (c3 - axis_origin).dot(dir);
                    let (spine, t_start) =
                        build_helix_wire(axis_p0, dir, base_u, pitch, turns, r, left_hand);
                    let p0 = axis_p0 + base_u * r;
                    let prof =
                        Wire::from_edges([&Edge::circle(p0, t_start, section_diameter * 0.5)]);
                    out.push(prof.sweep_along_pipe(&spine, false)?);
                }
                Ok(out)
            }
            HelixMode::Profile => {
                let profiles = self.selected_profiles_for_feature(feature)?;
                let mut out = Vec::new();
                for (outer_wire, outer_pts, holes) in profiles {
                    let (mut min_p, mut max_p) =
                        (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
                    for &p in &outer_pts {
                        min_p = min_p.min(p);
                        max_p = max_p.max(p);
                    }
                    let c2 = (min_p + max_p) * 0.5;
                    let c3 = self.plane.to_world(c2);
                    let axis_p0 = axis_origin + dir * (c3 - axis_origin).dot(dir);
                    let rad_vec = c3 - axis_p0;
                    let radius = rad_vec.length();
                    if radius < MIN_SIZE {
                        return Err(
                            "центр профиля лежит слишком близко к оси — переключите режим на «По окружности» или сместите контур от оси"
                                .into(),
                        );
                    }
                    let u = rad_vec / radius;
                    let (spine, t_start) =
                        build_helix_wire(axis_p0, dir, u, pitch, turns, radius, left_hand);
                    if self.plane.normal().dot(t_start).abs() < 0.12 {
                        return Err(
                            "плоскость профиля почти параллельна траектории спирали — нарисуйте профиль на перпендикулярной плоскости или выберите режим «По окружности»"
                                .into(),
                        );
                    }
                    let solid = sweep_profile_along(&outer_wire, &holes, &spine, true)?;
                    out.push(solid);
                }
                Ok(out)
            }
        }
    }

    /// Протягивает выбранные замкнутые профили эскиза вдоль заданной траектории `path_wire`.
    pub fn sweeps_for_feature(
        &self,
        path_wire: &Wire,
        frenet: bool,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        let profiles = self.selected_profiles_for_feature(feature)?;
        let mut out = Vec::with_capacity(profiles.len());
        for (outer_wire, _, holes) in profiles {
            let solid = sweep_profile_along(&outer_wire, &holes, path_wire, frenet)?;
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
                None => (0..regs.len())
                    .filter(|&i| regs[i].depth % 2 == 0)
                    .collect(),
            };
            if chosen.is_empty() {
                return Err("не выбрано ни одной области эскиза".into());
            }
            let mut out = Vec::new();
            for &i in &chosen {
                let outer_w = SketchRegion::wire_for(&regs[i].outer, &self.plane)?;
                let mut holes = Vec::new();
                for (hk, hole_segs) in regs[i].holes.iter().enumerate() {
                    if !hole_fully_selected(&chosen, &regs, &regs[i].hole_polys[hk]) {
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

        let list: Vec<(usize, &SketchShape)> = self
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_construction())
            .collect();
        if list.is_empty() {
            return Err("эскиз пуст".into());
        }
        if list.iter().any(|(_, s)| !s.is_closed()) {
            return Err(
                "в эскизе есть незамкнутый контур — завершите его щелчком по первой точке".into(),
            );
        }
        let n = list.len();
        let depth: Vec<usize> = (0..n)
            .map(|i| {
                (0..n)
                    .filter(|&j| j != i && list[j].1.contains(list[i].1))
                    .count()
            })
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

    /// Строит призмы по нормали `dir_sign` (+1 или -1): на глубину `d1` в первую сторону
    /// и `d2` в противоположную сторону одним цельным телом (без внутреннего стыка на плоскости старта).
    pub fn prisms_two_sided(
        &self,
        dir_sign: f64,
        d1: f64,
        d2: f64,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        self.prisms_two_sided_from(0.0, dir_sign, d1, d2, feature)
    }

    fn extrude_setup(&self, start_offset: f64, dir_sign: f64, d1: f64, d2: f64) -> (Plane, DVec3) {
        let start_plane = if start_offset.abs() > 1e-9 {
            self.plane.shifted(start_offset)
        } else {
            self.plane
        };
        let base_plane = if d2 > 0.0 {
            start_plane.shifted(-d2 * dir_sign)
        } else {
            start_plane
        };
        let dir = self.plane.normal() * (d1 + d2) * dir_sign;
        (base_plane, dir)
    }

    /// То же, что `prisms_two_sided`, но с началом вытягивания на плоскости, смещённой на `start_offset`
    /// вдоль нормали эскиза (мм).
    pub fn prisms_two_sided_from(
        &self,
        start_offset: f64,
        dir_sign: f64,
        d1: f64,
        d2: f64,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        let (base_plane, dir) = self.extrude_setup(start_offset, dir_sign, d1, d2);
        self.prisms_on_plane(&base_plane, dir, feature)
    }

    /// Тонкостенное вытягивание эскиза (замкнутых или разомкнутых контуров) с толщиной стенки `wall` (мм).
    pub fn thin_prisms_two_sided_from(
        &self,
        start_offset: f64,
        dir_sign: f64,
        d1: f64,
        d2: f64,
        wall: f64,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        let (base_plane, dir) = self.extrude_setup(start_offset, dir_sign, d1, d2);
        let sel = self.regions_of(feature);
        let dir_unit = dir.normalize();
        let hole_plane = base_plane.shifted(-dir_unit.dot(base_plane.normal()));
        let hole_dir = dir + dir_unit * 2.0;

        let mut out = Vec::new();
        for (i, shape) in self.shapes.iter().enumerate() {
            if shape.is_construction() || sel.is_some_and(|s| !s.contains(&i)) {
                continue;
            }
            if shape.is_closed() {
                let (outer_sh, inner_sh) = match (shape.offset(wall * 0.5), shape.offset(-wall * 0.5)) {
                    (Ok(o), Ok(in_sh)) => (o, in_sh),
                    _ => (shape.offset(wall)?, shape.clone()),
                };
                let outer_face = Face::from_wire(&outer_sh.wire(&base_plane)?);
                let inner_face = Face::from_wire(&inner_sh.wire(&hole_plane)?);
                let outer: Shape = outer_face.extrude(dir).into();
                let inner: Shape = inner_face.extrude(hole_dir).into();
                out.push(outer.subtract(&inner).shape);
            } else {
                let ribbon = open_ribbon_shape(&shape.outline(), wall)?;
                let face = Face::from_wire(&ribbon.wire(&base_plane)?);
                out.push(face.extrude(dir).into());
            }
        }
        if out.is_empty() {
            return Err("в эскизе нет подходящих контуров для тонкостенного вытягивания".into());
        }
        Ok(out)
    }

    fn prisms_on_plane(
        &self,
        plane: &Plane,
        dir: DVec3,
        feature: u64,
    ) -> Result<Vec<Shape>, String> {
        if let Some(anchors) = self.region_anchors_of(feature) {
            if anchors.is_empty() {
                return Err("не выбрано ни одной области эскиза".into());
            }
            return self.prisms_from_anchors_on(plane, dir, Some(anchors));
        }
        if let Some(sel) = self.regions_of(feature) {
            return self.prisms_on(plane, dir, Some(sel));
        }
        match self.prisms_on(plane, dir, None) {
            Ok(shapes) => {
                // Если отдельные фигуры без выбора на самом деле пересекаются, строим через regions.
                if self.has_crossings_between_shapes() {
                    return self.prisms_from_anchors_on(plane, dir, None);
                }
                Ok(shapes)
            }
            Err(err) => {
                if self.shapes.len() > 1 && self.has_crossings_between_shapes() {
                    if let Ok(shapes) = self.prisms_from_anchors_on(plane, dir, None) {
                        return Ok(shapes);
                    }
                }
                Err(err)
            }
        }
    }

    fn has_crossings_between_shapes(&self) -> bool {
        let non_constr: Vec<&SketchShape> = self
            .shapes
            .iter()
            .filter(|s| !s.is_construction())
            .collect();
        if non_constr.len() < 2 {
            return false;
        }
        let regs = self.extract_regions();
        // Если есть разбиение на пересекающиеся области, отсекающие открытые линии или 3+ уровня вложенности — строим через regions.
        let closed_count = non_constr.iter().filter(|s| s.is_closed()).count();
        !regs.is_empty()
            && (regs.len() > closed_count
                || non_constr.iter().any(|s| !s.is_closed())
                || regs.iter().any(|r| r.depth >= 2))
    }

    fn prisms_from_anchors_on(
        &self,
        plane: &Plane,
        dir: DVec3,
        anchors: Option<&[DVec2]>,
    ) -> Result<Vec<Shape>, String> {
        let regs = self.extract_regions();
        if regs.is_empty() {
            return Err("в эскизе нет ни одной замкнутой ограниченной области".into());
        }
        let chosen: Vec<usize> = match anchors {
            Some(list) => (0..regs.len())
                .filter(|&i| list.iter().any(|&pt| regs[i].contains_point(pt)))
                .collect(),
            None => (0..regs.len())
                .filter(|&i| regs[i].depth % 2 == 0)
                .collect(),
        };
        if chosen.is_empty() {
            return Err("не выбрано ни одной области эскиза".into());
        }
        let dir_unit = dir.normalize();
        let hole_plane = plane.shifted(-dir_unit.dot(plane.normal()));
        let hole_dir = dir + dir_unit * 2.0;

        let mut out = Vec::new();
        for &i in &chosen {
            let wire = SketchRegion::wire_for(&regs[i].outer, plane)?;
            let face = Face::from_wire(&wire);
            let mut solid: Shape = face.extrude(dir).into();
            for (hk, hole_segs) in regs[i].holes.iter().enumerate() {
                // Если вся внутренняя область отверстия выбрана целиком — не вырезаем его, чтобы не плодить лишних стыков.
                if hole_fully_selected(&chosen, &regs, &regs[i].hole_polys[hk]) {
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

    fn prisms_on(
        &self,
        plane: &Plane,
        dir: DVec3,
        regions: Option<&[usize]>,
    ) -> Result<Vec<Shape>, String> {
        // Линии построения в тело не входят.
        let list: Vec<(usize, &SketchShape)> = self
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_construction())
            .collect();
        if list.is_empty() {
            return Err("эскиз пуст".into());
        }
        if list.iter().any(|(_, s)| !s.is_closed()) {
            return Err(
                "в эскизе есть незамкнутый контур — завершите его щелчком по первой точке".into(),
            );
        }
        let n = list.len();
        let depth: Vec<usize> = (0..n)
            .map(|i| {
                (0..n)
                    .filter(|&j| j != i && list[j].1.contains(list[i].1))
                    .count()
            })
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
        let hole_plane = plane.shifted(-dir_unit.dot(plane.normal()));
        let hole_dir = dir + dir_unit * 2.0;

        let mut out = Vec::new();
        for i in chosen {
            let face = Face::from_wire(&list[i].1.wire(plane)?);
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

/// Проверяет, что внутри отверстия `hole_poly` выбраны абсолютно все элементарные подобласти.
fn hole_fully_selected(chosen: &[usize], regs: &[SketchRegion], hole_poly: &[DVec2]) -> bool {
    let mut any_inside = false;
    for (idx, reg) in regs.iter().enumerate() {
        if shape::point_in_polygon(hole_poly, reg.anchor) {
            any_inside = true;
            if !chosen.contains(&idx) {
                return false;
            }
        }
    }
    any_inside
}

/// Строит замкнутое тело, протягивая `outer_wire` (и вычитая `holes`) вдоль 3D-траектории `spine`.
fn sweep_profile_along(
    outer_wire: &Wire,
    holes: &[(Wire, Vec<DVec2>)],
    spine: &Wire,
    frenet: bool,
) -> Result<Shape, String> {
    let mut solid = outer_wire.sweep_along_pipe(spine, frenet)?;
    for (hole_wire, _) in holes {
        let hole = hole_wire.sweep_along_pipe(spine, frenet)?;
        solid = solid.subtract(&hole).shape;
    }
    Ok(solid)
}

/// Произвольный единичный вектор, перпендикулярный `dir`.
fn any_perp_unit(dir: DVec3) -> DVec3 {
    let ref_v = if dir.z.abs() < 0.9 {
        DVec3::Z
    } else {
        DVec3::X
    };
    dir.cross(ref_v).normalize()
}

/// Строит BSpline-траекторию круговой цилиндрической спирали и возвращает `(wire, начальная_касательная)`.
fn build_helix_wire(
    axis_p0: DVec3,
    axis_dir: DVec3,
    u: DVec3,
    pitch: f64,
    turns: f64,
    radius: f64,
    left_hand: bool,
) -> (Wire, DVec3) {
    let v = axis_dir.cross(u).normalize();
    let hand = if left_hand { -1.0 } else { 1.0 };
    let total_angle = hand * std::f64::consts::TAU * turns;
    let total_height = pitch * turns;
    let steps = ((turns * 18.0).ceil() as usize).clamp(16, 1800);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let ang = total_angle * t;
        let p = axis_p0 + (u * ang.cos() + v * ang.sin()) * radius + axis_dir * (total_height * t);
        pts.push(p);
    }
    let deriv = |t: f64| -> DVec3 {
        let ang = total_angle * t;
        let radial_tan = (-u * ang.sin() + v * ang.cos()) * (radius * total_angle);
        (radial_tan + axis_dir * total_height).normalize()
    };
    let t_start = deriv(0.0);
    let edge = Edge::spline_from_points(pts, None);
    (Wire::from_edges([&edge]), t_start)
}

/// Строит замкнутую полосу шириной `wall` вдоль открытой ломаной `pts`.
fn open_ribbon_shape(pts: &[DVec2], wall: f64) -> Result<SketchShape, String> {
    if pts.len() < 2 || wall < MIN_SIZE {
        return Err("для тонкостенного вытягивания нужен контур из ≥ 2 точек".into());
    }
    let half = wall * 0.5;
    let mut left = Vec::with_capacity(pts.len());
    let mut right = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        let tangent = if i == 0 {
            pts[1] - pts[0]
        } else if i + 1 == pts.len() {
            pts[i] - pts[i - 1]
        } else {
            let a = (pts[i] - pts[i - 1]).normalize_or_zero();
            let b = (pts[i + 1] - pts[i]).normalize_or_zero();
            let sum = a + b;
            if sum.length_squared() > 1e-10 { sum } else { b }
        };
        let t = tangent.normalize_or_zero();
        if t.length_squared() < 1e-12 {
            continue;
        }
        let n = DVec2::new(-t.y, t.x) * half;
        left.push(pts[i] + n);
        right.push(pts[i] - n);
    }
    if left.len() < 2 {
        return Err("вырожденный контур для тонкостенного вытягивания".into());
    }
    let mut loop_pts: Vec<PathPoint> = left.into_iter().map(PathPoint::new).collect();
    for p in right.into_iter().rev() {
        loop_pts.push(PathPoint::new(p));
    }
    Ok(SketchShape::Path {
        points: loop_pts,
        closed: true,
    })
}
