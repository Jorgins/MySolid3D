//! Журнал действий: что делал пользователь и что из этого получилось.
//!
//! Каждый запуск программы пишет свою папку `%APPDATA%\MySolid3D\journal\<дата_время>\`:
//! - `journal.md` — записи по порядку: время, что изменилось в детали, сообщения программы, ошибки
//!   построения, размеры тела, заметки пользователя («что я хотел сделать»);
//! - `step-NNN.ms3d` — деталь после шага (открывается в программе, можно вернуться к любому шагу);
//! - `step-NNN.jpg` — снимок окна после шага.
//!
//! Хранятся последние `KEPT_SESSIONS` сеансов.
//!
//! Записи о правках составляются сравнением детали до и после шага истории (тот же момент,
//! когда появляется шаг для Ctrl+Z), поэтому журнал видит любые правки — мышью, вводом чисел или через API.

use super::*;
use crate::model::{ExtrudeStart, Feature, FeatureKind};

fn start_summary(start: ExtrudeStart) -> String {
    match start {
        ExtrudeStart::SketchPlane => String::new(),
        ExtrudeStart::Offset(d) => format!(", отступ {} мм", fmt_mm(d)),
        ExtrudeStart::Vertex(Some(p)) => {
            format!(
                ", от вершины ({}; {}; {})",
                fmt_mm(p.x),
                fmt_mm(p.y),
                fmt_mm(p.z)
            )
        }
        ExtrudeStart::Vertex(None) => ", от вершины (не выбрана)".into(),
    }
}

/// Сколько последних записей показывать в окне журнала.
const SHOWN_ENTRIES: usize = 200;
/// Сколько последних сеансов хранить: папки более старых удаляются при начале нового.
const KEPT_SESSIONS: usize = 30;
/// Снимки окна уменьшаются до этой ширины и пишутся в JPEG — так шаг занимает около 100 КБ.
const SHOT_WIDTH: u32 = 1280;

pub(super) struct Journal {
    pub enabled: bool,
    /// Папка текущего сеанса; создаётся при первой записи.
    dir: Option<PathBuf>,
    step: u32,
    /// Записи для окна журнала (последние сверху не храним — разворачиваем при показе).
    entries: Vec<(String, String)>,
    pub window: bool,
    note: String,
    /// Последнее записанное сообщение строки состояния (чтобы не повторять его каждый кадр).
    last_status: String,
    /// Шаг, который нужно записать, когда деталь перестроится (после открытия файла, отмены, повтора),
    /// и состояние детали до него — чтобы описать, что изменилось.
    pending: Option<(String, Option<Part>)>,
    /// Снимок окна, который нужно сделать в конце кадра.
    shot: Option<PathBuf>,
    /// С прошлого шага истории приходили команды API (правка сделана программой-помощником).
    api_recent: bool,
}

/// Признак «журнал включён»: пустой файл рядом со списком последних файлов. По умолчанию журнал выключен.
fn on_flag_path() -> Option<PathBuf> {
    recent_list_path().map(|p| p.with_file_name("journal_on"))
}

fn journal_root() -> Option<PathBuf> {
    recent_list_path().map(|p| p.with_file_name("journal"))
}

/// Местное время: (дата для имени папки, время для записи).
fn now() -> (String, String) {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            ms: u16,
        }
        extern "system" {
            fn GetLocalTime(st: *mut SystemTime);
        }
        let mut t = SystemTime::default();
        // SAFETY: GetLocalTime только заполняет переданную структуру.
        unsafe { GetLocalTime(&mut t) };
        (
            format!(
                "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
                t.year, t.month, t.day, t.hour, t.minute, t.second
            ),
            format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second),
        )
    }
    #[cfg(not(windows))]
    {
        let s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let (h, m, sec) = (s / 3600 % 24, s / 60 % 60, s % 60);
        (format!("{s}"), format!("{h:02}:{m:02}:{sec:02} UTC"))
    }
}

impl Journal {
    pub fn new() -> Self {
        Self {
            enabled: on_flag_path().is_some_and(|p| p.exists()),
            dir: None,
            step: 0,
            entries: Vec::new(),
            window: false,
            note: String::new(),
            last_status: String::new(),
            pending: None,
            shot: None,
            api_recent: false,
        }
    }

    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if let Some(flag) = on_flag_path() {
            if on {
                if let Some(dir) = flag.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(flag, "");
            } else {
                let _ = std::fs::remove_file(flag);
            }
        }
    }

    /// Папка сеанса; при первом обращении создаётся вместе с заголовком журнала.
    fn session_dir(&mut self) -> Option<PathBuf> {
        if self.dir.is_none() {
            let (stamp, _) = now();
            let root = journal_root()?;
            let dir = root.join(stamp);
            std::fs::create_dir_all(&dir).ok()?;
            // Старые сеансы удаляем: имена папок — дата и время, поэтому сортировка по имени = по времени.
            let mut old: Vec<PathBuf> = std::fs::read_dir(&root)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir() && *p != dir)
                        .collect()
                })
                .unwrap_or_default();
            old.sort();
            let extra = (old.len() + 1).saturating_sub(KEPT_SESSIONS);
            for path in old.into_iter().take(extra) {
                let _ = std::fs::remove_dir_all(path);
            }
            let head = format!(
                "# Журнал MySolid3D {}\n\nСеанс {}. Каждая запись — время и что произошло; после правок — что получилось \
                 (размеры тела, ошибки), деталь на этом шаге (`step-NNN.ms3d`) и снимок окна.\n\n",
                env!("CARGO_PKG_VERSION"),
                dir.file_name().map_or(String::new(), |n| n.to_string_lossy().replace('_', " ")),
            );
            std::fs::write(dir.join("journal.md"), head).ok()?;
            self.dir = Some(dir);
        }
        self.dir.clone()
    }

    fn append(&mut self, text: &str) {
        let Some(dir) = self.session_dir() else {
            return;
        };
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join("journal.md"))
        {
            let _ = f.write_all(text.as_bytes());
        }
    }
}

// ---------- описание правок ----------

fn feature_name(part: &Part, id: u64) -> String {
    part.feature(id)
        .map_or_else(|| format!("#{id}"), |f| f.name.clone())
}

fn summary(part: &Part, f: &Feature) -> String {
    match &f.kind {
        FeatureKind::Plane(_) => "вспомогательная плоскость".into(),
        FeatureKind::Sketch(s) => {
            format!("эскиз: фигур {}, размеров {}", s.shapes.len(), s.dims.len())
        }
        FeatureKind::ThinBoss {
            sketch,
            depth,
            wall,
            cut,
            ..
        } => format!(
            "{} из «{}», глубина {} мм, стенка {} мм",
            if *cut { "тонкостенный вырез" } else { "тонкостенная бобышка" },
            feature_name(part, *sketch),
            fmt_mm(*depth),
            fmt_mm(*wall)
        ),
        FeatureKind::Boss {
            sketch,
            depth,
            flip,
            both,
            depth2,
            start,
            ..
        } => {
            let st = start_summary(*start);
            if *both {
                format!(
                    "бобышка из «{}», в обе стороны: {} и {} мм{}{st}",
                    feature_name(part, *sketch),
                    fmt_mm(*depth),
                    fmt_mm(*depth2),
                    if *flip {
                        ", направление развёрнуто"
                    } else {
                        ""
                    }
                )
            } else {
                format!(
                    "бобышка из «{}», глубина {} мм{}{st}",
                    feature_name(part, *sketch),
                    fmt_mm(*depth),
                    if *flip {
                        ", в обратную сторону"
                    } else {
                        ""
                    }
                )
            }
        }
        FeatureKind::Revolve {
            sketch,
            angle,
            flip,
            cut,
            ..
        } => format!(
            "{} из «{}», угол {}°{}",
            if *cut { "вырез вращением" } else { "бобышка вращением" },
            feature_name(part, *sketch),
            fmt_mm(*angle),
            if *flip {
                ", в обратную сторону"
            } else {
                ""
            }
        ),
        FeatureKind::Helix {
            sketch,
            pitch,
            turns,
            cut,
            ..
        } => format!(
            "{} из «{}», шаг {} мм, витков {}",
            if *cut {
                "спиральный вырез"
            } else {
                "спираль"
            },
            feature_name(part, *sketch),
            fmt_mm(*pitch),
            fmt_mm(*turns)
        ),
        FeatureKind::Sweep {
            sketch,
            path_sketch,
            cut,
            ..
        } => format!(
            "{} из «{}» по траектории «{}»",
            if *cut {
                "вырез по траектории"
            } else {
                "протяжка по траектории"
            },
            feature_name(part, *sketch),
            feature_name(part, *path_sketch)
        ),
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
            let st = start_summary(*start);
            let side1 = if *through_all {
                "насквозь".to_string()
            } else {
                format!("{} мм", fmt_mm(*depth))
            };
            if *both {
                let side2 = if *through_all2 {
                    "насквозь".to_string()
                } else {
                    format!("{} мм", fmt_mm(*depth2))
                };
                format!(
                    "вырез из «{}», в обе стороны: {} и {}{}{st}",
                    feature_name(part, *sketch),
                    side1,
                    side2,
                    if *flip {
                        ", направление развёрнуто"
                    } else {
                        ""
                    }
                )
            } else {
                format!(
                    "вырез из «{}», {}{}{st}",
                    feature_name(part, *sketch),
                    if *through_all {
                        "насквозь".to_string()
                    } else {
                        format!("глубина {side1}")
                    },
                    if *flip {
                        ", в обратную сторону"
                    } else {
                        ""
                    }
                )
            }
        }
        FeatureKind::Fillet { edges, radius } => {
            format!("скругление R{} мм, рёбер {}", fmt_mm(*radius), edges.len())
        }
        FeatureKind::Chamfer { edges, distance } => {
            format!("фаска {} мм, рёбер {}", fmt_mm(*distance), edges.len())
        }
        FeatureKind::Boolean {
            op, target, tool, ..
        } => {
            let a = target.map_or_else(|| "Основное тело".to_string(), |id| feature_name(part, id));
            format!(
                "булева операция «{}» ({} и «{}»)",
                op.label(),
                a,
                feature_name(part, *tool)
            )
        }
        FeatureKind::ImportBody { offset, .. } => format!(
            "импортированное тело ({}, {}, {}) мм",
            fmt_mm(offset[0]),
            fmt_mm(offset[1]),
            fmt_mm(offset[2])
        ),
        FeatureKind::ImportSolidWorks { faces, offset, .. } => format!(
            "импорт из SolidWorks ({} граней, смещение ({}, {}, {}) мм)",
            faces.len(),
            fmt_mm(offset[0]),
            fmt_mm(offset[1]),
            fmt_mm(offset[2])
        ),
        FeatureKind::LinearPattern {
            source,
            count1,
            spacing1,
            count2,
            spacing2,
            ..
        } => {
            let src = source.map_or_else(|| "основное тело".into(), |id| format!("«{}»", feature_name(part, id)));
            if *count2 > 1 {
                format!(
                    "линейный массив {src}: {count1}×{} мм, {count2}×{} мм",
                    fmt_mm(*spacing1),
                    fmt_mm(*spacing2)
                )
            } else {
                format!("линейный массив {src}: {count1}×{} мм", fmt_mm(*spacing1))
            }
        }
        FeatureKind::CircularPattern {
            source,
            count,
            angle,
            ..
        } => {
            let src = source.map_or_else(|| "основное тело".into(), |id| format!("«{}»", feature_name(part, id)));
            format!("круговой массив {src}: {count} шт. на {}°", fmt_mm(*angle))
        }
        FeatureKind::Mirror {
            source, plane_id, ..
        } => {
            let src = source.map_or_else(|| "основное тело".into(), |id| format!("«{}»", feature_name(part, id)));
            let pl = plane_id.map_or_else(|| "плоскость".into(), |id| format!("«{}»", feature_name(part, id)));
            format!("зеркальное отражение {src} от {pl}")
        }
    }
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// Что поменялось в одном элементе (одинаковый номер до и после).
fn feature_changes(before: &Feature, after: &Feature) -> Vec<String> {
    let mut out = Vec::new();
    let was = |a: f64, b: f64, what: &str, out: &mut Vec<String>| {
        if a != b {
            out.push(format!("{what} {} → {} мм", fmt_mm(a), fmt_mm(b)));
        }
    };
    match (&before.kind, &after.kind) {
        (FeatureKind::Sketch(a), FeatureKind::Sketch(b)) => {
            if a.shapes.len() != b.shapes.len() {
                out.push(format!("фигур {} → {}", a.shapes.len(), b.shapes.len()));
            } else {
                let moved = a
                    .shapes
                    .iter()
                    .zip(&b.shapes)
                    .filter(|(x, y)| x != y)
                    .count();
                if moved > 0 {
                    out.push(format!("изменена геометрия фигур: {moved}"));
                }
            }
            if a.dims.len() != b.dims.len() {
                out.push(format!("размеров {} → {}", a.dims.len(), b.dims.len()));
            }
            if json(&a.plane) != json(&b.plane) {
                out.push("другая плоскость".into());
            }
            match (&a.image, &b.image) {
                (None, Some(i)) => out.push(format!("добавлена картинка-подложка {}", i.path)),
                (Some(_), None) => out.push("убрана картинка-подложка".into()),
                (Some(x), Some(y)) if x != y => {
                    out.push("сдвинута или изменена картинка-подложка".into())
                }
                _ => {}
            }
            if json(&a.region_sel) != json(&b.region_sel) {
                out.push("изменён выбор областей для вытягивания".into());
            }
            if out.is_empty() && json(a) != json(b) {
                out.push("изменено положение размеров".into());
            }
        }
        (
            FeatureKind::Boss {
                depth: d1,
                flip: f1,
                both: b1,
                depth2: db1,
                sketch: s1,
                separate: p1,
                start: st1,
            },
            FeatureKind::Boss {
                depth: d2,
                flip: f2,
                both: b2,
                depth2: db2,
                sketch: s2,
                separate: p2,
                start: st2,
            },
        ) => {
            was(*d1, *d2, "глубина", &mut out);
            if b1 != b2 {
                out.push(
                    if *b2 {
                        "в обе стороны"
                    } else {
                        "в одну сторону"
                    }
                    .into(),
                );
            }
            if *b2 || *b1 {
                was(*db1, *db2, "в другую сторону", &mut out);
            }
            if f1 != f2 {
                out.push(
                    if *f2 {
                        "направление: обратное"
                    } else {
                        "направление: прямое"
                    }
                    .into(),
                );
            }
            if p1 != p2 {
                out.push(
                    if *p2 {
                        "как отдельное тело"
                    } else {
                        "в основное тело"
                    }
                    .into(),
                );
            }
            if st1 != st2 {
                out.push(format!("плоскость старта: {}", st2.label()));
            }
            if s1 != s2 {
                out.push("другой эскиз".into());
            }
        }
        (
            FeatureKind::ThinBoss {
                depth: d1,
                wall: w1,
                flip: f1,
                ..
            },
            FeatureKind::ThinBoss {
                depth: d2,
                wall: w2,
                flip: f2,
                ..
            },
        ) => {
            was(*d1, *d2, "глубина", &mut out);
            was(*w1, *w2, "толщина стенки", &mut out);
            if f1 != f2 {
                out.push(if *f2 { "направление: обратное" } else { "направление: прямое" }.into());
            }
        }
        (
            FeatureKind::Revolve {
                angle: a1,
                axis: x1,
                flip: f1,
                sketch: s1,
                cut: c1,
                separate: p1,
            },
            FeatureKind::Revolve {
                angle: a2,
                axis: x2,
                flip: f2,
                sketch: s2,
                cut: c2,
                separate: p2,
            },
        ) => {
            if c1 != c2 {
                out.push(if *c2 { "режим: вырез" } else { "режим: бобышка" }.into());
            }
            if a1 != a2 {
                out.push(format!("угол {} → {}°", fmt_mm(*a1), fmt_mm(*a2)));
            }
            if x1 != x2 {
                out.push("другая ось вращения".into());
            }
            if f1 != f2 {
                out.push(
                    if *f2 {
                        "направление: обратное"
                    } else {
                        "направление: прямое"
                    }
                    .into(),
                );
            }
            if p1 != p2 {
                out.push(
                    if *p2 {
                        "как отдельное тело"
                    } else {
                        "в основное тело"
                    }
                    .into(),
                );
            }
            if s1 != s2 {
                out.push("другой эскиз".into());
            }
        }
        (
            FeatureKind::Cut {
                depth: d1,
                through_all: t1,
                flip: f1,
                both: b1,
                through_all2: tt1,
                depth2: db1,
                sketch: s1,
                start: st1,
            },
            FeatureKind::Cut {
                depth: d2,
                through_all: t2,
                flip: f2,
                both: b2,
                through_all2: tt2,
                depth2: db2,
                sketch: s2,
                start: st2,
            },
        ) => {
            was(*d1, *d2, "глубина", &mut out);
            if t1 != t2 {
                out.push(
                    if *t2 {
                        "насквозь"
                    } else {
                        "на глубину"
                    }
                    .into(),
                );
            }
            if b1 != b2 {
                out.push(
                    if *b2 {
                        "в обе стороны"
                    } else {
                        "в одну сторону"
                    }
                    .into(),
                );
            }
            if *b2 || *b1 {
                was(*db1, *db2, "в другую сторону", &mut out);
                if tt1 != tt2 {
                    out.push(
                        if *tt2 {
                            "сторона 2: насквозь"
                        } else {
                            "сторона 2: на глубину"
                        }
                        .into(),
                    );
                }
            }
            if f1 != f2 {
                out.push(
                    if *f2 {
                        "направление: обратное"
                    } else {
                        "направление: прямое"
                    }
                    .into(),
                );
            }
            if st1 != st2 {
                out.push(format!("плоскость старта: {}", st2.label()));
            }
            if s1 != s2 {
                out.push("другой эскиз".into());
            }
        }
        (
            FeatureKind::Helix {
                pitch: p1,
                turns: t1,
                section_diameter: sd1,
                axis: ax1,
                mode: m1,
                flip: f1,
                left_hand: lh1,
                cut: c1,
                separate: sp1,
                ..
            },
            FeatureKind::Helix {
                pitch: p2,
                turns: t2,
                section_diameter: sd2,
                axis: ax2,
                mode: m2,
                flip: f2,
                left_hand: lh2,
                cut: c2,
                separate: sp2,
                ..
            },
        ) => {
            was(*p1, *p2, "шаг", &mut out);
            if t1 != t2 {
                out.push(format!("витков {} → {}", fmt_mm(*t1), fmt_mm(*t2)));
            }
            was(*sd1, *sd2, "диаметр витка", &mut out);
            if ax1 != ax2 {
                out.push("другая ось спирали".into());
            }
            if m1 != m2 {
                out.push("изменён режим спирали".into());
            }
            if f1 != f2 {
                out.push(
                    if *f2 {
                        "направление: обратное"
                    } else {
                        "направление: прямое"
                    }
                    .into(),
                );
            }
            if lh1 != lh2 {
                out.push(
                    if *lh2 {
                        "левая спираль"
                    } else {
                        "правая спираль"
                    }
                    .into(),
                );
            }
            if c1 != c2 {
                out.push(
                    if *c2 {
                        "режим выреза"
                    } else {
                        "режим добавления"
                    }
                    .into(),
                );
            }
            if sp1 != sp2 {
                out.push(
                    if *sp2 {
                        "как отдельное тело"
                    } else {
                        "в основное тело"
                    }
                    .into(),
                );
            }
        }
        (
            FeatureKind::Sweep {
                sketch: s1,
                path_sketch: ps1,
                path_shape: psh1,
                frenet: fr1,
                cut: c1,
                separate: sp1,
            },
            FeatureKind::Sweep {
                sketch: s2,
                path_sketch: ps2,
                path_shape: psh2,
                frenet: fr2,
                cut: c2,
                separate: sp2,
            },
        ) => {
            if s1 != s2 {
                out.push("другой профиль".into());
            }
            if ps1 != ps2 || psh1 != psh2 {
                out.push("другая траектория".into());
            }
            if fr1 != fr2 {
                out.push(
                    if *fr2 {
                        "режим Френе"
                    } else {
                        "без скручивания"
                    }
                    .into(),
                );
            }
            if c1 != c2 {
                out.push(
                    if *c2 {
                        "режим выреза"
                    } else {
                        "режим добавления"
                    }
                    .into(),
                );
            }
            if sp1 != sp2 {
                out.push(
                    if *sp2 {
                        "как отдельное тело"
                    } else {
                        "в основное тело"
                    }
                    .into(),
                );
            }
        }
        (
            FeatureKind::Fillet {
                edges: e1,
                radius: r1,
            },
            FeatureKind::Fillet {
                edges: e2,
                radius: r2,
            },
        )
        | (
            FeatureKind::Chamfer {
                edges: e1,
                distance: r1,
            },
            FeatureKind::Chamfer {
                edges: e2,
                distance: r2,
            },
        ) => {
            was(*r1, *r2, "размер", &mut out);
            if e1.len() != e2.len() {
                out.push(format!("рёбер {} → {}", e1.len(), e2.len()));
            } else if json(e1) != json(e2) {
                out.push("рёбра уточнены".into());
            }
        }
        _ => {
            if json(&before.kind) != json(&after.kind) {
                out.push("изменены параметры".into());
            }
        }
    }
    out
}

/// Список правок между двумя состояниями детали, по строке на правку.
fn describe_changes(before: &Part, after: &Part) -> Vec<String> {
    let mut out = Vec::new();
    for f in &after.features {
        match before.feature(f.id) {
            None => out.push(format!("Добавлен «{}» — {}", f.name, summary(after, f))),
            Some(old) => {
                if old.name != f.name {
                    out.push(format!("Переименован «{}» → «{}»", old.name, f.name));
                }
                let changes = feature_changes(old, f);
                if !changes.is_empty() {
                    out.push(format!(
                        "Изменён «{}»: {} (теперь {})",
                        f.name,
                        changes.join(", "),
                        summary(after, f)
                    ));
                }
            }
        }
    }
    for f in &before.features {
        if after.feature(f.id).is_none() {
            out.push(format!("Удалён «{}» ({})", f.name, summary(before, f)));
        }
    }
    let order = |p: &Part, other: &Part| -> Vec<u64> {
        p.features
            .iter()
            .map(|f| f.id)
            .filter(|id| other.feature(*id).is_some())
            .collect()
    };
    if order(before, after) != order(after, before) {
        out.push("Изменён порядок элементов в дереве".into());
    }
    if before.color != after.color {
        out.push(match after.color {
            Some([r, g, b]) => format!("Цвет детали: #{r:02x}{g:02x}{b:02x}"),
            None => "Цвет детали сброшен".into(),
        });
    }
    if before.material != after.material {
        out.push(format!("Материал детали: {}", after.material.name()));
    }
    if json(&before.face_colors) != json(&after.face_colors) {
        out.push(format!(
            "Покраска граней: окрашено {} → {}",
            before.face_colors.len(),
            after.face_colors.len()
        ));
    }
    if json(&before.groups) != json(&after.groups) {
        out.push("Изменены группы в дереве".into());
    }
    if out.is_empty() {
        out.push("Мелкая правка (служебные данные детали)".into());
    }
    out
}

impl App {
    /// Итог построения: размеры и объём тела, ошибки элементов.
    fn journal_result(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.mesh.bounds {
            Some((lo, hi)) => {
                let s = hi - lo;
                out.push(format!(
                    "Тело {} × {} × {} мм, объём {:.1} мм³, граней {}, рёбер {}",
                    fmt_mm(s.x),
                    fmt_mm(s.y),
                    fmt_mm(s.z),
                    self.mesh_volume(),
                    self.mesh.faces.len(),
                    self.mesh.edges.len()
                ));
            }
            None => out.push("Тела нет".into()),
        }
        for f in &self.part.features {
            if let Some(e) = &f.error {
                out.push(format!("**Ошибка** в «{}»: {e}", f.name));
            }
        }
        out
    }

    /// Запись в журнал. `snapshot` — сохранить деталь, итог построения и снимок окна на этом шаге.
    pub(super) fn journal_log(&mut self, title: &str, lines: &[String], snapshot: bool) {
        if !self.journal.enabled {
            return;
        }
        let (_, time) = now();
        let mut text = format!("### {time} — {title}\n\n");
        for line in lines {
            text += &format!("- {line}\n");
        }
        if snapshot {
            if let Some(dir) = self.journal.session_dir() {
                self.journal.step += 1;
                let name = format!("step-{:03}", self.journal.step);
                let saved = serde_json::to_string_pretty(&self.part)
                    .ok()
                    .and_then(|j| std::fs::write(dir.join(format!("{name}.ms3d")), j).ok())
                    .is_some();
                text += "\nЧто получилось:\n";
                for line in self.journal_result() {
                    text += &format!("- {line}\n");
                }
                if saved {
                    text += &format!("- Деталь на этом шаге: [{name}.ms3d]({name}.ms3d)\n");
                }
                text += &format!("\n![{name}]({name}.jpg)\n");
                self.journal.shot = Some(dir.join(format!("{name}.jpg")));
            }
        }
        text.push('\n');
        self.journal.append(&text);
        let mut shown = title.to_string();
        if !lines.is_empty() {
            shown += &format!(": {}", lines.join("; "));
        }
        self.journal.entries.push((time, shown));
        if self.journal.entries.len() > SHOWN_ENTRIES {
            self.journal.entries.remove(0);
        }
    }

    /// Записать шаг, когда деталь перестроится (после открытия файла, отмены, повтора).
    /// `before` — деталь до действия (для отмены и повтора: что именно вернулось).
    pub(super) fn journal_after_rebuild(&mut self, title: &str, before: Option<Part>) {
        if self.journal.enabled {
            self.journal.pending = Some((title.to_string(), before));
        }
    }

    /// Новый шаг истории: что поменялось между прошлым и текущим состоянием детали.
    pub(super) fn journal_change(&mut self, before: &Part) {
        if self.journal.enabled {
            let lines = describe_changes(before, &self.part);
            let title = if self.journal.api_recent {
                "Правка (через API)"
            } else {
                "Правка"
            };
            self.journal_log(title, &lines, true);
        }
        self.journal.api_recent = false;
    }

    /// Вызывается в конце каждого кадра: отложенные записи, новые сообщения, снимок окна.
    pub(super) fn journal_frame(&mut self, ctx: &egui::Context) {
        if !self.journal.enabled {
            return;
        }
        if !self.dirty && !self.building {
            if let Some((title, before)) = self.journal.pending.take() {
                let lines = before
                    .map(|b| describe_changes(&b, &self.part))
                    .unwrap_or_default();
                self.journal_log(&title, &lines, true);
            }
        }
        if self.status != self.journal.last_status {
            self.journal.last_status = self.status.clone();
            if !self.status.is_empty() && !self.status.starts_with("Построение:") {
                let status = self.status.clone();
                self.journal_log("Сообщение программы", &[status], false);
            }
        }
        if let Some(path) = self.journal.shot.take() {
            ctx.request_screenshot(move |image| {
                std::thread::spawn(move || {
                    let [w, h] = image.size;
                    let Some(img) =
                        image::RgbaImage::from_raw(w as u32, h as u32, image.as_raw().to_vec())
                    else {
                        return;
                    };
                    let mut rgb = image::DynamicImage::ImageRgba8(img).into_rgb8();
                    if rgb.width() > SHOT_WIDTH {
                        let height = (rgb.height() as f64 * SHOT_WIDTH as f64 / rgb.width() as f64)
                            .round() as u32;
                        let filter = image::imageops::FilterType::Triangle;
                        rgb = image::imageops::resize(&rgb, SHOT_WIDTH, height.max(1), filter);
                    }
                    if let Ok(file) = std::fs::File::create(path) {
                        let mut out = std::io::BufWriter::new(file);
                        let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
                            .encode_image(&rgb);
                    }
                });
            });
        }
    }

    /// Запрос через API: что именно попросила программа-помощник (сокращённо).
    pub(super) fn journal_api(&mut self, body: &str) {
        self.journal.api_recent = true;
        if self.journal.enabled {
            // Разбор и обратная запись: русские буквы вместо escape-кодов, без лишних пробелов.
            let body = serde_json::from_str::<serde_json::Value>(body)
                .map_or_else(|_| body.to_string(), |v| v.to_string());
            let mut text: String = body.chars().take(400).collect();
            if text.len() < body.len() {
                text += " …";
            }
            self.journal_log(
                "Команда API",
                &[format!("`{}`", text.replace('`', "'"))],
                false,
            );
        }
    }

    /// Окно «Журнал действий»: включение, заметки о намерениях, последние записи.
    pub(super) fn journal_window(&mut self, ctx: &egui::Context) {
        if !self.journal.window {
            return;
        }
        let mut open = true;
        let mut note = None;
        let mut enabled = self.journal.enabled;
        egui::Window::new("Журнал действий")
            .open(&mut open)
            .default_size([460.0, 420.0])
            .show(ctx, |ui| {
                ui.checkbox(&mut enabled, "Записывать действия")
                    .on_hover_text(
                        "Правки детали, сообщения, ошибки, снимки окна и деталь на каждом шаге",
                    );
                if let Some(dir) = &self.journal.dir {
                    ui.horizontal(|ui| {
                        ui.weak(format!("Папка сеанса: {}", dir.display()));
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Открыть папку журнала").clicked() {
                        let dir = self.journal.dir.clone().or_else(journal_root);
                        if let Some(dir) = dir {
                            let _ = std::fs::create_dir_all(&dir);
                            let _ = std::process::Command::new("explorer").arg(dir).spawn();
                        }
                    }
                });
                ui.separator();
                ui.label("Заметка — что вы хотите сделать или что пошло не так:");
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.journal.note)
                        .hint_text("например: хочу вырез под разъём USB на торце")
                        .desired_width(f32::INFINITY),
                );
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Записать заметку").clicked() || enter)
                    && !self.journal.note.trim().is_empty()
                {
                    note = Some(std::mem::take(&mut self.journal.note));
                }
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.journal.entries.is_empty() {
                        ui.weak("Пока записей нет.");
                    }
                    for (time, text) in self.journal.entries.iter().rev() {
                        ui.horizontal_wrapped(|ui| {
                            ui.weak(time);
                            ui.label(text);
                        });
                    }
                });
            });
        if enabled != self.journal.enabled {
            if !enabled {
                self.journal_log("Запись выключена", &[], false);
            }
            self.journal.set_enabled(enabled);
            if enabled {
                self.journal_log("Запись включена", &[], true);
            }
        }
        if let Some(note) = note {
            self.journal_log("Заметка", &[note.trim().to_string()], true);
        }
        self.journal.window = open;
    }
}
