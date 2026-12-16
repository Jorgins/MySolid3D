//! Треугольная сетка тела для отображения и быстрого поиска граней/рёбер под лучом.

use glam::{DVec2, DVec3};
use opencascade::primitives::Shape;

const MESH_TOLERANCE: f64 = 0.045;

/// Максимум треугольников в листе пространственного дерева.
const BVH_LEAF_MAX: usize = 8;

/// Точка на середине ломаной (по длине).
pub fn polyline_mid(pts: &[DVec3]) -> DVec3 {
    let total: f64 = pts.windows(2).map(|w| (w[1] - w[0]).length()).sum();
    let mut left = total * 0.5;
    for w in pts.windows(2) {
        let len = (w[1] - w[0]).length();
        if left <= len && len > 0.0 {
            return w[0] + (w[1] - w[0]) * (left / len);
        }
        left -= len;
    }
    pts.last().copied().unwrap_or(DVec3::ZERO)
}

/// Расстояние от точки `p` до ломаной `pts`.
pub fn polyline_distance(pts: &[DVec3], p: DVec3) -> f64 {
    pts.windows(2)
        .map(|w| {
            let d = w[1] - w[0];
            let len2 = d.length_squared();
            let t = if len2 < 1e-18 { 0.0 } else { ((p - w[0]).dot(d) / len2).clamp(0.0, 1.0) };
            (w[0] + d * t - p).length()
        })
        .fold(f64::INFINITY, f64::min)
}

/// Направление ребра (от начала к концу); у замкнутых и кривых рёбер без определённого направления — ноль.
pub fn polyline_dir(pts: &[DVec3]) -> DVec3 {
    match (pts.first(), pts.last()) {
        (Some(a), Some(b)) => (*b - *a).try_normalize().unwrap_or(DVec3::ZERO),
        _ => DVec3::ZERO,
    }
}

pub struct EdgeInfo {
    pub points: Vec<DVec3>,
    /// Точка на середине ребра — по ней ребро запоминается в операциях.
    pub mid: DVec3,
}

#[derive(Clone)]
pub struct FaceInfo {
    pub planar: bool,
    pub origin: DVec3,
    pub normal: DVec3,
    /// Середины рёбер, ограничивающих грань (швы самой грани не в счёт), — для скругления по граням.
    pub edges: Vec<DVec3>,
}

/// Узел ограничивающего дерева (BVH) для ускорения пересечения луча с треугольниками.
#[derive(Clone)]
struct BvhNode {
    min: DVec3,
    max: DVec3,
    /// Для листа: смещение и число треугольников в `tri_order`; для внутреннего узла: индекс левого потомка (`count == 0`, правый — `first + 1`).
    first: u32,
    count: u32,
}

#[derive(Clone, Copy)]
struct TriBounds {
    tri_idx: u32,
    min: DVec3,
    max: DVec3,
    centroid: DVec3,
}

/// Результат рассечения тела плоскостью: замкнутые контуры среза, упрощённые рёбра,
/// характерные точки для привязки и линии диагональной штриховки под 45°.
#[derive(Clone, Default)]
pub struct PlaneSection {
    pub contours: Vec<Vec<DVec2>>,
    pub edges: Vec<(DVec2, DVec2)>,
    pub vertices: Vec<DVec2>,
    pub midpoints: Vec<DVec2>,
    pub hatch_lines: Vec<(DVec2, DVec2)>,
}

/// Треугольная сетка тела для отображения и выбора граней.
#[derive(Default)]
pub struct RenderMesh {
    /// На вершину: позиция (3), нормаль (3), номер грани (1).
    pub vertices: Vec<f32>,
    pub indices: Vec<u32>,
    /// Отрезки рёбер: по две точки (x, y, z) на отрезок.
    pub edge_lines: Vec<f32>,
    pub faces: Vec<FaceInfo>,
    pub edges: Vec<EdgeInfo>,
    pub bounds: Option<(DVec3, DVec3)>,
    bvh: Vec<BvhNode>,
    tri_order: Vec<u32>,
}

impl RenderMesh {
    /// Строит сетку показа из B-Rep тела за один проход тесселяции.
    pub fn from_shape(shape: &Shape) -> RenderMesh {
        Self::from_shape_with_tolerance(shape, MESH_TOLERANCE)
    }

    /// Строит сетку показа из B-Rep тела с заданным допуском тесселяции (мм).
    pub fn from_shape_with_tolerance(shape: &Shape, tolerance: f64) -> RenderMesh {
        let mut out = RenderMesh::default();
        let Ok(face_meshes) = shape.mesh_faces_with_tolerance(tolerance) else {
            return out;
        };

        let mut min = DVec3::splat(f64::INFINITY);
        let mut max = DVec3::splat(f64::NEG_INFINITY);

        for fm in face_meshes {
            if fm.indices.is_empty() {
                continue;
            }
            let face_id = out.faces.len();
            let base = (out.vertices.len() / 7) as u32;
            let tri_normal = |t: &[usize]| {
                let (a, b, c) = (fm.vertices[t[0]], fm.vertices[t[1]], fm.vertices[t[2]]);
                (b - a).cross(c - a)
            };

            let mut normals = fm.normals;
            if normals.len() != fm.vertices.len() {
                // Нормали от ядра не получены — считаем по треугольникам.
                normals = vec![DVec3::ZERO; fm.vertices.len()];
                for t in fm.indices.chunks_exact(3) {
                    let n = tri_normal(t);
                    for &i in t {
                        normals[i] += n;
                    }
                }
            } else if let Some(t) =
                fm.indices.chunks_exact(3).find(|t| tri_normal(t).length_squared() > 1e-18)
            {
                // Нормали ядра не учитывают ориентацию грани — сверяем с обходом треугольника.
                if normals[t[0]].dot(tri_normal(t)) < 0.0 {
                    normals.iter_mut().for_each(|n| *n = -*n);
                }
            }
            let normals: Vec<DVec3> = normals.iter().map(|n| n.normalize_or_zero()).collect();

            let first = normals[0];
            let planar = normals.iter().all(|n| n.dot(first) > 1.0 - 1e-6);
            let mut edges: Vec<DVec3> = Vec::new();
            let mut seams = Vec::new();
            for edge in Shape::from(&fm.face).edges() {
                let pts: Vec<DVec3> = edge.approximation_segments().collect();
                let length: f64 = pts.windows(2).map(|w| (w[1] - w[0]).length()).sum();
                if length < 1e-6 {
                    continue;
                }
                let mid = polyline_mid(&pts);
                // Шов (например, у цилиндра) встречается в контуре грани дважды.
                match edges.iter().position(|e| (*e - mid).length() < 1e-6) {
                    Some(_) => seams.push(mid),
                    None => edges.push(mid),
                }
            }
            edges.retain(|e| !seams.iter().any(|s| (*s - *e).length() < 1e-6));
            out.faces.push(FaceInfo { planar, origin: fm.face.center_of_mass(), normal: first, edges });

            for (p, n) in fm.vertices.iter().zip(&normals) {
                min = min.min(*p);
                max = max.max(*p);
                out.vertices.extend([p.x as f32, p.y as f32, p.z as f32]);
                out.vertices.extend([n.x as f32, n.y as f32, n.z as f32]);
                out.vertices.push(face_id as f32);
            }
            out.indices.extend(fm.indices.iter().map(|&i| base + i as u32));
        }

        // Получаем топологически уникальные рёбра напрямую через карту OpenCascade.
        for edge in shape.unique_edges() {
            let pts: Vec<DVec3> = edge.approximation_segments().collect();
            if pts.len() < 2 {
                continue;
            }
            let mid = polyline_mid(&pts);
            out.edges.push(EdgeInfo { points: pts.clone(), mid });
            for w in pts.windows(2) {
                for p in w {
                    out.edge_lines.extend([p.x as f32, p.y as f32, p.z as f32]);
                }
            }
        }

        if min.x.is_finite() {
            out.bounds = Some((min, max));
        }
        out.build_bvh();
        out
    }

    /// Возвращает матрицу поворота и вектор смещения для импортированных граней SolidWorks.
    fn sld_transform(offset: [f64; 3], rotate_deg: [f64; 3]) -> (glam::DMat3, DVec3) {
        let rot = glam::DMat3::from_rotation_z(rotate_deg[2].to_radians())
            * glam::DMat3::from_rotation_y(rotate_deg[1].to_radians())
            * glam::DMat3::from_rotation_x(rotate_deg[0].to_radians());
        (rot, DVec3::from_array(offset))
    }

    /// Сшивает вершины граней SolidWorks (с допуском 0,001 мм) для построения B-Rep формы.
    pub fn sld_welded_mesh(
        faces: &[crate::sldprt::FacePatch],
        offset: [f64; 3],
        rotate_deg: [f64; 3],
    ) -> (Vec<DVec3>, Vec<[usize; 3]>) {
        let (rot, off) = Self::sld_transform(offset, rotate_deg);
        let mut ids = std::collections::HashMap::<[i64; 3], usize>::new();
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        for patch in faces {
            let remap: Vec<usize> = patch
                .vertices
                .iter()
                .map(|p| {
                    let v = rot * DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64) + off;
                    let k = [(v.x * 1e3).round() as i64, (v.y * 1e3).round() as i64, (v.z * 1e3).round() as i64];
                    *ids.entry(k).or_insert_with(|| {
                        let idx = verts.len();
                        verts.push(v);
                        idx
                    })
                })
                .collect();
            for &[a, b, c] in &patch.triangles {
                let (ia, ib, ic) = (a as usize, b as usize, c as usize);
                if ia < remap.len() && ib < remap.len() && ic < remap.len() {
                    let (ra, rb, rc) = (remap[ia], remap[ib], remap[ic]);
                    if ra != rb && rb != rc && ra != rc {
                        tris.push([ra, rb, rc]);
                    }
                }
            }
        }
        (verts, tris)
    }

    /// Строит гладкую сетку показа напрямую из B-Rep граней SolidWorks (с сохранением плоских граней и границ).
    pub fn from_sld_faces(
        faces: &[crate::sldprt::FacePatch],
        offset: [f64; 3],
        rotate_deg: [f64; 3],
    ) -> RenderMesh {
        let mut out = RenderMesh::default();
        let (rot, off) = Self::sld_transform(offset, rotate_deg);
        let qkey = |p: DVec3| -> [i64; 3] {
            [(p.x * 1e3).round() as i64, (p.y * 1e3).round() as i64, (p.z * 1e3).round() as i64]
        };

        let mut min = DVec3::splat(f64::INFINITY);
        let mut max = DVec3::splat(f64::NEG_INFINITY);
        let mut seen_edges = std::collections::HashSet::<([i64; 3], [i64; 3])>::new();

        for patch in faces {
            if patch.vertices.is_empty() || patch.triangles.is_empty() {
                continue;
            }
            let face_id = out.faces.len();
            let base = (out.vertices.len() / 7) as u32;
            let pts_w: Vec<DVec3> = patch
                .vertices
                .iter()
                .map(|p| rot * DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64) + off)
                .collect();
            let norms_w: Vec<DVec3> = patch
                .normals
                .iter()
                .map(|n| (rot * DVec3::new(n[0] as f64, n[1] as f64, n[2] as f64)).normalize_or_zero())
                .collect();

            let mut valid_tris = Vec::with_capacity(patch.triangles.len());
            let mut centroid_sum = DVec3::ZERO;
            let mut area_sum = 0.0;
            let mut edge_counts = std::collections::HashMap::<([i64; 3], [i64; 3]), (usize, DVec3, DVec3)>::new();

            for &[a, b, c] in &patch.triangles {
                let (ia, ib, ic) = (a as usize, b as usize, c as usize);
                if ia >= pts_w.len() || ib >= pts_w.len() || ic >= pts_w.len() || ia == ib || ib == ic || ia == ic {
                    continue;
                }
                let (pa, pb, pc) = (pts_w[ia], pts_w[ib], pts_w[ic]);
                let area = (pb - pa).cross(pc - pa).length();
                if area < 1e-12 {
                    continue;
                }
                centroid_sum += ((pa + pb + pc) / 3.0) * area;
                area_sum += area;
                valid_tris.push([ia as u32, ib as u32, ic as u32]);
                for (p0, p1) in [(pa, pb), (pb, pc), (pc, pa)] {
                    let (k0, k1) = (qkey(p0), qkey(p1));
                    if k0 == k1 {
                        continue;
                    }
                    let (ek, e_pts) = if k0 <= k1 { ((k0, k1), (p0, p1)) } else { ((k1, k0), (p1, p0)) };
                    edge_counts
                        .entry(ek)
                        .and_modify(|e| e.0 += 1)
                        .or_insert((1, e_pts.0, e_pts.1));
                }
            }
            if valid_tris.is_empty() {
                continue;
            }

            let first_n = norms_w.first().copied().unwrap_or(DVec3::Z);
            let planar = !norms_w.is_empty() && norms_w.iter().all(|n| n.dot(first_n) > 1.0 - 1e-4);
            let origin = if area_sum > 1e-12 { centroid_sum / area_sum } else { pts_w[0] };

            let mut face_edges = Vec::new();
            for (ek, (count, p0, p1)) in edge_counts {
                if count == 1 {
                    let mid = (p0 + p1) * 0.5;
                    face_edges.push(mid);
                    if seen_edges.insert(ek) {
                        out.edges.push(EdgeInfo { points: vec![p0, p1], mid });
                        for q in [p0, p1] {
                            out.edge_lines.extend([q.x as f32, q.y as f32, q.z as f32]);
                        }
                    }
                }
            }
            out.faces.push(FaceInfo { planar, origin, normal: first_n, edges: face_edges });

            for (idx, &p) in pts_w.iter().enumerate() {
                let n = norms_w.get(idx).copied().unwrap_or(first_n);
                min = min.min(p);
                max = max.max(p);
                out.vertices.extend([p.x as f32, p.y as f32, p.z as f32]);
                out.vertices.extend([n.x as f32, n.y as f32, n.z as f32]);
                out.vertices.push(face_id as f32);
            }
            for [a, b, c] in valid_tris {
                out.indices.extend([base + a, base + b, base + c]);
            }
        }

        if min.x.is_finite() {
            out.bounds = Some((min, max));
        }
        out.build_bvh();
        out
    }

    fn build_bvh(&mut self) {
        let tri_count = self.indices.len() / 3;
        if tri_count == 0 {
            return;
        }
        let mut tris: Vec<TriBounds> = (0..tri_count)
            .map(|ti| {
                let base = ti * 3;
                let a = self.position(self.indices[base]);
                let b = self.position(self.indices[base + 1]);
                let c = self.position(self.indices[base + 2]);
                TriBounds {
                    tri_idx: ti as u32,
                    min: a.min(b).min(c),
                    max: a.max(b).max(c),
                    centroid: (a + b + c) / 3.0,
                }
            })
            .collect();

        self.bvh.reserve(tri_count * 2);
        // Корень кладём первым (индекс 0).
        self.bvh.push(BvhNode { min: DVec3::ZERO, max: DVec3::ZERO, first: 0, count: 0 });
        self.build_bvh_node(0, &mut tris, 0);
        self.tri_order = tris.into_iter().map(|t| t.tri_idx).collect();
    }

    fn build_bvh_node(&mut self, node_idx: usize, tris: &mut [TriBounds], start_offset: usize) {
        let mut min = DVec3::splat(f64::INFINITY);
        let mut max = DVec3::splat(f64::NEG_INFINITY);
        let mut c_min = DVec3::splat(f64::INFINITY);
        let mut c_max = DVec3::splat(f64::NEG_INFINITY);
        for t in tris.iter() {
            min = min.min(t.min);
            max = max.max(t.max);
            c_min = c_min.min(t.centroid);
            c_max = c_max.max(t.centroid);
        }
        self.bvh[node_idx].min = min;
        self.bvh[node_idx].max = max;

        if tris.len() <= BVH_LEAF_MAX {
            self.bvh[node_idx].first = start_offset as u32;
            self.bvh[node_idx].count = tris.len() as u32;
            return;
        }

        let extent = c_max - c_min;
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0
        } else if extent.y >= extent.z {
            1
        } else {
            2
        };
        let split_coord = 0.5 * (c_min[axis] + c_max[axis]);
        if (c_max[axis] - c_min[axis]) <= 1e-12 {
            self.bvh[node_idx].first = start_offset as u32;
            self.bvh[node_idx].count = tris.len() as u32;
            return;
        }

        let mut left = 0usize;
        let mut right = tris.len();
        while left < right {
            if tris[left].centroid[axis] < split_coord {
                left += 1;
            } else {
                right -= 1;
                tris.swap(left, right);
            }
        }
        if left == 0 || left == tris.len() {
            left = tris.len() / 2;
        }

        let left_child = self.bvh.len();
        self.bvh.push(BvhNode { min: DVec3::ZERO, max: DVec3::ZERO, first: 0, count: 0 });
        self.bvh.push(BvhNode { min: DVec3::ZERO, max: DVec3::ZERO, first: 0, count: 0 });
        self.bvh[node_idx].first = left_child as u32;
        self.bvh[node_idx].count = 0;

        let (l_slice, r_slice) = tris.split_at_mut(left);
        self.build_bvh_node(left_child, l_slice, start_offset);
        self.build_bvh_node(left_child + 1, r_slice, start_offset + left);
    }

    /// Ребро, проходящее через точку (так рёбра запоминаются в скруглениях и фасках).
    pub fn edge_at(&self, point: DVec3) -> Option<usize> {
        self.edges.iter().position(|e| polyline_distance(&e.points, point) < 0.01)
    }

    /// Число рёбер сетки, к которым примыкает нечётное число треугольников, — признак разрыва
    /// поверхности. (Чётное число больше двух даёт безвредный шов грани, касающейся самой себя.)
    #[cfg(test)]
    pub fn torn_edges(&self) -> usize {
        let key = |v: u32| {
            let p = self.position(v);
            [(p.x * 1e3).round() as i64, (p.y * 1e3).round() as i64, (p.z * 1e3).round() as i64]
        };
        let mut count = std::collections::HashMap::new();
        for t in self.indices.chunks_exact(3) {
            for k in 0..3 {
                let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
                if a != b {
                    *count.entry((a.min(b), a.max(b))).or_insert(0usize) += 1;
                }
            }
        }
        count.values().filter(|&&c| c % 2 == 1).count()
    }

    fn position(&self, vertex: u32) -> DVec3 {
        let i = vertex as usize * 7;
        DVec3::new(self.vertices[i] as f64, self.vertices[i + 1] as f64, self.vertices[i + 2] as f64)
    }

    /// Ближайшая грань, которую пересекает луч.
    #[cfg(test)]
    pub fn pick(&self, origin: DVec3, dir: DVec3) -> Option<usize> {
        self.pick_hit(origin, dir).map(|(face, _)| face)
    }

    /// Проверяет пересечение луча с треугольником по индексу `tri_idx`.
    #[inline]
    fn intersect_triangle(&self, tri_idx: usize, origin: DVec3, dir: DVec3) -> Option<(f64, usize)> {
        let base = tri_idx * 3;
        let i0 = self.indices[base];
        let a = self.position(i0);
        let b = self.position(self.indices[base + 1]);
        let c = self.position(self.indices[base + 2]);
        let (e1, e2) = (b - a, c - a);
        let p = dir.cross(e2);
        let det = e1.dot(p);
        if det.abs() < 1e-12 {
            return None;
        }
        let s = origin - a;
        let u = s.dot(p) / det;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let q = s.cross(e1);
        let v = dir.dot(q) / det;
        if v < 0.0 || u + v > 1.0 {
            return None;
        }
        let t = e2.dot(q) / det;
        // Только впереди начала луча: позади лежащее не «закрывает» точку.
        if t <= 0.0 {
            return None;
        }
        let face = self.vertices[i0 as usize * 7 + 6] as usize;
        Some((t, face))
    }

    /// Ближайшая грань под лучом и расстояние до неё вдоль луча (с ускорением по BVH).
    pub fn pick_hit(&self, origin: DVec3, dir: DVec3) -> Option<(usize, f64)> {
        if self.bvh.is_empty() {
            let mut best: Option<(f64, usize)> = None;
            for ti in 0..(self.indices.len() / 3) {
                if let Some((t, face)) = self.intersect_triangle(ti, origin, dir) {
                    if best.is_none_or(|(bt, _)| t < bt) {
                        best = Some((t, face));
                    }
                }
            }
            return best.map(|(t, face)| (face, t));
        }

        let mut best_t = f64::INFINITY;
        let mut best_face = None;
        let mut stack = [0usize; 64];
        let mut sp = 0usize;
        if ray_aabb_hit(origin, dir, self.bvh[0].min, self.bvh[0].max, best_t).is_some() {
            stack[0] = 0;
            sp = 1;
        }
        while sp > 0 {
            sp -= 1;
            let node = &self.bvh[stack[sp]];
            if node.count > 0 {
                let end = (node.first + node.count) as usize;
                for &ti in &self.tri_order[node.first as usize..end] {
                    if let Some((t, face)) = self.intersect_triangle(ti as usize, origin, dir) {
                        if t < best_t {
                            best_t = t;
                            best_face = Some(face);
                        }
                    }
                }
            } else {
                let left = node.first as usize;
                let right = left + 1;
                let tl = ray_aabb_hit(origin, dir, self.bvh[left].min, self.bvh[left].max, best_t);
                let tr = ray_aabb_hit(origin, dir, self.bvh[right].min, self.bvh[right].max, best_t);
                match (tl, tr) {
                    (Some(dl), Some(dr)) => {
                        // Ближний потомок кладём последним, чтобы достать его из стека первым.
                        if dl <= dr {
                            if sp + 2 <= stack.len() {
                                stack[sp] = right;
                                stack[sp + 1] = left;
                                sp += 2;
                            }
                        } else if sp + 2 <= stack.len() {
                            stack[sp] = left;
                            stack[sp + 1] = right;
                            sp += 2;
                        }
                    }
                    (Some(_), None) => {
                        if sp < stack.len() {
                            stack[sp] = left;
                            sp += 1;
                        }
                    }
                    (None, Some(_)) => {
                        if sp < stack.len() {
                            stack[sp] = right;
                            sp += 1;
                        }
                    }
                    (None, None) => {}
                }
            }
        }
        best_face.map(|face| (face, best_t))
    }

    /// Вычисляет контур пересечения сетки с плоскостью `(origin, x_axis, y_axis)` и штриховку среза.
    /// Плоскости, которые только касаются внешней грани без прохода сквозь объём, дают пустой результат.
    pub fn slice_plane(&self, origin: DVec3, x_axis: DVec3, y_axis: DVec3) -> PlaneSection {
        let mut out = PlaneSection::default();
        if self.indices.is_empty() {
            return out;
        }
        let normal = x_axis.cross(y_axis).normalize_or_zero();
        if normal.length_squared() < 1e-12 {
            return out;
        }
        if let Some((bmin, bmax)) = self.bounds {
            let mut dmin = f64::INFINITY;
            let mut dmax = f64::NEG_INFINITY;
            for sx in [bmin.x, bmax.x] {
                for sy in [bmin.y, bmax.y] {
                    for sz in [bmin.z, bmax.z] {
                        let d = (DVec3::new(sx, sy, sz) - origin).dot(normal);
                        dmin = dmin.min(d);
                        dmax = dmax.max(d);
                    }
                }
            }
            if dmin >= -1e-4 || dmax <= 1e-4 {
                return out;
            }
        }

        let pos_contours = self.slice_contours_at(origin, x_axis, y_axis, normal, 0.0005);
        if pos_contours.is_empty() {
            return out;
        }
        let neg_contours = self.slice_contours_at(origin, x_axis, y_axis, normal, -0.0005);
        if neg_contours.is_empty() {
            return out;
        }

        // Оставляем только области, где тело есть по обе стороны плоскости (настоящий срез объёма).
        let mut accepted_outer = Vec::new();
        for (idx, poly) in pos_contours.iter().enumerate() {
            let depth_pos = count_enclosing_poly(idx, &pos_contours);
            if depth_pos % 2 == 0 {
                if let Some(probe) = contour_material_probe(idx, poly, &pos_contours) {
                    if point_in_even_odd(probe, &neg_contours) {
                        accepted_outer.push(idx);
                    }
                }
            }
        }
        if accepted_outer.is_empty() {
            return out;
        }
        for (idx, poly) in pos_contours.into_iter().enumerate() {
            if accepted_outer.contains(&idx) {
                out.contours.push(poly);
            } else if let Some(&pt) = poly.first() {
                // Внутренние отверстия (дырки), лежащие внутри принятых внешних контуров.
                let inside_accepted = out.contours.iter().filter(|c| point_in_poly(pt, c)).count();
                if inside_accepted % 2 == 1 {
                    out.contours.push(poly);
                }
            }
        }
        if out.contours.is_empty() {
            return out;
        }

        // Извлекаем упрощённые рёбра, углы, середины сторон и пересечения 3D-рёбер тела с плоскостью.
        let push_unique = |list: &mut Vec<DVec2>, p: DVec2| {
            if list.iter().all(|q| (*q - p).length_squared() > 1e-6) {
                list.push(p);
            }
        };
        for poly in &out.contours {
            let n = poly.len();
            if n < 3 {
                continue;
            }
            let smooth_curve = n > 16;
            for i in 0..n {
                let prev = poly[(i + n - 1) % n];
                let cur = poly[i];
                let next = poly[(i + 1) % n];
                let edge_len = (next - cur).length();
                if edge_len > 1e-5 {
                    out.edges.push((cur, next));
                }
                let d0 = (cur - prev).normalize_or_zero();
                let d1 = (next - cur).normalize_or_zero();
                let sharp = !smooth_curve || d0.dot(d1) < 0.97;
                if sharp {
                    push_unique(&mut out.vertices, cur);
                }
                if edge_len > 0.2 && (!smooth_curve || edge_len > 2.0) {
                    push_unique(&mut out.midpoints, (cur + next) * 0.5);
                }
            }
            // Если замкнутый контур близок к окружности — добавляем её центр и 4 квадранта для удобной привязки.
            if n >= 16 {
                let c = poly.iter().copied().sum::<DVec2>() / n as f64;
                let rs: Vec<f64> = poly.iter().map(|p| (*p - c).length()).collect();
                let r_avg = rs.iter().sum::<f64>() / n as f64;
                if r_avg > 0.2 && rs.iter().all(|&r| (r - r_avg).abs() < 0.08f64.max(r_avg * 0.015)) {
                    push_unique(&mut out.vertices, c);
                    for q in [
                        c + DVec2::new(r_avg, 0.0),
                        c - DVec2::new(r_avg, 0.0),
                        c + DVec2::new(0.0, r_avg),
                        c - DVec2::new(0.0, r_avg),
                    ] {
                        push_unique(&mut out.vertices, q);
                    }
                }
            }
        }
        // Пересечения явных 3D-рёбер тела с плоскостью (швы и рёбра дают точные точки привязки).
        for edge in &self.edges {
            for w in edge.points.windows(2) {
                let da = (w[0] - origin).dot(normal);
                let db = (w[1] - origin).dot(normal);
                if (da > 1e-6 && db < -1e-6) || (da < -1e-6 && db > 1e-6) {
                    let t = da / (da - db);
                    let p3 = w[0] + (w[1] - w[0]) * t;
                    let p2 = DVec2::new((p3 - origin).dot(x_axis), (p3 - origin).dot(y_axis));
                    push_unique(&mut out.vertices, p2);
                }
            }
        }

        // Лёгкая диагональная штриховка под 45° по правилу even-odd (дырки остаются не заштрихованными).
        out.hatch_lines = build_hatch(&out.contours);
        out
    }

    fn slice_contours_at(
        &self,
        origin: DVec3,
        x_axis: DVec3,
        y_axis: DVec3,
        normal: DVec3,
        offset: f64,
    ) -> Vec<Vec<DVec2>> {
        let mut segs: Vec<(DVec2, DVec2)> = Vec::new();
        let vertex = |vi: usize| -> DVec3 {
            let k = vi * 7;
            DVec3::new(self.vertices[k] as f64, self.vertices[k + 1] as f64, self.vertices[k + 2] as f64)
        };
        let to_2d = |p: DVec3| -> DVec2 {
            let v = p - origin;
            DVec2::new(v.dot(x_axis), v.dot(y_axis))
        };
        for tri in self.indices.chunks_exact(3) {
            let vs = [vertex(tri[0] as usize), vertex(tri[1] as usize), vertex(tri[2] as usize)];
            let ds = vs.map(|p| {
                let d = (p - origin).dot(normal) - offset;
                if d.abs() < 1e-8 { 1e-7 } else { d }
            });
            let pos = ds.iter().filter(|&&d| d > 0.0).count();
            if pos == 0 || pos == 3 {
                continue;
            }
            let mut hits = [DVec2::ZERO; 2];
            let mut count = 0usize;
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                if (ds[a] > 0.0) != (ds[b] > 0.0) {
                    let t = ds[a] / (ds[a] - ds[b]);
                    let p = vs[a] + (vs[b] - vs[a]) * t;
                    hits[count] = to_2d(p);
                    count += 1;
                    if count == 2 {
                        break;
                    }
                }
            }
            if count == 2 && (hits[1] - hits[0]).length_squared() > 1e-10 {
                segs.push((hits[0], hits[1]));
            }
        }
        stitch_section_segments(&segs)
    }
}

/// Сшивает неупорядоченные отрезки пересечения в замкнутые упрощённые 2D-полигоны.
fn stitch_section_segments(segs: &[(DVec2, DVec2)]) -> Vec<Vec<DVec2>> {
    let mut used = vec![false; segs.len()];
    let mut out = Vec::new();
    let tol = 0.05;
    for start in 0..segs.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut chain = vec![segs[start].0, segs[start].1];
        loop {
            let head = chain[0];
            let tail = *chain.last().unwrap();
            if chain.len() >= 3 && (tail - head).length() < 1e-4 {
                break;
            }
            // Ищем ближайший неиспользованный отрезок к концу цепочки `tail`.
            let mut best: Option<(f64, usize, bool)> = None;
            for (i, &(a, b)) in segs.iter().enumerate() {
                if used[i] {
                    continue;
                }
                let da = (a - tail).length();
                if da < tol && best.is_none_or(|(bd, _, _)| da < bd) {
                    best = Some((da, i, true));
                }
                let db = (b - tail).length();
                if db < tol && best.is_none_or(|(bd, _, _)| db < bd) {
                    best = Some((db, i, false));
                }
            }
            let Some((dist, i, forward)) = best else {
                break;
            };
            // Если замыкание на начало ближе или сравнимо, и уже набрали >= 3 точек — закрываем цикл.
            if chain.len() >= 3 && (tail - head).length() <= dist + 1e-5 && (tail - head).length() < tol {
                break;
            }
            used[i] = true;
            let next_pt = if forward { segs[i].1 } else { segs[i].0 };
            if (next_pt - tail).length() > 1e-5 {
                chain.push(next_pt);
            }
        }
        if chain.len() >= 3 && (*chain.last().unwrap() - chain[0]).length() < tol {
            if (*chain.last().unwrap() - chain[0]).length() < 0.05 {
                chain.pop();
            }
            let simplified = simplify_collinear(&chain);
            if simplified.len() >= 3 && polygon_area(&simplified).abs() > 1e-4 {
                out.push(simplified);
            }
        }
    }
    out
}

fn simplify_collinear(pts: &[DVec2]) -> Vec<DVec2> {
    let mut cur = pts.to_vec();
    let mut changed = true;
    while changed && cur.len() > 3 {
        changed = false;
        let n = cur.len();
        let mut next = Vec::with_capacity(n);
        for i in 0..n {
            let a = cur[(i + n - 1) % n];
            let p = cur[i];
            let b = cur[(i + 1) % n];
            let ab = b - a;
            let len = ab.length();
            let dist = if len > 1e-9 { ((p - a).perp_dot(ab) / len).abs() } else { (p - a).length() };
            if dist < 2e-4 && (p - a).dot(ab) >= -1e-6 && (b - p).dot(ab) >= -1e-6 {
                changed = true;
            } else {
                next.push(p);
            }
        }
        cur = next;
    }
    cur
}

fn polygon_area(pts: &[DVec2]) -> f64 {
    let n = pts.len();
    let mut s = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        s += a.x * b.y - b.x * a.y;
    }
    0.5 * s
}

fn point_in_poly(p: DVec2, poly: &[DVec2]) -> bool {
    let n = poly.len();
    let mut inside = false;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a.y > p.y) != (b.y > p.y) {
            let x_int = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if p.x < x_int {
                inside = !inside;
            }
        }
    }
    inside
}

fn point_in_even_odd(p: DVec2, polys: &[Vec<DVec2>]) -> bool {
    polys.iter().filter(|poly| point_in_poly(p, poly)).count() % 2 == 1
}

fn count_enclosing_poly(idx: usize, polys: &[Vec<DVec2>]) -> usize {
    let Some(pt) = polys[idx].first().copied() else { return 0 };
    polys
        .iter()
        .enumerate()
        .filter(|(i, poly)| *i != idx && point_in_poly(pt, poly))
        .count()
}

/// Находит точку строго внутри материала внешнего контура `poly` (не попадающую в его внутренние дырки).
fn contour_material_probe(idx: usize, poly: &[DVec2], all_polys: &[Vec<DVec2>]) -> Option<DVec2> {
    let n = poly.len();
    if n < 3 {
        return None;
    }
    let (mut ymin, mut ymax) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in poly {
        ymin = ymin.min(p.y);
        ymax = ymax.max(p.y);
    }
    for frac in [0.5, 0.37, 0.63, 0.23, 0.77, 0.13, 0.87] {
        let y = ymin + (ymax - ymin) * frac;
        let mut xs = Vec::new();
        for p_poly in all_polys {
            let m = p_poly.len();
            for i in 0..m {
                let a = p_poly[i];
                let b = p_poly[(i + 1) % m];
                if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
                    xs.push(a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y));
                }
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for pair in xs.chunks_exact(2) {
            if pair[1] - pair[0] > 1e-6 {
                let cand = DVec2::new((pair[0] + pair[1]) * 0.5, y);
                if count_enclosing_poly(idx, all_polys) % 2 == 0 && point_in_poly(cand, poly) {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn build_hatch(contours: &[Vec<DVec2>]) -> Vec<(DVec2, DVec2)> {
    let mut out = Vec::new();
    let (mut umin, mut umax) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut vmin, mut vmax) = (f64::INFINITY, f64::NEG_INFINITY);
    let rot: Vec<Vec<DVec2>> = contours
        .iter()
        .map(|poly| {
            poly.iter()
                .map(|p| {
                    let u = p.x + p.y;
                    let v = p.y - p.x;
                    umin = umin.min(u);
                    umax = umax.max(u);
                    vmin = vmin.min(v);
                    vmax = vmax.max(v);
                    DVec2::new(u, v)
                })
                .collect()
        })
        .collect();
    if !umin.is_finite() || (umax - umin).max(vmax - vmin) < 1e-4 {
        return out;
    }
    let span = (umax - umin).max(vmax - vmin);
    let step = (span / 26.0).clamp(1.2, 18.0);
    let mut v = vmin + step * 0.5;
    while v < vmax {
        let mut xs = Vec::new();
        for poly in &rot {
            let n = poly.len();
            for i in 0..n {
                let a = poly[i];
                let b = poly[(i + 1) % n];
                if (a.y <= v && b.y > v) || (b.y <= v && a.y > v) {
                    xs.push(a.x + (v - a.y) * (b.x - a.x) / (b.y - a.y));
                }
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for pair in xs.chunks_exact(2) {
            if pair[1] - pair[0] > 1e-4 {
                let a = DVec2::new((pair[0] - v) * 0.5, (pair[0] + v) * 0.5);
                let b = DVec2::new((pair[1] - v) * 0.5, (pair[1] + v) * 0.5);
                out.push((a, b));
            }
        }
        v += step;
    }
    out
}

/// Проверка пересечения луча с параллелепипедом (возвращает минимальное положительное расстояние входа или `0.0`, если луч начинается внутри).
#[inline]
fn ray_aabb_hit(origin: DVec3, dir: DVec3, min: DVec3, max: DVec3, max_t: f64) -> Option<f64> {
    let mut tmin = 0.0f64;
    let mut tmax = max_t;
    for axis in 0..3 {
        let d = dir[axis];
        let o = origin[axis];
        if d.abs() < 1e-15 {
            if o < min[axis] || o > max[axis] {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut t0 = (min[axis] - o) * inv;
            let mut t1 = (max[axis] - o) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmin > tmax {
                return None;
            }
        }
    }
    Some(tmin)
}
