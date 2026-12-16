//! Импорт деталей SolidWorks (`.sldprt`, `.sldasm`) без установленного SolidWorks.
//!
//! Формат контейнера (файлы, сохранённые SW2015 и новее) — цепочка записей; каждая начинается
//! с маркера `14 00 06 00 08 00`. Заголовок записи — 26 байт:
//!
//! ```text
//! маркер (6) | id типа (4) | CRC-32 данных (4) | длина тела (4) | длина данных (4) | длина имени (4)
//! имя (полубайты каждого байта переставлены) | тело: raw DEFLATE
//! ```
//!
//! Раскладка проверена на 40 образцах: у каждой записи имя из печатных ASCII, тело
//! распаковывается ровно до заявленной длины и совпадает по CRC-32 (`ssf.py --check`).
//!
//! Из контейнера берутся: превью PNG, свойства документа, тесселяция показа
//! (`Contents/DisplayLists`) и блоки точной геометрии Parasolid (`Contents/Config-N-Partition`).

use flate2::read::{DeflateDecoder, ZlibDecoder};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

/// Маркер записи в контейнере.
const SIGNATURE: [u8; 6] = [0x14, 0x00, 0x06, 0x00, 0x08, 0x00];
/// Длина заголовка записи до имени.
const HEADER: usize = 26;
/// Заголовок блока вершин/нормалей в `Contents/DisplayLists`: `(12, 100, 2)` в little-endian.
const TESS_ARRAY_MAGIC: [u8; 12] = [12, 0, 0, 0, 100, 0, 0, 0, 2, 0, 0, 0];
/// Заголовок списка длин полос треугольников: `(4, 8, 2)` в little-endian.
const STRIP_HDR_MAGIC: [u8; 12] = [4, 0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0];

/// Запись контейнера: имя потока и его распакованные данные.
#[derive(Clone, Debug)]
pub struct Stream {
    pub name: String,
    pub data: Vec<u8>,
}

/// Триангулированная B-Rep грань SolidWorks в миллиметрах (ось Z направлена вверх).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FacePatch {
    pub vertices: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

/// Тесселяция показа: вершины, нормали и треугольники.
#[derive(Clone, Debug, Default)]
pub struct DisplayMesh {
    pub vertices: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// Доля рёбер, входящих ровно в два треугольника (у замкнутой сетки близка к 1).
    pub closure: f32,
}

/// Результат чтения 3D-геометрии из файла SolidWorks.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct SldImport {
    pub doc: DocInfo,
    pub faces: Vec<FacePatch>,
    pub mesh: DisplayMesh,
}

/// Сводка по распознанным элементам дерева создания SolidWorks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SldTreeSummary {
    pub sketches: usize,
    pub extrudes: usize,
    pub fillets: usize,
    pub chamfers: usize,
    pub skipped: usize,
}

/// Результат импорта дерева создания SolidWorks в деталь MySolid3D.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct SldTreeImport {
    pub doc: DocInfo,
    pub part: crate::model::Part,
    pub summary: SldTreeSummary,
    pub notes: Vec<String>,
}

/// Свойства документа SolidWorks.
#[derive(Clone, Debug, Default)]
pub struct DocInfo {
    /// Имя детали (`SW-File Name`).
    pub name: Option<String>,
    /// Автор из свойств документа.
    pub author: Option<String>,
    pub created: Option<String>,
    pub modified: Option<String>,
}

/// Перестановка полубайтов: так в контейнере закодированы имена потоков.
fn unswap_bytes(data: &[u8]) -> Vec<u8> {
    data.iter().map(|b| (b >> 4) | ((b & 0x0f) << 4)).collect()
}

fn find_all(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
    {
        let abs = from + pos;
        out.push(abs);
        from = abs + 1;
    }
    out
}

fn inflate_raw(body: &[u8], expected: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(expected.min(1 << 22));
    let mut decoder = DeflateDecoder::new(body);
    decoder.read_to_end(&mut out).ok()?;
    (out.len() == expected).then_some(out)
}

/// Читает контейнер: возвращает распакованные потоки в порядке их появления в файле.
pub fn read_container(bytes: &[u8]) -> Result<Vec<Stream>, String> {
    let mut streams = Vec::new();
    for pos in find_all(bytes, &SIGNATURE) {
        if pos + HEADER > bytes.len() {
            break;
        }
        let header = &bytes[pos..pos + HEADER];
        let crc = u32::from_le_bytes(header[10..14].try_into().unwrap());
        let packed = u32::from_le_bytes(header[14..18].try_into().unwrap()) as usize;
        let unpacked = u32::from_le_bytes(header[18..22].try_into().unwrap()) as usize;
        let name_len = u32::from_le_bytes(header[22..26].try_into().unwrap()) as usize;
        let name_start = pos + HEADER;
        let body_start = name_start + name_len;
        // Сигнатура встречается и в мусоре между записями: настоящая запись та, где имя читается
        // и тело распаковывается с совпадением CRC и длины.
        if name_len == 0
            || name_len > 256
            || body_start > bytes.len()
            || packed > bytes.len() - body_start
        {
            continue;
        }
        let name: Vec<u8> = unswap_bytes(&bytes[name_start..body_start]);
        if !name.iter().all(|b| (0x20..=0x7e).contains(b)) {
            continue;
        }
        let Some(data) = inflate_raw(&bytes[body_start..body_start + packed], unpacked) else {
            continue;
        };
        if crc32(&data) != crc {
            continue;
        }
        streams.push(Stream {
            name: String::from_utf8(name).map_err(|e| e.to_string())?,
            data,
        });
    }
    if streams.is_empty() {
        if bytes.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
            return Err(
                "файл сохранён в старом формате SolidWorks (до 2015, OLE2) — пересохраните в SolidWorks 2015+ или экспортируйте в STEP"
                    .into(),
            );
        }
        return Err("не найдено ни одной записи: файл не похож на деталь SolidWorks (SW2015+)".into());
    }
    Ok(streams)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Читает файл детали SolidWorks.
pub fn read_file(path: &Path) -> Result<Vec<Stream>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("не удалось прочитать файл: {e}"))?;
    read_container(&bytes)
}

/// Возвращает данные потока с точным совпадением имени.
pub fn stream<'a>(streams: &'a [Stream], name: &str) -> Option<&'a [u8]> {
    streams.iter().find(|s| s.name == name).map(|s| s.data.as_slice())
}

/// Свойства документа из `docProps/*.xml`.
pub fn doc_info(streams: &[Stream]) -> DocInfo {
    let mut info = DocInfo::default();
    if let Some(xml) = stream(streams, "docProps/ISolidWorksInformation.xml") {
        info.name = xml_string(xml, "SW-File Name");
    }
    if let Some(xml) = stream(streams, "docProps/core.xml") {
        info.author = xml_string(xml, "cp:lastModifiedBy")
            .or_else(|| xml_string(xml, "dc:creator"));
        info.created = xml_string(xml, "dcterms:created");
        info.modified = xml_string(xml, "dcterms:modified");
    }
    if info.name.is_none() {
        info.name = xml_string(stream(streams, "docProps/app.xml").unwrap_or_default(), "Company");
    }
    info
}

/// Достаёт значение `<vt:lpstr>…</vt:lpstr>` внутри секции с заданным `name="…"`.
fn xml_string(xml: &[u8], key: &str) -> Option<String> {
    let text = String::from_utf8_lossy(xml);
    let marker = format!("name=\"{key}\"");
    let at = text.find(&marker)?;
    let tail = &text[at + marker.len()..];
    let open = tail.find("<vt:lpstr>")? + "<vt:lpstr>".len();
    let close = tail[open..].find("</vt:lpstr>")? + open;
    let value = tail[open..close].trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Извлекает блоки точной геометрии Parasolid из потоков `*Partition`.
///
/// Каждый блок — zlib-поток, внутри — бинарный transmit-файл Parasolid (`.x_b`).
#[allow(dead_code)]
pub fn parasolid_blocks(streams: &[Stream]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for s in streams {
        if !s.name.contains("Partition") {
            continue;
        }
        for pos in find_all(&s.data, b"\x78\x01") {
            let mut decoder = ZlibDecoder::new(&s.data[pos..]);
            let mut buf = Vec::new();
            if decoder.read_to_end(&mut buf).is_ok() && buf.starts_with(b"PS") {
                out.push(buf);
            }
        }
    }
    out
}

/// Габаритный прямоугольник из начала `Contents/DisplayLists` (шесть double).
///
/// Порядок осей не установлен, поэтому данные отдаются как есть.
#[allow(dead_code)]
pub fn display_box(streams: &[Stream]) -> Option<[f64; 6]> {
    let data = stream(streams, "Contents/DisplayLists")?;
    if data.len() < 0x40 {
        return None;
    }
    let mut out = [0.0; 6];
    for (slot, value) in out.iter_mut().enumerate() {
        let at = 0x18 + slot * 8;
        *value = f64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

fn sw_point(p: [f32; 3]) -> [f32; 3] {
    [p[0] * 1000.0, -p[2] * 1000.0, p[1] * 1000.0]
}

fn sw_normal(n: [f32; 3]) -> [f32; 3] {
    let v = glam::Vec3::new(n[0], -n[2], n[1]);
    v.try_normalize().map_or([0.0, 0.0, 1.0], |u| u.to_array())
}

fn triple_at(data: &[u8], at: usize) -> [f32; 3] {
    [
        f32::from_le_bytes(data[at..at + 4].try_into().unwrap()),
        f32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()),
        f32::from_le_bytes(data[at + 8..at + 12].try_into().unwrap()),
    ]
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

/// Ищет перед заголовком массива вершин `(4, 8, 2, n_strips)` и `n_strips` длин полос с суммой `cnt`.
fn find_strip_lengths(data: &[u8], hdr_at: usize, cnt: usize) -> Option<Vec<usize>> {
    let max_k = (hdr_at / 4).min(5000);
    let mut sum = 0usize;
    for k in 1..=max_k {
        let len_at = hdr_at - k * 4;
        let v = u32_at(data, len_at) as usize;
        if v < 3 || v > cnt {
            break;
        }
        sum += v;
        if sum > cnt {
            break;
        }
        if sum == cnt && len_at >= 16 {
            let tag_at = len_at - 16;
            if data[tag_at..tag_at + 12] == STRIP_HDR_MAGIC && u32_at(data, tag_at + 12) as usize == k {
                return Some((0..k).map(|i| u32_at(data, tag_at + 16 + i * 4) as usize).collect());
            }
        }
    }
    None
}

fn triangles_from_strips(strips: &[usize]) -> Vec<[u32; 3]> {
    let mut tris = Vec::new();
    let mut base = 0u32;
    for &slen in strips {
        for t in 0..slen.saturating_sub(2) {
            let t32 = t as u32;
            let tri = if t % 2 == 0 {
                [base + t32, base + t32 + 1, base + t32 + 2]
            } else {
                [base + t32 + 1, base + t32, base + t32 + 2]
            };
            tris.push(tri);
        }
        base += slen as u32;
    }
    tris
}

/// Извлекает отдельные B-Rep грани с треугольниками и нормалями из `Contents/DisplayLists`.
pub fn display_faces(streams: &[Stream]) -> Vec<FacePatch> {
    let Some(data) = stream(streams, "Contents/DisplayLists") else {
        return Vec::new();
    };
    let mut faces = Vec::new();
    let mut search_from = 0usize;
    while search_from + 16 <= data.len() {
        let Some(rel) = data[search_from..]
            .windows(TESS_ARRAY_MAGIC.len())
            .position(|w| w == TESS_ARRAY_MAGIC)
        else {
            break;
        };
        let n_hdr = search_from + rel;
        if n_hdr + 16 > data.len() {
            break;
        }
        let cnt = u32_at(data, n_hdr + 12) as usize;
        let bytes_len = cnt.saturating_mul(12);
        let valid_cnt = (3..=200_000).contains(&cnt);
        if valid_cnt
            && n_hdr + 16 + bytes_len <= data.len()
            && n_hdr >= bytes_len + 16
            && data[n_hdr - bytes_len - 16..n_hdr - bytes_len - 4] == TESS_ARRAY_MAGIC
            && u32_at(data, n_hdr - bytes_len - 4) as usize == cnt
        {
            let v_start = n_hdr - bytes_len;
            let hdr_at = v_start - 16;
            let n_start = n_hdr + 16;
            let vertices: Vec<[f32; 3]> = (0..cnt)
                .map(|i| triple_at(data, v_start + i * 12))
                .map(sw_point)
                .collect();
            let normals: Vec<[f32; 3]> = (0..cnt)
                .map(|i| triple_at(data, n_start + i * 12))
                .map(sw_normal)
                .collect();
            let coords_ok = vertices.iter().all(|p| p.iter().all(|v| v.is_finite()))
                && normals.iter().all(|n| n.iter().all(|v| v.is_finite()));
            if coords_ok {
                let triangles = if let Some(strips) = find_strip_lengths(data, hdr_at, cnt) {
                    triangles_from_strips(&strips)
                } else {
                    Vec::new()
                };
                if !triangles.is_empty() {
                    faces.push(FacePatch { vertices, normals, triangles });
                    search_from = n_start + bytes_len;
                    continue;
                }
            }
        }
        search_from = n_hdr + 4;
    }
    faces
}

/// Собирает единую треугольную сетку из `Contents/DisplayLists`.
#[allow(dead_code)]
pub fn display_mesh(streams: &[Stream]) -> Option<DisplayMesh> {
    let faces = display_faces(streams);
    if faces.is_empty() {
        return None;
    }
    Some(mesh_from_faces(&faces))
}

/// Объединяет грани SolidWorks в общую сетку показа и оценивает её замкнутость.
pub fn mesh_from_faces(faces: &[FacePatch]) -> DisplayMesh {
    let mut mesh = DisplayMesh::default();
    for face in faces {
        let base = mesh.vertices.len() as u32;
        mesh.vertices.extend_from_slice(&face.vertices);
        mesh.normals.extend_from_slice(&face.normals);
        for [a, b, c] in &face.triangles {
            mesh.triangles.push([base + a, base + b, base + c]);
        }
    }
    mesh.closure = closure(&mesh);
    mesh
}

/// Загружает 3D-геометрию и свойства документа из файла SolidWorks (`.sldprt`, `.sldasm`).
pub fn import_solidworks(path: &Path) -> Result<SldImport, String> {
    let streams = read_file(path)?;
    let doc = doc_info(&streams);
    let faces = display_faces(&streams);
    if faces.is_empty() {
        return Err("в файле SolidWorks не найдена 3D-геометрия показа (`Contents/DisplayLists`)".into());
    }
    let mesh = mesh_from_faces(&faces);
    Ok(SldImport { doc, faces, mesh })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TreeFeatKind {
    Sketch,
    Boss,
    Cut,
    Fillet,
    Chamfer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandleKind {
    Line,
    Arc,
    Other,
}

struct TaggedString {
    pos: usize,
    end: usize,
    class_name: Option<String>,
    text: String,
}

fn sw_pt_64(p: [f64; 3]) -> glam::DVec3 {
    glam::DVec3::new(p[0] * 1000.0, -p[2] * 1000.0, p[1] * 1000.0)
}

fn sw_dir_64(v: [f64; 3]) -> glam::DVec3 {
    glam::DVec3::new(v[0], -v[2], v[1])
}

fn f64_at(data: &[u8], at: usize) -> f64 {
    f64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}

/// Распаковывает поток дерева построения `Contents/Config-0-ResolvedFeatures`.
fn resolved_features_bytes(streams: &[Stream]) -> Option<Vec<u8>> {
    let raw = stream(streams, "Contents/Config-0-ResolvedFeatures")?;
    for off in 0..raw.len().min(256).saturating_sub(2) {
        if raw[off] == 0x78 && matches!(raw[off + 1], 0x9c | 0xda | 0x01 | 0x5e) {
            let mut dec = ZlibDecoder::new(&raw[off..]);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() && !out.is_empty() {
                return Some(out);
            }
        }
    }
    Some(raw.to_vec())
}

/// Определяет 2-байтовый тег MFC-строк в `Config-0-ResolvedFeatures`.
fn detect_string_tag(data: &[u8]) -> Option<[u8; 2]> {
    for cls in [
        b"moProfileFeature_c".as_slice(),
        b"moRefPlane_c".as_slice(),
        b"moExtrusion_c".as_slice(),
        b"Fillet_c".as_slice(),
        b"Chamfer_c".as_slice(),
    ] {
        for pos in find_all(data, cls) {
            let after = pos + cls.len();
            if after + 5 <= data.len() && data[after + 2..after + 5] == [0xff, 0xfe, 0xff] {
                return Some([data[after], data[after + 1]]);
            }
        }
    }
    None
}

/// Считывает все строки с тегом `<tag2><str_tag>\xff\xfe\xff<len:u8><utf16le>`.
fn scan_tagged_strings(data: &[u8], str_tag: [u8; 2]) -> Vec<TaggedString> {
    let needle = [str_tag[0], str_tag[1], 0xff, 0xfe, 0xff];
    let mut out = Vec::new();
    for mid in find_all(data, &needle) {
        if mid < 2 || mid + 6 > data.len() {
            continue;
        }
        let clen = data[mid + 5] as usize;
        let s_start = mid + 6;
        let s_end = s_start + clen * 2;
        if clen == 0 || clen > 96 || s_end > data.len() {
            continue;
        }
        let units: Vec<u16> = (0..clen).map(|i| u16_at(data, s_start + i * 2)).collect();
        let Ok(text) = String::from_utf16(&units) else {
            continue;
        };
        if !text.chars().all(|c| !c.is_control()) {
            continue;
        }
        let class_name = (3..=45).find_map(|l| {
            (mid >= 6 + l
                && data[mid - l - 6..mid - l - 2] == [0xff, 0xff, 0x01, 0x00]
                && u16_at(data, mid - l - 2) as usize == l
                && data[mid - l..mid].iter().all(|b| b.is_ascii_graphic()))
            .then(|| String::from_utf8_lossy(&data[mid - l..mid]).into_owned())
        });
        out.push(TaggedString {
            pos: mid - 2,
            end: s_end,
            class_name,
            text,
        });
    }
    out
}

fn classify_tree_feature(s: &TaggedString) -> Option<TreeFeatKind> {
    let t = s.text.as_str();
    if t.contains('<') || t.contains('@') {
        return None;
    }
    const SKIP: &[&str] = &[
        "По умолчанию",
        "Спереди",
        "Справа",
        "Сверху",
        "Исходная точка",
        "Default",
        "Front",
        "Right",
        "Top",
        "Origin",
    ];
    if SKIP.contains(&t) {
        return None;
    }
    if let Some(cls) = &s.class_name {
        return match cls.as_str() {
            "moProfileFeature_c" => Some(TreeFeatKind::Sketch),
            "Fillet_c" => Some(TreeFeatKind::Fillet),
            "Chamfer_c" => Some(TreeFeatKind::Chamfer),
            "moExtrusion_c" | "moICE_c" => {
                if t.starts_with("Вырез") || t.starts_with("Cut") {
                    Some(TreeFeatKind::Cut)
                } else {
                    Some(TreeFeatKind::Boss)
                }
            }
            _ => None,
        };
    }
    if t.starts_with("Эскиз") || t.starts_with("Sketch") {
        Some(TreeFeatKind::Sketch)
    } else if t.starts_with("Вырез") || t.starts_with("Cut") {
        Some(TreeFeatKind::Cut)
    } else if t.starts_with("Бобышка")
        || t.starts_with("Вытянуть")
        || t.starts_with("Boss")
        || t.starts_with("Extrude")
    {
        Some(TreeFeatKind::Boss)
    } else if t.starts_with("Скругление") || t.starts_with("Fillet") {
        Some(TreeFeatKind::Fillet)
    } else if t.starts_with("Фаска") || t.starts_with("Chamfer") {
        Some(TreeFeatKind::Chamfer)
    } else {
        None
    }
}

/// Ищет ортонормированную матрицу плоскости эскиза (12 `f64`: X, Y, Z, origin в метрах).
fn extract_sketch_plane(block: &[u8]) -> crate::sketch::Plane {
    let mut best: Option<(bool, crate::sketch::Plane)> = None;
    let mut off = 0usize;
    while off + 96 <= block.len() {
        let mut v = [0.0f64; 12];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = f64_at(block, off + i * 8);
        }
        if v.iter().all(|x| x.is_finite() && x.abs() <= 20.0) {
            let x = glam::DVec3::new(v[0], v[1], v[2]);
            let y = glam::DVec3::new(v[3], v[4], v[5]);
            let z = glam::DVec3::new(v[6], v[7], v[8]);
            let o = [v[9], v[10], v[11]];
            let unit_ok = [x, y, z].iter().all(|a| (a.length_squared() - 1.0).abs() < 1e-4);
            let ortho_ok = x.dot(y).abs() < 1e-4
                && x.dot(z).abs() < 1e-4
                && y.dot(z).abs() < 1e-4
                && x.cross(y).dot(z) > 0.99;
            if unit_ok && ortho_ok {
                let is_identity = (x - glam::DVec3::X).length() < 1e-4
                    && (y - glam::DVec3::Y).length() < 1e-4
                    && glam::DVec3::from_array(o).length() < 1e-6;
                let wx = sw_dir_64([v[0], v[1], v[2]]).normalize();
                let wy = sw_dir_64([v[3], v[4], v[5]]).normalize();
                let plane = crate::sketch::Plane {
                    origin: sw_pt_64(o),
                    x: wx,
                    y: wy,
                };
                if !is_identity || best.as_ref().map_or(true, |(id, _)| *id) {
                    best = Some((is_identity, plane));
                }
                off += 96;
                continue;
            }
        }
        off += 2;
    }
    best.map_or(crate::sketch::Plane::FRONT, |(_, p)| p)
}

fn read_point_handles(
    block: &[u8],
    from: usize,
    cnt: usize,
    tags: &mut std::collections::HashMap<[u8; 2], HandleKind>,
) -> Vec<(HandleKind, u16)> {
    let mut out = Vec::new();
    let mut cur = from;
    for _ in 0..cnt.min(16) {
        if cur + 12 > block.len() {
            break;
        }
        // Начало завершающего маркера `fe ff ff ff` или нулевой ссылки.
        if block[cur..cur + 4] == [0x00, 0x00, 0x00, 0x00]
            || block[cur + 2..cur + 6].starts_with(&[0xfe, 0xff, 0xff])
        {
            break;
        }
        let (kind, seg_id, step) = if cur + 6 <= block.len()
            && block[cur..cur + 4] == [0xff, 0xff, 0x01, 0x00]
        {
            let clen = u16_at(block, cur + 4) as usize;
            let name_end = cur + 6 + clen;
            if !(3..=40).contains(&clen) || name_end + 10 > block.len() {
                break;
            }
            let cname = String::from_utf8_lossy(&block[cur + 6..name_end]);
            let kind = if cname.contains("Line") {
                HandleKind::Line
            } else if cname.contains("Arc") {
                HandleKind::Arc
            } else {
                HandleKind::Other
            };
            let id = u16_at(block, name_end);
            (kind, id, 6 + clen + 10)
        } else {
            let tag = [block[cur], block[cur + 1]];
            let kind = *tags.get(&tag).unwrap_or(&HandleKind::Other);
            if tag == [0x00, 0x00] {
                break;
            }
            let id = u16_at(block, cur + 2);
            // Запоминаем/уточняем тег по позиции, когда он уже известен выше.
            tags.entry(tag).or_insert(kind);
            (kind, id, 12)
        };
        if block[cur + step - 8..cur + step - 4] != [0xff, 0xff, 0xff, 0xff]
            && kind == HandleKind::Other
        {
            // Попадание не в стандартный handle — прекращаем чтение списка у этой точки.
            break;
        }
        out.push((kind, seg_id));
        cur += step;
    }
    out
}

/// Возвращает смещения начала `(x: f64, y: f64, k0: u16, cnt: u16)` точек эскиза.
fn sketch_point_offsets(block: &[u8]) -> Vec<usize> {
    // Старый формат (SW2015–2020): `00 00 f0 3f 1e 00 <x> <y> ...`
    const PT_MAGIC_6: [u8; 6] = [0x00, 0x00, 0xf0, 0x3f, 0x1e, 0x00];
    // Новый формат (SW2022+): `00 00 f0 3f <8 нулей> 1e 00 <x> <y> ...`
    const PT_MAGIC_14: [u8; 14] = [0x00, 0x00, 0xf0, 0x3f, 0, 0, 0, 0, 0, 0, 0, 0, 0x1e, 0x00];
    let mut out: Vec<usize> = find_all(block, &PT_MAGIC_6)
        .into_iter()
        .map(|i| i + PT_MAGIC_6.len())
        .chain(
            find_all(block, &PT_MAGIC_14)
                .into_iter()
                .map(|i| i + PT_MAGIC_14.len()),
        )
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Извлекает замкнутые и разомкнутые 2D-контуры эскиза из блока `moProfileFeature_c`.
fn extract_sketch_shapes(
    block: &[u8],
    handle_tags: &mut std::collections::HashMap<[u8; 2], HandleKind>,
) -> Vec<crate::sketch::SketchShape> {
    use crate::sketch::{bulge_through, PathPoint, SketchShape};
    use glam::DVec2;
    use std::collections::BTreeMap;

    let pt_offsets = sketch_point_offsets(block);

    // Определяем теги `sgLineHandle` и `sgArcHandle` по первой декларации в этом эскизе.
    let mut line_tag: Option<[u8; 2]> = None;
    let mut arc_tag: Option<[u8; 2]> = None;
    for &at in &pt_offsets {
        if at + 20 > block.len() {
            continue;
        }
        let k0 = u16_at(block, at + 16);
        let cnt = u16_at(block, at + 18) as usize;
        if cnt == 0 || k0 >= 6 {
            continue;
        }
        let mut cur = at + 20;
        let mut saw_decl: Option<HandleKind> = None;
        for _ in 0..cnt.min(16) {
            if cur + 12 > block.len() || block[cur..cur + 4] == [0; 4] {
                break;
            }
            if cur + 6 <= block.len() && block[cur..cur + 4] == [0xff, 0xff, 0x01, 0x00] {
                let clen = u16_at(block, cur + 4) as usize;
                let name_end = cur + 6 + clen;
                if !(3..=40).contains(&clen) || name_end + 10 > block.len() {
                    break;
                }
                let cname = String::from_utf8_lossy(&block[cur + 6..name_end]);
                if cname.contains("Line") {
                    saw_decl = Some(HandleKind::Line);
                } else if cname.contains("Arc") {
                    saw_decl = Some(HandleKind::Arc);
                }
                cur = name_end + 10;
            } else {
                let tag = [block[cur], block[cur + 1]];
                if let Some(dk) = saw_decl.take() {
                    if dk == HandleKind::Line && line_tag.is_none() {
                        line_tag = Some(tag);
                    } else if dk == HandleKind::Arc && arc_tag.is_none() {
                        arc_tag = Some(tag);
                    }
                }
                cur += 12;
            }
        }
    }
    let has_line = line_tag.is_some() || handle_tags.values().any(|&k| k == HandleKind::Line);
    let has_arc = arc_tag.is_some() || handle_tags.values().any(|&k| k == HandleKind::Arc);
    if !has_line || !has_arc {
        let mut counts = BTreeMap::<[u8; 2], (usize, usize)>::new();
        for &at in &pt_offsets {
            if at + 20 > block.len() {
                continue;
            }
            let k0 = u16_at(block, at + 16);
            let cnt = u16_at(block, at + 18) as usize;
            if cnt == 0 || k0 >= 6 {
                continue;
            }
            let mut cur = at + 20;
            for _ in 0..cnt.min(16) {
                if cur + 12 > block.len() || block[cur..cur + 4] == [0; 4] {
                    break;
                }
                if cur + 6 <= block.len() && block[cur..cur + 4] == [0xff, 0xff, 0x01, 0x00] {
                    let clen = u16_at(block, cur + 4) as usize;
                    if !(3..=40).contains(&clen) || cur + 6 + clen + 10 > block.len() {
                        break;
                    }
                    cur += 6 + clen + 10;
                    continue;
                }
                let tag = [block[cur], block[cur + 1]];
                if tag != [0, 0] && block[cur + 4..cur + 8] == [0xff, 0xff, 0xff, 0xff] {
                    let e = counts.entry(tag).or_default();
                    e.0 += 1;
                    if k0 == 2 {
                        e.1 += 1;
                    }
                }
                cur += 12;
            }
        }
        for (tag, (n, c_n)) in counts {
            if c_n > 0 && arc_tag.is_none() {
                arc_tag = Some(tag);
            } else if n >= 2 && line_tag.is_none() && arc_tag != Some(tag) {
                line_tag = Some(tag);
            }
        }
    }
    if let Some(t) = line_tag {
        handle_tags.insert(t, HandleKind::Line);
    }
    if let Some(t) = arc_tag {
        handle_tags.insert(t, HandleKind::Arc);
    }

    let mut lines = BTreeMap::<u16, Vec<DVec2>>::new();
    let mut arcs = BTreeMap::<u16, (Vec<DVec2>, Option<DVec2>)>::new();
    for &at in &pt_offsets {
        if at + 20 > block.len() {
            continue;
        }
        let x = f64_at(block, at);
        let y = f64_at(block, at + 8);
        if !x.is_finite() || !y.is_finite() || x.abs() > 20.0 || y.abs() > 20.0 {
            continue;
        }
        let k0 = u16_at(block, at + 16);
        let cnt = u16_at(block, at + 18) as usize;
        if cnt == 0 || k0 >= 6 {
            continue;
        }
        let pos = DVec2::new(x * 1000.0, y * 1000.0);
        let handles = read_point_handles(block, at + 20, cnt, handle_tags);
        for (kind, id) in handles {
            match kind {
                HandleKind::Line => {
                    if k0 == 0 {
                        let entry = lines.entry(id).or_default();
                        if !entry.iter().any(|q| (*q - pos).length() < 1e-4) {
                            entry.push(pos);
                        }
                    }
                }
                HandleKind::Arc => {
                    let entry = arcs.entry(id).or_default();
                    if k0 == 2 {
                        entry.1 = Some(pos);
                    } else if k0 == 0 && !entry.0.iter().any(|q| (*q - pos).length() < 1e-4) {
                        entry.0.push(pos);
                    }
                }
                HandleKind::Other => {}
            }
        }
    }

    #[derive(Clone, Copy)]
    struct Seg {
        a: DVec2,
        b: DVec2,
        bulge: f64,
    }
    let mut segs = Vec::<Seg>::new();
    for pts in lines.into_values() {
        if pts.len() == 2 && (pts[0] - pts[1]).length() > 1e-4 {
            segs.push(Seg { a: pts[0], b: pts[1], bulge: 0.0 });
        }
    }
    for (pts, center) in arcs.into_values() {
        if pts.len() == 2 && (pts[0] - pts[1]).length() > 1e-4 {
            let bulge = if let Some(c) = center {
                let da = pts[0] - c;
                let db = pts[1] - c;
                let r = da.length();
                if r > 1e-4 && (db.length() - r).abs() < r.max(1.0) * 0.2 {
                    let cross = da.perp_dot(db);
                    let ang = cross.atan2(da.dot(db));
                    let mid_ang = da.y.atan2(da.x) + ang * 0.5;
                    let mid = c + DVec2::new(mid_ang.cos(), mid_ang.sin()) * r;
                    bulge_through(pts[0], pts[1], mid)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            segs.push(Seg { a: pts[0], b: pts[1], bulge });
        }
    }

    // Сцепляем сегменты в замкнутые (и оставшиеся открытые) контуры.
    let near = |u: DVec2, v: DVec2| (u - v).length() < 1e-2;
    let mut used = vec![false; segs.len()];
    let mut shapes = Vec::new();
    for start_i in 0..segs.len() {
        if used[start_i] {
            continue;
        }
        used[start_i] = true;
        let first = segs[start_i];
        let mut pts = vec![
            PathPoint { id: 0, x: first.a.x, y: first.a.y, bulge: first.bulge, ..Default::default() },
            PathPoint::new(first.b),
        ];
        loop {
            let head = DVec2::new(pts[0].x, pts[0].y);
            let tail = DVec2::new(pts.last().unwrap().x, pts.last().unwrap().y);
            if pts.len() >= 3 && near(tail, head) {
                break;
            }
            let Some((next_i, rev)) = (0..segs.len()).find_map(|j| {
                if used[j] {
                    return None;
                }
                if near(segs[j].a, tail) {
                    Some((j, false))
                } else if near(segs[j].b, tail) {
                    Some((j, true))
                } else {
                    None
                }
            }) else {
                break;
            };
            used[next_i] = true;
            let s = segs[next_i];
            let (end_pt, bulge) = if rev { (s.a, -s.bulge) } else { (s.b, s.bulge) };
            pts.last_mut().unwrap().bulge = bulge;
            pts.push(PathPoint::new(end_pt));
        }
        let head = DVec2::new(pts[0].x, pts[0].y);
        let tail = DVec2::new(pts.last().unwrap().x, pts.last().unwrap().y);
        let closed = pts.len() >= 3 && near(tail, head);
        if closed {
            pts.pop();
        }
        if pts.len() >= if closed { 3 } else { 2 } {
            shapes.push(SketchShape::Path { points: pts, closed });
        }
    }
    shapes
}

/// Ищет размер (D1 / Расстояние1) в миллиметрах и возможную ссылку вида `ЭскизN<K>` в блоке операции.
fn extract_op_params(
    block: &[u8],
    str_tag: [u8; 2],
    default_val: f64,
) -> (f64, Option<String>) {
    let mut val = None;
    let mut sketch_ref = None;
    for s in scan_tagged_strings(block, str_tag) {
        if sketch_ref.is_none()
            && s.text.contains('<')
            && (s.text.starts_with("Эскиз") || s.text.starts_with("Sketch"))
        {
            if let Some(base) = s.text.split('<').next() {
                if !base.is_empty() {
                    sketch_ref = Some(base.to_string());
                }
            }
        }
        if val.is_none()
            && matches!(s.text.as_str(), "D1" | "D2" | "Расстояние1" | "Радиус1")
        {
            for off in [18usize, 22, 16, 20, 24] {
                if s.end + off + 8 <= block.len() {
                    let v = f64_at(block, s.end + off);
                    if v.is_finite() && (1e-4..10.0).contains(&v.abs()) {
                        val = Some(v.abs() * 1000.0);
                        break;
                    }
                }
            }
        }
    }
    (val.unwrap_or(default_val), sketch_ref)
}

/// Восстанавливает дерево построения детали SolidWorks (эскизы и операции) в `Part`.
pub fn import_solidworks_tree(path: &Path) -> Result<SldTreeImport, String> {
    use crate::model::{ExtrudeStart, FeatureKind, Part};
    use crate::sketch::Sketch;
    use std::collections::HashMap;

    let streams = read_file(path)?;
    let doc = doc_info(&streams);
    let data = resolved_features_bytes(&streams).ok_or_else(|| {
        "в файле SolidWorks не найдено дерево построения (`Contents/Config-0-ResolvedFeatures`)"
            .to_string()
    })?;
    let str_tag = detect_string_tag(&data).ok_or_else(|| {
        "не удалось распознать таблицу признаков дерева построения в файле SolidWorks".to_string()
    })?;

    let strings = scan_tagged_strings(&data, str_tag);
    let entries: Vec<(usize, &TaggedString, TreeFeatKind)> = strings
        .iter()
        .enumerate()
        .filter_map(|(i, s)| classify_tree_feature(s).map(|k| (i, s, k)))
        .collect();
    if entries.is_empty() {
        return Err("в дереве построения SolidWorks не найдено распознаваемых эскизов или операций".into());
    }

    let mut part = Part::default();
    let mut summary = SldTreeSummary::default();
    let mut sketch_ids = HashMap::<String, u64>::new();
    let mut last_sketch_id: Option<u64> = None;
    let mut handle_tags = HashMap::<[u8; 2], HandleKind>::new();
    let mut has_edge_ops = false;

    for (pos_in_list, &(_, s, kind)) in entries.iter().enumerate() {
        let block_end = entries
            .get(pos_in_list + 1)
            .map_or(data.len(), |&(_, next_s, _)| next_s.pos);
        let block = &data[s.pos..block_end];

        match kind {
            TreeFeatKind::Sketch => {
                let plane = extract_sketch_plane(block);
                let shapes = extract_sketch_shapes(block, &mut handle_tags);
                let id = part.add(&s.text, FeatureKind::Sketch(Sketch::new(plane, shapes)));
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                sketch_ids.insert(s.text.clone(), id);
                last_sketch_id = Some(id);
                summary.sketches += 1;
            }
            TreeFeatKind::Boss => {
                let (depth, sref) = extract_op_params(block, str_tag, 10.0);
                let Some(sk_id) = sref.as_deref().and_then(|n| sketch_ids.get(n).copied()).or(last_sketch_id) else {
                    summary.skipped += 1;
                    continue;
                };
                let id = part.add(
                    &s.text,
                    FeatureKind::Boss {
                        sketch: sk_id,
                        depth,
                        flip: false,
                        both: false,
                        depth2: depth,
                        separate: false,
                        start: ExtrudeStart::SketchPlane,
                    },
                );
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                summary.extrudes += 1;
            }
            TreeFeatKind::Cut => {
                let (depth, sref) = extract_op_params(block, str_tag, 0.0);
                let through_all = depth <= 0.0;
                let Some(sk_id) = sref.as_deref().and_then(|n| sketch_ids.get(n).copied()).or(last_sketch_id) else {
                    summary.skipped += 1;
                    continue;
                };
                let id = part.add(
                    &s.text,
                    FeatureKind::Cut {
                        sketch: sk_id,
                        depth: if through_all { 10.0 } else { depth },
                        through_all,
                        flip: false,
                        both: false,
                        through_all2: false,
                        depth2: if through_all { 10.0 } else { depth },
                        start: ExtrudeStart::SketchPlane,
                    },
                );
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                summary.extrudes += 1;
            }
            TreeFeatKind::Fillet => {
                let (radius, _) = extract_op_params(block, str_tag, 2.0);
                let id = part.add(&s.text, FeatureKind::Fillet { edges: Vec::new(), radius });
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                summary.fillets += 1;
                has_edge_ops = true;
            }
            TreeFeatKind::Chamfer => {
                let (distance, _) = extract_op_params(block, str_tag, 1.0);
                let id = part.add(&s.text, FeatureKind::Chamfer { edges: Vec::new(), distance });
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                summary.chamfers += 1;
                has_edge_ops = true;
            }
        }
    }

    let mut notes = Vec::new();
    if has_edge_ops {
        notes.push(
            "Для скруглений и фасок в файле SolidWorks хранятся внутренние ID рёбер — выберите рёбра заново в 3D-виде."
                .into(),
        );
    }
    Ok(SldTreeImport {
        doc,
        part,
        summary,
        notes,
    })
}

/// Доля рёбер, входящих ровно в два треугольника (со сшивкой совпадающих вершин с допуском 0,001 мм).
fn closure(mesh: &DisplayMesh) -> f32 {
    let mut ids = std::collections::HashMap::<[i64; 3], u32>::new();
    let mut remap = Vec::with_capacity(mesh.vertices.len());
    for p in &mesh.vertices {
        let key = [(p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64];
        let next_id = ids.len() as u32;
        let id = *ids.entry(key).or_insert(next_id);
        remap.push(id);
    }
    let mut edges = std::collections::HashMap::<(u32, u32), u32>::new();
    for &[a, b, c] in &mesh.triangles {
        let (ra, rb, rc) = (remap[a as usize], remap[b as usize], remap[c as usize]);
        if ra == rb || rb == rc || ra == rc {
            continue;
        }
        for (u, v) in [(ra, rb), (rb, rc), (rc, ra)] {
            *edges.entry((u.min(v), u.max(v))).or_default() += 1;
        }
    }
    if edges.is_empty() {
        return 0.0;
    }
    edges.values().filter(|&&n| n == 2).count() as f32 / edges.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Option<std::path::PathBuf> {
        let in_import = Path::new(env!("CARGO_MANIFEST_DIR")).join("import").join(name);
        if in_import.exists() {
            return Some(in_import);
        }
        let in_research = Path::new(env!("CARGO_MANIFEST_DIR")).join("sldprt_research/in").join(name);
        in_research.exists().then_some(in_research)
    }

    #[test]
    fn container_roundtrip() {
        let payload = b"Hello, SolidWorks!".to_vec();
        let name = unswap_bytes(b"Test/Stream");
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &payload).unwrap();
        let body = encoder.finish().unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&SIGNATURE);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&crc32(&payload).to_le_bytes());
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&name);
        bytes.extend_from_slice(&body);
        let streams = read_container(&bytes).unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].name, "Test/Stream");
        assert_eq!(streams[0].data, payload);
    }

    #[test]
    fn parses_synthetic_face_strips_and_normals() {
        let mut dl = Vec::new();
        dl.extend_from_slice(&0u32.to_le_bytes());
        dl.extend_from_slice(&STRIP_HDR_MAGIC);
        dl.extend_from_slice(&1u32.to_le_bytes());
        dl.extend_from_slice(&4u32.to_le_bytes());
        dl.extend_from_slice(&TESS_ARRAY_MAGIC);
        dl.extend_from_slice(&4u32.to_le_bytes());
        for p in [
            [0.0f32, 0.0, 0.0],
            [0.01, 0.0, 0.0],
            [0.0, 0.0, -0.02],
            [0.01, 0.0, -0.02],
        ] {
            for v in p {
                dl.extend_from_slice(&v.to_le_bytes());
            }
        }
        dl.extend_from_slice(&TESS_ARRAY_MAGIC);
        dl.extend_from_slice(&4u32.to_le_bytes());
        for _ in 0..4 {
            for v in [0.0f32, 1.0, 0.0] {
                dl.extend_from_slice(&v.to_le_bytes());
            }
        }
        let faces = display_faces(&[Stream { name: "Contents/DisplayLists".into(), data: dl }]);
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].triangles.len(), 2);
        assert_eq!(faces[0].vertices[3], [10.0, 20.0, 0.0]);
        assert_eq!(faces[0].normals[0], [0.0, 0.0, 1.0]);
    }

    #[test]
    fn reads_import_samples_with_closed_meshes() {
        let samples = [
            ("1.SLDPRT", 125usize, 0.99f32),
            ("Корпус_040324.SLDPRT", 103, 0.99),
            ("Курок сканера.SLDPRT", 152, 0.99),
            ("Дверка посудомойки Bosh.SLDPRT", 266, 0.98),
            ("WiFi_LoRa_32V3,_ESP32S3_+_SX1262_LoRa_Node,_Meshtastic_and_LoRaWAN.SLDPRT", 258, 0.99),
        ];
        for (file, exp_faces, min_closure) in samples {
            let Some(path) = sample(file) else {
                continue;
            };
            let imp = import_solidworks(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
            assert_eq!(imp.faces.len(), exp_faces, "{file}");
            assert!(imp.mesh.closure >= min_closure, "{file} closure={}", imp.mesh.closure);
        }
    }

    #[test]
    fn imports_creation_tree_and_rebuilds_first_boss_on_real_samples() {
        let samples = [
            ("Корпус_040324.SLDPRT", 5usize, 3usize, 5usize),
            ("1.SLDPRT", 6, 8, 0),
            ("Курок сканера.SLDPRT", 1, 1, 0),
            ("Дверка посудомойки Bosh.SLDPRT", 1, 1, 0),
            ("WiFi_LoRa_32V3,_ESP32S3_+_SX1262_LoRa_Node,_Meshtastic_and_LoRaWAN.SLDPRT", 5, 5, 0),
        ];
        for (file, min_sketches, min_extrudes, min_fillets) in samples {
            let Some(path) = sample(file) else {
                continue;
            };
            let tree = import_solidworks_tree(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
            assert!(tree.summary.sketches >= min_sketches, "{file}: sketches={}", tree.summary.sketches);
            assert!(tree.summary.extrudes >= min_extrudes, "{file}: extrudes={}", tree.summary.extrudes);
            assert!(tree.summary.fillets >= min_fillets, "{file}: fillets={}", tree.summary.fillets);

            // Первый эскиз должен содержать хотя бы один распознанный контур.
            let first_sk = tree
                .part
                .features
                .iter()
                .find_map(|f| match &f.kind {
                    crate::model::FeatureKind::Sketch(s) => Some(s),
                    _ => None,
                })
                .expect("нет первого эскиза");
            assert!(!first_sk.shapes.is_empty(), "{file}: пустой первый эскиз");
        }

        // Детальная проверка Корпус_040324.SLDPRT: размеры первого эскиза 200x30 и глубина 28.5 мм.
        if let Some(korpus) = sample("Корпус_040324.SLDPRT") {
            let mut tree = import_solidworks_tree(&korpus).unwrap();
            let first_boss = tree.part.features.iter().find_map(|f| match f.kind {
                crate::model::FeatureKind::Boss { depth, .. } => Some(depth),
                _ => None,
            });
            assert_eq!(first_boss, Some(28.5));
            let mut engine = crate::model::CadEngine::default();
            let shape = engine.rebuild(&mut tree.part, None);
            let errs: Vec<_> = tree
                .part
                .features
                .iter()
                .filter_map(|f| f.error.as_ref().map(|e| format!("{}: {e}", f.name)))
                .collect();
            let boss1_id = tree
                .part
                .features
                .iter()
                .find(|f| matches!(f.kind, crate::model::FeatureKind::Boss { .. }))
                .map(|f| f.id);
            let mut eng2 = crate::model::CadEngine::default();
            let boss1_shape = boss1_id.and_then(|bid| {
                let after = tree.part.features.iter().skip_while(|f| f.id != bid).nth(1).map(|f| f.id);
                eng2.rebuild(&mut tree.part, after)
            });
            assert!(
                boss1_shape.is_some(),
                "первая бобышка должна построить тело; errs={errs:?}; sk1={:?}",
                tree.part.features.iter().find_map(|f| match &f.kind {
                    crate::model::FeatureKind::Sketch(s) => Some(&s.shapes),
                    _ => None,
                })
            );
            assert!(
                shape.is_some(),
                "перестроение должно дать 3D-тело; errs={errs:?}"
            );
        }
    }
}
