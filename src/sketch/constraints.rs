//! Размеры, привязки и решатель постоянных взаимосвязей эскиза.

use super::shape::{
    arc_center, arc_mid, arc_radius, bulge_through, segment_distance, segment_points, PathPoint,
    SketchShape, MIN_SIZE,
};
use super::{Sketch, BODY, BODY_CANDIDATE, EXT_MID_BASE, EXT_QUAD_BASE};
use glam::DVec2;
use serde::{Deserialize, Serialize};

/// Особая точка дуги: середина или крайняя точка по осям X/Y.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArcPointKind {
    /// Середина дуги.
    Mid,
    /// Крайняя точка по направлению оси (0: правая +X, 1: верхняя +Y, 2: левая -X, 3: нижняя -Y).
    Quad(u8),
}

/// Элемент эскиза, к которому привязывается размер.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum DimRef {
    /// Начало координат эскиза.
    Origin,
    /// Характерная точка фигуры: (фигура, номер в `SketchShape::points`).
    Point(usize, usize),
    /// Сегмент контура или сторона прямоугольника: (фигура, номер сегмента).
    Segment(usize, usize),
    /// Особая точка дуги (середина или крайняя верх/низ/лево/право): (фигура, сегмент, вид).
    ArcPoint(usize, usize, ArcPointKind),
    Circle(usize),
    /// Элемент более раннего эскиза (он только измеряется, не двигается): (эскиз, фигура, номер, это сегмент).
    Ext(u64, usize, usize, bool),
}

/// Ключ элемента более раннего эскиза: (эскиз, фигура, номер точки или сегмента, это сегмент).
pub type ExtKey = (u64, usize, usize, bool);

/// Нельзя двигать при подгонке размера: начало координат и элементы других эскизов.
fn immovable(r: DimRef) -> bool {
    matches!(r, DimRef::Origin | DimRef::Ext(..))
}

/// Крайняя точка дуги по оси `q` (0: +X, 1: +Y, 2: -X, 3: -Y), если она лежит строго внутри дуги.
fn arc_quad_point(a: DVec2, b: DVec2, bulge: f64, q: u8) -> Option<DVec2> {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    if bulge.abs() <= 1e-9 || (b - a).length() <= 1e-9 {
        return None;
    }
    let ang = match q {
        0 => 0.0,
        1 => FRAC_PI_2,
        2 => PI,
        _ => -FRAC_PI_2,
    };
    let c = arc_center(a, b, bulge);
    let r = arc_radius(a, b, bulge);
    let a0 = (a.y - c.y).atan2(a.x - c.x);
    let sw = 4.0 * bulge.atan();
    let d = if sw > 0.0 {
        (ang - a0).rem_euclid(TAU)
    } else {
        (a0 - ang).rem_euclid(TAU)
    };
    if d > sw.abs() + 1e-6 {
        return None;
    }
    Some(c + DVec2::new(ang.cos(), ang.sin()) * r)
}

/// Середина и крайние точки (+X, +Y, -X, -Y) дуги, доступные для привязки размеров.
fn arc_seg_points(a: DVec2, b: DVec2, bulge: f64) -> Vec<(DVec2, ArcPointKind)> {
    if bulge.abs() <= 1e-9 || (b - a).length() <= 1e-9 {
        return Vec::new();
    }
    let mid = arc_mid(a, b, bulge);
    let mut out = vec![(mid, ArcPointKind::Mid)];
    for q in 0..4 {
        if let Some(pt) = arc_quad_point(a, b, bulge, q) {
            if (pt - a).length() > 1e-3 && (pt - b).length() > 1e-3 && (pt - mid).length() > 1e-3 {
                out.push((pt, ArcPointKind::Quad(q)));
            }
        }
    }
    out
}

/// Подбирает новый `bulge` дуги между фиксированными концами `(a, b)`, чтобы особая точка `kind` сместилась к `target`.
fn bulge_for_arc_point(
    a: DVec2,
    b: DVec2,
    bulge: f64,
    kind: ArcPointKind,
    target: DVec2,
) -> Option<f64> {
    if bulge.abs() <= 1e-9 || (b - a).length() <= 1e-9 {
        return None;
    }
    let same_side = |nb: f64| nb.is_finite() && nb.abs() >= 1e-4 && nb * bulge > 0.0;
    match kind {
        ArcPointKind::Mid => {
            let nb = bulge_through(a, b, target);
            same_side(nb).then_some(nb)
        }
        ArcPointKind::Quad(q) => {
            let sign = bulge.signum();
            let axis = match q {
                0 => DVec2::X,
                1 => DVec2::Y,
                2 => -DVec2::X,
                _ => -DVec2::Y,
            };
            let goal = target.dot(axis);
            let eval = |mag: f64| arc_quad_point(a, b, sign * mag, q).map(|pt| pt.dot(axis));
            let samples = [
                0.005, 0.02, 0.05, 0.1, 0.2, 0.4, 0.7, 1.0, 1.5, 2.5, 4.5, 8.0,
            ];
            let mut best: Option<(f64, f64)> = None;
            let mut bracket = None;
            let mut prev: Option<(f64, f64)> = None;
            for &m in &samples {
                if let Some(v) = eval(m) {
                    let err = (v - goal).abs();
                    if best.is_none_or(|(_, be)| err < be) {
                        best = Some((m, err));
                    }
                    if let Some((pm, pv)) = prev {
                        if (pv - goal) * (v - goal) <= 0.0 {
                            bracket = Some((pm, m));
                            break;
                        }
                    }
                    prev = Some((m, v));
                }
            }
            if let Some((mut lo, mut hi)) = bracket {
                let mut vlo = eval(lo)?;
                for _ in 0..40 {
                    let mid = 0.5 * (lo + hi);
                    let Some(vm) = eval(mid) else { break };
                    if (vlo - goal) * (vm - goal) <= 0.0 {
                        hi = mid;
                    } else {
                        lo = mid;
                        vlo = vm;
                    }
                }
                let nb = sign * 0.5 * (lo + hi);
                return same_side(nb).then_some(nb);
            }
            best.and_then(|(m, err)| (err < 1.0).then_some(sign * m))
        }
    }
}

/// Точка, которую стрелкой выбирают для связи: обычная точка (или начало координат) либо середина сегмента.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    Ref(DimRef),
    /// Середина сегмента: (фигура, номер сегмента).
    Mid(usize, usize),
    /// Неподвижная точка вне эскиза в его координатах: середина отрезка более раннего эскиза,
    /// вершина или середина ребра тела в плоскости эскиза.
    Fixed(DVec2),
}

/// Как измеряется расстояние между двумя точками.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum DimMode {
    Aligned,
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Dim {
    /// Длина отрезка, радиус дуги, сторона прямоугольника или диаметр окружности.
    Size(DimRef),
    /// Расстояние между двумя элементами. При вводе значения первый остаётся на месте, сдвигается второй.
    Distance(DimRef, DimRef, DimMode),
    /// Угол между двумя отрезками в градусах (0…180). При вводе значения поворачивается второй.
    Angle(DimRef, DimRef),
}

/// Взаимосвязь двух элементов эскиза.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Relation {
    Parallel,
    Perpendicular,
    Collinear,
    Coincident,
    /// Точка в середине отрезка.
    Midpoint,
    /// Две точки на одной горизонтали (одинаковая Y).
    Horizontal,
    /// Две точки на одной вертикали (одинаковая X).
    Vertical,
    /// Равная длина двух отрезков или равный радиус двух окружностей/дуг.
    Equal,
    /// Касание прямой с окружностью/дугой или двух окружностей/дуг.
    Tangent,
}

impl Relation {
    pub fn name(self) -> &'static str {
        match self {
            Relation::Parallel => "Параллельно",
            Relation::Perpendicular => "Перпендикулярно",
            Relation::Collinear => "Коллинеарно",
            Relation::Coincident => "Совпадение",
            Relation::Midpoint => "Середина отрезка",
            Relation::Horizontal => "Горизонтально",
            Relation::Vertical => "Вертикально",
            Relation::Equal => "Равенство",
            Relation::Tangent => "Касательность",
        }
    }
}

/// Постоянная взаимосвязь, хранимая в эскизе и поддерживаемая решателем при правках геометрии.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredRelation {
    pub kind: Relation,
    pub a: DimRef,
    pub b: DimRef,
    /// Для связи с серединой отрезка, когда передано `Pick::Mid` (флаг указывает, какой элемент — середина).
    #[serde(default)]
    pub a_mid: bool,
    #[serde(default)]
    pub b_mid: bool,
    /// Зафиксированные координаты внешней точки (например, для связи к ребру тела или раннему эскизу без индекса).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_a: Option<DVec2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_b: Option<DVec2>,
}

/// Точка или прямая, которую задаёт элемент, — для размеров-расстояний.
pub(crate) enum RefGeom {
    Point(DVec2),
    Line(DVec2, DVec2),
}

pub(crate) const DIM_GONE: &str = "элемент размера больше не существует";
pub(crate) const DIM_SHARED: &str =
    "элементы размера имеют общую точку — расстояние между ними задать нельзя";

fn closer(best: &mut Option<(f64, DimRef)>, tol: f64, d: f64, r: DimRef) {
    if d < tol && best.map_or(true, |(bd, _)| d < bd) {
        *best = Some((d, r));
    }
}

/// Параметр дуги с теми же концами и направлением, но радиусом `radius`.
fn bulge_for_radius(a: DVec2, b: DVec2, bulge: f64, radius: f64) -> Result<f64, String> {
    let half = (b - a).length() / 2.0;
    if radius < half - 1e-9 {
        return Err(format!(
            "радиус не может быть меньше половины хорды ({half:.2} мм)"
        ));
    }
    let minor = 2.0 * (half / radius).min(1.0).asin();
    // Дуга больше полуокружности остаётся «большой».
    let sweep = if bulge.abs() > 1.0 {
        std::f64::consts::TAU - minor
    } else {
        minor
    };
    Ok((sweep / 4.0).tan().copysign(bulge))
}

/// Сдвигает точки `start` контура на `d`, по возможности сохраняя направления соседних сегментов:
/// сдвиг передаётся по цепочке дальше, пока не встретится отрезок, параллельный `d`
/// (он просто меняет длину), или конец незамкнутого контура. Точки `anchors` неподвижны.
fn shift_chain(
    points: &mut [PathPoint],
    closed: bool,
    start: &[usize],
    anchors: &[usize],
    d: DVec2,
) -> Result<(), String> {
    if start.iter().any(|i| anchors.contains(i)) {
        return Err(DIM_SHARED.into());
    }
    let n = points.len();
    if d.length() < 1e-12 {
        return Ok(());
    }
    let mut moved = vec![false; n];
    for &i in start {
        moved[i] = true;
    }
    let absorbs = |seg: usize| {
        let e = points[(seg + 1) % n].pos() - points[seg].pos();
        points[seg].bulge == 0.0
            && e.length() > 1e-9
            && e.perp_dot(d).abs() < 1e-6 * e.length() * d.length()
    };
    for &s in start {
        for forward in [true, false] {
            let mut tail = Vec::new();
            let mut i = s;
            let keep = loop {
                if !closed && (if forward { i + 1 >= n } else { i == 0 }) {
                    break true;
                }
                let next = if forward {
                    (i + 1) % n
                } else {
                    (i + n - 1) % n
                };
                if moved[next] || tail.contains(&next) {
                    break true;
                }
                // Упёрлись в неподвижную точку — цепочку не трогаем, меняется только соседний сегмент.
                if anchors.contains(&next) {
                    break false;
                }
                if absorbs(if forward { i } else { next }) {
                    break true;
                }
                tail.push(next);
                i = next;
            };
            if keep {
                for i in tail {
                    moved[i] = true;
                }
            }
        }
    }
    for (p, m) in points.iter_mut().zip(moved) {
        if m {
            p.x += d.x;
            p.y += d.y;
        }
    }
    Ok(())
}

trait SignumOr {
    fn signum_or(self, fallback: f64) -> f64;
}

impl SignumOr for f64 {
    fn signum_or(self, fallback: f64) -> f64 {
        if self.abs() < 1e-9 {
            fallback
        } else {
            self.signum()
        }
    }
}

fn remap_dim_ref_on_insert(r: DimRef, shape: usize, vertex: usize, old_n: usize) -> Option<DimRef> {
    match r {
        DimRef::Point(s, p) if s == shape => {
            if p == vertex {
                None
            } else if p > vertex {
                Some(DimRef::Point(s, p + 1))
            } else {
                Some(DimRef::Point(s, p))
            }
        }
        DimRef::Segment(s, seg) if s == shape => {
            let prev_seg = (vertex + old_n - 1) % old_n;
            if seg == vertex {
                // Сегмент, выходивший из скруглённой вершины, сдвинулся на одну позицию после вставки фаски/дуги.
                Some(DimRef::Segment(s, seg + 1))
            } else if seg > vertex {
                Some(DimRef::Segment(s, seg + 1))
            } else if seg == prev_seg {
                Some(DimRef::Segment(s, seg))
            } else {
                Some(DimRef::Segment(s, seg))
            }
        }
        DimRef::ArcPoint(s, seg, k) if s == shape => {
            let ns = if seg >= vertex { seg + 1 } else { seg };
            Some(DimRef::ArcPoint(s, ns, k))
        }
        other => Some(other),
    }
}

fn remap_dim_on_insert(dim: Dim, shape: usize, vertex: usize, old_n: usize) -> Option<Dim> {
    match dim {
        Dim::Size(r) => remap_dim_ref_on_insert(r, shape, vertex, old_n).map(Dim::Size),
        Dim::Distance(a, b, mode) => Some(Dim::Distance(
            remap_dim_ref_on_insert(a, shape, vertex, old_n)?,
            remap_dim_ref_on_insert(b, shape, vertex, old_n)?,
            mode,
        )),
        Dim::Angle(a, b) => Some(Dim::Angle(
            remap_dim_ref_on_insert(a, shape, vertex, old_n)?,
            remap_dim_ref_on_insert(b, shape, vertex, old_n)?,
        )),
    }
}

impl Sketch {
    /// Перестраивает все ссылки на элементы эскиза (размеры, замки, связи) через отображение `fix`.
    fn remap_refs(&mut self, fix: impl Fn(DimRef) -> Option<DimRef>) {
        let fix_dim = |dim: Dim| match dim {
            Dim::Size(r) => fix(r).map(Dim::Size),
            Dim::Distance(a, b, mode) => Some(Dim::Distance(fix(a)?, fix(b)?, mode)),
            Dim::Angle(a, b) => Some(Dim::Angle(fix(a)?, fix(b)?)),
        };
        self.dims = self.dims.iter().copied().filter_map(fix_dim).collect();
        self.dim_places = self
            .dim_places
            .iter()
            .filter_map(|(d, p)| fix_dim(*d).map(|nd| (nd, *p)))
            .collect();
        self.dim_offsets = self
            .dim_offsets
            .iter()
            .filter_map(|(d, p)| fix_dim(*d).map(|nd| (nd, *p)))
            .collect();
        self.dim_targets = self
            .dim_targets
            .iter()
            .filter_map(|(d, v)| fix_dim(*d).map(|nd| (nd, *v)))
            .collect();
        self.driven_dims = self
            .driven_dims
            .iter()
            .copied()
            .filter_map(fix_dim)
            .collect();
        self.locks = self.locks.iter().copied().filter_map(&fix).collect();
        self.relations = self
            .relations
            .iter()
            .filter_map(|rel| {
                Some(StoredRelation {
                    a: fix(rel.a)?,
                    b: fix(rel.b)?,
                    ..*rel
                })
            })
            .collect();
    }

    /// Отделяет замкнувшуюся внутри непрерывного контура `shape_idx` петлю (начиная с вершины `start_pt`)
    /// в самостоятельную замкнутую фигуру, оставляя открытый хвост для дальнейшего рисования.
    pub fn split_closed_loop(
        &mut self,
        shape_idx: usize,
        start_pt: usize,
        end_bulge: f64,
        construction: bool,
    ) -> Option<usize> {
        let SketchShape::Path { points, closed } = self.shapes.get_mut(shape_idx)? else {
            return None;
        };
        if *closed || start_pt == 0 || start_pt >= points.len() {
            return None;
        }
        let mut loop_pts: Vec<PathPoint> = points.drain(start_pt..).collect();
        if let Some(last) = loop_pts.last_mut() {
            last.bulge = end_bulge;
            last.construction = construction;
        }
        let join = loop_pts[0];
        points.push(PathPoint {
            id: 0,
            x: join.x,
            y: join.y,
            bulge: 0.0,
            construction,
            ..Default::default()
        });
        self.shapes.push(SketchShape::Path {
            points: loop_pts,
            closed: true,
        });
        let new_idx = self.shapes.len() - 1;
        self.remap_refs(|r| match r {
            DimRef::Point(s, i) if s == shape_idx && i > start_pt => {
                Some(DimRef::Point(new_idx, i - start_pt))
            }
            DimRef::Segment(s, i) if s == shape_idx && i >= start_pt => {
                Some(DimRef::Segment(new_idx, i - start_pt))
            }
            DimRef::ArcPoint(s, i, k) if s == shape_idx && i >= start_pt => {
                Some(DimRef::ArcPoint(new_idx, i - start_pt, k))
            }
            _ => Some(r),
        });
        Some(new_idx)
    }

    /// Удаляет фигуру вместе с её размерами и связями; ссылки остальных фигур остаются на своих местах.
    pub fn remove_shape(&mut self, index: usize) {
        if index >= self.shapes.len() {
            return;
        }
        self.shapes.remove(index);
        // Выбранные области остаются теми же, хотя номера фигур сдвинулись.
        for (_, list) in &mut self.region_sel {
            list.retain(|&i| i != index);
            list.iter_mut().for_each(|i| *i -= usize::from(*i > index));
        }
        let shift = |s: usize| (s != index).then(|| if s > index { s - 1 } else { s });
        self.remap_refs(|r| match r {
            DimRef::Origin => Some(r),
            DimRef::Point(s, i) => shift(s).map(|s| DimRef::Point(s, i)),
            DimRef::Segment(s, i) => shift(s).map(|s| DimRef::Segment(s, i)),
            DimRef::ArcPoint(s, i, k) => shift(s).map(|s| DimRef::ArcPoint(s, i, k)),
            DimRef::Circle(s) => shift(s).map(DimRef::Circle),
            DimRef::Ext(..) => Some(r),
        });
    }

    /// Скругляет или срезает только указанные углы фигуры `index`. Если хоть один угол не получается,
    /// фигура остаётся как была, а ошибка говорит почему.
    pub fn round_corner_set(
        &mut self,
        index: usize,
        vertices: &[usize],
        size: f64,
        chamfer: bool,
    ) -> Result<usize, String> {
        let backup = (
            self.shapes.get(index).ok_or("фигура не найдена")?.clone(),
            self.dims.clone(),
            self.dim_places.clone(),
            self.dim_offsets.clone(),
            self.dim_targets.clone(),
            self.driven_dims.clone(),
            self.locks.clone(),
            self.relations.clone(),
        );
        // С большего номера: вставка новой точки сдвигает только следующие за ней номера.
        let mut order: Vec<usize> = vertices.to_vec();
        order.sort_unstable_by(|a, b| b.cmp(a));
        order.dedup();
        let mut done = 0;
        for v in order {
            match self.round_corners(index, Some(v), size, chamfer) {
                Ok(n) => done += n,
                Err(e) => {
                    self.shapes[index] = backup.0;
                    self.dims = backup.1;
                    self.dim_places = backup.2;
                    self.dim_offsets = backup.3;
                    self.dim_targets = backup.4;
                    self.driven_dims = backup.5;
                    self.locks = backup.6;
                    self.relations = backup.7;
                    return Err(format!("точка {}: {e}", v + 1));
                }
            }
        }
        Ok(done)
    }

    /// Скругляет или срезает углы фигуры `index` (см. `SketchShape::round_corners`).
    pub fn round_corners(
        &mut self,
        index: usize,
        vertex: Option<usize>,
        size: f64,
        chamfer: bool,
    ) -> Result<usize, String> {
        let old_n = self
            .shapes
            .get(index)
            .ok_or("фигура не найдена")?
            .points()
            .len();
        let done = self
            .shapes
            .get_mut(index)
            .ok_or("фигура не найдена")?
            .round_corners(vertex, size, chamfer)?;
        if let Some(v) = vertex {
            // Перепривязываем размеры, их подписи и взаимосвязи к сдвинутым номерам вершин и сегментов.
            self.dims = self
                .dims
                .iter()
                .copied()
                .filter_map(|d| remap_dim_on_insert(d, index, v, old_n))
                .collect();
            self.dim_places = self
                .dim_places
                .iter()
                .filter_map(|(d, p)| remap_dim_on_insert(*d, index, v, old_n).map(|nd| (nd, *p)))
                .collect();
            self.dim_offsets = self
                .dim_offsets
                .iter()
                .filter_map(|(d, p)| remap_dim_on_insert(*d, index, v, old_n).map(|nd| (nd, *p)))
                .collect();
            self.dim_targets = self
                .dim_targets
                .iter()
                .filter_map(|(d, val)| {
                    remap_dim_on_insert(*d, index, v, old_n).map(|nd| (nd, *val))
                })
                .collect();
            self.driven_dims = self
                .driven_dims
                .iter()
                .copied()
                .filter_map(|d| remap_dim_on_insert(d, index, v, old_n))
                .collect();
            self.locks = self
                .locks
                .iter()
                .copied()
                .filter_map(|r| remap_dim_ref_on_insert(r, index, v, old_n))
                .collect();
            self.relations = self
                .relations
                .iter()
                .filter_map(|rel| {
                    Some(StoredRelation {
                        a: remap_dim_ref_on_insert(rel.a, index, v, old_n)?,
                        b: remap_dim_ref_on_insert(rel.b, index, v, old_n)?,
                        ..*rel
                    })
                })
                .collect();
        } else {
            // При обработке всех углов сразу топология всей фигуры меняется — сбрасываем её размеры и связи.
            let on_shape = |r: DimRef| matches!(r, DimRef::Point(s, _) | DimRef::Segment(s, _) | DimRef::Circle(s) if s == index);
            self.dims.retain(|dim| match *dim {
                Dim::Size(r) => !on_shape(r),
                Dim::Distance(a, b, _) | Dim::Angle(a, b) => !on_shape(a) && !on_shape(b),
            });
            self.locks.retain(|r| !on_shape(*r));
            self.relations
                .retain(|rel| !on_shape(rel.a) && !on_shape(rel.b));
            self.prune_dim_places();
        }
        Ok(done)
    }

    /// Копии фигуры `index` сеткой `columns` × `rows` с шагами `step` (сама фигура — первая в сетке).
    /// Возвращает число добавленных копий.
    pub fn pattern_grid(
        &mut self,
        index: usize,
        columns: usize,
        rows: usize,
        step: DVec2,
    ) -> Result<usize, String> {
        let shape = self.shapes.get(index).ok_or("фигура не найдена")?.clone();
        if columns == 0 || rows == 0 || columns * rows < 2 {
            return Err("в массиве должно быть хотя бы две фигуры".into());
        }
        if columns * rows > 1000 {
            return Err("слишком много копий".into());
        }
        for row in 0..rows {
            for column in 0..columns {
                if row + column > 0 {
                    let mut copy = shape.clone();
                    copy.translate(DVec2::new(step.x * column as f64, step.y * row as f64));
                    self.shapes.push(copy);
                }
            }
        }
        Ok(columns * rows - 1)
    }

    /// Круговой массив: `count` фигур (вместе с исходной) вокруг `center` в секторе `sweep` градусов.
    /// При полном круге фигуры расставляются равномерно, иначе первая и последняя стоят на краях сектора.
    pub fn pattern_circle(
        &mut self,
        index: usize,
        count: usize,
        center: DVec2,
        sweep: f64,
    ) -> Result<usize, String> {
        let shape = self.shapes.get(index).ok_or("фигура не найдена")?.clone();
        if !(2..=1000).contains(&count) {
            return Err("в массиве должно быть от 2 до 1000 фигур".into());
        }
        let full = (sweep.abs() - 360.0).abs() < 1e-9;
        let step = sweep.to_radians()
            / if full {
                count as f64
            } else {
                (count - 1) as f64
            };
        for k in 1..count {
            let mut copy = shape.clone();
            copy.rotate(center, step * k as f64);
            self.shapes.push(copy);
        }
        Ok(count - 1)
    }

    /// Ставит размер (если такого ещё нет) и возвращает его номер. Элементы тела, к которым размер
    /// привязан впервые, запоминаются в `body_refs` — поэтому записанный размер может отличаться
    /// от переданного: берите его из `dims` по возвращённому номеру.
    pub fn store_dim(&mut self, dim: Dim) -> usize {
        let dim = match dim {
            Dim::Size(r) => Dim::Size(self.keep_body_ref(r)),
            Dim::Distance(a, b, mode) => {
                Dim::Distance(self.keep_body_ref(a), self.keep_body_ref(b), mode)
            }
            Dim::Angle(a, b) => Dim::Angle(self.keep_body_ref(a), self.keep_body_ref(b)),
        };
        let idx = match self.dims.iter().position(|d| *d == dim) {
            Some(i) => i,
            None => {
                self.dims.push(dim);
                self.dims.len() - 1
            }
        };
        if !self.dim_targets.iter().any(|(d, _)| *d == dim) {
            if let Some(v) = self.dim_value(&dim) {
                self.dim_targets.push((dim, v));
            }
        }
        idx
    }

    pub fn remove_dim(&mut self, index: usize) {
        if index < self.dims.len() {
            let dim = self.dims.remove(index);
            self.dim_places.retain(|(d, _)| *d != dim);
            self.dim_offsets.retain(|(d, _)| *d != dim);
            self.dim_targets.retain(|(d, _)| *d != dim);
            self.driven_dims.retain(|d| *d != dim);
        }
    }

    pub fn is_driven(&self, dim: &Dim) -> bool {
        self.driven_dims.contains(dim)
    }

    pub fn set_driven(&mut self, dim: Dim, driven: bool) {
        self.driven_dims.retain(|d| *d != dim);
        if driven {
            self.driven_dims.push(dim);
            self.dim_targets.retain(|(d, _)| *d != dim);
        } else if self.dims.contains(&dim) {
            if let Some(v) = self.dim_value(&dim) {
                self.set_dim_target(dim, v);
            }
        }
    }

    pub fn set_dim_target(&mut self, dim: Dim, value: f64) {
        if let Some((_, slot)) = self.dim_targets.iter_mut().find(|(d, _)| *d == dim) {
            *slot = value;
        } else if self.dims.contains(&dim) {
            self.dim_targets.push((dim, value));
        }
    }

    #[allow(dead_code)]
    pub fn dim_target(&self, dim: &Dim) -> Option<f64> {
        self.dim_targets
            .iter()
            .find(|(d, _)| d == dim)
            .map(|(_, v)| *v)
    }

    /// Для старых файлов без `dim_targets`: фиксирует текущие значения всех поставленных размеров.
    pub fn sync_dim_targets(&mut self) {
        let missing: Vec<Dim> = self
            .dims
            .iter()
            .copied()
            .filter(|d| !self.dim_targets.iter().any(|(td, _)| td == d))
            .collect();
        for d in missing {
            if let Some(v) = self.dim_value(&d) {
                self.dim_targets.push((d, v));
            }
        }
    }

    pub fn is_locked(&self, r: DimRef) -> bool {
        self.locks.contains(&r)
    }

    pub fn is_point_locked(&self, s: usize, i: usize) -> bool {
        if self.locks.contains(&DimRef::Point(s, i)) {
            return true;
        }
        let Some(shape) = self.shapes.get(s) else {
            return false;
        };
        match shape {
            SketchShape::Circle { .. } => i == 0 && self.locks.contains(&DimRef::Circle(s)),
            SketchShape::Path { points, closed } => {
                let n = points.len();
                if n == 0 {
                    return false;
                }
                if self.locks.contains(&DimRef::Segment(s, i)) && (i + 1 < n || *closed) {
                    return true;
                }
                let prev = if i > 0 {
                    Some(i - 1)
                } else if *closed {
                    Some(n - 1)
                } else {
                    None
                };
                prev.is_some_and(|p| self.locks.contains(&DimRef::Segment(s, p)))
            }
            SketchShape::Rect { .. } => {
                // Сторона k соединяет углы k и (k+1)%4.
                self.locks.contains(&DimRef::Segment(s, i))
                    || self.locks.contains(&DimRef::Segment(s, (i + 3) % 4))
            }
        }
    }

    pub fn set_lock(&mut self, r: DimRef, on: bool) {
        self.locks.retain(|x| *x != r);
        if on
            && matches!(
                r,
                DimRef::Point(..) | DimRef::Segment(..) | DimRef::Circle(_)
            )
        {
            self.locks.push(r);
        }
    }

    pub fn toggle_lock(&mut self, r: DimRef) -> bool {
        let on = !self.is_locked(r);
        self.set_lock(r, on);
        on
    }

    /// Размер одного элемента: у отрезка — расстояние между его концами, у дуги — радиус, у окружности — диаметр.
    pub fn element_dim(&self, r: DimRef) -> Option<Dim> {
        match r {
            DimRef::Segment(s, i) => {
                let shape = self.shapes.get(s)?;
                let (_, _, bulge) = shape.segment(i)?;
                Some(if bulge == 0.0 {
                    let next = (i + 1) % shape.points().len();
                    Dim::Distance(
                        DimRef::Point(s, i),
                        DimRef::Point(s, next),
                        DimMode::Aligned,
                    )
                } else {
                    Dim::Size(r)
                })
            }
            DimRef::Circle(_) => self.dim_value(&Dim::Size(r)).map(|_| Dim::Size(r)),
            _ => None,
        }
    }

    /// Прямой отрезок рядом с точкой `p`: (фигура, номер сегмента).
    pub fn nearest_line(&self, p: DVec2, tol: f64) -> Option<(usize, usize)> {
        let mut best: Option<(f64, (usize, usize))> = None;
        for (s, shape) in self.shapes.iter().enumerate() {
            let mut i = 0;
            while let Some((a, b, bulge)) = shape.segment(i) {
                let d = segment_distance(a, b, p);
                if bulge == 0.0 && d < tol && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, (s, i)));
                }
                i += 1;
            }
        }
        best.map(|(_, r)| r)
    }

    /// Ближайшая прямая (свой отрезок или отрезок более раннего эскиза) рядом с точкой `p`.
    pub fn pick_line_ref(&self, p: DVec2, tol: f64) -> Option<DimRef> {
        let mut best: Option<(f64, DimRef)> = None;
        for (s, shape) in self.shapes.iter().enumerate() {
            let mut i = 0;
            while let Some((a, b, bulge)) = shape.segment(i) {
                if bulge == 0.0 && (b - a).length() > 1e-9 {
                    closer(
                        &mut best,
                        tol,
                        segment_distance(a, b, p),
                        DimRef::Segment(s, i),
                    );
                }
                i += 1;
            }
        }
        for (&(a, s, i, seg), (q0, q1)) in &self.ext_cache {
            if seg && (*q1 - *q0).length() > 1e-9 {
                closer(
                    &mut best,
                    tol,
                    segment_distance(*q0, *q1, p),
                    DimRef::Ext(a, s, i, true),
                );
            }
        }
        best.map(|(_, r)| r)
    }

    /// Дуга рядом с точкой `p` (исключая концы дуги, чтобы вершины тянулись в первую очередь).
    pub fn nearest_arc(&self, p: DVec2, tol: f64) -> Option<(usize, usize)> {
        let mut best: Option<(f64, (usize, usize))> = None;
        for (s, shape) in self.shapes.iter().enumerate() {
            let mut i = 0;
            while let Some((a, b, bulge)) = shape.segment(i) {
                if bulge.abs() > 1e-9 && (p - a).length() >= tol && (p - b).length() >= tol {
                    let mid_d = (p - arc_mid(a, b, bulge)).length();
                    let mut pts = vec![a];
                    segment_points(a, b, bulge, &mut pts);
                    let curve_d = pts
                        .windows(2)
                        .map(|w| segment_distance(w[0], w[1], p))
                        .fold(f64::INFINITY, f64::min);
                    let d = (mid_d * 0.8).min(curve_d);
                    if d < tol && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, (s, i)));
                    }
                }
                i += 1;
            }
        }
        best.map(|(_, r)| r)
    }

    /// Делает отрезок линией построения или возвращает его в контур.
    pub fn set_construction(&mut self, shape: usize, seg: usize, on: bool) -> Result<(), String> {
        let sh = self.shapes.get_mut(shape).ok_or(DIM_GONE)?;
        sh.segment(seg).ok_or(DIM_GONE)?;
        sh.make_path();
        let SketchShape::Path { points, .. } = sh else {
            return Err(DIM_GONE.into());
        };
        points[seg].construction = on;
        Ok(())
    }

    /// Делает отрезок горизонтальным или вертикальным: его конец уходит на ось, длина сохраняется.
    pub fn make_axis(&mut self, shape: usize, seg: usize, horizontal: bool) -> Result<(), String> {
        let sh = self.shapes.get_mut(shape).ok_or(DIM_GONE)?;
        let (a, b, bulge) = sh.segment(seg).ok_or(DIM_GONE)?;
        if bulge != 0.0 {
            return Err("это дуга, а не отрезок".into());
        }
        let d = b - a;
        let len = d.length();
        let dir = if horizontal {
            DVec2::new(d.x.signum_or(1.0), 0.0)
        } else {
            DVec2::new(0.0, d.y.signum_or(1.0))
        };
        let end = a + dir * len;
        if (end - b).length() >= 1e-12 {
            sh.make_path();
            let SketchShape::Path { points, .. } = sh else {
                return Err(DIM_GONE.into());
            };
            let n = points.len();
            let j = (seg + 1) % n;
            (points[j].x, points[j].y) = (end.x, end.y);
        }
        // Запоминаем постоянное ограничение выравнивания концов этого отрезка.
        let n = self.shapes.get(shape).map_or(0, |s| s.points().len());
        if n > 0 {
            let rel = StoredRelation {
                kind: if horizontal {
                    Relation::Horizontal
                } else {
                    Relation::Vertical
                },
                a: DimRef::Point(shape, seg),
                b: DimRef::Point(shape, (seg + 1) % n),
                a_mid: false,
                b_mid: false,
                fixed_a: None,
                fixed_b: None,
            };
            self.push_unique_relation(rel);
        }
        Ok(())
    }

    /// Положение выбранной точки.
    pub fn pick_pos(&self, pick: Pick) -> Option<DVec2> {
        match pick {
            Pick::Ref(r) => match self.ref_geom(r)? {
                RefGeom::Point(q) => Some(q),
                RefGeom::Line(..) => None,
            },
            Pick::Mid(s, i) => {
                let (a, b, bulge) = self.shapes.get(s)?.segment(i)?;
                Some(if bulge == 0.0 {
                    (a + b) * 0.5
                } else {
                    arc_mid(a, b, bulge)
                })
            }
            Pick::Fixed(p) => Some(p),
        }
    }

    /// Элемент тела без привязки (`BODY_CANDIDATE + i`) становится постоянной ссылкой в `body_refs`.
    fn keep_body_ref(&mut self, r: DimRef) -> DimRef {
        let DimRef::Ext(BODY, k, i, seg) = r else {
            return r;
        };
        let Some(candidate) = k
            .checked_sub(BODY_CANDIDATE)
            .and_then(|c| self.body_candidates.get(c).copied())
        else {
            return r;
        };
        let m = match self.body_refs.iter().position(|x| *x == candidate) {
            Some(m) => m,
            None => {
                self.body_refs.push(candidate);
                self.body_refs.len() - 1
            }
        };
        if let Some(geom) = self.ext_cache.get(&(BODY, k, i, seg)).copied() {
            self.ext_cache.insert((BODY, m, i, seg), geom);
        }
        DimRef::Ext(BODY, m, i, seg)
    }

    /// Выбираемая точка рядом с `p`: сначала вершины контура, затем ближайшая из центра/середин/начала координат.
    pub fn pick_point(&self, p: DVec2, tol: f64) -> Option<Pick> {
        if let Some(r @ DimRef::Point(..)) = self.pick_ref(p, tol) {
            return Some(Pick::Ref(r));
        }
        let mut best: Option<(f64, Pick)> = None;
        let d_orig = p.length();
        if d_orig < tol {
            best = Some((d_orig, Pick::Ref(DimRef::Origin)));
        }
        for (s, shape) in self.shapes.iter().enumerate() {
            let mut i = 0;
            while shape.segment(i).is_some() {
                let pick = Pick::Mid(s, i);
                if let Some(q) = self.pick_pos(pick) {
                    let d = (q - p).length();
                    if d < tol && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, pick));
                    }
                }
                i += 1;
            }
        }
        for (&(a, s, i, seg), (q, _)) in &self.ext_cache {
            if !seg {
                let d = (*q - p).length();
                if d < tol && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, Pick::Ref(DimRef::Ext(a, s, i, false))));
                }
            }
        }
        best.map(|(_, pick)| pick)
    }

    fn push_unique_relation(&mut self, rel: StoredRelation) {
        // Взаимоисключающие связи на той же паре заменяют прежнюю.
        let same_pair = |x: &StoredRelation| {
            (x.a == rel.a && x.b == rel.b && x.a_mid == rel.a_mid && x.b_mid == rel.b_mid)
                || (x.a == rel.b && x.b == rel.a && x.a_mid == rel.b_mid && x.b_mid == rel.a_mid)
        };
        let conflicts = |k1: Relation, k2: Relation| match (k1, k2) {
            (
                Relation::Parallel | Relation::Perpendicular | Relation::Collinear,
                Relation::Parallel | Relation::Perpendicular | Relation::Collinear,
            ) => true,
            (
                Relation::Coincident,
                Relation::Horizontal | Relation::Vertical | Relation::Coincident,
            )
            | (Relation::Horizontal | Relation::Vertical, Relation::Coincident) => true,
            _ => k1 == k2,
        };
        self.relations
            .retain(|x| !(same_pair(x) && conflicts(x.kind, rel.kind)));
        self.relations.push(rel);
    }

    /// Совмещает две выбранные точки или ставит их на одну горизонталь или вертикаль,
    /// и запоминает постоянную взаимосвязь в эскизе.
    pub fn align(&mut self, a: Pick, b: Pick, relation: Relation) -> Result<(), String> {
        if relation == Relation::Coincident {
            let line_pt = |lp: Pick, pp: Pick| -> Option<(DimRef, DVec2, DVec2, Pick, DVec2)> {
                let Pick::Ref(lr) = lp else { return None };
                let Some(RefGeom::Line(p0, p1)) = self.ref_geom(lr) else {
                    return None;
                };
                let pt = self.pick_pos(pp)?;
                Some((lr, p0, p1, pp, pt))
            };
            if let Some(((lr, p0, p1, pp, pt), pt_is_a)) = line_pt(a, b)
                .map(|x| (x, false))
                .or_else(|| line_pt(b, a).map(|x| (x, true)))
            {
                let u = (p1 - p0).normalize_or_zero();
                let proj = p0 + u * (pt - p0).dot(u);
                let d = proj - pt;
                let (pr, p_mid, fixed_p) = match pp {
                    Pick::Ref(r) => (r, false, None),
                    Pick::Mid(s, i) => (DimRef::Segment(s, i), true, None),
                    Pick::Fixed(f) => (DimRef::Origin, false, Some(f)),
                };
                if d.length() >= 1e-12 {
                    self.nudge(lr, pr, d, None)?;
                }
                let (ra, a_mid, fixed_a, rb, b_mid, fixed_b) = if pt_is_a {
                    (pr, p_mid, fixed_p, lr, false, None)
                } else {
                    (lr, false, None, pr, p_mid, fixed_p)
                };
                let ra = self.keep_body_ref(ra);
                let rb = self.keep_body_ref(rb);
                self.push_unique_relation(StoredRelation {
                    kind: relation,
                    a: ra,
                    b: rb,
                    a_mid,
                    b_mid,
                    fixed_a,
                    fixed_b,
                });
                return Ok(());
            }
        }
        let (Some(pa), Some(pb)) = (self.pick_pos(a), self.pick_pos(b)) else {
            return Err(DIM_GONE.into());
        };
        let d = match relation {
            Relation::Coincident => pa - pb,
            Relation::Horizontal => DVec2::new(0.0, pa.y - pb.y),
            Relation::Vertical => DVec2::new(pa.x - pb.x, 0.0),
            _ => return Err("для точек есть совпадение, горизонталь и вертикаль".into()),
        };
        let as_ref = |p: Pick| match p {
            Pick::Ref(r) => (r, false, None),
            Pick::Mid(s, i) => (DimRef::Segment(s, i), true, None),
            Pick::Fixed(pt) => (DimRef::Origin, false, Some(pt)),
        };
        if d.length() >= 1e-12 {
            let (ra, _, _) = as_ref(a);
            let (rb, _, _) = as_ref(b);
            self.nudge(ra, rb, d, None)?;
        }
        let (ra, a_mid, fixed_a) = as_ref(a);
        let (rb, b_mid, fixed_b) = as_ref(b);
        let ra = self.keep_body_ref(ra);
        let rb = self.keep_body_ref(rb);
        self.push_unique_relation(StoredRelation {
            kind: relation,
            a: ra,
            b: rb,
            a_mid,
            b_mid,
            fixed_a,
            fixed_b,
        });
        Ok(())
    }

    /// Сдвигает `b` на `d` относительно `a`; если `b` неподвижен (начало координат, другой эскиз, замок) —
    /// вместо него на `-d` сдвигается `a`.
    fn nudge(
        &mut self,
        a: DimRef,
        b: DimRef,
        d: DVec2,
        except: Option<&Dim>,
    ) -> Result<(), String> {
        let fix_a = immovable(a) || self.is_ref_locked(a);
        let fix_b = immovable(b) || self.is_ref_locked(b);
        let (mover, other, delta) = match (fix_a, fix_b) {
            (true, true) => {
                return Err("оба элемента неподвижны (зафиксированы) — ничего двигать".into())
            }
            (_, true) => (a, b, -d),
            _ => (b, a, d),
        };
        // Если другой элемент этой же фигуры уже закреплён размером, фигуру целиком не сдвигаем:
        // меняется её форма (например, размер прямоугольника), а прежнее условие остаётся в силе.
        let own = match mover {
            DimRef::Point(s, _)
            | DimRef::Segment(s, _)
            | DimRef::ArcPoint(s, _, _)
            | DimRef::Circle(s) => Some(s),
            _ => None,
        };
        match own.and_then(|s| self.pinned_ref(s, mover, except)) {
            Some(pin) => self.move_ref(mover, pin, delta),
            None => self.move_ref(mover, other, delta),
        }
    }

    /// Элемент фигуры `shape` (кроме `mover` и общих с ним точек), положение которого уже задано размером
    /// от чего-то вне фигуры; размер `except` не в счёт — его как раз сейчас меняют.
    fn pinned_ref(&self, shape: usize, mover: DimRef, except: Option<&Dim>) -> Option<DimRef> {
        let n = self.shapes.get(shape)?.points().len();
        if matches!(self.shapes[shape], SketchShape::Circle { .. }) {
            return None;
        }
        let points = |r: DimRef| match r {
            DimRef::Point(_, i) => vec![i],
            DimRef::Segment(_, i) | DimRef::ArcPoint(_, i, _) => vec![i, (i + 1) % n.max(1)],
            _ => vec![],
        };
        let on_shape = |r: DimRef| matches!(r, DimRef::Point(s, _) | DimRef::Segment(s, _) | DimRef::ArcPoint(s, _, _) if s == shape);
        let mover_points = points(mover);
        for dim in self.dims.iter().filter(|d| Some(*d) != except) {
            let Dim::Distance(a, b, _) = dim else {
                continue;
            };
            // Размер между двумя элементами одной фигуры — внутренний, он положение не закрепляет.
            if on_shape(*a) && on_shape(*b) {
                continue;
            }
            for r in [*a, *b] {
                if on_shape(r) && points(r).iter().all(|p| !mover_points.contains(p)) {
                    return Some(r);
                }
            }
        }
        None
    }

    /// Все особые точки дуг эскиза (середины и крайние точки X/Y), доступные для привязки размеров.
    pub fn arc_special_points(&self) -> Vec<(DVec2, DimRef)> {
        let mut out = Vec::new();
        for (s, shape) in self.shapes.iter().enumerate() {
            let mut i = 0;
            while let Some((a, b, bulge)) = shape.segment(i) {
                for (pt, kind) in arc_seg_points(a, b, bulge) {
                    out.push((pt, DimRef::ArcPoint(s, i, kind)));
                }
                i += 1;
            }
        }
        out
    }

    /// Элемент эскиза рядом с точкой `p`; точки важнее линий.
    pub fn pick_ref(&self, p: DVec2, tol: f64) -> Option<DimRef> {
        let mut best = None;
        for (s, shape) in self.shapes.iter().enumerate() {
            for (i, q) in shape.points().iter().enumerate() {
                closer(&mut best, tol, (*q - p).length(), DimRef::Point(s, i));
            }
        }
        closer(&mut best, tol, p.length(), DimRef::Origin);
        if best.is_none() {
            for (pt, r) in self.arc_special_points() {
                closer(&mut best, tol, (pt - p).length(), r);
            }
        }
        if best.is_none() {
            for (&(a, s, i, seg), (q, _)) in &self.ext_cache {
                if !seg && (i < EXT_MID_BASE || i >= EXT_QUAD_BASE) {
                    closer(
                        &mut best,
                        tol,
                        (*q - p).length(),
                        DimRef::Ext(a, s, i, false),
                    );
                }
            }
        }
        if best.is_none() {
            for (s, shape) in self.shapes.iter().enumerate() {
                if matches!(shape, SketchShape::Circle { .. }) {
                    closer(&mut best, tol, shape.outline_distance(p), DimRef::Circle(s));
                }
                let mut i = 0;
                while let Some((a, b, bulge)) = shape.segment(i) {
                    let mut pts = vec![a];
                    segment_points(a, b, bulge, &mut pts);
                    let d = pts
                        .windows(2)
                        .map(|w| segment_distance(w[0], w[1], p))
                        .fold(f64::INFINITY, f64::min);
                    closer(&mut best, tol, d, DimRef::Segment(s, i));
                    i += 1;
                }
            }
            if best.is_none() {
                for (&(a, s, i, seg), (q0, q1)) in &self.ext_cache {
                    if seg {
                        closer(
                            &mut best,
                            tol,
                            segment_distance(*q0, *q1, p),
                            DimRef::Ext(a, s, i, true),
                        );
                    }
                }
            }
        }
        best.map(|(_, r)| r)
    }

    /// Ломаная элемента для подсветки (у точки — одна точка).
    pub fn ref_outline(&self, r: DimRef) -> Vec<DVec2> {
        match r {
            DimRef::Origin => vec![DVec2::ZERO],
            DimRef::Point(s, i) => self
                .shapes
                .get(s)
                .and_then(|shape| shape.points().get(i).copied())
                .into_iter()
                .collect(),
            DimRef::ArcPoint(..) => match self.ref_geom(r) {
                Some(RefGeom::Point(p)) => vec![p],
                _ => vec![],
            },
            DimRef::Segment(s, i) => match self.shapes.get(s).and_then(|shape| shape.segment(i)) {
                Some((a, b, bulge)) => {
                    let mut pts = vec![a];
                    segment_points(a, b, bulge, &mut pts);
                    pts
                }
                None => vec![],
            },
            DimRef::Circle(s) => match self.shapes.get(s) {
                Some(shape @ SketchShape::Circle { .. }) => shape.outline(),
                _ => vec![],
            },
            DimRef::Ext(a, s, i, seg) => match self.ext_cache.get(&(a, s, i, seg)) {
                Some((p, q)) if seg => vec![*p, *q],
                Some((p, _)) => vec![*p],
                None => vec![],
            },
        }
    }

    pub(crate) fn ref_geom(&self, r: DimRef) -> Option<RefGeom> {
        match r {
            DimRef::Origin => Some(RefGeom::Point(DVec2::ZERO)),
            DimRef::Point(s, i) => self
                .shapes
                .get(s)?
                .points()
                .get(i)
                .copied()
                .map(RefGeom::Point),
            DimRef::ArcPoint(s, i, kind) => {
                let (a, b, bulge) = self.shapes.get(s)?.segment(i)?;
                if bulge.abs() <= 1e-9 || (b - a).length() <= 1e-9 {
                    return None;
                }
                match kind {
                    ArcPointKind::Mid => Some(RefGeom::Point(arc_mid(a, b, bulge))),
                    ArcPointKind::Quad(q) => arc_quad_point(a, b, bulge, q).map(RefGeom::Point),
                }
            }
            DimRef::Segment(s, i) => {
                let (a, b, bulge) = self.shapes.get(s)?.segment(i)?;
                (bulge == 0.0 && (b - a).length() > 1e-9).then_some(RefGeom::Line(a, b))
            }
            DimRef::Circle(_) => None,
            DimRef::Ext(a, s, i, seg) => {
                let (p, q) = *self.ext_cache.get(&(a, s, i, seg))?;
                if !seg {
                    Some(RefGeom::Point(p))
                } else {
                    ((q - p).length() > 1e-9).then_some(RefGeom::Line(p, q))
                }
            }
        }
    }

    /// Расстояние со знаком от `a` до `b` и единичное направление, вдоль которого оно измеряется.
    fn distance_axis(&self, a: DimRef, b: DimRef, mode: DimMode) -> Option<(f64, DVec2)> {
        let normal = |p: DVec2, q: DVec2| {
            let d = (q - p).normalize();
            DVec2::new(-d.y, d.x)
        };
        Some(match (self.ref_geom(a)?, self.ref_geom(b)?) {
            (RefGeom::Point(p), RefGeom::Point(q)) => match mode {
                DimMode::Horizontal => (q.x - p.x, DVec2::X),
                DimMode::Vertical => (q.y - p.y, DVec2::Y),
                DimMode::Aligned => {
                    let len = (q - p).length();
                    if len < 1e-9 {
                        (0.0, DVec2::X)
                    } else {
                        (len, (q - p) / len)
                    }
                }
            },
            (RefGeom::Line(p0, p1), RefGeom::Point(q)) => {
                let n = normal(p0, p1);
                ((q - p0).dot(n), n)
            }
            (RefGeom::Point(p), RefGeom::Line(q0, q1)) => {
                let n = normal(q0, q1);
                ((q0 - p).dot(n), n)
            }
            (RefGeom::Line(p0, p1), RefGeom::Line(q0, q1)) => {
                let (d, e) = (p1 - p0, q1 - q0);
                if d.perp_dot(e).abs() > 1e-6 * d.length() * e.length() {
                    return None; // не параллельны
                }
                let n = normal(p0, p1);
                ((q0 - p0).dot(n), n)
            }
        })
    }

    /// Размер-расстояние между двумя элементами, если для этой пары он имеет смысл:
    /// точка–точка, точка–отрезок или два параллельных отрезка. Окружность в паре — это её центр.
    /// Для непараллельных отрезков получается размер-угол.
    pub fn pair_dim(&self, a: DimRef, b: DimRef) -> Option<Dim> {
        let center = |r: DimRef| match r {
            DimRef::Circle(s) => DimRef::Point(s, 0),
            r => r,
        };
        let (a, b) = (center(a), center(b));
        if a == b {
            return None;
        }
        let mode = match (self.ref_geom(a)?, self.ref_geom(b)?) {
            (RefGeom::Point(p), RefGeom::Point(q)) => {
                let d = (q - p).abs();
                if d.x >= d.y {
                    DimMode::Horizontal
                } else {
                    DimMode::Vertical
                }
            }
            _ => DimMode::Aligned,
        };
        if self.distance_axis(a, b, mode).is_some() {
            Some(Dim::Distance(a, b, mode))
        } else {
            self.line_angle(a, b).map(|_| Dim::Angle(a, b))
        }
    }

    /// Пара прямых `(a0..a1, b0..b1)` для углового размера `Dim::Angle(a, b)`.
    /// Если `b == DimRef::Origin`, второй прямой считается горизонталь `+X` через начало `a`.
    fn angle_lines(&self, a: DimRef, b: DimRef) -> Option<((DVec2, DVec2), (DVec2, DVec2))> {
        let RefGeom::Line(p0, p1) = self.ref_geom(a)? else {
            return None;
        };
        if b == DimRef::Origin {
            return Some(((p0, p1), (p0, p0 + DVec2::X)));
        }
        let RefGeom::Line(q0, q1) = self.ref_geom(b)? else {
            return None;
        };
        Some(((p0, p1), (q0, q1)))
    }

    /// Угол поворота от отрезка `a` к отрезку `b` (радианы, со знаком).
    /// Если у отрезков есть общая вершина, оба считаются направленными от неё — получается угол при вершине.
    /// Для `b == DimRef::Origin` возвращает угол между направлением `a` и осью `+X`.
    fn line_angle(&self, a: DimRef, b: DimRef) -> Option<f64> {
        let ((p0, p1), (q0, q1)) = self.angle_lines(a, b)?;
        let (mut d, mut e) = (p1 - p0, q1 - q0);
        if b != DimRef::Origin {
            let same = |u: DVec2, v: DVec2| (u - v).length() < 1e-9;
            if same(p1, q0) {
                d = -d;
            } else if same(p0, q1) {
                e = -e;
            } else if same(p1, q1) {
                (d, e) = (-d, -e);
            }
        }
        Some(d.perp_dot(e).atan2(d.dot(e)))
    }

    /// Переключает размер между линейным (длина/расстояние) и угловым в градусах, если это имеет смысл:
    /// - два прямых отрезка <-> угол между ними (в том числе если они сейчас параллельны);
    /// - длина прямого отрезка <-> угол наклона этого отрезка к горизонтали (`DimRef::Origin`).
    pub fn toggle_angle_dim(&self, dim: &Dim) -> Option<Dim> {
        match *dim {
            Dim::Distance(a, b, _) => {
                if matches!(
                    (self.ref_geom(a), self.ref_geom(b)),
                    (Some(RefGeom::Line(..)), Some(RefGeom::Line(..)))
                ) {
                    return Some(Dim::Angle(a, b));
                }
                if let (DimRef::Point(s, i), DimRef::Point(s2, j)) = (a, b) {
                    if s == s2 {
                        let shape = self.shapes.get(s)?;
                        let n = shape.points().len();
                        if n >= 2 {
                            let seg = if j == (i + 1) % n {
                                Some(i)
                            } else if i == (j + 1) % n {
                                Some(j)
                            } else {
                                None
                            };
                            if let Some(seg) = seg {
                                if shape.segment(seg).is_some_and(|(_, _, bulge)| bulge == 0.0) {
                                    return Some(Dim::Angle(
                                        DimRef::Segment(s, seg),
                                        DimRef::Origin,
                                    ));
                                }
                            }
                        }
                    }
                }
                None
            }
            Dim::Angle(a, DimRef::Origin) => self.element_dim(a),
            Dim::Angle(a, b) => self
                .distance_axis(a, b, DimMode::Aligned)
                .map(|_| Dim::Distance(a, b, DimMode::Aligned)),
            Dim::Size(_) => None,
        }
    }

    /// Взаимосвязи, которые можно наложить на пару элементов (как их вернул `pair_dim`).
    pub fn relations(&self, a: DimRef, b: DimRef) -> Vec<Relation> {
        match (self.ref_geom(a), self.ref_geom(b)) {
            _ if a == b => vec![],
            (Some(RefGeom::Line(..)), Some(RefGeom::Line(..))) => {
                vec![
                    Relation::Parallel,
                    Relation::Perpendicular,
                    Relation::Collinear,
                ]
            }
            (Some(RefGeom::Point(_)), Some(RefGeom::Line(..)))
            | (Some(RefGeom::Line(..)), Some(RefGeom::Point(_))) => {
                vec![Relation::Coincident, Relation::Midpoint]
            }
            (Some(RefGeom::Point(_)), Some(RefGeom::Point(_))) => {
                vec![
                    Relation::Coincident,
                    Relation::Horizontal,
                    Relation::Vertical,
                ]
            }
            _ => vec![],
        }
    }

    /// Полный набор взаимосвязей для пары элементов, включая «Равенство» и «Касательность».
    pub fn all_relations(&self, a: DimRef, b: DimRef) -> Vec<Relation> {
        if a == b {
            return vec![];
        }
        let mut out = self.relations(a, b);
        let is_circle_or_arc = |r: DimRef| match r {
            DimRef::Circle(s) => matches!(self.shapes.get(s), Some(SketchShape::Circle { .. })),
            DimRef::Segment(s, i) => self
                .shapes
                .get(s)
                .and_then(|sh| sh.segment(i))
                .is_some_and(|(_, _, b)| b.abs() > 1e-9),
            _ => false,
        };
        let is_line = |r: DimRef| matches!(self.ref_geom(r), Some(RefGeom::Line(..)));
        if is_line(a) && is_line(b) {
            if !out.contains(&Relation::Equal) {
                out.push(Relation::Equal);
            }
        } else if is_circle_or_arc(a) && is_circle_or_arc(b) {
            out.push(Relation::Equal);
            out.push(Relation::Tangent);
        } else if (is_line(a) && is_circle_or_arc(b)) || (is_circle_or_arc(a) && is_line(b)) {
            out.push(Relation::Tangent);
        }
        out
    }

    fn arc_or_circle(&self, r: DimRef) -> Option<(DVec2, f64)> {
        match r {
            DimRef::Circle(s) => match self.shapes.get(s)? {
                SketchShape::Circle { cx, cy, r } => Some((DVec2::new(*cx, *cy), *r)),
                _ => None,
            },
            DimRef::Segment(s, i) => {
                let (a, b, bulge) = self.shapes.get(s)?.segment(i)?;
                (bulge.abs() > 1e-9).then(|| (arc_center(a, b, bulge), arc_radius(a, b, bulge)))
            }
            _ => None,
        }
    }

    pub fn apply_relation(
        &mut self,
        a: DimRef,
        b: DimRef,
        relation: Relation,
    ) -> Result<(), String> {
        let ka = self.keep_body_ref(a);
        let kb = self.keep_body_ref(b);
        self.push_unique_relation(StoredRelation {
            kind: relation,
            a: ka,
            b: kb,
            a_mid: false,
            b_mid: false,
            fixed_a: None,
            fixed_b: None,
        });
        let res = match relation {
            Relation::Coincident => self.set_dim(&Dim::Distance(a, b, DimMode::Aligned), 0.0),
            Relation::Perpendicular => self.set_dim(&Dim::Angle(a, b), 90.0),
            Relation::Horizontal => self.set_dim(&Dim::Distance(a, b, DimMode::Vertical), 0.0),
            Relation::Vertical => self.set_dim(&Dim::Distance(a, b, DimMode::Horizontal), 0.0),
            Relation::Midpoint => match (self.ref_geom(a), self.ref_geom(b)) {
                (Some(RefGeom::Line(p, q)), Some(RefGeom::Point(pt))) => {
                    self.nudge(a, b, (p + q) * 0.5 - pt, None)
                }
                (Some(RefGeom::Point(pt)), Some(RefGeom::Line(p, q))) => {
                    self.nudge(a, b, pt - (p + q) * 0.5, None)
                }
                _ => Err("середина — это точка и отрезок".into()),
            },
            Relation::Parallel | Relation::Collinear => {
                let angle = self.line_angle(a, b).ok_or(DIM_GONE)?;
                let target = if angle.abs() < std::f64::consts::FRAC_PI_2 {
                    0.0
                } else {
                    180.0
                };
                self.set_dim(&Dim::Angle(a, b), target)?;
                if relation == Relation::Collinear {
                    self.set_dim(&Dim::Distance(a, b, DimMode::Aligned), 0.0)?;
                }
                Ok(())
            }
            Relation::Equal => {
                if let (Some(RefGeom::Line(p0, p1)), Some(RefGeom::Line(q0, q1))) =
                    (self.ref_geom(a), self.ref_geom(b))
                {
                    let la = (p1 - p0).length();
                    let lb = (q1 - q0).length();
                    let fix_a = immovable(a) || self.is_ref_locked(a);
                    let fix_b = immovable(b) || self.is_ref_locked(b);
                    if fix_a && fix_b {
                        return Err("оба отрезка зафиксированы".into());
                    }
                    let (target_ref, target_len) = if !fix_b { (b, la) } else { (a, lb) };
                    if target_len < MIN_SIZE {
                        return Err("отрезок нулевой длины".into());
                    }
                    self.solve_relations(&[]);
                    let _ = self.set_dim(&Dim::Size(target_ref), target_len);
                    Ok(())
                } else if let (Some((_, r1)), Some((_, r2))) =
                    (self.arc_or_circle(a), self.arc_or_circle(b))
                {
                    let _ = r2;
                    let fix_b = immovable(b) || self.is_ref_locked(b);
                    if !fix_b {
                        let _ = self.set_dim(
                            &Dim::Size(b),
                            if matches!(b, DimRef::Circle(_)) {
                                r1 * 2.0
                            } else {
                                r1
                            },
                        );
                    }
                    self.solve_relations(&[]);
                    Ok(())
                } else {
                    Err("равенство применимо к двум отрезкам или двум окружностям/дугам".into())
                }
            }
            Relation::Tangent => {
                let valid = matches!(
                    (self.ref_geom(a), self.arc_or_circle(b)),
                    (Some(RefGeom::Line(..)), Some(_))
                ) || matches!(
                    (self.arc_or_circle(a), self.ref_geom(b)),
                    (Some(_), Some(RefGeom::Line(..)))
                ) || matches!(
                    (self.arc_or_circle(a), self.arc_or_circle(b)),
                    (Some(_), Some(_))
                );
                if !valid {
                    return Err("касательность применима к отрезку с окружностью/дугой или к двум окружностям/дугам".into());
                }
                self.solve_relations(&[]);
                Ok(())
            }
        };
        if res.is_err() {
            self.relations.pop();
        }
        let _ = bulge_through;
        res
    }

    /// Два смежных в вершине `pt_ref` сегмента, ориентированные как «вход в вершину» и «выход из вершины»,
    /// если в точке сходятся ровно 2 сегмента и хотя бы один из них — кривая (дуга).
    /// Возвращает `(входной_сегмент, выходной_сегмент)` с `(DimRef, s, seg, вершина_в_конце_сегмента, другой_конец, bulge)`.
    pub fn vertex_smooth_pair(
        &self,
        pt_ref: DimRef,
    ) -> Option<(
        (DimRef, usize, usize, bool, DVec2, f64),
        (DimRef, usize, usize, bool, DVec2, f64),
    )> {
        let DimRef::Point(ps, pv) = pt_ref else {
            return None;
        };
        let RefGeom::Point(v) = self.ref_geom(pt_ref)? else {
            return None;
        };
        let mut inc: Vec<(DimRef, usize, usize, bool, DVec2, f64, bool)> = Vec::new();
        for (si, shape) in self.shapes.iter().enumerate() {
            let SketchShape::Path { points, closed } = shape else {
                continue;
            };
            let n = points.len();
            if n < 2 {
                continue;
            }
            let count = if *closed { n } else { n - 1 };
            for i in 0..count {
                let next = (i + 1) % n;
                let (a, b, bulge) = (points[i].pos(), points[next].pos(), points[i].bulge);
                if (b - a).length() < 1e-9 {
                    continue;
                }
                let exact_start = si == ps && i == pv;
                let exact_end = si == ps && next == pv;
                if exact_end || (!exact_start && (b - v).length() < 1e-4) {
                    inc.push((DimRef::Segment(si, i), si, i, true, a, bulge, exact_end));
                } else if exact_start || (a - v).length() < 1e-4 {
                    inc.push((DimRef::Segment(si, i), si, i, false, b, bulge, exact_start));
                }
            }
        }
        if inc.len() != 2 {
            return None;
        }
        if inc[0].5.abs() <= 1e-9 && inc[1].5.abs() <= 1e-9 {
            return None;
        }
        // Упорядочим так, чтобы при одном контуре вход шёл перед выходом.
        let (first, second) = if inc[0].3 && !inc[1].3 {
            (inc[0], inc[1])
        } else if inc[1].3 && !inc[0].3 {
            (inc[1], inc[0])
        } else {
            (inc[0], inc[1])
        };
        Some((
            (first.0, first.1, first.2, first.3, first.4, first.5),
            (second.0, second.1, second.2, second.3, second.4, second.5),
        ))
    }

    /// Проверяет, являются ли два сегмента `ra` и `rb` смежными в общей вершине, возвращая пару для сопряжения.
    fn shared_tangent_pair(
        &self,
        ra: DimRef,
        rb: DimRef,
    ) -> Option<(
        DVec2,
        (DimRef, usize, usize, bool, DVec2, f64),
        (DimRef, usize, usize, bool, DVec2, f64),
    )> {
        let (DimRef::Segment(sa, ia), DimRef::Segment(sb, ib)) = (ra, rb) else {
            return None;
        };
        let (a0, a1, ba) = self.shapes.get(sa)?.segment(ia)?;
        let (b0, b1, bb) = self.shapes.get(sb)?.segment(ib)?;
        if (a1 - a0).length() < 1e-9
            || (b1 - b0).length() < 1e-9
            || (ba.abs() <= 1e-9 && bb.abs() <= 1e-9)
        {
            return None;
        }
        let na = self.shapes.get(sa)?.points().len();
        let nb = self.shapes.get(sb)?.points().len();
        let same_shape_joint = if sa == sb && na >= 2 {
            if (ia + 1) % na == ib {
                Some((a1, true, a0, false, b1))
            } else if (ib + 1) % na == ia {
                Some((b1, false, a1, true, b0))
            } else {
                None
            }
        } else {
            None
        };
        let _ = nb;
        if let Some((v, a_end, oa, b_end, ob)) = same_shape_joint {
            return Some((v, (ra, sa, ia, a_end, oa, ba), (rb, sb, ib, b_end, ob, bb)));
        }
        for (a_end, va, oa) in [(true, a1, a0), (false, a0, a1)] {
            for (b_end, vb, ob) in [(false, b0, b1), (true, b1, b0)] {
                if (va - vb).length() < 1e-4 {
                    return Some((
                        (va + vb) * 0.5,
                        (ra, sa, ia, a_end, oa, ba),
                        (rb, sb, ib, b_end, ob, bb),
                    ));
                }
            }
        }
        None
    }

    fn seg_tangent_in(v: DVec2, other: DVec2, at_end: bool, bulge: f64) -> DVec2 {
        let chord = (v - other).normalize_or_zero();
        let b = if at_end { bulge } else { -bulge };
        DVec2::from_angle(2.0 * b.atan()).rotate(chord)
    }

    fn seg_tangent_out(v: DVec2, other: DVec2, at_end: bool, bulge: f64) -> DVec2 {
        let chord = (other - v).normalize_or_zero();
        let b = if at_end { -bulge } else { bulge };
        DVec2::from_angle(-2.0 * b.atan()).rotate(chord)
    }

    fn bulge_for_in_tangent(v: DVec2, other: DVec2, at_end: bool, target_t: DVec2) -> Option<f64> {
        let chord = (v - other).normalize_or_zero();
        let delta = chord.perp_dot(target_t).atan2(chord.dot(target_t));
        if delta.abs() > std::f64::consts::PI - 0.03 {
            return None;
        }
        let b = (delta * 0.5).tan().clamp(-50.0, 50.0);
        Some(if at_end { b } else { -b })
    }

    fn bulge_for_out_tangent(v: DVec2, other: DVec2, at_end: bool, target_t: DVec2) -> Option<f64> {
        let chord = (other - v).normalize_or_zero();
        let delta = target_t.perp_dot(chord).atan2(target_t.dot(chord));
        if delta.abs() > std::f64::consts::PI - 0.03 {
            return None;
        }
        let b = (delta * 0.5).tan().clamp(-50.0, 50.0);
        Some(if at_end { -b } else { b })
    }

    fn is_curve_bulge_fixed(&self, r: DimRef) -> bool {
        self.is_locked(r)
            || self
                .dims
                .iter()
                .any(|d| *d == Dim::Size(r) && !self.is_driven(d))
    }

    /// Выполняет один шаг (или точное выравнивание) гладкого сопряжения для пары смежных сегментов в вершине `v`.
    fn align_tangent_joint(
        &mut self,
        v: DVec2,
        seg1: (DimRef, usize, usize, bool, DVec2, f64),
        seg2: (DimRef, usize, usize, bool, DVec2, f64),
    ) -> Result<(), String> {
        let (r1, s1, i1, end1, o1, b1) = seg1;
        let (r2, s2, i2, end2, o2, b2) = seg2;
        let t1 = Self::seg_tangent_in(v, o1, end1, b1);
        let t2 = Self::seg_tangent_out(v, o2, end2, b2);
        let is_arc1 = b1.abs() > 1e-9;
        let is_arc2 = b2.abs() > 1e-9;
        let fix1 = !is_arc1 || self.is_curve_bulge_fixed(r1);
        let fix2 = !is_arc2 || self.is_curve_bulge_fixed(r2);

        let set_bulge = |sketch: &mut Sketch, s: usize, i: usize, nb: f64| {
            if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(s) {
                if let Some(pt) = points.get_mut(i) {
                    pt.bulge = nb;
                }
            }
        };

        let rotate_line_end = |sketch: &mut Sketch,
                               s: usize,
                               i: usize,
                               at_end: bool,
                               target_dir: DVec2|
         -> Result<(), String> {
            let n = sketch.shapes.get(s).map_or(0, |sh| sh.points().len());
            if n < 2 || i >= n {
                return Err(DIM_GONE.into());
            }
            let other_pt = if at_end { i } else { (i + 1) % n };
            if sketch.is_point_locked(s, other_pt) || sketch.is_locked(DimRef::Segment(s, i)) {
                return Err(
                    "смежная линия зафиксирована — невозможно повернуть её для касания".into(),
                );
            }
            if let Some(SketchShape::Path { points, .. }) = sketch.shapes.get_mut(s) {
                let len = (points[other_pt].pos() - v).length();
                let np = v + target_dir * len;
                points[other_pt].x = np.x;
                points[other_pt].y = np.y;
                Ok(())
            } else {
                Err("гладкое сопряжение поддерживается только для контура".into())
            }
        };

        match (is_arc1, is_arc2, fix1, fix2) {
            // Две свободные дуги: берём общую касательную посередине между t1 и t2.
            (true, true, false, false) => {
                let diff = t1.perp_dot(t2).atan2(t1.dot(t2));
                let t_common = if diff.abs() > std::f64::consts::PI - 0.05 {
                    let chord_ab = (o2 - o1).normalize_or_zero();
                    if chord_ab.length_squared() > 1e-12 {
                        chord_ab
                    } else {
                        DVec2::new(-t1.y, t1.x)
                    }
                } else {
                    DVec2::from_angle(diff * 0.5).rotate(t1)
                };
                let nb1 = Self::bulge_for_in_tangent(v, o1, end1, t_common)
                    .ok_or("невозможно плавно сопрячь первую дугу под этим углом")?;
                let nb2 = Self::bulge_for_out_tangent(v, o2, end2, t_common)
                    .ok_or("невозможно плавно сопрячь вторую дугу под этим углом")?;
                set_bulge(self, s1, i1, nb1);
                set_bulge(self, s2, i2, nb2);
            }
            // Меняем только дугу 2 под касательную сегмента 1.
            (_, true, _, false) => {
                let nb2 = Self::bulge_for_out_tangent(v, o2, end2, t1)
                    .ok_or("невозможно сделать гладкое сопряжение под разворотом 180°")?;
                set_bulge(self, s2, i2, nb2);
            }
            // Меняем только дугу 1 под касательную сегмента 2.
            (true, _, false, _) => {
                let nb1 = Self::bulge_for_in_tangent(v, o1, end1, t2)
                    .ok_or("невозможно сделать гладкое сопряжение под разворотом 180°")?;
                set_bulge(self, s1, i1, nb1);
            }
            // Зафиксирована дуга 1, сегмент 2 — прямая.
            (true, false, _, _) => rotate_line_end(self, s2, i2, end2, t1)?,
            // Зафиксирована дуга 2, сегмент 1 — прямая.
            (false, true, _, _) => rotate_line_end(self, s1, i1, end1, -t2)?,
            // Обе дуги зафиксированы.
            (true, true, true, true) => {
                return Err("обе кривые зафиксированы замком или размером радиуса".into());
            }
            (false, false, _, _) => {
                return Err("для гладкого сопряжения нужна хотя бы одна кривая (дуга)".into());
            }
        }
        Ok(())
    }

    /// Делает гладкое касательное сопряжение (G1) в вершине `pt_ref` между двумя смежными сегментами
    /// и сохраняет постоянную связь `Relation::Tangent`.
    pub fn smooth_vertex(&mut self, pt_ref: DimRef) -> Result<(), String> {
        let Some((seg1, seg2)) = self.vertex_smooth_pair(pt_ref) else {
            return Err(
                "для гладкого сопряжения нужна вершина с 2 сегментами (хотя бы один — дуга)".into(),
            );
        };
        let RefGeom::Point(v) = self.ref_geom(pt_ref).ok_or(DIM_GONE)? else {
            return Err(DIM_GONE.into());
        };
        self.align_tangent_joint(v, seg1, seg2)?;
        self.push_unique_relation(StoredRelation {
            kind: Relation::Tangent,
            a: seg1.0,
            b: seg2.0,
            a_mid: false,
            b_mid: false,
            fixed_a: None,
            fixed_b: None,
        });
        self.solve_relations(&[]);
        Ok(())
    }

    /// Поворачивает отрезок `moving` на `angle` относительно `fixed`. Отрезок другой фигуры
    /// поворачивает её целиком (вокруг залоченного конца или своей середины); внутри одного контура
    /// сдвигается один конец отрезка.
    fn rotate_ref(&mut self, moving: DimRef, fixed: DimRef, angle: f64) -> Result<(), String> {
        let DimRef::Segment(s, j) = moving else {
            return Err(DIM_GONE.into());
        };
        let fixed_seg = match fixed {
            DimRef::Segment(fs, i) if fs == s => Some(i),
            _ => None,
        };
        let n_pts = self.shapes.get(s).ok_or(DIM_GONE)?.points().len();
        let next_j = if n_pts > 0 { (j + 1) % n_pts } else { 0 };
        let lock_start = self.is_point_locked(s, j);
        let lock_end = self.is_point_locked(s, next_j);
        let shape = self.shapes.get_mut(s).ok_or(DIM_GONE)?;
        let (q0, q1, _) = shape.segment(j).ok_or(DIM_GONE)?;
        if matches!(shape, SketchShape::Rect { .. }) {
            if fixed_seg.is_some() {
                return Err("стороны прямоугольника всегда параллельны или перпендикулярны".into());
            }
            // Повёрнутый прямоугольник хранится как обычный контур.
            shape.make_path();
        }
        let SketchShape::Path { points, .. } = shape else {
            return Err(DIM_GONE.into());
        };
        let rot = DVec2::from_angle(angle);
        let turn = |p: &mut PathPoint, pivot: DVec2| {
            let q = pivot + rot.rotate(p.pos() - pivot);
            (p.x, p.y) = (q.x, q.y);
            let iv = rot.rotate(DVec2::from(p.in_vec));
            let ov = rot.rotate(DVec2::from(p.out_vec));
            p.in_vec = [iv.x, iv.y];
            p.out_vec = [ov.x, ov.y];
        };
        match fixed_seg {
            None => {
                let pivot = if lock_start {
                    q0
                } else if lock_end {
                    q1
                } else {
                    (q0 + q1) * 0.5
                };
                points.iter_mut().for_each(|p| turn(p, pivot));
            }
            Some(i) => {
                let n = points.len();
                let (next, anchors) = ((j + 1) % n, [i, (i + 1) % n]);
                let (pivot, end) = if anchors.contains(&next) {
                    (next, j)
                } else {
                    (j, next)
                };
                if anchors.contains(&end) {
                    return Err(DIM_SHARED.into());
                }
                let center = points[pivot].pos();
                turn(&mut points[end], center);
            }
        }
        Ok(())
    }

    /// Можно ли у размера выбирать способ измерения (только расстояние между двумя точками).
    pub fn dim_has_modes(&self, dim: &Dim) -> bool {
        match *dim {
            Dim::Distance(a, b, _) => {
                matches!(
                    (self.ref_geom(a), self.ref_geom(b)),
                    (Some(RefGeom::Point(_)), Some(RefGeom::Point(_)))
                )
            }
            _ => false,
        }
    }

    /// Текущее значение размера; `None` — если его элементы исчезли или размер к ним неприменим.
    pub fn dim_value(&self, dim: &Dim) -> Option<f64> {
        match *dim {
            Dim::Size(DimRef::Segment(s, i)) => {
                let (a, b, bulge) = self.shapes.get(s)?.segment(i)?;
                Some(if bulge == 0.0 {
                    (b - a).length()
                } else {
                    arc_radius(a, b, bulge)
                })
            }
            Dim::Size(DimRef::Circle(s)) => match self.shapes.get(s)? {
                SketchShape::Circle { r, .. } => Some(r * 2.0),
                _ => None,
            },
            Dim::Size(_) => None,
            Dim::Distance(a, b, mode) => self.distance_axis(a, b, mode).map(|(v, _)| v.abs()),
            Dim::Angle(a, b) => self.line_angle(a, b).map(|v| v.abs().to_degrees()),
        }
    }

    /// Опорная точка размера (для относительного смещения подписи, чтобы подпись двигалась за фигурой).
    fn dim_anchor(&self, dim: &Dim) -> Option<DVec2> {
        match *dim {
            Dim::Size(DimRef::Circle(s)) => match self.shapes.get(s)? {
                SketchShape::Circle { cx, cy, .. } => Some(DVec2::new(*cx, *cy)),
                _ => None,
            },
            Dim::Size(DimRef::Segment(s, i)) => {
                let (a, b, bulge) = self.shapes.get(s)?.segment(i)?;
                Some(if bulge == 0.0 {
                    (a + b) * 0.5
                } else {
                    arc_mid(a, b, bulge)
                })
            }
            Dim::Size(_) => None,
            Dim::Distance(..) => self.dim_span(dim).map(|(a, b)| (a + b) * 0.5),
            Dim::Angle(a, b) => {
                let ((p0, p1), (q0, q1)) = self.angle_lines(a, b)?;
                if b == DimRef::Origin {
                    return Some(p0);
                }
                let (d, e) = (p1 - p0, q1 - q0);
                let cross = d.perp_dot(e);
                if cross.abs() > 1e-9 {
                    Some(p0 + d * ((q0 - p0).perp_dot(e) / cross))
                } else {
                    Some((p0 + p1 + q0 + q1) * 0.25)
                }
            }
        }
    }

    /// Место размерной линии размера `dim`, если пользователь его выбрал.
    pub fn dim_place(&self, dim: &Dim) -> Option<DVec2> {
        if let Some((_, off)) = self.dim_offsets.iter().find(|(d, _)| d == dim) {
            return self.dim_anchor(dim).map(|a| a + *off);
        }
        self.dim_places
            .iter()
            .find(|(d, _)| d == dim)
            .map(|(_, p)| *p)
    }

    pub fn set_dim_place(&mut self, dim: Dim, place: DVec2) {
        self.dim_places.retain(|(d, _)| *d != dim);
        self.dim_offsets.retain(|(d, _)| *d != dim);
        if let Some(anchor) = self.dim_anchor(&dim) {
            self.dim_offsets.push((dim, place - anchor));
        } else {
            self.dim_places.push((dim, place));
        }
    }

    /// Размер изменил способ измерения — его место переходит к новому виду размера.
    pub fn rekey_dim_place(&mut self, old: Dim, new: Dim) {
        self.dim_targets.retain(|(d, _)| *d != old);
        if self.dims.contains(&new) {
            if let Some(v) = self.dim_value(&new) {
                self.set_dim_target(new, v);
            }
        }
        if let Some(place) = self.dim_place(&old) {
            self.dim_places.retain(|(d, _)| *d != old);
            self.dim_offsets.retain(|(d, _)| *d != old);
            self.set_dim_place(new, place);
        }
    }

    /// Забывает места размеров, которых в эскизе уже нет.
    pub fn prune_dim_places(&mut self) {
        let dims = &self.dims;
        self.dim_places.retain(|(d, _)| dims.contains(d));
        self.dim_offsets.retain(|(d, _)| dims.contains(d));
        self.dim_targets.retain(|(d, _)| dims.contains(d));
    }

    /// Отрезок, вдоль которого измеряется расстояние, — для показа на экране.
    pub fn dim_span(&self, dim: &Dim) -> Option<(DVec2, DVec2)> {
        let Dim::Distance(a, b, mode) = *dim else {
            return None;
        };
        let (signed, axis) = self.distance_axis(a, b, mode)?;
        let to = match self.ref_geom(b)? {
            RefGeom::Point(p) => p,
            RefGeom::Line(p, q) => (p + q) * 0.5,
        };
        Some((to - axis * signed, to))
    }

    /// Задаёт размеру новое значение, меняя геометрию эскиза и поддерживая постоянные взаимосвязи.
    pub fn set_dim(&mut self, dim: &Dim, value: f64) -> Result<(), String> {
        let mut arc_size_edit = false;
        match *dim {
            Dim::Size(r) => {
                if value < MIN_SIZE {
                    return Err("размер должен быть больше нуля".into());
                }
                if self.is_ref_locked(r) {
                    return Err("элемент зафиксирован замочком".into());
                }
                let (s, i) = match r {
                    DimRef::Segment(s, i) => (s, i),
                    DimRef::Circle(s) => (s, 0),
                    _ => return Err(DIM_GONE.into()),
                };
                let (anchor_rect_x_hi, anchor_rect_y_hi) =
                    if matches!(self.shapes.get(s), Some(SketchShape::Rect { .. })) {
                        (
                            self.is_point_locked(s, 1)
                                || self.is_point_locked(s, 2)
                                || self.is_locked(DimRef::Segment(s, 1)),
                            self.is_point_locked(s, 2)
                                || self.is_point_locked(s, 3)
                                || self.is_locked(DimRef::Segment(s, 2)),
                        )
                    } else {
                        (false, false)
                    };
                let end_locked =
                    if let Some(SketchShape::Path { points, closed }) = self.shapes.get(s) {
                        let end = (i + 1) % points.len();
                        let _ = closed;
                        (self.is_point_locked(s, i), self.is_point_locked(s, end))
                    } else {
                        (false, false)
                    };
                let shape = self.shapes.get_mut(s).ok_or(DIM_GONE)?;
                let segment = shape.segment(i);
                match (shape, r) {
                    (SketchShape::Circle { r, .. }, DimRef::Circle(_)) => *r = value / 2.0,
                    (SketchShape::Rect { x, y, w, h }, DimRef::Segment(..)) if i < 4 => {
                        if i % 2 == 0 {
                            if anchor_rect_x_hi {
                                *x += *w - value;
                            }
                            *w = value;
                        } else {
                            if anchor_rect_y_hi {
                                *y += *h - value;
                            }
                            *h = value;
                        }
                    }
                    (SketchShape::Path { points, closed }, DimRef::Segment(..)) => {
                        let (a, b, bulge) = segment.ok_or(DIM_GONE)?;
                        let len = (b - a).length();
                        if bulge != 0.0 {
                            arc_size_edit = true;
                            let end = (i + 1) % points.len();
                            if len > 2.0 * value - 1e-6 {
                                if end_locked == (true, true) {
                                    points[i].bulge = bulge_for_radius(a, b, bulge, value)?;
                                } else {
                                    let target_chord = (value * 1.98).max(MIN_SIZE);
                                    let shrink = len - target_chord;
                                    let u = if len > 1e-9 { (b - a) / len } else { DVec2::X };
                                    match end_locked {
                                        (false, true) => {
                                            shift_chain(points, *closed, &[i], &[end], u * shrink)?
                                        }
                                        (true, false) => {
                                            shift_chain(points, *closed, &[end], &[i], -u * shrink)?
                                        }
                                        _ => {
                                            let half = shrink * 0.5;
                                            let r1 = shift_chain(
                                                points,
                                                *closed,
                                                &[i],
                                                &[end],
                                                u * half,
                                            );
                                            let r2 = shift_chain(
                                                points,
                                                *closed,
                                                &[end],
                                                &[i],
                                                -u * half,
                                            );
                                            match (r1, r2) {
                                                (Ok(()), Ok(())) => {}
                                                (Ok(()), Err(_)) => shift_chain(
                                                    points,
                                                    *closed,
                                                    &[i],
                                                    &[end],
                                                    u * half,
                                                )?,
                                                (Err(_), Ok(())) => shift_chain(
                                                    points,
                                                    *closed,
                                                    &[end],
                                                    &[i],
                                                    -u * half,
                                                )?,
                                                (Err(e), Err(_)) => return Err(e),
                                            }
                                        }
                                    }
                                    let na = points[i].pos();
                                    let nb = points[end].pos();
                                    points[i].bulge = bulge_for_radius(na, nb, bulge, value)?;
                                }
                            } else {
                                points[i].bulge = bulge_for_radius(a, b, bulge, value)?;
                            }
                        } else if len < 1e-9 {
                            return Err("у отрезка нулевой длины нет направления".into());
                        } else {
                            let end = (i + 1) % points.len();
                            match end_locked {
                                (true, true) => {
                                    return Err("оба конца отрезка зафиксированы замочком".into())
                                }
                                (false, true) => {
                                    shift_chain(
                                        points,
                                        *closed,
                                        &[i],
                                        &[end],
                                        (a - b) / len * (value - len),
                                    )?;
                                }
                                _ => {
                                    shift_chain(
                                        points,
                                        *closed,
                                        &[end],
                                        &[i],
                                        (b - a) / len * (value - len),
                                    )?;
                                }
                            }
                        }
                    }
                    _ => return Err(DIM_GONE.into()),
                }
            }
            Dim::Distance(a, b, mode) => {
                if value < 0.0 {
                    return Err("расстояние не может быть отрицательным".into());
                }
                let (signed, axis) = self.distance_axis(a, b, mode).ok_or(DIM_GONE)?;
                let sign = if signed < 0.0 { -1.0 } else { 1.0 };
                let d = axis * (sign * value - signed);
                if d.length() >= 1e-12 {
                    // Начало координат, замочки и элементы других эскизов неподвижны: двигается свободный элемент.
                    self.nudge(a, b, d, Some(dim))?;
                }
            }
            Dim::Angle(a, b) => {
                if !(0.0..=180.0).contains(&value) {
                    return Err("угол должен быть от 0 до 180°".into());
                }
                let angle = self.line_angle(a, b).ok_or(DIM_GONE)?;
                let sign = if angle < 0.0 || (angle == 0.0 && b == DimRef::Origin) {
                    -1.0
                } else {
                    1.0
                };
                let turn = sign * value.to_radians() - angle;
                let fix_a = immovable(a) || self.is_ref_locked(a);
                let fix_b = immovable(b) || self.is_ref_locked(b);
                // Отрезок другого эскиза или под замком поворачивать нельзя — поворачивается свободный.
                match (fix_a, fix_b) {
                    (true, true) => {
                        return Err(
                            "оба элемента неподвижны (зафиксированы) — ничего двигать".into()
                        )
                    }
                    (_, true) => self.rotate_ref(a, b, -turn)?,
                    _ => self.rotate_ref(b, a, turn)?,
                }
            }
        }
        let temp_arc_target = arc_size_edit && !self.dims.contains(dim);
        if self.dims.contains(dim) {
            self.set_dim_target(*dim, value);
        } else if temp_arc_target {
            self.dim_targets.push((*dim, value));
        }
        // Фиксируем точки фигуры, чей размер только что изменили, чтобы связанные элементы
        // подтягивались к ней, а не уводили её саму. Для дуги не пиним концы со связями
        // (например, привязанные к линиям), чтобы решатель удержал их на линиях при новом радиусе.
        let mut pinned: Vec<(usize, usize)> = Vec::new();
        let has_rel = |s: usize, pi: usize| {
            let pr = DimRef::Point(s, pi);
            self.relations.iter().any(|rel| rel.a == pr || rel.b == pr)
        };
        let mut pin_shape = |r: DimRef| {
            let s = match r {
                DimRef::Point(s, _)
                | DimRef::Segment(s, _)
                | DimRef::ArcPoint(s, _, _)
                | DimRef::Circle(s) => s,
                _ => return,
            };
            let arc_point = matches!(r, DimRef::ArcPoint(..));
            if let Some(sh) = self.shapes.get(s) {
                for pi in 0..sh.points().len() {
                    if (arc_size_edit || arc_point) && has_rel(s, pi) {
                        continue;
                    }
                    pinned.push((s, pi));
                }
            }
        };
        match *dim {
            Dim::Size(r) => pin_shape(r),
            Dim::Distance(a, b, _) | Dim::Angle(a, b) => {
                pin_shape(a);
                pin_shape(b);
            }
        }
        self.solve_relations(&pinned);
        if temp_arc_target {
            self.dim_targets.retain(|(d, _)| d != dim);
        }
        Ok(())
    }

    fn has_coincident_point(&self, s: usize, i: usize) -> bool {
        let pr = DimRef::Point(s, i);
        self.relations
            .iter()
            .any(|rel| rel.kind == Relation::Coincident && (rel.a == pr || rel.b == pr))
    }

    /// Пробует сдвинуть особую точку дуги изменением `bulge` без сдвига концов сегмента.
    fn shift_arc_bulge(&mut self, s: usize, seg: usize, kind: ArcPointKind, d: DVec2) -> bool {
        let Some(RefGeom::Point(cur)) = self.ref_geom(DimRef::ArcPoint(s, seg, kind)) else {
            return false;
        };
        let Some(SketchShape::Path { points, .. }) = self.shapes.get_mut(s) else {
            return false;
        };
        let n = points.len();
        if seg >= n {
            return false;
        }
        let next = (seg + 1) % n;
        let (a, b, bulge) = (points[seg].pos(), points[next].pos(), points[seg].bulge);
        let Some(nb) = bulge_for_arc_point(a, b, bulge, kind, cur + d) else {
            return false;
        };
        points[seg].bulge = nb;
        true
    }

    /// Сдвигает элемент `moving` на `d` относительно `fixed`. Элемент другой фигуры переносит
    /// её целиком; внутри одной фигуры меняется её форма.
    fn move_ref(&mut self, moving: DimRef, fixed: DimRef, d: DVec2) -> Result<(), String> {
        let shape_of = |r: DimRef| match r {
            DimRef::Origin | DimRef::Ext(..) => None,
            DimRef::Point(s, _)
            | DimRef::Segment(s, _)
            | DimRef::ArcPoint(s, _, _)
            | DimRef::Circle(s) => Some(s),
        };
        let s = shape_of(moving).ok_or(DIM_GONE)?;
        if let DimRef::ArcPoint(ap_s, seg, kind) = moving {
            let n = self.shapes.get(ap_s).ok_or(DIM_GONE)?.points().len().max(1);
            let next = (seg + 1) % n;
            let lock_a = self.is_point_locked(ap_s, seg);
            let lock_b = self.is_point_locked(ap_s, next);
            let tied_a = lock_a || self.has_coincident_point(ap_s, seg);
            let tied_b = lock_b || self.has_coincident_point(ap_s, next);
            let same_shape = shape_of(fixed) == Some(ap_s);
            if ((same_shape && lock_a && lock_b) || (!same_shape && tied_a && tied_b))
                && self.shift_arc_bulge(ap_s, seg, kind, d)
            {
                return Ok(());
            }
        }
        let shape = self.shapes.get_mut(s).ok_or(DIM_GONE)?;
        if shape_of(fixed) != Some(s) {
            shape.translate(d);
            return Ok(());
        }
        let res = match shape {
            SketchShape::Path { points, closed } => {
                let n = points.len();
                let ends = |r: DimRef| match r {
                    DimRef::Point(_, i) => vec![i],
                    DimRef::Segment(_, i) | DimRef::ArcPoint(_, i, _) => vec![i, (i + 1) % n],
                    _ => vec![],
                };
                shift_chain(points, *closed, &ends(moving), &ends(fixed), d)
            }
            SketchShape::Rect { x, y, w, h } => {
                // Стороны прямоугольника: левая, правая, нижняя, верхняя.
                let sides = |r: DimRef| match r {
                    DimRef::Point(_, k) => [k == 0 || k == 3, k == 1 || k == 2, k < 2, k >= 2],
                    DimRef::Segment(_, k) => [k == 3, k == 1, k == 0, k == 2],
                    _ => [false; 4],
                };
                let (moves, fixed) = (sides(moving), sides(fixed));
                let shift = [d.x, d.x, d.y, d.y];
                let mut side = [*x, *x + *w, *y, *y + *h];
                for k in 0..4 {
                    if moves[k] && shift[k].abs() > 1e-12 {
                        if fixed[k] {
                            return Err(DIM_SHARED.into());
                        }
                        side[k] += shift[k];
                    }
                }
                if side[1] - side[0] < MIN_SIZE || side[3] - side[2] < MIN_SIZE {
                    return Err("прямоугольник с таким размером вырождается".into());
                }
                (*x, *y, *w, *h) = (side[0], side[2], side[1] - side[0], side[3] - side[2]);
                Ok(())
            }
            SketchShape::Circle { .. } => Err(DIM_SHARED.into()),
        };
        if res.is_err() {
            if let DimRef::ArcPoint(ap_s, seg, kind) = moving {
                if self.shift_arc_bulge(ap_s, seg, kind, d) {
                    return Ok(());
                }
            }
        }
        res
    }

    // ---------- решатель постоянных взаимосвязей и размеров ----------

    pub(crate) fn is_ref_locked(&self, r: DimRef) -> bool {
        if self.locks.contains(&r) {
            return true;
        }
        match r {
            DimRef::Point(s, i) => self.is_point_locked(s, i),
            DimRef::Circle(s) => self.locks.contains(&DimRef::Point(s, 0)),
            DimRef::ArcPoint(s, i, _) => self.locks.contains(&DimRef::Segment(s, i)),
            DimRef::Segment(s, i) => {
                let Some(shape) = self.shapes.get(s) else {
                    return false;
                };
                let n = shape.points().len();
                n > 0 && self.is_point_locked(s, i) && self.is_point_locked(s, (i + 1) % n)
            }
            DimRef::Origin | DimRef::Ext(..) => false,
        }
    }

    fn solver_point_pos(&self, r: DimRef, mid: bool, fixed: Option<DVec2>) -> Option<DVec2> {
        if let Some(p) = fixed {
            return Some(p);
        }
        if mid {
            if let DimRef::Segment(s, i) = r {
                return self.pick_pos(Pick::Mid(s, i));
            }
        }
        match self.ref_geom(r)? {
            RefGeom::Point(p) => Some(p),
            RefGeom::Line(..) => None,
        }
    }

    fn is_hard_fixed(&self, r: DimRef, fixed: Option<DVec2>) -> bool {
        fixed.is_some() || immovable(r) || self.is_ref_locked(r)
    }

    fn is_user_dragged(&self, r: DimRef, pinned: &[(usize, usize)]) -> bool {
        match r {
            DimRef::Point(s, i) => pinned.contains(&(s, i)),
            DimRef::Circle(s) => pinned.contains(&(s, 0)),
            DimRef::Segment(s, i) | DimRef::ArcPoint(s, i, _) => {
                let n = self.shapes.get(s).map_or(0, |sh| sh.points().len()).max(1);
                let next = (i + 1) % n;
                pinned
                    .iter()
                    .any(|&(ps, pi)| ps == s && (pi == i || pi == next))
            }
            _ => false,
        }
    }

    /// Возвращает доли сдвига `(frac_a, frac_b)` для пары элементов с учётом замков (`hard_fixed`)
    /// и перетаскиваемых точек (`pinned`). Если другой элемент жёстко зафиксирован,
    /// перетаскиваемая точка всё равно уступает ему, чтобы не отрываться от начала координат/замка.
    fn pair_weights(
        fix_a: bool,
        fix_b: bool,
        drag_a: bool,
        drag_b: bool,
        allow_move_dragged: bool,
    ) -> (f64, f64) {
        if fix_a && fix_b {
            return (0.0, 0.0);
        }
        if drag_a && drag_b && !fix_a && !fix_b {
            return (0.0, 0.0);
        }
        let wa = if fix_a {
            0.0
        } else if drag_a && !allow_move_dragged && !fix_b {
            0.0
        } else {
            1.0
        };
        let wb = if fix_b {
            0.0
        } else if drag_b && !allow_move_dragged && !fix_a {
            0.0
        } else {
            1.0
        };
        let sum = wa + wb;
        if sum < 1e-12 {
            (0.0, 0.0)
        } else {
            (wa / sum, wb / sum)
        }
    }

    /// Сдвигает точку, середину сегмента или отрезок при работе решателя.
    fn shift_solver_segment_pts(&mut self, s: usize, i: usize, d: DVec2) {
        match self.shapes.get_mut(s) {
            Some(SketchShape::Path { points, .. }) => {
                let n = points.len();
                if i < n {
                    let next = (i + 1) % n;
                    points[i].x += d.x;
                    points[i].y += d.y;
                    if next != i {
                        points[next].x += d.x;
                        points[next].y += d.y;
                    }
                }
            }
            Some(SketchShape::Rect { x, y, .. }) => {
                *x += d.x;
                *y += d.y;
            }
            _ => {}
        }
    }

    fn shift_solver_point(&mut self, r: DimRef, mid: bool, d: DVec2) {
        if d.length_squared() < 1e-24 {
            return;
        }
        match (r, mid) {
            (DimRef::Point(s, i), false) => match self.shapes.get_mut(s) {
                Some(SketchShape::Path { points, .. }) => {
                    if let Some(pt) = points.get_mut(i) {
                        pt.x += d.x;
                        pt.y += d.y;
                    }
                }
                Some(SketchShape::Circle { cx, cy, .. }) if i == 0 => {
                    *cx += d.x;
                    *cy += d.y;
                }
                Some(SketchShape::Rect { x, y, .. }) => {
                    // При связи вершины прямоугольника двигаем прямоугольник целиком, сохраняя ортогональность.
                    let _ = i;
                    *x += d.x;
                    *y += d.y;
                }
                _ => {}
            },
            (DimRef::Circle(s), false) => {
                if let Some(SketchShape::Circle { cx, cy, .. }) = self.shapes.get_mut(s) {
                    *cx += d.x;
                    *cy += d.y;
                }
            }
            (DimRef::Segment(s, i), _) => self.shift_solver_segment_pts(s, i, d),
            (DimRef::ArcPoint(s, i, kind), false) => {
                let n = self.shapes.get(s).map_or(0, |sh| sh.points().len()).max(1);
                let next = (i + 1) % n;
                let both_tied = (self.is_point_locked(s, i) || self.has_coincident_point(s, i))
                    && (self.is_point_locked(s, next) || self.has_coincident_point(s, next));
                if both_tied && self.shift_arc_bulge(s, i, kind, d) {
                    return;
                }
                self.shift_solver_segment_pts(s, i, d);
            }
            _ => {}
        }
    }

    fn shift_solver_segment(&mut self, r: DimRef, da: DVec2, db: DVec2) {
        let DimRef::Segment(s, i) = r else { return };
        match self.shapes.get_mut(s) {
            Some(SketchShape::Path { points, .. }) => {
                let n = points.len();
                if i < n {
                    let next = (i + 1) % n;
                    points[i].x += da.x;
                    points[i].y += da.y;
                    if next != i {
                        points[next].x += db.x;
                        points[next].y += db.y;
                    }
                }
            }
            Some(SketchShape::Rect { x, y, .. }) => {
                let avg = (da + db) * 0.5;
                *x += avg.x;
                *y += avg.y;
            }
            _ => {}
        }
    }

    fn solve_step(
        &mut self,
        relations: &[StoredRelation],
        dim_goals: &[(Dim, f64)],
        pinned: &[(usize, usize)],
        allow_move_dragged: bool,
    ) -> f64 {
        let mut max_err = 0.0f64;

        // 1. Поставленные размеры (длина, радиус/диаметр, расстояние, угол).
        for &(dim, target) in dim_goals {
            if self.is_driven(&dim) {
                continue;
            }
            match dim {
                Dim::Size(DimRef::Circle(s)) => {
                    if !self.is_ref_locked(DimRef::Circle(s)) {
                        if let Some(SketchShape::Circle { r, .. }) = self.shapes.get_mut(s) {
                            let err = (*r * 2.0 - target).abs();
                            max_err = max_err.max(err);
                            if err > 1e-10 && target >= MIN_SIZE {
                                *r = target * 0.5;
                            }
                        }
                    }
                }
                Dim::Size(DimRef::Segment(s, i)) => {
                    if self.is_ref_locked(DimRef::Segment(s, i)) {
                        continue;
                    }
                    match self.shapes.get(s).cloned() {
                        Some(SketchShape::Rect {
                            mut x,
                            mut y,
                            mut w,
                            mut h,
                        }) if i < 4 => {
                            let lock_lo_x = self.is_point_locked(s, 0)
                                || self.is_point_locked(s, 3)
                                || self.is_locked(DimRef::Segment(s, 3));
                            let lock_hi_x = self.is_point_locked(s, 1)
                                || self.is_point_locked(s, 2)
                                || self.is_locked(DimRef::Segment(s, 1));
                            let lock_lo_y = self.is_point_locked(s, 0)
                                || self.is_point_locked(s, 1)
                                || self.is_locked(DimRef::Segment(s, 0));
                            let lock_hi_y = self.is_point_locked(s, 2)
                                || self.is_point_locked(s, 3)
                                || self.is_locked(DimRef::Segment(s, 2));
                            if i % 2 == 0 {
                                let err = (w - target).abs();
                                max_err = max_err.max(err);
                                if err > 1e-10 && target >= MIN_SIZE {
                                    let (wa, wb) = Self::pair_weights(
                                        lock_lo_x, lock_hi_x, false, false, true,
                                    );
                                    if wa + wb > 0.0 {
                                        let diff = target - w;
                                        x -= diff * wa;
                                        w += diff * (wa + wb);
                                    }
                                }
                            } else {
                                let err = (h - target).abs();
                                max_err = max_err.max(err);
                                if err > 1e-10 && target >= MIN_SIZE {
                                    let (wa, wb) = Self::pair_weights(
                                        lock_lo_y, lock_hi_y, false, false, true,
                                    );
                                    if wa + wb > 0.0 {
                                        let diff = target - h;
                                        y -= diff * wa;
                                        h += diff * (wa + wb);
                                    }
                                }
                            }
                            if let Some(SketchShape::Rect {
                                x: rx,
                                y: ry,
                                w: rw,
                                h: rh,
                            }) = self.shapes.get_mut(s)
                            {
                                (*rx, *ry, *rw, *rh) = (x, y, w, h);
                            }
                        }
                        Some(SketchShape::Path { ref points, .. }) if i < points.len() => {
                            let n = points.len();
                            let next = (i + 1) % n;
                            let (a, b, bulge) =
                                (points[i].pos(), points[next].pos(), points[i].bulge);
                            if bulge == 0.0 {
                                let d = b - a;
                                let len = d.length();
                                let err = len - target;
                                max_err = max_err.max(err.abs());
                                if err.abs() > 1e-10 && len > 1e-9 {
                                    let (fa, fb) =
                                        (self.is_point_locked(s, i), self.is_point_locked(s, next));
                                    let (da, db) =
                                        (pinned.contains(&(s, i)), pinned.contains(&(s, next)));
                                    let (wa, wb) =
                                        Self::pair_weights(fa, fb, da, db, allow_move_dragged);
                                    let u = d / len;
                                    if let Some(SketchShape::Path { points, .. }) =
                                        self.shapes.get_mut(s)
                                    {
                                        points[i].x += u.x * err * wa;
                                        points[i].y += u.y * err * wa;
                                        points[next].x -= u.x * err * wb;
                                        points[next].y -= u.y * err * wb;
                                    }
                                }
                            } else if target >= MIN_SIZE {
                                let cur_r = arc_radius(a, b, bulge);
                                max_err = max_err.max((cur_r - target).abs());
                                let chord = (b - a).length();
                                if chord > 2.0 * target - 1e-6 && chord > 1e-9 {
                                    let err = chord - (2.0 * target - 1e-3).max(MIN_SIZE);
                                    let (fa, fb) =
                                        (self.is_point_locked(s, i), self.is_point_locked(s, next));
                                    let (da, db) =
                                        (pinned.contains(&(s, i)), pinned.contains(&(s, next)));
                                    let (wa, wb) =
                                        Self::pair_weights(fa, fb, da, db, allow_move_dragged);
                                    let u = (b - a) / chord;
                                    if let Some(SketchShape::Path { points, .. }) =
                                        self.shapes.get_mut(s)
                                    {
                                        points[i].x += u.x * err * wa;
                                        points[i].y += u.y * err * wa;
                                        points[next].x -= u.x * err * wb;
                                        points[next].y -= u.y * err * wb;
                                    }
                                }
                                if let Some(SketchShape::Path { points, .. }) =
                                    self.shapes.get_mut(s)
                                {
                                    let (na, nb, nb_bulge) =
                                        (points[i].pos(), points[next].pos(), points[i].bulge);
                                    if let Ok(new_b) = bulge_for_radius(na, nb, nb_bulge, target) {
                                        points[i].bulge = new_b;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Dim::Distance(a, b, mode) => {
                    let Some((signed, axis)) = self.distance_axis(a, b, mode) else {
                        continue;
                    };
                    let sign = if signed < 0.0 { -1.0 } else { 1.0 };
                    let err = sign * target - signed;
                    max_err = max_err.max(err.abs());
                    if err.abs() <= 1e-10 {
                        continue;
                    }
                    let delta = axis * err;
                    // Если обе ссылки лежат на одном прямоугольнике — двигаем его стороны, не перемещая целиком.
                    let same_rect = match (a, b) {
                        (
                            DimRef::Point(sa, _) | DimRef::Segment(sa, _),
                            DimRef::Point(sb, _) | DimRef::Segment(sb, _),
                        ) if sa == sb
                            && matches!(self.shapes.get(sa), Some(SketchShape::Rect { .. })) =>
                        {
                            Some(sa)
                        }
                        _ => None,
                    };
                    if let Some(sr) = same_rect {
                        let fix_a = self.is_hard_fixed(a, None);
                        let fix_b = self.is_hard_fixed(b, None);
                        let drag_a = self.is_user_dragged(a, pinned);
                        let drag_b = self.is_user_dragged(b, pinned);
                        let (wa, wb) =
                            Self::pair_weights(fix_a, fix_b, drag_a, drag_b, allow_move_dragged);
                        if wb >= wa && wb > 0.0 {
                            let _ = self.move_ref(b, a, delta);
                        } else if wa > 0.0 {
                            let _ = self.move_ref(a, b, -delta);
                        }
                        let _ = sr;
                        continue;
                    }
                    let fix_a = self.is_hard_fixed(a, None);
                    let fix_b = self.is_hard_fixed(b, None);
                    let drag_a = self.is_user_dragged(a, pinned);
                    let drag_b = self.is_user_dragged(b, pinned);
                    let (wa, wb) =
                        Self::pair_weights(fix_a, fix_b, drag_a, drag_b, allow_move_dragged);
                    if wa + wb > 0.0 {
                        self.shift_solver_point(a, false, -delta * wa);
                        self.shift_solver_point(b, false, delta * wb);
                    }
                }
                Dim::Angle(a, b) => {
                    let Some(angle) = self.line_angle(a, b) else {
                        continue;
                    };
                    let sign = if angle < 0.0 || (angle == 0.0 && b == DimRef::Origin) {
                        -1.0
                    } else {
                        1.0
                    };
                    let turn = sign * target.to_radians() - angle;
                    let Some(((a0, a1), (b0, b1))) = self.angle_lines(a, b) else {
                        continue;
                    };
                    let scale_len = (a1 - a0).length().min((b1 - b0).length()).max(1.0);
                    max_err = max_err.max(turn.abs() * scale_len);
                    if turn.abs() <= 1e-8 {
                        continue;
                    }
                    let fix_a = self.is_hard_fixed(a, None);
                    let fix_b = self.is_hard_fixed(b, None);
                    let drag_a = self.is_user_dragged(a, pinned);
                    let drag_b = self.is_user_dragged(b, pinned);
                    let (wa, wb) =
                        Self::pair_weights(fix_a, fix_b, drag_a, drag_b, allow_move_dragged);
                    if wb > 0.0 && (wb >= wa || fix_a) {
                        let _ = self.rotate_ref(b, a, turn * wb);
                    } else if wa > 0.0 {
                        let _ = self.rotate_ref(a, b, -turn * wa);
                    }
                }
                _ => {}
            }
        }

        // 2. Постоянные взаимосвязи (совпадение, горизонталь, вертикаль, середина, параллельность и др.).
        for rel in relations {
            match rel.kind {
                Relation::Coincident | Relation::Horizontal | Relation::Vertical => {
                    if rel.kind == Relation::Coincident && (!rel.a_mid && !rel.b_mid) {
                        // Совпадение точки и прямой (точка лежит на прямой отрезка).
                        let ga = self.ref_geom(rel.a);
                        let gb = self.ref_geom(rel.b);
                        let point_line = match (ga, gb) {
                            (Some(RefGeom::Point(pt)), Some(RefGeom::Line(l0, l1))) => {
                                Some((rel.a, rel.fixed_a, pt, rel.b, l0, l1, false))
                            }
                            (Some(RefGeom::Line(l0, l1)), Some(RefGeom::Point(pt))) => {
                                Some((rel.b, rel.fixed_b, pt, rel.a, l0, l1, true))
                            }
                            _ => None,
                        };
                        if let Some((pt_ref, pt_fix, pt, seg_ref, l0, l1, _)) = point_line {
                            let d = (l1 - l0).normalize_or_zero();
                            if d.length_squared() > 1e-18 {
                                let n = DVec2::new(-d.y, d.x);
                                let off = (pt - l0).dot(n);
                                max_err = max_err.max(off.abs());
                                if off.abs() > 1e-10 {
                                    let fix_p = self.is_hard_fixed(pt_ref, pt_fix);
                                    let fix_s = self.is_hard_fixed(seg_ref, None);
                                    let drag_p = self.is_user_dragged(pt_ref, pinned);
                                    let drag_s = self.is_user_dragged(seg_ref, pinned);
                                    let (wp, ws) = Self::pair_weights(
                                        fix_p,
                                        fix_s,
                                        drag_p,
                                        drag_s,
                                        allow_move_dragged,
                                    );
                                    let shift = n * off;
                                    if wp + ws > 0.0 {
                                        self.shift_solver_point(pt_ref, false, -shift * wp);
                                        self.shift_solver_segment(seg_ref, shift * ws, shift * ws);
                                    }
                                }
                            }
                            continue;
                        }
                    }
                    let Some(pa) = self.solver_point_pos(rel.a, rel.a_mid, rel.fixed_a) else {
                        continue;
                    };
                    let Some(pb) = self.solver_point_pos(rel.b, rel.b_mid, rel.fixed_b) else {
                        continue;
                    };
                    let diff = match rel.kind {
                        Relation::Coincident => pb - pa,
                        Relation::Horizontal => DVec2::new(0.0, pb.y - pa.y),
                        Relation::Vertical => DVec2::new(pb.x - pa.x, 0.0),
                        _ => unreachable!(),
                    };
                    max_err = max_err.max(diff.length());
                    if diff.length_squared() < 1e-20 {
                        continue;
                    }
                    let fix_a = self.is_hard_fixed(rel.a, rel.fixed_a);
                    let fix_b = self.is_hard_fixed(rel.b, rel.fixed_b);
                    let drag_a = self.is_user_dragged(rel.a, pinned);
                    let drag_b = self.is_user_dragged(rel.b, pinned);
                    let (wa, wb) =
                        Self::pair_weights(fix_a, fix_b, drag_a, drag_b, allow_move_dragged);
                    if wa + wb > 0.0 {
                        self.shift_solver_point(rel.a, rel.a_mid, diff * wa);
                        self.shift_solver_point(rel.b, rel.b_mid, -diff * wb);
                    }
                }
                Relation::Midpoint => {
                    let (pt_ref, pt_mid, pt_fix, seg_ref) =
                        if matches!(self.ref_geom(rel.a), Some(RefGeom::Line(..))) && !rel.a_mid {
                            (rel.b, rel.b_mid, rel.fixed_b, rel.a)
                        } else {
                            (rel.a, rel.a_mid, rel.fixed_a, rel.b)
                        };
                    let Some(pt) = self.solver_point_pos(pt_ref, pt_mid, pt_fix) else {
                        continue;
                    };
                    let Some(RefGeom::Line(la, lb)) = self.ref_geom(seg_ref) else {
                        continue;
                    };
                    let mid = (la + lb) * 0.5;
                    let diff = mid - pt;
                    max_err = max_err.max(diff.length());
                    if diff.length_squared() < 1e-20 {
                        continue;
                    }
                    let fix_pt = self.is_hard_fixed(pt_ref, pt_fix);
                    let fix_seg = self.is_hard_fixed(seg_ref, None);
                    let drag_pt = self.is_user_dragged(pt_ref, pinned);
                    let drag_seg = self.is_user_dragged(seg_ref, pinned);
                    let (w_pt, w_seg) =
                        Self::pair_weights(fix_pt, fix_seg, drag_pt, drag_seg, allow_move_dragged);
                    if w_pt + w_seg > 0.0 {
                        self.shift_solver_point(pt_ref, pt_mid, diff * w_pt);
                        self.shift_solver_segment(seg_ref, -diff * w_seg, -diff * w_seg);
                    }
                }
                Relation::Parallel | Relation::Perpendicular | Relation::Collinear => {
                    let (Some(RefGeom::Line(a0, a1)), Some(RefGeom::Line(b0, b1))) =
                        (self.ref_geom(rel.a), self.ref_geom(rel.b))
                    else {
                        continue;
                    };
                    let (va, vb) = (a1 - a0, b1 - b0);
                    let (la, lb) = (va.length(), vb.length());
                    if la < 1e-9 || lb < 1e-9 {
                        continue;
                    }
                    let (ua, ub) = (va / la, vb / lb);
                    let target_dir = if rel.kind == Relation::Perpendicular {
                        let p = DVec2::new(-ua.y, ua.x);
                        if p.dot(ub) >= 0.0 {
                            p
                        } else {
                            -p
                        }
                    } else if ua.dot(ub) >= 0.0 {
                        ua
                    } else {
                        -ua
                    };
                    let angle = ub.perp_dot(target_dir).atan2(ub.dot(target_dir));
                    max_err = max_err.max(angle.abs() * lb);
                    let fix_a = self.is_hard_fixed(rel.a, None);
                    let fix_b = self.is_hard_fixed(rel.b, None);
                    let drag_a = self.is_user_dragged(rel.a, pinned);
                    let drag_b = self.is_user_dragged(rel.b, pinned);
                    let (wa, wb) =
                        Self::pair_weights(fix_a, fix_b, drag_a, drag_b, allow_move_dragged);
                    if angle.abs() > 1e-9 && wa + wb > 0.0 {
                        if wa > 0.0 {
                            let mid_a = (a0 + a1) * 0.5;
                            let rot = DVec2::from_angle(-angle * wa);
                            let na0 = mid_a + rot.rotate(a0 - mid_a);
                            let na1 = mid_a + rot.rotate(a1 - mid_a);
                            self.shift_solver_segment(rel.a, na0 - a0, na1 - a1);
                        }
                        if wb > 0.0 {
                            let mid_b = (b0 + b1) * 0.5;
                            let rot = DVec2::from_angle(angle * wb);
                            let nb0 = mid_b + rot.rotate(b0 - mid_b);
                            let nb1 = mid_b + rot.rotate(b1 - mid_b);
                            self.shift_solver_segment(rel.b, nb0 - b0, nb1 - b1);
                        }
                    }
                    if rel.kind == Relation::Collinear && wa + wb > 0.0 {
                        if let (Some(RefGeom::Line(a0, a1)), Some(RefGeom::Line(b0, b1))) =
                            (self.ref_geom(rel.a), self.ref_geom(rel.b))
                        {
                            let d = (a1 - a0).normalize_or_zero();
                            let n = DVec2::new(-d.y, d.x);
                            let off = ((b0 + b1) * 0.5 - a0).dot(n);
                            max_err = max_err.max(off.abs());
                            if off.abs() > 1e-10 {
                                let shift = n * off;
                                self.shift_solver_segment(rel.a, shift * wa, shift * wa);
                                self.shift_solver_segment(rel.b, -shift * wb, -shift * wb);
                            }
                        }
                    }
                }
                Relation::Equal => {
                    if let (Some(RefGeom::Line(a0, a1)), Some(RefGeom::Line(b0, b1))) =
                        (self.ref_geom(rel.a), self.ref_geom(rel.b))
                    {
                        let (la, lb) = ((a1 - a0).length(), (b1 - b0).length());
                        let err = la - lb;
                        max_err = max_err.max(err.abs());
                        if err.abs() > 1e-10 && la > 1e-9 && lb > 1e-9 {
                            let fix_a = self.is_hard_fixed(rel.a, None);
                            let fix_b = self.is_hard_fixed(rel.b, None);
                            let drag_a = self.is_user_dragged(rel.a, pinned);
                            let drag_b = self.is_user_dragged(rel.b, pinned);
                            let (wa, wb) = Self::pair_weights(
                                fix_a,
                                fix_b,
                                drag_a,
                                drag_b,
                                allow_move_dragged,
                            );
                            if wa + wb > 0.0 {
                                let target_len = la * wb + lb * wa;
                                let shift_len = |sk: &mut Sketch, r: DimRef, t_len: f64| {
                                    if let DimRef::Segment(s, i) = r {
                                        if let Some(SketchShape::Path { points, .. }) =
                                            sk.shapes.get_mut(s)
                                        {
                                            let n = points.len();
                                            let next = (i + 1) % n;
                                            let (pa, pb) = (points[i].pos(), points[next].pos());
                                            let d = pb - pa;
                                            let len = d.length();
                                            if len > 1e-9 {
                                                let half = (len - t_len) * 0.5;
                                                let u = d / len;
                                                points[i].x += u.x * half;
                                                points[i].y += u.y * half;
                                                points[next].x -= u.x * half;
                                                points[next].y -= u.y * half;
                                            }
                                        }
                                    }
                                };
                                if wa > 0.0 {
                                    shift_len(self, rel.a, target_len);
                                }
                                if wb > 0.0 {
                                    shift_len(self, rel.b, target_len);
                                }
                            }
                        }
                    } else if let (Some((_, ra)), Some((_, rb))) =
                        (self.arc_or_circle(rel.a), self.arc_or_circle(rel.b))
                    {
                        let err = (ra - rb).abs();
                        max_err = max_err.max(err);
                        if err > 1e-10 {
                            let fix_a = self.is_hard_fixed(rel.a, None);
                            let fix_b = self.is_hard_fixed(rel.b, None);
                            let drag_a = self.is_user_dragged(rel.a, pinned);
                            let drag_b = self.is_user_dragged(rel.b, pinned);
                            let (wa, wb) = Self::pair_weights(
                                fix_a,
                                fix_b,
                                drag_a,
                                drag_b,
                                allow_move_dragged,
                            );
                            if wa + wb > 0.0 {
                                let t_r = ra * wb + rb * wa;
                                for (r_ref, w) in [(rel.a, wa), (rel.b, wb)] {
                                    if w <= 0.0 {
                                        continue;
                                    }
                                    match r_ref {
                                        DimRef::Circle(s) => {
                                            if let Some(SketchShape::Circle { r, .. }) =
                                                self.shapes.get_mut(s)
                                            {
                                                *r = t_r;
                                            }
                                        }
                                        DimRef::Segment(s, i) => {
                                            if let Some(SketchShape::Path { points, .. }) =
                                                self.shapes.get_mut(s)
                                            {
                                                let n = points.len();
                                                let next = (i + 1) % n;
                                                let (pa, pb, b_val) = (
                                                    points[i].pos(),
                                                    points[next].pos(),
                                                    points[i].bulge,
                                                );
                                                if let Ok(nb) = bulge_for_radius(pa, pb, b_val, t_r)
                                                {
                                                    points[i].bulge = nb;
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
                Relation::Tangent => {
                    if let Some((v, seg1, seg2)) = self.shared_tangent_pair(rel.a, rel.b) {
                        let t1 = Self::seg_tangent_in(v, seg1.4, seg1.3, seg1.5);
                        let t2 = Self::seg_tangent_out(v, seg2.4, seg2.3, seg2.5);
                        let ang_err = t1.perp_dot(t2).atan2(t1.dot(t2)).abs();
                        if ang_err > 1e-9 {
                            let _ = self.align_tangent_joint(v, seg1, seg2);
                            if let Some((v2, s1n, s2n)) = self.shared_tangent_pair(rel.a, rel.b) {
                                let t1n = Self::seg_tangent_in(v2, s1n.4, s1n.3, s1n.5);
                                let t2n = Self::seg_tangent_out(v2, s2n.4, s2n.3, s2n.5);
                                max_err = max_err.max(t1n.perp_dot(t2n).atan2(t1n.dot(t2n)).abs());
                            } else {
                                max_err = max_err.max(ang_err);
                            }
                        }
                        continue;
                    }
                    // Случай 1: отрезок и окружность/дуга.
                    let line_circle = match (self.ref_geom(rel.a), self.arc_or_circle(rel.b)) {
                        (Some(RefGeom::Line(l0, l1)), Some((c, r))) => {
                            Some((rel.a, l0, l1, rel.b, c, r))
                        }
                        _ => match (self.arc_or_circle(rel.a), self.ref_geom(rel.b)) {
                            (Some((c, r)), Some(RefGeom::Line(l0, l1))) => {
                                Some((rel.b, l0, l1, rel.a, c, r))
                            }
                            _ => None,
                        },
                    };
                    if let Some((line_ref, l0, l1, circ_ref, c, r)) = line_circle {
                        let d = (l1 - l0).normalize_or_zero();
                        if d.length_squared() > 1e-18 {
                            let n = DVec2::new(-d.y, d.x);
                            let signed = (c - l0).dot(n);
                            let want = signed.signum_or(1.0) * r;
                            let err = want - signed;
                            max_err = max_err.max(err.abs());
                            if err.abs() > 1e-10 {
                                let fix_c = self.is_hard_fixed(circ_ref, None);
                                let fix_l = self.is_hard_fixed(line_ref, None);
                                let drag_c = self.is_user_dragged(circ_ref, pinned);
                                let drag_l = self.is_user_dragged(line_ref, pinned);
                                let (wc, wl) = Self::pair_weights(
                                    fix_c,
                                    fix_l,
                                    drag_c,
                                    drag_l,
                                    allow_move_dragged,
                                );
                                let shift = n * err;
                                if wc + wl > 0.0 {
                                    self.shift_solver_point(circ_ref, false, shift * wc);
                                    self.shift_solver_segment(line_ref, -shift * wl, -shift * wl);
                                }
                            }
                        }
                    } else if let (Some((c1, r1)), Some((c2, r2))) =
                        (self.arc_or_circle(rel.a), self.arc_or_circle(rel.b))
                    {
                        // Случай 2: две окружности/дуги.
                        let d_vec = c2 - c1;
                        let dist = d_vec.length();
                        let u = if dist > 1e-9 { d_vec / dist } else { DVec2::X };
                        let target = if dist < r1.max(r2) {
                            (r1 - r2).abs()
                        } else {
                            r1 + r2
                        };
                        let err = target - dist;
                        max_err = max_err.max(err.abs());
                        if err.abs() > 1e-10 {
                            let fix_a = self.is_hard_fixed(rel.a, None);
                            let fix_b = self.is_hard_fixed(rel.b, None);
                            let drag_a = self.is_user_dragged(rel.a, pinned);
                            let drag_b = self.is_user_dragged(rel.b, pinned);
                            let (wa, wb) = Self::pair_weights(
                                fix_a,
                                fix_b,
                                drag_a,
                                drag_b,
                                allow_move_dragged,
                            );
                            let shift = u * err;
                            if wa + wb > 0.0 {
                                self.shift_solver_point(rel.a, false, -shift * wa);
                                self.shift_solver_point(rel.b, false, shift * wb);
                            }
                        }
                    }
                }
            }
        }

        max_err
    }

    fn relation_error(&self, rel: &StoredRelation) -> f64 {
        match rel.kind {
            Relation::Coincident => {
                if !rel.a_mid && !rel.b_mid {
                    if let (Some(RefGeom::Point(pt)), Some(RefGeom::Line(l0, l1)))
                    | (Some(RefGeom::Line(l0, l1)), Some(RefGeom::Point(pt))) =
                        (self.ref_geom(rel.a), self.ref_geom(rel.b))
                    {
                        let d = (l1 - l0).normalize_or_zero();
                        let n = DVec2::new(-d.y, d.x);
                        return (pt - l0).dot(n).abs();
                    }
                }
                match (
                    self.solver_point_pos(rel.a, rel.a_mid, rel.fixed_a),
                    self.solver_point_pos(rel.b, rel.b_mid, rel.fixed_b),
                ) {
                    (Some(a), Some(b)) => (b - a).length(),
                    _ => 0.0,
                }
            }
            Relation::Horizontal => match (
                self.solver_point_pos(rel.a, rel.a_mid, rel.fixed_a),
                self.solver_point_pos(rel.b, rel.b_mid, rel.fixed_b),
            ) {
                (Some(a), Some(b)) => (b.y - a.y).abs(),
                _ => 0.0,
            },
            Relation::Vertical => match (
                self.solver_point_pos(rel.a, rel.a_mid, rel.fixed_a),
                self.solver_point_pos(rel.b, rel.b_mid, rel.fixed_b),
            ) {
                (Some(a), Some(b)) => (b.x - a.x).abs(),
                _ => 0.0,
            },
            Relation::Midpoint => {
                let (pt_ref, pt_mid, pt_fix, seg_ref) =
                    if matches!(self.ref_geom(rel.a), Some(RefGeom::Line(..))) && !rel.a_mid {
                        (rel.b, rel.b_mid, rel.fixed_b, rel.a)
                    } else {
                        (rel.a, rel.a_mid, rel.fixed_a, rel.b)
                    };
                match (
                    self.solver_point_pos(pt_ref, pt_mid, pt_fix),
                    self.ref_geom(seg_ref),
                ) {
                    (Some(pt), Some(RefGeom::Line(la, lb))) => ((la + lb) * 0.5 - pt).length(),
                    _ => 0.0,
                }
            }
            Relation::Parallel | Relation::Perpendicular | Relation::Collinear => {
                if let (Some(RefGeom::Line(a0, a1)), Some(RefGeom::Line(b0, b1))) =
                    (self.ref_geom(rel.a), self.ref_geom(rel.b))
                {
                    let (va, vb) = (a1 - a0, b1 - b0);
                    let (la, lb) = (va.length(), vb.length());
                    if la < 1e-9 || lb < 1e-9 {
                        return 0.0;
                    }
                    let (ua, ub) = (va / la, vb / lb);
                    let dot = ua.dot(ub).abs().clamp(0.0, 1.0);
                    let ang = if rel.kind == Relation::Perpendicular {
                        (dot.acos() - std::f64::consts::FRAC_PI_2).abs()
                    } else {
                        dot.acos()
                    };
                    let mut err = ang * lb;
                    if rel.kind == Relation::Collinear {
                        let n = DVec2::new(-ua.y, ua.x);
                        err = err.max(((b0 + b1) * 0.5 - a0).dot(n).abs());
                    }
                    err
                } else {
                    0.0
                }
            }
            Relation::Equal => {
                if let (Some(RefGeom::Line(a0, a1)), Some(RefGeom::Line(b0, b1))) =
                    (self.ref_geom(rel.a), self.ref_geom(rel.b))
                {
                    ((a1 - a0).length() - (b1 - b0).length()).abs()
                } else if let (Some((_, ra)), Some((_, rb))) =
                    (self.arc_or_circle(rel.a), self.arc_or_circle(rel.b))
                {
                    (ra - rb).abs()
                } else {
                    0.0
                }
            }
            Relation::Tangent => {
                if let Some((v, seg1, seg2)) = self.shared_tangent_pair(rel.a, rel.b) {
                    let t1 = Self::seg_tangent_in(v, seg1.4, seg1.3, seg1.5);
                    let t2 = Self::seg_tangent_out(v, seg2.4, seg2.3, seg2.5);
                    t1.perp_dot(t2).atan2(t1.dot(t2)).abs()
                } else if let Some((l0, l1, c, r)) =
                    match (self.ref_geom(rel.a), self.arc_or_circle(rel.b)) {
                        (Some(RefGeom::Line(l0, l1)), Some((c, r))) => Some((l0, l1, c, r)),
                        _ => match (self.arc_or_circle(rel.a), self.ref_geom(rel.b)) {
                            (Some((c, r)), Some(RefGeom::Line(l0, l1))) => Some((l0, l1, c, r)),
                            _ => None,
                        },
                    }
                {
                    let d = (l1 - l0).normalize_or_zero();
                    let n = DVec2::new(-d.y, d.x);
                    ((c - l0).dot(n).abs() - r).abs()
                } else if let (Some((c1, r1)), Some((c2, r2))) =
                    (self.arc_or_circle(rel.a), self.arc_or_circle(rel.b))
                {
                    let dist = (c2 - c1).length();
                    let ext = (dist - (r1 + r2)).abs();
                    let int = (dist - (r1 - r2).abs()).abs();
                    ext.min(int)
                } else {
                    0.0
                }
            }
        }
    }

    /// Итеративно подгоняет геометрию под все сохранённые взаимосвязи `relations`, замочки `locks`
    /// и поставленные размеры `dim_targets`. Точки из `pinned` (например, перетаскиваемая мышью вершина)
    /// на первой фазе ведут свободные элементы за собой, а на второй уступают жёстким ограничениям и замкам.
    /// Обновляет `conflict_dims` и `conflict_rels` при обнаружении противоречий.
    pub fn solve_relations(&mut self, pinned: &[(usize, usize)]) {
        self.conflict_dims.clear();
        self.conflict_rels.clear();
        if self.relations.is_empty() && self.dim_targets.is_empty() && self.locks.is_empty() {
            return;
        }
        let relations = self.relations.clone();
        let dim_goals = self.dim_targets.clone();
        let mut converged = false;
        for _ in 0..20 {
            if self.solve_step(&relations, &dim_goals, pinned, false) < 1e-7 {
                converged = true;
                break;
            }
        }
        if !converged {
            for _ in 0..24 {
                if self.solve_step(&relations, &dim_goals, pinned, true) < 1e-7 {
                    break;
                }
            }
        }
        for (i, dim) in self.dims.iter().enumerate() {
            if self.is_driven(dim) {
                continue;
            }
            if let (Some(target), Some(cur)) = (self.dim_target(dim), self.dim_value(dim)) {
                let tol = if matches!(dim, Dim::Angle(..)) {
                    0.5
                } else {
                    0.05
                };
                if (cur - target).abs() > tol {
                    self.conflict_dims.push(i);
                }
            }
        }
        for (ri, rel) in self.relations.iter().enumerate() {
            if self.relation_error(rel) > 0.05 {
                self.conflict_rels.push(ri);
            }
        }
    }

    /// Все элементы эскиза (точки, сегменты, окружности), участвующие в текущих конфликтах.
    pub fn conflict_refs(&self) -> Vec<DimRef> {
        let mut refs = Vec::new();
        let push_ref = |refs: &mut Vec<DimRef>, r: DimRef| {
            if !refs.contains(&r) {
                refs.push(r);
            }
        };
        let push_pair = |refs: &mut Vec<DimRef>, a: DimRef, b: DimRef| {
            push_ref(refs, a);
            push_ref(refs, b);
            // Если конфликтуют два конца одного сегмента — подсвечиваем и сам сегмент.
            if let (DimRef::Point(sa, ia), DimRef::Point(sb, ib)) = (a, b) {
                if sa == sb {
                    if let Some(sh) = self.shapes.get(sa) {
                        let n = sh.points().len();
                        if n >= 2 && (ia + 1) % n == ib {
                            if sh.segment(ia).is_some() {
                                push_ref(refs, DimRef::Segment(sa, ia));
                            }
                        } else if n >= 2 && (ib + 1) % n == ia && sh.segment(ib).is_some() {
                            push_ref(refs, DimRef::Segment(sa, ib));
                        }
                    }
                }
            }
        };
        for &di in &self.conflict_dims {
            if let Some(dim) = self.dims.get(di) {
                match *dim {
                    Dim::Size(r) => push_ref(&mut refs, r),
                    Dim::Distance(a, b, _) | Dim::Angle(a, b) => push_pair(&mut refs, a, b),
                }
            }
        }
        for &ri in &self.conflict_rels {
            if let Some(rel) = self.relations.get(ri) {
                push_pair(&mut refs, rel.a, rel.b);
            }
        }
        refs
    }
}
