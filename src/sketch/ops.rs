//! Операции над фигурами эскиза и расчёт точек привязки.

use super::shape::SketchShape;
use super::Sketch;
use glam::{DVec2, DVec3};

/// Операции над выбранной фигурой эскиза (открывают окно с параметрами).
#[derive(Clone, Copy, PartialEq)]
pub enum OpKind {
    Rotate,
    Scale,
    Mirror,
    Copy,
    Offset,
    CornerFillet,
    CornerChamfer,
    PatternGrid,
    PatternCircle,
}

impl OpKind {
    pub fn title(self) -> &'static str {
        match self {
            OpKind::Rotate => "Поворот",
            OpKind::Scale => "Масштаб",
            OpKind::Mirror => "Зеркало",
            OpKind::Copy => "Копия со сдвигом",
            OpKind::Offset => "Смещение контура",
            OpKind::CornerFillet => "Скругление угла",
            OpKind::CornerChamfer => "Фаска угла",
            OpKind::PatternGrid => "Массив сеткой",
            OpKind::PatternCircle => "Круговой массив",
        }
    }
}

/// Введённые параметры операций; значения запоминаются между применениями.
#[derive(Clone)]
pub struct OpParams {
    pub angle: f64,
    pub factor: f64,
    pub about_origin: bool,
    pub mirror_axis: usize,
    pub keep: bool,
    pub dx: f64,
    pub dy: f64,
    pub dist: f64,
    pub size: f64,
    /// Номера вершин выбранной фигуры, отмеченных для скругления или фаски.
    pub corners: Vec<usize>,
    pub cols: usize,
    pub rows: usize,
    pub count: usize,
    pub sweep: f64,
}

impl Default for OpParams {
    fn default() -> Self {
        Self {
            angle: 90.0,
            factor: 2.0,
            about_origin: false,
            mirror_axis: 0,
            keep: true,
            dx: 10.0,
            dy: 10.0,
            dist: 2.0,
            size: 2.0,
            corners: Vec::new(),
            cols: 3,
            rows: 1,
            count: 6,
            sweep: 360.0,
        }
    }
}

/// Выполняет операцию над фигурой `index` в эскизе. Возвращает номер новой фигуры для выбора и сообщение.
pub fn apply_sketch_op(
    sketch: &mut Sketch,
    index: usize,
    kind: OpKind,
    p: &OpParams,
) -> Result<(Option<usize>, String), String> {
    let center = sketch
        .shapes
        .get(index)
        .ok_or("фигура не найдена")?
        .center();
    let pivot = if p.about_origin { DVec2::ZERO } else { center };
    let added = |sketch: &Sketch| Some(sketch.shapes.len() - 1);
    let done = |sel: Option<usize>| Ok((sel, "Готово".to_string()));
    match kind {
        OpKind::Rotate => {
            sketch.shapes[index].rotate(pivot, p.angle.to_radians());
            done(None)
        }
        OpKind::Scale => {
            sketch.shapes[index].scale(pivot, p.factor)?;
            done(None)
        }
        OpKind::Mirror => {
            let (origin, dir) = match p.mirror_axis {
                0 => (center, DVec2::Y),
                1 => (center, DVec2::X),
                2 => (DVec2::ZERO, DVec2::Y),
                _ => (DVec2::ZERO, DVec2::X),
            };
            if p.keep {
                let mut copy = sketch.shapes[index].clone();
                copy.mirror(origin, dir);
                sketch.shapes.push(copy);
                done(added(sketch))
            } else {
                sketch.shapes[index].mirror(origin, dir);
                done(None)
            }
        }
        OpKind::Copy => {
            let mut copy = sketch.shapes[index].clone();
            copy.translate(DVec2::new(p.dx, p.dy));
            sketch.shapes.push(copy);
            done(added(sketch))
        }
        OpKind::Offset => {
            let shape = sketch.shapes[index].offset(p.dist)?;
            sketch.shapes.push(shape);
            done(added(sketch))
        }
        OpKind::CornerFillet | OpKind::CornerChamfer => {
            if p.corners.is_empty() {
                return Err("Отметьте щелчком вершины фигуры, которые нужно обработать".into());
            }
            let n = sketch.round_corner_set(
                index,
                &p.corners,
                p.size,
                kind == OpKind::CornerChamfer,
            )?;
            Ok((None, format!("Обработано углов: {n}")))
        }
        OpKind::PatternGrid => {
            let n = sketch.pattern_grid(index, p.cols, p.rows, DVec2::new(p.dx, p.dy))?;
            Ok((None, format!("Добавлено копий: {n}")))
        }
        OpKind::PatternCircle => {
            let n = sketch.pattern_circle(index, p.count, pivot, p.sweep)?;
            Ok((None, format!("Добавлено копий: {n}")))
        }
    }
}

/// Характерные точки фигуры, к которым можно привязаться: углы, середины сторон, центры.
pub fn shape_snap_points(s: &SketchShape) -> Vec<DVec2> {
    match s {
        SketchShape::Rect { x, y, w, h } => {
            let (x, y, w, h) = (*x, *y, *w, *h);
            [
                (x, y),
                (x + w, y),
                (x + w, y + h),
                (x, y + h),
                (x + w / 2.0, y),
                (x + w, y + h / 2.0),
                (x + w / 2.0, y + h),
                (x, y + h / 2.0),
                (x + w / 2.0, y + h / 2.0),
            ]
            .iter()
            .map(|&(a, b)| DVec2::new(a, b))
            .collect()
        }
        SketchShape::Circle { cx, cy, r } => {
            let c = DVec2::new(*cx, *cy);
            vec![
                c,
                c + DVec2::new(*r, 0.0),
                c - DVec2::new(*r, 0.0),
                c + DVec2::new(0.0, *r),
                c - DVec2::new(0.0, *r),
            ]
        }
        SketchShape::Path { points, closed } => {
            let n = points.len();
            let mut out = Vec::new();
            for i in 0..n {
                out.push(points[i].pos());
                if i + 1 < n || *closed {
                    let a = points[i].pos();
                    let b = points[(i + 1) % n].pos();
                    if points[i].bulge == 0.0 {
                        out.push((a + b) * 0.5);
                    } else {
                        out.push(super::shape::arc_mid(a, b, points[i].bulge));
                    }
                }
            }
            out
        }
    }
}

/// Тип объектной привязки курсора в редакторе эскиза.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SnapKind {
    Vertex,
    Midpoint,
    Center,
    Quadrant,
    OnLine,
    OnCircle,
}

impl SnapKind {
    pub fn label(self) -> &'static str {
        match self {
            SnapKind::Vertex => "Вершина",
            SnapKind::Midpoint => "Середина",
            SnapKind::Center => "Центр",
            SnapKind::Quadrant => "Точка на окружности",
            SnapKind::OnLine => "На линии",
            SnapKind::OnCircle => "На окружности",
        }
    }
}

/// Цели привязки в плоскости эскиза.
#[derive(Default)]
pub struct SnapTargets {
    pub points: Vec<DVec2>,
    /// Характерные точки других закрытых эскизов: (координата в 2D, тип, живая ссылка `DimRef::Ext`).
    pub ext_points: Vec<(DVec2, SnapKind, super::constraints::DimRef)>,
    /// Прямые отрезки других закрытых эскизов: (начало, конец, живая ссылка `DimRef::Ext`).
    pub ext_lines: Vec<(DVec2, DVec2, super::constraints::DimRef)>,
    pub lines: Vec<Vec<DVec2>>,
    /// Окружности других закрытых эскизов в плоскости текущего эскиза: (центр, радиус).
    pub circles: Vec<(DVec2, f64)>,
    /// Точки и линии тела: плоское положение и трёхмерное (чтобы отсеять закрытые деталью).
    pub body_points: Vec<(DVec2, DVec3)>,
    pub body_lines: Vec<Vec<(DVec2, DVec3)>>,
}
