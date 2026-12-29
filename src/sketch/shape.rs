//! Базовая 2D-геометрия эскиза: плоскость, точки, отрезки, дуги и замкнутые фигуры.

use glam::{DVec2, DVec3};
use opencascade::primitives::{Edge, Wire};
use serde::{Deserialize, Serialize};

pub const MIN_SIZE: f64 = 0.01;

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_vec(v: &[f64; 2]) -> bool {
    v[0] == 0.0 && v[1] == 0.0
}

/// Плоскость эскиза: начало и два единичных ортогональных вектора.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plane {
    pub origin: DVec3,
    pub x: DVec3,
    pub y: DVec3,
}

impl Plane {
    pub const TOP: Plane = Plane {
        origin: DVec3::ZERO,
        x: DVec3::X,
        y: DVec3::Y,
    };
    pub const FRONT: Plane = Plane {
        origin: DVec3::ZERO,
        x: DVec3::X,
        y: DVec3::Z,
    };
    pub const RIGHT: Plane = Plane {
        origin: DVec3::ZERO,
        x: DVec3::Y,
        y: DVec3::Z,
    };

    pub fn normal(&self) -> DVec3 {
        self.x.cross(self.y)
    }

    pub fn from_normal(origin: DVec3, normal: DVec3) -> Plane {
        let n = normal.normalize();
        let x = if n.z.abs() > 0.999 {
            DVec3::X
        } else {
            DVec3::Z.cross(n).normalize()
        };
        let y = n.cross(x).normalize();
        Plane { origin, x, y }
    }

    pub fn to_world(&self, p: DVec2) -> DVec3 {
        self.origin + self.x * p.x + self.y * p.y
    }

    pub fn to_local(&self, p: DVec3) -> DVec2 {
        let d = p - self.origin;
        DVec2::new(d.dot(self.x), d.dot(self.y))
    }

    pub fn shifted(&self, along_normal: f64) -> Plane {
        Plane {
            origin: self.origin + self.normal() * along_normal,
            ..*self
        }
    }
}

/// Точка контура. `bulge` описывает дуговой сегмент от этой точки к следующей:
/// 0 — отрезок, иначе дуга (тангенс четверти её угла; «+» — против часовой стрелки).
/// Векторы `in_vec` и `out_vec` (относительно `pos`) задают кубическую кривую Безье;
/// `smooth_vec` держит входящий и исходящий векторы коллинеарными (иначе — под углом).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct PathPoint {
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub id: u64,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub bulge: f64,
    /// Сегмент от этой точки — линия построения (штриховая): в тело не входит.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
    #[serde(default, skip_serializing_if = "is_zero_vec")]
    pub in_vec: [f64; 2],
    #[serde(default, skip_serializing_if = "is_zero_vec")]
    pub out_vec: [f64; 2],
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub smooth_vec: bool,
}

impl PartialEq for PathPoint {
    fn eq(&self, other: &Self) -> bool {
        self.x == other.x
            && self.y == other.y
            && self.bulge == other.bulge
            && self.construction == other.construction
            && self.in_vec == other.in_vec
            && self.out_vec == other.out_vec
            && self.smooth_vec == other.smooth_vec
    }
}

impl PathPoint {
    pub fn new(p: DVec2) -> Self {
        Self {
            id: 0,
            x: p.x,
            y: p.y,
            ..Default::default()
        }
    }

    pub fn pos(&self) -> DVec2 {
        DVec2::new(self.x, self.y)
    }

    pub fn in_handle(&self) -> DVec2 {
        DVec2::from(self.in_vec)
    }

    pub fn out_handle(&self) -> DVec2 {
        DVec2::from(self.out_vec)
    }

    pub fn has_handles(&self) -> bool {
        !is_zero_vec(&self.in_vec) || !is_zero_vec(&self.out_vec)
    }
}

/// Параметр дуги из `a` в `b`, проходящей через точку `p`.
pub fn bulge_through(a: DVec2, b: DVec2, p: DVec2) -> f64 {
    let chord = (b - a).length();
    let cross = (b - a).perp_dot(p - a);
    if chord < 1e-9 || cross.abs() < 1e-6 * chord {
        return 0.0;
    }
    let (u, v) = (a - p, b - p);
    let inscribed = u.perp_dot(v).abs().atan2(u.dot(v));
    let bulge = (1.0 / (inscribed / 2.0).tan()).min(50.0);
    if cross < 0.0 {
        bulge
    } else {
        -bulge
    }
}

/// Средняя точка дуги.
pub fn arc_mid(a: DVec2, b: DVec2, bulge: f64) -> DVec2 {
    let d = b - a;
    (a + b) * 0.5 + DVec2::new(d.y, -d.x) * (bulge * 0.5)
}

/// Центр дуги.
pub fn arc_center(a: DVec2, b: DVec2, bulge: f64) -> DVec2 {
    let n = DVec2::new(b.y - a.y, a.x - b.x) / (b - a).length();
    arc_mid(a, b, bulge) - n * arc_radius(a, b, bulge) * bulge.signum()
}

pub fn arc_radius(a: DVec2, b: DVec2, bulge: f64) -> f64 {
    (b - a).length() * (1.0 + bulge * bulge) / (4.0 * bulge.abs())
}

/// Добавляет в `out` точки сегмента `a → b` (без `a`, включая `b`).
pub fn segment_points(a: DVec2, b: DVec2, bulge: f64, out: &mut Vec<DVec2>) {
    let chord = (b - a).length();
    if bulge.abs() < 1e-9 || chord < 1e-9 {
        out.push(b);
        return;
    }
    let r = arc_radius(a, b, bulge);
    let n = DVec2::new(b.y - a.y, a.x - b.x) / chord;
    let center = arc_mid(a, b, bulge) - n * r * bulge.signum();
    let start = (a.y - center.y).atan2(a.x - center.x);
    let sweep = 4.0 * bulge.atan();
    let steps = ((sweep.abs() / (std::f64::consts::TAU / 72.0)).ceil() as usize).max(2);
    for i in 1..steps {
        let ang = start + sweep * i as f64 / steps as f64;
        out.push(center + DVec2::new(ang.cos(), ang.sin()) * r);
    }
    out.push(b);
}

/// Является ли сегмент `a → b` кубической кривой Безье (задана хотя бы одна ручка кривизны).
pub fn is_bezier_seg(a: &PathPoint, b: &PathPoint) -> bool {
    a.out_handle().length_squared() > 1e-18 || b.in_handle().length_squared() > 1e-18
}

/// Точка на кубической кривой Безье `(p0, p1, p2, p3)` при параметре `t ∈ [0, 1]`.
pub fn cubic_eval(p0: DVec2, p1: DVec2, p2: DVec2, p3: DVec2, t: f64) -> DVec2 {
    let mt = 1.0 - t;
    p0 * (mt * mt * mt) + p1 * (3.0 * mt * mt * t) + p2 * (3.0 * mt * t * t) + p3 * (t * t * t)
}

/// Добавляет в `out` точки кубической кривой Безье `p0 → p3` (без `p0`, включая `p3`).
pub fn cubic_points(
    p0: DVec2,
    p1: DVec2,
    p2: DVec2,
    p3: DVec2,
    steps: usize,
    out: &mut Vec<DVec2>,
) {
    let steps = steps.max(4);
    for i in 1..steps {
        out.push(cubic_eval(p0, p1, p2, p3, i as f64 / steps as f64));
    }
    out.push(p3);
}

pub(crate) fn point_in_polygon(poly: &[DVec2], p: DVec2) -> bool {
    let mut inside = false;
    for w in poly.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            inside = !inside;
        }
    }
    inside
}

pub(crate) fn segment_distance(a: DVec2, b: DVec2, p: DVec2) -> f64 {
    let d = b - a;
    let len2 = d.length_squared();
    let t = if len2 < 1e-18 {
        0.0
    } else {
        ((p - a).dot(d) / len2).clamp(0.0, 1.0)
    };
    (a + d * t - p).length()
}

pub(crate) fn segments_cross(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> bool {
    let side = |p: DVec2, q: DVec2, r: DVec2| (q - p).perp_dot(r - p);
    let (d1, d2, d3, d4) = (side(c, d, a), side(c, d, b), side(a, b, c), side(a, b, d));
    let eps = 1e-9;
    ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
        && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SketchShape {
    /// `x`, `y` — левый нижний угол.
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
    },
    /// Контур из отрезков и дуг.
    Path {
        points: Vec<PathPoint>,
        closed: bool,
    },
}

impl SketchShape {
    /// Строит дугу окружности (или полную окружность при охвате 360°) по центру, радиусу и углам начала/конца (градусы).
    pub fn arc_from_center(
        center: DVec2,
        radius: f64,
        start_deg: f64,
        end_deg: f64,
        ccw: bool,
    ) -> Result<Self, String> {
        if !radius.is_finite() || radius < MIN_SIZE {
            return Err("радиус дуги должен быть больше нуля".into());
        }
        if !start_deg.is_finite() || !end_deg.is_finite() {
            return Err("углы должны быть конечными числами".into());
        }
        let s0 = start_deg.to_radians();
        let s1 = end_deg.to_radians();
        let sweep = if ccw {
            let d = (s1 - s0).rem_euclid(std::f64::consts::TAU);
            if d < 1e-6 {
                std::f64::consts::TAU
            } else {
                d
            }
        } else {
            let d = (s0 - s1).rem_euclid(std::f64::consts::TAU);
            -if d < 1e-6 { std::f64::consts::TAU } else { d }
        };
        if (sweep.abs() - std::f64::consts::TAU).abs() < 1e-4 {
            return Ok(Self::Circle {
                cx: center.x,
                cy: center.y,
                r: radius,
            });
        }
        let a = center + DVec2::new(s0.cos(), s0.sin()) * radius;
        let b = center + DVec2::new((s0 + sweep).cos(), (s0 + sweep).sin()) * radius;
        let bulge = (sweep / 4.0).tan();
        Ok(Self::Path {
            points: vec![
                PathPoint {
                    id: 0,
                    x: a.x,
                    y: a.y,
                    bulge,
                    ..Default::default()
                },
                PathPoint::new(b),
            ],
            closed: false,
        })
    }

    pub fn is_closed(&self) -> bool {
        match self {
            SketchShape::Path { closed, .. } => *closed,
            _ => true,
        }
    }

    /// Характерные точки: вершины контура, углы прямоугольника (с левого нижнего, против часовой), центр окружности.
    pub fn points(&self) -> Vec<DVec2> {
        match self {
            SketchShape::Rect { x, y, w, h } => {
                [(*x, *y), (x + w, *y), (x + w, y + h), (*x, y + h)]
                    .map(|(px, py)| DVec2::new(px, py))
                    .to_vec()
            }
            SketchShape::Circle { cx, cy, .. } => vec![DVec2::new(*cx, *cy)],
            SketchShape::Path { points, .. } => points.iter().map(PathPoint::pos).collect(),
        }
    }

    /// Добавляет в `out` точки сегмента `i` (отрезка, дуги или кривой Безье).
    pub fn segment_outline(&self, i: usize, out: &mut Vec<DVec2>) -> bool {
        match self {
            SketchShape::Path { points, closed } => {
                let n = points.len();
                let count = if *closed { n } else { n.saturating_sub(1) };
                if i >= count {
                    return false;
                }
                let a = &points[i];
                let b = &points[(i + 1) % n];
                if is_bezier_seg(a, b) {
                    cubic_points(
                        a.pos(),
                        a.pos() + a.out_handle(),
                        b.pos() + b.in_handle(),
                        b.pos(),
                        24,
                        out,
                    );
                } else {
                    segment_points(a.pos(), b.pos(), a.bulge, out);
                }
                true
            }
            _ => {
                let Some((a, b, bulge)) = self.segment(i) else {
                    return false;
                };
                segment_points(a, b, bulge, out);
                true
            }
        }
    }

    /// Сегмент `i` (от точки `i` к следующей): начало, конец, выпуклость дуги.
    pub fn segment(&self, i: usize) -> Option<(DVec2, DVec2, f64)> {
        match self {
            SketchShape::Rect { .. } => {
                let c = self.points();
                (i < 4).then(|| (c[i], c[(i + 1) % 4], 0.0))
            }
            SketchShape::Circle { .. } => None,
            SketchShape::Path { points, closed } => {
                let n = points.len();
                let count = if *closed { n } else { n.saturating_sub(1) };
                (i < count).then(|| (points[i].pos(), points[(i + 1) % n].pos(), points[i].bulge))
            }
        }
    }

    /// Растягивает фигуру от неподвижной точки `anchor`: по X в `sx` раз, по Y в `sy` раз (знак — отражение).
    pub fn stretch(&mut self, anchor: DVec2, sx: f64, sy: f64) {
        let map = |p: DVec2| anchor + (p - anchor) * DVec2::new(sx, sy);
        match self {
            SketchShape::Rect { x, y, w, h } => {
                let (a, b) = (map(DVec2::new(*x, *y)), map(DVec2::new(*x + *w, *y + *h)));
                *x = a.x.min(b.x);
                *y = a.y.min(b.y);
                *w = (b.x - a.x).abs();
                *h = (b.y - a.y).abs();
            }
            SketchShape::Circle { cx, cy, r } => {
                let c = map(DVec2::new(*cx, *cy));
                (*cx, *cy) = (c.x, c.y);
                *r *= (sx.abs() + sy.abs()) / 2.0;
            }
            SketchShape::Path { points, .. } => {
                for p in points.iter_mut() {
                    let q = map(p.pos());
                    (p.x, p.y) = (q.x, q.y);
                    p.in_vec = [p.in_vec[0] * sx, p.in_vec[1] * sy];
                    p.out_vec = [p.out_vec[0] * sx, p.out_vec[1] * sy];
                    // Отражение по одной оси разворачивает и дугу.
                    if sx * sy < 0.0 {
                        p.bulge = -p.bulge;
                    }
                }
            }
        }
    }

    /// Сегмент `i` — линия построения.
    pub fn segment_construction(&self, i: usize) -> bool {
        matches!(self, SketchShape::Path { points, .. } if points.get(i).is_some_and(|p| p.construction))
    }

    /// Вся фигура состоит из линий построения: в тело она не входит.
    pub fn is_construction(&self) -> bool {
        let mut i = 0;
        while self.segment(i).is_some() {
            if !self.segment_construction(i) {
                return false;
            }
            i += 1;
        }
        i > 0
    }

    /// Превращает прямоугольник в обычный контур из четырёх отрезков (для поворота, скругления углов).
    pub fn make_path(&mut self) {
        if matches!(self, SketchShape::Rect { .. }) {
            let points = self.points().into_iter().map(PathPoint::new).collect();
            *self = SketchShape::Path {
                points,
                closed: true,
            };
        }
    }

    /// Центр габаритного прямоугольника фигуры.
    pub fn center(&self) -> DVec2 {
        let outline = self.outline();
        let lo = outline
            .iter()
            .fold(DVec2::splat(f64::INFINITY), |a, b| a.min(*b));
        let hi = outline
            .iter()
            .fold(DVec2::splat(f64::NEG_INFINITY), |a, b| a.max(*b));
        if outline.is_empty() {
            DVec2::ZERO
        } else {
            (lo + hi) * 0.5
        }
    }

    /// Поворот вокруг точки `pivot` на `angle` радиан (против часовой стрелки).
    pub fn rotate(&mut self, pivot: DVec2, angle: f64) {
        let rot = DVec2::from_angle(angle);
        let turn = |p: DVec2| pivot + rot.rotate(p - pivot);
        self.make_path();
        match self {
            SketchShape::Circle { cx, cy, .. } => {
                let c = turn(DVec2::new(*cx, *cy));
                (*cx, *cy) = (c.x, c.y);
            }
            SketchShape::Path { points, .. } => {
                for p in points {
                    let q = turn(p.pos());
                    (p.x, p.y) = (q.x, q.y);
                    let iv = rot.rotate(p.in_handle());
                    let ov = rot.rotate(p.out_handle());
                    p.in_vec = [iv.x, iv.y];
                    p.out_vec = [ov.x, ov.y];
                }
            }
            SketchShape::Rect { .. } => {}
        }
    }

    /// Масштабирование относительно точки `pivot`.
    pub fn scale(&mut self, pivot: DVec2, factor: f64) -> Result<(), String> {
        if factor < 1e-3 {
            return Err("масштаб должен быть больше нуля".into());
        }
        let map = |p: DVec2| pivot + (p - pivot) * factor;
        match self {
            SketchShape::Rect { x, y, w, h } => {
                let c = map(DVec2::new(*x, *y));
                (*x, *y, *w, *h) = (c.x, c.y, *w * factor, *h * factor);
            }
            SketchShape::Circle { cx, cy, r } => {
                let c = map(DVec2::new(*cx, *cy));
                (*cx, *cy, *r) = (c.x, c.y, *r * factor);
            }
            SketchShape::Path { points, .. } => {
                for p in points {
                    let q = map(p.pos());
                    (p.x, p.y) = (q.x, q.y);
                    p.in_vec = [p.in_vec[0] * factor, p.in_vec[1] * factor];
                    p.out_vec = [p.out_vec[0] * factor, p.out_vec[1] * factor];
                }
            }
        }
        Ok(())
    }

    /// Отражение относительно прямой через `origin` с направлением `dir`.
    pub fn mirror(&mut self, origin: DVec2, dir: DVec2) {
        let dir = dir.normalize();
        let flip = |p: DVec2| origin + dir * (2.0 * (p - origin).dot(dir)) - (p - origin);
        match self {
            SketchShape::Rect { x, y, w, h } if dir.x.abs() < 1e-12 || dir.y.abs() < 1e-12 => {
                let (a, b) = (flip(DVec2::new(*x, *y)), flip(DVec2::new(*x + *w, *y + *h)));
                (*x, *y) = (a.x.min(b.x), a.y.min(b.y));
            }
            SketchShape::Circle { cx, cy, .. } => {
                let c = flip(DVec2::new(*cx, *cy));
                (*cx, *cy) = (c.x, c.y);
            }
            _ => {
                self.make_path();
                if let SketchShape::Path { points, .. } = self {
                    let flip_vec = |v: DVec2| dir * (2.0 * v.dot(dir)) - v;
                    for p in points {
                        let q = flip(p.pos());
                        let iv = flip_vec(p.in_handle());
                        let ov = flip_vec(p.out_handle());
                        // Отражение меняет направление обхода дуг.
                        (p.x, p.y, p.bulge) = (q.x, q.y, -p.bulge);
                        p.in_vec = [iv.x, iv.y];
                        p.out_vec = [ov.x, ov.y];
                    }
                }
            }
        }
    }

    /// Контур, отстоящий от этого на `distance` (плюс — наружу, минус — внутрь).
    pub fn offset(&self, distance: f64) -> Result<SketchShape, String> {
        const SMALL: &str = "смещение внутрь больше самой фигуры";
        match self {
            SketchShape::Rect { x, y, w, h } => {
                let (w, h) = (w + 2.0 * distance, h + 2.0 * distance);
                if w < MIN_SIZE || h < MIN_SIZE {
                    return Err(SMALL.into());
                }
                Ok(SketchShape::Rect {
                    x: x - distance,
                    y: y - distance,
                    w,
                    h,
                })
            }
            SketchShape::Circle { cx, cy, r } => {
                if r + distance < MIN_SIZE {
                    return Err(SMALL.into());
                }
                Ok(SketchShape::Circle {
                    cx: *cx,
                    cy: *cy,
                    r: r + distance,
                })
            }
            SketchShape::Path { points, closed } => {
                let n = points.len();
                if !closed || n < 2 {
                    return Err("смещать можно только замкнутый контур".into());
                }
                let outline = self.outline();
                let area: f64 = outline.windows(2).map(|w| w[0].perp_dot(w[1])).sum();
                // Наружу — вправо по ходу обхода, если контур идёт против часовой стрелки.
                let d = if area >= 0.0 { distance } else { -distance };
                // Смещённые концы каждого сегмента.
                let mut ends = Vec::with_capacity(n);
                for i in 0..n {
                    let (a, b, bulge) =
                        (points[i].pos(), points[(i + 1) % n].pos(), points[i].bulge);
                    let chord = b - a;
                    if chord.length() < 1e-9 {
                        return Err("в контуре есть совпадающие точки".into());
                    }
                    if bulge == 0.0 {
                        let normal = DVec2::new(chord.y, -chord.x) / chord.length();
                        ends.push((a + normal * d, b + normal * d));
                    } else {
                        let center = arc_center(a, b, bulge);
                        let radius = arc_radius(a, b, bulge);
                        let grown = radius + d * bulge.signum();
                        if grown < MIN_SIZE {
                            return Err("дуга контура при таком смещении исчезает".into());
                        }
                        ends.push((
                            center + (a - center) * (grown / radius),
                            center + (b - center) * (grown / radius),
                        ));
                    }
                }
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    let prev = (i + n - 1) % n;
                    let (end, start) = (ends[prev].1, ends[i].0);
                    let pos = if (end - start).length() < 1e-6 {
                        start // сегменты стыкуются по касательной
                    } else if points[prev].bulge == 0.0 && points[i].bulge == 0.0 {
                        let (u, v) = (ends[prev].1 - ends[prev].0, ends[i].1 - ends[i].0);
                        let cross = u.perp_dot(v);
                        if cross.abs() < 1e-9 {
                            start
                        } else {
                            ends[prev].0 + u * ((ends[i].0 - ends[prev].0).perp_dot(v) / cross)
                        }
                    } else {
                        return Err("углы между дугой и соседним сегментом пока не смещаются — скруглите их".into());
                    };
                    out.push(PathPoint {
                        id: 0,
                        x: pos.x,
                        y: pos.y,
                        bulge: points[i].bulge,
                        construction: points[i].construction,
                        ..Default::default()
                    });
                }
                // Сегмент, развернувшийся в обратную сторону, — признак того, что контур схлопнулся.
                let flipped = (0..n).any(|i| {
                    let was = points[(i + 1) % n].pos() - points[i].pos();
                    (out[(i + 1) % n].pos() - out[i].pos()).dot(was) <= 1e-9
                });
                let shape = SketchShape::Path {
                    points: out,
                    closed: true,
                };
                if flipped || shape.self_intersects() {
                    return Err(SMALL.into());
                }
                Ok(shape)
            }
        }
    }

    /// Скругляет (`chamfer == false`) или срезает фаской угол контура в точке `vertex`;
    /// без точки — все углы, где это возможно. Возвращает число обработанных углов.
    pub fn round_corners(
        &mut self,
        vertex: Option<usize>,
        size: f64,
        chamfer: bool,
    ) -> Result<usize, String> {
        if size < MIN_SIZE {
            return Err("размер должен быть больше нуля".into());
        }
        if matches!(self, SketchShape::Circle { .. }) {
            return Err("у окружности нет углов".into());
        }
        self.make_path();
        let SketchShape::Path { points, closed } = self else {
            unreachable!()
        };
        let closed = *closed;
        let corner = |points: &mut Vec<PathPoint>, i: usize| -> Result<(), String> {
            let n = points.len();
            if n < 3 || (!closed && (i == 0 || i + 1 >= n)) {
                return Err("в этой точке нет угла".into());
            }
            let (prev, next) = ((i + n - 1) % n, (i + 1) % n);
            if points[prev].bulge != 0.0 || points[i].bulge != 0.0 {
                return Err("угол должен быть между двумя отрезками".into());
            }
            let v = points[i].pos();
            let (to_prev, to_next) = (points[prev].pos() - v, points[next].pos() - v);
            let (len1, len2) = (to_prev.length(), to_next.length());
            if len1 < 1e-9 || len2 < 1e-9 {
                return Err("в контуре есть совпадающие точки".into());
            }
            let (u1, u2) = (to_prev / len1, to_next / len2);
            let angle = u1.dot(u2).clamp(-1.0, 1.0).acos();
            if angle < 1e-3 || angle > std::f64::consts::PI - 1e-3 {
                return Err("в этой точке нет угла".into());
            }
            // Отступ от вершины вдоль каждой стороны.
            let cut = if chamfer {
                size
            } else {
                size / (angle / 2.0).tan()
            };
            if cut > len1 - MIN_SIZE || cut > len2 - MIN_SIZE {
                return Err("размер не помещается на сторонах угла".into());
            }
            let (p1, p2) = (v + u1 * cut, v + u2 * cut);
            let bulge = if chamfer {
                0.0
            } else {
                // Дуга поворачивает в ту же сторону, что и контур в этом углу.
                ((std::f64::consts::PI - angle) / 4.0)
                    .tan()
                    .copysign((-u1).perp_dot(u2))
            };
            points[i] = PathPoint {
                id: 0,
                x: p1.x,
                y: p1.y,
                bulge,
                construction: points[i].construction,
                ..Default::default()
            };
            points.insert(i + 1, PathPoint::new(p2));
            Ok(())
        };
        match vertex {
            Some(i) if i < points.len() => corner(points, i).map(|()| 1),
            Some(_) => Err("точка контура не найдена".into()),
            None => {
                let done = (0..points.len())
                    .rev()
                    .filter(|&i| corner(points, i).is_ok())
                    .count();
                if done == 0 {
                    return Err("подходящих углов нет или размер слишком велик".into());
                }
                Ok(done)
            }
        }
    }

    /// Ломаная, приближающая фигуру (у замкнутых первая точка повторяется в конце).
    pub fn outline(&self) -> Vec<DVec2> {
        match self {
            SketchShape::Rect { x, y, w, h } => {
                [(*x, *y), (x + w, *y), (x + w, y + h), (*x, y + h), (*x, *y)]
                    .map(|(px, py)| DVec2::new(px, py))
                    .to_vec()
            }
            SketchShape::Circle { cx, cy, r } => (0..=72)
                .map(|i| {
                    let a = i as f64 / 72.0 * std::f64::consts::TAU;
                    DVec2::new(cx + r * a.cos(), cy + r * a.sin())
                })
                .collect(),
            SketchShape::Path { points, closed } => {
                let mut out = Vec::new();
                let Some(first) = points.first() else {
                    return out;
                };
                out.push(first.pos());
                let count = if *closed {
                    points.len()
                } else {
                    points.len() - 1
                };
                for i in 0..count {
                    let a = &points[i];
                    let b = &points[(i + 1) % points.len()];
                    if is_bezier_seg(a, b) {
                        cubic_points(
                            a.pos(),
                            a.pos() + a.out_handle(),
                            b.pos() + b.in_handle(),
                            b.pos(),
                            24,
                            &mut out,
                        );
                    } else {
                        segment_points(a.pos(), b.pos(), a.bulge, &mut out);
                    }
                }
                out
            }
        }
    }

    /// Полностью ли `self` содержит `other` (для определения отверстий в контуре).
    pub fn contains(&self, other: &SketchShape) -> bool {
        let poly = self.outline();
        other.outline().iter().all(|p| point_in_polygon(&poly, *p))
    }

    pub(crate) fn self_intersects(&self) -> bool {
        let o = self.outline();
        let n = o.len().saturating_sub(1);
        for i in 0..n {
            for j in i + 2..n {
                if i == 0 && j == n - 1 {
                    continue; // соседние через замыкание
                }
                if segments_cross(o[i], o[i + 1], o[j], o[j + 1]) {
                    return true;
                }
            }
        }
        false
    }

    pub fn translate(&mut self, d: DVec2) {
        match self {
            SketchShape::Rect { x, y, .. } => {
                *x += d.x;
                *y += d.y;
            }
            SketchShape::Circle { cx, cy, .. } => {
                *cx += d.x;
                *cy += d.y;
            }
            SketchShape::Path { points, .. } => {
                for p in points {
                    p.x += d.x;
                    p.y += d.y;
                }
            }
        }
    }

    /// Расстояние от точки до контура фигуры (в единицах эскиза).
    pub fn outline_distance(&self, p: DVec2) -> f64 {
        let o = self.outline();
        match o.len() {
            0 => f64::INFINITY,
            1 => (o[0] - p).length(),
            _ => o
                .windows(2)
                .map(|w| segment_distance(w[0], w[1], p))
                .fold(f64::INFINITY, f64::min),
        }
    }

    pub fn wire(&self, plane: &Plane) -> Result<Wire, String> {
        match self {
            SketchShape::Rect { x, y, w, h } => {
                if *w < MIN_SIZE || *h < MIN_SIZE {
                    return Err("прямоугольник нулевого размера".into());
                }
                let pts = [(*x, *y), (x + w, *y), (x + w, y + h), (*x, y + h)]
                    .map(|(px, py)| plane.to_world(DVec2::new(px, py)));
                Wire::from_ordered_points(pts).map_err(|e| e.to_string())
            }
            SketchShape::Circle { cx, cy, r } => {
                if *r < MIN_SIZE {
                    return Err("окружность нулевого радиуса".into());
                }
                let edge = Edge::circle(plane.to_world(DVec2::new(*cx, *cy)), plane.normal(), *r);
                Ok(Wire::from_edges([&edge]))
            }
            SketchShape::Path { points, closed } => {
                if !closed {
                    return Err("контур не замкнут — завершите его щелчком по первой точке".into());
                }
                let n = points.len();
                if n < 2 || (n == 2 && points.iter().all(|p| p.bulge == 0.0)) {
                    return Err("в контуре слишком мало сегментов".into());
                }
                if (0..n).any(|i| (points[i].pos() - points[(i + 1) % n].pos()).length() < MIN_SIZE)
                {
                    return Err("в контуре есть совпадающие точки".into());
                }
                if self.self_intersects() {
                    return Err("контур пересекает сам себя".into());
                }
                let edges = path_edges(points, true, plane)?;
                Ok(Wire::from_edges(edges.iter()))
            }
        }
    }

    /// Строит открытую или замкнутую проволоку траектории (`Wire`) из фигуры эскиза.
    pub fn path_wire(&self, plane: &Plane) -> Result<Wire, String> {
        match self {
            SketchShape::Rect { .. } | SketchShape::Circle { .. } => self.wire(plane),
            SketchShape::Path { points, closed } => {
                if points.len() < 2 {
                    return Err("в траектории должно быть хотя бы две точки".into());
                }
                let edges = path_edges(points, *closed, plane)?;
                if edges.is_empty() {
                    return Err("траектория имеет нулевую длину".into());
                }
                Ok(Wire::from_edges(edges.iter()))
            }
        }
    }
}

/// Переводит сегменты `SketchShape::Path` (отрезки, дуги, кривые Безье) в 3D-рёбра OpenCascade.
fn path_edges(points: &[PathPoint], closed: bool, plane: &Plane) -> Result<Vec<Edge>, String> {
    let n = points.len();
    let count = if closed { n } else { n.saturating_sub(1) };
    let mut edges = Vec::with_capacity(count);
    for i in 0..count {
        let a_pt = &points[i];
        let b_pt = &points[(i + 1) % n];
        let (a, b) = (a_pt.pos(), b_pt.pos());
        if (b - a).length() < MIN_SIZE {
            return Err("в траектории есть сегмент нулевой длины".into());
        }
        let edge = if is_bezier_seg(a_pt, b_pt) {
            let c1 = a + a_pt.out_handle();
            let c2 = b + b_pt.in_handle();
            Edge::bezier([a, c1, c2, b].map(|q| plane.to_world(q)))
        } else if a_pt.bulge.abs() < 1e-6 {
            Edge::segment(plane.to_world(a), plane.to_world(b))
        } else {
            let mid = arc_mid(a, b, a_pt.bulge);
            let chord = b - a;
            if (mid - a).length() < 1e-4
                || (mid - b).length() < 1e-4
                || chord.perp_dot(mid - a).abs() < 1e-5 * chord.length()
            {
                Edge::segment(plane.to_world(a), plane.to_world(b))
            } else {
                Edge::arc(plane.to_world(a), plane.to_world(mid), plane.to_world(b))
            }
        };
        edges.push(edge);
    }
    Ok(edges)
}
