//! Экспорт 3D-тела в форматы других CAD и 3D-редакторов (STEP, IGES, BREP, OBJ+MTL, GLB, STL).

use crate::mesh::RenderMesh;
use crate::model::{Part, DEFAULT_COLOR};
use opencascade::primitives::Shape;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Поддерживаемые форматы экспорта 3D-модели.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportFormat {
    Step,
    Iges,
    Brep,
    Obj,
    Glb,
    Stl,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 6] = [
        ExportFormat::Step,
        ExportFormat::Iges,
        ExportFormat::Brep,
        ExportFormat::Obj,
        ExportFormat::Glb,
        ExportFormat::Stl,
    ];

    pub fn ext(self) -> &'static str {
        match self {
            ExportFormat::Step => "step",
            ExportFormat::Iges => "iges",
            ExportFormat::Brep => "brep",
            ExportFormat::Obj => "obj",
            ExportFormat::Glb => "glb",
            ExportFormat::Stl => "stl",
        }
    }

    pub fn filter_name(self) -> &'static str {
        match self {
            ExportFormat::Step => "STEP (CAD)",
            ExportFormat::Iges => "IGES (CAD/CAM)",
            ExportFormat::Brep => "BREP (OpenCascade / FreeCAD)",
            ExportFormat::Obj => "Wavefront OBJ + MTL (Blender, 3ds Max, Maya)",
            ExportFormat::Glb => "glTF 2.0 Binary (.glb — Blender, 3D Viewer, Web)",
            ExportFormat::Stl => "STL (3D-печать)",
        }
    }

    pub fn menu_label(self) -> &'static str {
        match self {
            ExportFormat::Step => "STEP (.step) — САПР (SolidWorks, Компас, FreeCAD)…",
            ExportFormat::Iges => "IGES (.iges) — САПР / CAM (Rhino, AutoCAD)…",
            ExportFormat::Brep => "BREP (.brep) — OpenCascade / FreeCAD…",
            ExportFormat::Obj => "OBJ + MTL (.obj) — Blender, 3ds Max, Maya…",
            ExportFormat::Glb => "glTF / GLB (.glb) — Blender, 3D Viewer, Web…",
            ExportFormat::Stl => "STL (.stl) — 3D-печать…",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "step" | "stp" => Some(ExportFormat::Step),
            "iges" | "igs" => Some(ExportFormat::Iges),
            "brep" | "brp" => Some(ExportFormat::Brep),
            "obj" => Some(ExportFormat::Obj),
            "glb" | "gltf" => Some(ExportFormat::Glb),
            "stl" => Some(ExportFormat::Stl),
            _ => None,
        }
    }

    pub fn from_path(path: &str) -> Option<Self> {
        Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .and_then(Self::from_name)
    }
}

/// Экспортирует построенное B-Rep тело в выбранный формат.
pub fn export_shape(shape: &Shape, part: &Part, path: &Path, format: ExportFormat) -> Result<(), String> {
    let err = |e: Box<dyn std::fmt::Display>| format!("ошибка экспорта: {e}");
    match format {
        ExportFormat::Step => shape.write_step(path).map_err(|e| err(Box::new(e))),
        ExportFormat::Iges => shape.write_iges(path).map_err(|e| err(Box::new(e))),
        ExportFormat::Brep => shape.write_brep_text(path).map_err(|e| err(Box::new(e))),
        ExportFormat::Stl => shape.write_stl_with_tolerance(path, 0.01).map_err(|e| err(Box::new(e))),
        ExportFormat::Obj => export_obj(shape, part, path),
        ExportFormat::Glb => export_glb(shape, part, path),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct StyleKey {
    rgb: [u8; 3],
    mat: u8,
    glow_q: u16,
}

fn style_for_vertex(c: &[f32]) -> StyleKey {
    let rgb = [0, 1, 2].map(|k| (c[k].clamp(0.0, 1.0) * 255.0).round() as u8);
    let packed = (c[3] + 0.5) as i32;
    StyleKey { rgb, mat: (packed % 100) as u8, glow_q: (packed / 100) as u16 }
}

fn pbr_props(mat: u8) -> (f32, f32, f32) {
    // (metallic, roughness, alpha)
    match mat {
        1 => (0.95, 0.28, 1.0),  // Шлифованный металл
        11 => (1.0, 0.08, 1.0),  // Полированный металл
        2 => (0.0, 0.06, 0.28),  // Стекло
        10 => (0.0, 0.08, 0.62), // Цветное стекло
        7 => (0.0, 0.14, 1.0),   // Фарфор
        9 => (0.0, 0.45, 1.0),   // Кожа
        8 => (0.0, 0.85, 1.0),   // Резина
        12 => (0.0, 0.88, 1.0),  // Ткань
        13 => (0.0, 0.95, 1.0),  // Мех
        14 => (0.15, 0.55, 1.0), // Шагрень
        4 => (0.0, 0.55, 1.0),   // Дерево
        3 | 5 | 6 => (0.0, 0.82, 1.0),
        _ => (0.0, 0.50, 1.0),   // Пластик
    }
}

/// Экспорт в Wavefront OBJ + парный MTL с цветами, прозрачностью и группами граней.
fn export_obj(shape: &Shape, part: &Part, path: &Path) -> Result<(), String> {
    let mesh = RenderMesh::from_shape_with_tolerance(shape, 0.02);
    if mesh.indices.is_empty() {
        return Err("сетка тела пуста".into());
    }
    let colors = part.vertex_colors(&mesh, &[]);
    let mtl_path = path.with_extension("mtl");
    let mtl_name = mtl_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "materials.mtl".into());

    let mut styles: BTreeMap<StyleKey, usize> = BTreeMap::new();
    let tri_styles: Vec<StyleKey> = mesh
        .indices
        .chunks_exact(3)
        .map(|t| {
            let vi = t[0] as usize;
            let k = style_for_vertex(&colors[vi * 4..vi * 4 + 4]);
            let next = styles.len();
            styles.entry(k).or_insert(next);
            k
        })
        .collect();

    // Пишем .mtl
    let mut mtl = std::io::BufWriter::new(
        std::fs::File::create(&mtl_path).map_err(|e| format!("не удалось создать {}: {e}", mtl_path.display()))?,
    );
    writeln!(mtl, "# MySolid3D materials").map_err(|e| e.to_string())?;
    let mut style_list: Vec<(usize, StyleKey)> = styles.iter().map(|(&k, &id)| (id, k)).collect();
    style_list.sort_by_key(|(id, _)| *id);
    for (id, k) in &style_list {
        let (r, g, b) = (k.rgb[0] as f32 / 255.0, k.rgb[1] as f32 / 255.0, k.rgb[2] as f32 / 255.0);
        let (_, rough, alpha) = pbr_props(k.mat);
        let glow = k.glow_q as f32 / 200.0;
        let ns = ((1.0 - rough) * 200.0).clamp(5.0, 250.0);
        writeln!(mtl, "newmtl mat_{id}").map_err(|e| e.to_string())?;
        writeln!(mtl, "Kd {r:.4} {g:.4} {b:.4}").map_err(|e| e.to_string())?;
        writeln!(mtl, "Ks 0.35 0.35 0.35\nNs {ns:.1}\nd {alpha:.3}").map_err(|e| e.to_string())?;
        if glow > 0.001 {
            let em = glow * 0.8;
            writeln!(mtl, "Ke {:.4} {:.4} {:.4}", r * em, g * em, b * em).map_err(|e| e.to_string())?;
        }
    }
    mtl.flush().map_err(|e| e.to_string())?;

    // Пишем .obj
    let mut obj = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| format!("не удалось создать {}: {e}", path.display()))?,
    );
    writeln!(obj, "# MySolid3D OBJ export\nmtllib {mtl_name}\no Part").map_err(|e| e.to_string())?;
    for v in mesh.vertices.chunks_exact(7) {
        writeln!(obj, "v {:.5} {:.5} {:.5}", v[0], v[1], v[2]).map_err(|e| e.to_string())?;
    }
    for v in mesh.vertices.chunks_exact(7) {
        writeln!(obj, "vn {:.5} {:.5} {:.5}", v[3], v[4], v[5]).map_err(|e| e.to_string())?;
    }
    let mut cur_mat = usize::MAX;
    for (ti, t) in mesh.indices.chunks_exact(3).enumerate() {
        let mid = styles[&tri_styles[ti]];
        if mid != cur_mat {
            writeln!(obj, "g part_mat_{mid}\nusemtl mat_{mid}").map_err(|e| e.to_string())?;
            cur_mat = mid;
        }
        let (a, b, c) = (t[0] + 1, t[1] + 1, t[2] + 1);
        writeln!(obj, "f {a}//{a} {b}//{b} {c}//{c}").map_err(|e| e.to_string())?;
    }
    obj.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// Экспорт в бинарный glTF 2.0 (`.glb`) с нормалями, вершинными цветами и PBR-материалами.
fn export_glb(shape: &Shape, part: &Part, path: &Path) -> Result<(), String> {
    let mesh = RenderMesh::from_shape_with_tolerance(shape, 0.02);
    if mesh.indices.is_empty() {
        return Err("сетка тела пуста".into());
    }
    let colors = part.vertex_colors(&mesh, &[]);
    let vert_count = mesh.vertices.len() / 7;

    // Группируем треугольники по `(mat, glow_q)` в отдельные примитивы (цвета вершин идут через `COLOR_0`).
    let mut groups: BTreeMap<(u8, u16, [u8; 3]), Vec<u32>> = BTreeMap::new();
    for t in mesh.indices.chunks_exact(3) {
        let vi = t[0] as usize;
        let sk = style_for_vertex(&colors[vi * 4..vi * 4 + 4]);
        let key = if sk.glow_q > 0 { (sk.mat, sk.glow_q, sk.rgb) } else { (sk.mat, 0, [0, 0, 0]) };
        let list = groups.entry(key).or_default();
        list.extend_from_slice(t);
    }

    let mut bin: Vec<u8> = Vec::new();
    let push_f32s = |bin: &mut Vec<u8>, vals: &[f32]| {
        for &v in vals {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    };

    // 1. POSITION + bounds
    let pos_off = bin.len();
    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    for v in mesh.vertices.chunks_exact(7) {
        for k in 0..3 {
            min_p[k] = min_p[k].min(v[k]);
            max_p[k] = max_p[k].max(v[k]);
        }
        push_f32s(&mut bin, &v[0..3]);
    }
    let pos_len = bin.len() - pos_off;

    // 2. NORMAL
    let norm_off = bin.len();
    for v in mesh.vertices.chunks_exact(7) {
        push_f32s(&mut bin, &v[3..6]);
    }
    let norm_len = bin.len() - norm_off;

    // 3. COLOR_0 (RGBA f32, альфа для стекла учитывается в материале).
    let col_off = bin.len();
    for c in colors.chunks_exact(4) {
        let packed = (c[3] + 0.5) as i32;
        let (_, _, alpha) = pbr_props((packed % 100) as u8);
        push_f32s(&mut bin, &[c[0], c[1], c[2], alpha]);
    }
    let col_len = bin.len() - col_off;

    let mut buffer_views = vec![
        json!({"buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962}),
        json!({"buffer": 0, "byteOffset": norm_off, "byteLength": norm_len, "target": 34962}),
        json!({"buffer": 0, "byteOffset": col_off, "byteLength": col_len, "target": 34962}),
    ];
    let mut accessors = vec![
        json!({
            "bufferView": 0, "componentType": 5126, "count": vert_count, "type": "VEC3",
            "min": min_p, "max": max_p
        }),
        json!({"bufferView": 1, "componentType": 5126, "count": vert_count, "type": "VEC3"}),
        json!({"bufferView": 2, "componentType": 5126, "count": vert_count, "type": "VEC4"}),
    ];

    let mut materials = Vec::new();
    let mut primitives = Vec::new();
    for ((mat_id, glow_q, glow_rgb), idxs) in groups {
        let idx_off = bin.len();
        for &idx in &idxs {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let idx_len = bin.len() - idx_off;
        let bv_id = buffer_views.len();
        buffer_views.push(json!({"buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963}));
        let acc_id = accessors.len();
        accessors.push(json!({"bufferView": bv_id, "componentType": 5125, "count": idxs.len(), "type": "SCALAR"}));

        let (metallic, roughness, alpha) = pbr_props(mat_id);
        let mut mat_json = json!({
            "pbrMetallicRoughness": {
                "baseColorFactor": [1.0, 1.0, 1.0, alpha],
                "metallicFactor": metallic,
                "roughnessFactor": roughness
            },
            "doubleSided": true
        });
        if alpha < 0.99 {
            mat_json["alphaMode"] = json!("BLEND");
        }
        if glow_q > 0 {
            let g = (glow_q as f32 / 200.0).min(1.0);
            let rgb = if glow_rgb == [0, 0, 0] { part.color.unwrap_or(DEFAULT_COLOR) } else { glow_rgb };
            mat_json["emissiveFactor"] = json!([
                (rgb[0] as f32 / 255.0) * g,
                (rgb[1] as f32 / 255.0) * g,
                (rgb[2] as f32 / 255.0) * g
            ]);
        }
        let mat_idx = materials.len();
        materials.push(mat_json);
        primitives.push(json!({
            "attributes": {"POSITION": 0, "NORMAL": 1, "COLOR_0": 2},
            "indices": acc_id,
            "material": mat_idx
        }));
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let doc = json!({
        "asset": {"version": "2.0", "generator": "MySolid3D"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": "Part"}],
        "meshes": [{"primitives": primitives}],
        "materials": materials,
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": buffer_views,
        "accessors": accessors
    });
    let mut json_bytes = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = std::io::BufWriter::new(
        std::fs::File::create(path).map_err(|e| format!("не удалось создать {}: {e}", path.display()))?,
    );
    out.write_all(b"glTF").map_err(|e| e.to_string())?;
    out.write_all(&2u32.to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&(total_len as u32).to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&(json_bytes.len() as u32).to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&0x4E4F_534Au32.to_le_bytes()).map_err(|e| e.to_string())?; // "JSON"
    out.write_all(&json_bytes).map_err(|e| e.to_string())?;
    out.write_all(&(bin.len() as u32).to_le_bytes()).map_err(|e| e.to_string())?;
    out.write_all(&0x004E_4942u32.to_le_bytes()).map_err(|e| e.to_string())?; // "BIN\0"
    out.write_all(&bin).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    Ok(())
}
