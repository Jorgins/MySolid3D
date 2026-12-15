//! Разбиение не-конструкционных кривых эскиза на минимальные замкнутые ограниченные области (2D planar arrangement).
//! Поддерживает пересекающиеся отрезки, дуги, прямоугольники и окружности, а также вложенные «кольца» и «острова».

use super::shape::{
    arc_center, arc_radius, bulge_through, cubic_points, is_bezier_seg, point_in_polygon, Plane,
    SketchShape, MIN_SIZE,
};
use super::Sketch;
use glam::DVec2;
use opencascade::primitives::{Edge, EdgeConnection, Wire};
use std::f64::consts::{PI, TAU};

const WELD_EPS: f64 = 1e-4;
const PARAM_EPS: f64 = 1e-6;

/// Элементарный сегмент границы области: отрезок, дуга или полная окружность.
#[derive(Clone, Debug)]
pub enum RegionSeg {
    Line(DVec2, DVec2),
    Arc {
        center: DVec2,
        r: f64,
        a0: f64,
        sweep: f64,
    },
    Circle {
        center: DVec2,
        r: f64,
    },
}

/// Замкнутая элементарная область эскиза.
#[derive(Clone, Debug)]
pub struct SketchRegion {
    /// Внешняя граница области (против часовой стрелки).
    pub outer: Vec<RegionSeg>,
    /// Внутренние отверстия (непосредственно вложенные замкнутые контуры).
    pub holes: Vec<Vec<RegionSeg>>,
    /// Многоугольная аппроксимация внешнего контура (для отрисовки и hit-test).
    pub outer_poly: Vec<DVec2>,
    /// Многоугольные аппроксимации отверстий.
    pub hole_polys: Vec<Vec<DVec2>>,
    /// Гарантированно внутренняя точка области (строго внутри `outer` и вне `holes`).
    pub anchor: DVec2,
    /// Площадь области (с учётом вычтенных отверстий).
    pub area: f64,
    /// Глубина вложенности (0 — внешняя, 1 — внутри внешней, 2 — остров и т.д.).
    pub depth: usize,
}

impl SketchRegion {
    /// Попадает ли точка `p` внутрь этой области.
    pub fn contains_point(&self, p: DVec2) -> bool {
        if !point_in_polygon(&self.outer_poly, p) {
            return false;
        }
        !self.hole_polys.iter().any(|hp| point_in_polygon(hp, p))
    }

    /// Строит `Wire` OpenCascade для внешнего контура (или конкретного отверстия).
    pub fn wire_for(segs: &[RegionSeg], plane: &Plane) -> Result<Wire, String> {
        if segs.len() == 1 {
            if let RegionSeg::Circle { center, r } = segs[0] {
                if r < MIN_SIZE {
                    return Err("окружность нулевого радиуса".into());
                }
                let edge = Edge::circle(plane.to_world(center), plane.normal(), r);
                return Ok(Wire::from_edges([&edge]));
            }
        }
        let mut edges = Vec::new();
        for seg in segs {
            match *seg {
                RegionSeg::Line(a, b) => {
                    if (b - a).length() >= 1e-6 {
                        edges.push(Edge::segment(plane.to_world(a), plane.to_world(b)));
                    }
                }
                RegionSeg::Arc {
                    center,
                    r,
                    a0,
                    sweep,
                } => {
                    // Дугу длиннее 180° делим пополам для устойчивости `Edge::arc`.
                    let parts = if sweep.abs() > PI * 0.95 { 2 } else { 1 };
                    let step = sweep / parts as f64;
                    for k in 0..parts {
                        let s0 = a0 + step * k as f64;
                        let sm = s0 + step * 0.5;
                        let s1 = s0 + step;
                        let p0 = center + DVec2::new(s0.cos(), s0.sin()) * r;
                        let pm = center + DVec2::new(sm.cos(), sm.sin()) * r;
                        let p1 = center + DVec2::new(s1.cos(), s1.sin()) * r;
                        if (p1 - p0).length() >= 1e-6 {
                            edges.push(Edge::arc(
                                plane.to_world(p0),
                                plane.to_world(pm),
                                plane.to_world(p1),
                            ));
                        }
                    }
                }
                RegionSeg::Circle { center, r } => {
                    edges.push(Edge::circle(plane.to_world(center), plane.normal(), r));
                }
            }
        }
        if edges.is_empty() {
            return Err("пустой контур области".into());
        }
        // Порог сшивки графа (`WELD_EPS = 1e-4` мм) и тригонометрия дуг могут давать расхождение концов
        // больше `1e-7` мм, при котором `Wire::from_edges` разрывает контур.
        if edges.len() == 1 {
            return Ok(Wire::from_edges(edges.iter()));
        }
        Ok(Wire::from_unordered_edges(
            edges.iter(),
            EdgeConnection::Fuzzy {
                tolerance: WELD_EPS * 5.0,
            },
        ))
    }
}

#[derive(Clone, Debug)]
enum Prim {
    Line(DVec2, DVec2),
    Arc {
        center: DVec2,
        r: f64,
        a0: f64,
        sweep: f64,
    },
    Circle {
        center: DVec2,
        r: f64,
    },
}

fn norm_angle(mut a: f64) -> f64 {
    a %= TAU;
    if a <= -PI {
        a += TAU;
    } else if a > PI {
        a -= TAU;
    }
    a
}

fn angle_in_arc(ang: f64, a0: f64, sweep: f64) -> Option<f64> {
    if sweep.abs() < 1e-9 {
        return None;
    }
    let mut delta = (ang - a0) % TAU;
    if sweep > 0.0 {
        if delta < -1e-7 {
            delta += TAU;
        }
        if delta <= sweep + 1e-7 {
            Some((delta / sweep).clamp(0.0, 1.0))
        } else {
            None
        }
    } else {
        if delta > 1e-7 {
            delta -= TAU;
        }
        if delta >= sweep - 1e-7 {
            Some((delta / sweep).clamp(0.0, 1.0))
        } else {
            None
        }
    }
}

fn line_line_params(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> Vec<(f64, f64)> {
    let u = b - a;
    let v = d - c;
    let lu = u.length();
    let lv = v.length();
    if lu < 1e-9 || lv < 1e-9 {
        return vec![];
    }
    let cross = u.perp_dot(v);
    let w = c - a;
    if cross.abs() > 1e-9 * lu * lv {
        let t = w.perp_dot(v) / cross;
        let s = w.perp_dot(u) / cross;
        let eps_t = WELD_EPS / lu;
        let eps_s = WELD_EPS / lv;
        if t >= -eps_t && t <= 1.0 + eps_t && s >= -eps_s && s <= 1.0 + eps_s {
            return vec![(t.clamp(0.0, 1.0), s.clamp(0.0, 1.0))];
        }
        return vec![];
    }
    // Коллинеарные: проецируем концы одного отрезка на другой.
    let dist = w.perp_dot(u / lu).abs();
    if dist > WELD_EPS {
        return vec![];
    }
    let mut out = Vec::new();
    let dir_u = u / (lu * lu);
    for (s_val, pt) in [(0.0, c), (1.0, d)] {
        let t = (pt - a).dot(dir_u);
        if t >= -PARAM_EPS && t <= 1.0 + PARAM_EPS {
            out.push((t.clamp(0.0, 1.0), s_val));
        }
    }
    let dir_v = v / (lv * lv);
    for (t_val, pt) in [(0.0, a), (1.0, b)] {
        let s = (pt - c).dot(dir_v);
        if s >= -PARAM_EPS && s <= 1.0 + PARAM_EPS {
            out.push((t_val, s.clamp(0.0, 1.0)));
        }
    }
    out
}

fn line_circle_points(a: DVec2, b: DVec2, center: DVec2, r: f64) -> Vec<(f64, DVec2)> {
    let d = b - a;
    let len2 = d.length_squared();
    if len2 < 1e-18 || r < 1e-9 {
        return vec![];
    }
    let f = a - center;
    let c = f.length_squared() - r * r;
    let half_b = f.dot(d);
    let disc = half_b * half_b - len2 * c;
    let tol_disc = 1e-7 * len2 * r * r;
    if disc < -tol_disc {
        return vec![];
    }
    let sqrt_d = disc.max(0.0).sqrt();
    let len = len2.sqrt();
    let eps_t = WELD_EPS / len;
    let mut ts = vec![(-half_b - sqrt_d) / len2];
    if sqrt_d > 1e-9 * len * r {
        ts.push((-half_b + sqrt_d) / len2);
    }
    ts.into_iter()
        .filter(|&t| t >= -eps_t && t <= 1.0 + eps_t)
        .map(|t| {
            let tc = t.clamp(0.0, 1.0);
            (tc, a + d * tc)
        })
        .collect()
}

fn circle_circle_points(c1: DVec2, r1: f64, c2: DVec2, r2: f64) -> Vec<DVec2> {
    let d_vec = c2 - c1;
    let d = d_vec.length();
    if d < 1e-9 {
        return vec![];
    }
    if d > r1 + r2 + WELD_EPS || d < (r1 - r2).abs() - WELD_EPS {
        return vec![];
    }
    let u = d_vec / d;
    let x = ((r1 * r1 - r2 * r2 + d * d) / (2.0 * d)).clamp(-r1, r1);
    let h2 = (r1 * r1 - x * x).max(0.0);
    let h = h2.sqrt();
    let base = c1 + u * x;
    if h < 1e-6 {
        vec![base]
    } else {
        let perp = DVec2::new(-u.y, u.x);
        vec![base + perp * h, base - perp * h]
    }
}

fn seg_to_poly(segs: &[RegionSeg]) -> Vec<DVec2> {
    let mut pts = Vec::new();
    for seg in segs {
        match *seg {
            RegionSeg::Line(a, b) => {
                if pts.last().is_none_or(|p: &DVec2| (*p - a).length() > 1e-6) {
                    pts.push(a);
                }
                pts.push(b);
            }
            RegionSeg::Arc {
                center,
                r,
                a0,
                sweep,
            } => {
                let steps = ((sweep.abs() / (TAU / 48.0)).ceil() as usize).max(2);
                for k in 0..=steps {
                    let ang = a0 + sweep * k as f64 / steps as f64;
                    let q = center + DVec2::new(ang.cos(), ang.sin()) * r;
                    if k == 0
                        && pts
                            .last()
                            .is_some_and(|p: &DVec2| (*p - q).length() <= 1e-6)
                    {
                        continue;
                    }
                    pts.push(q);
                }
            }
            RegionSeg::Circle { center, r } => {
                for k in 0..=64 {
                    let ang = TAU * k as f64 / 64.0;
                    pts.push(center + DVec2::new(ang.cos(), ang.sin()) * r);
                }
            }
        }
    }
    if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
        if (first - last).length() > 1e-6 {
            pts.push(first);
        }
    }
    pts
}

fn poly_area(poly: &[DVec2]) -> f64 {
    poly.windows(2).map(|w| w[0].perp_dot(w[1])).sum::<f64>() * 0.5
}

/// Находит гарантированно внутреннюю точку области методом горизонтального сканлайна
/// (работает для невыпуклых фигур, серпов и областей с отверстиями).
fn interior_point(outer: &[DVec2], holes: &[Vec<DVec2>]) -> DVec2 {
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in outer {
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    if !min_y.is_finite() || (max_y - min_y) < 1e-9 {
        return outer.first().copied().unwrap_or(DVec2::ZERO);
    }
    let mut best_span = -1.0f64;
    let mut best_pt = outer[0];
    let scan = |y: f64, poly: &[DVec2], out: &mut Vec<f64>| {
        for w in poly.windows(2) {
            let (a, b) = (w[0], w[1]);
            if (a.y > y) != (b.y > y) {
                let x = a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x);
                out.push(x);
            }
        }
        out.sort_by(|a, b| a.total_cmp(b));
    };
    for k in 1..16 {
        let y = min_y + (max_y - min_y) * (k as f64 / 16.0);
        let mut xs = Vec::new();
        scan(y, outer, &mut xs);
        for pair in xs.chunks_exact(2) {
            let (x0, x1) = (pair[0], pair[1]);
            if x1 - x0 <= 1e-9 {
                continue;
            }
            // Вычитаем пересечения с дырками на этой же высоте y.
            let mut intervals = vec![(x0, x1)];
            for hole in holes {
                let mut hx = Vec::new();
                scan(y, hole, &mut hx);
                for hp in hx.chunks_exact(2) {
                    let (h0, h1) = (hp[0], hp[1]);
                    let mut next = Vec::new();
                    for (a, b) in intervals {
                        if h1 <= a || h0 >= b {
                            next.push((a, b));
                        } else {
                            if h0 > a + 1e-9 {
                                next.push((a, h0));
                            }
                            if h1 < b - 1e-9 {
                                next.push((h1, b));
                            }
                        }
                    }
                    intervals = next;
                }
            }
            for (a, b) in intervals {
                let span = b - a;
                if span > best_span {
                    best_span = span;
                    best_pt = DVec2::new((a + b) * 0.5, y);
                }
            }
        }
    }
    best_pt
}

/// Разбивает эскиз на все элементарные замкнутые ограниченные области.
pub fn extract_regions(sketch: &Sketch) -> Vec<SketchRegion> {
    let mut prims: Vec<Prim> = Vec::new();
    for shape in &sketch.shapes {
        if shape.is_construction() {
            continue;
        }
        match shape {
            SketchShape::Rect { x, y, w, h } => {
                if *w < MIN_SIZE || *h < MIN_SIZE {
                    continue;
                }
                let p = [
                    DVec2::new(*x, *y),
                    DVec2::new(*x + *w, *y),
                    DVec2::new(*x + *w, *y + *h),
                    DVec2::new(*x, *y + *h),
                ];
                for i in 0..4 {
                    prims.push(Prim::Line(p[i], p[(i + 1) % 4]));
                }
            }
            SketchShape::Circle { cx, cy, r } => {
                if *r >= MIN_SIZE {
                    prims.push(Prim::Circle {
                        center: DVec2::new(*cx, *cy),
                        r: *r,
                    });
                }
            }
            SketchShape::Path { points, closed } => {
                let n = points.len();
                let count = if *closed { n } else { n.saturating_sub(1) };
                for i in 0..count {
                    if points[i].construction {
                        continue;
                    }
                    let next_pt = &points[(i + 1) % n];
                    let (a, b, bulge) = (points[i].pos(), next_pt.pos(), points[i].bulge);
                    if (b - a).length() < 1e-6 {
                        continue;
                    }
                    if is_bezier_seg(&points[i], next_pt) {
                        let mut pts = vec![a];
                        cubic_points(
                            a,
                            a + points[i].out_handle(),
                            b + next_pt.in_handle(),
                            b,
                            24,
                            &mut pts,
                        );
                        for w in pts.windows(2) {
                            if (w[1] - w[0]).length() >= 1e-6 {
                                prims.push(Prim::Line(w[0], w[1]));
                            }
                        }
                    } else if bulge.abs() < 1e-9 {
                        prims.push(Prim::Line(a, b));
                    } else {
                        let center = arc_center(a, b, bulge);
                        let r = arc_radius(a, b, bulge);
                        let a0 = (a.y - center.y).atan2(a.x - center.x);
                        let sweep = 4.0 * bulge.atan();
                        prims.push(Prim::Arc {
                            center,
                            r,
                            a0,
                            sweep,
                        });
                    }
                }
            }
        }
    }

    if prims.is_empty() {
        return vec![];
    }

    // Точки разбиения для каждого примитива (параметр t ∈ [0, 1] для Line/Arc, угол θ ∈ [0, 2π) для Circle).
    let mut splits: Vec<Vec<f64>> = vec![Vec::new(); prims.len()];
    for (i, p) in prims.iter().enumerate() {
        if matches!(p, Prim::Line(..) | Prim::Arc { .. }) {
            splits[i].push(0.0);
            splits[i].push(1.0);
        }
    }

    for i in 0..prims.len() {
        for j in (i + 1)..prims.len() {
            match (&prims[i], &prims[j]) {
                (Prim::Line(a, b), Prim::Line(c, d)) => {
                    for (t, s) in line_line_params(*a, *b, *c, *d) {
                        splits[i].push(t);
                        splits[j].push(s);
                    }
                }
                (Prim::Line(a, b), Prim::Circle { center, r }) => {
                    for (t, pt) in line_circle_points(*a, *b, *center, *r) {
                        splits[i].push(t);
                        let ang = (pt.y - center.y).atan2(pt.x - center.x).rem_euclid(TAU);
                        splits[j].push(ang);
                    }
                }
                (Prim::Circle { center, r }, Prim::Line(a, b)) => {
                    for (t, pt) in line_circle_points(*a, *b, *center, *r) {
                        splits[j].push(t);
                        let ang = (pt.y - center.y).atan2(pt.x - center.x).rem_euclid(TAU);
                        splits[i].push(ang);
                    }
                }
                (
                    Prim::Line(a, b),
                    Prim::Arc {
                        center,
                        r,
                        a0,
                        sweep,
                    },
                ) => {
                    for (t, pt) in line_circle_points(*a, *b, *center, *r) {
                        let ang = (pt.y - center.y).atan2(pt.x - center.x);
                        if let Some(s) = angle_in_arc(ang, *a0, *sweep) {
                            splits[i].push(t);
                            splits[j].push(s);
                        }
                    }
                }
                (
                    Prim::Arc {
                        center,
                        r,
                        a0,
                        sweep,
                    },
                    Prim::Line(a, b),
                ) => {
                    for (t, pt) in line_circle_points(*a, *b, *center, *r) {
                        let ang = (pt.y - center.y).atan2(pt.x - center.x);
                        if let Some(s) = angle_in_arc(ang, *a0, *sweep) {
                            splits[j].push(t);
                            splits[i].push(s);
                        }
                    }
                }
                (Prim::Circle { center: c1, r: r1 }, Prim::Circle { center: c2, r: r2 }) => {
                    for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                        splits[i].push((pt.y - c1.y).atan2(pt.x - c1.x).rem_euclid(TAU));
                        splits[j].push((pt.y - c2.y).atan2(pt.x - c2.x).rem_euclid(TAU));
                    }
                }
                (
                    Prim::Circle { center: c1, r: r1 },
                    Prim::Arc {
                        center: c2,
                        r: r2,
                        a0,
                        sweep,
                    },
                ) => {
                    for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                        let ang2 = (pt.y - c2.y).atan2(pt.x - c2.x);
                        if let Some(s) = angle_in_arc(ang2, *a0, *sweep) {
                            splits[i].push((pt.y - c1.y).atan2(pt.x - c1.x).rem_euclid(TAU));
                            splits[j].push(s);
                        }
                    }
                }
                (
                    Prim::Arc {
                        center: c2,
                        r: r2,
                        a0,
                        sweep,
                    },
                    Prim::Circle { center: c1, r: r1 },
                ) => {
                    for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                        let ang2 = (pt.y - c2.y).atan2(pt.x - c2.x);
                        if let Some(s) = angle_in_arc(ang2, *a0, *sweep) {
                            splits[j].push((pt.y - c1.y).atan2(pt.x - c1.x).rem_euclid(TAU));
                            splits[i].push(s);
                        }
                    }
                }
                (
                    Prim::Arc {
                        center: c1,
                        r: r1,
                        a0: a1,
                        sweep: sw1,
                    },
                    Prim::Arc {
                        center: c2,
                        r: r2,
                        a0: a2,
                        sweep: sw2,
                    },
                ) => {
                    for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                        let ang1 = (pt.y - c1.y).atan2(pt.x - c1.x);
                        let ang2 = (pt.y - c2.y).atan2(pt.x - c2.x);
                        if let (Some(t1), Some(t2)) =
                            (angle_in_arc(ang1, *a1, *sw1), angle_in_arc(ang2, *a2, *sw2))
                        {
                            splits[i].push(t1);
                            splits[j].push(t2);
                        }
                    }
                }
            }
        }
    }

    // Собираем элементарные ребра (и изолированные целые окружности без пересечений).
    let mut whole_circles: Vec<(DVec2, f64)> = Vec::new();
    let mut pieces: Vec<RegionSeg> = Vec::new();

    for (i, p) in prims.iter().enumerate() {
        let mut ts = std::mem::take(&mut splits[i]);
        if matches!(p, Prim::Line(..) | Prim::Arc { .. }) {
            let mut filtered = vec![0.0, 1.0];
            for t in ts {
                if t > PARAM_EPS && t < 1.0 - PARAM_EPS {
                    filtered.push(t);
                }
            }
            ts = filtered;
        }
        ts.sort_by(|a, b| a.total_cmp(b));
        ts.dedup_by(|a, b| (*a - *b).abs() < PARAM_EPS);
        match *p {
            Prim::Line(a, b) => {
                for w in ts.windows(2) {
                    let pa = a + (b - a) * w[0];
                    let pb = a + (b - a) * w[1];
                    if (pb - pa).length() > WELD_EPS {
                        pieces.push(RegionSeg::Line(pa, pb));
                    }
                }
            }
            Prim::Arc {
                center,
                r,
                a0,
                sweep,
            } => {
                for w in ts.windows(2) {
                    let s0 = a0 + sweep * w[0];
                    let ds = sweep * (w[1] - w[0]);
                    if (ds.abs() * r) > WELD_EPS {
                        pieces.push(RegionSeg::Arc {
                            center,
                            r,
                            a0: s0,
                            sweep: ds,
                        });
                    }
                }
            }
            Prim::Circle { center, r } => {
                // Проверяем стыковку по модулю 2π.
                if let (Some(&first), Some(&last)) = (ts.first(), ts.last()) {
                    if (last - first - TAU).abs() < PARAM_EPS && ts.len() > 1 {
                        ts.pop();
                    }
                }
                if ts.is_empty() {
                    whole_circles.push((center, r));
                } else {
                    // Если у окружности ровно 1 точка касания, добавляем противоположную, чтобы ребро не было петлёй.
                    if ts.len() == 1 {
                        ts.push((ts[0] + PI).rem_euclid(TAU));
                        ts.sort_by(|a, b| a.total_cmp(b));
                    }
                    let m = ts.len();
                    for k in 0..m {
                        let a0 = ts[k];
                        let a1 = if k + 1 < m { ts[k + 1] } else { ts[0] + TAU };
                        let ds = a1 - a0;
                        if ds * r > WELD_EPS {
                            pieces.push(RegionSeg::Arc {
                                center,
                                r,
                                a0,
                                sweep: ds,
                            });
                        }
                    }
                }
            }
        }
    }

    // Слияние вершин в планарном графе.
    let mut verts: Vec<DVec2> = Vec::new();
    fn intern(verts: &mut Vec<DVec2>, pt: DVec2) -> usize {
        if let Some(idx) = verts.iter().position(|v| (*v - pt).length() < WELD_EPS) {
            idx
        } else {
            verts.push(pt);
            verts.len() - 1
        }
    }

    struct GraphEdge {
        u: usize,
        v: usize,
        seg: RegionSeg,
        alive: bool,
    }

    let mut edges: Vec<GraphEdge> = Vec::new();
    for seg in pieces {
        let (p0, p1) = match seg {
            RegionSeg::Line(a, b) => (a, b),
            RegionSeg::Arc {
                center,
                r,
                a0,
                sweep,
            } => (
                center + DVec2::new(a0.cos(), a0.sin()) * r,
                center + DVec2::new((a0 + sweep).cos(), (a0 + sweep).sin()) * r,
            ),
            RegionSeg::Circle { .. } => continue,
        };
        let u = intern(&mut verts, p0);
        let v = intern(&mut verts, p1);
        if u == v {
            continue;
        }
        // Дублирующее ребро (совпадающие стороны двух фигур) не добавляем дважды.
        let mid_of = |s: &RegionSeg| match *s {
            RegionSeg::Line(a, b) => (a + b) * 0.5,
            RegionSeg::Arc {
                center,
                r,
                a0,
                sweep,
            } => {
                let m = a0 + sweep * 0.5;
                center + DVec2::new(m.cos(), m.sin()) * r
            }
            RegionSeg::Circle { center, .. } => center,
        };
        let m_new = mid_of(&seg);
        let dup = edges.iter().any(|e| {
            ((e.u == u && e.v == v) || (e.u == v && e.v == u))
                && (mid_of(&e.seg) - m_new).length() < WELD_EPS * 2.0
        });
        if dup {
            continue;
        }
        // Уточняем концы отрезка до точных координат вершин графа для идеального сопряжения.
        let seg = match seg {
            RegionSeg::Line(..) => RegionSeg::Line(verts[u], verts[v]),
            other => other,
        };
        edges.push(GraphEdge {
            u,
            v,
            seg,
            alive: true,
        });
    }

    // Если два открытых конца контуров (вершины степени 1) сходятся почти вплотную (<= 0.2 мм),
    // например из-за неточности привязки/округления, сшиваем их в одну общую вершину.
    const SNAP_OPEN_ENDS: f64 = 0.2;
    loop {
        let mut deg = vec![0usize; verts.len()];
        for e in &edges {
            deg[e.u] += 1;
            deg[e.v] += 1;
        }
        let open: Vec<usize> = (0..verts.len()).filter(|&v| deg[v] == 1).collect();
        let mut best: Option<(usize, usize, f64)> = None;
        for (ia, &va) in open.iter().enumerate() {
            for &vb in &open[ia + 1..] {
                let d = (verts[va] - verts[vb]).length();
                if d <= SNAP_OPEN_ENDS {
                    let same_edge = edges
                        .iter()
                        .any(|e| (e.u == va && e.v == vb) || (e.u == vb && e.v == va));
                    if !same_edge && best.is_none_or(|(_, _, bd)| d < bd) {
                        best = Some((va, vb, d));
                    }
                }
            }
        }
        let Some((va, vb, _)) = best else { break };
        let merged = (verts[va] + verts[vb]) * 0.5;
        verts[va] = merged;
        for e in &mut edges {
            if e.u != va && e.v != va && e.u != vb && e.v != vb {
                continue;
            }
            if e.u == vb {
                e.u = va;
            }
            if e.v == vb {
                e.v = va;
            }
            let pa = verts[e.u];
            let pb = verts[e.v];
            e.seg = match &e.seg {
                RegionSeg::Line(..) => RegionSeg::Line(pa, pb),
                &RegionSeg::Arc {
                    center,
                    r,
                    a0,
                    sweep,
                } => {
                    let pm =
                        center + DVec2::new((a0 + sweep * 0.5).cos(), (a0 + sweep * 0.5).sin()) * r;
                    let b = bulge_through(pa, pb, pm);
                    if b.abs() < 1e-6 {
                        RegionSeg::Line(pa, pb)
                    } else {
                        let nc = arc_center(pa, pb, b);
                        let nr = (pa - nc).length();
                        let na0 = (pa.y - nc.y).atan2(pa.x - nc.x);
                        let na1 = (pb.y - nc.y).atan2(pb.x - nc.x);
                        let am = (pm.y - nc.y).atan2(pm.x - nc.x);
                        let sw_ccw = (na1 - na0).rem_euclid(TAU);
                        let nsweep = if angle_in_arc(am, na0, sw_ccw).is_some() {
                            sw_ccw
                        } else {
                            sw_ccw - TAU
                        };
                        RegionSeg::Arc {
                            center: nc,
                            r: nr,
                            a0: na0,
                            sweep: nsweep,
                        }
                    }
                }
                other => other.clone(),
            };
        }
    }

    // Итеративно удаляем «висячие» вершины степени < 2 (открытые хвосты).
    loop {
        let mut deg = vec![0usize; verts.len()];
        for e in edges.iter().filter(|e| e.alive) {
            deg[e.u] += 1;
            deg[e.v] += 1;
        }
        let mut removed = false;
        for e in &mut edges {
            if e.alive && (deg[e.u] < 2 || deg[e.v] < 2) {
                e.alive = false;
                removed = true;
            }
        }
        if !removed {
            break;
        }
    }

    // Строим полурёбра и обходим минимальные грани графа.
    #[derive(Clone)]
    struct HalfEdge {
        from: usize,
        to: usize,
        twin: usize,
        out_angle: f64,
        seg: RegionSeg,
    }

    let mut halfs: Vec<HalfEdge> = Vec::new();
    for e in edges.into_iter().filter(|e| e.alive) {
        let idx = halfs.len();
        let (ang_uv, ang_vu, seg_rev) = match e.seg {
            RegionSeg::Line(a, b) => {
                let d = b - a;
                (d.y.atan2(d.x), (-d.y).atan2(-d.x), RegionSeg::Line(b, a))
            }
            RegionSeg::Arc {
                center,
                r,
                a0,
                sweep,
            } => {
                let sign = sweep.signum();
                let tan_start = norm_angle(a0 + sign * PI * 0.5);
                let tan_end_rev = norm_angle(a0 + sweep - sign * PI * 0.5);
                (
                    tan_start,
                    tan_end_rev,
                    RegionSeg::Arc {
                        center,
                        r,
                        a0: a0 + sweep,
                        sweep: -sweep,
                    },
                )
            }
            RegionSeg::Circle { .. } => unreachable!(),
        };
        halfs.push(HalfEdge {
            from: e.u,
            to: e.v,
            twin: idx + 1,
            out_angle: ang_uv,
            seg: e.seg,
        });
        halfs.push(HalfEdge {
            from: e.v,
            to: e.u,
            twin: idx,
            out_angle: ang_vu,
            seg: seg_rev,
        });
    }

    let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); verts.len()];
    for (hi, h) in halfs.iter().enumerate() {
        outgoing[h.from].push(hi);
    }
    for list in &mut outgoing {
        list.sort_by(|&a, &b| halfs[a].out_angle.total_cmp(&halfs[b].out_angle));
    }

    let mut next_edge = vec![usize::MAX; halfs.len()];
    for (hi, h) in halfs.iter().enumerate() {
        let list = &outgoing[h.to];
        if let Some(pos) = list.iter().position(|&x| x == h.twin) {
            let prev = (pos + list.len() - 1) % list.len();
            next_edge[hi] = list[prev];
        }
    }

    let mut visited = vec![false; halfs.len()];
    struct RawLoop {
        segs: Vec<RegionSeg>,
        poly: Vec<DVec2>,
        area: f64,
    }
    let mut loops: Vec<RawLoop> = Vec::new();

    for start in 0..halfs.len() {
        if visited[start] || next_edge[start] == usize::MAX {
            continue;
        }
        let mut cur = start;
        let mut segs = Vec::new();
        let mut ok = true;
        for _ in 0..=halfs.len() {
            if visited[cur] {
                ok = cur == start;
                break;
            }
            visited[cur] = true;
            segs.push(halfs[cur].seg.clone());
            cur = next_edge[cur];
            if cur == usize::MAX {
                ok = false;
                break;
            }
            if cur == start {
                break;
            }
        }
        if !ok || segs.is_empty() {
            continue;
        }
        let poly = seg_to_poly(&segs);
        let area = poly_area(&poly);
        if area > MIN_SIZE * MIN_SIZE {
            loops.push(RawLoop { segs, poly, area });
        }
    }

    for (center, r) in whole_circles {
        let segs = vec![RegionSeg::Circle { center, r }];
        let poly = seg_to_poly(&segs);
        let area = PI * r * r;
        if area > MIN_SIZE * MIN_SIZE {
            loops.push(RawLoop { segs, poly, area });
        }
    }

    // Определяем вложенность циклов (для колец и островов, когда непересекающийся контур лежит внутри другого).
    let n = loops.len();
    let mut contains: Vec<Vec<bool>> = vec![vec![false; n]; n];
    for i in 0..n {
        for j in 0..n {
            if i == j || loops[i].area <= loops[j].area + 1e-6 {
                continue;
            }
            // Берём внутреннюю точку цикла j и проверяем также граничные точки.
            let sample = interior_point(&loops[j].poly, &[]);
            if point_in_polygon(&loops[i].poly, sample) {
                contains[i][j] = true;
            }
        }
    }

    let depth: Vec<usize> = (0..n)
        .map(|j| (0..n).filter(|&i| contains[i][j]).count())
        .collect();

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let mut holes = Vec::new();
        let mut hole_polys = Vec::new();
        let mut net_area = loops[i].area;
        for j in 0..n {
            if contains[i][j] && depth[j] == depth[i] + 1 {
                // Разворачиваем направление дырки на противоположное, сохраняя полигон для hit-test.
                holes.push(loops[j].segs.clone());
                hole_polys.push(loops[j].poly.clone());
                net_area -= loops[j].area;
            }
        }
        if net_area < MIN_SIZE * MIN_SIZE {
            continue;
        }
        let anchor = interior_point(&loops[i].poly, &hole_polys);
        out.push(SketchRegion {
            outer: loops[i].segs.clone(),
            holes,
            outer_poly: loops[i].poly.clone(),
            hole_polys,
            anchor,
            area: net_area,
            depth: depth[i],
        });
    }

    // Сортируем области детерминированно (по площади и координатам якоря).
    out.sort_by(|a, b| {
        b.area
            .total_cmp(&a.area)
            .then_with(|| a.anchor.x.total_cmp(&b.anchor.x))
            .then_with(|| a.anchor.y.total_cmp(&b.anchor.y))
    });
    out
}

// ---------- инструмент «Обрезка» (Trim) ----------

use super::constraints::{Dim, DimRef};
use super::shape::{arc_mid, segment_distance, segment_points, PathPoint};

fn prim_eval(prim: &Prim, t: f64) -> DVec2 {
    match *prim {
        Prim::Line(a, b) => a + (b - a) * t,
        Prim::Arc {
            center,
            r,
            a0,
            sweep,
        } => {
            let ang = a0 + sweep * t;
            center + DVec2::new(ang.cos(), ang.sin()) * r
        }
        Prim::Circle { center, r } => center + DVec2::new(t.cos(), t.sin()) * r,
    }
}

fn prim_closest(prim: &Prim, p: DVec2) -> (f64, f64) {
    match *prim {
        Prim::Line(a, b) => {
            let d = b - a;
            let len2 = d.length_squared();
            let t = if len2 < 1e-18 {
                0.0
            } else {
                ((p - a).dot(d) / len2).clamp(0.0, 1.0)
            };
            (t, (a + d * t - p).length())
        }
        Prim::Arc {
            center,
            r,
            a0,
            sweep,
        } => {
            let mut pts = vec![prim_eval(prim, 0.0)];
            let steps = ((sweep.abs() / (TAU / 48.0)).ceil() as usize).max(4);
            for k in 1..=steps {
                pts.push(prim_eval(prim, k as f64 / steps as f64));
            }
            let min_d = pts
                .windows(2)
                .map(|w| segment_distance(w[0], w[1], p))
                .fold(f64::INFINITY, f64::min);
            let ang = (p.y - center.y).atan2(p.x - center.x);
            let t = angle_in_arc(ang, a0, sweep).unwrap_or_else(|| {
                let p0 = prim_eval(prim, 0.0);
                let p1 = prim_eval(prim, 1.0);
                if (p - p0).length() <= (p - p1).length() {
                    0.0
                } else {
                    1.0
                }
            });
            let _ = r;
            (t, min_d)
        }
        Prim::Circle { center, r } => {
            let d = ((p - center).length() - r).abs();
            let ang = (p.y - center.y).atan2(p.x - center.x).rem_euclid(TAU);
            (ang, d)
        }
    }
}

fn collect_all_prims(sketch: &Sketch) -> Vec<(usize, usize, Prim)> {
    let mut out = Vec::new();
    for (si, shape) in sketch.shapes.iter().enumerate() {
        match shape {
            SketchShape::Rect { .. } => {
                for seg in 0..4 {
                    if let Some((a, b, _)) = shape.segment(seg) {
                        if (b - a).length() > 1e-6 {
                            out.push((si, seg, Prim::Line(a, b)));
                        }
                    }
                }
            }
            SketchShape::Circle { cx, cy, r } => {
                if *r >= MIN_SIZE {
                    out.push((
                        si,
                        0,
                        Prim::Circle {
                            center: DVec2::new(*cx, *cy),
                            r: *r,
                        },
                    ));
                }
            }
            SketchShape::Path { .. } => {
                let mut seg = 0;
                while let Some((a, b, bulge)) = shape.segment(seg) {
                    if (b - a).length() > 1e-6 {
                        if bulge.abs() < 1e-9 {
                            out.push((si, seg, Prim::Line(a, b)));
                        } else {
                            let center = arc_center(a, b, bulge);
                            let r = arc_radius(a, b, bulge);
                            let a0 = (a.y - center.y).atan2(a.x - center.x);
                            let sweep = 4.0 * bulge.atan();
                            out.push((
                                si,
                                seg,
                                Prim::Arc {
                                    center,
                                    r,
                                    a0,
                                    sweep,
                                },
                            ));
                        }
                    }
                    seg += 1;
                }
            }
        }
    }
    out
}

/// Возвращает параметры разбиения примитива `idx` от пересечений со всеми остальными примитивами.
fn prim_split_params(all: &[(usize, usize, Prim)], idx: usize) -> Vec<f64> {
    let (si_t, seg_t, ref target) = all[idx];
    let mut ts = Vec::new();
    for (oi, &(si_o, seg_o, ref other)) in all.iter().enumerate() {
        if oi == idx {
            continue;
        }
        // Для соседнего сегмента того же контура не учитываем их общую конечную вершину (она уже t=0/1),
        // но учитываем возможные внутренние пересечения.
        let same_shape_neighbour = si_t == si_o && seg_t != seg_o;
        let _ = same_shape_neighbour;
        match (target, other) {
            (Prim::Line(a, b), Prim::Line(c, d)) => {
                for (t, _) in line_line_params(*a, *b, *c, *d) {
                    ts.push(t);
                }
            }
            (Prim::Line(a, b), Prim::Circle { center, r }) => {
                for (t, _) in line_circle_points(*a, *b, *center, *r) {
                    ts.push(t);
                }
            }
            (
                Prim::Line(a, b),
                Prim::Arc {
                    center,
                    r,
                    a0,
                    sweep,
                },
            ) => {
                for (t, pt) in line_circle_points(*a, *b, *center, *r) {
                    let ang = (pt.y - center.y).atan2(pt.x - center.x);
                    if angle_in_arc(ang, *a0, *sweep).is_some() {
                        ts.push(t);
                    }
                }
            }
            (
                Prim::Arc {
                    center,
                    r,
                    a0,
                    sweep,
                },
                Prim::Line(a, b),
            ) => {
                for (_, pt) in line_circle_points(*a, *b, *center, *r) {
                    let ang = (pt.y - center.y).atan2(pt.x - center.x);
                    if let Some(t) = angle_in_arc(ang, *a0, *sweep) {
                        ts.push(t);
                    }
                }
            }
            (
                Prim::Arc {
                    center: c1,
                    r: r1,
                    a0,
                    sweep,
                },
                Prim::Circle { center: c2, r: r2 },
            ) => {
                for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                    let ang = (pt.y - c1.y).atan2(pt.x - c1.x);
                    if let Some(t) = angle_in_arc(ang, *a0, *sweep) {
                        ts.push(t);
                    }
                }
            }
            (
                Prim::Arc {
                    center: c1,
                    r: r1,
                    a0,
                    sweep,
                },
                Prim::Arc {
                    center: c2,
                    r: r2,
                    a0: b0,
                    sweep: bs,
                },
            ) => {
                for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                    let ang1 = (pt.y - c1.y).atan2(pt.x - c1.x);
                    let ang2 = (pt.y - c2.y).atan2(pt.x - c2.x);
                    if let (Some(t), Some(_)) = (
                        angle_in_arc(ang1, *a0, *sweep),
                        angle_in_arc(ang2, *b0, *bs),
                    ) {
                        ts.push(t);
                    }
                }
            }
            (Prim::Circle { center, r }, Prim::Line(a, b)) => {
                for (_, pt) in line_circle_points(*a, *b, *center, *r) {
                    ts.push((pt.y - center.y).atan2(pt.x - center.x).rem_euclid(TAU));
                }
            }
            (Prim::Circle { center: c1, r: r1 }, Prim::Circle { center: c2, r: r2 }) => {
                for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                    ts.push((pt.y - c1.y).atan2(pt.x - c1.x).rem_euclid(TAU));
                }
            }
            (
                Prim::Circle { center: c1, r: r1 },
                Prim::Arc {
                    center: c2,
                    r: r2,
                    a0: b0,
                    sweep: bs,
                },
            ) => {
                for pt in circle_circle_points(*c1, *r1, *c2, *r2) {
                    let ang2 = (pt.y - c2.y).atan2(pt.x - c2.x);
                    if angle_in_arc(ang2, *b0, *bs).is_some() {
                        ts.push((pt.y - c1.y).atan2(pt.x - c1.x).rem_euclid(TAU));
                    }
                }
            }
        }
    }
    ts
}

enum TrimSpan {
    Seg {
        idx: usize,
        si: usize,
        seg: usize,
        t0: f64,
        t1: f64,
    },
    Circle {
        si: usize,
        a0: Option<(f64, f64)>,
    },
}

fn find_trim_span(sketch: &Sketch, pt: DVec2, tol: f64) -> Option<(TrimSpan, Vec<DVec2>)> {
    let all = collect_all_prims(sketch);
    let (best_idx, param, _) = all
        .iter()
        .enumerate()
        .map(|(i, (_, _, pr))| {
            let (param, d) = prim_closest(pr, pt);
            (i, param, d)
        })
        .filter(|&(_, _, d)| d < tol)
        .min_by(|a, b| a.2.total_cmp(&b.2))?;

    let (si, seg, ref prim) = all[best_idx];
    let mut splits = prim_split_params(&all, best_idx);
    match prim {
        Prim::Circle { center, r } => {
            splits.sort_by(|a, b| a.total_cmp(b));
            splits.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
            if let (Some(&first), Some(&last)) = (splits.first(), splits.last()) {
                if (last - first - TAU).abs() < 1e-5 && splits.len() > 1 {
                    splits.pop();
                }
            }
            if splits.len() < 2 {
                let poly = (0..=64)
                    .map(|k| {
                        let ang = TAU * k as f64 / 64.0;
                        *center + DVec2::new(ang.cos(), ang.sin()) * *r
                    })
                    .collect();
                return Some((TrimSpan::Circle { si, a0: None }, poly));
            }
            let m = splits.len();
            let k = splits.iter().rposition(|&a| a <= param).unwrap_or(m - 1);
            let a_start = splits[k];
            let a_end = splits[(k + 1) % m];
            let sweep = (a_end - a_start).rem_euclid(TAU);
            let steps = ((sweep / (TAU / 48.0)).ceil() as usize).max(2);
            let poly = (0..=steps)
                .map(|j| {
                    let ang = a_start + sweep * j as f64 / steps as f64;
                    *center + DVec2::new(ang.cos(), ang.sin()) * *r
                })
                .collect();
            Some((
                TrimSpan::Circle {
                    si,
                    a0: Some((a_start, a_end)),
                },
                poly,
            ))
        }
        Prim::Line(..) | Prim::Arc { .. } => {
            splits.push(0.0);
            splits.push(1.0);
            splits.sort_by(|a, b| a.total_cmp(b));
            splits.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
            let mut t0 = 0.0;
            let mut t1 = 1.0;
            for w in splits.windows(2) {
                if param >= w[0] - 1e-5 && param <= w[1] + 1e-5 {
                    t0 = w[0];
                    t1 = w[1];
                    break;
                }
            }
            let p0 = prim_eval(prim, t0);
            let p1 = prim_eval(prim, t1);
            let poly = match *prim {
                Prim::Line(..) => vec![p0, p1],
                Prim::Arc { sweep, .. } => {
                    let sub_b = (sweep * (t1 - t0) / 4.0).tan();
                    let mut out = vec![p0];
                    segment_points(p0, p1, sub_b, &mut out);
                    out
                }
                Prim::Circle { .. } => unreachable!(),
            };
            let _ = bulge_through;
            let _ = arc_mid;
            Some((
                TrimSpan::Seg {
                    idx: best_idx,
                    si,
                    seg,
                    t0,
                    t1,
                },
                poly,
            ))
        }
    }
}

/// Возвращает ломаную участка кривой под курсором, который будет удалён при обрезке.
pub fn trim_preview(sketch: &Sketch, pt: DVec2, tol: f64) -> Option<Vec<DVec2>> {
    find_trim_span(sketch, pt, tol).map(|(_, poly)| poly)
}

/// Удаляет участок отрезка, дуги или окружности около `pt` до ближайших точек пересечения с другими элементами.
pub fn trim_at(sketch: &mut Sketch, pt: DVec2, tol: f64) -> Result<bool, String> {
    let Some((span, _)) = find_trim_span(sketch, pt, tol) else {
        return Ok(false);
    };
    let (si, seg_opt) = match &span {
        TrimSpan::Circle { si, .. } => (*si, None),
        TrimSpan::Seg { si, seg, .. } => (*si, Some(*seg)),
    };
    if let Some(seg) = seg_opt {
        if sketch.is_ref_locked(DimRef::Segment(si, seg)) {
            return Err("Элемент зафиксирован замочком — снимите замок перед обрезкой".into());
        }
    } else if sketch.is_ref_locked(DimRef::Circle(si)) {
        return Err("Окружность зафиксирована замочком — снимите замок перед обрезкой".into());
    }

    let clear_shape_refs = |sketch: &mut Sketch, s: usize| {
        let on_s = |r: DimRef| {
            matches!(
                r,
                DimRef::Point(sh, _) | DimRef::Segment(sh, _) | DimRef::Circle(sh) | DimRef::ArcPoint(sh, _, _)
                    if sh == s
            )
        };
        sketch.dims.retain(|d| match *d {
            Dim::Size(r) => !on_s(r),
            Dim::Distance(a, b, _) | Dim::Angle(a, b) => !on_s(a) && !on_s(b),
        });
        sketch.relations.retain(|rel| !on_s(rel.a) && !on_s(rel.b));
        sketch.locks.retain(|r| !on_s(*r));
        sketch.prune_dim_places();
    };

    match span {
        TrimSpan::Circle { si, a0: None, .. } => {
            sketch.remove_shape(si);
            return Ok(true);
        }
        TrimSpan::Circle {
            si,
            a0: Some((cut_start, cut_end)),
            ..
        } => {
            let SketchShape::Circle { cx, cy, r } = sketch.shapes[si] else {
                return Ok(false);
            };
            let center = DVec2::new(cx, cy);
            let sweep = (cut_start - cut_end).rem_euclid(TAU);
            if sweep < 1e-4 {
                sketch.remove_shape(si);
                return Ok(true);
            }
            let p_start = center + DVec2::new(cut_end.cos(), cut_end.sin()) * r;
            let p_end = center + DVec2::new(cut_start.cos(), cut_start.sin()) * r;
            let bulge = (sweep / 4.0).tan();
            sketch.shapes[si] = SketchShape::Path {
                points: vec![
                    PathPoint {
                        id: 0,
                        x: p_start.x,
                        y: p_start.y,
                        bulge,
                        ..Default::default()
                    },
                    PathPoint::new(p_end),
                ],
                closed: false,
            };
            clear_shape_refs(sketch, si);
            return Ok(true);
        }
        TrimSpan::Seg {
            idx,
            si,
            seg,
            t0,
            t1,
        } => {
            let all = collect_all_prims(sketch);
            let prim = all[idx].2.clone();
            if matches!(sketch.shapes[si], SketchShape::Rect { .. }) {
                sketch.shapes[si].make_path();
            }
            let SketchShape::Path { points, closed } = sketch.shapes[si].clone() else {
                return Ok(false);
            };
            let n = points.len();
            if n < 2 || seg >= n {
                return Ok(false);
            }
            let orig_bulge = points[seg].bulge;
            let orig_constr = points[seg].construction;
            let sub_bulge = |a_t: f64, b_t: f64| -> f64 {
                if orig_bulge.abs() < 1e-9 {
                    0.0
                } else {
                    let sweep = 4.0 * orig_bulge.atan();
                    (sweep * (b_t - a_t) / 4.0).tan()
                }
            };
            let cut_left = t0 <= 1e-5;
            let cut_right = t1 >= 1.0 - 1e-5;

            if cut_left && cut_right {
                // Вырезается весь сегмент целиком.
                if n == 2 && !closed {
                    sketch.remove_shape(si);
                } else if closed {
                    let mut out = Vec::with_capacity(n);
                    for k in 1..=n {
                        let mut pt = points[(seg + k) % n];
                        if k == n {
                            pt.bulge = 0.0;
                            pt.construction = false;
                        }
                        out.push(pt);
                    }
                    sketch.shapes[si] = SketchShape::Path {
                        points: out,
                        closed: false,
                    };
                    clear_shape_refs(sketch, si);
                } else if seg == 0 {
                    let out = points[1..].to_vec();
                    if out.len() >= 2 {
                        sketch.shapes[si] = SketchShape::Path {
                            points: out,
                            closed: false,
                        };
                    } else {
                        sketch.remove_shape(si);
                    }
                    clear_shape_refs(sketch, si);
                } else if seg == n - 2 {
                    let mut out = points[..n - 1].to_vec();
                    if let Some(last) = out.last_mut() {
                        last.bulge = 0.0;
                    }
                    if out.len() >= 2 {
                        sketch.shapes[si] = SketchShape::Path {
                            points: out,
                            closed: false,
                        };
                    } else {
                        sketch.remove_shape(si);
                    }
                    clear_shape_refs(sketch, si);
                } else {
                    let mut left = points[..=seg].to_vec();
                    if let Some(last) = left.last_mut() {
                        last.bulge = 0.0;
                    }
                    let right = points[seg + 1..].to_vec();
                    sketch.shapes[si] = SketchShape::Path {
                        points: left,
                        closed: false,
                    };
                    if right.len() >= 2 {
                        sketch.shapes.push(SketchShape::Path {
                            points: right,
                            closed: false,
                        });
                    }
                    clear_shape_refs(sketch, si);
                }
                return Ok(true);
            }

            if cut_left {
                // Отрезается начало [0, t1], остаётся правый кусок [t1, 1].
                let p_cut = prim_eval(&prim, t1);
                let b_rem = sub_bulge(t1, 1.0);
                let head = PathPoint {
                    id: 0,
                    x: p_cut.x,
                    y: p_cut.y,
                    bulge: b_rem,
                    construction: orig_constr,
                    ..Default::default()
                };
                if !closed && seg == 0 {
                    if let SketchShape::Path {
                        points: ref mut pts,
                        ..
                    } = sketch.shapes[si]
                    {
                        pts[0].x = p_cut.x;
                        pts[0].y = p_cut.y;
                        pts[0].bulge = b_rem;
                    }
                } else if closed {
                    let mut out = Vec::with_capacity(n + 1);
                    out.push(head);
                    for k in 1..=n {
                        let mut pt = points[(seg + k) % n];
                        if k == n {
                            pt.bulge = 0.0;
                            pt.construction = false;
                        }
                        out.push(pt);
                    }
                    sketch.shapes[si] = SketchShape::Path {
                        points: out,
                        closed: false,
                    };
                    clear_shape_refs(sketch, si);
                } else {
                    let mut left = points[..=seg].to_vec();
                    if let Some(last) = left.last_mut() {
                        last.bulge = 0.0;
                    }
                    let mut right = Vec::with_capacity(n - seg);
                    right.push(head);
                    right.extend_from_slice(&points[seg + 1..]);
                    sketch.shapes[si] = SketchShape::Path {
                        points: left,
                        closed: false,
                    };
                    sketch.shapes.push(SketchShape::Path {
                        points: right,
                        closed: false,
                    });
                    clear_shape_refs(sketch, si);
                }
                return Ok(true);
            }

            if cut_right {
                // Отрезается хвост [t0, 1], остаётся левый кусок [0, t0].
                let p_cut = prim_eval(&prim, t0);
                let b_rem = sub_bulge(0.0, t0);
                let tail = PathPoint::new(p_cut);
                if !closed && seg == n - 2 {
                    if let SketchShape::Path {
                        points: ref mut pts,
                        ..
                    } = sketch.shapes[si]
                    {
                        pts[seg].bulge = b_rem;
                        pts[n - 1].x = p_cut.x;
                        pts[n - 1].y = p_cut.y;
                    }
                } else if closed {
                    let mut out = Vec::with_capacity(n + 1);
                    for k in 1..=n {
                        let mut pt = points[(seg + k) % n];
                        if k == n {
                            pt.bulge = b_rem;
                            pt.construction = orig_constr;
                        }
                        out.push(pt);
                    }
                    out.push(tail);
                    sketch.shapes[si] = SketchShape::Path {
                        points: out,
                        closed: false,
                    };
                    clear_shape_refs(sketch, si);
                } else {
                    let mut left = points[..=seg].to_vec();
                    left[seg].bulge = b_rem;
                    left.push(tail);
                    let right = points[seg + 1..].to_vec();
                    sketch.shapes[si] = SketchShape::Path {
                        points: left,
                        closed: false,
                    };
                    if right.len() >= 2 {
                        sketch.shapes.push(SketchShape::Path {
                            points: right,
                            closed: false,
                        });
                    }
                    clear_shape_refs(sketch, si);
                }
                return Ok(true);
            }

            // Вырезается середина сегмента [t0, t1]: остаются оба конца (до p1 и от p2).
            let p1 = prim_eval(&prim, t0);
            let p2 = prim_eval(&prim, t1);
            let b1 = sub_bulge(0.0, t0);
            let b2 = sub_bulge(t1, 1.0);
            let head = PathPoint {
                id: 0,
                x: p2.x,
                y: p2.y,
                bulge: b2,
                construction: orig_constr,
                ..Default::default()
            };
            let tail = PathPoint::new(p1);
            if closed {
                let mut out = Vec::with_capacity(n + 2);
                out.push(head);
                for k in 1..=n {
                    let mut pt = points[(seg + k) % n];
                    if k == n {
                        pt.bulge = b1;
                        pt.construction = orig_constr;
                    }
                    out.push(pt);
                }
                out.push(tail);
                sketch.shapes[si] = SketchShape::Path {
                    points: out,
                    closed: false,
                };
            } else {
                let mut left = points[..=seg].to_vec();
                left[seg].bulge = b1;
                left.push(tail);
                let mut right = Vec::with_capacity(n - seg);
                right.push(head);
                right.extend_from_slice(&points[seg + 1..]);
                sketch.shapes[si] = SketchShape::Path {
                    points: left,
                    closed: false,
                };
                sketch.shapes.push(SketchShape::Path {
                    points: right,
                    closed: false,
                });
            }
            clear_shape_refs(sketch, si);
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sketch::shape::PathPoint;

    #[test]
    fn overlapping_rects_split_into_three_regions() {
        let s = Sketch::new(
            Plane::TOP,
            vec![
                SketchShape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 20.0,
                    h: 10.0,
                },
                SketchShape::Rect {
                    x: 10.0,
                    y: 0.0,
                    w: 20.0,
                    h: 10.0,
                },
            ],
        );
        let regs = extract_regions(&s);
        assert_eq!(
            regs.len(),
            3,
            "два перекрывающихся прямоугольника дают 3 области: {:?}",
            regs.iter().map(|r| r.area).collect::<Vec<_>>()
        );
        let total: f64 = regs.iter().map(|r| r.area).sum();
        assert!(
            (total - 300.0).abs() < 0.5,
            "суммарная площадь 300, получено {total}"
        );
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(5.0, 5.0))));
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(15.0, 5.0))));
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(25.0, 5.0))));
    }

    #[test]
    fn circle_cut_by_line_splits_into_two_halves() {
        let s = Sketch::new(
            Plane::TOP,
            vec![
                SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 10.0,
                },
                SketchShape::Path {
                    points: vec![
                        PathPoint::new(DVec2::new(-15.0, 0.0)),
                        PathPoint::new(DVec2::new(15.0, 0.0)),
                    ],
                    closed: false,
                },
            ],
        );
        let regs = extract_regions(&s);
        assert_eq!(
            regs.len(),
            2,
            "круг, рассечённый линией с хвостами, даёт 2 полукруга"
        );
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(0.0, 5.0))));
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(0.0, -5.0))));
    }

    #[test]
    fn nested_rect_and_circle_create_ring_and_inner_circle() {
        let s = Sketch::new(
            Plane::TOP,
            vec![
                SketchShape::Rect {
                    x: -20.0,
                    y: -20.0,
                    w: 40.0,
                    h: 40.0,
                },
                SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 5.0,
                },
            ],
        );
        let regs = extract_regions(&s);
        assert_eq!(regs.len(), 2);
        let ring = regs.iter().find(|r| r.depth == 0).unwrap();
        let hole = regs.iter().find(|r| r.depth == 1).unwrap();
        assert!(!ring.contains_point(DVec2::ZERO), "центр в дырке кольца");
        assert!(ring.contains_point(DVec2::new(15.0, 0.0)));
        assert!(
            ring.contains_point(ring.anchor),
            "якорь кольца должен лежать строго внутри кольца"
        );
        assert!(hole.contains_point(DVec2::ZERO));
    }

    #[test]
    fn trim_crossing_lines_and_circle_arc() {
        // Два пересекающихся отрезка: обрезаем правый хвост горизонтального до вертикального (x = 10).
        let mut s = Sketch::new(
            Plane::TOP,
            vec![
                SketchShape::Path {
                    points: vec![
                        PathPoint::new(DVec2::new(0.0, 5.0)),
                        PathPoint::new(DVec2::new(25.0, 5.0)),
                    ],
                    closed: false,
                },
                SketchShape::Path {
                    points: vec![
                        PathPoint::new(DVec2::new(10.0, 0.0)),
                        PathPoint::new(DVec2::new(10.0, 15.0)),
                    ],
                    closed: false,
                },
            ],
        );
        assert!(trim_at(&mut s, DVec2::new(18.0, 5.0), 1.0).unwrap());
        let pts = s.shapes[0].points();
        assert!((pts[0] - DVec2::new(0.0, 5.0)).length() < 1e-6);
        assert!(
            (pts[1] - DVec2::new(10.0, 5.0)).length() < 1e-6,
            "обрезано до x=10: {pts:?}"
        );

        // Окружность пересечена горизонтальной линией y = 0: вырезаем верхнюю половину.
        let mut s2 = Sketch::new(
            Plane::TOP,
            vec![
                SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 10.0,
                },
                SketchShape::Path {
                    points: vec![
                        PathPoint::new(DVec2::new(-15.0, 0.0)),
                        PathPoint::new(DVec2::new(15.0, 0.0)),
                    ],
                    closed: false,
                },
            ],
        );
        assert!(trim_at(&mut s2, DVec2::new(0.0, 10.0), 1.0).unwrap());
        let SketchShape::Path { points, closed } = &s2.shapes[0] else {
            panic!("окружность должна стать дугой");
        };
        assert!(!closed && points.len() == 2 && points[0].bulge.abs() > 0.5);
        // Оставшаяся дуга проходит в нижней полуплоскости (y < 0).
        let mid = arc_mid(points[0].pos(), points[1].pos(), points[0].bulge);
        assert!((mid - DVec2::new(0.0, -10.0)).length() < 1e-5, "{mid:?}");

        // Прямоугольник, пересечённый линией x = 10: отрезаем правую половину верхней стороны -> контур открывается.
        let mut s3 = Sketch::new(
            Plane::TOP,
            vec![
                SketchShape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 20.0,
                    h: 10.0,
                },
                SketchShape::Path {
                    points: vec![
                        PathPoint::new(DVec2::new(10.0, -5.0)),
                        PathPoint::new(DVec2::new(10.0, 15.0)),
                    ],
                    closed: false,
                },
            ],
        );
        assert!(trim_at(&mut s3, DVec2::new(15.0, 10.0), 1.0).unwrap());
        assert!(!s3.shapes[0].is_closed());
    }
}
