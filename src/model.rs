//! Параметрическая модель детали: дерево построения и его пересчёт в тело.

pub use crate::mesh::RenderMesh;
use crate::mesh::{polyline_dir, polyline_distance, polyline_mid};
pub use crate::sketch::{
    arc_center, arc_mid, bulge_through, segment_points, BodyRef, Dim, DimMode, DimRef, PathPoint, Pick, Plane,
    Relation, RevolveAxis, Sketch, SketchImage, SketchShape, SketchSupport, BODY, BODY_CANDIDATE,
    EXT_ARC_CENTER_BASE, EXT_MID_BASE, EXT_QUAD_BASE, MIN_SIZE,
};
use glam::{DVec2, DVec3};
use opencascade::primitives::{Edge, Shape};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::io::Write;
use std::rc::Rc;
use std::sync::Arc;

const THROUGH_ALL: f64 = 10_000.0;
/// Для проверки целостности поверхности хватает грубой сетки — она строится заметно быстрее.
const TORN_CHECK_TOLERANCE: f64 = 0.08;
/// Насколько может сместиться центр грани, чтобы она считалась той же самой.
const FACE_MATCH: f64 = 0.05;

struct HashWriter(DefaultHasher);

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn hash_serde<T: Serialize>(value: &T) -> u64 {
    let mut hw = HashWriter(DefaultHasher::new());
    let _ = serde_json::to_writer(&mut hw, value);
    hw.0.finish()
}

/// Склеивает фигуры попарно (дерево), чтобы каждая склейка работала с небольшими телами.
fn fuse_all(mut shapes: Vec<Shape>) -> Option<Shape> {
    while shapes.len() > 1 {
        let mut next = Vec::with_capacity(shapes.len() / 2 + 1);
        let mut it = shapes.into_iter();
        while let Some(a) = it.next() {
            match it.next() {
                Some(b) => next.push(a.union(&b).shape),
                None => next.push(a),
            }
        }
        shapes = next;
    }
    shapes.pop()
}

/// Способ задания вспомогательной плоскости в 3D-пространстве.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlaneDef {
    /// По трём неколлинеарным точкам: первая — начало координат, направление на вторую — ось X.
    ThreePoints([DVec3; 3]),
    /// По точке и прямой линии (двум концам отрезка/ребра).
    PointAndLine { point: DVec3, line_a: DVec3, line_b: DVec3 },
}

fn default_true() -> bool {
    true
}

/// Вспомогательная плоскость для создания эскизов под произвольным углом или смещением.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DatumPlane {
    pub plane: Plane,
    pub def: PlaneDef,
    #[serde(default = "default_true")]
    pub visible: bool,
}

impl DatumPlane {
    /// Вычисляет ортонормированный базис плоскости по заданию `def`.
    pub fn compute(def: &PlaneDef) -> Result<Plane, String> {
        match *def {
            PlaneDef::ThreePoints([p0, p1, p2]) => {
                let v1 = p1 - p0;
                let v2 = p2 - p0;
                let n = v1.cross(v2);
                if v1.length() < 1e-6 || n.length() < 1e-6 {
                    return Err("три точки лежат на одной прямой или совпадают — плоскость не определена".into());
                }
                let x = v1.normalize();
                let n = n.normalize();
                let y = n.cross(x).normalize();
                Ok(Plane { origin: p0, x, y })
            }
            PlaneDef::PointAndLine { point, line_a, line_b } => {
                let dir = line_b - line_a;
                if dir.length() < 1e-6 {
                    return Err("длина опорной линии слишком мала".into());
                }
                let v2 = point - line_a;
                let n = dir.cross(v2);
                if n.length() < 1e-6 {
                    return Err("точка лежит на выбранной линии — плоскость не определена".into());
                }
                let x = dir.normalize();
                let n = n.normalize();
                let y = n.cross(x).normalize();
                Ok(Plane { origin: line_a, x, y })
            }
        }
    }

    pub fn from_def(def: PlaneDef) -> Result<Self, String> {
        let plane = Self::compute(&def)?;
        Ok(Self { plane, def, visible: true })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum FeatureKind {
    Plane(DatumPlane),
    Sketch(Sketch),
    Boss { sketch: u64, depth: f64, flip: bool },
    Revolve { sketch: u64, angle: f64, axis: RevolveAxis, flip: bool },
    Cut { sketch: u64, depth: f64, through_all: bool, flip: bool },
    /// Рёбра запоминаются точками на них (серединами) в момент выбора.
    Fillet { edges: Vec<DVec3>, radius: f64 },
    Chamfer { edges: Vec<DVec3>, distance: f64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Feature {
    pub id: u64,
    pub name: String,
    pub kind: FeatureKind,
    #[serde(skip)]
    pub error: Option<String>,
}

/// Результат построения одного элемента, сохранённый до следующего пересчёта.
#[derive(Clone)]
struct Cached {
    id: u64,
    /// Хэш исходных данных элемента (`Part::feature_key`): пока он совпадает и предыдущие
    /// элементы не менялись, результат можно взять готовым.
    key: u64,
    result: Result<Option<Rc<Shape>>, String>,
    /// Сетка тела после этого элемента — строится при первом показе.
    mesh: Option<Arc<RenderMesh>>,
}

/// Кэш построения OpenCascade: по записи на каждый элемент дерева, по порядку.
#[derive(Clone, Default)]
struct Cache(Vec<Cached>);

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cache({} элементов)", self.0.len())
    }
}

/// Движок пересчёта B-Rep через OpenCascade: хранит кэш тел и сеток отдельно от данных `Part`,
/// чтобы саму модель `Part` можно было свободно передавать между потоками.
#[derive(Default)]
pub struct CadEngine {
    cache: Cache,
}

impl Feature {
    pub fn sketch_ref(&self) -> Option<u64> {
        match self.kind {
            FeatureKind::Boss { sketch, .. }
            | FeatureKind::Revolve { sketch, .. }
            | FeatureKind::Cut { sketch, .. } => Some(sketch),
            _ => None,
        }
    }
}

pub type Rgb = [u8; 3];
pub const DEFAULT_COLOR: Rgb = [179, 189, 204];
const SELECTED_FACE: Rgb = [51, 158, 255];

/// Материал: как поверхность отражает свет.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Material {
    /// Матовый пластик — обычный вид детали.
    #[default]
    Plastic,
    Metal,
    Glass,
    Stone,
}

impl Material {
    pub const ALL: [Material; 4] = [Material::Plastic, Material::Metal, Material::Glass, Material::Stone];

    pub fn name(self) -> &'static str {
        match self {
            Material::Plastic => "Пластик",
            Material::Metal => "Металл",
            Material::Glass => "Стекло",
            Material::Stone => "Камень",
        }
    }

    /// Номер материала для шейдера.
    pub fn id(self) -> f32 {
        match self {
            Material::Plastic => 0.0,
            Material::Metal => 1.0,
            Material::Glass => 2.0,
            Material::Stone => 3.0,
        }
    }
}

/// Цвет и материал грани. Грань запоминается своим центром — так она находится и после пересчёта тела.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaceColor {
    pub point: DVec3,
    /// Нормаль грани при покраске (нулевая в старых файлах): после правки цвет ищет грань с той же нормалью.
    #[serde(default)]
    pub normal: DVec3,
    /// `None` — цвет детали.
    pub color: Option<Rgb>,
    /// `None` — материал детали.
    #[serde(default)]
    pub material: Option<Material>,
}

/// Группа элементов в дереве построения. Только для удобства показа: на порядок построения не влияет.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    pub id: u64,
    pub name: String,
    pub members: Vec<u64>,
    #[serde(default)]
    pub collapsed: bool,
}

/// Строка дерева построения.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TreeItem {
    Feature(u64),
    Group(u64),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Part {
    pub features: Vec<Feature>,
    next_id: u64,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Цвет детали целиком; `None` — стандартный серый.
    #[serde(default)]
    pub color: Option<Rgb>,
    /// Цвета отдельных граней.
    #[serde(default)]
    pub face_colors: Vec<FaceColor>,
    /// Материал детали целиком.
    #[serde(default)]
    pub material: Material,
    /// Направления рёбер скруглений и фасок (по номеру элемента): помогают найти те же рёбра,
    /// когда изменение размеров сдвинуло их.
    #[serde(default)]
    pub edge_dirs: std::collections::BTreeMap<u64, Vec<DVec3>>,
}

impl Part {
    pub fn add(&mut self, base_name: &str, kind: FeatureKind) -> u64 {
        self.next_id += 1;
        let count = self
            .features
            .iter()
            .filter(|f| std::mem::discriminant(&f.kind) == std::mem::discriminant(&kind))
            .count();
        let name = format!("{base_name}{}", count + 1);
        self.features.push(Feature { id: self.next_id, name, kind, error: None });
        self.next_id
    }

    pub fn feature(&self, id: u64) -> Option<&Feature> {
        self.features.iter().find(|f| f.id == id)
    }

    pub fn feature_mut(&mut self, id: u64) -> Option<&mut Feature> {
        self.features.iter_mut().find(|f| f.id == id)
    }

    /// Точки и отрезки более ранних эскизов и тела в плоскости эскиза `id`: к ним можно привязывать размеры.
    /// Заполняет `Sketch::ext_cache`; вызывается перед показом эскиза при редактировании.
    pub fn refresh_ext(&mut self, id: u64, mesh: &RenderMesh) {
        let Some(index) = self.features.iter().position(|f| f.id == id) else { return };
        let FeatureKind::Sketch(current) = &self.features[index].kind else { return };
        let plane = current.plane;
        let mut cache = std::collections::HashMap::new();
        for f in &self.features {
            if f.id == id {
                continue;
            }
            let FeatureKind::Sketch(other) = &f.kind else { continue };
            let local = |p: DVec2| plane.to_local(other.plane.to_world(p));
            for (s, shape) in other.shapes.iter().enumerate() {
                for (i, p) in shape.points().into_iter().enumerate() {
                    cache.insert((f.id, s, i, false), (local(p), DVec2::ZERO));
                }
                if let SketchShape::Circle { cx, cy, r } = *shape {
                    let c = DVec2::new(cx, cy);
                    let quads = [
                        c + DVec2::new(r, 0.0),
                        c - DVec2::new(r, 0.0),
                        c + DVec2::new(0.0, r),
                        c - DVec2::new(0.0, r),
                    ];
                    for (qi, qp) in quads.into_iter().enumerate() {
                        cache.insert((f.id, s, EXT_QUAD_BASE + qi, false), (local(qp), DVec2::ZERO));
                    }
                }
                let mut i = 0;
                while let Some((a, b, bulge)) = shape.segment(i) {
                    if bulge == 0.0 {
                        cache.insert((f.id, s, i, true), (local(a), local(b)));
                    }
                    let mid = if bulge == 0.0 { (a + b) * 0.5 } else { arc_mid(a, b, bulge) };
                    cache.insert((f.id, s, EXT_MID_BASE + i, false), (local(mid), DVec2::ZERO));
                    if bulge.abs() > 1e-9 && (b - a).length() > 1e-9 {
                        cache.insert(
                            (f.id, s, EXT_ARC_CENTER_BASE + i, false),
                            (local(arc_center(a, b, bulge)), DVec2::ZERO),
                        );
                    }
                    i += 1;
                }
            }
        }
        // Прямые рёбра и вершины тела (каким оно было до этого эскиза), лежащие в плоскости эскиза.
        let normal = plane.normal();
        let in_plane = |p: DVec3| (p - plane.origin).dot(normal).abs() < 1e-3;
        let (mut lines, mut points): (Vec<(DVec3, DVec3)>, Vec<DVec3>) = (Vec::new(), Vec::new());
        for edge in &mesh.edges {
            let (Some(&a), Some(&b)) = (edge.points.first(), edge.points.last()) else { continue };
            if !in_plane(a) || !in_plane(b) || (b - a).length() < 1e-6 {
                continue;
            }
            let dir = (b - a).normalize();
            if edge.points.iter().any(|p| (*p - a).cross(dir).length() > 1e-3) {
                continue;
            }
            lines.push((a, b));
            for p in [a, b] {
                if points.iter().all(|q| (*q - p).length() > 1e-6) {
                    points.push(p);
                }
            }
        }
        // Контур пересечения плоскости с объёмом тела (когда плоскость проходит сквозь объект).
        let section = mesh.slice_plane(plane.origin, plane.x, plane.y);
        for (a2, b2) in &section.edges {
            if (*b2 - *a2).length() < 0.05 {
                continue;
            }
            let (a, b) = (plane.to_world(*a2), plane.to_world(*b2));
            let dup = lines.iter().any(|(ea, eb)| {
                ((*ea - a).length() < 1e-4 && (*eb - b).length() < 1e-4)
                    || ((*ea - b).length() < 1e-4 && (*eb - a).length() < 1e-4)
            });
            if !dup {
                lines.push((a, b));
            }
        }
        for p2 in &section.vertices {
            let p = plane.to_world(*p2);
            if points.iter().all(|q| (*q - p).length() > 1e-4) {
                points.push(p);
            }
        }
        let local = |p: DVec3| plane.to_local(p);
        let Some(sketch) = self.sketch_mut(id) else { return };
        // Сначала находим заново то, к чему размеры уже привязаны.
        let (mut line_used, mut point_used) = (vec![false; lines.len()], vec![false; points.len()]);
        for (k, r) in sketch.body_refs.iter().enumerate() {
            let found = if r.seg {
                let (dir, mid) = ((r.b - r.a).normalize_or_zero(), (r.a + r.b) * 0.5);
                let off = |(a, b): &(DVec3, DVec3)| ((*a + *b) * 0.5 - mid).length();
                lines
                    .iter()
                    .enumerate()
                    .filter(|(_, (a, b))| (*b - *a).normalize().cross(dir).length() < 1e-3)
                    .min_by(|x, y| off(x.1).total_cmp(&off(y.1)))
                    .map(|(j, &(a, b))| {
                        line_used[j] = true;
                        (a, b)
                    })
            } else {
                let off = |p: &DVec3| (*p - r.a).length();
                points.iter().enumerate().min_by(|x, y| off(x.1).total_cmp(&off(y.1))).map(|(j, &p)| {
                    point_used[j] = true;
                    (p, p)
                })
            };
            // Ребро исчезло — размер показывается от того места, где оно было.
            let (a, b) = found.unwrap_or((r.a, r.b));
            cache.insert((BODY, k, 0, r.seg), (local(a), if r.seg { local(b) } else { DVec2::ZERO }));
        }
        // Остальные рёбра и вершины — кандидаты для новых размеров (кроме совпадающих с элементами эскизов).
        let near = |p: DVec2, q: DVec2| (p - q).length() < 1e-4;
        let same_line = |p: DVec2, q: DVec2| {
            cache.iter().any(|(k, (a, b))| {
                k.0 != BODY && k.3 && ((near(*a, p) && near(*b, q)) || (near(*a, q) && near(*b, p)))
            })
        };
        let same_point = |p: DVec2| cache.iter().any(|(k, (a, _))| k.0 != BODY && !k.3 && near(*a, p));
        let mut candidates = Vec::new();
        let mut extra = Vec::new();
        for (j, &(a, b)) in lines.iter().enumerate() {
            if !line_used[j] && !same_line(local(a), local(b)) {
                extra.push(((BODY, BODY_CANDIDATE + candidates.len(), 0, true), (local(a), local(b))));
                candidates.push(BodyRef { a, b, seg: true });
            }
        }
        for (j, &p) in points.iter().enumerate() {
            if !point_used[j] && !same_point(local(p)) {
                extra.push(((BODY, BODY_CANDIDATE + candidates.len(), 0, false), (local(p), DVec2::ZERO)));
                candidates.push(BodyRef { a: p, b: p, seg: false });
            }
        }
        cache.extend(extra);
        sketch.ext_cache = cache;
        sketch.body_candidates = candidates;
    }

    pub fn datum_plane(&self, id: u64) -> Option<&DatumPlane> {
        match &self.feature(id)?.kind {
            FeatureKind::Plane(p) => Some(p),
            _ => None,
        }
    }

    pub fn sketch(&self, id: u64) -> Option<&Sketch> {
        match &self.feature(id)?.kind {
            FeatureKind::Sketch(s) => Some(s),
            _ => None,
        }
    }

    pub fn sketch_mut(&mut self, id: u64) -> Option<&mut Sketch> {
        match &mut self.feature_mut(id)?.kind {
            FeatureKind::Sketch(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_sketch_used(&self, id: u64) -> bool {
        self.features.iter().any(|f| f.sketch_ref() == Some(id))
    }

    /// Удаляет элемент; вместе с эскизом удаляются и построенные на нём операции.
    pub fn remove(&mut self, id: u64) {
        self.features.retain(|f| f.id != id && f.sketch_ref() != Some(id));
        self.prune_groups();
    }

    /// Убирает из групп удалённые элементы, а опустевшие группы — совсем.
    fn prune_groups(&mut self) {
        let features = &self.features;
        for g in &mut self.groups {
            g.members.retain(|id| features.iter().any(|f| f.id == *id));
        }
        self.groups.retain(|g| !g.members.is_empty());
    }

    /// Запись о покраске грани с центром `point` вынимается из списка (если она была).
    fn take_face_entry(&mut self, point: DVec3) -> Option<FaceColor> {
        let at = self.face_colors.iter().position(|c| (c.point - point).length() <= FACE_MATCH)?;
        Some(self.face_colors.remove(at))
    }

    /// Красит грань с центром `point`; `None` возвращает ей цвет детали. Материал грани не меняется.
    pub fn set_face_color(&mut self, point: DVec3, normal: DVec3, color: Option<Rgb>) {
        let material = self.take_face_entry(point).and_then(|c| c.material);
        if color.is_some() || material.is_some() {
            self.face_colors.push(FaceColor { point, normal, color, material });
        }
    }

    /// Задаёт материал грани с центром `point`; `None` возвращает материал детали. Цвет грани не меняется.
    pub fn set_face_material(&mut self, point: DVec3, normal: DVec3, material: Option<Material>) {
        let color = self.take_face_entry(point).and_then(|c| c.color);
        if color.is_some() || material.is_some() {
            self.face_colors.push(FaceColor { point, normal, color, material });
        }
    }

    /// Красит всю деталь: цвета отдельных граней сбрасываются, материалы граней остаются.
    pub fn paint_part_color(&mut self, color: Option<Rgb>) {
        self.color = color;
        for c in &mut self.face_colors {
            c.color = None;
        }
        self.face_colors.retain(|c| c.material.is_some());
    }

    /// Материал всей детали: материалы отдельных граней сбрасываются, цвета остаются.
    pub fn paint_part_material(&mut self, material: Material) {
        self.material = material;
        for c in &mut self.face_colors {
            c.material = None;
        }
        self.face_colors.retain(|c| c.color.is_some());
    }

    /// Запись о покраске каждой грани сетки (номер в `face_colors`). Грань после правки размеров
    /// сдвигается, поэтому запись достаётся ближайшей грани с той же нормалью, а не только совпавшей по точке.
    fn painted_faces(&self, mesh: &RenderMesh) -> Vec<Option<usize>> {
        let mut out = vec![None; mesh.faces.len()];
        let reach = mesh.bounds.map_or(FACE_MATCH, |(lo, hi)| ((hi - lo).length() * 0.5).max(FACE_MATCH));
        for (k, c) in self.face_colors.iter().enumerate() {
            let known = c.normal.length_squared() > 0.5;
            let best = mesh
                .faces
                .iter()
                .enumerate()
                .filter(|(_, f)| !known || f.normal.normalize_or_zero().dot(c.normal.normalize_or_zero()) > 0.95)
                .map(|(i, f)| (i, (c.point - f.origin).length()))
                .filter(|(_, d)| *d <= reach)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((i, _)) = best {
                out[i] = Some(k);
            }
        }
        out
    }

    /// Цвета вершин сетки: на вершину r, g, b и номер материала (4 числа). Цвет и материал берутся
    /// у детали и раскрашенных граней. Грани из `selected` подкрашиваются цветом выделения.
    pub fn vertex_colors(&self, mesh: &RenderMesh, selected: &[usize]) -> Vec<f32> {
        let body = self.color.unwrap_or(DEFAULT_COLOR);
        let painted = self.painted_faces(mesh);
        let faces: Vec<(Rgb, f32)> = (0..mesh.faces.len())
            .map(|i| {
                let entry = painted[i].map(|k| &self.face_colors[k]);
                let color = entry.and_then(|c| c.color).unwrap_or(body);
                let material = entry.and_then(|c| c.material).unwrap_or(self.material);
                let color = if selected.contains(&i) {
                    [0, 1, 2].map(|k| ((color[k] as u16 + SELECTED_FACE[k] as u16) / 2) as u8)
                } else {
                    color
                };
                (color, material.id())
            })
            .collect();
        let mut out = Vec::with_capacity(mesh.vertices.len() / 7 * 4);
        for v in mesh.vertices.chunks_exact(7) {
            let (color, material) = faces.get(v[6] as usize).copied().unwrap_or((body, self.material.id()));
            out.extend(color.map(|c| c as f32 / 255.0));
            out.push(material);
        }
        out
    }

    /// Собирает элементы в новую группу (из прежних групп они уходят).
    pub fn add_group(&mut self, members: &[u64]) -> u64 {
        self.ungroup(members);
        self.next_id += 1;
        let name = format!("Группа{}", self.groups.len() + 1);
        self.groups.push(Group { id: self.next_id, name, members: members.to_vec(), collapsed: false });
        self.prune_groups();
        self.next_id
    }

    /// Вынимает элементы из их групп.
    pub fn ungroup(&mut self, members: &[u64]) {
        for g in &mut self.groups {
            g.members.retain(|id| !members.contains(id));
        }
        self.prune_groups();
    }

    /// Расформировывает группу; её элементы остаются.
    pub fn remove_group(&mut self, id: u64) {
        self.groups.retain(|g| g.id != id);
    }

    /// Строки дерева по порядку показа: (строка, вложена ли в группу). Группа стоит на месте
    /// своего первого элемента; элементы свёрнутой группы не показываются.
    pub fn tree_rows(&self) -> Vec<(TreeItem, bool)> {
        let mut rows = Vec::new();
        let mut shown = Vec::new();
        for f in &self.features {
            match self.groups.iter().find(|g| g.members.contains(&f.id)) {
                None => rows.push((TreeItem::Feature(f.id), false)),
                Some(g) if !shown.contains(&g.id) => {
                    shown.push(g.id);
                    rows.push((TreeItem::Group(g.id), false));
                    if !g.collapsed {
                        let members = self.features.iter().filter(|m| g.members.contains(&m.id));
                        rows.extend(members.map(|m| (TreeItem::Feature(m.id), true)));
                    }
                }
                Some(_) => {}
            }
        }
        rows
    }

    /// Быстрый хэш содержимого детали для проверки изменений без выделения JSON-строк.
    pub fn content_hash(&self) -> u64 {
        hash_serde(self)
    }

    fn end_index(&self, stop_before: Option<u64>) -> usize {
        stop_before.and_then(|id| self.features.iter().position(|f| f.id == id)).unwrap_or(self.features.len())
    }

    /// Смещает плоскость эскиза вслед за гранью-опорой или вспомогательной плоскостью.
    fn resolve_sketch_support(&mut self, index: usize, body: Option<&Shape>) {
        let support = match &self.features[index].kind {
            FeatureKind::Sketch(s) => s.support,
            _ => return,
        };
        match support {
            Some(SketchSupport::DatumPlane(pid)) => {
                if let Some(dp) = self.features[..index].iter().find_map(|f| match &f.kind {
                    FeatureKind::Plane(p) if f.id == pid => Some(p.plane),
                    _ => None,
                }) {
                    if let FeatureKind::Sketch(sketch) = &mut self.features[index].kind {
                        sketch.plane = dp;
                    }
                }
            }
            Some(SketchSupport::Face { point, normal }) => {
                let Some(body) = body else { return };
                let best = body
                    .faces()
                    .filter(|f| f.normal_at_center().dot(normal) > 0.98)
                    .map(|f| {
                        let c = f.center_of_mass();
                        ((c - point).length(), c)
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, face_center)) = best {
                    if let FeatureKind::Sketch(sketch) = &mut self.features[index].kind {
                        let n = sketch.plane.normal();
                        let delta = (face_center - sketch.plane.origin).dot(n);
                        if delta.abs() > 1e-6 {
                            sketch.plane.origin += n * delta;
                        }
                        sketch.support = Some(SketchSupport::Face { point: face_center, normal });
                    }
                }
            }
            None => {}
        }
    }

    /// Всё, от чего зависит результат элемента, кроме тела до него: его параметры и эскиз.
    fn feature_key(&self, index: usize) -> u64 {
        let feature = &self.features[index];
        match &feature.kind {
            FeatureKind::Plane(dp) => return hash_serde(&dp.def),
            FeatureKind::Sketch(s) => {
                return if s.support.is_some() { hash_serde(&s.plane) } else { 0 };
            }
            _ => {}
        }
        let sketch = feature.sketch_ref().and_then(|id| {
            self.features[..index].iter().find_map(|f| match &f.kind {
                // Размеры эскиза на тело не влияют.
                FeatureKind::Sketch(s) if f.id == id => Some(hash_serde(&(
                    &s.plane,
                    &s.shapes,
                    s.regions_of(feature.id),
                    s.region_anchors_of(feature.id),
                ))),
                _ => None,
            })
        });
        hash_serde(&(&feature.kind, sketch))
    }

    fn apply(&mut self, index: usize, body: Option<&Shape>) -> Result<Option<Shape>, String> {
        let kind = self.features[index].kind.clone();
        let find_sketch = |id: u64| {
            self.features[..index]
                .iter()
                .find_map(|f| match &f.kind {
                    FeatureKind::Sketch(s) if f.id == id => Some(s),
                    _ => None,
                })
                .ok_or_else(|| "эскиз не найден".to_string())
        };
        match &kind {
            FeatureKind::Plane(dp) => {
                let updated = DatumPlane::compute(&dp.def)?;
                if let FeatureKind::Plane(cur) = &mut self.features[index].kind {
                    cur.plane = updated;
                }
                Ok(None)
            }
            FeatureKind::Sketch(_) => Ok(None),
            FeatureKind::Boss { sketch, depth, flip } => {
                let sketch = find_sketch(*sketch)?;
                if *depth < MIN_SIZE {
                    return Err("глубина должна быть больше нуля".into());
                }
                let sign = if *flip { -1.0 } else { 1.0 };
                let id = self.features[index].id;
                // Призмы склеиваются между собой (они маленькие), а с деталью — одной операцией:
                // булева операция над всей деталью на каждую призму отдельно очень дорога.
                let tool = fuse_all(sketch.prisms_for_feature(sketch.plane.normal() * *depth * sign, id)?);
                let result = tool.map(|t| match body {
                    Some(b) => b.union(&t).shape,
                    None => t,
                });
                Ok(result.map(|s| s.clean()))
            }
            FeatureKind::Revolve { sketch, angle, axis, flip } => {
                let sketch = find_sketch(*sketch)?;
                let (origin, dir) = sketch.revolve_axis_3d(*axis)?;
                let sign = if *flip { -1.0 } else { 1.0 };
                let id = self.features[index].id;
                let tool = fuse_all(sketch.revolves_for_feature(origin, dir * sign, *angle, id)?);
                let result = tool.map(|t| match body {
                    Some(b) => b.union(&t).shape,
                    None => t,
                });
                Ok(result.map(|s| s.clean()))
            }
            FeatureKind::Cut { sketch, depth, through_all, flip } => {
                let sketch = find_sketch(*sketch)?;
                let Some(body) = body else {
                    return Err("нет тела, из которого можно вырезать".into());
                };
                let depth = if *through_all { THROUGH_ALL } else { *depth };
                if depth < MIN_SIZE {
                    return Err("глубина должна быть больше нуля".into());
                }
                // Вырез по умолчанию идёт вглубь материала — против нормали эскиза.
                let sign = if *flip { 1.0 } else { -1.0 };
                let id = self.features[index].id;
                let tool = fuse_all(sketch.prisms_for_feature(sketch.plane.normal() * depth * sign, id)?);
                Ok(tool.map(|t| body.subtract(&t).shape.clean()))
            }
            FeatureKind::Fillet { edges, radius: size } | FeatureKind::Chamfer { edges, distance: size } => {
                let chamfer = matches!(kind, FeatureKind::Chamfer { .. });
                let (what, size_name) = if chamfer { ("фаску", "размер фаски") } else { ("скругление", "радиус") };
                let body = body.ok_or_else(|| format!("нет тела, на котором можно построить {what}"))?;
                if *size < MIN_SIZE {
                    return Err(format!("{size_name} должен быть больше нуля"));
                }
                let id = self.features[index].id;
                let known = self.edge_dirs.get(&id).filter(|d| d.len() == edges.len()).cloned().unwrap_or_default();
                let (mut found, mut mids, mut dirs) = (Vec::new(), Vec::new(), Vec::new());
                for (edge, mid, dir) in find_edges(body, edges, &known)? {
                    found.push(edge);
                    mids.push(mid);
                    dirs.push(dir);
                }
                let build = |order: &[&Edge]| {
                    if chamfer {
                        body.try_chamfer_edges(*size, order.iter().copied())
                    } else {
                        body.try_fillet_edges(*size, order.iter().copied())
                    }
                };
                match blend_edges(body, &found, build) {
                    Ok((shape, order)) => {
                        // Запоминаем удачный порядок рёбер — в следующий раз он сработает с первой попытки.
                        if let FeatureKind::Fillet { edges: stored, .. } | FeatureKind::Chamfer { edges: stored, .. } =
                            &mut self.features[index].kind
                        {
                            // Заодно запоминаем, где рёбра теперь: так они переживают изменение размеров.
                            *stored = order.iter().map(|&i| mids[i]).collect();
                        }
                        self.edge_dirs.insert(id, order.iter().map(|&i| dirs[i]).collect());
                        Ok(Some(shape))
                    }
                    Err(e) => Err(format!("не удалось построить {what} — {e}")),
                }
            }
        }
    }
}

impl CadEngine {
    /// Пересчёт дерева сверху вниз. `stop_before` — «откат» перед указанным элементом
    /// (используется при редактировании эскиза). Элементы, у которых не изменились ни они сами,
    /// ни всё построенное до них, заново не строятся — их результат берётся из кэша.
    pub fn rebuild(&mut self, part: &mut Part, stop_before: Option<u64>) -> Option<Rc<Shape>> {
        self.rebuild_step(part, stop_before, usize::MAX).0
    }

    /// Пересчёт по частям: строит не больше `budget` элементов, которых нет в кэше, и возвращает
    /// тело на этот момент и номер элемента, на котором остановился (`None` — всё построено).
    pub fn rebuild_step(
        &mut self,
        part: &mut Part,
        stop_before: Option<u64>,
        budget: usize,
    ) -> (Option<Rc<Shape>>, Option<usize>) {
        let end = part.end_index(stop_before);
        let mut body: Option<Rc<Shape>> = None;
        let mut reuse = true;
        let mut built = 0;
        for i in 0..end {
            let id = part.features[i].id;
            if !reuse && matches!(part.features[i].kind, FeatureKind::Sketch(_)) {
                part.resolve_sketch_support(i, body.as_deref());
            }
            let key = part.feature_key(i);
            reuse = reuse && self.cache.0.get(i).is_some_and(|c| c.id == id && c.key == key);
            if !reuse {
                self.cache.0.truncate(i);
                // Эскиз и плоскость ничего не строят и делаются мгновенно — в бюджет не входят.
                if !matches!(part.features[i].kind, FeatureKind::Sketch(_) | FeatureKind::Plane(_)) {
                    if built == budget {
                        return (body, Some(i));
                    }
                    built += 1;
                }
                let result = part.apply(i, body.as_deref()).map(|shape| shape.map(Rc::new));
                // Ключ считаем заново: скругление могло переставить свои рёбра.
                let key = part.feature_key(i);
                self.cache.0.push(Cached { id, key, result, mesh: None });
            }
            let error = match &self.cache.0[i].result {
                Ok(Some(new_body)) => {
                    body = Some(new_body.clone());
                    None
                }
                Ok(None) => None,
                Err(e) => Some(e.clone()),
            };
            part.features[i].error = error;
        }
        (body, None)
    }

    /// Сетка тела, построенного последним вызовом `rebuild` с тем же `stop_before`.
    pub fn mesh(&mut self, part: &Part, stop_before: Option<u64>) -> Arc<RenderMesh> {
        let end = part.end_index(stop_before).min(self.cache.0.len());
        let last = self.cache.0[..end].iter_mut().rev().find_map(|c| match &c.result {
            Ok(Some(shape)) => Some((shape.clone(), &mut c.mesh)),
            _ => None,
        });
        match last {
            Some((shape, mesh)) => mesh.get_or_insert_with(|| Arc::new(RenderMesh::from_shape(&shape))).clone(),
            None => Arc::default(),
        }
    }

    /// Экспортирует тело (пересчитывая только изменившиеся элементы) в STL или STEP.
    pub fn export(&mut self, part: &mut Part, stop_before: Option<u64>, path: &str, step: bool) -> Result<(), String> {
        let shape = self.rebuild(part, stop_before).ok_or("нет тела для экспорта")?;
        let res = if step { shape.write_step(path) } else { shape.write_stl_with_tolerance(path, 0.01) };
        res.map_err(|e| format!("ошибка экспорта: {e}"))
    }
}

/// Число рёбер сетки с нечётным числом треугольников (признак разорванной поверхности).
/// Как `RenderMesh::torn_edges`, но по одной грубой сетке всего тела, без остальной подготовки к показу.
fn torn_edges_of(shape: &Shape) -> usize {
    let Ok(mesh) = shape.mesh_with_tolerance(TORN_CHECK_TOLERANCE) else { return 0 };
    let key = |p: DVec3| [(p.x * 1e3).round() as i64, (p.y * 1e3).round() as i64, (p.z * 1e3).round() as i64];
    let mut count = std::collections::HashMap::new();
    for t in mesh.indices.chunks_exact(3) {
        for k in 0..3 {
            let (a, b) = (key(mesh.vertices[t[k]]), key(mesh.vertices[t[(k + 1) % 3]]));
            if a != b {
                *count.entry((a.min(b), a.max(b))).or_insert(0usize) += 1;
            }
        }
    }
    count.values().filter(|&&c| c % 2 == 1).count()
}

/// Скругление или фаска с проверкой результата. На сложных цепочках рёбер ядро иногда строит
/// дефектные грани (поверхность тела выглядит разорванной), причём исход зависит от порядка,
/// в котором переданы рёбра. Поэтому пробуем несколько порядков и берём первый результат
/// с замкнутой поверхностью. Возвращает тело и сработавший порядок рёбер.
fn blend_edges(
    body: &Shape,
    edges: &[Edge],
    build: impl Fn(&[&Edge]) -> Option<Shape>,
) -> Result<(Shape, Vec<usize>), String> {
    let n = edges.len();
    let attempts = if n == 1 { 1 } else { (2 * n).min(12) };
    // Разрывы, которые были в теле и до операции, ей в вину не ставим.
    let mut allowed: Option<usize> = None;
    let mut defective = false;
    for attempt in 0..attempts {
        let mut order: Vec<usize> = (0..n).collect();
        order.rotate_left(attempt / 2);
        if attempt % 2 == 1 {
            order.reverse();
        }
        let refs: Vec<&Edge> = order.iter().map(|&i| &edges[i]).collect();
        if let Some(shape) = build(&refs) {
            // Вывернутую грань выдаёт отрицательная площадь. Эта проверка мгновенная, а сетка
            // для такой грани может строиться минуту — до сетки дело доводим только без неё.
            if shape.faces().all(|f| f.surface_area() > 0.0) {
                let torn = torn_edges_of(&shape);
                if torn == 0 || torn <= *allowed.get_or_insert_with(|| torn_edges_of(body)) {
                    return Ok((shape, order));
                }
            }
            defective = true;
        }
    }
    Err(if defective {
        "ядро строит поверхность с разрывами; уменьшите размер или обработайте это ребро вместе с соседними".into()
    } else {
        "попробуйте меньший размер".into()
    })
}

/// Находит рёбра тела по запомненным серединам. Сначала точное совпадение (точка лежит на ребре);
/// если геометрия сдвинулась (изменили размер), ребро ищется среди рёбер того же направления
/// (`dirs`, если они известны) по ближайшей середине, но только когда ответ однозначен.
/// Возвращает рёбра, их нынешние середины и направления — их запоминают, чтобы следующий
/// пересчёт нашёл рёбра точно.
fn find_edges(body: &Shape, refs: &[DVec3], dirs: &[DVec3]) -> Result<Vec<(Edge, DVec3, DVec3)>, String> {
    if refs.is_empty() {
        return Err("не выбрано ни одного ребра".into());
    }
    let mut edges: Vec<Option<(Edge, Vec<DVec3>)>> = body
        .unique_edges()
        .into_iter()
        .map(|e| {
            let pts = e.approximation_segments().collect();
            Some((e, pts))
        })
        .collect();
    let mut found: Vec<Option<(Edge, DVec3, DVec3)>> = refs.iter().map(|_| None).collect();
    let take = |edges: &mut Vec<Option<(Edge, Vec<DVec3>)>>, i: usize| {
        let (edge, pts) = edges[i].take().unwrap();
        (edge, polyline_mid(&pts), polyline_dir(&pts))
    };
    // Точное совпадение.
    for (k, r) in refs.iter().enumerate() {
        let best = edges
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.as_ref().map(|(_, pts)| (i, polyline_distance(pts, *r))))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, d)| *d < 0.01);
        if let Some((i, _)) = best {
            found[k] = Some(take(&mut edges, i));
        }
    }
    // Остальные — по ближайшей середине среди рёбер того же направления.
    for (k, r) in refs.iter().enumerate() {
        if found[k].is_some() {
            continue;
        }
        let want = dirs.get(k).copied().filter(|d| d.length() > 0.5);
        let mut dists: Vec<(usize, f64)> = edges
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.as_ref().map(|(_, pts)| (i, pts)))
            .filter(|(_, pts)| {
                let dir = polyline_dir(pts);
                want.is_none_or(|w| dir.length() < 0.5 || dir.dot(w).abs() > 0.98)
            })
            .map(|(i, pts)| (i, (polyline_mid(pts) - *r).length()))
            .collect();
        dists.sort_by(|a, b| a.1.total_cmp(&b.1));
        // Без известного направления ответ принимаем только при явном преимуществе.
        let ratio = if want.is_some() { 0.9 } else { 0.6 };
        let Some(&(i, best)) = dists.first() else {
            return Err("ребро не найдено — геометрия изменилась, выберите рёбра заново".into());
        };
        let second = dists.iter().find(|d| d.1 > best + 1e-6).map(|d| d.1);
        if second.is_some_and(|second| best >= second * ratio) {
            return Err("ребро не найдено — геометрия изменилась, выберите рёбра заново".into());
        }
        found[k] = Some(take(&mut edges, i));
    }
    Ok(found.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sketch::{arc_center, arc_mid, arc_radius};
    use glam::DVec2;

    #[derive(Default)]
    struct TestPart {
        part: Part,
        cad: CadEngine,
    }

    impl std::ops::Deref for TestPart {
        type Target = Part;
        fn deref(&self) -> &Part {
            &self.part
        }
    }

    impl std::ops::DerefMut for TestPart {
        fn deref_mut(&mut self) -> &mut Part {
            &mut self.part
        }
    }

    impl From<Part> for TestPart {
        fn from(part: Part) -> Self {
            Self { part, cad: CadEngine::default() }
        }
    }

    impl TestPart {
        fn rebuild(&mut self, stop: Option<u64>) -> Option<Rc<Shape>> {
            self.cad.rebuild(&mut self.part, stop)
        }
        fn rebuild_step(&mut self, stop: Option<u64>, budget: usize) -> (Option<Rc<Shape>>, Option<usize>) {
            self.cad.rebuild_step(&mut self.part, stop, budget)
        }
        fn mesh(&mut self, stop: Option<u64>) -> Arc<RenderMesh> {
            self.cad.mesh(&self.part, stop)
        }
        fn refresh_ext(&mut self, id: u64) {
            let mesh = self.mesh(Some(id));
            self.part.refresh_ext(id, &mesh);
        }
    }

    /// Ядро не рассчитано на одновременную работу из нескольких потоков — тесты с ним идут по очереди.
    fn kernel() -> std::sync::MutexGuard<'static, ()> {
        static KERNEL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        KERNEL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> SketchShape {
        SketchShape::Rect { x, y, w, h }
    }

    #[test]
    fn boss_then_cut() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let base = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])),
        );
        part.add("Бобышка", FeatureKind::Boss { sketch: base, depth: 10.0, flip: false });

        let body = part.rebuild(None).expect("тело после бобышки");
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!(mesh.faces.len(), 6);
        assert!(mesh.faces.iter().all(|f| f.planar));
        let (min, max) = mesh.bounds.unwrap();
        assert!((max - min - DVec3::new(40.0, 30.0, 10.0)).length() < 1e-3);

        // Луч сверху попадает в верхнюю грань с нормалью +Z.
        let top = mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).expect("грань под лучом");
        assert!(mesh.faces[top].normal.dot(DVec3::Z) > 0.999);
        assert!((mesh.faces[top].origin.z - 10.0).abs() < 1e-6);

        // Эскиз на верхней грани и сквозное отверстие.
        let plane = Plane::from_normal(mesh.faces[top].origin, mesh.faces[top].normal);
        let hole = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(plane, vec![SketchShape::Circle { cx: 0.0, cy: 0.0, r: 5.0 }])),
        );
        part.add("Вырез", FeatureKind::Cut { sketch: hole, depth: 5.0, through_all: true, flip: false });

        let body = part.rebuild(None).expect("тело после выреза");
        assert!(part.features.iter().all(|f| f.error.is_none()), "{:?}", part.features);
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!(mesh.faces.len(), 7, "6 граней бруска + цилиндр отверстия");
        assert!(mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).is_none(), "в центре — дыра");
        assert!(mesh.pick(DVec3::new(3.0, 3.0, 100.0), -DVec3::Z).is_some());
        assert!(!mesh.edge_lines.is_empty());
    }

    #[test]
    fn nested_contour_is_a_hole() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let shapes = vec![rect(0.0, 0.0, 20.0, 20.0), SketchShape::Circle { cx: 10.0, cy: 10.0, r: 4.0 }];
        let s = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::FRONT, shapes)));
        part.add("Бобышка", FeatureKind::Boss { sketch: s, depth: 5.0, flip: false });
        let mesh = RenderMesh::from_shape(&part.rebuild(None).unwrap());
        assert_eq!(mesh.faces.len(), 7);
    }

    #[test]
    fn errors_are_reported_not_fatal() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let s = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 5.0, 5.0)])),
        );
        part.add("Вырез", FeatureKind::Cut { sketch: s, depth: 5.0, through_all: false, flip: false });
        assert!(part.rebuild(None).is_none());
        assert!(part.features[1].error.is_some());
    }

    fn path(points: &[(f64, f64, f64)], closed: bool) -> SketchShape {
        SketchShape::Path {
            points: points
                .iter()
                .map(|&(x, y, bulge)| PathPoint { id: 0, x, y, bulge, construction: false })
                .collect(),
            closed,
        }
    }

    fn extruded(shape: SketchShape, depth: f64) -> (TestPart, Option<Rc<Shape>>) {
        let mut part = TestPart::default();
        let s = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![shape])));
        part.add("Бобышка", FeatureKind::Boss { sketch: s, depth, flip: false });
        let body = part.rebuild(None);
        (part, body)
    }

    #[test]
    fn l_shaped_contour() {
        let _kernel = kernel();
        let l = path(&[(0.0, 0.0, 0.0), (30.0, 0.0, 0.0), (30.0, 10.0, 0.0), (10.0, 10.0, 0.0), (10.0, 25.0, 0.0), (0.0, 25.0, 0.0)], true);
        let (part, body) = extruded(l, 5.0);
        assert!(part.features[1].error.is_none(), "{:?}", part.features[1].error);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!(mesh.faces.len(), 8, "6 боковых граней + 2 торца");
        assert_eq!(mesh.edges.len(), 18, "рёбра без повторов");
        // В вырезе «Г» материала нет, в полке — есть.
        assert!(mesh.pick(DVec3::new(20.0, 20.0, 50.0), -DVec3::Z).is_none());
        assert!(mesh.pick(DVec3::new(5.0, 20.0, 50.0), -DVec3::Z).is_some());
    }

    #[test]
    fn arc_geometry() {
        // Полуокружность из (0,0) в (20,0) через (10,-10): против часовой стрелки, выпуклость вправо от хода.
        let (a, b) = (DVec2::new(0.0, 0.0), DVec2::new(20.0, 0.0));
        let bulge = bulge_through(a, b, DVec2::new(10.0, -10.0));
        assert!((bulge - 1.0).abs() < 1e-9, "{bulge}");
        assert!((arc_mid(a, b, bulge) - DVec2::new(10.0, -10.0)).length() < 1e-9);
        assert!((arc_radius(a, b, bulge) - 10.0).abs() < 1e-9);
        let mut pts = vec![a];
        segment_points(a, b, bulge, &mut pts);
        assert!(pts.iter().all(|p| ((*p - DVec2::new(10.0, 0.0)).length() - 10.0).abs() < 1e-9));
        assert!((bulge_through(a, b, DVec2::new(10.0, 10.0)) + 1.0).abs() < 1e-9);
    }

    #[test]
    fn contour_with_arc() {
        let _kernel = kernel();
        // Прямоугольник 20×10 с полукруглым торцом справа.
        let slot = path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 1.0), (20.0, 10.0, 0.0), (0.0, 10.0, 0.0)], true);
        let (part, body) = extruded(slot, 4.0);
        assert!(part.features[1].error.is_none(), "{:?}", part.features[1].error);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!(mesh.faces.len(), 6);
        assert_eq!(mesh.faces.iter().filter(|f| !f.planar).count(), 1, "одна цилиндрическая грань");
        let (min, max) = mesh.bounds.unwrap();
        assert!((max.x - 25.0).abs() < 0.05 && min.x.abs() < 1e-6, "{min:?} {max:?}");
    }

    fn l_shape() -> SketchShape {
        path(&[(0.0, 0.0, 0.0), (30.0, 0.0, 0.0), (30.0, 10.0, 0.0), (10.0, 10.0, 0.0), (10.0, 25.0, 0.0), (0.0, 25.0, 0.0)], true)
    }

    fn sketch(shapes: Vec<SketchShape>) -> Sketch {
        Sketch::new(Plane::TOP, shapes)
    }

    #[test]
    fn circle_aligns_to_fixed_point_of_body() {
        // Центр окружности ставится на одну вертикаль с серединой ребра тела (неподвижной точкой).
        let mut sk = sketch(vec![SketchShape::Circle { cx: 0.0, cy: -10.0, r: 6.0 }]);
        let mid = Pick::Fixed(DVec2::new(7.5, 19.0));
        let center = Pick::Ref(DimRef::Point(0, 0));
        sk.align(mid, center, Relation::Vertical).unwrap();
        assert!(matches!(sk.shapes[0], SketchShape::Circle { cx, cy, r } if (cx - 7.5).abs() < 1e-9 && cy == -10.0 && r == 6.0));
        // Порядок выбора не важен: неподвижная точка остаётся на месте.
        sk.align(center, Pick::Fixed(DVec2::new(3.0, 2.0)), Relation::Horizontal).unwrap();
        assert!(matches!(sk.shapes[0], SketchShape::Circle { cx, cy, .. } if (cx - 7.5).abs() < 1e-9 && (cy - 2.0).abs() < 1e-9));
    }

    fn close(a: DVec2, x: f64, y: f64) -> bool {
        (a - DVec2::new(x, y)).length() < 1e-9
    }

    #[test]
    fn segment_length_keeps_neighbours_square() {
        // Нижняя сторона «Г» 30 → 40: правая сторона остаётся вертикальной, полка удлиняется.
        let mut s = sketch(vec![l_shape()]);
        let dim = Dim::Size(DimRef::Segment(0, 0));
        assert_eq!(s.dim_value(&dim), Some(30.0));
        s.set_dim(&dim, 40.0).unwrap();
        let p = s.shapes[0].points();
        assert!(close(p[0], 0.0, 0.0) && close(p[1], 40.0, 0.0) && close(p[2], 40.0, 10.0), "{p:?}");
        assert!(close(p[3], 10.0, 10.0) && close(p[5], 0.0, 25.0), "{p:?}");

        // В треугольнике поглотить сдвиг нечему — двигается только конец отрезка.
        let mut s = sketch(vec![path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (5.0, 8.0, 0.0)], true)]);
        s.set_dim(&Dim::Size(DimRef::Segment(0, 0)), 20.0).unwrap();
        let p = s.shapes[0].points();
        assert!(close(p[1], 20.0, 0.0) && close(p[2], 5.0, 8.0), "{p:?}");
        assert!(s.set_dim(&Dim::Size(DimRef::Segment(0, 0)), 0.0).is_err());
    }

    #[test]
    fn size_dimensions() {
        let slot = path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 1.0), (20.0, 10.0, 0.0), (0.0, 10.0, 0.0)], true);
        let mut s = sketch(vec![slot, rect(0.0, 0.0, 4.0, 3.0), SketchShape::Circle { cx: 0.0, cy: 0.0, r: 2.0 }]);
        // Радиус дуги: концы на месте, меняется выпуклость.
        let arc = Dim::Size(DimRef::Segment(0, 1));
        assert!((s.dim_value(&arc).unwrap() - 5.0).abs() < 1e-9);
        s.set_dim(&arc, 13.0).unwrap();
        assert!((s.dim_value(&arc).unwrap() - 13.0).abs() < 1e-9);
        let p = s.shapes[0].points();
        assert!(close(p[1], 20.0, 0.0) && close(p[2], 20.0, 10.0));
        assert!(s.set_dim(&arc, 4.0).unwrap_err().contains("хорды"));

        s.set_dim(&Dim::Size(DimRef::Segment(1, 2)), 8.0).unwrap();
        s.set_dim(&Dim::Size(DimRef::Segment(1, 1)), 6.0).unwrap();
        assert_eq!(s.shapes[1], rect(0.0, 0.0, 8.0, 6.0));
        s.set_dim(&Dim::Size(DimRef::Circle(2)), 10.0).unwrap();
        assert_eq!(s.shapes[2], SketchShape::Circle { cx: 0.0, cy: 0.0, r: 5.0 });
    }

    #[test]
    fn distance_dimensions() {
        let mut s = sketch(vec![rect(0.0, 0.0, 40.0, 30.0), SketchShape::Circle { cx: 7.0, cy: 22.0, r: 3.0 }]);
        // Центр отверстия от начала координат: по X и по Y; окружность переносится целиком.
        let dim = s.pair_dim(DimRef::Origin, DimRef::Circle(1)).unwrap();
        assert_eq!(dim, Dim::Distance(DimRef::Origin, DimRef::Point(1, 0), DimMode::Vertical));
        assert!(s.dim_has_modes(&dim));
        s.set_dim(&dim, 15.0).unwrap();
        s.set_dim(&Dim::Distance(DimRef::Origin, DimRef::Point(1, 0), DimMode::Horizontal), 10.0).unwrap();
        assert_eq!(s.shapes[1], SketchShape::Circle { cx: 10.0, cy: 15.0, r: 3.0 });
        // Начало координат вторым элементом — сдвигается всё равно фигура.
        s.set_dim(&Dim::Distance(DimRef::Point(1, 0), DimRef::Origin, DimMode::Aligned), 5.0).unwrap();
        assert!((s.shapes[1].points()[0].length() - 5.0).abs() < 1e-9);

        // От стороны прямоугольника до центра окружности.
        let dim = s.pair_dim(DimRef::Segment(0, 1), DimRef::Circle(1)).unwrap();
        s.set_dim(&dim, 12.0).unwrap();
        assert!((s.shapes[1].points()[0].x - 28.0).abs() < 1e-9);

        // Противоположные стороны одного прямоугольника: двигается вторая указанная.
        let dim = s.pair_dim(DimRef::Segment(0, 1), DimRef::Segment(0, 3)).unwrap();
        assert_eq!(s.dim_value(&dim), Some(40.0));
        s.set_dim(&dim, 25.0).unwrap();
        assert_eq!(s.shapes[0], rect(15.0, 0.0, 25.0, 30.0));
        // Сторона и её же угол: расстояние задать нельзя.
        let dim = s.pair_dim(DimRef::Segment(0, 0), DimRef::Point(0, 0)).unwrap();
        assert!(s.set_dim(&dim, 5.0).is_err());

        // Параллельные отрезки одного контура: вторая сторона сдвигается, соседние меняют длину.
        let mut s = sketch(vec![l_shape()]);
        let dim = s.pair_dim(DimRef::Segment(0, 0), DimRef::Segment(0, 2)).unwrap();
        assert_eq!(s.dim_value(&dim), Some(10.0));
        s.set_dim(&dim, 14.0).unwrap();
        let p = s.shapes[0].points();
        assert!(close(p[1], 30.0, 0.0) && close(p[2], 30.0, 14.0) && close(p[3], 10.0, 14.0) && close(p[4], 10.0, 25.0), "{p:?}");
    }

    #[test]
    fn angles_and_relations() {
        // Угол при вершине треугольника.
        let mut s = sketch(vec![path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)], true)]);
        let dim = s.pair_dim(DimRef::Segment(0, 0), DimRef::Segment(0, 2)).unwrap();
        assert_eq!(dim, Dim::Angle(DimRef::Segment(0, 0), DimRef::Segment(0, 2)));
        assert!((s.dim_value(&dim).unwrap() - 45.0).abs() < 1e-9);
        s.set_dim(&dim, 90.0).unwrap();
        let p = s.shapes[0].points();
        assert!(close(p[0], 0.0, 0.0) && close(p[1], 10.0, 0.0), "{p:?}");
        assert!((p[2] - DVec2::new(0.0, 200f64.sqrt())).length() < 1e-9, "длина стороны сохраняется: {p:?}");

        // Отрезок другой фигуры поворачивает её целиком; прямоугольник при этом становится контуром.
        let mut s = sketch(vec![path(&[(0.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)], true), rect(20.0, 0.0, 10.0, 4.0)]);
        let (a, b) = (DimRef::Segment(0, 0), DimRef::Segment(1, 0));
        assert_eq!(s.relations(a, b), vec![Relation::Parallel, Relation::Perpendicular, Relation::Collinear]);
        s.apply_relation(a, b, Relation::Parallel).unwrap();
        assert!(s.dim_value(&Dim::Angle(a, b)).unwrap().abs() < 1e-9);
        assert!(matches!(&s.shapes[1], SketchShape::Path { points, closed: true } if points.len() == 4));
        assert!((s.dim_value(&Dim::Size(DimRef::Segment(1, 0))).unwrap() - 10.0).abs() < 1e-9);
        s.apply_relation(a, b, Relation::Perpendicular).unwrap();
        assert!((s.dim_value(&Dim::Angle(a, b)).unwrap() - 90.0).abs() < 1e-9);
        s.apply_relation(a, b, Relation::Collinear).unwrap();
        let q = s.shapes[1].points();
        assert!((q[0].x - q[0].y).abs() < 1e-9 && (q[1].x - q[1].y).abs() < 1e-9, "на прямой y = x: {q:?}");

        // Совпадение: центр окружности — в вершину контура, точка — на отрезок.
        let mut s = sketch(vec![l_shape(), SketchShape::Circle { cx: 50.0, cy: 40.0, r: 2.0 }]);
        let Dim::Distance(a, b, _) = s.pair_dim(DimRef::Point(0, 2), DimRef::Circle(1)).unwrap() else { panic!() };
        assert_eq!(s.relations(a, b), vec![Relation::Coincident, Relation::Horizontal, Relation::Vertical]);
        s.apply_relation(a, b, Relation::Coincident).unwrap();
        assert!(close(s.shapes[1].points()[0], 30.0, 10.0));
        s.apply_relation(DimRef::Segment(0, 5), DimRef::Point(1, 0), Relation::Coincident).unwrap();
        assert!(close(s.shapes[1].points()[0], 0.0, 10.0));
        // Стороны прямоугольника между собой не поворачиваются.
        let mut s = sketch(vec![rect(0.0, 0.0, 5.0, 5.0)]);
        assert!(s.apply_relation(DimRef::Segment(0, 0), DimRef::Segment(0, 1), Relation::Parallel).is_err());
    }

    #[test]
    fn rebuild_reuses_unchanged_features() {
        let _kernel = kernel();
        let (mut part, first) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let first = first.unwrap();
        let top = Plane::from_normal(DVec3::new(20.0, 15.0, 10.0), DVec3::Z);
        let hole = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(top, vec![SketchShape::Circle { cx: 0.0, cy: 0.0, r: 5.0 }])),
        );
        let cut = part.add("Вырез", FeatureKind::Cut { sketch: hole, depth: 5.0, through_all: true, flip: false });
        let full = part.rebuild(None).unwrap();
        let mesh = part.mesh(None);
        assert_eq!(mesh.faces.len(), 7);
        // Повторный пересчёт и «откат» перед эскизом берут готовые тела и сетки.
        assert!(Rc::ptr_eq(&full, &part.rebuild(None).unwrap()));
        assert!(Arc::ptr_eq(&mesh, &part.mesh(None)));
        assert!(Rc::ptr_eq(&first, &part.rebuild(Some(hole)).unwrap()));
        assert_eq!(part.mesh(Some(hole)).faces.len(), 6);
        // Размер в эскизе тело не меняет; новая геометрия эскиза пересчитывает только вырез.
        part.sketch_mut(hole).unwrap().store_dim(Dim::Size(DimRef::Circle(0)));
        assert!(Rc::ptr_eq(&full, &part.rebuild(None).unwrap()));
        part.sketch_mut(hole).unwrap().shapes[0] = rect(-5.0, -5.0, 10.0, 10.0);
        let changed = part.rebuild(None).unwrap();
        assert!(!Rc::ptr_eq(&full, &changed));
        assert_eq!(part.mesh(None).faces.len(), 10);
        assert!(Rc::ptr_eq(&first, &part.rebuild(Some(hole)).unwrap()));
        // Пошаговое построение: по одному новому элементу за вызов, готовые берутся из кэша.
        let mut fresh: TestPart = serde_json::from_str::<Part>(&serde_json::to_string(&*part).unwrap()).unwrap().into();
        let (body, pending) = fresh.rebuild_step(None, 1);
        assert_eq!((fresh.mesh(None).faces.len(), pending), (6, Some(3)));
        assert!(body.is_some());
        let (_, pending) = fresh.rebuild_step(None, 1);
        assert_eq!((fresh.mesh(None).faces.len(), pending), (10, None));
        // Ошибка тоже запоминается и снимается, когда элемент исправлен.
        let FeatureKind::Cut { depth, through_all, .. } = &mut part.feature_mut(cut).unwrap().kind else { panic!() };
        (*depth, *through_all) = (0.0, false);
        assert!(Rc::ptr_eq(&first, &part.rebuild(None).unwrap()));
        assert!(part.feature(cut).unwrap().error.is_some());
        let FeatureKind::Cut { depth, .. } = &mut part.feature_mut(cut).unwrap().kind else { panic!() };
        *depth = 4.0;
        part.rebuild(None).unwrap();
        assert!(part.feature(cut).unwrap().error.is_none());
        // Удаление элемента сдвигает остальные — кэш это замечает.
        part.remove(hole);
        assert!(Rc::ptr_eq(&first, &part.rebuild(None).unwrap()));
        assert_eq!(part.mesh(None).faces.len(), 6);
    }

    #[test]
    fn fillet_follows_moved_edges() {
        let _kernel = kernel();
        let (mut part, _) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        part.rebuild(None);
        let mesh = part.mesh(None);
        let mid = mesh
            .edges
            .iter()
            .map(|e| e.mid)
            .find(|m| (m.x - 40.0).abs() < 1e-6 && (m.z - 10.0).abs() < 1e-6)
            .unwrap();
        let fillet = part.add("Скругление", FeatureKind::Fillet { edges: vec![mid], radius: 2.0 });
        part.rebuild(None);
        assert!(part.feature(fillet).unwrap().error.is_none());
        // Изменили размер эскиза: ребро сдвинулось, но скругление его находит и запоминает новое место.
        let sketch = part.features[0].id;
        part.sketch_mut(sketch).unwrap().shapes[0] = rect(0.0, 0.0, 55.0, 30.0);
        part.rebuild(None);
        assert_eq!(part.feature(fillet).unwrap().error, None);
        let FeatureKind::Fillet { edges, .. } = &part.feature(fillet).unwrap().kind else { panic!() };
        assert!((edges[0].x - 55.0).abs() < 1e-6, "{:?}", edges[0]);
    }

    #[test]
    fn midpoint_relation() {
        let shapes = || vec![rect(0.0, 0.0, 10.0, 4.0), SketchShape::Circle { cx: 3.0, cy: 9.0, r: 1.0 }];
        let seg = DimRef::Segment(0, 0);
        let point = DimRef::Point(1, 0);
        let mut s = sketch(shapes());
        assert!(s.relations(seg, point).contains(&Relation::Midpoint));
        // Точка идёт к середине отрезка.
        let before = s.ref_outline(seg);
        s.apply_relation(seg, point, Relation::Midpoint).unwrap();
        let mid = (before[0] + before[1]) * 0.5;
        assert!((s.ref_outline(point)[0] - mid).length() < 1e-9);
        // Первой выбрана точка — отрезок переезжает к ней.
        let mut s = sketch(shapes());
        s.apply_relation(point, seg, Relation::Midpoint).unwrap();
        let moved = s.ref_outline(seg);
        assert!(((moved[0] + moved[1]) * 0.5 - DVec2::new(3.0, 9.0)).length() < 1e-9);
        assert!(s.apply_relation(seg, DimRef::Segment(0, 1), Relation::Midpoint).is_err());
    }

    #[test]
    fn hidden_edges_are_found_by_ray() {
        let _kernel = kernel();
        let (mut part, _) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        part.rebuild(None);
        let mesh = part.mesh(None);
        let up = DVec3::Z;
        let hidden = |p: DVec3| mesh.pick_hit(p + up * 0.05, up).is_some();
        let front_top = DVec3::new(20.0, 0.0, 10.0);
        let front_bottom = DVec3::new(20.0, 0.0, 0.0);
        assert!(mesh.edge_at(front_top).is_some() && mesh.edge_at(front_bottom).is_some());
        // Смотрим сверху: верхнее ребро видно, нижнее закрыто деталью.
        assert!(!hidden(front_top));
        assert!(hidden(front_bottom));
    }

    #[test]
    fn face_and_part_colors() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let top = mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).unwrap();
        part.color = Some([255, 0, 0]);
        part.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, Some([0, 0, 255]));
        part.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, Some([0, 255, 0]));
        assert_eq!(part.face_colors.len(), 1, "повторная покраска заменяет прежнюю");
        let colors = part.vertex_colors(&mesh, &[]);
        assert_eq!(colors.len(), mesh.vertices.len() / 7 * 4);
        for (v, c) in mesh.vertices.chunks_exact(7).zip(colors.chunks_exact(4)) {
            assert_eq!(c[..3], if v[6] as usize == top { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] });
        }
        // Цвета сохраняются в файле; сброс возвращает грани цвет детали.
        let mut saved: Part = serde_json::from_str(&serde_json::to_string(&part.part).unwrap()).unwrap();
        assert_eq!((saved.color, saved.face_colors[0].color), (Some([255, 0, 0]), Some([0, 255, 0])));
        saved.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, None);
        assert!(saved.vertex_colors(&mesh, &[]).chunks_exact(4).all(|c| c[..3] == [1.0, 0.0, 0.0]));
    }

    #[test]
    fn materials_for_faces_and_part() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let top = mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).unwrap();
        let ids = |part: &Part| -> Vec<(usize, f32)> {
            let colors = part.vertex_colors(&mesh, &[]);
            mesh.vertices.chunks_exact(7).zip(colors.chunks_exact(4)).map(|(v, c)| (v[6] as usize, c[3])).collect()
        };
        // Металл на одной грани не трогает остальные и не мешает цвету.
        part.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, Some([255, 0, 0]));
        part.set_face_material(mesh.faces[top].origin, mesh.faces[top].normal, Some(Material::Metal));
        assert_eq!(part.face_colors.len(), 1);
        assert!(ids(&part).iter().all(|&(f, m)| m == if f == top { 1.0 } else { 0.0 }));
        // Перекраска грани не сбрасывает её материал.
        part.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, Some([0, 255, 0]));
        assert_eq!(part.face_colors[0].material, Some(Material::Metal));
        // Файл хранит материалы.
        let saved: Part = serde_json::from_str(&serde_json::to_string(&part.part).unwrap()).unwrap();
        assert_eq!(saved.face_colors[0].material, Some(Material::Metal));
        // Материал всей детали заменяет материалы граней, а их цвета остаются.
        part.paint_part_material(Material::Glass);
        assert!(ids(&part).iter().all(|&(_, m)| m == 2.0));
        assert_eq!(part.face_colors.len(), 1);
        // Цвет всей детали убирает цвета граней.
        part.paint_part_color(Some([1, 2, 3]));
        assert!(part.face_colors.is_empty());
    }

    #[test]
    fn face_color_survives_resize() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let top = mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).unwrap();
        part.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, Some([0, 0, 255]));
        // Деталь стала шире: центр верхней грани уехал, цвет остаётся на ней.
        let sketch = part.features[0].id;
        part.sketch_mut(sketch).unwrap().shapes[0] = rect(0.0, 0.0, 70.0, 30.0);
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let top = mesh.pick(DVec3::new(35.0, 15.0, 100.0), -DVec3::Z).unwrap();
        let colors = part.vertex_colors(&mesh, &[]);
        let v = mesh.vertices.chunks_exact(7).position(|v| v[6] as usize == top).unwrap();
        assert_eq!(&colors[v * 4..v * 4 + 3], [0.0, 0.0, 1.0]);
    }

    #[test]
    fn construction_and_axis_lines() {
        let _kernel = kernel();
        let (mut part, _) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let id = part.features[0].id;
        let sk = part.sketch_mut(id).unwrap();
        sk.shapes.push(path(&[(0.0, 50.0, 0.0), (30.0, 54.0, 0.0)], false));
        assert_eq!(sk.nearest_line(DVec2::new(15.0, 52.0), 3.0), Some((1, 0)));
        sk.make_axis(1, 0, true).unwrap();
        assert!((sk.shapes[1].points()[1].y - 50.0).abs() < 1e-9);
        assert!((sk.shapes[1].points()[1].x - (30.0f64 * 30.0 + 16.0).sqrt()).abs() < 1e-9);
        sk.make_axis(1, 0, false).unwrap();
        assert!((sk.shapes[1].points()[1].x).abs() < 1e-9);
        // Линия построения в тело не входит, даже незамкнутая.
        sk.set_construction(1, 0, true).unwrap();
        assert!(sk.shapes[1].is_construction());
        let body = part.rebuild(None);
        assert!(part.features[1].error.is_none(), "{:?}", part.features[1].error);
        assert!(body.is_some());
    }

    #[test]
    fn points_horizontal_vertical_and_origin() {
        let mut s = Sketch::new(Plane::TOP, vec![path(&[(5.0, 3.0, 0.0), (30.0, 10.0, 0.0), (50.0, 40.0, 0.0)], false)]);
        let (a, b, c) = (DimRef::Point(0, 0), DimRef::Point(0, 1), DimRef::Point(0, 2));
        assert_eq!(s.relations(a, b), vec![Relation::Coincident, Relation::Horizontal, Relation::Vertical]);
        s.apply_relation(b, c, Relation::Horizontal).unwrap();
        assert!((s.shapes[0].points()[2].y - 10.0).abs() < 1e-9);
        s.apply_relation(b, a, Relation::Vertical).unwrap();
        assert!((s.shapes[0].points()[0].x - 30.0).abs() < 1e-9);
        // Начало координат неподвижно: к нему подтягивается точка.
        s.apply_relation(DimRef::Origin, b, Relation::Vertical).unwrap();
        assert!(s.shapes[0].points()[1].x.abs() < 1e-9);
        s.apply_relation(DimRef::Origin, b, Relation::Coincident).unwrap();
        assert!(s.shapes[0].points()[1].length() < 1e-9);
    }

    #[test]
    fn choose_extrude_regions() {
        let _kernel = kernel();
        // Два отдельных прямоугольника и окружность внутри первого.
        let shapes = vec![
            rect(0.0, 0.0, 40.0, 30.0),
            rect(60.0, 0.0, 20.0, 20.0),
            SketchShape::Circle { cx: 20.0, cy: 15.0, r: 5.0 },
        ];
        let mut part = TestPart::default();
        let sk = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, shapes)));
        let boss = part.add("Бобышка", FeatureKind::Boss { sketch: sk, depth: 10.0, flip: false });
        let volume = |part: &mut TestPart| {
            let body = part.rebuild(None).expect("тело");
            let mesh = RenderMesh::from_shape(&body);
            let (lo, hi) = mesh.bounds.unwrap();
            (hi - lo, part.features.iter().find_map(|f| f.error.clone()))
        };
        // По умолчанию: оба прямоугольника, окружность — отверстие.
        assert_eq!(part.sketch(sk).unwrap().active_regions(boss), vec![0, 1]);
        let (size, error) = volume(&mut part);
        assert!(error.is_none() && (size.x - 80.0).abs() < 1e-6, "{size:?} {error:?}");
        // Только второй прямоугольник.
        let s = part.sketch_mut(sk).unwrap();
        s.toggle_region(boss, 0);
        assert_eq!(s.regions_of(boss), Some(&[1usize][..]));
        let (size, _) = volume(&mut part);
        assert!((size.x - 20.0).abs() < 1e-6, "{size:?}");
        // Остров: окружность сама по себе.
        let s = part.sketch_mut(sk).unwrap();
        s.toggle_region(boss, 1);
        s.toggle_region(boss, 2);
        let (size, _) = volume(&mut part);
        assert!((size.x - 10.0).abs() < 1e-6, "{size:?}");
        // Удаление фигуры сдвигает номера выбранных областей.
        let s = part.sketch_mut(sk).unwrap();
        s.remove_shape(0);
        assert_eq!(s.regions_of(boss), Some(&[1usize][..]));
        // Возврат к областям по умолчанию.
        s.reset_regions(boss);
        assert!(s.regions_of(boss).is_none());
        // Пустой выбор — ошибка построения, а не паника.
        s.toggle_region(boss, 0);
        s.toggle_region(boss, 1);
        let s = part.sketch_mut(sk).unwrap();
        if s.default_regions().len() == 2 {
            s.toggle_region(boss, 0);
            s.toggle_region(boss, 1);
        }
        let _ = part.rebuild(None);
    }

    #[test]
    fn align_segment_midpoints() {
        let mut s = Sketch::new(
            Plane::TOP,
            vec![path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false), path(&[(5.0, 10.0, 0.0), (15.0, 18.0, 0.0)], false)],
        );
        let (mid_a, mid_b) = (Pick::Mid(0, 0), Pick::Mid(1, 0));
        assert_eq!(s.pick_pos(mid_a), Some(DVec2::new(10.0, 0.0)));
        // Середина первой на 10 по X: вторая фигура сдвигается так, чтобы её начало встало на X = 10.
        s.align(mid_a, Pick::Ref(DimRef::Point(1, 0)), Relation::Vertical).unwrap();
        assert!((s.shapes[1].points()[0].x - 10.0).abs() < 1e-9);
        // Середина второй встаёт на горизонталь середины первой.
        s.align(mid_a, mid_b, Relation::Horizontal).unwrap();
        assert!(s.pick_pos(mid_b).unwrap().y.abs() < 1e-9);
        // Совпадение середин; начало координат — только первой точкой.
        s.align(mid_a, mid_b, Relation::Coincident).unwrap();
        assert!((s.pick_pos(mid_b).unwrap() - DVec2::new(10.0, 0.0)).length() < 1e-9);
        s.align(Pick::Ref(DimRef::Origin), mid_b, Relation::Vertical).unwrap();
        assert!(s.pick_pos(mid_b).unwrap().x.abs() < 1e-9);
        // Рядом с серединой отрезка она находится щелчком, а вершины важнее.
        assert_eq!(s.pick_point(DVec2::new(0.1, 0.1), 1.0), Some(Pick::Ref(DimRef::Point(0, 0))));
        assert!(matches!(s.pick_point(s.pick_pos(mid_a).unwrap() + DVec2::new(0.2, 0.0), 1.0), Some(Pick::Mid(0, 0))));
    }

    #[test]
    fn dimension_to_body_edge_follows_body() {
        let _kernel = kernel();
        // Брусок 40×30×20 и эскиз на его правой грани (x = 40): оси эскиза — Y и Z мира.
        let mut part = TestPart::default();
        let base = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])));
        part.add("Бобышка", FeatureKind::Boss { sketch: base, depth: 20.0, flip: false });
        let face = Plane { origin: DVec3::new(40.0, 0.0, 0.0), x: DVec3::Y, y: DVec3::Z };
        let circle = SketchShape::Circle { cx: 15.0, cy: 5.0, r: 3.0 };
        let on_face = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(face, vec![circle])));
        part.rebuild(None);
        part.refresh_ext(on_face);
        // Верхнее ребро грани (z = 20) есть только у тела — его можно выбрать для размера.
        let sk = part.sketch(on_face).unwrap();
        let top = sk.pick_ref(DVec2::new(15.0, 20.1), 0.5).expect("ребро тела не выбирается");
        assert!(matches!(top, DimRef::Ext(BODY, k, 0, true) if k >= BODY_CANDIDATE), "{top:?}");
        let center = DimRef::Point(0, 0);
        let dim = sk.pair_dim(top, center).unwrap();
        assert!((sk.dim_value(&dim).unwrap() - 15.0).abs() < 1e-6);
        // Поставленный размер запоминает ребро постоянной ссылкой; новое значение двигает окружность.
        let sk = part.sketch_mut(on_face).unwrap();
        let i = sk.store_dim(dim);
        let stored = sk.dims[i];
        assert_eq!(sk.body_refs.len(), 1);
        assert!(matches!(stored, Dim::Distance(DimRef::Ext(BODY, 0, 0, true), _, _)), "{stored:?}");
        sk.set_dim(&stored, 8.0).unwrap();
        assert!((sk.shapes[0].points()[0].y - 12.0).abs() < 1e-6, "{:?}", sk.shapes[0].points());
        // Ссылка переживает сохранение в файл.
        let json = serde_json::to_string(&*part).unwrap();
        let mut part: TestPart = serde_json::from_str::<Part>(&json).unwrap().into();
        // Брусок стал выше: ребро нашлось на новом месте, размер показывает новое расстояние.
        if let FeatureKind::Boss { depth, .. } = &mut part.features[1].kind {
            *depth = 25.0;
        }
        part.rebuild(None);
        part.refresh_ext(on_face);
        let sk = part.sketch(on_face).unwrap();
        assert!((sk.dim_value(&sk.dims[0]).unwrap() - 13.0).abs() < 1e-6, "{:?}", sk.dim_value(&sk.dims[0]));
    }

    #[test]
    fn dimension_to_previous_sketch() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let first = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])));
        let second = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(50.0, 5.0, 10.0, 10.0)])));
        part.refresh_ext(second);
        let sk = part.sketch(second).unwrap();
        // Точки и стороны первого эскиза видны во втором и находятся щелчком.
        let corner = sk.pick_ref(DVec2::new(40.2, 30.1), 1.0);
        assert_eq!(corner, Some(DimRef::Ext(first, 0, 2, false)));
        let side = sk.pick_ref(DVec2::new(20.0, 0.2), 1.0);
        assert_eq!(side, Some(DimRef::Ext(first, 0, 0, true)));
        // Расстояние от угла первого эскиза до угла нового: 10 по X и 25 по Y.
        let near = DimRef::Point(0, 0);
        let dim = sk.pair_dim(corner.unwrap(), near).unwrap();
        assert_eq!(dim, Dim::Distance(corner.unwrap(), near, DimMode::Vertical));
        assert!((sk.dim_value(&dim).unwrap() - 25.0).abs() < 1e-9);
        // Новое значение двигает свою фигуру, внешняя остаётся на месте.
        let sk = part.sketch_mut(second).unwrap();
        sk.set_dim(&dim, 5.0).unwrap();
        assert!((sk.shapes[0].points()[0].y - 25.0).abs() < 1e-9);
        // Если внешний элемент указан вторым, всё равно двигается свой.
        let flipped = Dim::Distance(near, corner.unwrap(), DimMode::Horizontal);
        sk.set_dim(&flipped, 20.0).unwrap();
        assert!((sk.shapes[0].points()[0].x - 60.0).abs() < 1e-9, "{:?}", sk.shapes[0].points());
        // Расстояние от точки до стороны (внешний отрезок — первый).
        let line_dim = sk.pair_dim(side.unwrap(), near).unwrap();
        assert!((sk.dim_value(&line_dim).unwrap() - 25.0).abs() < 1e-9);
        // Совпадение с внешней точкой: своя фигура встаёт на неё.
        sk.align(Pick::Ref(corner.unwrap()), Pick::Ref(near), Relation::Coincident).unwrap();
        assert!((sk.shapes[0].points()[0] - DVec2::new(40.0, 30.0)).length() < 1e-9);
    }

    #[test]
    fn round_only_chosen_corners() {
        let mut s = Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)]);
        // Два угла из четырёх: остальные остаются острыми.
        assert_eq!(s.round_corner_set(0, &[0, 2], 5.0, false), Ok(2));
        let SketchShape::Path { points, closed: true } = &s.shapes[0] else { panic!() };
        assert_eq!(points.len(), 6);
        assert_eq!(points.iter().filter(|p| p.bulge != 0.0).count(), 2);
        // Невозможный угол: фигура не меняется целиком.
        let mut t = Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 4.0, 4.0)]);
        let before = t.shapes[0].clone();
        assert!(t.round_corner_set(0, &[0, 1], 3.0, false).is_err());
        assert_eq!(t.shapes[0], before);
    }

    #[test]
    fn stretch_from_anchor() {
        let mut r = rect(10.0, 10.0, 40.0, 30.0);
        // Якорь — левый нижний угол (10, 10); противоположный угол (50, 40) уходит в (90, 70).
        r.stretch(DVec2::new(10.0, 10.0), 2.0, 2.0);
        assert_eq!(r, rect(10.0, 10.0, 80.0, 60.0));
        // Растяжение с отражением: прямоугольник остаётся прямоугольником с положительными размерами.
        r.stretch(DVec2::new(10.0, 10.0), -0.5, 1.0);
        assert_eq!(r, rect(-30.0, 10.0, 40.0, 60.0));
        let mut p = path(&[(0.0, 0.0, 0.5), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)], true);
        p.stretch(DVec2::ZERO, 2.0, 2.0);
        assert_eq!(p.points()[2], DVec2::new(20.0, 20.0));
        let SketchShape::Path { points, .. } = &p else { panic!() };
        assert!((points[0].bulge - 0.5).abs() < 1e-12);
    }

    #[test]
    fn second_offset_resizes_instead_of_moving() {
        let mut s = Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)]);
        let (left, right) = (DimRef::Point(0, 0), DimRef::Point(0, 1));
        let from_left = Dim::Distance(DimRef::Origin, left, DimMode::Horizontal);
        let from_right = Dim::Distance(DimRef::Origin, right, DimMode::Horizontal);
        // Первый отступ сдвигает фигуру целиком.
        s.store_dim(from_left);
        s.set_dim(&from_left, 5.0).unwrap();
        assert_eq!(s.shapes[0], rect(5.0, 0.0, 40.0, 30.0));
        // Второй — от противоположной стороны: первый отступ остаётся, меняется ширина.
        s.store_dim(from_right);
        s.set_dim(&from_right, 50.0).unwrap();
        assert_eq!(s.shapes[0], rect(5.0, 0.0, 45.0, 30.0));
        assert!((s.dim_value(&from_left).unwrap() - 5.0).abs() < 1e-9);
        // Теперь меняем первый: правый край стоит на месте, меняется ширина с другой стороны.
        s.set_dim(&from_left, 8.0).unwrap();
        assert_eq!(s.shapes[0], rect(8.0, 0.0, 42.0, 30.0));
        assert!((s.dim_value(&from_right).unwrap() - 50.0).abs() < 1e-9);
    }

    /// Замер времени построения по элементам файла (запуск вручную: cargo test time_file -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn time_file() {
        let _kernel = kernel();
        let path = std::env::var("MS3D_FILE").unwrap_or_else(|_| "samples/КрышкаRP2040.ms3d".into());
        let mut part: TestPart = serde_json::from_str::<Part>(&std::fs::read_to_string(path).unwrap()).unwrap().into();
        let total = std::time::Instant::now();
        let mut last = total.elapsed();
        loop {
            let (_, pending) = part.rebuild_step(None, 1);
            let now = total.elapsed();
            let i = pending.map_or(part.features.len(), |i| i);
            if now - last > std::time::Duration::from_millis(30) {
                println!("до элемента {i:>2}: {:>7.0} мс (очередной построен: {})", (now - last).as_secs_f64() * 1000.0, part.features.get(i.saturating_sub(1)).map_or("", |f| f.name.as_str()));
            }
            last = now;
            if pending.is_none() {
                break;
            }
        }
        println!("итого {:.1} с", total.elapsed().as_secs_f64());
    }

    #[test]
    fn groups_in_tree() {
        use TreeItem::{Feature as F, Group as G};
        let mut part = Part::default();
        let ids: Vec<u64> = (0..4)
            .map(|_| part.add("Эскиз", FeatureKind::Sketch(sketch(vec![rect(0.0, 0.0, 1.0, 1.0)]))))
            .collect();
        let g = part.add_group(&[ids[1], ids[3]]);
        assert_eq!(
            part.tree_rows(),
            [(F(ids[0]), false), (G(g), false), (F(ids[1]), true), (F(ids[3]), true), (F(ids[2]), false)]
        );
        part.groups[0].collapsed = true;
        assert_eq!(part.tree_rows(), [(F(ids[0]), false), (G(g), false), (F(ids[2]), false)]);
        // Группы сохраняются в файле; старые файлы без групп читаются.
        let saved: Part = serde_json::from_str(&serde_json::to_string(&part).unwrap()).unwrap();
        assert!(saved.groups[0].collapsed && saved.groups[0].members == [ids[1], ids[3]]);
        assert!(serde_json::from_str::<Part>(r#"{"features":[],"next_id":0}"#).unwrap().groups.is_empty());
        // Элемент переходит в новую группу; опустевшая и удалённая группы исчезают.
        let g2 = part.add_group(&[ids[3], ids[2]]);
        part.remove(ids[1]);
        assert_eq!(part.tree_rows(), [(F(ids[0]), false), (G(g2), false), (F(ids[2]), true), (F(ids[3]), true)]);
        part.remove_group(g2);
        assert!(part.groups.is_empty() && part.features.len() == 3);
    }

    #[test]
    fn sketch_transforms() {
        // Поворот прямоугольника делает из него контур.
        let mut r = rect(0.0, 0.0, 4.0, 2.0);
        assert!(close(r.center(), 2.0, 1.0));
        r.rotate(DVec2::ZERO, std::f64::consts::FRAC_PI_2);
        let p = r.points();
        assert!(close(p[0], 0.0, 0.0) && close(p[1], 0.0, 4.0) && close(p[2], -2.0, 4.0) && close(p[3], -2.0, 0.0), "{p:?}");
        // Масштаб.
        let mut c = SketchShape::Circle { cx: 2.0, cy: 0.0, r: 1.0 };
        c.scale(DVec2::ZERO, 3.0).unwrap();
        assert_eq!(c, SketchShape::Circle { cx: 6.0, cy: 0.0, r: 3.0 });
        assert!(c.scale(DVec2::ZERO, 0.0).is_err());
        // Зеркало: прямоугольник остаётся прямоугольником, у контура дуги меняют направление.
        let mut r = rect(1.0, 2.0, 4.0, 3.0);
        r.mirror(DVec2::ZERO, DVec2::Y);
        assert_eq!(r, rect(-5.0, 2.0, 4.0, 3.0));
        let mut slot = path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 1.0), (20.0, 10.0, 0.0), (0.0, 10.0, 0.0)], true);
        slot.mirror(DVec2::ZERO, DVec2::Y);
        let SketchShape::Path { points, .. } = &slot else { panic!() };
        assert!(close(points[1].pos(), -20.0, 0.0) && points[1].bulge == -1.0);
        let far = slot.outline().iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        assert!((far + 25.0).abs() < 1e-6, "полукруг по-прежнему выпуклый наружу: {far}");
    }

    #[test]
    fn contour_offset() {
        assert_eq!(rect(0.0, 0.0, 4.0, 2.0).offset(1.0).unwrap(), rect(-1.0, -1.0, 6.0, 4.0));
        assert!(rect(0.0, 0.0, 4.0, 2.0).offset(-1.0).is_err());
        assert_eq!(
            SketchShape::Circle { cx: 1.0, cy: 1.0, r: 2.0 }.offset(-0.5).unwrap(),
            SketchShape::Circle { cx: 1.0, cy: 1.0, r: 1.5 }
        );
        // «Г»: наружу — независимо от направления обхода.
        let out = l_shape().offset(1.0).unwrap().points();
        assert!(close(out[0], -1.0, -1.0) && close(out[1], 31.0, -1.0) && close(out[2], 31.0, 11.0), "{out:?}");
        assert!(close(out[3], 11.0, 11.0) && close(out[4], 11.0, 26.0) && close(out[5], -1.0, 26.0), "{out:?}");
        let mut reversed = l_shape();
        if let SketchShape::Path { points, .. } = &mut reversed {
            points.reverse();
        }
        let out = reversed.offset(1.0).unwrap().points();
        assert!(out.iter().any(|p| close(*p, -1.0, -1.0)) && out.iter().any(|p| close(*p, 31.0, 11.0)), "{out:?}");
        let inner = l_shape().offset(-2.0).unwrap().points();
        assert!(close(inner[0], 2.0, 2.0) && close(inner[3], 8.0, 8.0), "{inner:?}");
        assert!(l_shape().offset(-6.0).is_err(), "полка «Г» схлопывается");
        // Паз с полукруглым торцом: дуга стыкуется по касательной и остаётся дугой.
        let slot = path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 1.0), (20.0, 10.0, 0.0), (0.0, 10.0, 0.0)], true);
        let grown = slot.offset(2.0).unwrap();
        let SketchShape::Path { points, .. } = &grown else { panic!() };
        assert!(close(points[1].pos(), 20.0, -2.0) && close(points[2].pos(), 20.0, 12.0) && points[1].bulge == 1.0);
        let reach = grown.outline().iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        assert!((reach - 27.0).abs() < 1e-6, "{reach}");
    }

    #[test]
    fn rounded_and_chamfered_corners() {
        let _kernel = kernel();
        // Скругление одного угла прямоугольника.
        let mut r = rect(0.0, 0.0, 40.0, 30.0);
        assert_eq!(r.round_corners(Some(1), 5.0, false), Ok(1));
        let SketchShape::Path { points, closed: true } = &r else { panic!() };
        assert_eq!(points.len(), 5);
        assert!(close(points[1].pos(), 35.0, 0.0) && close(points[2].pos(), 40.0, 5.0));
        let (a, b, bulge) = r.segment(1).unwrap();
        assert!((arc_radius(a, b, bulge) - 5.0).abs() < 1e-9 && close(arc_center(a, b, bulge), 35.0, 5.0));
        // Все углы; тело из такого контура строится, по вертикали — 4 цилиндрические грани.
        let mut all = rect(0.0, 0.0, 40.0, 30.0);
        assert_eq!(all.round_corners(None, 5.0, false), Ok(4));
        let (part, body) = extruded(all, 10.0);
        assert!(part.features[1].error.is_none(), "{:?}", part.features[1].error);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!((mesh.faces.len(), mesh.faces.iter().filter(|f| !f.planar).count()), (10, 4));
        assert!(mesh.pick(DVec3::new(0.5, 0.5, 50.0), -DVec3::Z).is_none());
        // Внутренний угол «Г» скругляется в другую сторону; фаска — отрезком.
        let mut l = l_shape();
        l.round_corners(Some(3), 2.0, false).unwrap();
        let (a, b, bulge) = l.segment(3).unwrap();
        assert!(bulge < 0.0 && close(arc_center(a, b, bulge), 12.0, 12.0), "{a:?} {b:?} {bulge}");
        let mut c = rect(0.0, 0.0, 10.0, 10.0);
        c.round_corners(Some(0), 2.0, true).unwrap();
        let p = c.points();
        assert!(close(p[0], 0.0, 2.0) && close(p[1], 2.0, 0.0) && c.segment(0).unwrap().2 == 0.0, "{p:?}");
        // Не помещается / не угол.
        assert!(rect(0.0, 0.0, 4.0, 4.0).round_corners(Some(0), 5.0, false).is_err());
        // В эскизе скругление убирает размеры этой фигуры (номера её точек сдвинулись), чужие остаются.
        let mut s = sketch(vec![rect(0.0, 0.0, 10.0, 10.0), SketchShape::Circle { cx: 0.0, cy: 0.0, r: 1.0 }]);
        s.store_dim(s.element_dim(DimRef::Segment(0, 0)).unwrap());
        s.store_dim(Dim::Size(DimRef::Circle(1)));
        assert_eq!(s.round_corners(0, None, 1.0, true), Ok(4));
        assert_eq!(s.dims, [Dim::Size(DimRef::Circle(1))]);
        // Место размера хранится вместе с эскизом и забывается вместе с размером.
        s.set_dim_place(Dim::Size(DimRef::Circle(1)), DVec2::new(3.0, 4.0));
        s.set_dim_place(Dim::Size(DimRef::Circle(0)), DVec2::ONE);
        s.prune_dim_places();
        let saved: Sketch = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(saved.dim_place(&Dim::Size(DimRef::Circle(1))), Some(DVec2::new(3.0, 4.0)));
        assert!(SketchShape::Circle { cx: 0.0, cy: 0.0, r: 1.0 }.round_corners(None, 1.0, false).is_err());
    }

    #[test]
    fn sketch_patterns() {
        let mut s = sketch(vec![SketchShape::Circle { cx: 10.0, cy: 0.0, r: 1.0 }]);
        assert_eq!(s.pattern_grid(0, 3, 2, DVec2::new(5.0, 4.0)), Ok(5));
        assert_eq!(s.shapes.len(), 6);
        assert_eq!(s.shapes[5], SketchShape::Circle { cx: 20.0, cy: 4.0, r: 1.0 });
        assert!(s.pattern_grid(0, 1, 1, DVec2::ONE).is_err());
        let mut s = sketch(vec![SketchShape::Circle { cx: 10.0, cy: 0.0, r: 1.0 }]);
        assert_eq!(s.pattern_circle(0, 4, DVec2::ZERO, 360.0), Ok(3));
        assert!(close(s.shapes[1].points()[0], 0.0, 10.0) && close(s.shapes[3].points()[0], 0.0, -10.0));
        // Неполный круг: первая и последняя — на краях сектора.
        let mut s = sketch(vec![rect(10.0, -1.0, 2.0, 2.0)]);
        s.pattern_circle(0, 3, DVec2::ZERO, 180.0).unwrap();
        assert!(close(s.shapes[2].center(), -11.0, 0.0), "{:?}", s.shapes[2].center());
    }

    #[test]
    fn faces_know_their_edges() {
        let _kernel = kernel();
        let (_, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert!(mesh.faces.iter().all(|f| f.edges.len() == 4));
        // У цилиндра шов боковой грани ребром не считается.
        let (_, body) = extruded(SketchShape::Circle { cx: 0.0, cy: 0.0, r: 5.0 }, 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let side = mesh.faces.iter().find(|f| !f.planar).unwrap();
        assert_eq!(side.edges.len(), 2);
        assert!(side.edges.iter().all(|e| mesh.edges.iter().any(|m| (m.mid - *e).length() < 1e-6)));
    }

    #[test]
    fn stored_dimensions() {
        let mut s = sketch(vec![rect(0.0, 0.0, 4.0, 3.0), l_shape(), SketchShape::Circle { cx: 50.0, cy: 40.0, r: 2.0 }]);
        // Отрезок — это расстояние между его концами; дуга и окружность — радиус и диаметр.
        let bottom = s.element_dim(DimRef::Segment(1, 0)).unwrap();
        assert_eq!(bottom, Dim::Distance(DimRef::Point(1, 0), DimRef::Point(1, 1), DimMode::Aligned));
        assert!(s.dim_has_modes(&bottom));
        let width = s.element_dim(DimRef::Segment(0, 0)).unwrap();
        let diameter = s.element_dim(DimRef::Circle(2)).unwrap();
        assert_eq!(diameter, Dim::Size(DimRef::Circle(2)));
        assert!(s.element_dim(DimRef::Point(1, 0)).is_none());
        // Размер по концам отрезка ведёт себя как длина: соседние стороны остаются прямыми.
        s.set_dim(&bottom, 40.0).unwrap();
        assert!(close(s.shapes[1].points()[2], 40.0, 10.0));
        s.set_dim(&width, 8.0).unwrap();
        assert_eq!(s.shapes[0], rect(0.0, 0.0, 8.0, 3.0));

        assert_eq!((s.store_dim(width), s.store_dim(bottom), s.store_dim(diameter), s.store_dim(bottom)), (0, 1, 2, 1));
        let to_origin = Dim::Distance(DimRef::Origin, DimRef::Point(2, 0), DimMode::Horizontal);
        s.store_dim(to_origin);
        // Размеры сохраняются в файле; старые эскизы без размеров читаются.
        let saved: Sketch = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(saved.dims, s.dims);
        let old = r#"{"plane":{"origin":[0,0,0],"x":[1,0,0],"y":[0,1,0]},"shapes":[]}"#;
        assert!(serde_json::from_str::<Sketch>(old).unwrap().dims.is_empty());
        // Удаление фигуры убирает её размеры и не сбивает остальные.
        s.remove_shape(1);
        assert_eq!(
            s.dims,
            [width, Dim::Size(DimRef::Circle(1)), Dim::Distance(DimRef::Origin, DimRef::Point(1, 0), DimMode::Horizontal)]
        );
        assert_eq!(s.dim_value(&s.dims[1]), Some(4.0));
    }

    #[test]
    fn picking_dimension_references() {
        let s = sketch(vec![l_shape(), SketchShape::Circle { cx: 50.0, cy: 40.0, r: 2.0 }]);
        assert_eq!(s.pick_ref(DVec2::new(30.2, 0.1), 0.5), Some(DimRef::Point(0, 1)));
        assert_eq!(s.pick_ref(DVec2::new(15.0, 0.2), 0.5), Some(DimRef::Segment(0, 0)));
        assert_eq!(s.pick_ref(DVec2::new(-0.2, 12.0), 0.5), Some(DimRef::Segment(0, 5)));
        assert_eq!(s.pick_ref(DVec2::new(52.1, 40.0), 0.5), Some(DimRef::Circle(1)));
        assert_eq!(s.pick_ref(DVec2::new(50.0, 40.1), 0.5), Some(DimRef::Point(1, 0)));
        assert_eq!(s.pick_ref(DVec2::new(20.0, 20.0), 0.5), None);
        let free = sketch(vec![]);
        assert_eq!(free.pick_ref(DVec2::new(0.1, 0.1), 0.5), Some(DimRef::Origin));
    }

    #[test]
    fn bad_contours_are_errors() {
        let _kernel = kernel();
        let open = path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)], false);
        let (part, body) = extruded(open, 5.0);
        assert!(body.is_none() && part.features[1].error.is_some());

        let bow_tie = path(&[(0.0, 0.0, 0.0), (10.0, 10.0, 0.0), (10.0, 0.0, 0.0), (0.0, 10.0, 0.0)], true);
        let (part, body) = extruded(bow_tie, 5.0);
        assert!(body.is_none());
        assert!(part.features[1].error.as_deref().unwrap().contains("пересекает"));
    }

    #[test]
    fn fillet_and_chamfer() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!(mesh.edges.len(), 12);
        let vertical: Vec<DVec3> =
            mesh.edges.iter().filter(|e| (e.mid.z - 5.0).abs() < 1e-6).map(|e| e.mid).collect();
        assert_eq!(vertical.len(), 4);

        let fillet = part.add("Скругление", FeatureKind::Fillet { edges: vertical.clone(), radius: 5.0 });
        let body = part.rebuild(None).unwrap();
        assert!(part.feature(fillet).unwrap().error.is_none(), "{:?}", part.feature(fillet).unwrap().error);
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!(mesh.faces.len(), 10, "6 граней + 4 скругления");
        assert!(mesh.pick(DVec3::new(0.5, 0.5, 50.0), -DVec3::Z).is_none(), "угол срезан скруглением");

        // Фаска на верхнем ребре (после скругления оно стало короче, но середина та же).
        // Верхний контур теперь гладкий, поэтому ядро ведёт фаску по всей касательной цепочке:
        // 4 прямых участка + 4 дуги = 8 новых граней.
        let top_edge = mesh
            .edges
            .iter()
            .find(|e| (e.mid - DVec3::new(20.0, 0.0, 10.0)).length() < 1e-6)
            .expect("верхнее переднее ребро")
            .mid;
        let chamfer = part.add("Фаска", FeatureKind::Chamfer { edges: vec![top_edge], distance: 2.0 });
        let body = part.rebuild(None).unwrap();
        assert!(part.feature(chamfer).unwrap().error.is_none(), "{:?}", part.feature(chamfer).unwrap().error);
        assert_eq!(RenderMesh::from_shape(&body).faces.len(), 18);
    }

    #[test]
    fn sample_part_surface_is_closed() {
        let _kernel = kernel();
        // Скругление цепочки рёбер через паз: при исходном порядке рёбер ядро выворачивает две грани.
        let json = std::fs::read_to_string("samples/деталь-пример.ms3d").unwrap();
        let mut part: TestPart = serde_json::from_str::<Part>(&json).unwrap().into();
        let body = part.rebuild(None).expect("тело примера");
        assert!(body.faces().all(|f| f.surface_area() > 0.0));
        // Рёбра «Скругления9» после правок размеров сдвинулись — теперь они находятся заново, и всё строится.
        let failed: Vec<u64> = part.features.iter().filter(|f| f.error.is_some()).map(|f| f.id).collect();
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(RenderMesh::from_shape(&body).torn_edges(), 0);
    }

    /// Брусок с пазом из трёх дуг, стыкующихся под углом (как в `samples/деталь2.ms3d`),
    /// и середины этих дуг на торце.
    fn block_with_round_groove() -> (TestPart, Vec<DVec3>) {
        let mut part = TestPart::default();
        let base = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::FRONT, vec![rect(-1.0, 0.0, 36.0, 36.0)])),
        );
        part.add("Бобышка", FeatureKind::Boss { sketch: base, depth: 30.0, flip: false });
        let plane = Plane { origin: DVec3::new(17.0, -30.0, 18.0), ..Plane::FRONT };
        let groove = path(
            &[
                (-9.0, -18.0, -0.5489458918550271),
                (-9.0, -7.0, -0.44906606431025514),
                (9.0, -7.0, -0.5781474402824104),
                (9.0, -18.0, 0.0),
            ],
            true,
        );
        let cut = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(plane, vec![groove])));
        part.add("Вырез", FeatureKind::Cut { sketch: cut, depth: 10.0, through_all: true, flip: false });
        let body = part.rebuild(None).expect("брусок с пазом");
        let arcs: Vec<DVec3> = RenderMesh::from_shape(&body)
            .edges
            .iter()
            .filter(|e| e.points.len() > 2 && e.points.iter().all(|p| (p.y + 30.0).abs() < 1e-6))
            .map(|e| e.mid)
            .collect();
        assert_eq!(arcs.len(), 3);
        (part, arcs)
    }

    #[test]
    fn fillet_around_groove_is_closed() {
        // При исходном порядке рёбер ядро выворачивает поверхность у средней дуги.
        let _kernel = kernel();
        let (mut part, arcs) = block_with_round_groove();
        let fillet = part.add("Скругление", FeatureKind::Fillet { edges: arcs, radius: 2.0 });
        let body = part.rebuild(None).unwrap();
        assert!(part.feature(fillet).unwrap().error.is_none(), "{:?}", part.feature(fillet).unwrap().error);
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!((mesh.faces.len(), mesh.torn_edges()), (13, 0));
    }

    #[test]
    fn torn_fillet_is_an_error() {
        // Одну среднюю дугу с таким радиусом ядро скругляет с петлёй и разрывами — тело не портим.
        let _kernel = kernel();
        let (mut part, arcs) = block_with_round_groove();
        let middle = *arcs.iter().max_by(|a, b| a.z.total_cmp(&b.z)).unwrap();
        let started = std::time::Instant::now();
        let fillet = part.add("Скругление", FeatureKind::Fillet { edges: vec![middle], radius: 2.0 });
        let body = part.rebuild(None).unwrap();
        println!("torn fillet attempt: {:?}", started.elapsed());
        assert!(part.feature(fillet).unwrap().error.as_deref().unwrap().contains("разрывами"));
        assert_eq!(RenderMesh::from_shape(&body).faces.len(), 10, "тело осталось без скругления");
        // С меньшим радиусом то же ребро скругляется.
        let small = part.add("Скругление", FeatureKind::Fillet { edges: vec![middle], radius: 0.5 });
        let body = part.rebuild(None).unwrap();
        assert!(part.feature(small).unwrap().error.is_none());
        assert_eq!(RenderMesh::from_shape(&body).torn_edges(), 0);
    }

    #[test]
    fn impossible_fillet_is_an_error_not_a_crash() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let edges: Vec<DVec3> = mesh.edges.iter().map(|e| e.mid).collect();
        let fillet = part.add("Скругление", FeatureKind::Fillet { edges, radius: 500.0 });
        let body = part.rebuild(None);
        assert!(part.feature(fillet).unwrap().error.is_some());
        assert!(body.is_some(), "тело до скругления сохраняется");

        // Ребро, которого нет в теле.
        let ghost = part.add("Фаска", FeatureKind::Chamfer { edges: vec![DVec3::new(999.0, 0.0, 0.0)], distance: 1.0 });
        part.rebuild(None);
        assert!(part.feature(ghost).unwrap().error.as_deref().unwrap().contains("не найдено"));
    }

    #[test]
    fn sketch_on_face_follows_boss_depth() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let sk1 = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])));
        let boss1 = part.add("Бобышка-Вытянуть", FeatureKind::Boss { sketch: sk1, depth: 10.0, flip: false });
        let body1 = part.rebuild(None).unwrap();
        let top_face = RenderMesh::from_shape(&body1)
            .faces
            .into_iter()
            .find(|f| f.planar && f.normal.z > 0.99)
            .unwrap();
        let mut sk2_data = Sketch::with_support(
            Plane::from_normal(top_face.origin, top_face.normal),
            Some(SketchSupport::Face { point: top_face.origin, normal: top_face.normal }),
        );
        sk2_data.shapes.push(SketchShape::Circle { cx: 0.0, cy: 0.0, r: 5.0 });
        let sk2 = part.add("Эскиз", FeatureKind::Sketch(sk2_data));
        part.add("Бобышка-Вытянуть", FeatureKind::Boss { sketch: sk2, depth: 5.0, flip: false });
        let body2 = part.rebuild(None).unwrap();
        let hi2 = RenderMesh::from_shape(&body2).bounds.unwrap().1;
        assert!((hi2.z - 15.0).abs() < 1e-4, "{hi2:?}");

        // Меняем глубину первой бобышки с 10 на 20 — второй эскиз и бобышка сдвигаются на 20..25 мм.
        if let FeatureKind::Boss { depth, .. } = &mut part.feature_mut(boss1).unwrap().kind {
            *depth = 20.0;
        }
        let body3 = part.rebuild(None).unwrap();
        let hi3 = RenderMesh::from_shape(&body3).bounds.unwrap().1;
        assert!((hi3.z - 25.0).abs() < 1e-4, "{hi3:?}");
    }

    #[test]
    fn persistent_relations_and_relative_dim_place() {
        let mut s = Sketch::new(
            Plane::TOP,
            vec![rect(0.0, 0.0, 20.0, 10.0), SketchShape::Circle { cx: 30.0, cy: 5.0, r: 2.0 }],
        );
        let d = Dim::Size(DimRef::Circle(1));
        s.store_dim(d);
        s.set_dim_place(d, DVec2::new(35.0, 8.0));
        // Привязываем центр окружности к углу прямоугольника по горизонтали.
        s.align(Pick::Ref(DimRef::Point(0, 2)), Pick::Ref(DimRef::Point(1, 0)), Relation::Horizontal)
            .unwrap();
        // Меняем высоту прямоугольника с 10 на 25 — окружность должна подняться на Y = 25,
        // а подпись её диаметра сместиться вслед за центром (35, 28).
        s.set_dim(&Dim::Size(DimRef::Segment(0, 1)), 25.0).unwrap();
        assert!((s.shapes[1].points()[0].y - 25.0).abs() < 1e-6);
        let place = s.dim_place(&d).unwrap();
        assert!((place - DVec2::new(35.0, 28.0)).length() < 1e-6, "{place:?}");
    }

    #[test]
    fn bvh_pick_matches_faces() {
        let _kernel = kernel();
        let (mut part, _) = extruded(rect(0.0, 0.0, 40.0, 30.0), 12.0);
        let sk2 = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(
                Plane::from_normal(DVec3::new(0.0, 0.0, 12.0), DVec3::Z),
                vec![SketchShape::Circle { cx: 20.0, cy: 15.0, r: 6.0 }],
            )),
        );
        part.add("Вырез-Вытянуть", FeatureKind::Cut { sketch: sk2, depth: 12.0, through_all: true, flip: false });
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        assert!(mesh.pick_hit(DVec3::new(20.0, 15.0, 50.0), -DVec3::Z).is_none());
        let hit = mesh.pick_hit(DVec3::new(5.0, 5.0, 50.0), -DVec3::Z).unwrap();
        assert!((hit.1 - 38.0).abs() < 1e-3, "{hit:?}");
    }

    #[test]
    fn locked_vertices_and_dimension_targets_hold_on_drag() {
        // Отрезок привязан к началу координат и имеет размер 20 мм; попытка утащить обе точки решается с сохранением длины и замка.
        let mut s = Sketch::new(Plane::TOP, vec![path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false)]);
        s.set_lock(DimRef::Point(0, 0), true);
        let d = Dim::Distance(DimRef::Point(0, 0), DimRef::Point(0, 1), DimMode::Aligned);
        s.store_dim(d);
        s.set_dim(&d, 20.0).unwrap();

        // Пытаемся сдвинуть заблокированную точку и свободную точку на (30, 40).
        if let SketchShape::Path { points, .. } = &mut s.shapes[0] {
            (points[0].x, points[0].y) = (5.0, 5.0);
            (points[1].x, points[1].y) = (30.0, 40.0);
        }
        // Точка 0 под замком не сдвигается (в данном тесте проверяем, что привязка к Origin тоже держит).
        let mut s2 = Sketch::new(Plane::TOP, vec![path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false)]);
        s2.align(Pick::Ref(DimRef::Origin), Pick::Ref(DimRef::Point(0, 0)), Relation::Coincident).unwrap();
        let d2 = Dim::Distance(DimRef::Point(0, 0), DimRef::Point(0, 1), DimMode::Aligned);
        s2.store_dim(d2);
        // Имитация перетаскивания вершины 1 в (30, 40): длина 20 мм и начало в (0, 0) должны сохраниться!
        if let SketchShape::Path { points, .. } = &mut s2.shapes[0] {
            (points[1].x, points[1].y) = (30.0, 40.0);
        }
        s2.solve_relations(&[(0, 1)]);
        let p0 = s2.shapes[0].points()[0];
        let p1 = s2.shapes[0].points()[1];
        assert!(p0.length() < 1e-6, "вершина в начале координат не оторвалась: {p0:?}");
        assert!(((p1 - p0).length() - 20.0).abs() < 1e-4, "размер 20 мм удержан: len={}", (p1 - p0).length());

        // Замок на точке 0 удерживает привязанную к ней точку 1 другой фигуры при её таскании.
        let mut s3 = Sketch::new(
            Plane::TOP,
            vec![
                path(&[(10.0, 10.0, 0.0), (30.0, 10.0, 0.0)], false),
                path(&[(10.0, 10.0, 0.0), (10.0, 25.0, 0.0)], false),
            ],
        );
        s3.set_lock(DimRef::Point(0, 0), true);
        s3.align(Pick::Ref(DimRef::Point(0, 0)), Pick::Ref(DimRef::Point(1, 0)), Relation::Coincident).unwrap();
        if let SketchShape::Path { points, .. } = &mut s3.shapes[1] {
            (points[0].x, points[0].y) = (22.0, 18.0);
        }
        s3.solve_relations(&[(1, 0)]);
        assert!((s3.shapes[0].points()[0] - DVec2::new(10.0, 10.0)).length() < 1e-6);
        assert!((s3.shapes[1].points()[0] - DVec2::new(10.0, 10.0)).length() < 1e-5);
    }

    #[test]
    fn extrude_selected_intersection_region_and_arc_center() {
        let _kernel = kernel();
        // Два пересекающихся прямоугольника [0..20, 0..10] и [10..30, 0..10]; выбираем только общую часть [10..20, 0..10].
        let mut part = TestPart::default();
        let sk_id = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 10.0), rect(10.0, 0.0, 20.0, 10.0)])),
        );
        let boss_id = part.add("Бобышка", FeatureKind::Boss { sketch: sk_id, depth: 5.0, flip: false });
        // Выбираем только общую область пересечения (15, 5) — аналогично выбору на чертеже перед выдавливанием.
        part.sketch_mut(sk_id).unwrap().set_region_anchors(boss_id, vec![DVec2::new(15.0, 5.0)]);
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let (lo, hi) = mesh.bounds.unwrap();
        assert!((lo.x - 10.0).abs() < 1e-3 && (hi.x - 20.0).abs() < 1e-3, "вытянута только область пересечения: {lo:?}..{hi:?}");
        assert!((hi.z - 5.0).abs() < 1e-3);

        // Переключение: сбрасываем и выключаем среднюю область, оставляя две крайних [0..10] и [20..30].
        part.sketch_mut(sk_id).unwrap().reset_regions(boss_id);
        assert!(part.sketch_mut(sk_id).unwrap().toggle_region_anchor(boss_id, DVec2::new(15.0, 5.0)));
        let body2 = part.rebuild(None).unwrap();
        let mesh2 = RenderMesh::from_shape(&body2);
        assert!(mesh2.pick_hit(DVec3::new(15.0, 5.0, 50.0), -DVec3::Z).is_none(), "в середине должно быть пусто");
        assert!(mesh2.pick_hit(DVec3::new(5.0, 5.0, 50.0), -DVec3::Z).is_some());
        assert!(mesh2.pick_hit(DVec3::new(25.0, 5.0, 50.0), -DVec3::Z).is_some());

        // Дуга по центру, радиусу и углам 0..270° + два отрезка замыкают сектор 3/4 круга.
        let arc = SketchShape::arc_from_center(DVec2::ZERO, 10.0, 0.0, 270.0, true).unwrap();
        let arc_pts = arc.points();
        assert!((arc_pts[0] - DVec2::new(10.0, 0.0)).length() < 1e-6);
        assert!((arc_pts[1] - DVec2::new(0.0, -10.0)).length() < 1e-6);
    }

    #[test]
    fn datum_plane_by_three_points_and_point_line() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let dp = DatumPlane::from_def(PlaneDef::ThreePoints([
            DVec3::new(0.0, 0.0, 10.0),
            DVec3::new(10.0, 0.0, 10.0),
            DVec3::new(0.0, 10.0, 20.0),
        ]))
        .unwrap();
        let plane_id = part.add("Плоскость1", FeatureKind::Plane(dp.clone()));
        let mut sk = Sketch::with_support(dp.plane, Some(SketchSupport::DatumPlane(plane_id)));
        sk.shapes.push(rect(0.0, 0.0, 10.0, 10.0));
        let sk_id = part.add("Эскиз", FeatureKind::Sketch(sk));
        part.add("Бобышка", FeatureKind::Boss { sketch: sk_id, depth: 4.0, flip: false });
        let body = part.rebuild(None).unwrap();
        let (lo, hi) = RenderMesh::from_shape(&body).bounds.unwrap();
        // Наклонная плоскость под 45°: высота верхней вершины = 10 + (10 + 4) / sqrt(2) ≈ 19.8995.
        assert!(hi.z > 19.8 && lo.z >= 9.9, "{lo:?}..{hi:?}");

        // Проверка плоскости по точке и прямой линии.
        let dp2 = DatumPlane::from_def(PlaneDef::PointAndLine {
            point: DVec3::new(0.0, 0.0, 5.0),
            line_a: DVec3::ZERO,
            line_b: DVec3::new(10.0, 0.0, 0.0),
        })
        .unwrap();
        assert!((dp2.plane.normal().abs() - DVec3::Y).length() < 1e-6);
        assert!(DatumPlane::from_def(PlaneDef::PointAndLine {
            point: DVec3::new(5.0, 0.0, 0.0),
            line_a: DVec3::ZERO,
            line_b: DVec3::new(10.0, 0.0, 0.0),
        })
        .is_err());

        assert!(dp.visible);
        if let FeatureKind::Plane(p) = &mut part.part.feature_mut(plane_id).unwrap().kind {
            p.visible = false;
        }
        assert!(!part.part.datum_plane(plane_id).unwrap().visible);
    }

    #[test]
    fn equal_and_tangent_relations() {
        let mut sk = Sketch::new(Plane::TOP, vec![]);
        sk.shapes.push(SketchShape::Path {
            points: vec![PathPoint::new(DVec2::ZERO), PathPoint::new(DVec2::new(10.0, 0.0))],
            closed: false,
        });
        sk.shapes.push(SketchShape::Path {
            points: vec![PathPoint::new(DVec2::new(0.0, 15.0)), PathPoint::new(DVec2::new(24.0, 15.0))],
            closed: false,
        });
        let a = DimRef::Segment(0, 0);
        let b = DimRef::Segment(1, 0);
        assert!(sk.all_relations(a, b).contains(&Relation::Equal));
        sk.apply_relation(a, b, Relation::Equal).unwrap();
        let len_a = sk.dim_value(&Dim::Size(a)).unwrap();
        let len_b = sk.dim_value(&Dim::Size(b)).unwrap();
        assert!((len_a - len_b).abs() < 1e-4, "ожидались равные длины: {len_a} vs {len_b}");

        // Равенство двух окружностей и сохранение при изменении диаметра одной из них.
        sk.shapes.push(SketchShape::Circle { cx: 0.0, cy: 0.0, r: 10.0 });
        sk.shapes.push(SketchShape::Circle { cx: 40.0, cy: 0.0, r: 20.0 });
        let c1 = DimRef::Circle(2);
        let c2 = DimRef::Circle(3);
        assert!(sk.all_relations(c1, c2).contains(&Relation::Equal));
        sk.apply_relation(c1, c2, Relation::Equal).unwrap();
        let r1 = match sk.shapes[2] { SketchShape::Circle { r, .. } => r, _ => unreachable!() };
        let r2 = match sk.shapes[3] { SketchShape::Circle { r, .. } => r, _ => unreachable!() };
        assert!((r1 - r2).abs() < 1e-4, "ожидались равные радиусы: {r1} vs {r2}");
        sk.set_dim(&Dim::Size(c1), 30.0).unwrap();
        let r2_after = match sk.shapes[3] { SketchShape::Circle { r, .. } => r, _ => unreachable!() };
        assert!((r2_after - 15.0).abs() < 1e-3, "вторая окружность должна подстроиться к r=15: {r2_after}");

        // Касательность окружности и отрезка.
        sk.set_lock(DimRef::Circle(2), true);
        assert!(sk.all_relations(a, c1).contains(&Relation::Tangent));
        sk.apply_relation(a, c1, Relation::Tangent).unwrap();
        let seg = sk.shapes[0].segment(0).unwrap();
        let dir = (seg.1 - seg.0).normalize();
        let perp_dist = (DVec2::ZERO - seg.0).perp_dot(dir).abs();
        assert!((perp_dist - 15.0).abs() < 1e-3, "ожидалась касательность на расстоянии r=15: {perp_dist}");
    }

    #[test]
    fn driven_and_conflicting_dimensions() {
        let mut sk = Sketch::new(Plane::TOP, vec![]);
        sk.shapes.push(SketchShape::Path {
            points: vec![PathPoint::new(DVec2::ZERO), PathPoint::new(DVec2::new(10.0, 0.0))],
            closed: false,
        });
        sk.set_lock(DimRef::Point(0, 0), true);
        let dim = Dim::Size(DimRef::Segment(0, 0));
        sk.store_dim(dim);
        sk.set_dim(&dim, 10.0).unwrap();

        // Обычный размер удерживает длину при попытке растянуть свободную вершину.
        if let SketchShape::Path { points, .. } = &mut sk.shapes[0] {
            points[1].x = 25.0;
        }
        sk.solve_relations(&[(0, 1)]);
        // Так как конец был передан в pinned, проверим удержание через перемещение без закрепления этого конца:
        if let SketchShape::Path { points, .. } = &mut sk.shapes[0] {
            points[1].x = 25.0;
        }
        sk.solve_relations(&[]);
        assert!((sk.dim_value(&dim).unwrap() - 10.0).abs() < 1e-3);

        // Справочный размер (в скобках) не удерживает длину.
        sk.set_driven(dim, true);
        assert!(sk.is_driven(&dim));
        if let SketchShape::Path { points, .. } = &mut sk.shapes[0] {
            points[1].x = 25.0;
        }
        sk.solve_relations(&[]);
        assert!((sk.dim_value(&dim).unwrap() - 25.0).abs() < 1e-3);

        // Конфликт: одновременно горизонтальность, вертикальность и фиксированная длина 10.
        sk.set_driven(dim, false);
        sk.set_dim(&dim, 10.0).unwrap();
        let _ = sk.align(Pick::Ref(DimRef::Point(0, 0)), Pick::Ref(DimRef::Point(0, 1)), Relation::Horizontal);
        let _ = sk.align(Pick::Ref(DimRef::Point(0, 0)), Pick::Ref(DimRef::Point(0, 1)), Relation::Vertical);
        sk.solve_relations(&[]);
        assert!(
            !sk.conflict_rels.is_empty() || !sk.conflict_dims.is_empty(),
            "должен обнаружиться конфликт ограничений"
        );
        assert!(sk.conflict_refs().contains(&DimRef::Segment(0, 0)));

        // Конфликт: точка 0 под замком, к точке 1 задан размер от начала координат X=10 и вертикальность с точкой 0.
        let mut sk2 = Sketch::new(
            Plane::TOP,
            vec![SketchShape::Path {
                points: vec![PathPoint::new(DVec2::ZERO), PathPoint::new(DVec2::new(10.0, 0.0))],
                closed: false,
            }],
        );
        sk2.set_lock(DimRef::Point(0, 0), true);
        let dx_dim = Dim::Distance(DimRef::Origin, DimRef::Point(0, 1), DimMode::Horizontal);
        sk2.store_dim(dx_dim);
        sk2.set_dim(&dx_dim, 10.0).unwrap();
        sk2.align(Pick::Ref(DimRef::Point(0, 0)), Pick::Ref(DimRef::Point(0, 1)), Relation::Vertical).unwrap();
        sk2.solve_relations(&[]);
        let refs2 = sk2.conflict_refs();
        assert!(refs2.contains(&DimRef::Origin) && refs2.contains(&DimRef::Point(0, 1)), "{refs2:?}");

        // Конфликт размера между двумя концами одного отрезка и вертикальности: красятся обе точки и отрезок.
        let mut sk3 = Sketch::new(
            Plane::TOP,
            vec![SketchShape::Path {
                points: vec![PathPoint::new(DVec2::ZERO), PathPoint::new(DVec2::new(10.0, 0.0))],
                closed: false,
            }],
        );
        let seg_dx = Dim::Distance(DimRef::Point(0, 0), DimRef::Point(0, 1), DimMode::Horizontal);
        sk3.store_dim(seg_dx);
        sk3.set_dim(&seg_dx, 10.0).unwrap();
        sk3.align(Pick::Ref(DimRef::Point(0, 0)), Pick::Ref(DimRef::Point(0, 1)), Relation::Vertical).unwrap();
        sk3.solve_relations(&[]);
        let refs3 = sk3.conflict_refs();
        assert!(refs3.contains(&DimRef::Point(0, 0)), "{refs3:?}");
        assert!(refs3.contains(&DimRef::Point(0, 1)), "{refs3:?}");
        assert!(refs3.contains(&DimRef::Segment(0, 0)), "{refs3:?}");
    }

    #[test]
    fn snap_and_bind_to_other_closed_sketch() {
        let _kernel = kernel();
        let mut part = TestPart::default();

        // Первый эскиз: редактируем его после создания второго закрытого эскиза.
        let mut first = Sketch::new(Plane::TOP, vec![]);
        first.shapes.push(path(&[(0.0, 0.0, 0.0), (5.0, 0.0, 0.0)], false));
        let first_id = part.add("Эскиз1", FeatureKind::Sketch(first));

        // Второй закрытый эскиз: отрезок (10, 0)-(30, 0) и окружность (50, 20, r=10).
        let mut second = Sketch::new(Plane::TOP, vec![]);
        second.shapes.push(path(&[(10.0, 0.0, 0.0), (30.0, 0.0, 0.0)], false));
        second.shapes.push(SketchShape::Circle { cx: 50.0, cy: 20.0, r: 10.0 });
        let second_id = part.add("Эскиз2", FeatureKind::Sketch(second));

        part.refresh_ext(first_id);
        let sk = part.part.sketch_mut(first_id).unwrap();

        // Привязка к вершине, линии, середине линии, центру и точке на окружности другого эскиза.
        assert_eq!(sk.pick_ref(DVec2::new(10.0, 0.0), 1.0), Some(DimRef::Ext(second_id, 0, 0, false)));
        assert_eq!(
            sk.pick_point(DVec2::new(20.0, 0.0), 1.0),
            Some(Pick::Ref(DimRef::Ext(second_id, 0, EXT_MID_BASE, false)))
        );
        assert_eq!(sk.pick_ref(DVec2::new(14.0, 0.0), 1.0), Some(DimRef::Ext(second_id, 0, 0, true)));
        assert_eq!(sk.pick_ref(DVec2::new(20.0, 0.0), 1.0), Some(DimRef::Ext(second_id, 0, 0, true)));
        assert_eq!(sk.pick_ref(DVec2::new(50.0, 20.0), 1.0), Some(DimRef::Ext(second_id, 1, 0, false)));
        assert_eq!(sk.pick_ref(DVec2::new(60.0, 20.0), 1.0), Some(DimRef::Ext(second_id, 1, EXT_QUAD_BASE, false)));

        // Живое совмещение точки с точкой на окружности (60, 20) и равенство с линией второго эскиза (длина 20).
        sk.align(Pick::Ref(DimRef::Ext(second_id, 1, EXT_QUAD_BASE, false)), Pick::Ref(DimRef::Point(0, 1)), Relation::Coincident)
            .unwrap();
        assert!((sk.shapes[0].points()[1] - DVec2::new(60.0, 20.0)).length() < 1e-6);

        sk.apply_relation(DimRef::Ext(second_id, 0, 0, true), DimRef::Segment(0, 0), Relation::Equal).unwrap();
        let len = (sk.shapes[0].points()[1] - sk.shapes[0].points()[0]).length();
        assert!((len - 20.0).abs() < 1e-4, "длина должна стать равной отрезку другого эскиза (20): {len}");
    }

    #[test]
    fn section_plane_contour_hatch_and_dimension_refs() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        // Куб [0..20, 0..20, 0..20] со сквозным круглым отверстием r=4 в центре (10, 10).
        let base_sk = part.add("Основа", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 20.0)])));
        part.add("Бобышка", FeatureKind::Boss { sketch: base_sk, depth: 20.0, flip: false });
        let hole_sk = part.add(
            "Отверстие",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle { cx: 10.0, cy: 10.0, r: 4.0 }],
            )),
        );
        part.add("Вырез", FeatureKind::Cut { sketch: hole_sk, depth: 20.0, through_all: true, flip: true });
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);

        // Касание верхней грани z = 20 не считается разрезом сквозь объект.
        let top_plane = Plane::from_normal(DVec3::new(0.0, 0.0, 20.0), DVec3::Z);
        let top_sec = mesh.slice_plane(top_plane.origin, top_plane.x, top_plane.y);
        assert!(top_sec.contours.is_empty(), "касание грани не должно давать штриховку среза");

        // Плоскость z = 10 проходит сквозь куб с отверстием: два контура (квадрат + отверстие) и штриховка.
        let mid_plane = Plane::from_normal(DVec3::new(0.0, 0.0, 10.0), DVec3::Z);
        let sec = mesh.slice_plane(mid_plane.origin, mid_plane.x, mid_plane.y);
        assert_eq!(sec.contours.len(), 2, "ожидались внешний квадрат и внутреннее отверстие: {}", sec.contours.len());
        assert!(!sec.hatch_lines.is_empty(), "должна быть штриховка среза");
        // Внутри отверстия (10, 10) радиуса 4 штриховок быть не должно.
        let center = DVec2::new(10.0, 10.0);
        for &(a, b) in &sec.hatch_lines {
            let mid = (a + b) * 0.5;
            assert!((mid - center).length() >= 3.8 || (b - a).length() > 8.0, "штрих заехал в отверстие: {a:?}..{b:?}");
        }
        assert!(sec.vertices.iter().any(|p| (*p - DVec2::ZERO).length() < 0.1));
        assert!(sec.midpoints.iter().any(|p| (*p - DVec2::new(10.0, 0.0)).length() < 0.1));

        // В новом эскизе на плоскости x = 10 (разрез поперёк куба и сквозного отверстия: две отдельные стенки)
        // углы и стороны контура пересечения доступны как внешние ссылки `BODY`.
        let vert_plane = Plane::from_normal(DVec3::new(10.0, 0.0, 0.0), DVec3::X);
        let vsec = mesh.slice_plane(vert_plane.origin, vert_plane.x, vert_plane.y);
        assert_eq!(vsec.contours.len(), 2, "по обе стороны от отверстия должны быть 2 замкнутых контура среза");
        let sec_sk_id = part.add("Эскиз_сечения", FeatureKind::Sketch(Sketch::new(vert_plane, vec![])));
        part.refresh_ext(sec_sk_id);
        let sk = part.part.sketch_mut(sec_sk_id).unwrap();
        let corner_in_2d = vert_plane.to_local(DVec3::new(10.0, 6.0, 20.0));
        let side_in_2d = vert_plane.to_local(DVec3::new(10.0, 6.0, 10.0));
        assert!(matches!(sk.pick_ref(corner_in_2d, 0.5), Some(DimRef::Ext(BODY, _, _, false))));
        assert!(matches!(sk.pick_ref(side_in_2d, 0.5), Some(DimRef::Ext(BODY, _, _, true))));
    }

    #[test]
    fn revolve_boss_cylinder_ring_and_partial() {
        let _kernel = kernel();
        // 1. Вращение прямоугольника вокруг собственной левой стороны (SketchY) на 360° — сплошной цилиндр.
        let mut part = TestPart::default();
        let sk1 = part.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::FRONT, vec![rect(0.0, 0.0, 10.0, 20.0)])));
        part.add(
            "Бобышка-Вращать",
            FeatureKind::Revolve { sketch: sk1, angle: 360.0, axis: RevolveAxis::SketchY, flip: false },
        );
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let (lo, hi) = mesh.bounds.unwrap();
        assert!((lo.x + 10.0).abs() < 0.1 && (hi.x - 10.0).abs() < 0.1, "{lo:?}..{hi:?}");
        assert!((lo.y + 10.0).abs() < 0.1 && (hi.y - 10.0).abs() < 0.1, "{lo:?}..{hi:?}");
        assert!(lo.z.abs() < 0.1 && (hi.z - 20.0).abs() < 0.1, "{lo:?}..{hi:?}");
        assert!(mesh.pick_hit(DVec3::new(0.0, 0.0, 50.0), -DVec3::Z).is_some());

        // 2. Вращение смещённого прямоугольника вокруг штриховой осевой линии на 180° — полукольцо.
        let mut part2 = TestPart::default();
        let mut s2 = Sketch::new(Plane::FRONT, vec![rect(10.0, 0.0, 10.0, 15.0)]);
        s2.shapes.push(SketchShape::Path {
            points: vec![
                PathPoint { id: 0, x: 0.0, y: 0.0, bulge: 0.0, construction: true },
                PathPoint { id: 0, x: 0.0, y: 20.0, bulge: 0.0, construction: true },
            ],
            closed: false,
        });
        assert_eq!(s2.default_revolve_axis(), RevolveAxis::Segment(1, 0));
        let sk2 = part2.add("Эскиз", FeatureKind::Sketch(s2));
        part2.add(
            "Бобышка-Вращать",
            FeatureKind::Revolve { sketch: sk2, angle: 180.0, axis: RevolveAxis::Segment(1, 0), flip: false },
        );
        let body2 = part2.rebuild(None).unwrap();
        let mesh2 = RenderMesh::from_shape(&body2);
        // В центре (0, 0) отверстие (r_in=10), половина кольца отсутствует с одной из сторон оси Y.
        assert!(mesh2.pick_hit(DVec3::new(0.0, 0.0, 50.0), -DVec3::Z).is_none());
        let has_pos_y = mesh2.pick_hit(DVec3::new(0.0, 15.0, 50.0), -DVec3::Z).is_some();
        let has_neg_y = mesh2.pick_hit(DVec3::new(0.0, -15.0, 50.0), -DVec3::Z).is_some();
        assert!(has_pos_y != has_neg_y, "ожидалась половина кольца на 180°: +y={has_pos_y}, -y={has_neg_y}");

        // 3. Ось пересекает середину контура — понятная ошибка.
        let mut part3 = TestPart::default();
        let sk3 = part3.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::FRONT, vec![rect(-5.0, 0.0, 10.0, 10.0)])));
        part3.add(
            "Бобышка-Вращать",
            FeatureKind::Revolve { sketch: sk3, angle: 360.0, axis: RevolveAxis::SketchY, flip: false },
        );
        assert!(part3.rebuild(None).is_none());
        assert!(part3.part.features[1].error.as_deref().unwrap_or("").contains("пересекает"));
    }
}
