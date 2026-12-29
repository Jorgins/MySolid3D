//! Параметрическая модель детали: дерево построения и его пересчёт в тело.

pub use crate::mesh::RenderMesh;
use crate::mesh::{polyline_dir, polyline_distance, polyline_mid};
pub use crate::sketch::{
    arc_center, arc_mid, bulge_through, segment_points, BodyRef, Dim, DimMode, DimRef, HelixAxis,
    HelixMode, PathPoint, Pick, Plane, Relation, RevolveAxis, Sketch, SketchImage, SketchShape,
    SketchSupport, BODY, BODY_CANDIDATE, EXT_ARC_CENTER_BASE, EXT_MID_BASE, EXT_QUAD_BASE,
    MIN_SIZE,
};
use glam::{DVec2, DVec3};
use opencascade::primitives::{Compound, Edge, Shape};
use serde::{Deserialize, Serialize};
use std::collections::{hash_map::DefaultHasher, BTreeMap};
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

fn extrude_sign_and_depths(
    depth: f64,
    both: bool,
    depth2: f64,
    flip: bool,
) -> Result<(f64, f64, f64), String> {
    let d2 = if both { depth2 } else { 0.0 };
    if (!both && depth < MIN_SIZE) || (both && (depth < 0.0 || d2 < 0.0 || depth + d2 < MIN_SIZE)) {
        return Err("глубина должна быть больше нуля".into());
    }
    let sign = if flip { -1.0 } else { 1.0 };
    Ok((depth, d2, sign))
}

/// Способ задания вспомогательной плоскости в 3D-пространстве.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlaneDef {
    /// По трём неколлинеарным точкам: первая — начало координат, направление на вторую — ось X.
    ThreePoints([DVec3; 3]),
    /// По точке и прямой линии (двум концам отрезка/ребра).
    PointAndLine {
        point: DVec3,
        line_a: DVec3,
        line_b: DVec3,
    },
    /// Явно заданная плоскость с ортонормированными осями `x` и `y`.
    Direct(Plane),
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
                    return Err(
                        "три точки лежат на одной прямой или совпадают — плоскость не определена"
                            .into(),
                    );
                }
                let x = v1.normalize();
                let n = n.normalize();
                let y = n.cross(x).normalize();
                Ok(Plane { origin: p0, x, y })
            }
            PlaneDef::PointAndLine {
                point,
                line_a,
                line_b,
            } => {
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
                Ok(Plane {
                    origin: line_a,
                    x,
                    y,
                })
            }
            PlaneDef::Direct(plane) => {
                if plane.x.length_squared() < 1e-12 || plane.y.length_squared() < 1e-12 {
                    return Err("вырожденные оси плоскости".into());
                }
                let x = plane.x.normalize();
                let n = x.cross(plane.y).normalize();
                if n.length_squared() < 1e-12 {
                    return Err("оси плоскости коллинеарны".into());
                }
                let y = n.cross(x).normalize();
                Ok(Plane {
                    origin: plane.origin,
                    x,
                    y,
                })
            }
        }
    }

    pub fn from_def(def: PlaneDef) -> Result<Self, String> {
        let plane = Self::compute(&def)?;
        Ok(Self {
            plane,
            def,
            visible: true,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BooleanOp {
    Union,
    Subtract,
    Intersect,
}

impl BooleanOp {
    pub fn label(self) -> &'static str {
        match self {
            Self::Union => "Сложение",
            Self::Subtract => "Вычитание",
            Self::Intersect => "Пересечение",
        }
    }
}

/// От какой плоскости начинается вытягивание бобышки или выреза.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ExtrudeStart {
    /// От плоскости эскиза (без смещения).
    #[default]
    SketchPlane,
    /// От плоскости, смещённой на заданный размер вдоль нормали эскиза (мм).
    Offset(f64),
    /// От плоскости, параллельной эскизу и проходящей через указанную 3D-вершину.
    Vertex(Option<DVec3>),
}

impl ExtrudeStart {
    /// Смещение плоскости старта вдоль нормали `plane` (мм).
    pub fn resolve_offset(self, plane: &Plane) -> Result<f64, String> {
        match self {
            Self::SketchPlane => Ok(0.0),
            Self::Offset(d) => {
                if !d.is_finite() {
                    return Err("смещение плоскости должно быть конечным числом".into());
                }
                Ok(d)
            }
            Self::Vertex(Some(pt)) => Ok((pt - plane.origin).dot(plane.normal())),
            Self::Vertex(None) => Err("укажите вершину, от которой строится вытягивание".into()),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SketchPlane => "Плоскость эскиза",
            Self::Offset(_) => "Смещение",
            Self::Vertex(_) => "До вершины",
        }
    }
}

fn default_dir2() -> DVec3 {
    DVec3::Y
}

fn default_one_u32() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum FeatureKind {
    Plane(DatumPlane),
    Sketch(Sketch),
    Boss {
        sketch: u64,
        depth: f64,
        flip: bool,
        #[serde(default)]
        both: bool,
        #[serde(default)]
        depth2: f64,
        #[serde(default)]
        separate: bool,
        #[serde(default)]
        start: ExtrudeStart,
    },
    /// Тонкостенное вытягивание контура эскиза со стенкой толщиной `wall` (мм).
    ThinBoss {
        sketch: u64,
        depth: f64,
        wall: f64,
        flip: bool,
        #[serde(default)]
        both: bool,
        #[serde(default)]
        depth2: f64,
        #[serde(default)]
        cut: bool,
        #[serde(default)]
        separate: bool,
        #[serde(default)]
        start: ExtrudeStart,
    },
    Revolve {
        sketch: u64,
        angle: f64,
        axis: RevolveAxis,
        flip: bool,
        #[serde(default)]
        cut: bool,
        #[serde(default)]
        separate: bool,
    },
    /// Спираль по окружности или профилю вдоль оси (в том числе заданной на другом эскизе).
    Helix {
        sketch: u64,
        axis: HelixAxis,
        #[serde(default)]
        mode: HelixMode,
        pitch: f64,
        turns: f64,
        section_diameter: f64,
        flip: bool,
        #[serde(default)]
        left_hand: bool,
        #[serde(default)]
        cut: bool,
        #[serde(default)]
        separate: bool,
    },
    /// Протяжка замкнутого контура эскиза вдоль траектории (отрезки/дуги/Безье из другого или того же эскиза).
    Sweep {
        sketch: u64,
        path_sketch: u64,
        path_shape: usize,
        #[serde(default)]
        frenet: bool,
        #[serde(default)]
        cut: bool,
        #[serde(default)]
        separate: bool,
    },
    Cut {
        sketch: u64,
        depth: f64,
        through_all: bool,
        flip: bool,
        #[serde(default)]
        both: bool,
        #[serde(default)]
        through_all2: bool,
        #[serde(default)]
        depth2: f64,
        #[serde(default)]
        start: ExtrudeStart,
    },
    /// Рёбра запоминаются точками на них (серединами) в момент выбора.
    Fillet {
        edges: Vec<DVec3>,
        radius: f64,
    },
    Chamfer {
        edges: Vec<DVec3>,
        distance: f64,
    },
    /// Булева операция над объектами (телами): сложение, вычитание или пересечение.
    Boolean {
        op: BooleanOp,
        /// `None` — основное тело (до операции), `Some(id)` — отдельное тело в дереве.
        target: Option<u64>,
        /// Второе тело (ID отдельного тела или эскиз, вытягиваемый насквозь).
        tool: u64,
        #[serde(default)]
        separate: bool,
    },
    /// Импортированное из .ms3d тело как отдельный объект (со смещением и поворотом).
    ImportBody {
        part: Box<Part>,
        #[serde(default)]
        offset: [f64; 3],
        #[serde(default)]
        rotate_deg: [f64; 3],
    },
    /// Импортированная из файла SolidWorks (`.sldprt`, `.sldasm`) B-Rep геометрия.
    ImportSolidWorks {
        faces: Vec<crate::sldprt::FacePatch>,
        #[serde(default)]
        separate: bool,
        #[serde(default)]
        offset: [f64; 3],
        #[serde(default)]
        rotate_deg: [f64; 3],
    },
    /// Линейный массив (повтор элемента или тела вдоль 1–2 направлений).
    LinearPattern {
        source: Option<u64>,
        dir1: DVec3,
        count1: u32,
        spacing1: f64,
        #[serde(default = "default_dir2")]
        dir2: DVec3,
        #[serde(default = "default_one_u32")]
        count2: u32,
        #[serde(default)]
        spacing2: f64,
    },
    /// Круговой массив (повтор элемента или тела вокруг оси).
    CircularPattern {
        source: Option<u64>,
        axis_origin: DVec3,
        axis_dir: DVec3,
        count: u32,
        angle: f64,
        #[serde(default = "default_true")]
        equal_spacing: bool,
    },
    /// Зеркальное отражение элемента или тела относительно плоскости.
    Mirror {
        source: Option<u64>,
        plane_id: Option<u64>,
        plane_origin: DVec3,
        plane_normal: DVec3,
        #[serde(default = "default_true")]
        merge: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Feature {
    pub id: u64,
    pub name: String,
    pub kind: FeatureKind,
    #[serde(default)]
    pub suppressed: bool,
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
    main_body: Option<Rc<Shape>>,
    bodies: Vec<(u64, Rc<Shape>)>,
    /// Исходные 3D-фигуры каждого элемента для массивов и зеркала: `(id, shape, is_cut)`.
    tools: Vec<(u64, Rc<Shape>, bool)>,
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
    /// Для указанного ID элемента пропускается `.clean()` во время подбора вариантов.
    pub(crate) skip_clean_for: Option<u64>,
}

impl Feature {
    pub fn sketch_ref(&self) -> Option<u64> {
        match self.kind {
            FeatureKind::Boss { sketch, .. }
            | FeatureKind::ThinBoss { sketch, .. }
            | FeatureKind::Revolve { sketch, .. }
            | FeatureKind::Helix { sketch, .. }
            | FeatureKind::Sweep { sketch, .. }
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
    Wood,
    Paper,
    Cardboard,
    Porcelain,
    Rubber,
    Leather,
    ColoredGlass,
    PolishedMetal,
    Fabric,
    Fur,
    Shagreen,
}

impl Material {
    pub const ALL: [Material; 15] = [
        Material::Plastic,
        Material::Metal,
        Material::PolishedMetal,
        Material::Glass,
        Material::ColoredGlass,
        Material::Stone,
        Material::Wood,
        Material::Paper,
        Material::Cardboard,
        Material::Porcelain,
        Material::Rubber,
        Material::Leather,
        Material::Fabric,
        Material::Fur,
        Material::Shagreen,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Material::Plastic => "Пластик",
            Material::Metal => "Металл (текстура)",
            Material::Glass => "Стекло",
            Material::Stone => "Камень",
            Material::Wood => "Дерево",
            Material::Paper => "Бумага",
            Material::Cardboard => "Картон",
            Material::Porcelain => "Фарфор",
            Material::Rubber => "Резина",
            Material::Leather => "Кожа",
            Material::ColoredGlass => "Цветное стекло",
            Material::PolishedMetal => "Полированный металл",
            Material::Fabric => "Ткань",
            Material::Fur => "Мех",
            Material::Shagreen => "Шагрень",
        }
    }

    /// Номер материала для шейдера.
    pub fn id(self) -> f32 {
        match self {
            Material::Plastic => 0.0,
            Material::Metal => 1.0,
            Material::Glass => 2.0,
            Material::Stone => 3.0,
            Material::Wood => 4.0,
            Material::Paper => 5.0,
            Material::Cardboard => 6.0,
            Material::Porcelain => 7.0,
            Material::Rubber => 8.0,
            Material::Leather => 9.0,
            Material::ColoredGlass => 10.0,
            Material::PolishedMetal => 11.0,
            Material::Fabric => 12.0,
            Material::Fur => 13.0,
            Material::Shagreen => 14.0,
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
    /// `None` — свечение как у детали; `Some(v)` — собственная сила свечения грани (0 = выключено).
    #[serde(default)]
    pub glow: Option<f32>,
}

impl FaceColor {
    fn has_any(&self) -> bool {
        self.color.is_some() || self.material.is_some() || self.glow.is_some()
    }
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
    /// Сила свечения детали целиком (`0.0` — не светится).
    #[serde(default)]
    pub glow: f32,
    /// Направления рёбер скруглений и фасок (по номеру элемента): помогают найти те же рёбра,
    /// когда изменение размеров сдвинуло их.
    #[serde(default)]
    pub edge_dirs: std::collections::BTreeMap<u64, Vec<DVec3>>,
    /// Встроенная PNG-миниатюра детали в Base64 (для показа эскиза файла в Проводнике Windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_png: Option<String>,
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
        self.features.push(Feature {
            id: self.next_id,
            name,
            kind,
            suppressed: false,
            error: None,
        });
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
        let Some(index) = self.features.iter().position(|f| f.id == id) else {
            return;
        };
        let FeatureKind::Sketch(current) = &self.features[index].kind else {
            return;
        };
        let plane = current.plane;
        let mut cache = std::collections::HashMap::new();
        for f in &self.features {
            if f.id == id {
                continue;
            }
            let FeatureKind::Sketch(other) = &f.kind else {
                continue;
            };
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
                        cache.insert(
                            (f.id, s, EXT_QUAD_BASE + qi, false),
                            (local(qp), DVec2::ZERO),
                        );
                    }
                }
                let mut i = 0;
                while let Some((a, b, bulge)) = shape.segment(i) {
                    if bulge == 0.0 {
                        cache.insert((f.id, s, i, true), (local(a), local(b)));
                    }
                    let mid = if bulge == 0.0 {
                        (a + b) * 0.5
                    } else {
                        arc_mid(a, b, bulge)
                    };
                    cache.insert(
                        (f.id, s, EXT_MID_BASE + i, false),
                        (local(mid), DVec2::ZERO),
                    );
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
            let (Some(&a), Some(&b)) = (edge.points.first(), edge.points.last()) else {
                continue;
            };
            if !in_plane(a) || !in_plane(b) || (b - a).length() < 1e-6 {
                continue;
            }
            let dir = (b - a).normalize();
            if edge
                .points
                .iter()
                .any(|p| (*p - a).cross(dir).length() > 1e-3)
            {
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
        let Some(sketch) = self.sketch_mut(id) else {
            return;
        };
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
                points
                    .iter()
                    .enumerate()
                    .min_by(|x, y| off(x.1).total_cmp(&off(y.1)))
                    .map(|(j, &p)| {
                        point_used[j] = true;
                        (p, p)
                    })
            };
            // Ребро исчезло — размер показывается от того места, где оно было.
            let (a, b) = found.unwrap_or((r.a, r.b));
            cache.insert(
                (BODY, k, 0, r.seg),
                (local(a), if r.seg { local(b) } else { DVec2::ZERO }),
            );
        }
        // Остальные рёбра и вершины — кандидаты для новых размеров (кроме совпадающих с элементами эскизов).
        let near = |p: DVec2, q: DVec2| (p - q).length() < 1e-4;
        let same_line = |p: DVec2, q: DVec2| {
            cache.iter().any(|(k, (a, b))| {
                k.0 != BODY && k.3 && ((near(*a, p) && near(*b, q)) || (near(*a, q) && near(*b, p)))
            })
        };
        let same_point = |p: DVec2| {
            cache
                .iter()
                .any(|(k, (a, _))| k.0 != BODY && !k.3 && near(*a, p))
        };
        let mut candidates = Vec::new();
        let mut extra = Vec::new();
        for (j, &(a, b)) in lines.iter().enumerate() {
            if !line_used[j] && !same_line(local(a), local(b)) {
                extra.push((
                    (BODY, BODY_CANDIDATE + candidates.len(), 0, true),
                    (local(a), local(b)),
                ));
                candidates.push(BodyRef { a, b, seg: true });
            }
        }
        for (j, &p) in points.iter().enumerate() {
            if !point_used[j] && !same_point(local(p)) {
                extra.push((
                    (BODY, BODY_CANDIDATE + candidates.len(), 0, false),
                    (local(p), DVec2::ZERO),
                ));
                candidates.push(BodyRef {
                    a: p,
                    b: p,
                    seg: false,
                });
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
        self.features
            .retain(|f| f.id != id && f.sketch_ref() != Some(id));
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
        let at = self
            .face_colors
            .iter()
            .position(|c| (c.point - point).length() <= FACE_MATCH)?;
        Some(self.face_colors.remove(at))
    }

    fn update_face_style(
        &mut self,
        point: DVec3,
        normal: DVec3,
        update: impl FnOnce(&mut FaceColor),
    ) {
        let mut entry = self.take_face_entry(point).unwrap_or(FaceColor {
            point,
            normal,
            color: None,
            material: None,
            glow: None,
        });
        entry.point = point;
        entry.normal = normal;
        update(&mut entry);
        if entry.has_any() {
            self.face_colors.push(entry);
        }
    }

    /// Красит грань с центром `point`; `None` возвращает ей цвет детали. Материал и свечение не меняются.
    pub fn set_face_color(&mut self, point: DVec3, normal: DVec3, color: Option<Rgb>) {
        self.update_face_style(point, normal, |e| e.color = color);
    }

    /// Задаёт материал грани с центром `point`; `None` возвращает материал детали. Цвет и свечение не меняются.
    pub fn set_face_material(&mut self, point: DVec3, normal: DVec3, material: Option<Material>) {
        self.update_face_style(point, normal, |e| e.material = material);
    }

    /// Задаёт силу свечения грани с центром `point`; `None` возвращает свечение детали.
    pub fn set_face_glow(&mut self, point: DVec3, normal: DVec3, glow: Option<f32>) {
        self.update_face_style(point, normal, |e| e.glow = glow.map(|v| v.clamp(0.0, 5.0)));
    }

    /// Текущая сила свечения грани с центром `point` (с учётом настройки всей детали).
    pub fn face_glow(&self, point: DVec3) -> f32 {
        self.face_colors
            .iter()
            .find(|c| (c.point - point).length() <= FACE_MATCH)
            .and_then(|c| c.glow)
            .unwrap_or(self.glow)
    }

    /// Красит всю деталь: цвета отдельных граней сбрасываются, материалы и свечение граней остаются.
    pub fn paint_part_color(&mut self, color: Option<Rgb>) {
        self.color = color;
        for c in &mut self.face_colors {
            c.color = None;
        }
        self.face_colors.retain(FaceColor::has_any);
    }

    /// Материал всей детали: материалы отдельных граней сбрасываются, цвета и свечение остаются.
    pub fn paint_part_material(&mut self, material: Material) {
        self.material = material;
        for c in &mut self.face_colors {
            c.material = None;
        }
        self.face_colors.retain(FaceColor::has_any);
    }

    /// Задаёт силу свечения всей детали: собственные настройки свечения отдельных граней сбрасываются.
    pub fn paint_part_glow(&mut self, glow: f32) {
        self.glow = glow.clamp(0.0, 5.0);
        for c in &mut self.face_colors {
            c.glow = None;
        }
        self.face_colors.retain(FaceColor::has_any);
    }

    /// Запись о покраске каждой грани сетки (номер в `face_colors`). Грань после правки размеров
    /// сдвигается, поэтому запись достаётся ближайшей грани с той же нормалью, а не только совпавшей по точке.
    fn painted_faces(&self, mesh: &RenderMesh) -> Vec<Option<usize>> {
        let mut out = vec![None; mesh.faces.len()];
        let reach = mesh.bounds.map_or(FACE_MATCH, |(lo, hi)| {
            ((hi - lo).length() * 0.5).max(FACE_MATCH)
        });
        for (k, c) in self.face_colors.iter().enumerate() {
            let known = c.normal.length_squared() > 0.5;
            let best = mesh
                .faces
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    !known
                        || f.normal
                            .normalize_or_zero()
                            .dot(c.normal.normalize_or_zero())
                            > 0.95
                })
                .map(|(i, f)| (i, (c.point - f.origin).length()))
                .filter(|(_, d)| *d <= reach)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((i, _)) = best {
                out[i] = Some(k);
            }
        }
        out
    }

    /// Цвета вершин сетки: на вершину r, g, b и упакованный `(материал + сила свечения)` (4 числа).
    /// При отсутствии свечения 4-й компонент равен точно `material.id()`.
    pub fn vertex_colors(&self, mesh: &RenderMesh, selected: &[usize]) -> Vec<f32> {
        let pack_style = |mat: Material, glow: f32| -> f32 {
            let gq = (glow.clamp(0.0, 5.0) * 200.0).round();
            mat.id() + gq * 100.0
        };
        let body = self.color.unwrap_or(DEFAULT_COLOR);
        let painted = self.painted_faces(mesh);
        let default_style = pack_style(self.material, self.glow);
        let faces: Vec<(Rgb, f32)> = (0..mesh.faces.len())
            .map(|i| {
                let entry = painted[i].map(|k| &self.face_colors[k]);
                let color = entry.and_then(|c| c.color).unwrap_or(body);
                let material = entry.and_then(|c| c.material).unwrap_or(self.material);
                let glow = entry.and_then(|c| c.glow).unwrap_or(self.glow);
                let color = if selected.contains(&i) {
                    [0, 1, 2].map(|k| ((color[k] as u16 + SELECTED_FACE[k] as u16) / 2) as u8)
                } else {
                    color
                };
                (color, pack_style(material, glow))
            })
            .collect();
        let mut out = Vec::with_capacity(mesh.vertices.len() / 7 * 4);
        for v in mesh.vertices.chunks_exact(7) {
            let (color, style) = faces
                .get(v[6] as usize)
                .copied()
                .unwrap_or((body, default_style));
            out.extend(color.map(|c| c as f32 / 255.0));
            out.push(style);
        }
        out
    }

    /// Собирает элементы в новую группу с заданным именем (из прежних групп они уходят).
    pub fn add_named_group(&mut self, name: impl Into<String>, members: &[u64]) -> u64 {
        self.ungroup(members);
        self.next_id += 1;
        self.groups.push(Group {
            id: self.next_id,
            name: name.into(),
            members: members.to_vec(),
            collapsed: false,
        });
        self.prune_groups();
        self.next_id
    }

    /// Собирает элементы в новую группу (из прежних групп они уходят).
    #[allow(dead_code)]
    pub fn add_group(&mut self, members: &[u64]) -> u64 {
        let name = format!("Группа{}", self.groups.len() + 1);
        self.add_named_group(name, members)
    }

    /// Перемещает элемент `member` в существующую папку/группу `group_id`.
    pub fn move_to_group(&mut self, member: u64, group_id: u64) {
        self.ungroup(&[member]);
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == group_id) {
            if !g.members.contains(&member) {
                g.members.push(member);
            }
        }
        self.prune_groups();
    }

    /// Удаляет папку/группу вместе со всеми её элементами из дерева.
    pub fn remove_group_and_features(&mut self, group_id: u64) {
        let members = self
            .groups
            .iter()
            .find(|g| g.id == group_id)
            .map(|g| g.members.clone())
            .unwrap_or_default();
        self.remove_group(group_id);
        for id in members {
            self.remove(id);
        }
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

    /// Встраивает элементы дерева `src` в `self`, переназначая все ID и при необходимости
    /// собирая вставленные элементы в папку `folder_name`.
    pub fn append_part_tree(&mut self, src: Part, folder_name: Option<&str>) -> Option<u64> {
        use std::collections::HashMap;
        if src.features.is_empty() {
            return None;
        }
        let mut id_map = HashMap::<u64, u64>::new();
        for f in &src.features {
            self.next_id += 1;
            id_map.insert(f.id, self.next_id);
        }
        let map_id = |id: u64| id_map.get(&id).copied().unwrap_or(id);
        let remap_ref = |r: &mut crate::sketch::DimRef| {
            if let crate::sketch::DimRef::Ext(ext_id, _, _, _) = r {
                if *ext_id != crate::sketch::BODY {
                    *ext_id = map_id(*ext_id);
                }
            }
        };
        let remap_dim = |d: &mut crate::sketch::Dim| match d {
            crate::sketch::Dim::Size(r) => remap_ref(r),
            crate::sketch::Dim::Distance(a, b, _) | crate::sketch::Dim::Angle(a, b) => {
                remap_ref(a);
                remap_ref(b);
            }
        };

        let mut added_ids = Vec::with_capacity(src.features.len());
        for mut feat in src.features {
            let new_id = map_id(feat.id);
            feat.id = new_id;
            feat.error = None;
            match &mut feat.kind {
                FeatureKind::Sketch(sk) => {
                    if let Some(SketchSupport::DatumPlane(dp_id)) = &mut sk.support {
                        *dp_id = map_id(*dp_id);
                    }
                    for (op_id, _) in &mut sk.region_sel {
                        *op_id = map_id(*op_id);
                    }
                    for (op_id, _) in &mut sk.region_anchors {
                        *op_id = map_id(*op_id);
                    }
                    for d in &mut sk.dims {
                        remap_dim(d);
                    }
                    for (d, _) in &mut sk.dim_targets {
                        remap_dim(d);
                    }
                    for d in &mut sk.driven_dims {
                        remap_dim(d);
                    }
                    for (d, _) in &mut sk.dim_places {
                        remap_dim(d);
                    }
                    for (d, _) in &mut sk.dim_offsets {
                        remap_dim(d);
                    }
                    for rel in &mut sk.relations {
                        remap_ref(&mut rel.a);
                        remap_ref(&mut rel.b);
                    }
                    for lck in &mut sk.locks {
                        remap_ref(lck);
                    }
                }
                FeatureKind::Boss { sketch, .. }
                | FeatureKind::ThinBoss { sketch, .. }
                | FeatureKind::Cut { sketch, .. } => {
                    *sketch = map_id(*sketch);
                }
                FeatureKind::Revolve { sketch, axis, .. } => {
                    *sketch = map_id(*sketch);
                    if let RevolveAxis::OtherSketchSegment(other, _, _) = axis {
                        *other = map_id(*other);
                    }
                }
                FeatureKind::Helix { sketch, axis, .. } => {
                    *sketch = map_id(*sketch);
                    if let HelixAxis::OtherSketchSegment(other, _, _) = axis {
                        *other = map_id(*other);
                    }
                }
                FeatureKind::Sweep {
                    sketch,
                    path_sketch,
                    ..
                } => {
                    *sketch = map_id(*sketch);
                    *path_sketch = map_id(*path_sketch);
                }
                FeatureKind::Boolean { target, tool, .. } => {
                    if let Some(t) = target {
                        *t = map_id(*t);
                    }
                    *tool = map_id(*tool);
                }
                FeatureKind::LinearPattern { source, .. }
                | FeatureKind::CircularPattern { source, .. } => {
                    if let Some(s) = source {
                        *s = map_id(*s);
                    }
                }
                FeatureKind::Mirror { source, plane_id, .. } => {
                    if let Some(s) = source {
                        *s = map_id(*s);
                    }
                    if let Some(p) = plane_id {
                        *p = map_id(*p);
                    }
                }
                _ => {}
            }
            self.features.push(feat);
            added_ids.push(new_id);
        }
        for (old_id, dirs) in src.edge_dirs {
            self.edge_dirs.insert(map_id(old_id), dirs);
        }
        if let Some(fname) = folder_name.filter(|s| !s.trim().is_empty()) {
            self.add_named_group(fname.trim(), &added_ids);
        } else {
            for g in src.groups {
                let members: Vec<u64> = g.members.into_iter().map(map_id).collect();
                if !members.is_empty() {
                    let g_id = self.add_named_group(g.name, &members);
                    if g.collapsed {
                        if let Some(ng) = self.groups.iter_mut().find(|x| x.id == g_id) {
                            ng.collapsed = true;
                        }
                    }
                }
            }
        }
        added_ids.last().copied()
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

    /// Список доступных тел на момент перед `before` (для выбора операндов булевых операций).
    pub fn available_bodies(&self, before: Option<u64>) -> Vec<(Option<u64>, String)> {
        let end = self.end_index(before);
        let mut has_main = false;
        let mut bodies: Vec<(u64, String)> = Vec::new();
        for f in &self.features[..end] {
            match &f.kind {
                FeatureKind::Boss { separate, .. } => {
                    if *separate {
                        bodies.push((f.id, f.name.clone()));
                    } else {
                        has_main = true;
                    }
                }
                FeatureKind::ThinBoss { cut, separate, .. }
                | FeatureKind::Revolve { cut, separate, .. }
                | FeatureKind::Helix { cut, separate, .. }
                | FeatureKind::Sweep { cut, separate, .. }
                    if !*cut =>
                {
                    if *separate {
                        bodies.push((f.id, f.name.clone()));
                    } else {
                        has_main = true;
                    }
                }
                FeatureKind::Mirror { merge, .. } => {
                    if *merge {
                        has_main = true;
                    } else {
                        bodies.push((f.id, f.name.clone()));
                    }
                }
                FeatureKind::ImportBody { .. } => {
                    bodies.push((f.id, f.name.clone()));
                }
                FeatureKind::ImportSolidWorks { separate, .. } => {
                    if *separate {
                        bodies.push((f.id, f.name.clone()));
                    } else {
                        has_main = true;
                    }
                }
                FeatureKind::Boolean {
                    target,
                    tool,
                    separate,
                    ..
                } => {
                    if let Some(tid) = target {
                        bodies.retain(|(id, _)| id != tid);
                    } else {
                        has_main = false;
                    }
                    bodies.retain(|(id, _)| id != tool);
                    if *separate {
                        bodies.push((f.id, f.name.clone()));
                    } else {
                        has_main = true;
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        if has_main {
            out.push((None, "Основное тело".to_string()));
        }
        out.extend(bodies.into_iter().map(|(id, name)| (Some(id), name)));
        out
    }

    /// Индексы боковых граней вытягивания (для `Boss` — зелёная подсветка, для `Cut` — красная).
    /// Возвращает `Some((face_indices, is_cut))` или `None`, если элемент не `Boss`/`Cut`.
    pub fn feature_side_faces(
        &self,
        feature_id: u64,
        mesh: &RenderMesh,
    ) -> Option<(Vec<usize>, bool)> {
        if mesh.faces.is_empty() {
            return None;
        }
        let feature = self.feature(feature_id)?;
        let (sk_id, is_cut, start, z_lo_rel, z_hi_rel) = match feature.kind {
            FeatureKind::Boss {
                sketch,
                depth,
                flip,
                both,
                depth2,
                start,
                ..
            } => {
                let sign = if flip { -1.0 } else { 1.0 };
                let a = sign * depth;
                let b = if both { -sign * depth2 } else { 0.0 };
                (sketch, false, start, a.min(b), a.max(b))
            }
            FeatureKind::Cut {
                sketch,
                depth,
                through_all,
                flip,
                both,
                through_all2,
                depth2,
                start,
            } => {
                let sign = if flip { 1.0 } else { -1.0 };
                let d1 = if through_all { 1e9 } else { depth };
                let d2 = if both {
                    if through_all2 {
                        1e9
                    } else {
                        depth2
                    }
                } else {
                    0.0
                };
                let a = sign * d1;
                let b = -sign * d2;
                (sketch, true, start, a.min(b), a.max(b))
            }
            _ => return None,
        };
        let sk = self.sketch(sk_id)?;
        let start_off = start.resolve_offset(&sk.plane).unwrap_or(0.0);
        let (z_lo, z_hi) = (start_off + z_lo_rel, start_off + z_hi_rel);
        let regs = sk.extract_regions();
        let mut loops: Vec<Vec<DVec2>> = Vec::new();
        if !regs.is_empty() {
            for ri in sk.active_region_indices(feature_id, &regs) {
                if let Some(r) = regs.get(ri) {
                    loops.push(r.outer_poly.clone());
                    loops.extend(r.hole_polys.iter().cloned());
                }
            }
        }
        if loops.is_empty() {
            for sh in &sk.shapes {
                if !sh.is_construction() {
                    let pts = sh.outline();
                    if pts.len() >= 2 {
                        loops.push(pts);
                    }
                }
            }
        }
        if loops.is_empty() {
            return Some((Vec::new(), is_cut));
        }

        let n = sk.plane.normal();
        let n_faces = mesh.faces.len();
        let mut seen = vec![false; n_faces];
        let mut ok = vec![true; n_faces];
        const PROF_TOL: f64 = 0.45;
        const Z_PAD: f64 = 0.40;
        for v in mesh.vertices.chunks_exact(7) {
            let fid = v[6] as usize;
            if fid >= n_faces || !ok[fid] {
                continue;
            }
            seen[fid] = true;
            let vn = DVec3::new(v[3] as f64, v[4] as f64, v[5] as f64);
            if vn.dot(n).abs() > 0.08 {
                ok[fid] = false;
                continue;
            }
            let p = DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64);
            let z = (p - sk.plane.origin).dot(n);
            if z < z_lo - Z_PAD || z > z_hi + Z_PAD {
                ok[fid] = false;
                continue;
            }
            let p2 = sk.plane.to_local(p);
            if min_poly_distance(p2, &loops) > PROF_TOL {
                ok[fid] = false;
            }
        }
        let faces = (0..n_faces).filter(|&i| seen[i] && ok[i]).collect();
        Some((faces, is_cut))
    }

    /// Быстрый хэш содержимого детали для проверки изменений без выделения JSON-строк.
    pub fn content_hash(&self) -> u64 {
        hash_serde(self)
    }

    fn end_index(&self, stop_before: Option<u64>) -> usize {
        stop_before
            .and_then(|id| self.features.iter().position(|f| f.id == id))
            .unwrap_or(self.features.len())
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
                        sketch.support = Some(SketchSupport::Face {
                            point: face_center,
                            normal,
                        });
                    }
                }
            }
            None => {}
        }
    }

    /// Возвращает эскиз и фигуру-траекторию для операции `Sweep`.
    pub fn sweep_path(
        &self,
        before: Option<u64>,
        path_sketch: u64,
        path_shape: usize,
    ) -> Result<(&Sketch, &SketchShape), String> {
        let end = self.end_index(before);
        let sk = self.features[..end]
            .iter()
            .find_map(|f| match &f.kind {
                FeatureKind::Sketch(s) if f.id == path_sketch => Some(s),
                _ => None,
            })
            .ok_or_else(|| "эскиз с траекторией не найден".to_string())?;
        let sh = sk
            .shapes
            .get(path_shape)
            .ok_or_else(|| "фигура траектории в эскизе удалена".to_string())?;
        Ok((sk, sh))
    }

    /// Мировая ось для операции вращения (`Revolve`) с поддержкой оси из другого эскиза.
    pub fn revolve_axis_3d(
        &self,
        before: Option<u64>,
        sketch: &Sketch,
        axis: RevolveAxis,
    ) -> Result<(DVec3, DVec3), String> {
        let (o, d, _) = self.helix_axis_3d(before, sketch, axis.into())?;
        Ok((o, d))
    }

    /// Мировая ось и длина направляющего отрезка (используется в `Helix` и `Revolve`).
    pub fn helix_axis_3d(
        &self,
        before: Option<u64>,
        sketch: &Sketch,
        axis: HelixAxis,
    ) -> Result<(DVec3, DVec3, f64), String> {
        let end = self.end_index(before);
        match axis {
            HelixAxis::OtherSketchSegment(other_id, shape_idx, seg_idx) => {
                let other = self.features[..end]
                    .iter()
                    .find_map(|f| match &f.kind {
                        FeatureKind::Sketch(s) if f.id == other_id => Some(s),
                        _ => None,
                    })
                    .ok_or_else(|| "эскиз с осью не найден".to_string())?;
                let sh = other
                    .shapes
                    .get(shape_idx)
                    .ok_or_else(|| "линия оси на другом эскизе удалена".to_string())?;
                let (a, b, bulge) = sh
                    .segment(seg_idx)
                    .ok_or_else(|| "отрезок оси на другом эскизе не найден".to_string())?;
                if bulge.abs() > 1e-6 {
                    return Err("ось должна быть прямым отрезком".into());
                }
                let wa = other.plane.to_world(a);
                let wb = other.plane.to_world(b);
                let delta = wb - wa;
                let len = delta.length();
                if len < MIN_SIZE {
                    return Err("отрезок оси слишком короткий".into());
                }
                Ok((wa, delta / len, len))
            }
            HelixAxis::Segment(si, seg) => {
                let (origin, dir) = sketch.revolve_axis_3d(RevolveAxis::Segment(si, seg))?;
                let (a, b, _) = sketch.shapes[si].segment(seg).unwrap();
                Ok((origin, dir, (b - a).length()))
            }
            HelixAxis::SketchX => Ok((sketch.plane.origin, sketch.plane.x, 40.0)),
            HelixAxis::SketchY => Ok((sketch.plane.origin, sketch.plane.y, 40.0)),
            HelixAxis::GlobalZ => Ok((sketch.plane.origin, DVec3::Z, 40.0)),
        }
    }

    /// Всё, от чего зависит результат элемента, кроме тела до него: его параметры и эскиз.
    fn feature_key(&self, index: usize) -> u64 {
        let feature = &self.features[index];
        match &feature.kind {
            FeatureKind::Plane(dp) => return hash_serde(&dp.def),
            FeatureKind::Sketch(s) => {
                return if s.support.is_some() {
                    hash_serde(&s.plane)
                } else {
                    0
                };
            }
            FeatureKind::ImportSolidWorks {
                faces,
                separate,
                offset,
                rotate_deg,
            } => {
                let counts: usize = faces.iter().map(|f| f.vertices.len() + f.triangles.len()).sum();
                return hash_serde(&(faces.len(), counts, separate, offset, rotate_deg));
            }
            _ => {}
        }
        let hash_sketch = |id: u64| {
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
        };
        let sketch = feature.sketch_ref().and_then(hash_sketch);
        let extra = match &feature.kind {
            FeatureKind::Boolean { tool, .. } => hash_sketch(*tool),
            FeatureKind::Revolve {
                axis: RevolveAxis::OtherSketchSegment(other_id, _, _),
                ..
            }
            | FeatureKind::Helix {
                axis: HelixAxis::OtherSketchSegment(other_id, _, _),
                ..
            } => hash_sketch(*other_id),
            FeatureKind::Sweep { path_sketch, .. } => hash_sketch(*path_sketch),
            FeatureKind::Mirror {
                plane_id: Some(pid),
                ..
            } => self.features[..index].iter().find_map(|f| match &f.kind {
                FeatureKind::Plane(dp) if f.id == *pid => Some(hash_serde(&dp.plane)),
                _ => None,
            }),
            _ => None,
        };
        hash_serde(&(&feature.kind, sketch, extra))
    }

    fn apply_step(
        &mut self,
        index: usize,
        main_body: &mut Option<Rc<Shape>>,
        bodies: &mut BTreeMap<u64, Rc<Shape>>,
        tools: &mut BTreeMap<u64, (Rc<Shape>, bool)>,
        clean: bool,
    ) -> Result<(), String> {
        let kind = self.features[index].kind.clone();
        let id = self.features[index].id;
        let find_sketch = |sk_id: u64| {
            self.features[..index]
                .iter()
                .find_map(|f| match &f.kind {
                    FeatureKind::Sketch(s) if f.id == sk_id => Some(s),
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
                Ok(())
            }
            FeatureKind::Sketch(_) => Ok(()),
            FeatureKind::Boss {
                sketch,
                depth,
                flip,
                both,
                depth2,
                separate,
                start,
            } => {
                let sketch = find_sketch(*sketch)?;
                let start_offset = start.resolve_offset(&sketch.plane)?;
                let (d1, d2, sign) = extrude_sign_and_depths(*depth, *both, *depth2, *flip)?;
                // Призмы склеиваются между собой (они маленькие), а с деталью — одной операцией:
                // булева операция над всей деталью на каждую призму отдельно очень дорога.
                if let Some(t) =
                    fuse_all(sketch.prisms_two_sided_from(start_offset, sign, d1, d2, id)?)
                {
                    let t = Rc::new(t);
                    tools.insert(id, (t.clone(), false));
                    push_solid_result(id, t, *separate, clean, main_body, bodies);
                }
                Ok(())
            }
            FeatureKind::ThinBoss {
                sketch,
                depth,
                wall,
                flip,
                both,
                depth2,
                cut,
                separate,
                start,
            } => {
                if *wall < MIN_SIZE {
                    return Err("толщина стенки должна быть больше нуля".into());
                }
                let sketch = find_sketch(*sketch)?;
                let start_offset = start.resolve_offset(&sketch.plane)?;
                let (d1, d2, sign) = extrude_sign_and_depths(*depth, *both, *depth2, *flip)?;
                if let Some(t) = fuse_all(
                    sketch.thin_prisms_two_sided_from(start_offset, sign, d1, d2, *wall, id)?,
                ) {
                    let t = Rc::new(t);
                    tools.insert(id, (t.clone(), *cut));
                    apply_cut_or_add(
                        id,
                        t,
                        *cut,
                        *separate,
                        clean,
                        main_body,
                        bodies,
                        "нет основного тела для тонкостенного выреза",
                    )?;
                }
                Ok(())
            }
            FeatureKind::Revolve {
                sketch,
                angle,
                axis,
                flip,
                cut,
                separate,
            } => {
                let sk = find_sketch(*sketch)?;
                let (origin, dir) = self.revolve_axis_3d(Some(id), sk, *axis)?;
                let sign = if *flip { -1.0 } else { 1.0 };
                if let Some(t) =
                    fuse_all(sk.revolves_for_feature(origin, dir * sign, *angle, id)?)
                {
                    let t = Rc::new(t);
                    tools.insert(id, (t.clone(), *cut));
                    apply_cut_or_add(
                        id,
                        t,
                        *cut,
                        *separate,
                        clean,
                        main_body,
                        bodies,
                        "нет основного тела для выреза вращением",
                    )?;
                }
                Ok(())
            }
            FeatureKind::Helix {
                sketch,
                axis,
                mode,
                pitch,
                turns,
                section_diameter,
                flip,
                left_hand,
                cut,
                separate,
            } => {
                let sk = find_sketch(*sketch)?;
                let (axis_origin, axis_dir, _) = self.helix_axis_3d(Some(id), sk, *axis)?;
                let dir = if *flip { -axis_dir } else { axis_dir };
                let Some(t) = fuse_all(sk.helices_for_feature(
                    axis_origin,
                    dir,
                    *mode,
                    *pitch,
                    *turns,
                    *section_diameter,
                    *left_hand,
                    id,
                )?) else {
                    return Ok(());
                };
                let t = Rc::new(t);
                tools.insert(id, (t.clone(), *cut));
                apply_cut_or_add(
                    id,
                    t,
                    *cut,
                    *separate,
                    clean,
                    main_body,
                    bodies,
                    "нет основного тела, из которого можно вырезать спиралью",
                )
            }
            FeatureKind::Sweep {
                sketch,
                path_sketch,
                path_shape,
                frenet,
                cut,
                separate,
            } => {
                let sk = find_sketch(*sketch)?;
                let (path_sk, path_sh) = self.sweep_path(Some(id), *path_sketch, *path_shape)?;
                let path_wire = path_sh.path_wire(&path_sk.plane)?;
                let Some(t) = fuse_all(sk.sweeps_for_feature(&path_wire, *frenet, id)?) else {
                    return Ok(());
                };
                let t = Rc::new(t);
                tools.insert(id, (t.clone(), *cut));
                apply_cut_or_add(
                    id,
                    t,
                    *cut,
                    *separate,
                    clean,
                    main_body,
                    bodies,
                    "нет основного тела, из которого можно вырезать по траектории",
                )
            }
            FeatureKind::Cut {
                sketch,
                depth,
                through_all,
                flip,
                both,
                through_all2,
                depth2,
                start,
            } => {
                let sketch = find_sketch(*sketch)?;
                let start_offset = start.resolve_offset(&sketch.plane)?;
                let Some(body) = main_body.as_ref() else {
                    return Err("нет тела, из которого можно вырезать".into());
                };
                let d1 = if *through_all { THROUGH_ALL } else { *depth };
                let d2 = if *both {
                    if *through_all2 {
                        THROUGH_ALL
                    } else {
                        *depth2
                    }
                } else {
                    0.0
                };
                if (!*both && d1 < MIN_SIZE)
                    || (*both && (d1 < 0.0 || d2 < 0.0 || d1 + d2 < MIN_SIZE))
                {
                    return Err("глубина должна быть больше нуля".into());
                }
                // Вырез по умолчанию идёт вглубь материала — против нормали эскиза.
                let sign = if *flip { 1.0 } else { -1.0 };
                if let Some(t) =
                    fuse_all(sketch.prisms_two_sided_from(start_offset, sign, d1, d2, id)?)
                {
                    let t = Rc::new(t);
                    tools.insert(id, (t.clone(), true));
                    let res = body.subtract(&t).shape;
                    *main_body = Some(Rc::new(if clean { res.clean() } else { res }));
                }
                Ok(())
            }
            FeatureKind::Fillet {
                edges,
                radius: size,
            }
            | FeatureKind::Chamfer {
                edges,
                distance: size,
            } => {
                let chamfer = matches!(kind, FeatureKind::Chamfer { .. });
                let (what, size_name) = if chamfer {
                    ("фаску", "размер фаски")
                } else {
                    ("скругление", "радиус")
                };
                let body = main_body
                    .as_deref()
                    .ok_or_else(|| format!("нет тела, на котором можно построить {what}"))?;
                if *size < MIN_SIZE {
                    return Err(format!("{size_name} должен быть больше нуля"));
                }
                let known = self
                    .edge_dirs
                    .get(&id)
                    .filter(|d| d.len() == edges.len())
                    .cloned()
                    .unwrap_or_default();
                let run_blend = |target: &Shape| -> Result<(Shape, Vec<usize>, Vec<DVec3>, Vec<DVec3>), String> {
                    let (mut found, mut mids, mut dirs) = (Vec::new(), Vec::new(), Vec::new());
                    for (edge, mid, dir) in find_edges(target, edges, &known)? {
                        found.push(edge);
                        mids.push(mid);
                        dirs.push(dir);
                    }
                    let build_sized = |s: f64, order: &[&Edge]| {
                        if chamfer {
                            target.try_chamfer_edges(s, order.iter().copied())
                        } else {
                            target.try_fillet_edges(s, order.iter().copied())
                        }
                    };
                    match blend_edges(target, &found, |order| build_sized(*size, order)) {
                        Ok((shape, order)) => Ok((shape, order, mids, dirs)),
                        Err(e) => {
                            if !e.contains("разрывами") {
                                if let Some(max_ok) = max_blend_size(target, &found, *size, build_sized) {
                                    let s = format!("{max_ok:.1}");
                                    let s = s.strip_suffix(".0").unwrap_or(&s);
                                    return Err(format!(
                                        "не удалось построить {what} — попробуйте размер до {s} мм"
                                    ));
                                }
                            }
                            Err(format!("не удалось построить {what} — {e}"))
                        }
                    }
                };
                let res = run_blend(body).or_else(|orig_err| {
                    let cleaned = body.clean();
                    run_blend(&cleaned).map_err(|_| orig_err)
                });
                match res {
                    Ok((shape, order, mids, dirs)) => {
                        // Запоминаем удачный порядок рёбер — в следующий раз он сработает с первой попытки.
                        if let FeatureKind::Fillet { edges: stored, .. }
                        | FeatureKind::Chamfer { edges: stored, .. } =
                            &mut self.features[index].kind
                        {
                            // Заодно запоминаем, где рёбра теперь: так они переживают изменение размеров.
                            *stored = order.iter().map(|&i| mids[i]).collect();
                        }
                        self.edge_dirs
                            .insert(id, order.iter().map(|&i| dirs[i]).collect());
                        *main_body = Some(Rc::new(shape));
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            FeatureKind::ImportBody {
                part,
                offset,
                rotate_deg,
            } => {
                let mut sub_part = (**part).clone();
                let mut sub_engine = CadEngine::default();
                let mut transformed = sub_engine
                    .rebuild(&mut sub_part, None)
                    .ok_or_else(|| "в импортируемом файле нет 3D-тела".to_string())?;
                for (axis, deg) in [
                    (DVec3::X, rotate_deg[0]),
                    (DVec3::Y, rotate_deg[1]),
                    (DVec3::Z, rotate_deg[2]),
                ] {
                    if deg.abs() > 1e-9 {
                        transformed = Rc::new(transformed.rotated(axis, deg.to_radians()));
                    }
                }
                let off = DVec3::from_array(*offset);
                if off.length_squared() > 1e-12 {
                    transformed = Rc::new(transformed.translated(off));
                }
                bodies.insert(id, transformed);
                Ok(())
            }
            FeatureKind::ImportSolidWorks {
                faces,
                separate,
                offset,
                rotate_deg,
            } => {
                let (verts, tris) = crate::mesh::RenderMesh::sld_welded_mesh(faces, *offset, *rotate_deg);
                let shape = Rc::new(
                    Shape::from_mesh(&verts, &tris)
                        .map_err(|e| format!("не удалось построить 3D-тело из SolidWorks: {e}"))?,
                );
                push_solid_result(id, shape, *separate, clean, main_body, bodies);
                Ok(())
            }
            FeatureKind::Boolean {
                op,
                target,
                tool,
                separate,
            } => {
                let body_a = match target {
                    Some(tid) => bodies.remove(tid).ok_or_else(|| {
                        "первое тело для булевой операции не найдено или уже использовано"
                            .to_string()
                    })?,
                    None => main_body
                        .take()
                        .ok_or_else(|| "нет основного тела для булевой операции".to_string())?,
                };
                let body_b = if let Some(b) = bodies.remove(tool) {
                    b
                } else {
                    let sk = find_sketch(*tool).map_err(|_| {
                        "второе тело для булевой операции не найдено или уже использовано"
                            .to_string()
                    })?;
                    let prism = fuse_all(sk.prisms_two_sided(1.0, THROUGH_ALL, THROUGH_ALL, id)?)
                        .ok_or_else(|| {
                        "в выбранном эскизе нет замкнутых контуров".to_string()
                    })?;
                    Rc::new(prism)
                };
                let res = Rc::new(apply_boolean_op(*op, &body_a, &body_b)?);
                tools.insert(id, (res.clone(), false));
                push_solid_result(id, res, *separate, clean, main_body, bodies);
                Ok(())
            }
            FeatureKind::LinearPattern {
                source,
                dir1,
                count1,
                spacing1,
                dir2,
                count2,
                spacing2,
            } => {
                let (base, is_cut) = resolve_source_shape(*source, main_body, bodies, tools)?;
                let n1 = dir1.length();
                if n1 < 1e-6 {
                    return Err("направление 1 массива не задано".into());
                }
                let u1 = *dir1 / n1;
                let u2 = dir2.normalize_or_zero();
                let c1 = (*count1).max(1);
                let c2 = (*count2).max(1);
                let mut copies = Vec::new();
                for i1 in 0..c1 {
                    for i2 in 0..c2 {
                        if i1 == 0 && i2 == 0 {
                            continue;
                        }
                        let shift = u1 * (i1 as f64 * *spacing1) + u2 * (i2 as f64 * *spacing2);
                        if shift.length_squared() > 1e-9 {
                            copies.push(base.translated(shift));
                        }
                    }
                }
                if let Some(fused) = fuse_all(copies) {
                    let fused = Rc::new(fused);
                    tools.insert(id, (fused.clone(), is_cut));
                    apply_cut_or_add(
                        id,
                        fused,
                        is_cut,
                        false,
                        clean,
                        main_body,
                        bodies,
                        "нет основного тела для массива выреза",
                    )?;
                }
                Ok(())
            }
            FeatureKind::CircularPattern {
                source,
                axis_origin,
                axis_dir,
                count,
                angle,
                equal_spacing,
            } => {
                let (base, is_cut) = resolve_source_shape(*source, main_body, bodies, tools)?;
                let len = axis_dir.length();
                if len < 1e-6 {
                    return Err("ось кругового массива не задана".into());
                }
                let axis = *axis_dir / len;
                let c = (*count).max(1);
                if c <= 1 || angle.abs() < 1e-6 {
                    return Ok(());
                }
                let step_deg = if *equal_spacing && (angle.abs() - 360.0).abs() < 1e-3 {
                    angle / c as f64
                } else {
                    angle / (c - 1).max(1) as f64
                };
                let mut copies = Vec::with_capacity((c - 1) as usize);
                for i in 1..c {
                    let rad = (step_deg * i as f64).to_radians();
                    let s = base
                        .translated(-*axis_origin)
                        .rotated(axis, rad)
                        .translated(*axis_origin);
                    copies.push(s);
                }
                if let Some(fused) = fuse_all(copies) {
                    let fused = Rc::new(fused);
                    tools.insert(id, (fused.clone(), is_cut));
                    apply_cut_or_add(
                        id,
                        fused,
                        is_cut,
                        false,
                        clean,
                        main_body,
                        bodies,
                        "нет основного тела для кругового массива выреза",
                    )?;
                }
                Ok(())
            }
            FeatureKind::Mirror {
                source,
                plane_id,
                plane_origin,
                plane_normal,
                merge,
            } => {
                let (base, is_cut) = resolve_source_shape(*source, main_body, bodies, tools)?;
                let (p_orig, p_norm) = if let Some(pid) = plane_id {
                    let dp = self.features[..index]
                        .iter()
                        .find_map(|f| match &f.kind {
                            FeatureKind::Plane(dp) if f.id == *pid => Some(dp.plane),
                            _ => None,
                        })
                        .ok_or_else(|| "плоскость отражения не найдена".to_string())?;
                    (dp.origin, dp.normal())
                } else {
                    let len = plane_normal.length();
                    if len < 1e-6 {
                        return Err("нормаль плоскости отражения не задана".into());
                    }
                    (*plane_origin, *plane_normal / len)
                };
                let mirrored = Rc::new(base.mirrored_plane(p_orig, p_norm));
                tools.insert(id, (mirrored.clone(), is_cut));
                apply_cut_or_add(
                    id,
                    mirrored,
                    is_cut,
                    !*merge && !is_cut,
                    clean,
                    main_body,
                    bodies,
                    "нет основного тела для зеркального выреза",
                )
            }
        }
    }
}

fn resolve_source_shape(
    source: Option<u64>,
    main_body: &Option<Rc<Shape>>,
    bodies: &BTreeMap<u64, Rc<Shape>>,
    tools: &BTreeMap<u64, (Rc<Shape>, bool)>,
) -> Result<(Rc<Shape>, bool), String> {
    match source {
        Some(sid) => {
            if let Some((sh, is_cut)) = tools.get(&sid) {
                return Ok((sh.clone(), *is_cut));
            }
            if let Some(b) = bodies.get(&sid) {
                return Ok((b.clone(), false));
            }
            Err("исходный элемент или тело для массива/зеркала не найдены".into())
        }
        None => {
            let b = main_body
                .as_ref()
                .ok_or_else(|| "нет основного тела для операции".to_string())?;
            Ok((b.clone(), false))
        }
    }
}

/// Помещает построенное тело в `bodies` (как отдельное) либо объединяет с `main_body`.
fn push_solid_result(
    id: u64,
    solid: Rc<Shape>,
    separate: bool,
    clean: bool,
    main_body: &mut Option<Rc<Shape>>,
    bodies: &mut BTreeMap<u64, Rc<Shape>>,
) {
    if separate {
        let out = if clean { Rc::new(solid.clean()) } else { solid };
        bodies.insert(id, out);
    } else {
        let combined = match main_body.take() {
            Some(m) => {
                let res = m.union(&solid).shape;
                Rc::new(if clean { res.clean() } else { res })
            }
            None => {
                if clean { Rc::new(solid.clean()) } else { solid }
            }
        };
        *main_body = Some(combined);
    }
}

/// Вычитает `solid` из `main_body` при `cut = true`, иначе добавляет через `push_solid_result`.
#[allow(clippy::too_many_arguments)]
fn apply_cut_or_add(
    id: u64,
    solid: Rc<Shape>,
    cut: bool,
    separate: bool,
    clean: bool,
    main_body: &mut Option<Rc<Shape>>,
    bodies: &mut BTreeMap<u64, Rc<Shape>>,
    cut_err: &str,
) -> Result<(), String> {
    if cut {
        let Some(body) = main_body.as_ref() else {
            return Err(cut_err.to_string());
        };
        let res = body.subtract(&solid).shape;
        *main_body = Some(Rc::new(if clean { res.clean() } else { res }));
    } else {
        push_solid_result(id, solid, separate, clean, main_body, bodies);
    }
    Ok(())
}

fn min_poly_distance(p: DVec2, loops: &[Vec<DVec2>]) -> f64 {
    let mut best = f64::INFINITY;
    for pts in loops {
        if pts.len() < 2 {
            continue;
        }
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            let ab = b - a;
            let len2 = ab.length_squared();
            let t = if len2 > 1e-12 {
                ((p - a).dot(ab) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let d = (p - (a + ab * t)).length();
            if d < best {
                best = d;
            }
        }
    }
    best
}

fn apply_boolean_op(op: BooleanOp, a: &Shape, b: &Shape) -> Result<Shape, String> {
    let res = match op {
        BooleanOp::Union => a.union(b).shape,
        BooleanOp::Subtract => a.subtract(b).shape,
        BooleanOp::Intersect => a.intersect(b).shape,
    }
    .clean();
    if res.faces().next().is_none() {
        return Err(
            "булева операция дала пустой результат (тела не пересекаются или полностью вычтены)"
                .into(),
        );
    }
    Ok(res)
}

fn combine_bodies(
    main: Option<&Rc<Shape>>,
    bodies: &BTreeMap<u64, Rc<Shape>>,
) -> Option<Rc<Shape>> {
    if bodies.is_empty() {
        return main.cloned();
    }
    let refs: Vec<&Shape> = main
        .into_iter()
        .chain(bodies.values())
        .map(Rc::as_ref)
        .collect();
    match refs.len() {
        0 => None,
        1 => main.cloned().or_else(|| bodies.values().next().cloned()),
        _ => Some(Rc::new(Shape::from(Compound::from_shapes(refs)))),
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
        let mut main_body: Option<Rc<Shape>> = None;
        let mut bodies: BTreeMap<u64, Rc<Shape>> = BTreeMap::new();
        let mut tools: BTreeMap<u64, (Rc<Shape>, bool)> = BTreeMap::new();
        let mut combined: Option<Rc<Shape>> = None;
        let mut reuse = true;
        let mut built = 0;
        for i in 0..end {
            let id = part.features[i].id;
            if !reuse && matches!(part.features[i].kind, FeatureKind::Sketch(_)) {
                part.resolve_sketch_support(i, combined.as_deref());
            }
            let clean = self.skip_clean_for != Some(id);
            let sup = part.features[i].suppressed;
            let skip_tag = if clean { 0 } else { 0x9e37_79b9_7f4a_7c15 };
            let sup_tag = if sup { 0x517c_c1b7_2722_0a95 } else { 0 };
            let key = part.feature_key(i) ^ skip_tag ^ sup_tag;
            reuse = reuse
                && self
                    .cache
                    .0
                    .get(i)
                    .is_some_and(|c| c.id == id && c.key == key);
            if !reuse {
                self.cache.0.truncate(i);
                let had_body_before = main_body.is_some() || !bodies.is_empty();
                let result = if sup {
                    Ok(combined.clone())
                } else {
                    // Эскиз и плоскость ничего не строят и делаются мгновенно — в бюджет не входят.
                    if !matches!(
                        part.features[i].kind,
                        FeatureKind::Sketch(_) | FeatureKind::Plane(_)
                    ) {
                        if built == budget {
                            return (combined, Some(i));
                        }
                        built += 1;
                    }
                    let mut next_main = main_body.clone();
                    let mut next_bodies = bodies.clone();
                    let mut next_tools = tools.clone();
                    match part.apply_step(i, &mut next_main, &mut next_bodies, &mut next_tools, clean) {
                        Ok(()) => {
                            main_body = next_main;
                            bodies = next_bodies;
                            tools = next_tools;
                            combined = combine_bodies(main_body.as_ref(), &bodies);
                            Ok(combined.clone())
                        }
                        Err(e) => Err(e),
                    }
                };
                let precomputed_mesh = if !sup && !had_body_before && result.is_ok() {
                    if let FeatureKind::ImportSolidWorks { faces, offset, rotate_deg, .. } = &part.features[i].kind {
                        Some(Arc::new(RenderMesh::from_sld_faces(faces, *offset, *rotate_deg)))
                    } else {
                        None
                    }
                } else {
                    None
                };
                // Ключ считаем заново: скругление могло переставить свои рёбра.
                let key = part.feature_key(i) ^ skip_tag ^ sup_tag;
                let saved_bodies = bodies.iter().map(|(&k, v)| (k, v.clone())).collect();
                let saved_tools = tools.iter().map(|(&k, (v, c))| (k, v.clone(), *c)).collect();
                self.cache.0.push(Cached {
                    id,
                    key,
                    result,
                    main_body: main_body.clone(),
                    bodies: saved_bodies,
                    tools: saved_tools,
                    mesh: precomputed_mesh,
                });
            } else {
                main_body = self.cache.0[i].main_body.clone();
                bodies = self.cache.0[i]
                    .bodies
                    .iter()
                    .map(|(k, v)| (*k, v.clone()))
                    .collect();
                tools = self.cache.0[i]
                    .tools
                    .iter()
                    .map(|(k, v, c)| (*k, (v.clone(), *c)))
                    .collect();
                if let Ok(Some(new_combined)) = &self.cache.0[i].result {
                    combined = Some(new_combined.clone());
                }
            }
            let error = match &self.cache.0[i].result {
                Ok(_) => None,
                Err(e) => Some(e.clone()),
            };
            part.features[i].error = error;
        }
        (combined, None)
    }

    /// Сетка тела, построенного последним вызовом `rebuild` с тем же `stop_before`.
    pub fn mesh(&mut self, part: &Part, stop_before: Option<u64>) -> Arc<RenderMesh> {
        let end = part.end_index(stop_before).min(self.cache.0.len());
        let last = self.cache.0[..end]
            .iter_mut()
            .rev()
            .find_map(|c| match &c.result {
                Ok(Some(shape)) => Some((shape.clone(), &mut c.mesh)),
                _ => None,
            });
        match last {
            Some((shape, mesh)) => mesh
                .get_or_insert_with(|| Arc::new(RenderMesh::from_shape(&shape)))
                .clone(),
            None => Arc::default(),
        }
    }

    /// Быстрая предпросмотрная сетка для промежуточных шагов пересчёта (не затирает кэш финальной сетки).
    pub fn preview_mesh(&mut self, part: &Part, stop_before: Option<u64>) -> Arc<RenderMesh> {
        let end = part.end_index(stop_before).min(self.cache.0.len());
        let last = self.cache.0[..end]
            .iter()
            .rev()
            .find_map(|c| match &c.result {
                Ok(Some(shape)) => Some((shape.clone(), c.mesh.clone())),
                _ => None,
            });
        match last {
            Some((_, Some(cached))) => cached,
            Some((shape, None)) => Arc::new(RenderMesh::from_shape_with_tolerance(&shape, 0.16)),
            None => Arc::default(),
        }
    }

    /// Экспортирует тело (пересчитывая только изменившиеся элементы) в выбранный 3D-формат.
    pub fn export(
        &mut self,
        part: &mut Part,
        stop_before: Option<u64>,
        path: &str,
        format: crate::export::ExportFormat,
    ) -> Result<(), String> {
        let shape = self
            .rebuild(part, stop_before)
            .ok_or("нет тела для экспорта")?;
        crate::export::export_shape(&shape, part, std::path::Path::new(path), format)
    }
}

/// Число рёбер сетки с нечётным числом треугольников (признак разорванной поверхности).
/// Как `RenderMesh::torn_edges`, но по одной грубой сетке всего тела, без остальной подготовки к показу.
fn torn_edges_of(shape: &Shape) -> usize {
    let Ok(mesh) = shape.mesh_with_tolerance(TORN_CHECK_TOLERANCE) else {
        return 0;
    };
    let key = |p: DVec3| {
        [
            (p.x * 1e3).round() as i64,
            (p.y * 1e3).round() as i64,
            (p.z * 1e3).round() as i64,
        ]
    };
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

/// Находит максимальный допустимый размер скругления/фаски (с шагом 0,1 мм) на отрезке `[MIN_SIZE, wanted)`.
fn max_blend_size(
    body: &Shape,
    edges: &[Edge],
    wanted: f64,
    build: impl Fn(f64, &[&Edge]) -> Option<Shape>,
) -> Option<f64> {
    if wanted <= MIN_SIZE {
        return None;
    }
    let works = |s: f64| blend_edges(body, edges, |order| build(s, order)).is_ok();
    if !works(MIN_SIZE) {
        return None;
    }
    let mut lo = MIN_SIZE;
    let mut hi = wanted;
    for _ in 0..7 {
        let mid = ((lo + hi) * 0.5 * 10.0).floor() / 10.0;
        if mid <= lo + 1e-6 {
            break;
        }
        if works(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some((lo * 10.0).floor() / 10.0)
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
fn find_edges(
    body: &Shape,
    refs: &[DVec3],
    dirs: &[DVec3],
) -> Result<Vec<(Edge, DVec3, DVec3)>, String> {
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
            Self {
                part,
                cad: CadEngine::default(),
            }
        }
    }

    impl TestPart {
        fn rebuild(&mut self, stop: Option<u64>) -> Option<Rc<Shape>> {
            self.cad.rebuild(&mut self.part, stop)
        }
        fn rebuild_step(
            &mut self,
            stop: Option<u64>,
            budget: usize,
        ) -> (Option<Rc<Shape>>, Option<usize>) {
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
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: base,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );

        let body = part.rebuild(None).expect("тело после бобышки");
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!(mesh.faces.len(), 6);
        assert!(mesh.faces.iter().all(|f| f.planar));
        let (min, max) = mesh.bounds.unwrap();
        assert!((max - min - DVec3::new(40.0, 30.0, 10.0)).length() < 1e-3);

        // Луч сверху попадает в верхнюю грань с нормалью +Z.
        let top = mesh
            .pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z)
            .expect("грань под лучом");
        assert!(mesh.faces[top].normal.dot(DVec3::Z) > 0.999);
        assert!((mesh.faces[top].origin.z - 10.0).abs() < 1e-6);

        // Эскиз на верхней грани и сквозное отверстие.
        let plane = Plane::from_normal(mesh.faces[top].origin, mesh.faces[top].normal);
        let hole = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(
                plane,
                vec![SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 5.0,
                }],
            )),
        );
        part.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: hole,
                depth: 5.0,
                through_all: true,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );

        let body = part.rebuild(None).expect("тело после выреза");
        assert!(
            part.features.iter().all(|f| f.error.is_none()),
            "{:?}",
            part.features
        );
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!(mesh.faces.len(), 7, "6 граней бруска + цилиндр отверстия");
        assert!(
            mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z)
                .is_none(),
            "в центре — дыра"
        );
        assert!(mesh.pick(DVec3::new(3.0, 3.0, 100.0), -DVec3::Z).is_some());
        assert!(!mesh.edge_lines.is_empty());
    }

    #[test]
    fn nested_contour_is_a_hole() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let shapes = vec![
            rect(0.0, 0.0, 20.0, 20.0),
            SketchShape::Circle {
                cx: 10.0,
                cy: 10.0,
                r: 4.0,
            },
        ];
        let s = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::FRONT, shapes)),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: s,
                depth: 5.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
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
        part.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: s,
                depth: 5.0,
                through_all: false,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        assert!(part.rebuild(None).is_none());
        assert!(part.features[1].error.is_some());
    }

    fn path(points: &[(f64, f64, f64)], closed: bool) -> SketchShape {
        SketchShape::Path {
            points: points
                .iter()
                .map(|&(x, y, bulge)| PathPoint {
                    id: 0,
                    x,
                    y,
                    bulge,
                    ..Default::default()
                })
                .collect(),
            closed,
        }
    }

    fn extruded(shape: SketchShape, depth: f64) -> (TestPart, Option<Rc<Shape>>) {
        let mut part = TestPart::default();
        let s = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![shape])),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: s,
                depth,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body = part.rebuild(None);
        (part, body)
    }

    #[test]
    fn l_shaped_contour() {
        let _kernel = kernel();
        let l = path(
            &[
                (0.0, 0.0, 0.0),
                (30.0, 0.0, 0.0),
                (30.0, 10.0, 0.0),
                (10.0, 10.0, 0.0),
                (10.0, 25.0, 0.0),
                (0.0, 25.0, 0.0),
            ],
            true,
        );
        let (part, body) = extruded(l, 5.0);
        assert!(
            part.features[1].error.is_none(),
            "{:?}",
            part.features[1].error
        );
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
        assert!(pts
            .iter()
            .all(|p| ((*p - DVec2::new(10.0, 0.0)).length() - 10.0).abs() < 1e-9));
        assert!((bulge_through(a, b, DVec2::new(10.0, 10.0)) + 1.0).abs() < 1e-9);
    }

    #[test]
    fn contour_with_arc() {
        let _kernel = kernel();
        // Прямоугольник 20×10 с полукруглым торцом справа.
        let slot = path(
            &[
                (0.0, 0.0, 0.0),
                (20.0, 0.0, 1.0),
                (20.0, 10.0, 0.0),
                (0.0, 10.0, 0.0),
            ],
            true,
        );
        let (part, body) = extruded(slot, 4.0);
        assert!(
            part.features[1].error.is_none(),
            "{:?}",
            part.features[1].error
        );
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!(mesh.faces.len(), 6);
        assert_eq!(
            mesh.faces.iter().filter(|f| !f.planar).count(),
            1,
            "одна цилиндрическая грань"
        );
        let (min, max) = mesh.bounds.unwrap();
        assert!(
            (max.x - 25.0).abs() < 0.05 && min.x.abs() < 1e-6,
            "{min:?} {max:?}"
        );
    }

    fn l_shape() -> SketchShape {
        path(
            &[
                (0.0, 0.0, 0.0),
                (30.0, 0.0, 0.0),
                (30.0, 10.0, 0.0),
                (10.0, 10.0, 0.0),
                (10.0, 25.0, 0.0),
                (0.0, 25.0, 0.0),
            ],
            true,
        )
    }

    fn sketch(shapes: Vec<SketchShape>) -> Sketch {
        Sketch::new(Plane::TOP, shapes)
    }

    #[test]
    fn circle_aligns_to_fixed_point_of_body() {
        // Центр окружности ставится на одну вертикаль с серединой ребра тела (неподвижной точкой).
        let mut sk = sketch(vec![SketchShape::Circle {
            cx: 0.0,
            cy: -10.0,
            r: 6.0,
        }]);
        let mid = Pick::Fixed(DVec2::new(7.5, 19.0));
        let center = Pick::Ref(DimRef::Point(0, 0));
        sk.align(mid, center, Relation::Vertical).unwrap();
        assert!(
            matches!(sk.shapes[0], SketchShape::Circle { cx, cy, r } if (cx - 7.5).abs() < 1e-9 && cy == -10.0 && r == 6.0)
        );
        // Порядок выбора не важен: неподвижная точка остаётся на месте.
        sk.align(
            center,
            Pick::Fixed(DVec2::new(3.0, 2.0)),
            Relation::Horizontal,
        )
        .unwrap();
        assert!(
            matches!(sk.shapes[0], SketchShape::Circle { cx, cy, .. } if (cx - 7.5).abs() < 1e-9 && (cy - 2.0).abs() < 1e-9)
        );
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
        assert!(
            close(p[0], 0.0, 0.0) && close(p[1], 40.0, 0.0) && close(p[2], 40.0, 10.0),
            "{p:?}"
        );
        assert!(close(p[3], 10.0, 10.0) && close(p[5], 0.0, 25.0), "{p:?}");

        // В треугольнике поглотить сдвиг нечему — двигается только конец отрезка.
        let mut s = sketch(vec![path(
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (5.0, 8.0, 0.0)],
            true,
        )]);
        s.set_dim(&Dim::Size(DimRef::Segment(0, 0)), 20.0).unwrap();
        let p = s.shapes[0].points();
        assert!(close(p[1], 20.0, 0.0) && close(p[2], 5.0, 8.0), "{p:?}");
        assert!(s.set_dim(&Dim::Size(DimRef::Segment(0, 0)), 0.0).is_err());
    }

    #[test]
    fn size_dimensions() {
        let slot = path(
            &[
                (0.0, 0.0, 0.0),
                (20.0, 0.0, 1.0),
                (20.0, 10.0, 0.0),
                (0.0, 10.0, 0.0),
            ],
            true,
        );
        let mut s = sketch(vec![
            slot,
            rect(0.0, 0.0, 4.0, 3.0),
            SketchShape::Circle {
                cx: 0.0,
                cy: 0.0,
                r: 2.0,
            },
        ]);
        // Радиус дуги: концы на месте, меняется выпуклость.
        let arc = Dim::Size(DimRef::Segment(0, 1));
        assert!((s.dim_value(&arc).unwrap() - 5.0).abs() < 1e-9);
        s.set_dim(&arc, 13.0).unwrap();
        assert!((s.dim_value(&arc).unwrap() - 13.0).abs() < 1e-9);
        let p = s.shapes[0].points();
        assert!(close(p[1], 20.0, 0.0) && close(p[2], 20.0, 10.0));
        // Если концы дуги зафиксированы замком, радиус меньше половины хорды задать нельзя;
        // без замка хорда сжимается под требуемый радиус.
        s.set_lock(DimRef::Point(0, 1), true);
        s.set_lock(DimRef::Point(0, 2), true);
        assert!(s.set_dim(&arc, 4.0).unwrap_err().contains("замочк"));
        s.set_lock(DimRef::Point(0, 1), false);
        s.set_lock(DimRef::Point(0, 2), false);
        s.set_dim(&arc, 4.0).unwrap();
        assert!((s.dim_value(&arc).unwrap() - 4.0).abs() < 1e-6);

        s.set_dim(&Dim::Size(DimRef::Segment(1, 2)), 8.0).unwrap();
        s.set_dim(&Dim::Size(DimRef::Segment(1, 1)), 6.0).unwrap();
        assert_eq!(s.shapes[1], rect(0.0, 0.0, 8.0, 6.0));
        s.set_dim(&Dim::Size(DimRef::Circle(2)), 10.0).unwrap();
        assert_eq!(
            s.shapes[2],
            SketchShape::Circle {
                cx: 0.0,
                cy: 0.0,
                r: 5.0
            }
        );
    }

    #[test]
    fn distance_dimensions() {
        let mut s = sketch(vec![
            rect(0.0, 0.0, 40.0, 30.0),
            SketchShape::Circle {
                cx: 7.0,
                cy: 22.0,
                r: 3.0,
            },
        ]);
        // Центр отверстия от начала координат: по X и по Y; окружность переносится целиком.
        let dim = s.pair_dim(DimRef::Origin, DimRef::Circle(1)).unwrap();
        assert_eq!(
            dim,
            Dim::Distance(DimRef::Origin, DimRef::Point(1, 0), DimMode::Vertical)
        );
        assert!(s.dim_has_modes(&dim));
        s.set_dim(&dim, 15.0).unwrap();
        s.set_dim(
            &Dim::Distance(DimRef::Origin, DimRef::Point(1, 0), DimMode::Horizontal),
            10.0,
        )
        .unwrap();
        assert_eq!(
            s.shapes[1],
            SketchShape::Circle {
                cx: 10.0,
                cy: 15.0,
                r: 3.0
            }
        );
        // Начало координат вторым элементом — сдвигается всё равно фигура.
        s.set_dim(
            &Dim::Distance(DimRef::Point(1, 0), DimRef::Origin, DimMode::Aligned),
            5.0,
        )
        .unwrap();
        assert!((s.shapes[1].points()[0].length() - 5.0).abs() < 1e-9);

        // От стороны прямоугольника до центра окружности.
        let dim = s
            .pair_dim(DimRef::Segment(0, 1), DimRef::Circle(1))
            .unwrap();
        s.set_dim(&dim, 12.0).unwrap();
        assert!((s.shapes[1].points()[0].x - 28.0).abs() < 1e-9);

        // Противоположные стороны одного прямоугольника: двигается вторая указанная.
        let dim = s
            .pair_dim(DimRef::Segment(0, 1), DimRef::Segment(0, 3))
            .unwrap();
        assert_eq!(s.dim_value(&dim), Some(40.0));
        s.set_dim(&dim, 25.0).unwrap();
        assert_eq!(s.shapes[0], rect(15.0, 0.0, 25.0, 30.0));
        // Сторона и её же угол: расстояние задать нельзя.
        let dim = s
            .pair_dim(DimRef::Segment(0, 0), DimRef::Point(0, 0))
            .unwrap();
        assert!(s.set_dim(&dim, 5.0).is_err());

        // Параллельные отрезки одного контура: вторая сторона сдвигается, соседние меняют длину.
        let mut s = sketch(vec![l_shape()]);
        let dim = s
            .pair_dim(DimRef::Segment(0, 0), DimRef::Segment(0, 2))
            .unwrap();
        assert_eq!(s.dim_value(&dim), Some(10.0));
        s.set_dim(&dim, 14.0).unwrap();
        let p = s.shapes[0].points();
        assert!(
            close(p[1], 30.0, 0.0)
                && close(p[2], 30.0, 14.0)
                && close(p[3], 10.0, 14.0)
                && close(p[4], 10.0, 25.0),
            "{p:?}"
        );
    }

    #[test]
    fn angles_and_relations() {
        // Угол при вершине треугольника.
        let mut s = sketch(vec![path(
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)],
            true,
        )]);
        let dim = s
            .pair_dim(DimRef::Segment(0, 0), DimRef::Segment(0, 2))
            .unwrap();
        assert_eq!(
            dim,
            Dim::Angle(DimRef::Segment(0, 0), DimRef::Segment(0, 2))
        );
        assert!((s.dim_value(&dim).unwrap() - 45.0).abs() < 1e-9);
        s.set_dim(&dim, 90.0).unwrap();
        let p = s.shapes[0].points();
        assert!(close(p[0], 0.0, 0.0) && close(p[1], 10.0, 0.0), "{p:?}");
        assert!(
            (p[2] - DVec2::new(0.0, 200f64.sqrt())).length() < 1e-9,
            "длина стороны сохраняется: {p:?}"
        );

        // Отрезок другой фигуры поворачивает её целиком; прямоугольник при этом становится контуром.
        let mut s = sketch(vec![
            path(
                &[(0.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)],
                true,
            ),
            rect(20.0, 0.0, 10.0, 4.0),
        ]);
        let (a, b) = (DimRef::Segment(0, 0), DimRef::Segment(1, 0));
        assert_eq!(
            s.relations(a, b),
            vec![
                Relation::Parallel,
                Relation::Perpendicular,
                Relation::Collinear
            ]
        );
        s.apply_relation(a, b, Relation::Parallel).unwrap();
        assert!(s.dim_value(&Dim::Angle(a, b)).unwrap().abs() < 1e-9);
        assert!(
            matches!(&s.shapes[1], SketchShape::Path { points, closed: true } if points.len() == 4)
        );
        assert!((s.dim_value(&Dim::Size(DimRef::Segment(1, 0))).unwrap() - 10.0).abs() < 1e-9);
        s.apply_relation(a, b, Relation::Perpendicular).unwrap();
        assert!((s.dim_value(&Dim::Angle(a, b)).unwrap() - 90.0).abs() < 1e-9);
        s.apply_relation(a, b, Relation::Collinear).unwrap();
        let q = s.shapes[1].points();
        assert!(
            (q[0].x - q[0].y).abs() < 1e-9 && (q[1].x - q[1].y).abs() < 1e-9,
            "на прямой y = x: {q:?}"
        );

        // Совпадение: центр окружности — в вершину контура, точка — на отрезок.
        let mut s = sketch(vec![
            l_shape(),
            SketchShape::Circle {
                cx: 50.0,
                cy: 40.0,
                r: 2.0,
            },
        ]);
        let Dim::Distance(a, b, _) = s.pair_dim(DimRef::Point(0, 2), DimRef::Circle(1)).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            s.relations(a, b),
            vec![
                Relation::Coincident,
                Relation::Horizontal,
                Relation::Vertical
            ]
        );
        s.apply_relation(a, b, Relation::Coincident).unwrap();
        assert!(close(s.shapes[1].points()[0], 30.0, 10.0));
        s.apply_relation(
            DimRef::Segment(0, 5),
            DimRef::Point(1, 0),
            Relation::Coincident,
        )
        .unwrap();
        assert!(close(s.shapes[1].points()[0], 0.0, 10.0));
        // Стороны прямоугольника между собой не поворачиваются.
        let mut s = sketch(vec![rect(0.0, 0.0, 5.0, 5.0)]);
        assert!(s
            .apply_relation(
                DimRef::Segment(0, 0),
                DimRef::Segment(0, 1),
                Relation::Parallel
            )
            .is_err());
    }

    #[test]
    fn rebuild_reuses_unchanged_features() {
        let _kernel = kernel();
        let (mut part, first) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let first = first.unwrap();
        let top = Plane::from_normal(DVec3::new(20.0, 15.0, 10.0), DVec3::Z);
        let hole = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(
                top,
                vec![SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 5.0,
                }],
            )),
        );
        let cut = part.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: hole,
                depth: 5.0,
                through_all: true,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let full = part.rebuild(None).unwrap();
        let mesh = part.mesh(None);
        assert_eq!(mesh.faces.len(), 7);
        // Повторный пересчёт и «откат» перед эскизом берут готовые тела и сетки.
        assert!(Rc::ptr_eq(&full, &part.rebuild(None).unwrap()));
        assert!(Arc::ptr_eq(&mesh, &part.mesh(None)));
        assert!(Rc::ptr_eq(&first, &part.rebuild(Some(hole)).unwrap()));
        assert_eq!(part.mesh(Some(hole)).faces.len(), 6);
        // Размер в эскизе тело не меняет; новая геометрия эскиза пересчитывает только вырез.
        part.sketch_mut(hole)
            .unwrap()
            .store_dim(Dim::Size(DimRef::Circle(0)));
        assert!(Rc::ptr_eq(&full, &part.rebuild(None).unwrap()));
        part.sketch_mut(hole).unwrap().shapes[0] = rect(-5.0, -5.0, 10.0, 10.0);
        let changed = part.rebuild(None).unwrap();
        assert!(!Rc::ptr_eq(&full, &changed));
        assert_eq!(part.mesh(None).faces.len(), 10);
        assert!(Rc::ptr_eq(&first, &part.rebuild(Some(hole)).unwrap()));
        // Пошаговое построение: по одному новому элементу за вызов, готовые берутся из кэша.
        let mut fresh: TestPart =
            serde_json::from_str::<Part>(&serde_json::to_string(&*part).unwrap())
                .unwrap()
                .into();
        let (body, pending) = fresh.rebuild_step(None, 1);
        assert_eq!((fresh.mesh(None).faces.len(), pending), (6, Some(3)));
        assert!(body.is_some());
        let (_, pending) = fresh.rebuild_step(None, 1);
        assert_eq!((fresh.mesh(None).faces.len(), pending), (10, None));
        // Ошибка тоже запоминается и снимается, когда элемент исправлен.
        let FeatureKind::Cut {
            depth, through_all, ..
        } = &mut part.feature_mut(cut).unwrap().kind
        else {
            panic!()
        };
        (*depth, *through_all) = (0.0, false);
        assert!(Rc::ptr_eq(&first, &part.rebuild(None).unwrap()));
        assert!(part.feature(cut).unwrap().error.is_some());
        let FeatureKind::Cut { depth, .. } = &mut part.feature_mut(cut).unwrap().kind else {
            panic!()
        };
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
        let fillet = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges: vec![mid],
                radius: 2.0,
            },
        );
        part.rebuild(None);
        assert!(part.feature(fillet).unwrap().error.is_none());
        // Изменили размер эскиза: ребро сдвинулось, но скругление его находит и запоминает новое место.
        let sketch = part.features[0].id;
        part.sketch_mut(sketch).unwrap().shapes[0] = rect(0.0, 0.0, 55.0, 30.0);
        part.rebuild(None);
        assert_eq!(part.feature(fillet).unwrap().error, None);
        let FeatureKind::Fillet { edges, .. } = &part.feature(fillet).unwrap().kind else {
            panic!()
        };
        assert!((edges[0].x - 55.0).abs() < 1e-6, "{:?}", edges[0]);
    }

    #[test]
    fn midpoint_relation() {
        let shapes = || {
            vec![
                rect(0.0, 0.0, 10.0, 4.0),
                SketchShape::Circle {
                    cx: 3.0,
                    cy: 9.0,
                    r: 1.0,
                },
            ]
        };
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
        assert!(s
            .apply_relation(seg, DimRef::Segment(0, 1), Relation::Midpoint)
            .is_err());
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
        part.set_face_color(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some([0, 0, 255]),
        );
        part.set_face_color(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some([0, 255, 0]),
        );
        assert_eq!(
            part.face_colors.len(),
            1,
            "повторная покраска заменяет прежнюю"
        );
        let colors = part.vertex_colors(&mesh, &[]);
        assert_eq!(colors.len(), mesh.vertices.len() / 7 * 4);
        for (v, c) in mesh.vertices.chunks_exact(7).zip(colors.chunks_exact(4)) {
            assert_eq!(
                c[..3],
                if v[6] as usize == top {
                    [0.0, 1.0, 0.0]
                } else {
                    [1.0, 0.0, 0.0]
                }
            );
        }
        // Цвета сохраняются в файле; сброс возвращает грани цвет детали.
        let mut saved: Part =
            serde_json::from_str(&serde_json::to_string(&part.part).unwrap()).unwrap();
        assert_eq!(
            (saved.color, saved.face_colors[0].color),
            (Some([255, 0, 0]), Some([0, 255, 0]))
        );
        saved.set_face_color(mesh.faces[top].origin, mesh.faces[top].normal, None);
        assert!(saved
            .vertex_colors(&mesh, &[])
            .chunks_exact(4)
            .all(|c| c[..3] == [1.0, 0.0, 0.0]));
    }

    #[test]
    fn materials_for_faces_and_part() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let top = mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).unwrap();
        let ids = |part: &Part| -> Vec<(usize, f32)> {
            let colors = part.vertex_colors(&mesh, &[]);
            mesh.vertices
                .chunks_exact(7)
                .zip(colors.chunks_exact(4))
                .map(|(v, c)| (v[6] as usize, c[3]))
                .collect()
        };
        // Металл на одной грани не трогает остальные и не мешает цвету.
        part.set_face_color(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some([255, 0, 0]),
        );
        part.set_face_material(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some(Material::Metal),
        );
        assert_eq!(part.face_colors.len(), 1);
        assert!(ids(&part)
            .iter()
            .all(|&(f, m)| m == if f == top { 1.0 } else { 0.0 }));
        // Перекраска грани не сбрасывает её материал.
        part.set_face_color(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some([0, 255, 0]),
        );
        assert_eq!(part.face_colors[0].material, Some(Material::Metal));
        // Файл хранит материалы.
        let saved: Part =
            serde_json::from_str(&serde_json::to_string(&part.part).unwrap()).unwrap();
        assert_eq!(saved.face_colors[0].material, Some(Material::Metal));
        // Материал всей детали заменяет материалы граней, а их цвета остаются.
        part.paint_part_material(Material::Glass);
        assert!(ids(&part).iter().all(|&(_, m)| m == 2.0));
        assert_eq!(part.face_colors.len(), 1);
        // Цвет всей детали убирает цвета граней.
        part.paint_part_color(Some([1, 2, 3]));
        assert!(part.face_colors.is_empty());

        // Новые материалы (дерево, бумага, картон, фарфор, резина, кожа) имеют уникальные id и сохраняются.
        let mut seen_ids = std::collections::BTreeSet::new();
        for m in Material::ALL {
            assert!(
                seen_ids.insert(m.id() as i32),
                "повтор id у материала {:?}",
                m
            );
            part.paint_part_material(m);
            assert!(ids(&part).iter().all(|&(_, mid)| mid == m.id()));
            let roundtrip: Part =
                serde_json::from_str(&serde_json::to_string(&part.part).unwrap()).unwrap();
            assert_eq!(roundtrip.material, m);
        }
    }

    #[test]
    fn face_color_survives_resize() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let top = mesh.pick(DVec3::new(20.0, 15.0, 100.0), -DVec3::Z).unwrap();
        part.set_face_color(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some([0, 0, 255]),
        );
        // Деталь стала шире: центр верхней грани уехал, цвет остаётся на ней.
        let sketch = part.features[0].id;
        part.sketch_mut(sketch).unwrap().shapes[0] = rect(0.0, 0.0, 70.0, 30.0);
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let top = mesh.pick(DVec3::new(35.0, 15.0, 100.0), -DVec3::Z).unwrap();
        let colors = part.vertex_colors(&mesh, &[]);
        let v = mesh
            .vertices
            .chunks_exact(7)
            .position(|v| v[6] as usize == top)
            .unwrap();
        assert_eq!(&colors[v * 4..v * 4 + 3], [0.0, 0.0, 1.0]);
    }

    #[test]
    fn construction_and_axis_lines() {
        let _kernel = kernel();
        let (mut part, _) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let id = part.features[0].id;
        let sk = part.sketch_mut(id).unwrap();
        sk.shapes
            .push(path(&[(0.0, 50.0, 0.0), (30.0, 54.0, 0.0)], false));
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
        assert!(
            part.features[1].error.is_none(),
            "{:?}",
            part.features[1].error
        );
        assert!(body.is_some());
    }

    #[test]
    fn points_horizontal_vertical_and_origin() {
        let mut s = Sketch::new(
            Plane::TOP,
            vec![path(
                &[(5.0, 3.0, 0.0), (30.0, 10.0, 0.0), (50.0, 40.0, 0.0)],
                false,
            )],
        );
        let (a, b, c) = (
            DimRef::Point(0, 0),
            DimRef::Point(0, 1),
            DimRef::Point(0, 2),
        );
        assert_eq!(
            s.relations(a, b),
            vec![
                Relation::Coincident,
                Relation::Horizontal,
                Relation::Vertical
            ]
        );
        s.apply_relation(b, c, Relation::Horizontal).unwrap();
        assert!((s.shapes[0].points()[2].y - 10.0).abs() < 1e-9);
        s.apply_relation(b, a, Relation::Vertical).unwrap();
        assert!((s.shapes[0].points()[0].x - 30.0).abs() < 1e-9);
        // Начало координат неподвижно: к нему подтягивается точка.
        s.apply_relation(DimRef::Origin, b, Relation::Vertical)
            .unwrap();
        assert!(s.shapes[0].points()[1].x.abs() < 1e-9);
        s.apply_relation(DimRef::Origin, b, Relation::Coincident)
            .unwrap();
        assert!(s.shapes[0].points()[1].length() < 1e-9);
    }

    #[test]
    fn choose_extrude_regions() {
        let _kernel = kernel();
        // Два отдельных прямоугольника и окружность внутри первого.
        let shapes = vec![
            rect(0.0, 0.0, 40.0, 30.0),
            rect(60.0, 0.0, 20.0, 20.0),
            SketchShape::Circle {
                cx: 20.0,
                cy: 15.0,
                r: 5.0,
            },
        ];
        let mut part = TestPart::default();
        let sk = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, shapes)),
        );
        let boss = part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let volume = |part: &mut TestPart| {
            let body = part.rebuild(None).expect("тело");
            let mesh = RenderMesh::from_shape(&body);
            let (lo, hi) = mesh.bounds.unwrap();
            (hi - lo, part.features.iter().find_map(|f| f.error.clone()))
        };
        // По умолчанию: оба прямоугольника, окружность — отверстие.
        assert_eq!(part.sketch(sk).unwrap().active_regions(boss), vec![0, 1]);
        let (size, error) = volume(&mut part);
        assert!(
            error.is_none() && (size.x - 80.0).abs() < 1e-6,
            "{size:?} {error:?}"
        );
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
            vec![
                path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false),
                path(&[(5.0, 10.0, 0.0), (15.0, 18.0, 0.0)], false),
            ],
        );
        let (mid_a, mid_b) = (Pick::Mid(0, 0), Pick::Mid(1, 0));
        assert_eq!(s.pick_pos(mid_a), Some(DVec2::new(10.0, 0.0)));
        // Середина первой на 10 по X: вторая фигура сдвигается так, чтобы её начало встало на X = 10.
        s.align(mid_a, Pick::Ref(DimRef::Point(1, 0)), Relation::Vertical)
            .unwrap();
        assert!((s.shapes[1].points()[0].x - 10.0).abs() < 1e-9);
        // Середина второй встаёт на горизонталь середины первой.
        s.align(mid_a, mid_b, Relation::Horizontal).unwrap();
        assert!(s.pick_pos(mid_b).unwrap().y.abs() < 1e-9);
        // Совпадение середин; начало координат — только первой точкой.
        s.align(mid_a, mid_b, Relation::Coincident).unwrap();
        assert!((s.pick_pos(mid_b).unwrap() - DVec2::new(10.0, 0.0)).length() < 1e-9);
        s.align(Pick::Ref(DimRef::Origin), mid_b, Relation::Vertical)
            .unwrap();
        assert!(s.pick_pos(mid_b).unwrap().x.abs() < 1e-9);
        // Рядом с серединой отрезка она находится щелчком, а вершины важнее.
        assert_eq!(
            s.pick_point(DVec2::new(0.1, 0.1), 1.0),
            Some(Pick::Ref(DimRef::Point(0, 0)))
        );
        assert!(matches!(
            s.pick_point(s.pick_pos(mid_a).unwrap() + DVec2::new(0.2, 0.0), 1.0),
            Some(Pick::Mid(0, 0))
        ));
    }

    #[test]
    fn dimension_to_body_edge_follows_body() {
        let _kernel = kernel();
        // Брусок 40×30×20 и эскиз на его правой грани (x = 40): оси эскиза — Y и Z мира.
        let mut part = TestPart::default();
        let base = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: base,
                depth: 20.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let face = Plane {
            origin: DVec3::new(40.0, 0.0, 0.0),
            x: DVec3::Y,
            y: DVec3::Z,
        };
        let circle = SketchShape::Circle {
            cx: 15.0,
            cy: 5.0,
            r: 3.0,
        };
        let on_face = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(face, vec![circle])),
        );
        part.rebuild(None);
        part.refresh_ext(on_face);
        // Верхнее ребро грани (z = 20) есть только у тела — его можно выбрать для размера.
        let sk = part.sketch(on_face).unwrap();
        let top = sk
            .pick_ref(DVec2::new(15.0, 20.1), 0.5)
            .expect("ребро тела не выбирается");
        assert!(
            matches!(top, DimRef::Ext(BODY, k, 0, true) if k >= BODY_CANDIDATE),
            "{top:?}"
        );
        let center = DimRef::Point(0, 0);
        let dim = sk.pair_dim(top, center).unwrap();
        assert!((sk.dim_value(&dim).unwrap() - 15.0).abs() < 1e-6);
        // Поставленный размер запоминает ребро постоянной ссылкой; новое значение двигает окружность.
        let sk = part.sketch_mut(on_face).unwrap();
        let i = sk.store_dim(dim);
        let stored = sk.dims[i];
        assert_eq!(sk.body_refs.len(), 1);
        assert!(
            matches!(stored, Dim::Distance(DimRef::Ext(BODY, 0, 0, true), _, _)),
            "{stored:?}"
        );
        sk.set_dim(&stored, 8.0).unwrap();
        assert!(
            (sk.shapes[0].points()[0].y - 12.0).abs() < 1e-6,
            "{:?}",
            sk.shapes[0].points()
        );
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
        assert!(
            (sk.dim_value(&sk.dims[0]).unwrap() - 13.0).abs() < 1e-6,
            "{:?}",
            sk.dim_value(&sk.dims[0])
        );
    }

    #[test]
    fn dimension_to_previous_sketch() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let first = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])),
        );
        let second = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(50.0, 5.0, 10.0, 10.0)])),
        );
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
        assert!(
            (sk.shapes[0].points()[0].x - 60.0).abs() < 1e-9,
            "{:?}",
            sk.shapes[0].points()
        );
        // Расстояние от точки до стороны (внешний отрезок — первый).
        let line_dim = sk.pair_dim(side.unwrap(), near).unwrap();
        assert!((sk.dim_value(&line_dim).unwrap() - 25.0).abs() < 1e-9);
        // Совпадение с внешней точкой: своя фигура встаёт на неё.
        sk.align(
            Pick::Ref(corner.unwrap()),
            Pick::Ref(near),
            Relation::Coincident,
        )
        .unwrap();
        assert!((sk.shapes[0].points()[0] - DVec2::new(40.0, 30.0)).length() < 1e-9);
    }

    #[test]
    fn round_only_chosen_corners() {
        let mut s = Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)]);
        // Два угла из четырёх: остальные остаются острыми.
        assert_eq!(s.round_corner_set(0, &[0, 2], 5.0, false), Ok(2));
        let SketchShape::Path {
            points,
            closed: true,
        } = &s.shapes[0]
        else {
            panic!()
        };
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
        let mut p = path(
            &[(0.0, 0.0, 0.5), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)],
            true,
        );
        p.stretch(DVec2::ZERO, 2.0, 2.0);
        assert_eq!(p.points()[2], DVec2::new(20.0, 20.0));
        let SketchShape::Path { points, .. } = &p else {
            panic!()
        };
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
        let path =
            std::env::var("MS3D_FILE").unwrap_or_else(|_| "samples/КрышкаRP2040.ms3d".into());
        let mut part: TestPart =
            serde_json::from_str::<Part>(&std::fs::read_to_string(path).unwrap())
                .unwrap()
                .into();
        let total = std::time::Instant::now();
        let mut last = total.elapsed();
        loop {
            let (_, pending) = part.rebuild_step(None, 1);
            let now = total.elapsed();
            let i = pending.map_or(part.features.len(), |i| i);
            if now - last > std::time::Duration::from_millis(30) {
                println!(
                    "до элемента {i:>2}: {:>7.0} мс (очередной построен: {})",
                    (now - last).as_secs_f64() * 1000.0,
                    part.features
                        .get(i.saturating_sub(1))
                        .map_or("", |f| f.name.as_str())
                );
            }
            last = now;
            if pending.is_none() {
                if let Some(shape) = part.rebuild(None) {
                    let t_mesh = std::time::Instant::now();
                    let mesh = RenderMesh::from_shape(&shape);
                    println!(
                        "RenderMesh: {:>5.0} мс (граней {}, ребер {}, треуг {})",
                        t_mesh.elapsed().as_secs_f64() * 1000.0,
                        mesh.faces.len(),
                        mesh.edges.len(),
                        mesh.indices.len() / 3
                    );
                }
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
            .map(|_| {
                part.add(
                    "Эскиз",
                    FeatureKind::Sketch(sketch(vec![rect(0.0, 0.0, 1.0, 1.0)])),
                )
            })
            .collect();
        let g = part.add_group(&[ids[1], ids[3]]);
        assert_eq!(
            part.tree_rows(),
            [
                (F(ids[0]), false),
                (G(g), false),
                (F(ids[1]), true),
                (F(ids[3]), true),
                (F(ids[2]), false)
            ]
        );
        part.groups[0].collapsed = true;
        assert_eq!(
            part.tree_rows(),
            [(F(ids[0]), false), (G(g), false), (F(ids[2]), false)]
        );
        // Группы сохраняются в файле; старые файлы без групп читаются.
        let saved: Part = serde_json::from_str(&serde_json::to_string(&part).unwrap()).unwrap();
        assert!(saved.groups[0].collapsed && saved.groups[0].members == [ids[1], ids[3]]);
        assert!(
            serde_json::from_str::<Part>(r#"{"features":[],"next_id":0}"#)
                .unwrap()
                .groups
                .is_empty()
        );
        // Элемент переходит в новую группу; опустевшая и удалённая группы исчезают.
        let g2 = part.add_group(&[ids[3], ids[2]]);
        part.remove(ids[1]);
        assert_eq!(
            part.tree_rows(),
            [
                (F(ids[0]), false),
                (G(g2), false),
                (F(ids[2]), true),
                (F(ids[3]), true)
            ]
        );
        part.remove_group(g2);
        assert!(part.groups.is_empty() && part.features.len() == 3);
    }

    #[test]
    fn append_ms3d_tree_creates_folder_and_remaps_ids() {
        let mut base = Part::default();
        let sk0 = base.add("Эскиз", FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 40.0)])));
        let _b0 = base.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk0,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 10.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );

        let mut ext = Part::default();
        let dp_id = ext.add(
            "Плоскость",
            FeatureKind::Plane(DatumPlane::from_def(PlaneDef::Direct(Plane::TOP.shifted(10.0))).unwrap()),
        );
        let mut sk_ext = Sketch::with_support(Plane::TOP.shifted(10.0), Some(SketchSupport::DatumPlane(dp_id)));
        sk_ext.shapes.push(rect(10.0, 10.0, 15.0, 15.0));
        let sk_ext_id = ext.add("Эскиз", FeatureKind::Sketch(sk_ext));
        let b_ext_id = ext.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_ext_id,
                depth: 8.0,
                flip: false,
                both: false,
                depth2: 8.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        if let Some(FeatureKind::Sketch(s)) = ext.feature_mut(sk_ext_id).map(|f| &mut f.kind) {
            s.region_sel.push((b_ext_id, vec![0]));
        }

        let last_added = base.append_part_tree(ext, Some("Вставка"));
        assert!(last_added.is_some());
        assert_eq!(base.features.len(), 5);
        assert_eq!(base.groups.len(), 1);
        assert_eq!(base.groups[0].name, "Вставка");
        assert_eq!(base.groups[0].members.len(), 3);

        // Проверяем, что ссылки в эскизе переназначены на новые ID и тело перестраивается.
        let mut eng = CadEngine::default();
        let shape = eng.rebuild(&mut base, None);
        assert!(shape.is_some());
        for f in &base.features {
            assert!(f.error.is_none(), "{}: {:?}", f.name, f.error);
        }

        // Проверяем перемещение элемента в папку, вывод из неё и удаление папки вместе с содержимым.
        let folder_id = base.groups[0].id;
        base.move_to_group(_b0, folder_id);
        assert_eq!(base.groups[0].members.len(), 4);
        base.ungroup(&[_b0]);
        assert_eq!(base.groups[0].members.len(), 3);
        base.remove_group_and_features(folder_id);
        assert!(base.groups.is_empty());
        assert_eq!(base.features.len(), 2);
    }

    #[test]
    fn sketch_transforms() {
        // Поворот прямоугольника делает из него контур.
        let mut r = rect(0.0, 0.0, 4.0, 2.0);
        assert!(close(r.center(), 2.0, 1.0));
        r.rotate(DVec2::ZERO, std::f64::consts::FRAC_PI_2);
        let p = r.points();
        assert!(
            close(p[0], 0.0, 0.0)
                && close(p[1], 0.0, 4.0)
                && close(p[2], -2.0, 4.0)
                && close(p[3], -2.0, 0.0),
            "{p:?}"
        );
        // Масштаб.
        let mut c = SketchShape::Circle {
            cx: 2.0,
            cy: 0.0,
            r: 1.0,
        };
        c.scale(DVec2::ZERO, 3.0).unwrap();
        assert_eq!(
            c,
            SketchShape::Circle {
                cx: 6.0,
                cy: 0.0,
                r: 3.0
            }
        );
        assert!(c.scale(DVec2::ZERO, 0.0).is_err());
        // Зеркало: прямоугольник остаётся прямоугольником, у контура дуги меняют направление.
        let mut r = rect(1.0, 2.0, 4.0, 3.0);
        r.mirror(DVec2::ZERO, DVec2::Y);
        assert_eq!(r, rect(-5.0, 2.0, 4.0, 3.0));
        let mut slot = path(
            &[
                (0.0, 0.0, 0.0),
                (20.0, 0.0, 1.0),
                (20.0, 10.0, 0.0),
                (0.0, 10.0, 0.0),
            ],
            true,
        );
        slot.mirror(DVec2::ZERO, DVec2::Y);
        let SketchShape::Path { points, .. } = &slot else {
            panic!()
        };
        assert!(close(points[1].pos(), -20.0, 0.0) && points[1].bulge == -1.0);
        let far = slot
            .outline()
            .iter()
            .map(|p| p.x)
            .fold(f64::INFINITY, f64::min);
        assert!(
            (far + 25.0).abs() < 1e-6,
            "полукруг по-прежнему выпуклый наружу: {far}"
        );
    }

    #[test]
    fn contour_offset() {
        assert_eq!(
            rect(0.0, 0.0, 4.0, 2.0).offset(1.0).unwrap(),
            rect(-1.0, -1.0, 6.0, 4.0)
        );
        assert!(rect(0.0, 0.0, 4.0, 2.0).offset(-1.0).is_err());
        assert_eq!(
            SketchShape::Circle {
                cx: 1.0,
                cy: 1.0,
                r: 2.0
            }
            .offset(-0.5)
            .unwrap(),
            SketchShape::Circle {
                cx: 1.0,
                cy: 1.0,
                r: 1.5
            }
        );
        // «Г»: наружу — независимо от направления обхода.
        let out = l_shape().offset(1.0).unwrap().points();
        assert!(
            close(out[0], -1.0, -1.0) && close(out[1], 31.0, -1.0) && close(out[2], 31.0, 11.0),
            "{out:?}"
        );
        assert!(
            close(out[3], 11.0, 11.0) && close(out[4], 11.0, 26.0) && close(out[5], -1.0, 26.0),
            "{out:?}"
        );
        let mut reversed = l_shape();
        if let SketchShape::Path { points, .. } = &mut reversed {
            points.reverse();
        }
        let out = reversed.offset(1.0).unwrap().points();
        assert!(
            out.iter().any(|p| close(*p, -1.0, -1.0)) && out.iter().any(|p| close(*p, 31.0, 11.0)),
            "{out:?}"
        );
        let inner = l_shape().offset(-2.0).unwrap().points();
        assert!(
            close(inner[0], 2.0, 2.0) && close(inner[3], 8.0, 8.0),
            "{inner:?}"
        );
        assert!(l_shape().offset(-6.0).is_err(), "полка «Г» схлопывается");
        // Паз с полукруглым торцом: дуга стыкуется по касательной и остаётся дугой.
        let slot = path(
            &[
                (0.0, 0.0, 0.0),
                (20.0, 0.0, 1.0),
                (20.0, 10.0, 0.0),
                (0.0, 10.0, 0.0),
            ],
            true,
        );
        let grown = slot.offset(2.0).unwrap();
        let SketchShape::Path { points, .. } = &grown else {
            panic!()
        };
        assert!(
            close(points[1].pos(), 20.0, -2.0)
                && close(points[2].pos(), 20.0, 12.0)
                && points[1].bulge == 1.0
        );
        let reach = grown
            .outline()
            .iter()
            .map(|p| p.x)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((reach - 27.0).abs() < 1e-6, "{reach}");
    }

    #[test]
    fn rounded_and_chamfered_corners() {
        let _kernel = kernel();
        // Скругление одного угла прямоугольника.
        let mut r = rect(0.0, 0.0, 40.0, 30.0);
        assert_eq!(r.round_corners(Some(1), 5.0, false), Ok(1));
        let SketchShape::Path {
            points,
            closed: true,
        } = &r
        else {
            panic!()
        };
        assert_eq!(points.len(), 5);
        assert!(close(points[1].pos(), 35.0, 0.0) && close(points[2].pos(), 40.0, 5.0));
        let (a, b, bulge) = r.segment(1).unwrap();
        assert!(
            (arc_radius(a, b, bulge) - 5.0).abs() < 1e-9
                && close(arc_center(a, b, bulge), 35.0, 5.0)
        );
        // Все углы; тело из такого контура строится, по вертикали — 4 цилиндрические грани.
        let mut all = rect(0.0, 0.0, 40.0, 30.0);
        assert_eq!(all.round_corners(None, 5.0, false), Ok(4));
        let (part, body) = extruded(all, 10.0);
        assert!(
            part.features[1].error.is_none(),
            "{:?}",
            part.features[1].error
        );
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!(
            (
                mesh.faces.len(),
                mesh.faces.iter().filter(|f| !f.planar).count()
            ),
            (10, 4)
        );
        assert!(mesh.pick(DVec3::new(0.5, 0.5, 50.0), -DVec3::Z).is_none());
        // Внутренний угол «Г» скругляется в другую сторону; фаска — отрезком.
        let mut l = l_shape();
        l.round_corners(Some(3), 2.0, false).unwrap();
        let (a, b, bulge) = l.segment(3).unwrap();
        assert!(
            bulge < 0.0 && close(arc_center(a, b, bulge), 12.0, 12.0),
            "{a:?} {b:?} {bulge}"
        );
        let mut c = rect(0.0, 0.0, 10.0, 10.0);
        c.round_corners(Some(0), 2.0, true).unwrap();
        let p = c.points();
        assert!(
            close(p[0], 0.0, 2.0) && close(p[1], 2.0, 0.0) && c.segment(0).unwrap().2 == 0.0,
            "{p:?}"
        );
        // Не помещается / не угол.
        assert!(rect(0.0, 0.0, 4.0, 4.0)
            .round_corners(Some(0), 5.0, false)
            .is_err());
        // В эскизе скругление убирает размеры этой фигуры (номера её точек сдвинулись), чужие остаются.
        let mut s = sketch(vec![
            rect(0.0, 0.0, 10.0, 10.0),
            SketchShape::Circle {
                cx: 0.0,
                cy: 0.0,
                r: 1.0,
            },
        ]);
        s.store_dim(s.element_dim(DimRef::Segment(0, 0)).unwrap());
        s.store_dim(Dim::Size(DimRef::Circle(1)));
        assert_eq!(s.round_corners(0, None, 1.0, true), Ok(4));
        assert_eq!(s.dims, [Dim::Size(DimRef::Circle(1))]);
        // Место размера хранится вместе с эскизом и забывается вместе с размером.
        s.set_dim_place(Dim::Size(DimRef::Circle(1)), DVec2::new(3.0, 4.0));
        s.set_dim_place(Dim::Size(DimRef::Circle(0)), DVec2::ONE);
        s.prune_dim_places();
        let saved: Sketch = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(
            saved.dim_place(&Dim::Size(DimRef::Circle(1))),
            Some(DVec2::new(3.0, 4.0))
        );
        assert!(SketchShape::Circle {
            cx: 0.0,
            cy: 0.0,
            r: 1.0
        }
        .round_corners(None, 1.0, false)
        .is_err());
    }

    #[test]
    fn sketch_patterns() {
        let mut s = sketch(vec![SketchShape::Circle {
            cx: 10.0,
            cy: 0.0,
            r: 1.0,
        }]);
        assert_eq!(s.pattern_grid(0, 3, 2, DVec2::new(5.0, 4.0)), Ok(5));
        assert_eq!(s.shapes.len(), 6);
        assert_eq!(
            s.shapes[5],
            SketchShape::Circle {
                cx: 20.0,
                cy: 4.0,
                r: 1.0
            }
        );
        assert!(s.pattern_grid(0, 1, 1, DVec2::ONE).is_err());
        let mut s = sketch(vec![SketchShape::Circle {
            cx: 10.0,
            cy: 0.0,
            r: 1.0,
        }]);
        assert_eq!(s.pattern_circle(0, 4, DVec2::ZERO, 360.0), Ok(3));
        assert!(
            close(s.shapes[1].points()[0], 0.0, 10.0) && close(s.shapes[3].points()[0], 0.0, -10.0)
        );
        // Неполный круг: первая и последняя — на краях сектора.
        let mut s = sketch(vec![rect(10.0, -1.0, 2.0, 2.0)]);
        s.pattern_circle(0, 3, DVec2::ZERO, 180.0).unwrap();
        assert!(
            close(s.shapes[2].center(), -11.0, 0.0),
            "{:?}",
            s.shapes[2].center()
        );
    }

    #[test]
    fn faces_know_their_edges() {
        let _kernel = kernel();
        let (_, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert!(mesh.faces.iter().all(|f| f.edges.len() == 4));
        // У цилиндра шов боковой грани ребром не считается.
        let (_, body) = extruded(
            SketchShape::Circle {
                cx: 0.0,
                cy: 0.0,
                r: 5.0,
            },
            10.0,
        );
        let mesh = RenderMesh::from_shape(&body.unwrap());
        let side = mesh.faces.iter().find(|f| !f.planar).unwrap();
        assert_eq!(side.edges.len(), 2);
        assert!(side
            .edges
            .iter()
            .all(|e| mesh.edges.iter().any(|m| (m.mid - *e).length() < 1e-6)));
    }

    #[test]
    fn stored_dimensions() {
        let mut s = sketch(vec![
            rect(0.0, 0.0, 4.0, 3.0),
            l_shape(),
            SketchShape::Circle {
                cx: 50.0,
                cy: 40.0,
                r: 2.0,
            },
        ]);
        // Отрезок — это расстояние между его концами; дуга и окружность — радиус и диаметр.
        let bottom = s.element_dim(DimRef::Segment(1, 0)).unwrap();
        assert_eq!(
            bottom,
            Dim::Distance(DimRef::Point(1, 0), DimRef::Point(1, 1), DimMode::Aligned)
        );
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

        assert_eq!(
            (
                s.store_dim(width),
                s.store_dim(bottom),
                s.store_dim(diameter),
                s.store_dim(bottom)
            ),
            (0, 1, 2, 1)
        );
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
            [
                width,
                Dim::Size(DimRef::Circle(1)),
                Dim::Distance(DimRef::Origin, DimRef::Point(1, 0), DimMode::Horizontal)
            ]
        );
        assert_eq!(s.dim_value(&s.dims[1]), Some(4.0));
    }

    #[test]
    fn picking_dimension_references() {
        let s = sketch(vec![
            l_shape(),
            SketchShape::Circle {
                cx: 50.0,
                cy: 40.0,
                r: 2.0,
            },
        ]);
        assert_eq!(
            s.pick_ref(DVec2::new(30.2, 0.1), 0.5),
            Some(DimRef::Point(0, 1))
        );
        assert_eq!(
            s.pick_ref(DVec2::new(15.0, 0.2), 0.5),
            Some(DimRef::Segment(0, 0))
        );
        assert_eq!(
            s.pick_ref(DVec2::new(-0.2, 12.0), 0.5),
            Some(DimRef::Segment(0, 5))
        );
        assert_eq!(
            s.pick_ref(DVec2::new(52.1, 40.0), 0.5),
            Some(DimRef::Circle(1))
        );
        assert_eq!(
            s.pick_ref(DVec2::new(50.0, 40.1), 0.5),
            Some(DimRef::Point(1, 0))
        );
        assert_eq!(s.pick_ref(DVec2::new(20.0, 20.0), 0.5), None);
        let free = sketch(vec![]);
        assert_eq!(
            free.pick_ref(DVec2::new(0.1, 0.1), 0.5),
            Some(DimRef::Origin)
        );
    }

    #[test]
    fn bad_contours_are_errors() {
        let _kernel = kernel();
        let open = path(
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)],
            false,
        );
        let (part, body) = extruded(open, 5.0);
        assert!(body.is_none() && part.features[1].error.is_some());

        let bow_tie = path(
            &[
                (0.0, 0.0, 0.0),
                (10.0, 10.0, 0.0),
                (10.0, 0.0, 0.0),
                (0.0, 10.0, 0.0),
            ],
            true,
        );
        let (part, body) = extruded(bow_tie, 5.0);
        assert!(body.is_none());
        assert!(part.features[1]
            .error
            .as_deref()
            .unwrap()
            .contains("пересекает"));
    }

    #[test]
    fn fillet_and_chamfer() {
        let _kernel = kernel();
        let (mut part, body) = extruded(rect(0.0, 0.0, 40.0, 30.0), 10.0);
        let mesh = RenderMesh::from_shape(&body.unwrap());
        assert_eq!(mesh.edges.len(), 12);
        let vertical: Vec<DVec3> = mesh
            .edges
            .iter()
            .filter(|e| (e.mid.z - 5.0).abs() < 1e-6)
            .map(|e| e.mid)
            .collect();
        assert_eq!(vertical.len(), 4);

        let fillet = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges: vertical.clone(),
                radius: 5.0,
            },
        );
        let body = part.rebuild(None).unwrap();
        assert!(
            part.feature(fillet).unwrap().error.is_none(),
            "{:?}",
            part.feature(fillet).unwrap().error
        );
        let mesh = RenderMesh::from_shape(&body);
        assert_eq!(mesh.faces.len(), 10, "6 граней + 4 скругления");
        assert!(
            mesh.pick(DVec3::new(0.5, 0.5, 50.0), -DVec3::Z).is_none(),
            "угол срезан скруглением"
        );

        // Фаска на верхнем ребре (после скругления оно стало короче, но середина та же).
        // Верхний контур теперь гладкий, поэтому ядро ведёт фаску по всей касательной цепочке:
        // 4 прямых участка + 4 дуги = 8 новых граней.
        let top_edge = mesh
            .edges
            .iter()
            .find(|e| (e.mid - DVec3::new(20.0, 0.0, 10.0)).length() < 1e-6)
            .expect("верхнее переднее ребро")
            .mid;
        let chamfer = part.add(
            "Фаска",
            FeatureKind::Chamfer {
                edges: vec![top_edge],
                distance: 2.0,
            },
        );
        let body = part.rebuild(None).unwrap();
        assert!(
            part.feature(chamfer).unwrap().error.is_none(),
            "{:?}",
            part.feature(chamfer).unwrap().error
        );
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
        let failed: Vec<u64> = part
            .features
            .iter()
            .filter(|f| f.error.is_some())
            .map(|f| f.id)
            .collect();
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
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: base,
                depth: 30.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let plane = Plane {
            origin: DVec3::new(17.0, -30.0, 18.0),
            ..Plane::FRONT
        };
        let groove = path(
            &[
                (-9.0, -18.0, -0.5489458918550271),
                (-9.0, -7.0, -0.44906606431025514),
                (9.0, -7.0, -0.5781474402824104),
                (9.0, -18.0, 0.0),
            ],
            true,
        );
        let cut = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(plane, vec![groove])),
        );
        part.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: cut,
                depth: 10.0,
                through_all: true,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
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
        let fillet = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges: arcs,
                radius: 2.0,
            },
        );
        let body = part.rebuild(None).unwrap();
        assert!(
            part.feature(fillet).unwrap().error.is_none(),
            "{:?}",
            part.feature(fillet).unwrap().error
        );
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
        let fillet = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges: vec![middle],
                radius: 2.0,
            },
        );
        let body = part.rebuild(None).unwrap();
        println!("torn fillet attempt: {:?}", started.elapsed());
        assert!(part
            .feature(fillet)
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("разрывами"));
        assert_eq!(
            RenderMesh::from_shape(&body).faces.len(),
            10,
            "тело осталось без скругления"
        );
        // С меньшим радиусом то же ребро скругляется.
        let small = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges: vec![middle],
                radius: 0.5,
            },
        );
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
        let fillet = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges,
                radius: 500.0,
            },
        );
        let body = part.rebuild(None);
        assert!(part.feature(fillet).unwrap().error.is_some());
        assert!(body.is_some(), "тело до скругления сохраняется");

        // Ребро, которого нет в теле.
        let ghost = part.add(
            "Фаска",
            FeatureKind::Chamfer {
                edges: vec![DVec3::new(999.0, 0.0, 0.0)],
                distance: 1.0,
            },
        );
        part.rebuild(None);
        assert!(part
            .feature(ghost)
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("не найдено"));
    }

    #[test]
    fn sketch_on_face_follows_boss_depth() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let sk1 = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 30.0)])),
        );
        let boss1 = part.add(
            "Бобышка-Вытянуть",
            FeatureKind::Boss {
                sketch: sk1,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body1 = part.rebuild(None).unwrap();
        let top_face = RenderMesh::from_shape(&body1)
            .faces
            .into_iter()
            .find(|f| f.planar && f.normal.z > 0.99)
            .unwrap();
        let mut sk2_data = Sketch::with_support(
            Plane::from_normal(top_face.origin, top_face.normal),
            Some(SketchSupport::Face {
                point: top_face.origin,
                normal: top_face.normal,
            }),
        );
        sk2_data.shapes.push(SketchShape::Circle {
            cx: 0.0,
            cy: 0.0,
            r: 5.0,
        });
        let sk2 = part.add("Эскиз", FeatureKind::Sketch(sk2_data));
        part.add(
            "Бобышка-Вытянуть",
            FeatureKind::Boss {
                sketch: sk2,
                depth: 5.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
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
            vec![
                rect(0.0, 0.0, 20.0, 10.0),
                SketchShape::Circle {
                    cx: 30.0,
                    cy: 5.0,
                    r: 2.0,
                },
            ],
        );
        let d = Dim::Size(DimRef::Circle(1));
        s.store_dim(d);
        s.set_dim_place(d, DVec2::new(35.0, 8.0));
        // Привязываем центр окружности к углу прямоугольника по горизонтали.
        s.align(
            Pick::Ref(DimRef::Point(0, 2)),
            Pick::Ref(DimRef::Point(1, 0)),
            Relation::Horizontal,
        )
        .unwrap();
        // Меняем высоту прямоугольника с 10 на 25 — окружность должна подняться на Y = 25,
        // а подпись её диаметра сместиться вслед за центром (35, 28).
        s.set_dim(&Dim::Size(DimRef::Segment(0, 1)), 25.0).unwrap();
        assert!((s.shapes[1].points()[0].y - 25.0).abs() < 1e-6);
        let place = s.dim_place(&d).unwrap();
        assert!(
            (place - DVec2::new(35.0, 28.0)).length() < 1e-6,
            "{place:?}"
        );
    }

    #[test]
    fn bvh_pick_matches_faces() {
        let _kernel = kernel();
        let (mut part, _) = extruded(rect(0.0, 0.0, 40.0, 30.0), 12.0);
        let sk2 = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(
                Plane::from_normal(DVec3::new(0.0, 0.0, 12.0), DVec3::Z),
                vec![SketchShape::Circle {
                    cx: 20.0,
                    cy: 15.0,
                    r: 6.0,
                }],
            )),
        );
        part.add(
            "Вырез-Вытянуть",
            FeatureKind::Cut {
                sketch: sk2,
                depth: 12.0,
                through_all: true,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        assert!(mesh
            .pick_hit(DVec3::new(20.0, 15.0, 50.0), -DVec3::Z)
            .is_none());
        let hit = mesh
            .pick_hit(DVec3::new(5.0, 5.0, 50.0), -DVec3::Z)
            .unwrap();
        assert!((hit.1 - 38.0).abs() < 1e-3, "{hit:?}");
    }

    #[test]
    fn locked_vertices_and_dimension_targets_hold_on_drag() {
        // Отрезок привязан к началу координат и имеет размер 20 мм; попытка утащить обе точки решается с сохранением длины и замка.
        let mut s = Sketch::new(
            Plane::TOP,
            vec![path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false)],
        );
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
        let mut s2 = Sketch::new(
            Plane::TOP,
            vec![path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false)],
        );
        s2.align(
            Pick::Ref(DimRef::Origin),
            Pick::Ref(DimRef::Point(0, 0)),
            Relation::Coincident,
        )
        .unwrap();
        let d2 = Dim::Distance(DimRef::Point(0, 0), DimRef::Point(0, 1), DimMode::Aligned);
        s2.store_dim(d2);
        // Имитация перетаскивания вершины 1 в (30, 40): длина 20 мм и начало в (0, 0) должны сохраниться!
        if let SketchShape::Path { points, .. } = &mut s2.shapes[0] {
            (points[1].x, points[1].y) = (30.0, 40.0);
        }
        s2.solve_relations(&[(0, 1)]);
        let p0 = s2.shapes[0].points()[0];
        let p1 = s2.shapes[0].points()[1];
        assert!(
            p0.length() < 1e-6,
            "вершина в начале координат не оторвалась: {p0:?}"
        );
        assert!(
            ((p1 - p0).length() - 20.0).abs() < 1e-4,
            "размер 20 мм удержан: len={}",
            (p1 - p0).length()
        );

        // Замок на точке 0 удерживает привязанную к ней точку 1 другой фигуры при её таскании.
        let mut s3 = Sketch::new(
            Plane::TOP,
            vec![
                path(&[(10.0, 10.0, 0.0), (30.0, 10.0, 0.0)], false),
                path(&[(10.0, 10.0, 0.0), (10.0, 25.0, 0.0)], false),
            ],
        );
        s3.set_lock(DimRef::Point(0, 0), true);
        s3.align(
            Pick::Ref(DimRef::Point(0, 0)),
            Pick::Ref(DimRef::Point(1, 0)),
            Relation::Coincident,
        )
        .unwrap();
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
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![rect(0.0, 0.0, 20.0, 10.0), rect(10.0, 0.0, 20.0, 10.0)],
            )),
        );
        let boss_id = part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_id,
                depth: 5.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        // Выбираем только общую область пересечения (15, 5) — аналогично выбору на чертеже перед выдавливанием.
        part.sketch_mut(sk_id)
            .unwrap()
            .set_region_anchors(boss_id, vec![DVec2::new(15.0, 5.0)]);
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let (lo, hi) = mesh.bounds.unwrap();
        assert!(
            (lo.x - 10.0).abs() < 1e-3 && (hi.x - 20.0).abs() < 1e-3,
            "вытянута только область пересечения: {lo:?}..{hi:?}"
        );
        assert!((hi.z - 5.0).abs() < 1e-3);

        // Переключение: сбрасываем и выключаем среднюю область, оставляя две крайних [0..10] и [20..30].
        part.sketch_mut(sk_id).unwrap().reset_regions(boss_id);
        assert!(part
            .sketch_mut(sk_id)
            .unwrap()
            .toggle_region_anchor(boss_id, DVec2::new(15.0, 5.0)));
        let body2 = part.rebuild(None).unwrap();
        let mesh2 = RenderMesh::from_shape(&body2);
        assert!(
            mesh2
                .pick_hit(DVec3::new(15.0, 5.0, 50.0), -DVec3::Z)
                .is_none(),
            "в середине должно быть пусто"
        );
        assert!(mesh2
            .pick_hit(DVec3::new(5.0, 5.0, 50.0), -DVec3::Z)
            .is_some());
        assert!(mesh2
            .pick_hit(DVec3::new(25.0, 5.0, 50.0), -DVec3::Z)
            .is_some());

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
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_id,
                depth: 4.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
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
            points: vec![
                PathPoint::new(DVec2::ZERO),
                PathPoint::new(DVec2::new(10.0, 0.0)),
            ],
            closed: false,
        });
        sk.shapes.push(SketchShape::Path {
            points: vec![
                PathPoint::new(DVec2::new(0.0, 15.0)),
                PathPoint::new(DVec2::new(24.0, 15.0)),
            ],
            closed: false,
        });
        let a = DimRef::Segment(0, 0);
        let b = DimRef::Segment(1, 0);
        assert!(sk.all_relations(a, b).contains(&Relation::Equal));
        sk.apply_relation(a, b, Relation::Equal).unwrap();
        let len_a = sk.dim_value(&Dim::Size(a)).unwrap();
        let len_b = sk.dim_value(&Dim::Size(b)).unwrap();
        assert!(
            (len_a - len_b).abs() < 1e-4,
            "ожидались равные длины: {len_a} vs {len_b}"
        );

        // Равенство двух окружностей и сохранение при изменении диаметра одной из них.
        sk.shapes.push(SketchShape::Circle {
            cx: 0.0,
            cy: 0.0,
            r: 10.0,
        });
        sk.shapes.push(SketchShape::Circle {
            cx: 40.0,
            cy: 0.0,
            r: 20.0,
        });
        let c1 = DimRef::Circle(2);
        let c2 = DimRef::Circle(3);
        assert!(sk.all_relations(c1, c2).contains(&Relation::Equal));
        sk.apply_relation(c1, c2, Relation::Equal).unwrap();
        let r1 = match sk.shapes[2] {
            SketchShape::Circle { r, .. } => r,
            _ => unreachable!(),
        };
        let r2 = match sk.shapes[3] {
            SketchShape::Circle { r, .. } => r,
            _ => unreachable!(),
        };
        assert!(
            (r1 - r2).abs() < 1e-4,
            "ожидались равные радиусы: {r1} vs {r2}"
        );
        sk.set_dim(&Dim::Size(c1), 30.0).unwrap();
        let r2_after = match sk.shapes[3] {
            SketchShape::Circle { r, .. } => r,
            _ => unreachable!(),
        };
        assert!(
            (r2_after - 15.0).abs() < 1e-3,
            "вторая окружность должна подстроиться к r=15: {r2_after}"
        );

        // Касательность окружности и отрезка.
        sk.set_lock(DimRef::Circle(2), true);
        assert!(sk.all_relations(a, c1).contains(&Relation::Tangent));
        sk.apply_relation(a, c1, Relation::Tangent).unwrap();
        let seg = sk.shapes[0].segment(0).unwrap();
        let dir = (seg.1 - seg.0).normalize();
        let perp_dist = (DVec2::ZERO - seg.0).perp_dot(dir).abs();
        assert!(
            (perp_dist - 15.0).abs() < 1e-3,
            "ожидалась касательность на расстоянии r=15: {perp_dist}"
        );
    }

    #[test]
    fn driven_and_conflicting_dimensions() {
        let mut sk = Sketch::new(Plane::TOP, vec![]);
        sk.shapes.push(SketchShape::Path {
            points: vec![
                PathPoint::new(DVec2::ZERO),
                PathPoint::new(DVec2::new(10.0, 0.0)),
            ],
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
        let _ = sk.align(
            Pick::Ref(DimRef::Point(0, 0)),
            Pick::Ref(DimRef::Point(0, 1)),
            Relation::Horizontal,
        );
        let _ = sk.align(
            Pick::Ref(DimRef::Point(0, 0)),
            Pick::Ref(DimRef::Point(0, 1)),
            Relation::Vertical,
        );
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
                points: vec![
                    PathPoint::new(DVec2::ZERO),
                    PathPoint::new(DVec2::new(10.0, 0.0)),
                ],
                closed: false,
            }],
        );
        sk2.set_lock(DimRef::Point(0, 0), true);
        let dx_dim = Dim::Distance(DimRef::Origin, DimRef::Point(0, 1), DimMode::Horizontal);
        sk2.store_dim(dx_dim);
        sk2.set_dim(&dx_dim, 10.0).unwrap();
        sk2.align(
            Pick::Ref(DimRef::Point(0, 0)),
            Pick::Ref(DimRef::Point(0, 1)),
            Relation::Vertical,
        )
        .unwrap();
        sk2.solve_relations(&[]);
        let refs2 = sk2.conflict_refs();
        assert!(
            refs2.contains(&DimRef::Origin) && refs2.contains(&DimRef::Point(0, 1)),
            "{refs2:?}"
        );

        // Конфликт размера между двумя концами одного отрезка и вертикальности: красятся обе точки и отрезок.
        let mut sk3 = Sketch::new(
            Plane::TOP,
            vec![SketchShape::Path {
                points: vec![
                    PathPoint::new(DVec2::ZERO),
                    PathPoint::new(DVec2::new(10.0, 0.0)),
                ],
                closed: false,
            }],
        );
        let seg_dx = Dim::Distance(
            DimRef::Point(0, 0),
            DimRef::Point(0, 1),
            DimMode::Horizontal,
        );
        sk3.store_dim(seg_dx);
        sk3.set_dim(&seg_dx, 10.0).unwrap();
        sk3.align(
            Pick::Ref(DimRef::Point(0, 0)),
            Pick::Ref(DimRef::Point(0, 1)),
            Relation::Vertical,
        )
        .unwrap();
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
        first
            .shapes
            .push(path(&[(0.0, 0.0, 0.0), (5.0, 0.0, 0.0)], false));
        let first_id = part.add("Эскиз1", FeatureKind::Sketch(first));

        // Второй закрытый эскиз: отрезок (10, 0)-(30, 0) и окружность (50, 20, r=10).
        let mut second = Sketch::new(Plane::TOP, vec![]);
        second
            .shapes
            .push(path(&[(10.0, 0.0, 0.0), (30.0, 0.0, 0.0)], false));
        second.shapes.push(SketchShape::Circle {
            cx: 50.0,
            cy: 20.0,
            r: 10.0,
        });
        let second_id = part.add("Эскиз2", FeatureKind::Sketch(second));

        part.refresh_ext(first_id);
        let sk = part.part.sketch_mut(first_id).unwrap();

        // Привязка к вершине, линии, середине линии, центру и точке на окружности другого эскиза.
        assert_eq!(
            sk.pick_ref(DVec2::new(10.0, 0.0), 1.0),
            Some(DimRef::Ext(second_id, 0, 0, false))
        );
        assert_eq!(
            sk.pick_point(DVec2::new(20.0, 0.0), 1.0),
            Some(Pick::Ref(DimRef::Ext(second_id, 0, EXT_MID_BASE, false)))
        );
        assert_eq!(
            sk.pick_ref(DVec2::new(14.0, 0.0), 1.0),
            Some(DimRef::Ext(second_id, 0, 0, true))
        );
        assert_eq!(
            sk.pick_ref(DVec2::new(20.0, 0.0), 1.0),
            Some(DimRef::Ext(second_id, 0, 0, true))
        );
        assert_eq!(
            sk.pick_ref(DVec2::new(50.0, 20.0), 1.0),
            Some(DimRef::Ext(second_id, 1, 0, false))
        );
        assert_eq!(
            sk.pick_ref(DVec2::new(60.0, 20.0), 1.0),
            Some(DimRef::Ext(second_id, 1, EXT_QUAD_BASE, false))
        );

        // Живое совмещение точки с точкой на окружности (60, 20) и равенство с линией второго эскиза (длина 20).
        sk.align(
            Pick::Ref(DimRef::Ext(second_id, 1, EXT_QUAD_BASE, false)),
            Pick::Ref(DimRef::Point(0, 1)),
            Relation::Coincident,
        )
        .unwrap();
        assert!((sk.shapes[0].points()[1] - DVec2::new(60.0, 20.0)).length() < 1e-6);

        sk.apply_relation(
            DimRef::Ext(second_id, 0, 0, true),
            DimRef::Segment(0, 0),
            Relation::Equal,
        )
        .unwrap();
        let len = (sk.shapes[0].points()[1] - sk.shapes[0].points()[0]).length();
        assert!(
            (len - 20.0).abs() < 1e-4,
            "длина должна стать равной отрезку другого эскиза (20): {len}"
        );
    }

    #[test]
    fn section_plane_contour_hatch_and_dimension_refs() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        // Куб [0..20, 0..20, 0..20] со сквозным круглым отверстием r=4 в центре (10, 10).
        let base_sk = part.add(
            "Основа",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 20.0)])),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: base_sk,
                depth: 20.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let hole_sk = part.add(
            "Отверстие",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle {
                    cx: 10.0,
                    cy: 10.0,
                    r: 4.0,
                }],
            )),
        );
        part.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: hole_sk,
                depth: 20.0,
                through_all: true,
                flip: true,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);

        // Касание верхней грани z = 20 не считается разрезом сквозь объект.
        let top_plane = Plane::from_normal(DVec3::new(0.0, 0.0, 20.0), DVec3::Z);
        let top_sec = mesh.slice_plane(top_plane.origin, top_plane.x, top_plane.y);
        assert!(
            top_sec.contours.is_empty(),
            "касание грани не должно давать штриховку среза"
        );

        // Плоскость z = 10 проходит сквозь куб с отверстием: два контура (квадрат + отверстие) и штриховка.
        let mid_plane = Plane::from_normal(DVec3::new(0.0, 0.0, 10.0), DVec3::Z);
        let sec = mesh.slice_plane(mid_plane.origin, mid_plane.x, mid_plane.y);
        assert_eq!(
            sec.contours.len(),
            2,
            "ожидались внешний квадрат и внутреннее отверстие: {}",
            sec.contours.len()
        );
        assert!(!sec.hatch_lines.is_empty(), "должна быть штриховка среза");
        // Внутри отверстия (10, 10) радиуса 4 штриховок быть не должно.
        let center = DVec2::new(10.0, 10.0);
        for &(a, b) in &sec.hatch_lines {
            let mid = (a + b) * 0.5;
            assert!(
                (mid - center).length() >= 3.8 || (b - a).length() > 8.0,
                "штрих заехал в отверстие: {a:?}..{b:?}"
            );
        }
        assert!(sec
            .vertices
            .iter()
            .any(|p| (*p - DVec2::ZERO).length() < 0.1));
        assert!(sec
            .midpoints
            .iter()
            .any(|p| (*p - DVec2::new(10.0, 0.0)).length() < 0.1));

        // В новом эскизе на плоскости x = 10 (разрез поперёк куба и сквозного отверстия: две отдельные стенки)
        // углы и стороны контура пересечения доступны как внешние ссылки `BODY`.
        let vert_plane = Plane::from_normal(DVec3::new(10.0, 0.0, 0.0), DVec3::X);
        let vsec = mesh.slice_plane(vert_plane.origin, vert_plane.x, vert_plane.y);
        assert_eq!(
            vsec.contours.len(),
            2,
            "по обе стороны от отверстия должны быть 2 замкнутых контура среза"
        );
        let sec_sk_id = part.add(
            "Эскиз_сечения",
            FeatureKind::Sketch(Sketch::new(vert_plane, vec![])),
        );
        part.refresh_ext(sec_sk_id);
        let sk = part.part.sketch_mut(sec_sk_id).unwrap();
        let corner_in_2d = vert_plane.to_local(DVec3::new(10.0, 6.0, 20.0));
        let side_in_2d = vert_plane.to_local(DVec3::new(10.0, 6.0, 10.0));
        assert!(matches!(
            sk.pick_ref(corner_in_2d, 0.5),
            Some(DimRef::Ext(BODY, _, _, false))
        ));
        assert!(matches!(
            sk.pick_ref(side_in_2d, 0.5),
            Some(DimRef::Ext(BODY, _, _, true))
        ));
    }

    #[test]
    fn revolve_boss_cylinder_ring_and_partial() {
        let _kernel = kernel();
        // 1. Вращение прямоугольника вокруг собственной левой стороны (SketchY) на 360° — сплошной цилиндр.
        let mut part = TestPart::default();
        let sk1 = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::FRONT, vec![rect(0.0, 0.0, 10.0, 20.0)])),
        );
        part.add(
            "Бобышка-Вращать",
            FeatureKind::Revolve {
                sketch: sk1,
                angle: 360.0,
                axis: RevolveAxis::SketchY,
                flip: false,
                cut: false,
                separate: false,
            },
        );
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let (lo, hi) = mesh.bounds.unwrap();
        assert!(
            (lo.x + 10.0).abs() < 0.1 && (hi.x - 10.0).abs() < 0.1,
            "{lo:?}..{hi:?}"
        );
        assert!(
            (lo.y + 10.0).abs() < 0.1 && (hi.y - 10.0).abs() < 0.1,
            "{lo:?}..{hi:?}"
        );
        assert!(
            lo.z.abs() < 0.1 && (hi.z - 20.0).abs() < 0.1,
            "{lo:?}..{hi:?}"
        );
        assert!(mesh
            .pick_hit(DVec3::new(0.0, 0.0, 50.0), -DVec3::Z)
            .is_some());

        // 2. Вращение смещённого прямоугольника вокруг штриховой осевой линии на 180° — полукольцо.
        let mut part2 = TestPart::default();
        let mut s2 = Sketch::new(Plane::FRONT, vec![rect(10.0, 0.0, 10.0, 15.0)]);
        s2.shapes.push(SketchShape::Path {
            points: vec![
                PathPoint {
                    id: 0,
                    x: 0.0,
                    y: 0.0,
                    bulge: 0.0,
                    construction: true,
                    ..Default::default()
                },
                PathPoint {
                    id: 0,
                    x: 0.0,
                    y: 20.0,
                    bulge: 0.0,
                    construction: true,
                    ..Default::default()
                },
            ],
            closed: false,
        });
        assert_eq!(s2.default_revolve_axis(), RevolveAxis::Segment(1, 0));
        let sk2 = part2.add("Эскиз", FeatureKind::Sketch(s2));
        part2.add(
            "Бобышка-Вращать",
            FeatureKind::Revolve {
                sketch: sk2,
                angle: 180.0,
                axis: RevolveAxis::Segment(1, 0),
                flip: false,
                cut: false,
                separate: false,
            },
        );
        let body2 = part2.rebuild(None).unwrap();
        let mesh2 = RenderMesh::from_shape(&body2);
        // В центре (0, 0) отверстие (r_in=10), половина кольца отсутствует с одной из сторон оси Y.
        assert!(mesh2
            .pick_hit(DVec3::new(0.0, 0.0, 50.0), -DVec3::Z)
            .is_none());
        let has_pos_y = mesh2
            .pick_hit(DVec3::new(0.0, 15.0, 50.0), -DVec3::Z)
            .is_some();
        let has_neg_y = mesh2
            .pick_hit(DVec3::new(0.0, -15.0, 50.0), -DVec3::Z)
            .is_some();
        assert!(
            has_pos_y != has_neg_y,
            "ожидалась половина кольца на 180°: +y={has_pos_y}, -y={has_neg_y}"
        );

        // 3. Ось пересекает середину контура — понятная ошибка.
        let mut part3 = TestPart::default();
        let sk3 = part3.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::FRONT, vec![rect(-5.0, 0.0, 10.0, 10.0)])),
        );
        part3.add(
            "Бобышка-Вращать",
            FeatureKind::Revolve {
                sketch: sk3,
                angle: 360.0,
                axis: RevolveAxis::SketchY,
                flip: false,
                cut: false,
                separate: false,
            },
        );
        assert!(part3.rebuild(None).is_none());
        assert!(part3.part.features[1]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("пересекает"));
    }

    #[test]
    fn fillet_reports_max_working_radius() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        // Плита высотой 4 мм: скругление верхней кромки на r=6.0 невозможно, но до ~3.8 мм работает.
        let sk = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 10.0)])),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk,
                depth: 4.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body = part.rebuild(None).unwrap();
        let mesh = RenderMesh::from_shape(&body);
        let top_edge = mesh
            .edges
            .iter()
            .find(|e| (e.mid - DVec3::new(10.0, 0.0, 4.0)).length() < 0.1)
            .unwrap()
            .mid;
        let fillet_id = part.add(
            "Скругление",
            FeatureKind::Fillet {
                edges: vec![top_edge],
                radius: 6.0,
            },
        );
        part.rebuild(None);
        let err = part.part.feature(fillet_id).unwrap().error.clone().unwrap();
        assert!(
            err.contains("до "),
            "ожидалась подсказка макс. радиуса: {err}"
        );
        let max_r: f64 = err
            .split("до ")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            max_r >= 3.0 && max_r <= 4.0,
            "ожидался max_r ~ 3.5..4.0, получено {max_r}"
        );

        if let FeatureKind::Fillet { radius, .. } =
            &mut part.part.feature_mut(fillet_id).unwrap().kind
        {
            *radius = max_r;
        }
        part.rebuild(None);
        assert!(part.part.feature(fillet_id).unwrap().error.is_none());
    }

    #[test]
    fn arc_endpoints_stay_on_lines_when_radius_changed_and_bent() {
        use crate::sketch::{arc_mid, arc_radius, bulge_through};

        // Линия 0: x = 0 (от (0,0) до (0,50)); Линия 1: y = x (от (0,0) до (40,40)).
        // Дуга между (0,25) и (25,25) с хордой 25 и радиусом ~20: затем ставим R=10 (< хорда/2).
        let bulge = bulge_through(
            DVec2::new(0.0, 25.0),
            DVec2::new(25.0, 25.0),
            DVec2::new(12.5, 29.4),
        );
        let mut sk = Sketch::new(
            Plane::TOP,
            vec![
                path(&[(0.0, 0.0, 0.0), (0.0, 50.0, 0.0)], false),
                path(&[(0.0, 0.0, 0.0), (40.0, 40.0, 0.0)], false),
                path(&[(0.0, 25.0, bulge), (25.0, 25.0, 0.0)], false),
            ],
        );
        // Фиксируем обе базовые линии.
        sk.set_lock(DimRef::Segment(0, 0), true);
        sk.set_lock(DimRef::Segment(1, 0), true);
        // Привязка концов дуги к линиям через совпадение точки и отрезка (как при SnapKind::OnLine).
        sk.align(
            Pick::Ref(DimRef::Segment(0, 0)),
            Pick::Ref(DimRef::Point(2, 0)),
            Relation::Coincident,
        )
        .unwrap();
        sk.align(
            Pick::Ref(DimRef::Segment(1, 0)),
            Pick::Ref(DimRef::Point(2, 1)),
            Relation::Coincident,
        )
        .unwrap();

        let dim = Dim::Size(DimRef::Segment(2, 0));
        sk.store_dim(dim);
        sk.set_dim(&dim, 10.0).unwrap();

        let r_after = sk.dim_value(&dim).unwrap();
        assert!(
            (r_after - 10.0).abs() < 0.05,
            "ожидался радиус 10.0, получено {r_after}"
        );
        let p0 = sk.shapes[2].points()[0];
        let p1 = sk.shapes[2].points()[1];
        assert!(
            p0.x.abs() < 0.05,
            "начало дуги должно остаться на линии x=0: {p0:?}"
        );
        assert!(
            (p1.x - p1.y).abs() < 0.05,
            "конец дуги должен остаться на линии y=x: {p1:?}"
        );

        // Имитируем перетаскивание средней точки дуги: концы остаются на линиях, радиус меняется.
        let (_, _, cur_b) = sk.shapes[2].segment(0).unwrap();
        let mid_now = arc_mid(p0, p1, cur_b);
        assert_eq!(sk.nearest_arc(mid_now, 1.0), Some((2, 0)));

        let new_mid = DVec2::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5 + 8.0);
        let new_bulge = bulge_through(p0, p1, new_mid);
        let target_r = arc_radius(p0, p1, new_bulge);
        if let SketchShape::Path { points, .. } = &mut sk.shapes[2] {
            points[0].bulge = new_bulge;
        }
        sk.set_dim_target(dim, target_r);
        sk.solve_relations(&[]);

        let r_bent = sk.dim_value(&dim).unwrap();
        let bp0 = sk.shapes[2].points()[0];
        let bp1 = sk.shapes[2].points()[1];
        assert!(
            (r_bent - target_r).abs() < 0.05,
            "радиус после изгиба: {r_bent} vs {target_r}"
        );
        assert!(
            (r_bent - 10.0).abs() > 0.2,
            "радиус должен измениться после перетаскивания середины: {r_bent}"
        );
        assert!(
            bp0.x.abs() < 0.05,
            "начало дуги после изгиба ушло с линии x=0: {bp0:?}"
        );
        assert!(
            (bp1.x - bp1.y).abs() < 0.05,
            "конец дуги после изгиба ушёл с линии y=x: {bp1:?}"
        );
    }

    #[test]
    fn continuous_line_splits_each_closed_loop_into_separate_shape() {
        // Непрерывная линия от (0,0) делает 1-е отверстие [10..20 x 0..10], затем 2-е [30..40 x 0..10].
        let mut sk = Sketch::new(
            Plane::TOP,
            vec![path(
                &[
                    (0.0, 0.0, 0.0),
                    (10.0, 0.0, 0.0),
                    (20.0, 0.0, 0.0),
                    (20.0, 10.0, 0.0),
                    (10.0, 10.0, 0.0),
                ],
                false,
            )],
        );
        // Ставим замок на точку 2 первого отверстия — ссылка должна переехать вместе с петлёй.
        sk.set_lock(DimRef::Point(0, 2), true);
        let hole1 = sk
            .split_closed_loop(0, 1, 0.0, false)
            .expect("1-е отверстие должно отделиться");
        assert_eq!(hole1, 1);
        assert!(sk.shapes[hole1].is_closed());
        assert_eq!(sk.shapes[hole1].points().len(), 4);
        assert!(sk.is_point_locked(hole1, 1));
        assert!(!sk.shapes[0].is_closed());

        // Продолжаем ту же непрерывную линию ко 2-му отверстию [30..40 x 0..10].
        if let SketchShape::Path { points, .. } = &mut sk.shapes[0] {
            for (x, y) in [(30.0, 0.0), (40.0, 0.0), (40.0, 10.0), (30.0, 10.0)] {
                points.push(PathPoint::new(DVec2::new(x, y)));
            }
        }
        let hole2 = sk
            .split_closed_loop(0, 2, 0.0, false)
            .expect("2-е отверстие должно отделиться");
        assert_eq!(hole2, 2);
        assert!(sk.shapes[hole2].is_closed());
        assert_eq!(sk.shapes[hole2].points().len(), 4);

        // Оба отверстия — независимые фигуры и отдельные замкнутые области.
        let regs = sk.extract_regions();
        assert_eq!(regs.len(), 2);
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(15.0, 5.0))));
        assert!(regs.iter().any(|r| r.contains_point(DVec2::new(35.0, 5.0))));
    }

    #[test]
    fn smooth_vertex_joins_line_arc_and_two_arcs() {
        // 1. Две прямые — гладкое сопряжение не предлагается.
        let two_lines = Sketch::new(
            Plane::TOP,
            vec![path(
                &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (20.0, 10.0, 0.0)],
                false,
            )],
        );
        assert!(two_lines.vertex_smooth_pair(DimRef::Point(0, 1)).is_none());

        // 2. Прямая + дуга: гладкое сопряжение делает касательную в вершине равной направлению прямой.
        let mut sk1 = Sketch::new(
            Plane::TOP,
            vec![path(
                &[(0.0, 0.0, 0.0), (10.0, 0.0, -0.3), (20.0, 10.0, 0.0)],
                false,
            )],
        );
        assert!(sk1.vertex_smooth_pair(DimRef::Point(0, 1)).is_some());
        sk1.smooth_vertex(DimRef::Point(0, 1)).unwrap();
        let (_, _, b_smooth) = sk1.shapes[0].segment(1).unwrap();
        let expected_b = (std::f64::consts::FRAC_PI_8).tan();
        assert!(
            (b_smooth - expected_b).abs() < 1e-4,
            "ожидался bulge={expected_b}, получено {b_smooth}"
        );
        assert!(sk1.conflict_rels.is_empty());

        // После сдвига конца дуги решатель удерживает гладкое сопряжение в вершине 1.
        if let SketchShape::Path { points, .. } = &mut sk1.shapes[0] {
            points[2].y = 20.0;
        }
        sk1.solve_relations(&[(0, 2)]);
        let (_, _, b_moved) = sk1.shapes[0].segment(1).unwrap();
        let chord = DVec2::new(10.0, 20.0).normalize();
        let tan_out = DVec2::from_angle(-2.0 * b_moved.atan()).rotate(chord);
        assert!(
            (tan_out - DVec2::X).length() < 1e-3,
            "касательная должна оставаться (1,0): {tan_out:?}"
        );

        // 3. Две кривые (дуги) в одной вершине — касательные на входе и выходе совпадают.
        let mut sk2 = Sketch::new(
            Plane::TOP,
            vec![path(
                &[(0.0, 0.0, 0.5), (10.0, 5.0, -0.4), (20.0, 0.0, 0.0)],
                false,
            )],
        );
        sk2.smooth_vertex(DimRef::Point(0, 1)).unwrap();
        let (a0, v1, b1) = sk2.shapes[0].segment(0).unwrap();
        let (v2, b0, b2) = sk2.shapes[0].segment(1).unwrap();
        let t_in = DVec2::from_angle(2.0 * b1.atan()).rotate((v1 - a0).normalize());
        let t_out = DVec2::from_angle(-2.0 * b2.atan()).rotate((b0 - v2).normalize());
        assert!(
            (t_in - t_out).length() < 1e-4,
            "касательные двух дуг должны совпадать: {t_in:?} vs {t_out:?}"
        );
        assert!(sk2.conflict_rels.is_empty());
    }

    #[test]
    fn bezier_polyline_handles_and_extrude() {
        let _kernel = kernel();
        let mut shape = SketchShape::Path {
            points: vec![
                PathPoint {
                    id: 0,
                    x: 0.0,
                    y: 0.0,
                    bulge: 0.0,
                    construction: false,
                    in_vec: [-8.0, 0.0],
                    out_vec: [8.0, 0.0],
                    smooth_vec: true,
                },
                PathPoint {
                    id: 0,
                    x: 20.0,
                    y: 4.0,
                    bulge: 0.0,
                    construction: false,
                    in_vec: [0.0, -5.0],
                    out_vec: [4.0, 6.0],
                    smooth_vec: false,
                },
                PathPoint {
                    id: 0,
                    x: 10.0,
                    y: 16.0,
                    bulge: 0.0,
                    construction: false,
                    in_vec: [0.0, 0.0],
                    out_vec: [0.0, 0.0],
                    smooth_vec: false,
                },
            ],
            closed: true,
        };
        assert!(shape.outline().len() > 30);

        // Проверяем трансформацию касательных векторов при повороте и масштабе.
        let mut copy = shape.clone();
        copy.rotate(DVec2::ZERO, std::f64::consts::FRAC_PI_2);
        let _ = copy.scale(DVec2::ZERO, 2.0);
        if let SketchShape::Path { points, .. } = &copy {
            // [8, 0] -> rotate +90° -> [0, 8] -> scale *2 -> [0, 16]
            assert!((DVec2::from(points[0].out_vec) - DVec2::new(0.0, 16.0)).length() < 1e-6);
            assert!(points[0].smooth_vec);
            assert!(!points[1].smooth_vec);
        } else {
            panic!("ожидался Path");
        }

        // Замкнутая область и 3D-выдавливание (через Edge::bezier) работают без ошибок.
        let sk = Sketch::new(Plane::TOP, vec![shape.clone()]);
        assert_eq!(sk.extract_regions().len(), 1);
        let mut part = TestPart::default();
        let sk_id = part.add("Эскиз", FeatureKind::Sketch(sk));
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_id,
                depth: 8.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body = part
            .rebuild(None)
            .expect("деталь с кривой Безье должна перестроиться");
        let mesh = RenderMesh::from_shape(&body);
        assert!(
            !mesh.indices.is_empty() && !mesh.faces.is_empty(),
            "сетка 3D-тела Безье пуста"
        );
        let _ = shape.mirror(DVec2::ZERO, DVec2::Y);
    }

    #[test]
    fn angle_dimensions_degrees_parallel_and_slope() {
        // 1. Одиночный отрезок: переключение длины в угол к горизонту (°) и задание 60° вокруг залоченного начала.
        let mut s1 = sketch(vec![path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)], false)]);
        s1.set_lock(DimRef::Point(0, 0), true);
        let len_dim = s1.element_dim(DimRef::Segment(0, 0)).unwrap();
        let slope_dim = s1
            .toggle_angle_dim(&len_dim)
            .expect("отрезок должен переключаться на угол");
        assert_eq!(slope_dim, Dim::Angle(DimRef::Segment(0, 0), DimRef::Origin));
        assert_eq!(s1.toggle_angle_dim(&slope_dim), Some(len_dim));
        s1.store_dim(slope_dim);
        s1.set_dim(&slope_dim, 60.0).unwrap();

        let p = s1.shapes[0].points();
        assert!(
            close(p[0], 0.0, 0.0),
            "начало должно остаться на месте: {p:?}"
        );
        assert!(
            close(
                p[1],
                10.0 * 60.0_f64.to_radians().cos(),
                10.0 * 60.0_f64.to_radians().sin()
            ),
            "ожидался угол 60°: {p:?}"
        );
        assert!((s1.dim_value(&slope_dim).unwrap() - 60.0).abs() < 1e-6);

        // 2. Два параллельных отрезка: pair_dim даёт расстояние, toggle_angle_dim — угол в градусах.
        let mut s2 = sketch(vec![
            path(&[(0.0, 0.0, 0.0), (20.0, 0.0, 0.0)], false),
            path(&[(0.0, 10.0, 0.0), (20.0, 10.0, 0.0)], false),
        ]);
        let (a, b) = (DimRef::Segment(0, 0), DimRef::Segment(1, 0));
        let dist = s2.pair_dim(a, b).unwrap();
        assert!(matches!(dist, Dim::Distance(..)));
        let ang = s2
            .toggle_angle_dim(&dist)
            .expect("параллельные линии должны переключаться в угол");
        assert_eq!(ang, Dim::Angle(a, b));
        s2.store_dim(ang);
        s2.set_dim(&ang, 30.0).unwrap();
        assert!((s2.dim_value(&ang).unwrap() - 30.0).abs() < 1e-6);
    }

    #[test]
    fn two_sided_boss_and_cut_with_custom_depths() {
        let _kernel = kernel();
        let mut part = TestPart::default();
        let sk1 = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 20.0)])),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk1,
                depth: 12.0,
                flip: false,
                both: true,
                depth2: 5.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body1 = part.rebuild(None).unwrap();
        let mesh1 = RenderMesh::from_shape(&body1);
        let (lo, hi) = mesh1.bounds.unwrap();
        assert!(
            (lo.z + 5.0).abs() < 0.05 && (hi.z - 12.0).abs() < 0.05,
            "ожидалось z ∈ [-5, 12], получено {lo:?}..{hi:?}"
        );
        assert_eq!(
            mesh1.faces.len(),
            6,
            "двусторонняя бобышка должна быть цельной (6 граней)"
        );

        // Двусторонний вырез в центре (10, 10): на 8 мм в -Z (прорезает -5) и на 3 мм в +Z (до z = +3).
        let sk2 = part.add(
            "Вырез-эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(7.0, 7.0, 6.0, 6.0)])),
        );
        part.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: sk2,
                depth: 8.0,
                through_all: false,
                flip: false,
                both: true,
                through_all2: false,
                depth2: 3.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let body2 = part.rebuild(None).unwrap();
        let mesh2 = RenderMesh::from_shape(&body2);
        let (_, t_hole) = mesh2
            .pick_hit(DVec3::new(10.0, 10.0, -20.0), DVec3::Z)
            .unwrap();
        let z_hole = -20.0 + t_hole;
        assert!(
            (z_hole - 3.0).abs() < 0.05,
            "ожидался потолок выреза на z=3.0, получено {z_hole}"
        );
        let (_, t_side) = mesh2
            .pick_hit(DVec3::new(2.0, 2.0, -20.0), DVec3::Z)
            .unwrap();
        let z_side = -20.0 + t_side;
        assert!(
            (z_side + 5.0).abs() < 0.05,
            "ожидался низ бобышки на z=-5.0, получено {z_side}"
        );
    }

    #[test]
    fn glowing_face_and_part_colors_pack_and_persist() {
        let _kernel = kernel();
        let (mut part, shape) = extruded(rect(0.0, 0.0, 10.0, 10.0), 5.0);
        let mesh = RenderMesh::from_shape(&shape.unwrap());
        let top = mesh.faces.iter().position(|f| f.normal.z > 0.9).unwrap();

        // Свечение отдельной грани с цветным стеклом и сохранение при перекраске в чёрный.
        part.set_face_material(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some(Material::ColoredGlass),
        );
        part.set_face_glow(mesh.faces[top].origin, mesh.faces[top].normal, Some(1.75));
        part.set_face_color(
            mesh.faces[top].origin,
            mesh.faces[top].normal,
            Some([16, 18, 22]),
        );
        assert!((part.face_glow(mesh.faces[top].origin) - 1.75).abs() < 1e-6);

        let colors = part.vertex_colors(&mesh, &[]);
        let unpack = |w: f32| -> (i32, f32) {
            let packed = (w + 0.5) as i32;
            (packed % 100, (packed / 100) as f32 / 200.0)
        };
        for (v, c) in mesh.vertices.chunks_exact(7).zip(colors.chunks_exact(4)) {
            let (mat, g) = unpack(c[3]);
            if v[6] as usize == top {
                assert_eq!(mat, 10);
                assert!((g - 1.75).abs() < 1e-3);
            } else {
                assert_eq!(mat, 0);
                assert_eq!(g, 0.0);
            }
        }

        // Сохранение/загрузка и свечение всей детали.
        let saved: Part =
            serde_json::from_str(&serde_json::to_string(&part.part).unwrap()).unwrap();
        assert!((saved.face_glow(mesh.faces[top].origin) - 1.75).abs() < 1e-6);
        part.paint_part_glow(2.5);
        assert!(part.face_colors.iter().all(|c| c.glow.is_none()));
        assert!((part.face_glow(mesh.faces[top].origin) - 2.5).abs() < 1e-6);
    }

    #[test]
    fn exports_obj_glb_iges_brep_step_stl() {
        let _kernel = kernel();
        let (mut part, shape) = extruded(rect(0.0, 0.0, 12.0, 8.0), 6.0);
        let shape = shape.unwrap();
        part.paint_part_color(Some([200, 120, 60]));
        part.paint_part_material(Material::PolishedMetal);

        let dir = std::env::temp_dir();
        for (fmt, magic) in [
            (crate::export::ExportFormat::Obj, "mtllib "),
            (crate::export::ExportFormat::Iges, ""),
            (crate::export::ExportFormat::Brep, "DBRep_DrawableShape"),
            (crate::export::ExportFormat::Step, "ISO-10303-21"),
            (crate::export::ExportFormat::Stl, ""),
        ] {
            let p = dir.join(format!("mysolid_export_test.{}", fmt.ext()));
            crate::export::export_shape(&shape, &part.part, &p, fmt).unwrap();
            let bytes = std::fs::read(&p).unwrap();
            assert!(!bytes.is_empty(), "пустой файл экспорта {:?}", fmt);
            if !magic.is_empty() {
                assert!(
                    String::from_utf8_lossy(&bytes).contains(magic),
                    "нет заголовка {magic} в {:?}",
                    fmt
                );
            }
            let _ = std::fs::remove_file(&p);
        }
        let _ = std::fs::remove_file(dir.join("mysolid_export_test.mtl"));

        let glb_path = dir.join("mysolid_export_test.glb");
        crate::export::export_shape(
            &shape,
            &part.part,
            &glb_path,
            crate::export::ExportFormat::Glb,
        )
        .unwrap();
        let glb = std::fs::read(&glb_path).unwrap();
        assert!(glb.starts_with(b"glTF"), "заголовок glTF отсутствует");
        let _ = std::fs::remove_file(&glb_path);
    }

    #[test]
    fn side_faces_highlight_and_boolean_operations() {
        let _kernel = kernel();

        // 1. Подсветка боковых граней бобышки и выреза.
        let mut p1 = TestPart::default();
        let sk_b = p1.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 20.0)])),
        );
        let boss_id = p1.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_b,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let sk_c = p1.add(
            "Эскиз выреза",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP.shifted(10.0),
                vec![rect(6.0, 6.0, 8.0, 8.0)],
            )),
        );
        let cut_id = p1.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: sk_c,
                depth: 10.0,
                through_all: true,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let shape1 = p1.rebuild(None).unwrap();
        let mesh1 = RenderMesh::from_shape(&shape1);
        let (boss_faces, is_cut_b) = p1.feature_side_faces(boss_id, &mesh1).unwrap();
        let (cut_faces, is_cut_c) = p1.feature_side_faces(cut_id, &mesh1).unwrap();
        assert!(!is_cut_b && is_cut_c);
        assert_eq!(
            boss_faces.len(),
            4,
            "у прямоугольной бобышки 4 боковых грани"
        );
        assert_eq!(
            cut_faces.len(),
            4,
            "у сквозного прямоугольного выреза 4 боковых грани"
        );
        assert!(boss_faces.iter().all(|f| !cut_faces.contains(f)));

        // 2. Булевы операции: пересечение, вычитание, сложение + импортированное тело со смещением.
        let make_two = || {
            let mut p = TestPart::default();
            let s1 = p.add(
                "Эскиз1",
                FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 20.0)])),
            );
            p.add(
                "База",
                FeatureKind::Boss {
                    sketch: s1,
                    depth: 10.0,
                    flip: false,
                    both: false,
                    depth2: 0.0,
                    separate: false,
                    start: ExtrudeStart::SketchPlane,
                },
            );
            let s2 = p.add(
                "Эскиз2",
                FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(10.0, 10.0, 20.0, 20.0)])),
            );
            let b2 = p.add(
                "Инструмент",
                FeatureKind::Boss {
                    sketch: s2,
                    depth: 10.0,
                    flip: false,
                    both: false,
                    depth2: 0.0,
                    separate: true,
                    start: ExtrudeStart::SketchPlane,
                },
            );
            (p, b2)
        };

        // Пересечение [0..20]x[0..20] и [10..30]x[10..30] -> [10..20]x[10..20].
        let (mut p_int, tool_int) = make_two();
        p_int.add(
            "Пересечение",
            FeatureKind::Boolean {
                op: BooleanOp::Intersect,
                target: None,
                tool: tool_int,
                separate: false,
            },
        );
        let mesh_int = RenderMesh::from_shape(&p_int.rebuild(None).unwrap());
        let (lo, hi) = mesh_int.bounds.unwrap();
        assert!(
            (lo.x - 10.0).abs() < 0.05 && (hi.x - 20.0).abs() < 0.05,
            "intersect bounds {lo:?}..{hi:?}"
        );
        assert!(
            (lo.y - 10.0).abs() < 0.05 && (hi.y - 20.0).abs() < 0.05,
            "intersect bounds {lo:?}..{hi:?}"
        );

        // Вычитание [10..30]x[10..30] из [0..20]x[0..20].
        let (mut p_sub, tool_sub) = make_two();
        p_sub.add(
            "Вычитание",
            FeatureKind::Boolean {
                op: BooleanOp::Subtract,
                target: None,
                tool: tool_sub,
                separate: false,
            },
        );
        let mesh_sub = RenderMesh::from_shape(&p_sub.rebuild(None).unwrap());
        assert!(mesh_sub
            .pick_hit(DVec3::new(15.0, 15.0, -5.0), DVec3::Z)
            .is_none());
        assert!(mesh_sub
            .pick_hit(DVec3::new(5.0, 5.0, -5.0), DVec3::Z)
            .is_some());

        // Сложение + импортированная деталь, смещённая по X на +50 мм.
        let (mut p_uni, tool_uni) = make_two();
        p_uni.add(
            "Сложение",
            FeatureKind::Boolean {
                op: BooleanOp::Union,
                target: None,
                tool: tool_uni,
                separate: false,
            },
        );
        let mut sub_part = Part::default();
        let sub_sk = sub_part.add(
            "S",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 10.0, 10.0)])),
        );
        sub_part.add(
            "B",
            FeatureKind::Boss {
                sketch: sub_sk,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        p_uni.add(
            "Импорт",
            FeatureKind::ImportBody {
                part: Box::new(sub_part),
                offset: [50.0, 0.0, 0.0],
                rotate_deg: [0.0; 3],
            },
        );
        let mesh_uni = RenderMesh::from_shape(&p_uni.rebuild(None).unwrap());
        let (lo_u, hi_u) = mesh_uni.bounds.unwrap();
        assert!(
            (lo_u.x - 0.0).abs() < 0.05 && (hi_u.x - 60.0).abs() < 0.05,
            "union+import {lo_u:?}..{hi_u:?}"
        );
        assert!(
            (hi_u.y - 30.0).abs() < 0.05,
            "union+import {lo_u:?}..{hi_u:?}"
        );
    }

    #[test]
    fn helix_on_circle_and_profile_along_other_sketch_axis() {
        let _kernel = kernel();
        let axis_seg = |x1, y1, x2, y2| SketchShape::Path {
            points: vec![
                PathPoint {
                    x: x1,
                    y: y1,
                    construction: true,
                    ..Default::default()
                },
                PathPoint::new(DVec2::new(x2, y2)),
            ],
            closed: false,
        };

        // 1. Спираль на окружности (Эскиз 1) вдоль вертикальной оси, заданной на другом эскизе (Эскиз 2).
        let mut p1 = TestPart::default();
        let sk_circle = p1.add(
            "Окружность",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 15.0,
                }],
            )),
        );
        let sk_axis = p1.add(
            "Эскиз-ось",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![axis_seg(0.0, 0.0, 0.0, 40.0)],
            )),
        );
        let helix_id = p1.add(
            "Спираль",
            FeatureKind::Helix {
                sketch: sk_circle,
                axis: HelixAxis::OtherSketchSegment(sk_axis, 0, 0),
                mode: HelixMode::OnCircle,
                pitch: 10.0,
                turns: 3.0,
                section_diameter: 3.0,
                flip: false,
                left_hand: false,
                cut: false,
                separate: false,
            },
        );
        let shape1 = p1.rebuild(None).unwrap();
        assert!(
            p1.feature(helix_id).unwrap().error.is_none(),
            "{:?}",
            p1.feature(helix_id).unwrap().error
        );
        let mesh1 = RenderMesh::from_shape(&shape1);
        assert_eq!(
            mesh1.torn_edges(),
            0,
            "спираль должна быть полностью замкнутой"
        );
        let (lo, hi) = mesh1.bounds.unwrap();
        assert!(
            (lo.x + 16.5).abs() < 0.25 && (hi.x - 16.5).abs() < 0.25,
            "x bounds {lo:?}..{hi:?}"
        );
        assert!(
            (lo.y + 16.5).abs() < 0.25 && (hi.y - 16.5).abs() < 0.25,
            "y bounds {lo:?}..{hi:?}"
        );
        assert!(
            (lo.z + 1.5).abs() < 0.3 && (hi.z - 31.5).abs() < 0.3,
            "z bounds {lo:?}..{hi:?}"
        );

        // 2. Наклон оси в Эскизе 2 должен автоматически перестроить спираль вдоль наклонной оси.
        if let Some(sk) = p1.sketch_mut(sk_axis) {
            sk.shapes[0] = axis_seg(0.0, 0.0, 20.0, 35.0);
        }
        let shape_tilted = p1.rebuild(None).unwrap();
        let mesh_tilted = RenderMesh::from_shape(&shape_tilted);
        assert_eq!(mesh_tilted.torn_edges(), 0);
        let (_, hi_t) = mesh_tilted.bounds.unwrap();
        assert!(
            hi_t.x > 25.0,
            "при наклоне оси спираль должна уйти в +X: {hi_t:?}"
        );

        // 3. Режим Profile + вырез (винтовая канавка на цилиндре) с осью на другом эскизе.
        let mut p2 = TestPart::default();
        let sk_cyl = p2.add(
            "Цилиндр",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 20.0,
                }],
            )),
        );
        p2.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_cyl,
                depth: 26.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let sk_prof = p2.add(
            "Сечение витка",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![SketchShape::Circle {
                    cx: 20.0,
                    cy: 4.0,
                    r: 2.0,
                }],
            )),
        );
        let sk_ax2 = p2.add(
            "Ось выреза",
            FeatureKind::Sketch(Sketch::new(
                Plane::RIGHT,
                vec![axis_seg(0.0, 0.0, 0.0, 26.0)],
            )),
        );
        let thread_id = p2.add(
            "Резьба",
            FeatureKind::Helix {
                sketch: sk_prof,
                axis: HelixAxis::OtherSketchSegment(sk_ax2, 0, 0),
                mode: HelixMode::Profile,
                pitch: 8.0,
                turns: 2.0,
                section_diameter: 3.0,
                flip: false,
                left_hand: false,
                cut: true,
                separate: false,
            },
        );
        let shape2 = p2.rebuild(None).unwrap();
        assert!(
            p2.feature(thread_id).unwrap().error.is_none(),
            "{:?}",
            p2.feature(thread_id).unwrap().error
        );
        let mesh2 = RenderMesh::from_shape(&shape2);
        assert_eq!(
            mesh2.torn_edges(),
            0,
            "резьба (спиральный вырез) должна быть замкнутой"
        );
    }

    #[test]
    fn sweep_profile_along_other_sketch_path() {
        let _kernel = kernel();

        // 1. Круглый профиль на плоскости FRONT вдоль S-образной кривой Безье на плоскости TOP.
        let mut p1 = TestPart::default();
        let sk_prof = p1.add(
            "Профиль",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![SketchShape::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    r: 4.0,
                }],
            )),
        );
        let bezier_path = |end_x: f64, end_y: f64| SketchShape::Path {
            points: vec![
                PathPoint {
                    x: 0.0,
                    y: 0.0,
                    out_vec: [0.0, 12.0],
                    ..Default::default()
                },
                PathPoint {
                    x: end_x,
                    y: end_y,
                    in_vec: [-end_x * 0.4, 0.0],
                    ..Default::default()
                },
            ],
            closed: false,
        };
        let sk_path = p1.add(
            "Траектория",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![bezier_path(30.0, 20.0)])),
        );
        let sw_id = p1.add(
            "По траектории",
            FeatureKind::Sweep {
                sketch: sk_prof,
                path_sketch: sk_path,
                path_shape: 0,
                frenet: false,
                cut: false,
                separate: false,
            },
        );
        let sh1 = p1.rebuild(None).unwrap();
        assert!(
            p1.feature(sw_id).unwrap().error.is_none(),
            "{:?}",
            p1.feature(sw_id).unwrap().error
        );
        let mesh1 = RenderMesh::from_shape(&sh1);
        assert_eq!(
            mesh1.torn_edges(),
            0,
            "тело по траектории Безье должно быть замкнутым"
        );
        let (lo, hi) = mesh1.bounds.unwrap();
        assert!(
            lo.z < -3.5 && hi.z > 3.5 && hi.x > 29.5 && hi.y > 19.5,
            "sweep bounds {lo:?}..{hi:?}"
        );

        // Изменение конечной точки траектории на другом эскизе должно перестроить протяжку.
        if let Some(sk) = p1.sketch_mut(sk_path) {
            sk.shapes[0] = bezier_path(45.0, 25.0);
        }
        let mesh1_moved = RenderMesh::from_shape(&p1.rebuild(None).unwrap());
        assert_eq!(mesh1_moved.torn_edges(), 0);
        assert!(mesh1_moved.bounds.unwrap().1.x > 44.5);

        // 2. Полый прямоугольный профиль (с отверстием) вдоль дуги окружности на другом эскизе.
        let mut p2 = TestPart::default();
        let sk_prof2 = p2.add(
            "Профиль с отверстием",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![rect(-5.0, -5.0, 10.0, 10.0), rect(-2.5, -2.5, 5.0, 5.0)],
            )),
        );
        let arc_path = SketchShape::Path {
            points: vec![
                PathPoint {
                    x: 0.0,
                    y: 0.0,
                    bulge: -(std::f64::consts::FRAC_PI_8).tan(),
                    ..Default::default()
                },
                PathPoint::new(DVec2::new(30.0, 30.0)),
            ],
            closed: false,
        };
        let sk_path2 = p2.add(
            "Путь-дуга",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![arc_path])),
        );
        let sw2 = p2.add(
            "Труба",
            FeatureKind::Sweep {
                sketch: sk_prof2,
                path_sketch: sk_path2,
                path_shape: 0,
                frenet: false,
                cut: false,
                separate: false,
            },
        );
        let sh2 = p2.rebuild(None).unwrap();
        assert!(
            p2.feature(sw2).unwrap().error.is_none(),
            "{:?}",
            p2.feature(sw2).unwrap().error
        );
        let mesh2 = RenderMesh::from_shape(&sh2);
        assert_eq!(
            mesh2.torn_edges(),
            0,
            "полая труба по дуге должна быть замкнутой"
        );
        // В центре входа (0, 0, 0) отверстие открыто (луч уходит вглубь трубы до поворота > 8 мм),
        // а через стенку (4, 0, 0) попадает прямо в передний торец на t = 5.0 мм.
        let (_, t_hole) = mesh2
            .pick_hit(DVec3::new(0.0, -5.0, 0.0), DVec3::Y)
            .unwrap();
        assert!(
            t_hole > 8.0,
            "ожидался открытый просвет на входе трубы, t_hole = {t_hole}"
        );
        let (_, t_wall) = mesh2
            .pick_hit(DVec3::new(4.0, -5.0, 0.0), DVec3::Y)
            .unwrap();
        assert!(
            (t_wall - 5.0).abs() < 0.2,
            "ожидался торец стенки в y=0 (t=5), t_wall = {t_wall}"
        );
    }

    #[test]
    fn revolve_other_sketch_axis_and_intersecting_nested_contours() {
        let _kernel = kernel();
        let axis_seg = |x1, y1, x2, y2| SketchShape::Path {
            points: vec![
                PathPoint {
                    x: x1,
                    y: y1,
                    construction: true,
                    ..Default::default()
                },
                PathPoint::new(DVec2::new(x2, y2)),
            ],
            closed: false,
        };

        // 1. Пересекающиеся и вложенный контуры на Plane::FRONT + ось вращения на Plane::RIGHT (другой эскиз).
        let mut p1 = TestPart::default();
        let sk_prof = p1.add(
            "Профили",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![
                    rect(10.0, 0.0, 20.0, 20.0),  // [10..30, 0..20]
                    rect(20.0, 10.0, 20.0, 20.0), // [20..40, 10..30] (пересекает первый!)
                    rect(12.0, 2.0, 6.0, 6.0),    // вложенный в первый контур [12..18, 2..8]
                ],
            )),
        );
        let sk_axis = p1.add(
            "Ось на другом эскизе",
            FeatureKind::Sketch(Sketch::new(
                Plane::RIGHT,
                vec![axis_seg(0.0, 0.0, 0.0, 35.0)],
            )),
        );
        let rev_id = p1.add(
            "Вращение",
            FeatureKind::Revolve {
                sketch: sk_prof,
                angle: 360.0,
                axis: RevolveAxis::OtherSketchSegment(sk_axis, 0, 0),
                flip: false,
                cut: false,
                separate: false,
            },
        );
        let sh1 = p1.rebuild(None).unwrap();
        assert!(
            p1.feature(rev_id).unwrap().error.is_none(),
            "{:?}",
            p1.feature(rev_id).unwrap().error
        );
        let mesh1 = RenderMesh::from_shape(&sh1);
        assert_eq!(
            mesh1.torn_edges(),
            0,
            "вращение пересекающихся и вложенных контуров должно быть замкнутым"
        );
        let (lo, hi) = mesh1.bounds.unwrap();
        assert!(
            (lo.x + 40.0).abs() < 0.2 && (hi.x - 40.0).abs() < 0.2,
            "bounds {lo:?}..{hi:?}"
        );
        assert!(
            (lo.z - 0.0).abs() < 0.1 && (hi.z - 30.0).abs() < 0.1,
            "bounds {lo:?}..{hi:?}"
        );
        // Вложенное отверстие [12..18, 2..8] образует внутреннюю кольцевую полость:
        // луч изнутри полости (15, 0, 5) вверх (+Z) бьёт в потолок полости на z = 8 (t = 3.0).
        let (_, t_cavity) = mesh1
            .pick_hit(DVec3::new(15.0, 0.0, 5.0), DVec3::Z)
            .unwrap();
        assert!(
            (t_cavity - 3.0).abs() < 0.1,
            "ожидался потолок полости на z=8 (t=3), t={t_cavity}"
        );
        assert!(mesh1
            .pick_hit(DVec3::new(25.0, -50.0, 15.0), DVec3::Y)
            .is_some());

        // Заполняем ВСЕ элементарные области (включая вложенную) — полость внутри исчезает, потолок на z = 20 (t = 15).
        p1.sketch_mut(sk_prof)
            .unwrap()
            .set_all_regions(rev_id, true);
        let mesh_all = RenderMesh::from_shape(&p1.rebuild(None).unwrap());
        assert_eq!(mesh_all.torn_edges(), 0);
        let (_, t_solid) = mesh_all
            .pick_hit(DVec3::new(15.0, 0.0, 5.0), DVec3::Z)
            .unwrap();
        assert!(
            (t_solid - 15.0).abs() < 0.1,
            "при заполнении всех областей потолок на z=20 (t=15), t={t_solid}"
        );

        // Выбираем только область пересечения двух прямоугольников [20..30, 10..20] —
        // вращаться должен только тор с сечением R∈[20..30], z∈[10..20].
        p1.sketch_mut(sk_prof)
            .unwrap()
            .set_region_anchors(rev_id, vec![DVec2::new(25.0, 15.0)]);
        let mesh_only = RenderMesh::from_shape(&p1.rebuild(None).unwrap());
        assert_eq!(mesh_only.torn_edges(), 0);
        let (lo_o, hi_o) = mesh_only.bounds.unwrap();
        assert!(
            (lo_o.x + 30.0).abs() < 0.2 && (hi_o.x - 30.0).abs() < 0.2,
            "only intersection {lo_o:?}..{hi_o:?}"
        );
        assert!(
            (lo_o.z - 10.0).abs() < 0.2 && (hi_o.z - 20.0).abs() < 0.2,
            "only intersection {lo_o:?}..{hi_o:?}"
        );

        // 2. Трёхуровневая вложенность: внешнее кольцо (depth 0) + зазор (depth 1) + внутреннее кольцо-остров (depth 2).
        let mut p2 = TestPart::default();
        let sk_nest = p2.add(
            "Вложенные",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![
                    rect(10.0, 0.0, 30.0, 30.0),  // [10..40, 0..30]
                    rect(15.0, 5.0, 20.0, 20.0),  // [15..35, 5..25]
                    rect(20.0, 10.0, 10.0, 10.0), // [20..30, 10..20]
                ],
            )),
        );
        p2.add(
            "Вращение",
            FeatureKind::Revolve {
                sketch: sk_nest,
                angle: 360.0,
                axis: RevolveAxis::SketchY,
                flip: false,
                cut: false,
                separate: false,
            },
        );
        let mesh2 = RenderMesh::from_shape(&p2.rebuild(None).unwrap());
        assert_eq!(mesh2.torn_edges(), 0);
        // R=12,z=15 (внешнее тело, depth 0) и R=25,z=15 (остров, depth 2) сплошные;
        // между ними на R=17,z=15 кольцевой зазор (depth 1): луч из (17, 0, 15) вверх упирается в потолок зазора на z=25 (t=10).
        let (_, t_gap) = mesh2
            .pick_hit(DVec3::new(17.0, 0.0, 15.0), DVec3::Z)
            .unwrap();
        assert!(
            (t_gap - 10.0).abs() < 0.1,
            "ожидался потолок кольцевого зазора на z=25 (t=10), t={t_gap}"
        );
        let (_, t_island) = mesh2
            .pick_hit(DVec3::new(25.0, 0.0, 15.0), DVec3::Z)
            .unwrap();
        assert!(
            (t_island - 5.0).abs() < 0.1,
            "ожидался верх острова на z=20 (t=5), t={t_island}"
        );
    }

    #[test]
    fn thin_cut_revolve_cut_patterns_and_mirror_work() {
        let mut p = TestPart::default();
        let sk_base = p.add(
            "Эскиз базы",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 40.0, 20.0)])),
        );
        p.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk_base,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 10.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        // Вырез отверстием + линейный массив вдоль X (3 шт, шаг 10 мм).
        let sk_hole = p.add(
            "Эскиз отв",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle { cx: 10.0, cy: 10.0, r: 2.0 }],
            )),
        );
        let hole_cut = p.add(
            "Вырез",
            FeatureKind::Cut {
                sketch: sk_hole,
                depth: 10.0,
                through_all: true,
                flip: true,
                both: true,
                through_all2: true,
                depth2: 10.0,
                start: ExtrudeStart::SketchPlane,
            },
        );
        p.add(
            "Лин массив",
            FeatureKind::LinearPattern {
                source: Some(hole_cut),
                dir1: DVec3::X,
                count1: 3,
                spacing1: 10.0,
                dir2: DVec3::Y,
                count2: 1,
                spacing2: 10.0,
            },
        );
        let sh_pat = p.rebuild(None).unwrap();
        let m_pat = RenderMesh::from_shape(&sh_pat);
        assert!(m_pat.pick_hit(DVec3::new(10.0, 10.0, 20.0), -DVec3::Z).is_none());
        assert!(m_pat.pick_hit(DVec3::new(20.0, 10.0, 20.0), -DVec3::Z).is_none());
        assert!(m_pat.pick_hit(DVec3::new(30.0, 10.0, 20.0), -DVec3::Z).is_none());

        // Зеркальное отражение тела относительно плоскости X=0 -> ширина X станет [-40..+40].
        p.add(
            "Зеркало",
            FeatureKind::Mirror {
                source: None,
                plane_id: None,
                plane_origin: DVec3::ZERO,
                plane_normal: DVec3::X,
                merge: true,
            },
        );
        let m_mir = RenderMesh::from_shape(&p.rebuild(None).unwrap());
        let (lo, hi) = m_mir.bounds.unwrap();
        assert!((lo.x + 40.0).abs() < 0.2 && (hi.x - 40.0).abs() < 0.2, "{lo:?}..{hi:?}");
        assert!(m_mir.pick_hit(DVec3::new(-20.0, 10.0, 20.0), -DVec3::Z).is_none());

        // Круговой массив (4 выступа по 360° вокруг Z) на отдельной детали + вырез-вращать + тонкостенный вырез.
        let mut p2 = TestPart::default();
        let sk_cyl = p2.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle { cx: 0.0, cy: 0.0, r: 15.0 }],
            )),
        );
        p2.add(
            "Диск",
            FeatureKind::Boss {
                sketch: sk_cyl,
                depth: 8.0,
                flip: false,
                both: false,
                depth2: 8.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let sk_rev = p2.add(
            "Канавка",
            FeatureKind::Sketch(Sketch::new(Plane::FRONT, vec![rect(12.0, 2.0, 4.0, 4.0)])),
        );
        p2.add(
            "Вырез-вращать",
            FeatureKind::Revolve {
                sketch: sk_rev,
                angle: 360.0,
                axis: RevolveAxis::SketchY,
                flip: false,
                cut: true,
                separate: false,
            },
        );
        let sk_thin = p2.add(
            "Паз",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Circle { cx: 0.0, cy: 0.0, r: 6.0 }],
            )),
        );
        p2.add(
            "Тонкий вырез",
            FeatureKind::ThinBoss {
                sketch: sk_thin,
                depth: 8.0,
                wall: 1.5,
                flip: false,
                both: true,
                depth2: 8.0,
                cut: true,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let sk_lug = p2.add(
            "Ушко",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(14.0, -2.0, 4.0, 4.0)])),
        );
        let lug = p2.add(
            "Выступ",
            FeatureKind::Boss {
                sketch: sk_lug,
                depth: 4.0,
                flip: false,
                both: false,
                depth2: 4.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        p2.add(
            "Круг массив",
            FeatureKind::CircularPattern {
                source: Some(lug),
                axis_origin: DVec3::ZERO,
                axis_dir: DVec3::Z,
                count: 4,
                angle: 360.0,
                equal_spacing: true,
            },
        );
        let m2 = RenderMesh::from_shape(&p2.rebuild(None).unwrap());
        let (lo2, hi2) = m2.bounds.unwrap();
        assert!((lo2.x + 18.0).abs() < 0.3 && (hi2.x - 18.0).abs() < 0.3, "{lo2:?}..{hi2:?}");
        assert!((lo2.y + 18.0).abs() < 0.3 && (hi2.y - 18.0).abs() < 0.3, "{lo2:?}..{hi2:?}");
        // В центре r=6 осталось внутреннее ядро, а на r=6..7.5 — прорезано насквозь.
        assert!(m2.pick_hit(DVec3::new(0.0, 0.0, 20.0), -DVec3::Z).is_some());
        assert!(m2.pick_hit(DVec3::new(6.7, 0.0, 20.0), -DVec3::Z).is_none());
    }

    #[test]
    fn boss_with_tiny_open_gap_snaps_and_extrudes_with_hole() {
        let mut part = TestPart::default();
        let sk = part.add(
            "Эскиз1",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![
                    SketchShape::Circle {
                        cx: 0.0,
                        cy: 20.0,
                        r: 2.5,
                    },
                    SketchShape::Path {
                        closed: false,
                        points: vec![
                            PathPoint {
                                x: -11.022154354180223,
                                y: 20.051252366155424,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -51.86447712696497,
                                y: 37.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -73.86447712696493,
                                y: 38.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -73.86447712696493,
                                y: 46.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -45.86447712696497,
                                y: 46.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 5.4929656599492365,
                                y: 41.341119983587234,
                                bulge: 0.05363862922691505,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 6.7765174385254605,
                                y: 41.35564451301926,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 48.13552287303503,
                                y: 46.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 63.13552287303503,
                                y: 46.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 62.13552287303503,
                                y: 36.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 58.13552287303503,
                                y: 36.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 56.13552287303503,
                                y: 41.27933563617515,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 10.977845645819777,
                                y: 20.051252366155424,
                                bulge: 0.0,
                                ..Default::default()
                            },
                        ],
                    },
                    SketchShape::Path {
                        closed: false,
                        points: vec![
                            PathPoint {
                                x: -11.022154354180223,
                                y: 20.051252366155424,
                                bulge: 1.0046701795088715,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 11.022153390352443,
                                y: 20.051459226118613,
                                bulge: 0.0,
                                ..Default::default()
                            },
                        ],
                    },
                ],
            )),
        );
        let boss_id = part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        let shape = part.rebuild(None).unwrap();
        assert!(part.feature(boss_id).unwrap().error.is_none());
        let mesh = RenderMesh::from_shape(&shape);
        assert_eq!(mesh.torn_edges(), 0);
        let (bmin, bmax) = mesh.bounds.unwrap();
        assert!(
            bmin.x < -70.0 && bmax.x > 60.0,
            "ожидался полный контур по X: {bmin:?}..{bmax:?}"
        );
        // В центре окружности (0, y, 20) — сквозное отверстие диаметром 5 мм
        assert!(mesh
            .pick_hit(DVec3::new(0.0, 20.0, 20.0), -DVec3::Y)
            .is_none());
        // В теле внешнего контура (например в районе правого крыла x=55, z=43) — материал бобышки (вытяжка по -Y на 10 мм)
        assert!(mesh
            .pick_hit(DVec3::new(55.0, 20.0, 43.0), -DVec3::Y)
            .is_some());
    }

    #[test]
    fn boss_joined_arc_and_tangent_arc_contour_is_closed_and_properly_oriented() {
        let mut part = TestPart::default();
        let sk = part.add(
            "Эскиз1",
            FeatureKind::Sketch(Sketch::new(
                Plane::FRONT,
                vec![
                    SketchShape::Circle {
                        cx: 0.0,
                        cy: 20.0,
                        r: 2.5,
                    },
                    SketchShape::Path {
                        closed: false,
                        points: vec![
                            PathPoint {
                                x: -11.02132696204008,
                                y: 20.050295069760093,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -51.86364973482484,
                                y: 37.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -73.86364973482482,
                                y: 38.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -73.86364973482482,
                                y: 46.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: -45.86364973482484,
                                y: 46.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 5.49379305208938,
                                y: 41.340162687191935,
                                bulge: 0.05363862922691505,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 6.777344830665604,
                                y: 41.35468721662396,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 48.13635026517516,
                                y: 46.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 63.13635026517516,
                                y: 46.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 62.13635026517516,
                                y: 36.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 58.13635026517516,
                                y: 36.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 56.13635026517516,
                                y: 41.27837833977985,
                                bulge: 0.0,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 10.97867303795992,
                                y: 20.050295069760093,
                                bulge: 0.0,
                                ..Default::default()
                            },
                        ],
                    },
                    SketchShape::Path {
                        closed: false,
                        points: vec![
                            PathPoint {
                                x: -11.02132696204008,
                                y: 20.050295069760093,
                                bulge: 0.8269966911957187,
                                ..Default::default()
                            },
                            PathPoint {
                                x: 10.97867303795992,
                                y: 20.050295069760093,
                                bulge: 0.0,
                                ..Default::default()
                            },
                        ],
                    },
                ],
            )),
        );
        let boss_id = part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk,
                depth: 10.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        part.sketch_mut(sk).unwrap().set_region_anchors(
            boss_id,
            vec![DVec2::new(-10.590396859593959, 39.65493205105997)],
        );
        let shape = part.rebuild(None).unwrap();
        assert!(part.feature(boss_id).unwrap().error.is_none());
        let mesh = RenderMesh::from_shape(&shape);
        assert_eq!(
            mesh.torn_edges(),
            0,
            "оболочка бобышки не должна иметь разорванных рёбер"
        );
        assert_eq!(
            mesh.faces.len(),
            16,
            "ожидались 13 боковых граней + 2 торца + 1 отверстие"
        );
        // Передний торец (y=0) смотрит наружу (+Y), задний (y=-10) — наружу (-Y).
        assert!(mesh
            .faces
            .iter()
            .any(|f| f.origin.y.abs() < 1e-4 && f.normal.y > 0.99));
        assert!(mesh
            .faces
            .iter()
            .any(|f| (f.origin.y + 10.0).abs() < 1e-4 && f.normal.y < -0.99));
        // Верхняя полка (z≈46.28) смотрит вверх (+Z), нижняя дуга — вниз (-Z).
        assert!(mesh
            .faces
            .iter()
            .any(|f| (f.origin.z - 46.278).abs() < 0.01 && f.normal.z > 0.99));
        assert!(mesh
            .faces
            .iter()
            .any(|f| f.origin.z < 16.0 && f.normal.z < 0.0));
        // Сквозное отверстие (0, y, 20) не перекрыто.
        assert!(mesh
            .pick_hit(DVec3::new(0.0, 20.0, 20.0), -DVec3::Y)
            .is_none());
    }

    #[test]
    fn boss_and_cut_start_offset_and_up_to_vertex() {
        let _kernel = kernel();
        // 1. Бобышка со смещением стартовой плоскости на +10 мм и вырез со смещением -5 мм от вершины.
        let mut p1 = TestPart::default();
        let sk_base = p1.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(0.0, 0.0, 20.0, 20.0)])),
        );
        p1.add(
            "База",
            FeatureKind::Boss {
                sketch: sk_base,
                depth: 12.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::SketchPlane,
            },
        );
        // Эскиз лежит на z=0 (Plane::TOP), но бобышка строится от вершины (20, 20, 12) вверх на 8 мм -> z ∈ [12..20].
        let sk_top = p1.add(
            "Верх",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(4.0, 4.0, 12.0, 12.0)])),
        );
        let boss_v = p1.add(
            "Бобышка от вершины",
            FeatureKind::Boss {
                sketch: sk_top,
                depth: 8.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: ExtrudeStart::Vertex(Some(DVec3::new(20.0, 20.0, 12.0))),
            },
        );
        let mesh1 = RenderMesh::from_shape(&p1.rebuild(None).unwrap());
        assert_eq!(mesh1.torn_edges(), 0);
        let (lo1, hi1) = mesh1.bounds.unwrap();
        assert!(
            (lo1.z - 0.0).abs() < 0.05 && (hi1.z - 20.0).abs() < 0.05,
            "z bounds {lo1:?}..{hi1:?}"
        );
        let (side_faces, _) = p1.feature_side_faces(boss_v, &mesh1).unwrap();
        assert_eq!(
            side_faces.len(),
            4,
            "должны подсвечиваться 4 боковые грани смещённой бобышки"
        );

        // Вырез от эскиза z=0 со смещением на +14 мм (z=14) вниз на 6 мм (z ∈ [8..14]) — верх z=20 и низ z=0 остаются целыми.
        let sk_cut = p1.add(
            "Вырез-эскиз",
            FeatureKind::Sketch(Sketch::new(Plane::TOP, vec![rect(8.0, 8.0, 4.0, 4.0)])),
        );
        let cut_off = p1.add(
            "Вырез со смещением",
            FeatureKind::Cut {
                sketch: sk_cut,
                depth: 6.0,
                through_all: false,
                flip: false,
                both: false,
                through_all2: false,
                depth2: 0.0,
                start: ExtrudeStart::Offset(14.0),
            },
        );
        let mesh2 = RenderMesh::from_shape(&p1.rebuild(None).unwrap());
        assert_eq!(mesh2.torn_edges(), 0);
        // Луч из (10, 10, 11) (внутри внутренней полости выреза z∈[8..14]) вверх упирается в потолок выреза на z=14 (t=3).
        let (_, t_ceil) = mesh2
            .pick_hit(DVec3::new(10.0, 10.0, 11.0), DVec3::Z)
            .unwrap();
        assert!(
            (t_ceil - 3.0).abs() < 0.1,
            "ожидался потолок полости на z=14 (t=3), t={t_ceil}"
        );
        // И дно полости на z=8 (t=3 вниз).
        let (_, t_floor) = mesh2
            .pick_hit(DVec3::new(10.0, 10.0, 11.0), -DVec3::Z)
            .unwrap();
        assert!(
            (t_floor - 3.0).abs() < 0.1,
            "ожидалось дно полости на z=8 (t=3), t={t_floor}"
        );
        // Снаружи на (10, 10, 25) бьёт в крышу на z=20 (t=5).
        let (_, t_roof) = mesh2
            .pick_hit(DVec3::new(10.0, 10.0, 25.0), -DVec3::Z)
            .unwrap();
        assert!(
            (t_roof - 5.0).abs() < 0.1,
            "крыша на z=20 должна остаться целой, t={t_roof}"
        );
        let (cut_faces, is_cut) = p1.feature_side_faces(cut_off, &mesh2).unwrap();
        assert!(
            is_cut && cut_faces.len() == 4,
            "должны подсвечиваться 4 боковые грани смещённого выреза"
        );

        // Вырез до вершины (0, 0, 16) насквозь вверх (flip=true): прорезает верх [16..20], оставляя [0..16] нетронутым.
        let FeatureKind::Cut {
            through_all,
            flip,
            start,
            ..
        } = &mut p1.feature_mut(cut_off).unwrap().kind
        else {
            panic!()
        };
        *through_all = true;
        *flip = true;
        *start = ExtrudeStart::Vertex(Some(DVec3::new(0.0, 0.0, 16.0)));
        let mesh3 = RenderMesh::from_shape(&p1.rebuild(None).unwrap());
        assert_eq!(mesh3.torn_edges(), 0);
        let (_, t_pocket) = mesh3
            .pick_hit(DVec3::new(10.0, 10.0, 25.0), -DVec3::Z)
            .unwrap();
        assert!(
            (t_pocket - 9.0).abs() < 0.1,
            "вырез от вершины z=16 вверх должен оставить дно на z=16 (t=9), t={t_pocket}"
        );

        // Неуказанная вершина даёт понятную ошибку, а не панику.
        if let FeatureKind::Cut { start, .. } = &mut p1.feature_mut(cut_off).unwrap().kind {
            *start = ExtrudeStart::Vertex(None);
        }
        p1.rebuild(None);
        assert!(p1.feature(cut_off).unwrap().error.is_some());
    }

    #[test]
    fn arc_mid_and_cardinal_point_dimensions() {
        use crate::sketch::constraints::ArcPointKind;

        // 1. Замкнутый D-контур (прямая хорда y=0 и дуга вверх): размер от прямой до середины дуги и изменение стрелы прогиба.
        let mut dome = Sketch::new(
            Plane::TOP,
            vec![path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.5)], true)],
        );
        // Вершина по-прежнему приоритетнее.
        assert_eq!(
            dome.pick_ref(DVec2::new(0.1, 0.1), 0.5),
            Some(DimRef::Point(0, 0))
        );
        // Середина дуги вверх выбирается как ArcPoint::Mid в верхней точке (5, 2.5).
        let mid_ref = dome.pick_ref(DVec2::new(5.0, 2.5), 0.5).unwrap();
        assert_eq!(mid_ref, DimRef::ArcPoint(0, 1, ArcPointKind::Mid));
        let chord = DimRef::Segment(0, 0);
        let d_mid = dome.pair_dim(chord, mid_ref).unwrap();
        assert!((dome.dim_value(&d_mid).unwrap() - 2.5).abs() < 1e-6);
        dome.store_dim(d_mid);
        dome.set_dim(&d_mid, 8.0).unwrap();
        assert!((dome.dim_value(&d_mid).unwrap() - 8.0).abs() < 1e-4);
        assert!((dome.shapes[0].points()[0] - DVec2::ZERO).length() < 1e-6);

        // 2. Наклонные дуги во все 4 стороны: доступны и середина, и крайняя точка (+Y верх, -Y низ, +X право, -X лево).
        // Вверх (+Y): от (0, 2) до (10, 6) с bulge=-1.5 — верхний экстремум не совпадает с серединой.
        let mut tilted = Sketch::new(
            Plane::TOP,
            vec![
                path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)], false),
                path(&[(0.0, 2.0, -1.5), (10.0, 6.0, 0.0)], false), // дуга вверх -> Quad(1)
                path(&[(0.0, -2.0, 1.5), (10.0, -6.0, 0.0)], false), // дуга вниз -> Quad(3)
                path(&[(20.0, 0.0, 1.5), (24.0, 10.0, 0.0)], false), // дуга вправо -> Quad(0)
                path(&[(-20.0, 0.0, -1.5), (-24.0, 10.0, 0.0)], false), // дуга влево -> Quad(2)
            ],
        );
        let special = tilted.arc_special_points();
        let find_pt = |s: usize, kind: ArcPointKind| {
            special
                .iter()
                .find(|(_, r)| *r == DimRef::ArcPoint(s, 0, kind))
                .map(|(p, _)| *p)
        };
        let top = find_pt(1, ArcPointKind::Quad(1)).expect("должна быть верхняя крайняя точка");
        let bot = find_pt(2, ArcPointKind::Quad(3)).expect("должна быть нижняя крайняя точка");
        let right = find_pt(3, ArcPointKind::Quad(0)).expect("должна быть правая крайняя точка");
        let left = find_pt(4, ArcPointKind::Quad(2)).expect("должна быть левая крайняя точка");
        assert!(top.y > 6.0 && (top.y - find_pt(1, ArcPointKind::Mid).unwrap().y).abs() > 0.1);
        assert!(bot.y < -6.0);
        assert!(right.x > 24.0);
        assert!(left.x < -24.0);
        assert_eq!(
            tilted.pick_ref(top, 0.2),
            Some(DimRef::ArcPoint(1, 0, ArcPointKind::Quad(1)))
        );
        assert_eq!(
            tilted.pick_ref(bot, 0.2),
            Some(DimRef::ArcPoint(2, 0, ArcPointKind::Quad(3)))
        );
        assert_eq!(
            tilted.pick_ref(right, 0.2),
            Some(DimRef::ArcPoint(3, 0, ArcPointKind::Quad(0)))
        );
        assert_eq!(
            tilted.pick_ref(left, 0.2),
            Some(DimRef::ArcPoint(4, 0, ArcPointKind::Quad(2)))
        );

        // Размер от прямой y=0 до верхней точки наклонной дуги с зафиксированными концами меняет bulge точно до цели.
        tilted.set_lock(DimRef::Segment(0, 0), true);
        tilted.set_lock(DimRef::Point(1, 0), true);
        tilted.set_lock(DimRef::Point(1, 1), true);
        let d_top = tilted
            .pair_dim(
                DimRef::Segment(0, 0),
                DimRef::ArcPoint(1, 0, ArcPointKind::Quad(1)),
            )
            .unwrap();
        assert!((tilted.dim_value(&d_top).unwrap() - top.y).abs() < 1e-6);
        tilted.store_dim(d_top);
        tilted.set_dim(&d_top, 12.0).unwrap();
        assert!((tilted.dim_value(&d_top).unwrap() - 12.0).abs() < 1e-3);

        // 3. Отдельная прямая под замком и дуга, соединённая Coincident в концах (сценарий независимых сегментов).
        let mut joined = Sketch::new(
            Plane::TOP,
            vec![
                path(&[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)], false),
                path(&[(0.0, 0.0, -0.4), (10.0, 0.0, 0.0)], false),
            ],
        );
        joined.set_lock(DimRef::Segment(0, 0), true);
        joined
            .apply_relation(
                DimRef::Point(0, 0),
                DimRef::Point(1, 0),
                Relation::Coincident,
            )
            .unwrap();
        joined
            .apply_relation(
                DimRef::Point(0, 1),
                DimRef::Point(1, 1),
                Relation::Coincident,
            )
            .unwrap();
        let d_joined = joined
            .pair_dim(
                DimRef::Segment(0, 0),
                DimRef::ArcPoint(1, 0, ArcPointKind::Mid),
            )
            .unwrap();
        joined.store_dim(d_joined);
        joined.set_dim(&d_joined, 6.0).unwrap();
        assert!((joined.dim_value(&d_joined).unwrap() - 6.0).abs() < 1e-3);
        assert!(joined.shapes[1].points()[0].y.abs() < 1e-6);
        assert!(joined.shapes[1].points()[1].y.abs() < 1e-6);
    }

    #[test]
    fn midpoint_to_origin_pick_and_align() {
        let mut s = Sketch::new(
            Plane::TOP,
            vec![path(&[(-5.0, 0.3, 0.0), (5.0, 0.3, 0.0)], false)],
        );
        // Когда середина отрезка близка к (0, 0), клик по ромбику середины выбирает середину, а клик по (0, 0) — начало координат.
        assert_eq!(
            s.pick_point(DVec2::new(0.0, 0.32), 1.0),
            Some(Pick::Mid(0, 0))
        );
        assert_eq!(
            s.pick_point(DVec2::new(0.0, 0.02), 1.0),
            Some(Pick::Ref(DimRef::Origin))
        );
        s.align(
            Pick::Mid(0, 0),
            Pick::Ref(DimRef::Origin),
            Relation::Coincident,
        )
        .unwrap();
        s.solve_relations(&[]);
        assert!(s.pick_pos(Pick::Mid(0, 0)).unwrap().length() < 1e-9);
    }

    #[test]
    fn solidworks_import_builds_solid_mesh_and_roundtrips() {
        let _kernel = kernel();
        // 1. Синтетический патч SolidWorks: куб/пластина 20×10×4 через Shape::from_mesh и RenderMesh::from_sld_faces.
        let faces = vec![crate::sldprt::FacePatch {
            vertices: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0], [0.0, 10.0, 0.0], [20.0, 10.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            triangles: vec![[0, 1, 2], [2, 1, 3]],
        }];
        let preview = RenderMesh::from_sld_faces(&faces, [5.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
        assert_eq!(preview.faces.len(), 1);
        assert!(preview.faces[0].planar);
        let (lo, hi) = preview.bounds.unwrap();
        assert!((lo - DVec3::new(5.0, 0.0, 0.0)).length() < 1e-6);
        assert!((hi - DVec3::new(25.0, 10.0, 0.0)).length() < 1e-6);

        // 2. Реальные файлы SolidWorks в папке import/ (если присутствуют в рабочем дереве).
        let import_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("import");
        if import_dir.exists() {
            for name in [
                "1.SLDPRT",
                "Корпус_040324.SLDPRT",
                "Курок сканера.SLDPRT",
                "Дверка посудомойки Bosh.SLDPRT",
                "WiFi_LoRa_32V3,_ESP32S3_+_SX1262_LoRa_Node,_Meshtastic_and_LoRaWAN.SLDPRT",
            ] {
                let p = import_dir.join(name);
                if !p.exists() {
                    continue;
                }
                let imp = crate::sldprt::import_solidworks(&p).unwrap_or_else(|e| panic!("{name}: {e}"));
                let mut part = TestPart::default();
                part.add(
                    name,
                    FeatureKind::ImportSolidWorks {
                        faces: imp.faces,
                        separate: false,
                        offset: [0.0; 3],
                        rotate_deg: [0.0; 3],
                    },
                );
                let shape = part.rebuild(None).expect("должно построиться B-Rep тело SolidWorks");
                assert!(shape.faces().next().is_some(), "{name}");
                let mesh = part.mesh(None);
                assert!(!mesh.faces.is_empty(), "{name}");
                assert!(!mesh.edge_lines.is_empty(), "{name}");
                assert!(mesh.bounds.is_some(), "{name}");

                // Сохранение и повторная загрузка через .ms3d JSON.
                if name == "1.SLDPRT" {
                    let json = serde_json::to_string(&part.part).unwrap();
                    let mut reloaded: TestPart = serde_json::from_str::<Part>(&json).unwrap().into();
                    assert!(reloaded.rebuild(None).is_some(), "{name}");
                }
            }
        }
    }
}
