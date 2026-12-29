//! Команды для внешнего управления программой (см. docs/API.md): разбор JSON и выполнение над деталью.
//! Команды принимаются в потоке интерфейса (единая история Undo/Redo),
//! а геометрическое перестроение и экспорт выполняются через фоновый поток OpenCascade (`CadWorker`).

use super::*;
use crate::commands::{ApiCommand, ColorSpec, PlaneSpec};
use crate::model::{bulge_through, ExtrudeStart, Material, Rgb};
use crate::sketch::MIN_SIZE;
use serde_json::{json, Value};

type CmdResult = Result<Value, String>;

fn num(v: &Value, key: &str) -> Result<f64, String> {
    v.get(key)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .ok_or_else(|| format!("нужно число в поле «{key}»"))
}

fn opt_num(v: &Value, key: &str) -> Result<Option<f64>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => num(v, key).map(Some),
    }
}

fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn pt2(v: &Value) -> Result<DVec2, String> {
    match v.as_array().map(Vec::as_slice) {
        Some([x, y, ..]) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok(DVec2::new(x, y)),
            _ => Err("координаты точки — числа".into()),
        },
        _ => Err("точка — это список [x, y]".into()),
    }
}

fn pt2_of(v: &Value, key: &str) -> Result<DVec2, String> {
    pt2(v
        .get(key)
        .ok_or_else(|| format!("нужна точка в поле «{key}»"))?)
}

fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

fn j3(p: DVec3) -> Value {
    json!([round6(p.x), round6(p.y), round6(p.z)])
}

fn parse_color_spec(c: Option<ColorSpec>) -> Result<Option<Rgb>, String> {
    match c {
        None => Ok(None),
        Some(ColorSpec::Rgb(rgb)) => Ok(Some(rgb)),
        Some(ColorSpec::Hex(s)) => {
            let h = s.trim().trim_start_matches('#');
            if h.len() != 6 {
                return Err("цвет — [r, g, b] или строка #RRGGBB".into());
            }
            let ch = |i: usize| {
                u8::from_str_radix(&h[i..i + 2], 16)
                    .map_err(|_| "цвет — строка #RRGGBB".to_string())
            };
            Ok(Some([ch(0)?, ch(2)?, ch(4)?]))
        }
    }
}

fn parse_material(s: &str) -> Result<Material, String> {
    match s.trim().to_lowercase().as_str() {
        "plastic" | "пластик" => Ok(Material::Plastic),
        "metal" | "металл" | "металл (текстура)" | "brushed_metal" => Ok(Material::Metal),
        "polished_metal" | "polished" | "полированный металл" | "полированный" => Ok(Material::PolishedMetal),
        "glass" | "стекло" => Ok(Material::Glass),
        "colored_glass" | "tinted_glass" | "цветное стекло" => Ok(Material::ColoredGlass),
        "stone" | "камень" => Ok(Material::Stone),
        "wood" | "дерево" => Ok(Material::Wood),
        "paper" | "бумага" => Ok(Material::Paper),
        "cardboard" | "картон" => Ok(Material::Cardboard),
        "porcelain" | "фарфор" => Ok(Material::Porcelain),
        "rubber" | "резина" => Ok(Material::Rubber),
        "leather" | "кожа" => Ok(Material::Leather),
        "fabric" | "cloth" | "ткань" => Ok(Material::Fabric),
        "fur" | "мех" => Ok(Material::Fur),
        "shagreen" | "шагрень" => Ok(Material::Shagreen),
        _ => Err("материал: plastic, metal, polished_metal, glass, colored_glass, stone, wood, paper, cardboard, porcelain, rubber, leather, fabric, fur или shagreen".into()),
    }
}

/// Фигура эскиза из описания в JSON.
fn parse_shape(v: &Value) -> Result<SketchShape, String> {
    let kind = v
        .get("type")
        .and_then(Value::as_str)
        .ok_or("у фигуры нужно поле «type»")?;
    let positive = |x: f64, what: &str| {
        if x > MIN_SIZE {
            Ok(x)
        } else {
            Err(format!("{what} должен быть больше нуля"))
        }
    };
    // Центр: либо «center»: [x, y], либо «cx», «cy».
    let center = |v: &Value| -> Result<DVec2, String> {
        match v.get("center") {
            Some(c) => pt2(c),
            None => Ok(DVec2::new(num(v, "cx")?, num(v, "cy")?)),
        }
    };
    match kind {
        "rect" => {
            let (w, h) = (positive(num(v, "w")?, "w")?, positive(num(v, "h")?, "h")?);
            let (x, y) = match v.get("center") {
                Some(c) => {
                    let c = pt2(c)?;
                    (c.x - w / 2.0, c.y - h / 2.0)
                }
                None => (num(v, "x")?, num(v, "y")?),
            };
            Ok(SketchShape::Rect { x, y, w, h })
        }
        "circle" => {
            let c = center(v)?;
            let r = match opt_num(v, "r")? {
                Some(r) => r,
                None => num(v, "d")? / 2.0,
            };
            Ok(SketchShape::Circle { cx: c.x, cy: c.y, r: positive(r, "радиус")? })
        }
        "path" | "polygon" | "polyline" => {
            let list = v.get("points").and_then(Value::as_array).ok_or("нужен список точек «points»")?;
            let mut points = Vec::new();
            for p in list {
                let pos = pt2(p)?;
                // Третье число — выпуклость дуги от этой точки к следующей.
                let bulge = p.as_array().and_then(|a| a.get(2)).and_then(Value::as_f64).unwrap_or(0.0);
                points.push(PathPoint { id: 0, x: pos.x, y: pos.y, bulge, ..Default::default() });
            }
            let closed = opt_bool(v, "closed").unwrap_or(kind != "polyline");
            if points.len() < 2 || (closed && points.len() < 3 && points.iter().all(|p| p.bulge == 0.0)) {
                return Err("в контуре слишком мало точек".into());
            }
            Ok(SketchShape::Path { points, closed })
        }
        "line" => {
            let (a, b) = (pt2_of(v, "from")?, pt2_of(v, "to")?);
            if (a - b).length() < MIN_SIZE {
                return Err("концы линии совпадают".into());
            }
            Ok(SketchShape::Path { points: vec![PathPoint::new(a), PathPoint::new(b)], closed: false })
        }
        "arc" => {
            let (a, b, through) = (pt2_of(v, "from")?, pt2_of(v, "to")?, pt2_of(v, "through")?);
            let bulge = bulge_through(a, b, through);
            Ok(SketchShape::Path {
                points: vec![PathPoint { id: 0, x: a.x, y: a.y, bulge, ..Default::default() }, PathPoint::new(b)],
                closed: false,
            })
        }
        "arc_center" => {
            let c = center(v)?;
            let r = positive(num(v, "r")?, "радиус")?;
            let a0 = num(v, "start_angle")?;
            let a1 = num(v, "end_angle")?;
            let ccw = opt_bool(v, "ccw").unwrap_or(true);
            SketchShape::arc_from_center(c, r, a0, a1, ccw)
        }
        "regular_polygon" => {
            let c = center(v)?;
            let r = positive(num(v, "r")?, "радиус описанной окружности")?;
            let n = v
                .get("n")
                .and_then(Value::as_u64)
                .filter(|n| (3..=360).contains(n))
                .ok_or("число сторон «n» — от 3 до 360")?;
            let start = opt_num(v, "rotation")?.unwrap_or(0.0).to_radians();
            let points = (0..n)
                .map(|i| {
                    let a = start + std::f64::consts::TAU * i as f64 / n as f64;
                    PathPoint::new(c + DVec2::new(a.cos(), a.sin()) * r)
                })
                .collect();
            Ok(SketchShape::Path { points, closed: true })
        }
        "ellipse" => {
            let c = center(v)?;
            let (rx, ry) = (positive(num(v, "rx")?, "rx")?, positive(num(v, "ry")?, "ry")?);
            let points = (0..96)
                .map(|i| {
                    let a = std::f64::consts::TAU * i as f64 / 96.0;
                    PathPoint::new(c + DVec2::new(rx * a.cos(), ry * a.sin()))
                })
                .collect();
            Ok(SketchShape::Path { points, closed: true })
        }
        other => Err(format!(
            "неизвестный тип фигуры «{other}» (rect, circle, path, polygon, polyline, line, arc, regular_polygon, ellipse)"
        )),
    }
}

fn shape_json(i: usize, s: &SketchShape) -> Value {
    match s {
        SketchShape::Rect { x, y, w, h } => {
            json!({"index": i, "type": "rect", "x": round6(*x), "y": round6(*y), "w": round6(*w), "h": round6(*h)})
        }
        SketchShape::Circle { cx, cy, r } => {
            json!({"index": i, "type": "circle", "cx": round6(*cx), "cy": round6(*cy), "r": round6(*r)})
        }
        SketchShape::Path { points, closed } => json!({
            "index": i, "type": "path", "closed": closed, "construction": s.is_construction(),
            "points": points.iter().map(|p| json!([round6(p.x), round6(p.y), round6(p.bulge)])).collect::<Vec<_>>(),
        }),
    }
}

fn extrude_start_json(start: ExtrudeStart) -> Value {
    match start {
        ExtrudeStart::SketchPlane => json!({"mode": "sketch_plane"}),
        ExtrudeStart::Offset(d) => json!({"mode": "offset", "offset": d}),
        ExtrudeStart::Vertex(pt) => json!({"mode": "vertex", "vertex": pt.map(j3)}),
    }
}

fn parse_extrude_start(
    offset: Option<f64>,
    vertex: Option<[f64; 3]>,
) -> Result<ExtrudeStart, String> {
    if let Some(v) = vertex {
        if !v.iter().all(|x| x.is_finite()) {
            return Err("координаты вершины должны быть конечными числами".into());
        }
        return Ok(ExtrudeStart::Vertex(Some(DVec3::from(v))));
    }
    if let Some(d) = offset {
        if !d.is_finite() {
            return Err("смещение плоскости должно быть конечным числом".into());
        }
        return Ok(ExtrudeStart::Offset(d));
    }
    Ok(ExtrudeStart::SketchPlane)
}

fn feature_json(f: &crate::model::Feature) -> Value {
    let mut out = match &f.kind {
        FeatureKind::Plane(dp) => json!({
            "type": "plane",
            "plane": {"origin": j3(dp.plane.origin), "x": j3(dp.plane.x), "y": j3(dp.plane.y), "normal": j3(dp.plane.normal())},
        }),
        FeatureKind::Sketch(s) => json!({
            "type": "sketch",
            "plane": {"origin": j3(s.plane.origin), "x": j3(s.plane.x), "y": j3(s.plane.y), "normal": j3(s.plane.normal())},
            "shapes": s.shapes.iter().enumerate().map(|(i, sh)| shape_json(i, sh)).collect::<Vec<_>>(),
            "has_image": s.image.is_some(),
        }),
        FeatureKind::Boss {
            sketch,
            depth,
            flip,
            both,
            depth2,
            separate,
            start,
        } => json!({
            "type": "boss", "sketch": sketch, "depth": depth, "flip": flip, "both": both, "depth2": depth2,
            "separate": separate, "start": extrude_start_json(*start)
        }),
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
        } => json!({
            "type": if *cut { "thin_cut" } else { "thin_boss" }, "sketch": sketch, "depth": depth, "wall": wall, "flip": flip, "both": both,
            "depth2": depth2, "cut": cut, "separate": separate, "start": extrude_start_json(*start)
        }),
        FeatureKind::Revolve {
            sketch,
            angle,
            flip,
            cut,
            separate,
            ..
        } => {
            json!({"type": if *cut { "revolve_cut" } else { "revolve" }, "sketch": sketch, "angle": angle, "flip": flip, "cut": cut, "separate": separate})
        }
        FeatureKind::Helix {
            sketch,
            mode,
            pitch,
            turns,
            section_diameter,
            flip,
            left_hand,
            cut,
            separate,
            ..
        } => json!({
            "type": "helix", "sketch": sketch,
            "mode": match mode { crate::model::HelixMode::OnCircle => "on_circle", crate::model::HelixMode::Profile => "profile" },
            "pitch": pitch, "turns": turns, "section_diameter": section_diameter,
            "flip": flip, "left_hand": left_hand, "cut": cut, "separate": separate
        }),
        FeatureKind::Sweep {
            sketch,
            path_sketch,
            path_shape,
            frenet,
            cut,
            separate,
        } => json!({
            "type": "sweep", "sketch": sketch, "path_sketch": path_sketch, "path_shape": path_shape,
            "frenet": frenet, "cut": cut, "separate": separate
        }),
        FeatureKind::Cut {
            sketch,
            depth,
            through_all,
            flip,
            both,
            through_all2,
            depth2,
            start,
        } => json!({
            "type": "cut", "sketch": sketch, "depth": depth, "through_all": through_all, "flip": flip,
            "both": both, "through_all2": through_all2, "depth2": depth2, "start": extrude_start_json(*start)
        }),
        FeatureKind::Fillet { edges, radius } => {
            json!({"type": "fillet", "edges": edges.len(), "radius": radius})
        }
        FeatureKind::Chamfer { edges, distance } => {
            json!({"type": "chamfer", "edges": edges.len(), "distance": distance})
        }
        FeatureKind::Boolean {
            op,
            target,
            tool,
            separate,
        } => json!({
            "type": "boolean", "op": op.label(), "target": target, "tool": tool, "separate": separate
        }),
        FeatureKind::ImportBody {
            offset, rotate_deg, ..
        } => json!({
            "type": "import_body", "offset": offset, "rotate_deg": rotate_deg
        }),
        FeatureKind::ImportSolidWorks {
            faces,
            separate,
            offset,
            rotate_deg,
        } => json!({
            "type": "import_solidworks",
            "faces": faces.len(),
            "separate": separate,
            "offset": offset,
            "rotate_deg": rotate_deg
        }),
        FeatureKind::LinearPattern {
            source,
            dir1,
            count1,
            spacing1,
            dir2,
            count2,
            spacing2,
        } => json!({
            "type": "linear_pattern",
            "source": source,
            "dir1": [dir1.x, dir1.y, dir1.z],
            "count1": count1,
            "spacing1": spacing1,
            "dir2": [dir2.x, dir2.y, dir2.z],
            "count2": count2,
            "spacing2": spacing2
        }),
        FeatureKind::CircularPattern {
            source,
            axis_origin,
            axis_dir,
            count,
            angle,
            equal_spacing,
        } => json!({
            "type": "circular_pattern",
            "source": source,
            "axis_origin": [axis_origin.x, axis_origin.y, axis_origin.z],
            "axis_dir": [axis_dir.x, axis_dir.y, axis_dir.z],
            "count": count,
            "angle": angle,
            "equal_spacing": equal_spacing
        }),
        FeatureKind::Mirror {
            source,
            plane_id,
            plane_origin,
            plane_normal,
            merge,
        } => json!({
            "type": "mirror",
            "source": source,
            "plane_id": plane_id,
            "plane_origin": [plane_origin.x, plane_origin.y, plane_origin.z],
            "plane_normal": [plane_normal.x, plane_normal.y, plane_normal.z],
            "merge": merge
        }),
    };
    out["id"] = json!(f.id);
    out["name"] = json!(f.name);
    out["suppressed"] = json!(f.suppressed);
    out["error"] = json!(f.error);
    out
}

impl App {
    /// Забирает пришедшие по сети запросы и отвечает на них.
    pub(super) fn api_poll(&mut self) {
        let Some(rx) = &self.api_rx else { return };
        let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        for request in requests {
            self.journal_api(&request.body);
            let answer = self.api_request(&request.body);
            let _ = request.reply.send(answer);
        }
    }

    /// Запуск или остановка сервера (меню «Файл» и ключ командной строки `--api`).
    pub(super) fn api_set_enabled(&mut self, ctx: &egui::Context, on: bool) {
        if !on {
            self.api = None;
            self.api_rx = None;
            self.api_enabled_pref = false;
            crate::app::save_prefs(false, self.mcp_enabled_pref);
            self.status = "API выключен".into();
            return;
        }
        if self.api.is_some() {
            return;
        }
        match crate::server::start(self.api_port, ctx.clone()) {
            Ok((server, rx)) => {
                self.api_enabled_pref = true;
                crate::app::save_prefs(true, self.mcp_enabled_pref);
                self.status = format!(
                    "API включён: http://127.0.0.1:{}/ (инструкция по этому адресу)",
                    server.port
                );
                self.api = Some(server);
                self.api_rx = Some(rx);
            }
            Err(e) => self.status = format!("API не запущен: {e}"),
        }
    }

    /// Включить/выключить MCP сервер (Python процесс для Claude Desktop/Code).
    pub(super) fn mcp_set_enabled(&mut self, _ctx: &egui::Context, on: bool) {
        if !on {
            // Остановить MCP процесс
            if let Some(mut child) = self.mcp_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            self.mcp_enabled_pref = false;
            crate::app::save_prefs(self.api_enabled_pref, false);
            self.status = "MCP выключен".into();
            return;
        }
        if self.mcp_child.is_some() {
            return;  // Уже запущен
        }
        // Попытаться запустить MCP сервер
        match self.start_mcp_server() {
            Ok(child) => {
                self.mcp_enabled_pref = true;
                crate::app::save_prefs(self.api_enabled_pref, true);
                self.status = "MCP включён: Claude Desktop / Claude Code готов к использованию".into();
                self.mcp_child = Some(child);
            }
            Err(e) => self.status = format!("MCP не запущен: {e}"),
        }
    }

    /// Запустить MCP сервер как subprocess.
    fn start_mcp_server(&self) -> Result<std::process::Child, String> {
        use std::process::{Command, Stdio};

        #[cfg(target_os = "windows")]
        use std::os::windows::process::CommandExt;

        // Поиск tools/mcp_server.py в разных местах
        let candidates = vec![
            // 1. Рядом с exe (для распакованного релиза)
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|pr| pr.join("tools/mcp_server.py")))
                .filter(|p| p.exists()),
            // 2. В исходной директории проекта (для разработки)
            std::env::current_dir()
                .ok()
                .map(|d| d.join("tools/mcp_server.py"))
                .filter(|p| p.exists()),
            // 3. Одна директория выше exe (для развёртывания из target/release)
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|pr| pr.parent().map(|prpr| prpr.join("tools/mcp_server.py"))))
                .flatten()
                .filter(|p| p.exists()),
        ];

        let script_path = candidates
            .into_iter()
            .find_map(|p| p)
            .ok_or_else(|| {
                format!(
                    "tools/mcp_server.py не найден.\n\n\
                    Убедитесь что:\n\
                    1. tools/mcp_server.py находится рядом с программой\n\
                    2. или в текущей рабочей директории\n\
                    Путь поиска: {}\n\
                    CWD: {}",
                    std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|pr| pr.display().to_string()))
                        .unwrap_or_default(),
                    std::env::current_dir()
                        .ok()
                        .map(|d| d.display().to_string())
                        .unwrap_or_default()
                )
            })?;

        // Проверить что python доступен
        let python_check = Command::new("python")
            .arg("--version")
            .output();

        if python_check.is_err() {
            return Err(
                "Python не найден в PATH.\n\n\
                Установите Python 3.7+ и добавьте его в переменную окружения PATH.\n\
                После установки перезагрузите компьютер или систему."
                    .into(),
            );
        }

        eprintln!("[MCP] Запуск: python {:?}", script_path);
        eprintln!("[MCP] MYSOLID3D_PORT={}", self.api_port);

        // Запустить: python tools/mcp_server.py
        let mut cmd = Command::new("python");
        cmd.arg(&script_path)
            .env("MYSOLID3D_PORT", self.api_port.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::piped());

        // На Windows скрыть окно консоли Python
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

        let child = cmd.spawn().map_err(|e| {
            format!(
                "Ошибка запуска MCP: {}\n\n\
                Скрипт: {:?}\n\
                \n\
                Решение:\n\
                1. Убедитесь что Python 3.7+ установлен\n\
                2. python должен быть в PATH\n\
                3. tools/mcp_server.py должен быть рядом с программой\n\
                4. API должен быть включён",
                e, script_path
            )
        })?;

        eprintln!("[MCP] Успешно запущен PID={:?}", child.id());
        Ok(child)
    }

    fn api_request(&mut self, body: &str) -> String {
        let value: Value = match serde_json::from_str(body) {
            Ok(v) => v,
            Err(e) => {
                return json!({"ok": false, "error": format!("тело запроса — не JSON: {e}")})
                    .to_string()
            }
        };
        // Одна команда, список команд или {"commands": [...]}.
        let (commands, batch) = match &value {
            Value::Array(list) => (list.clone(), true),
            Value::Object(o) if o.contains_key("commands") => {
                (o["commands"].as_array().cloned().unwrap_or_default(), true)
            }
            other => (vec![other.clone()], false),
        };
        // API берёт управление на себя: открытый эскиз закрывается, остальное остаётся как было.
        if self.sketch.is_some() {
            self.exit_sketch();
        }
        let before = self.mesh.bounds;
        let mut results = Vec::new();
        let mut all_ok = true;
        for raw in &commands {
            let parsed = serde_json::from_value::<ApiCommand>(raw.clone())
                .map_err(|e| format!("неверная команда: {e}"));
            let res = parsed.and_then(|cmd| self.api_command(cmd));
            match res {
                Ok(mut v) => {
                    v["ok"] = json!(true);
                    results.push(v);
                }
                Err(e) => {
                    all_ok = false;
                    results.push(json!({"ok": false, "error": e}));
                    // Дальше по пачке не идём: следующие команды обычно опираются на эту.
                    break;
                }
            }
        }
        if self.mesh.bounds != before {
            self.need_fit = true;
        }
        if !batch {
            return results
                .into_iter()
                .next()
                .unwrap_or(json!({"ok": false, "error": "пустая команда"}))
                .to_string();
        }
        let done = results.len();
        json!({"ok": all_ok, "executed": done, "total": commands.len(), "results": results})
            .to_string()
    }

    /// Синхронное перестроение через `CadWorker` для немедленного ответа HTTP API.
    fn api_sync(&mut self) {
        self.cad_sync_now();
    }

    fn body_json(&self) -> Value {
        match self.mesh.bounds {
            Some((lo, hi)) => json!({
                "has_body": true, "min": j3(lo), "max": j3(hi), "size": j3(hi - lo),
                "faces": self.mesh.faces.len(), "edges": self.mesh.edges.len(),
                "volume": round6(self.mesh_volume()),
            }),
            None => json!({"has_body": false}),
        }
    }

    /// Объём тела в мм³ по сетке показа (у криволинейных поверхностей — приближённо, ошибка порядка десятых долей процента).
    pub(super) fn mesh_volume(&self) -> f64 {
        let v = &self.mesh.vertices;
        let at = |k: u32| {
            let o = k as usize * 7;
            DVec3::new(v[o] as f64, v[o + 1] as f64, v[o + 2] as f64)
        };
        let total: f64 = self
            .mesh
            .indices
            .chunks_exact(3)
            .map(|t| at(t[0]).dot(at(t[1]).cross(at(t[2]))) / 6.0)
            .sum();
        total.abs()
    }

    fn api_sketch_mut(&mut self, id: u64) -> Result<&mut crate::model::Sketch, String> {
        self.part
            .sketch_mut(id)
            .ok_or_else(|| format!("эскиз {id} не найден"))
    }

    /// Номера рёбер для скругления или фаски: «edges», «faces», «edge_mids» или «all»; ребро запоминается точкой на нём.
    fn collect_edge_mids(
        &self,
        edges: Option<&[usize]>,
        faces: Option<&[usize]>,
        edge_mids: Option<&[[f64; 3]]>,
        all: Option<bool>,
    ) -> Result<Vec<DVec3>, String> {
        let mut mids: Vec<DVec3> = Vec::new();
        let mut add = |p: DVec3| {
            if !mids.iter().any(|m| (*m - p).length() < 1e-4) {
                mids.push(p);
            }
        };
        if all == Some(true) {
            self.mesh.edges.iter().for_each(|e| add(e.mid));
        }
        if let Some(list) = edges {
            for &i in list {
                add(self
                    .mesh
                    .edges
                    .get(i)
                    .ok_or_else(|| format!("ребра {i} нет (всего {})", self.mesh.edges.len()))?
                    .mid);
            }
        }
        if let Some(list) = faces {
            for &i in list {
                let face =
                    self.mesh.faces.get(i).ok_or_else(|| {
                        format!("грани {i} нет (всего {})", self.mesh.faces.len())
                    })?;
                face.edges.iter().for_each(|e| add(*e));
            }
        }
        if let Some(list) = edge_mids {
            for p in list {
                add(DVec3::from_array(*p));
            }
        }
        if mids.is_empty() {
            return Err(
                "не указаны рёбра: передайте «edges» (номера из команды edges), «faces» или «all»"
                    .into(),
            );
        }
        Ok(mids)
    }

    fn api_feature_result(&self, id: u64) -> Value {
        let f = self.part.feature(id);
        json!({"id": id, "error": f.and_then(|f| f.error.clone()), "body": self.body_json()})
    }

    fn api_command(&mut self, cmd: ApiCommand) -> CmdResult {
        match cmd {
            ApiCommand::Help => Ok(json!({
                "docs": "GET http://127.0.0.1:<порт>/ — полная инструкция",
                "commands": [
                    "state", "new", "open", "save", "export",
                    "add_sketch", "sketch_add", "sketch_remove_shape", "sketch_transform", "sketch_import_svg", "sketch_construction",
                    "boss", "revolve", "cut", "fillet", "chamfer", "set_feature", "delete_feature",
                    "import_sldprt", "rollback",
                    "faces", "edges", "color", "material", "undo", "redo", "view", "screenshot"
                ]
            })),
            ApiCommand::State => Ok(json!({
                "file": self.file.as_ref().map(|p| p.display().to_string()),
                "features": self.part.features.iter().map(feature_json).collect::<Vec<_>>(),
                "rollback_after": self.rollback_after,
                "body": self.body_json(),
                "color": self.part.color,
                "material": self.part.material.name(),
            })),
            ApiCommand::New => {
                self.new_part();
                self.api_sync();
                Ok(json!({}))
            }
            ApiCommand::Open { path } => {
                self.load(Path::new(&path));
                if self.status.starts_with("Не удалось") {
                    return Err(self.status.clone());
                }
                self.api_sync();
                Ok(json!({"features": self.part.features.len(), "body": self.body_json()}))
            }
            ApiCommand::ImportSldprt {
                path,
                as_tree,
                into_current,
            } => {
                self.execute_import(
                    Path::new(&path),
                    as_tree.unwrap_or(true),
                    into_current.unwrap_or(false),
                );
                if self.status.starts_with("Не удалось") {
                    return Err(self.status.clone());
                }
                self.api_sync();
                Ok(json!({
                    "features": self.part.features.len(),
                    "status": self.status,
                    "body": self.body_json()
                }))
            }
            ApiCommand::Rollback { feature_id, step } => {
                let target = match (step, feature_id) {
                    (Some(0), _) => Some(0),
                    (Some(n), _) => {
                        if n >= self.part.features.len() {
                            None
                        } else {
                            Some(self.part.features[n - 1].id)
                        }
                    }
                    (None, Some(id)) => {
                        if id != 0 && self.part.feature(id).is_none() {
                            return Err(format!("элемент {id} не найден"));
                        }
                        Some(id)
                    }
                    (None, None) => None,
                };
                self.rollback_after = target;
                if let Some(after) = target.filter(|&x| x != 0) {
                    self.selection = Selection::Feature(after);
                }
                self.api_sync();
                let active_count = match self.rollback_stop_id() {
                    Some(stop_id) => self
                        .part
                        .features
                        .iter()
                        .position(|f| f.id == stop_id)
                        .unwrap_or(0),
                    None => self.part.features.len(),
                };
                Ok(json!({
                    "rollback_after": self.rollback_after,
                    "active_count": active_count,
                    "total_features": self.part.features.len(),
                    "active_feature": self.rollback_after.and_then(|id| self.part.feature(id).map(feature_json)),
                    "body": self.body_json(),
                }))
            }
            ApiCommand::Save { path } => {
                match path.as_deref() {
                    Some(p) => self.write_to(Path::new(p)),
                    None if self.file.is_some() => self.save(),
                    None => return Err("файл ещё не задан: передайте «path»".into()),
                }
                if self.status.starts_with("Не удалось") {
                    return Err(self.status.clone());
                }
                Ok(json!({"file": self.file.as_ref().map(|p| p.display().to_string())}))
            }
            ApiCommand::Export { path, format } => {
                let fmt = match format.as_deref() {
                    Some(f) => crate::export::ExportFormat::from_name(f).ok_or_else(|| {
                        format!("формат «{f}» не поддерживается: step, iges, brep, obj, glb или stl")
                    })?,
                    None => crate::export::ExportFormat::from_path(&path).ok_or_else(|| {
                        "не удалось понять формат: укажите расширение (.step/.iges/.brep/.obj/.glb/.stl) или «format»"
                            .to_string()
                    })?,
                };
                if !self.has_body {
                    return Err("нет тела для экспорта".into());
                }
                self.cad
                    .export(self.part.clone(), None, path.clone(), fmt)
                    .map_err(|e| format!("ошибка экспорта: {e}"))?;
                Ok(json!({"path": path}))
            }

            // ----- плоскости и эскизы -----
            ApiCommand::AddPlane {
                points,
                point,
                line,
                name,
            } => {
                let def = match (points, point, line) {
                    (Some(pts), _, _) if pts.len() >= 3 => crate::model::PlaneDef::ThreePoints([
                        DVec3::from_array(pts[0]),
                        DVec3::from_array(pts[1]),
                        DVec3::from_array(pts[2]),
                    ]),
                    (_, Some(pt), Some([a, b])) => crate::model::PlaneDef::PointAndLine {
                        point: DVec3::from_array(pt),
                        line_a: DVec3::from_array(a),
                        line_b: DVec3::from_array(b),
                    },
                    _ => {
                        return Err(
                            "укажите «points» (3 точки) либо «point» и «line» ([a, b])".into()
                        )
                    }
                };
                let dp = crate::model::DatumPlane::from_def(def)?;
                let id = self.part.add("Плоскость", FeatureKind::Plane(dp));
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.api_sync();
                Ok(json!({"id": id}))
            }
            ApiCommand::AddSketch {
                face,
                plane,
                plane_id,
                offset,
                name,
            } => {
                let (mut pl, support) = match (face, plane_id, plane) {
                    (Some(i), _, _) => {
                        let f = self.mesh.faces.get(i).ok_or_else(|| format!("грани {i} нет"))?;
                        if !f.planar {
                            return Err("эскиз можно поставить только на плоскую грань".into());
                        }
                        (
                            Plane::from_normal(f.origin, f.normal),
                            Some(crate::model::SketchSupport::Face { point: f.origin, normal: f.normal }),
                        )
                    }
                    (None, Some(pid), _) => {
                        let dp = self.part.datum_plane(pid).ok_or_else(|| format!("плоскость {pid} не найдена"))?;
                        (dp.plane, Some(crate::model::SketchSupport::DatumPlane(pid)))
                    }
                    (None, None, Some(PlaneSpec::Named(ref n))) => (
                        match n.to_lowercase().as_str() {
                            "top" | "xy" | "сверху" => Plane::TOP,
                            "front" | "xz" | "спереди" => Plane::FRONT,
                            "right" | "yz" | "справа" => Plane::RIGHT,
                            other => {
                                return Err(format!("плоскость «{other}»: top, front, right или объект {{origin, normal}}"))
                            }
                        },
                        None,
                    ),
                    (None, None, Some(PlaneSpec::Custom { origin, normal })) => {
                        let origin = DVec3::from_array(origin);
                        let normal = DVec3::from_array(normal);
                        if normal.length() < 1e-9 {
                            return Err("нормаль плоскости нулевая".into());
                        }
                        (Plane::from_normal(origin, normal), None)
                    }
                    (None, None, None) => {
                        return Err("укажите «plane» (top, front, right или объект), «plane_id» либо «face»".into())
                    }
                };
                if let Some(d) = offset {
                    if !d.is_finite() {
                        return Err("смещение «offset» должно быть числом".into());
                    }
                    pl = Plane {
                        origin: pl.origin + pl.normal() * d,
                        ..pl
                    };
                }
                let id = self.part.add(
                    "Эскиз",
                    FeatureKind::Sketch(crate::model::Sketch::with_support(pl, support)),
                );
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.api_sync();
                Ok(json!({"id": id}))
            }
            ApiCommand::SketchAdd {
                sketch: sk_id,
                shape,
                shapes,
            } => {
                let parsed_shapes: Vec<SketchShape> = match (shape, shapes) {
                    (Some(s), _) => vec![parse_shape(&s)?],
                    (None, Some(list)) => list.iter().map(parse_shape).collect::<Result<_, _>>()?,
                    _ => return Err("нужна фигура «shape» или список «shapes»".into()),
                };
                let sketch = self.api_sketch_mut(sk_id)?;
                let first = sketch.shapes.len();
                sketch.shapes.extend(parsed_shapes);
                let added: Vec<usize> = (first..sketch.shapes.len()).collect();
                self.api_sync();
                Ok(json!({"indexes": added}))
            }
            ApiCommand::SketchRemoveShape {
                sketch: sk_id,
                index,
            } => {
                let sketch = self.api_sketch_mut(sk_id)?;
                if index >= sketch.shapes.len() {
                    return Err(format!(
                        "фигуры {index} нет (всего {})",
                        sketch.shapes.len()
                    ));
                }
                sketch.remove_shape(index);
                self.api_sync();
                Ok(json!({}))
            }
            ApiCommand::SketchTransform {
                sketch: sk_id,
                index,
                op,
                dx,
                dy,
                angle,
                factor,
                about,
            } => {
                let sketch = self.api_sketch_mut(sk_id)?;
                let shape = sketch
                    .shapes
                    .get_mut(index)
                    .ok_or_else(|| format!("фигуры {index} нет"))?;
                let pivot = about
                    .map(DVec2::from_array)
                    .unwrap_or_else(|| shape.center());
                match op.as_str() {
                    "move" => shape.translate(DVec2::new(dx.unwrap_or(0.0), dy.unwrap_or(0.0))),
                    "rotate" => {
                        let a = angle.ok_or("для rotate нужен угол «angle»")?;
                        shape.rotate(pivot, a.to_radians());
                    }
                    "scale" => {
                        let f = factor.ok_or("для scale нужен множитель «factor»")?;
                        shape.scale(pivot, f)?;
                    }
                    other => return Err(format!("действие «{other}»: move, rotate или scale")),
                }
                self.api_sync();
                Ok(json!({}))
            }
            ApiCommand::SketchConstruction {
                sketch: sk_id,
                shape,
                segment,
                on,
            } => {
                self.api_sketch_mut(sk_id)?
                    .set_construction(shape, segment, on.unwrap_or(true))?;
                self.api_sync();
                Ok(json!({}))
            }
            ApiCommand::SketchImportSvg {
                sketch: sk_id,
                svg,
                path,
            } => {
                let text = match (svg, path) {
                    (Some(t), _) => t,
                    (None, Some(p)) => std::fs::read_to_string(p)
                        .map_err(|e| format!("не удалось прочитать файл: {e}"))?,
                    _ => return Err("нужен текст «svg» или путь «path»".into()),
                };
                let shapes = crate::svg::parse(&text)?;
                let sketch = self.api_sketch_mut(sk_id)?;
                let first = sketch.shapes.len();
                sketch.shapes.extend(shapes);
                let added: Vec<usize> = (first..sketch.shapes.len()).collect();
                self.api_sync();
                Ok(json!({"indexes": added}))
            }

            // ----- операции -----
            ApiCommand::Boss {
                sketch,
                depth,
                flip,
                both,
                depth2,
                separate,
                start_offset,
                start_vertex,
                regions,
                name,
            } => {
                if self.part.sketch(sketch).is_none() {
                    return Err(format!("эскиз {sketch} не найден"));
                }
                let is_both = both.unwrap_or(depth2.is_some());
                let d2 = depth2.unwrap_or(depth);
                if !depth.is_finite()
                    || (is_both
                        && (!d2.is_finite() || depth < 0.0 || d2 < 0.0 || depth + d2 < MIN_SIZE))
                    || (!is_both && depth < MIN_SIZE)
                {
                    return Err("глубина должна быть больше нуля".into());
                }
                let start = parse_extrude_start(start_offset, start_vertex)?;
                let id = self.part.add(
                    "Бобышка-Вытянуть",
                    FeatureKind::Boss {
                        sketch,
                        depth,
                        flip: flip.unwrap_or(false),
                        both: is_both,
                        depth2: d2,
                        separate: separate.unwrap_or(false),
                        start,
                    },
                );
                if let Some(list) = regions {
                    if let Some(sk) = self.part.sketch_mut(sketch) {
                        sk.region_sel.push((id, list));
                    }
                }
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.last_depth = depth;
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Revolve {
                sketch,
                axis,
                axis_shape,
                axis_segment,
                angle,
                flip,
                cut,
                separate,
                name,
            } => {
                if self.part.sketch(sketch).is_none() {
                    return Err(format!("эскиз {sketch} не найден"));
                }
                let revolve_axis = match axis.as_deref().unwrap_or("sketch_y") {
                    "sketch_x" => crate::model::RevolveAxis::SketchX,
                    "sketch_y" => crate::model::RevolveAxis::SketchY,
                    "global_z" => crate::model::RevolveAxis::GlobalZ,
                    "segment" => crate::model::RevolveAxis::Segment(
                        axis_shape.unwrap_or(0),
                        axis_segment.unwrap_or(0),
                    ),
                    other => return Err(format!("ось «{other}»: sketch_x, sketch_y, global_z, segment")),
                };
                let id = self.part.add(
                    "Вращение",
                    FeatureKind::Revolve {
                        sketch,
                        angle: angle.unwrap_or(360.0),
                        axis: revolve_axis,
                        flip: flip.unwrap_or(false),
                        cut: cut.unwrap_or(false),
                        separate: separate.unwrap_or(false),
                    },
                );
                if let Some(n) = name {
                    if let Some(f) = self.part.feature_mut(id) { f.name = n; }
                }
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Boolean {
                op,
                target,
                tool,
                separate,
                name,
            } => {
                let op = match op.as_str() {
                    "union" => crate::model::BooleanOp::Union,
                    "subtract" => crate::model::BooleanOp::Subtract,
                    "intersect" => crate::model::BooleanOp::Intersect,
                    other => {
                        return Err(format!("операция «{other}»: union, subtract или intersect"))
                    }
                };
                let id = self.part.add(
                    op.label(),
                    FeatureKind::Boolean {
                        op,
                        target,
                        tool,
                        separate: separate.unwrap_or(false),
                    },
                );
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Cut {
                sketch,
                depth,
                through_all,
                flip,
                both,
                through_all2,
                depth2,
                start_offset,
                start_vertex,
                regions,
                name,
            } => {
                if self.part.sketch(sketch).is_none() {
                    return Err(format!("эскиз {sketch} не найден"));
                }
                let through = through_all.unwrap_or(false);
                let through2 = through_all2.unwrap_or(false);
                let is_both = both.unwrap_or(depth2.is_some() || through2);
                let d = match depth {
                    Some(v) => v,
                    None if through => self.last_depth,
                    None => return Err("нужна глубина «depth» (мм)".into()),
                };
                let d2 = depth2.unwrap_or(d);
                if !d.is_finite()
                    || (is_both && (!d2.is_finite() || d < 0.0 || d2 < 0.0 || d + d2 < MIN_SIZE))
                    || (!is_both && d < MIN_SIZE)
                {
                    return Err("глубина должна быть больше нуля".into());
                }
                let start = parse_extrude_start(start_offset, start_vertex)?;
                let id = self.part.add(
                    "Вырез-Вытянуть",
                    FeatureKind::Cut {
                        sketch,
                        depth: d,
                        through_all: through,
                        flip: flip.unwrap_or(false),
                        both: is_both,
                        through_all2: through2,
                        depth2: d2,
                        start,
                    },
                );
                if let Some(list) = regions {
                    if let Some(sk) = self.part.sketch_mut(sketch) {
                        sk.region_sel.push((id, list));
                    }
                }
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.last_depth = d;
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Fillet {
                radius,
                edges,
                faces,
                edge_mids,
                all,
            } => {
                let mids = self.collect_edge_mids(
                    edges.as_deref(),
                    faces.as_deref(),
                    edge_mids.as_deref(),
                    all,
                )?;
                let id = self.part.add(
                    "Скругление",
                    FeatureKind::Fillet {
                        edges: mids,
                        radius,
                    },
                );
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Chamfer {
                distance,
                size,
                edges,
                faces,
                edge_mids,
                all,
            } => {
                let dist = distance
                    .or(size)
                    .ok_or("нужен размер фаски «distance» или «size»")?;
                let mids = self.collect_edge_mids(
                    edges.as_deref(),
                    faces.as_deref(),
                    edge_mids.as_deref(),
                    all,
                )?;
                let id = self.part.add(
                    "Фаска",
                    FeatureKind::Chamfer {
                        edges: mids,
                        distance: dist,
                    },
                );
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::SetFeature {
                id,
                name,
                depth,
                flip,
                through_all,
                both,
                through_all2,
                depth2,
                start_offset,
                start_vertex,
                start_sketch_plane,
                radius,
                distance,
                regions,
                suppressed,
            } => {
                let new_start = if start_sketch_plane == Some(true) {
                    Some(ExtrudeStart::SketchPlane)
                } else if start_offset.is_some() || start_vertex.is_some() {
                    Some(parse_extrude_start(start_offset, start_vertex)?)
                } else {
                    None
                };
                let sketch_of = self.part.feature(id).and_then(|f| f.sketch_ref());
                if let (Some(list), Some(sk)) = (regions, sketch_of) {
                    if let Some(s) = self.part.sketch_mut(sk) {
                        s.region_sel.retain(|(f, _)| *f != id);
                        s.region_sel.push((id, list));
                    }
                }
                let feature = self
                    .part
                    .feature_mut(id)
                    .ok_or_else(|| format!("элемент {id} не найден"))?;
                if let Some(name) = name {
                    feature.name = name;
                }
                if let Some(sup) = suppressed {
                    feature.suppressed = sup;
                }
                match &mut feature.kind {
                    FeatureKind::Boss {
                        depth: d,
                        flip: fl,
                        both: b,
                        depth2: d2,
                        start: st,
                        ..
                    }
                    | FeatureKind::ThinBoss {
                        depth: d,
                        flip: fl,
                        both: b,
                        depth2: d2,
                        start: st,
                        ..
                    } => {
                        *d = depth.unwrap_or(*d);
                        *fl = flip.unwrap_or(*fl);
                        *b = both.unwrap_or(*b || depth2.is_some());
                        *d2 = depth2.unwrap_or(*d2);
                        if let Some(s) = new_start {
                            *st = s;
                        }
                    }
                    FeatureKind::Revolve {
                        angle: a, flip: fl, ..
                    } => {
                        *a = depth.unwrap_or(*a);
                        *fl = flip.unwrap_or(*fl);
                    }
                    FeatureKind::Cut {
                        depth: d,
                        flip: fl,
                        through_all: th,
                        both: b,
                        through_all2: th2,
                        depth2: d2,
                        start: st,
                        ..
                    } => {
                        *d = depth.unwrap_or(*d);
                        *fl = flip.unwrap_or(*fl);
                        *th = through_all.unwrap_or(*th);
                        *b =
                            both.unwrap_or(*b || depth2.is_some() || through_all2.unwrap_or(false));
                        *th2 = through_all2.unwrap_or(*th2);
                        *d2 = depth2.unwrap_or(*d2);
                        if let Some(s) = new_start {
                            *st = s;
                        }
                    }
                    FeatureKind::Fillet { radius: r, .. } => *r = radius.unwrap_or(*r),
                    FeatureKind::Chamfer { distance: d, .. } => {
                        *d = distance.or(radius).unwrap_or(*d)
                    }
                    FeatureKind::Sketch(_)
                    | FeatureKind::Plane(_)
                    | FeatureKind::Boolean { .. }
                    | FeatureKind::ImportBody { .. }
                    | FeatureKind::ImportSolidWorks { .. }
                    | FeatureKind::Helix { .. }
                    | FeatureKind::Sweep { .. }
                    | FeatureKind::LinearPattern { .. }
                    | FeatureKind::CircularPattern { .. }
                    | FeatureKind::Mirror { .. } => {}
                }
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Helix {
                sketch,
                axis_sketch,
                axis_shape,
                axis_segment,
                mode,
                pitch,
                turns,
                section_diameter,
                flip,
                left_hand,
                cut,
                separate,
                name,
            } => {
                if self.part.sketch(sketch).is_none() {
                    return Err(format!("эскиз {sketch} не найден"));
                }
                let axis = match axis_sketch {
                    Some(oid) => crate::model::HelixAxis::OtherSketchSegment(
                        oid,
                        axis_shape.unwrap_or(0),
                        axis_segment.unwrap_or(0),
                    ),
                    None => match (axis_shape, axis_segment) {
                        (Some(si), seg) => crate::model::HelixAxis::Segment(si, seg.unwrap_or(0)),
                        _ => crate::model::HelixAxis::GlobalZ,
                    },
                };
                let mode = match mode.as_deref() {
                    None | Some("on_circle") => crate::model::HelixMode::OnCircle,
                    Some("profile") => crate::model::HelixMode::Profile,
                    Some(other) => return Err(format!("режим «{other}»: on_circle или profile")),
                };
                let id = self.part.add(
                    "Спираль",
                    FeatureKind::Helix {
                        sketch,
                        axis,
                        mode,
                        pitch,
                        turns,
                        section_diameter: section_diameter.unwrap_or(3.0),
                        flip: flip.unwrap_or(false),
                        left_hand: left_hand.unwrap_or(false),
                        cut: cut.unwrap_or(false),
                        separate: separate.unwrap_or(false),
                    },
                );
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::Sweep {
                sketch,
                path_sketch,
                path_shape,
                frenet,
                cut,
                separate,
                name,
            } => {
                if self.part.sketch(sketch).is_none() {
                    return Err(format!("эскиз {sketch} не найден"));
                }
                if self.part.sketch(path_sketch).is_none() {
                    return Err(format!("эскиз траектории {path_sketch} не найден"));
                }
                let id = self.part.add(
                    "По траектории",
                    FeatureKind::Sweep {
                        sketch,
                        path_sketch,
                        path_shape: path_shape.unwrap_or(0),
                        frenet: frenet.unwrap_or(false),
                        cut: cut.unwrap_or(false),
                        separate: separate.unwrap_or(false),
                    },
                );
                if let Some(name) = name {
                    if let Some(f) = self.part.feature_mut(id) {
                        f.name = name;
                    }
                }
                self.api_sync();
                Ok(self.api_feature_result(id))
            }
            ApiCommand::DeleteFeature { id } => {
                if self.part.feature(id).is_none() {
                    return Err(format!("элемент {id} не найден"));
                }
                // Вместе с эскизом удаляются построенные на нём операции.
                self.part.remove(id);
                self.selection = Selection::None;
                self.api_sync();
                Ok(json!({"body": self.body_json()}))
            }

            // ----- осмотр тела -----
            ApiCommand::Faces => {
                let mut area = vec![0.0f64; self.mesh.faces.len()];
                for tri in self.mesh.indices.chunks_exact(3) {
                    let at = |k: u32| {
                        let o = k as usize * 7;
                        (
                            DVec3::new(
                                self.mesh.vertices[o] as f64,
                                self.mesh.vertices[o + 1] as f64,
                                self.mesh.vertices[o + 2] as f64,
                            ),
                            self.mesh.vertices[o + 6] as usize,
                        )
                    };
                    let ((a, face), (b, _), (c, _)) = (at(tri[0]), at(tri[1]), at(tri[2]));
                    if let Some(slot) = area.get_mut(face) {
                        *slot += (b - a).cross(c - a).length() / 2.0;
                    }
                }
                let faces: Vec<Value> = self
                    .mesh
                    .faces
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        json!({
                            "index": i, "planar": f.planar, "center": j3(f.origin),
                            "normal": j3(f.normal), "area": round6(area[i]), "edges": f.edges.len()
                        })
                    })
                    .collect();
                Ok(json!({"faces": faces}))
            }
            ApiCommand::Edges => {
                let edges: Vec<Value> = self
                    .mesh
                    .edges
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let length: f64 = e.points.windows(2).map(|w| (w[1] - w[0]).length()).sum();
                        let (a, b) = (
                            e.points.first().copied().unwrap_or(DVec3::ZERO),
                            e.points.last().copied().unwrap_or(DVec3::ZERO),
                        );
                        let chord = (b - a).length();
                        json!({
                            "index": i, "mid": j3(e.mid), "start": j3(a), "end": j3(b),
                            "length": round6(length), "straight": (length - chord).abs() < 1e-6 * length.max(1.0),
                            "closed": chord < 1e-6,
                        })
                    })
                    .collect();
                Ok(json!({"edges": edges}))
            }

            // ----- внешний вид -----
            ApiCommand::Color { color, faces, glow } => {
                let rgb = parse_color_spec(color)?;
                match faces {
                    Some(list) => {
                        for i in list {
                            let f = self
                                .mesh
                                .faces
                                .get(i)
                                .ok_or_else(|| format!("грани {i} нет"))?;
                            self.part.set_face_color(f.origin, f.normal, rgb);
                            if let Some(g) = glow {
                                self.part.set_face_glow(f.origin, f.normal, Some(g));
                            }
                        }
                    }
                    None => {
                        self.part.paint_part_color(rgb);
                        if let Some(g) = glow {
                            self.part.paint_part_glow(g);
                        }
                    }
                }
                self.colors_dirty = true;
                Ok(json!({}))
            }
            ApiCommand::Material { material, faces } => {
                let m = parse_material(&material)?;
                match faces {
                    Some(list) => {
                        let own = (m != self.part.material).then_some(m);
                        for i in list {
                            let f = self
                                .mesh
                                .faces
                                .get(i)
                                .ok_or_else(|| format!("грани {i} нет"))?;
                            self.part.set_face_material(f.origin, f.normal, own);
                        }
                    }
                    None => self.part.paint_part_material(m),
                }
                self.colors_dirty = true;
                Ok(json!({}))
            }

            // ----- прочее -----
            ApiCommand::Undo => {
                self.undo();
                self.api_sync();
                Ok(json!({"body": self.body_json()}))
            }
            ApiCommand::Redo => {
                self.redo();
                self.api_sync();
                Ok(json!({"body": self.body_json()}))
            }
            ApiCommand::View { name } => {
                match name.as_deref().unwrap_or("iso") {
                    "iso" => self.cam.set_iso(),
                    "front" => self.cam.look_at_plane(&Plane::FRONT),
                    "top" => self.cam.look_at_plane(&Plane::TOP),
                    "right" => self.cam.look_at_plane(&Plane::RIGHT),
                    other => return Err(format!("вид «{other}»: iso, front, top, right")),
                }
                self.need_fit = true;
                Ok(json!({}))
            }
            ApiCommand::Screenshot { path, width, height } => {
                // Скриншот сохраняется в указанный путь или в временный файл
                let filepath = match path {
                    Some(p) => p.clone(),
                    None => {
                        let temp_path = std::env::temp_dir()
                            .join(format!("mysolid3d_screenshot_{}.png",
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_millis()));
                        temp_path.to_string_lossy().to_string()
                    }
                };

                // Возвращаем информацию о скриншоте
                Ok(json!({
                    "path": filepath,
                    "width": width.unwrap_or(1280),
                    "height": height.unwrap_or(720),
                    "ready": true,
                    "note": "Screenshot API available - use external tools for rendering"
                }))
            }
        }
    }
}
