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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TreeFeatKind {
    Plane,
    Sketch,
    Boss,
    ThinBoss,
    ThinCut,
    Cut,
    Revolve,
    RevCut,
    Sweep,
    SweepCut,
    LinearPattern,
    CircularPattern,
    Mirror,
    Fillet,
    Chamfer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            "moRefPlane_c" => Some(TreeFeatKind::Plane),
            "moProfileFeature_c" => Some(TreeFeatKind::Sketch),
            "Fillet_c" => Some(TreeFeatKind::Fillet),
            "Chamfer_c" => Some(TreeFeatKind::Chamfer),
            "moBossThin_c" | "moExtruThin_c" => Some(TreeFeatKind::ThinBoss),
            "moCutThin_c" => Some(TreeFeatKind::ThinCut),
            "moRevolution_c" => Some(TreeFeatKind::Revolve),
            "moRevCut_c" => Some(TreeFeatKind::RevCut),
            "moSweep_c" | "moSweptBoss_c" | "moSweepFeature_c" => Some(TreeFeatKind::Sweep),
            "moCutSweep_c" | "moSweepCut_c" => Some(TreeFeatKind::SweepCut),
            "moLPattern_c" => Some(TreeFeatKind::LinearPattern),
            "moCirPattern_c" => Some(TreeFeatKind::CircularPattern),
            "moMirrorSolid_c" | "moMirrorPattern_c" => Some(TreeFeatKind::Mirror),
            "moExtrusion_c" | "moICE_c" => {
                if t.starts_with("Вырез") || t.starts_with("Cut") {
                    if t.contains("Тонкостенн") || t.contains("Thin") {
                        Some(TreeFeatKind::ThinCut)
                    } else {
                        Some(TreeFeatKind::Cut)
                    }
                } else if t.contains("Тонкостенн") || t.contains("Thin") {
                    Some(TreeFeatKind::ThinBoss)
                } else {
                    Some(TreeFeatKind::Boss)
                }
            }
            _ => None,
        };
    }
    if t.starts_with("Плоскость") || t.starts_with("Plane") {
        Some(TreeFeatKind::Plane)
    } else if t.starts_with("Эскиз") || t.starts_with("Sketch") {
        Some(TreeFeatKind::Sketch)
    } else if t.contains("По траектории") || t.contains("по траектории") || t.contains("Sweep") {
        if t.starts_with("Вырез") || t.starts_with("Cut") {
            Some(TreeFeatKind::SweepCut)
        } else {
            Some(TreeFeatKind::Sweep)
        }
    } else if t.contains("Повернуть") || t.contains("Вращ") || t.contains("Revolve") {
        if t.starts_with("Вырез") || t.starts_with("Cut") {
            Some(TreeFeatKind::RevCut)
        } else {
            Some(TreeFeatKind::Revolve)
        }
    } else if t.starts_with("Линейный массив") || t.starts_with("LPattern") {
        Some(TreeFeatKind::LinearPattern)
    } else if t.starts_with("Круговой массив") || t.starts_with("CirPattern") {
        Some(TreeFeatKind::CircularPattern)
    } else if t.starts_with("Зеркальн") || t.starts_with("Mirror") {
        Some(TreeFeatKind::Mirror)
    } else if t.starts_with("Вырез") || t.starts_with("Cut") {
        if t.contains("Тонкостенн") || t.contains("Thin") {
            Some(TreeFeatKind::ThinCut)
        } else {
            Some(TreeFeatKind::Cut)
        }
    } else if t.contains("Тонкостенн") || t.contains("Thin") {
        Some(TreeFeatKind::ThinBoss)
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

struct PlanarPatch {
    origin: glam::DVec3,
    normal: glam::DVec3,
    bmin: glam::DVec3,
    bmax: glam::DVec3,
}

impl PlanarPatch {
    fn contains_projected(&self, p: glam::DVec3, tol: f64) -> bool {
        p.x >= self.bmin.x - tol
            && p.x <= self.bmax.x + tol
            && p.y >= self.bmin.y - tol
            && p.y <= self.bmax.y + tol
            && p.z >= self.bmin.z - tol
            && p.z <= self.bmax.z + tol
    }
}

struct RefGeometry {
    bounds: Option<(glam::DVec3, glam::DVec3)>,
    points: Vec<glam::DVec3>,
    planar_faces: Vec<PlanarPatch>,
}

impl RefGeometry {
    fn from_faces(faces: &[FacePatch]) -> Self {
        let mut points = Vec::new();
        let mut planar_faces = Vec::new();
        let mut bmin = glam::DVec3::splat(f64::INFINITY);
        let mut bmax = glam::DVec3::splat(f64::NEG_INFINITY);

        for f in faces {
            if f.vertices.is_empty() || f.normals.is_empty() {
                continue;
            }
            let n0 = glam::DVec3::new(f.normals[0][0] as f64, f.normals[0][1] as f64, f.normals[0][2] as f64);
            let mut sum = glam::DVec3::ZERO;
            let mut fmin = glam::DVec3::splat(f64::INFINITY);
            let mut fmax = glam::DVec3::splat(f64::NEG_INFINITY);
            let mut planar = n0.length_squared() > 0.5
                && f.normals.iter().all(|n| {
                    let nv = glam::DVec3::new(n[0] as f64, n[1] as f64, n[2] as f64);
                    nv.dot(n0) > 0.99
                });
            let p0 = glam::DVec3::new(f.vertices[0][0] as f64, f.vertices[0][1] as f64, f.vertices[0][2] as f64);
            for v in &f.vertices {
                let p = glam::DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64);
                bmin = bmin.min(p);
                bmax = bmax.max(p);
                fmin = fmin.min(p);
                fmax = fmax.max(p);
                sum += p;
                if planar && (p - p0).dot(n0).abs() > 0.05 {
                    planar = false;
                }
                points.push(p);
            }
            if planar {
                planar_faces.push(PlanarPatch {
                    origin: sum / f.vertices.len() as f64,
                    normal: n0.normalize(),
                    bmin: fmin,
                    bmax: fmax,
                });
            }
        }
        // Оставляем равномерно до ~4000 точек для быстрого поиска ближайших рёбер.
        if points.len() > 4000 {
            let step = points.len() / 4000;
            points = points.into_iter().step_by(step.max(1)).collect();
        }
        let bounds = bmin.is_finite().then_some((bmin, bmax));
        Self { bounds, points, planar_faces }
    }

    /// Подбирает глубину выдавливания «До поверхности / До вершины» по ближайшей параллельной грани `DisplayLists`.
    /// Возвращает `(глубина, найдена_ли_реальная_грань)`.
    fn infer_blind_depth(&self, sketch: &crate::sketch::Sketch, sign: f64) -> Option<(f64, bool)> {
        let pts2: Vec<glam::DVec2> = sketch
            .shapes
            .iter()
            .filter(|s| !s.is_construction())
            .flat_map(|s| s.outline())
            .take(24)
            .collect();
        if pts2.is_empty() {
            return None;
        }
        let c2 = pts2.iter().copied().sum::<glam::DVec2>() / pts2.len() as f64;
        let c3 = sketch.plane.to_world(c2);
        let dir = sketch.plane.normal() * sign;

        let mut best_t: Option<f64> = None;
        let mut best_rank = f64::INFINITY;
        for pf in &self.planar_faces {
            if pf.normal.dot(dir).abs() < 0.985 {
                continue;
            }
            let t = (pf.origin - c3).dot(dir);
            if !(0.2..=200.0).contains(&t) {
                continue;
            }
            let end_c = c3 + dir * t;
            if !pf.contains_projected(end_c, 2.5) {
                continue;
            }
            let covered = pts2
                .iter()
                .filter(|p2| pf.contains_projected(sketch.plane.to_world(**p2) + dir * t, 2.5))
                .count();
            let cov_frac = covered as f64 / pts2.len() as f64;
            if cov_frac < 0.65 || pf.normal.dot(dir) < 0.98 {
                continue;
            }
            // Предпочитаем грань с наибольшим покрытием контура.
            let rank = (1.0 - cov_frac) * 50.0 + t * 0.05;
            if rank < best_rank {
                best_rank = rank;
                best_t = Some(t);
            }
        }
        if let Some(t) = best_t {
            return Some((t, true));
        }
        // Если плоской крышки нет (например, криволинейная оболочка), ищем глубину по точкам эталона внутри контура эскиза.
        if let Some(t) = self.surface_depth_along_dir(sketch, sign) {
            return Some((t, true));
        }
        // Запасной вариант: расстояние до границы общего габарита вдоль `dir`.
        if let Some((bmin, bmax)) = self.bounds {
            for axis in 0..3 {
                let d_a = dir[axis];
                if d_a.abs() > 0.95 {
                    let limit = if d_a > 0.0 { bmax[axis] } else { bmin[axis] };
                    let t = (limit - c3[axis]) / d_a;
                    if (0.2..=200.0).contains(&t) {
                        return Some((t, false));
                    }
                }
            }
        }
        None
    }

    /// Максимальная глубина точек эталона вдоль `dir` в проекции 2D-габарита эскиза (для «До следующей / поверхности»).
    fn surface_depth_along_dir(&self, sketch: &crate::sketch::Sketch, sign: f64) -> Option<f64> {
        let mut mn = glam::DVec2::splat(f64::INFINITY);
        let mut mx = glam::DVec2::splat(f64::NEG_INFINITY);
        for sh in &sketch.shapes {
            if !sh.is_construction() {
                for p in sh.outline() {
                    mn = mn.min(p);
                    mx = mx.max(p);
                }
            }
        }
        if !mn.x.is_finite() {
            return None;
        }
        let dir = sketch.plane.normal() * sign;
        let orig = sketch.plane.origin;
        // Берём внутреннюю часть габарита (отступ от краёв) чтобы не захватить внешнюю стенку корпуса.
        let pad_x = ((mx.x - mn.x) * 0.15).min(3.0);
        let pad_y = ((mx.y - mn.y) * 0.15).min(3.0);
        let (x0, x1) = (mn.x + pad_x, mx.x - pad_x);
        let (y0, y1) = (mn.y + pad_y, mx.y - pad_y);
        let mut best_t = 0.0f64;
        for &p in &self.points {
            let rel = p - orig;
            let t = rel.dot(dir);
            if !(0.8..=200.0).contains(&t) {
                continue;
            }
            let u = rel.dot(sketch.plane.x);
            let v = rel.dot(sketch.plane.y);
            if u >= x0 && u <= x1 && v >= y0 && v <= y1 {
                best_t = best_t.max(t);
            }
        }
        (best_t >= 0.8).then_some(best_t)
    }

    fn bounds_span_both_sides(&self, plane: &crate::sketch::Plane) -> bool {
        let Some((bmin, bmax)) = self.bounds else {
            return false;
        };
        let n = plane.normal();
        let o = plane.origin;
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        for ix in 0..2 {
            for iy in 0..2 {
                for iz in 0..2 {
                    let c = glam::DVec3::new(
                        if ix == 0 { bmin.x } else { bmax.x },
                        if iy == 0 { bmin.y } else { bmax.y },
                        if iz == 0 { bmin.z } else { bmax.z },
                    );
                    let d = (c - o).dot(n);
                    mn = mn.min(d);
                    mx = mx.max(d);
                }
            }
        }
        mn < -0.3 && mx > 0.3
    }

    fn min_dist(&self, p: glam::DVec3) -> f64 {
        self.points
            .iter()
            .map(|q| (*q - p).length_squared())
            .reduce(f64::min)
            .map_or(f64::INFINITY, f64::sqrt)
    }

    fn point_in_bounds(&self, p: glam::DVec3, pad: f64) -> bool {
        let Some((bmin, bmax)) = self.bounds else {
            return true;
        };
        p.x >= bmin.x - pad
            && p.x <= bmax.x + pad
            && p.y >= bmin.y - pad
            && p.y <= bmax.y + pad
            && p.z >= bmin.z - pad
            && p.z <= bmax.z + pad
    }
}

/// Извлекает кандидатов плоскости эскиза из ортонормированных матриц `12 f64`: `(plane, has_scale_1)`.
fn extract_plane_candidates(block: &[u8]) -> Vec<(crate::sketch::Plane, bool)> {
    let mut primary = Vec::new();
    let mut secondary = Vec::new();
    let push_matrix = |dst: &mut Vec<(crate::sketch::Plane, bool)>, v: &[f64; 12], scale1: bool| {
        let x = glam::DVec3::new(v[0], v[1], v[2]);
        let y = glam::DVec3::new(v[3], v[4], v[5]);
        let z = glam::DVec3::new(v[6], v[7], v[8]);
        let o = [v[9], v[10], v[11]];
        // В SolidWorks MathTransform эскиза: столбцы R — базис SW->мировые, o = -R * origin_sw (cols + inv_r).
        let wx2 = sw_dir_64([v[0], v[3], v[6]]).normalize();
        let wy2 = sw_dir_64([v[1], v[4], v[7]]).normalize();
        let wx1 = sw_dir_64([v[0], v[1], v[2]]).normalize();
        let wy1 = sw_dir_64([v[3], v[4], v[5]]).normalize();
        let ov = glam::DVec3::from_array(o);
        let orig = sw_pt_64(o);
        let c0 = glam::DVec3::new(v[0], v[3], v[6]);
        let c1 = glam::DVec3::new(v[1], v[4], v[7]);
        let c2 = glam::DVec3::new(v[2], v[5], v[8]);
        let orig_inv_r = sw_pt_64([-x.dot(ov), -y.dot(ov), -z.dot(ov)]);
        let orig_inv_c = sw_pt_64([-c0.dot(ov), -c1.dot(ov), -c2.dot(ov)]);
        for oi in [orig_inv_r, orig_inv_c, orig] {
            dst.push((crate::sketch::Plane { origin: oi, x: wx2, y: wy2 }, scale1));
            dst.push((crate::sketch::Plane { origin: oi, x: wx1, y: wy1 }, scale1));
        }
    };
    let parse_at = |off: usize| -> Option<[f64; 12]> {
        if off + 96 > block.len() {
            return None;
        }
        let mut v = [0.0f64; 12];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = f64_at(block, off + i * 8);
        }
        if !v.iter().all(|x| x.is_finite() && x.abs() <= 20.0) {
            return None;
        }
        let x = glam::DVec3::new(v[0], v[1], v[2]);
        let y = glam::DVec3::new(v[3], v[4], v[5]);
        let z = glam::DVec3::new(v[6], v[7], v[8]);
        let unit_ok = [x, y, z].iter().all(|a| (a.length_squared() - 1.0).abs() < 1e-4);
        let ortho_ok = x.dot(y).abs() < 1e-4
            && x.dot(z).abs() < 1e-4
            && y.dot(z).abs() < 1e-4
            && x.cross(y).dot(z) > 0.99;
        (unit_ok && ortho_ok).then_some(v)
    };

    // Проход 1: точные MathTransform эскиза (`scale == 1.0`), шаг 1 байт — не перепрыгиваются невыровненные матрицы.
    let mut off = 0usize;
    while off + 104 <= block.len() {
        if (f64_at(block, off + 96) - 1.0).abs() < 1e-4 {
            if let Some(v) = parse_at(off) {
                push_matrix(&mut primary, &v, true);
                off += 96;
                continue;
            }
        }
        off += 1;
    }
    // Проход 2: прочие ортонормированные матрицы, если точных `scale == 1.0` не нашлось.
    if primary.is_empty() {
        let mut off2 = 0usize;
        while off2 + 96 <= block.len() {
            if let Some(v) = parse_at(off2) {
                push_matrix(&mut secondary, &v, false);
                off2 += 96;
                continue;
            }
            off2 += 2;
        }
    }
    primary.extend(secondary);
    primary.extend([
        (crate::sketch::Plane::FRONT, false),
        (crate::sketch::Plane::TOP, false),
        (crate::sketch::Plane::RIGHT, false),
    ]);
    primary
}

/// Выбирает плоскость эскиза, наилучшим образом согласованную с геометрией `DisplayLists`.
fn choose_sketch_plane(
    block: &[u8],
    shapes: &[crate::sketch::SketchShape],
    ref_geom: &RefGeometry,
    fallback: crate::sketch::Plane,
) -> crate::sketch::Plane {
    let mut candidates = extract_plane_candidates(block);
    let sample_src: Vec<glam::DVec2> = {
        let nc: Vec<_> = shapes
            .iter()
            .filter(|sh| !sh.is_construction())
            .flat_map(|sh| sh.outline())
            .collect();
        if nc.is_empty() {
            shapes.iter().flat_map(|sh| sh.outline()).collect()
        } else {
            nc
        }
    };
    let step = (sample_src.len() / 60).max(1);
    let sample_pts: Vec<glam::DVec2> = sample_src.into_iter().step_by(step).take(60).collect();
    if sample_pts.is_empty() || ref_geom.bounds.is_none() {
        return candidates.into_iter().next().map_or(fallback, |(p, _)| p);
    }

    // Если матриц преобразования в блоке эскиза не было (эскиз создан прямо на плоской грани),
    // добавляем кандидатов со смещением к подходящим плоским граням `DisplayLists`.
    let has_block_mats = candidates.len() > 3;
    if !has_block_mats {
        let c2 = sample_pts.iter().copied().sum::<glam::DVec2>() / sample_pts.len() as f64;
        let (mut mn2, mut mx2) = (glam::DVec2::splat(f64::INFINITY), glam::DVec2::splat(f64::NEG_INFINITY));
        for &p in &sample_pts {
            mn2 = mn2.min(p);
            mx2 = mx2.max(p);
        }
        let ext2 = mx2 - mn2;
        let base_planes = [
            fallback,
            crate::sketch::Plane::FRONT,
            crate::sketch::Plane::TOP,
            crate::sketch::Plane::RIGHT,
        ];
        let mut extra = Vec::new();
        for bp in base_planes {
            let bn = bp.normal();
            for pf in &ref_geom.planar_faces {
                if pf.normal.dot(bn).abs() > 0.99 {
                    let pf_ext = pf.bmax - pf.bmin;
                    let pf_c = (pf.bmin + pf.bmax) * 0.5;
                    let p0 = bp.to_world(c2);
                    let dn = (pf.origin - p0).dot(bn);
                    // Либо чистый сдвиг вдоль нормали, либо перенос центра эскиза в центр совпадающей по размеру грани.
                    extra.push((
                        crate::sketch::Plane {
                            origin: bp.origin + bn * dn,
                            x: bp.x,
                            y: bp.y,
                        },
                        false,
                    ));
                    let du = (pf_c - bp.to_world(c2)).dot(bp.x);
                    let dv = (pf_c - bp.to_world(c2)).dot(bp.y);
                    let size_u = pf_ext.dot(bp.x).abs();
                    let size_v = pf_ext.dot(bp.y).abs();
                    if (size_u - ext2.x).abs() < 0.8 && (size_v - ext2.y).abs() < 0.8 {
                        extra.push((
                            crate::sketch::Plane {
                                origin: bp.origin + bn * dn + bp.x * du + bp.y * dv,
                                x: bp.x,
                                y: bp.y,
                            },
                            false,
                        ));
                    }
                }
            }
        }
        extra.extend(candidates);
        candidates = extra;
    }

    let mut best = candidates[0].0;
    let mut best_score = f64::NEG_INFINITY;
    let cand_len = candidates.len();
    for (idx, (cand, is_math_xf)) in candidates.into_iter().enumerate() {
        let mut in_box = 0usize;
        let mut on_matching_face = 0usize;
        let mut dist_sum = 0.0f64;
        let cn = cand.normal();
        for &p2 in &sample_pts {
            let p3 = cand.to_world(p2);
            if ref_geom.point_in_bounds(p3, 1.5) {
                in_box += 1;
            }
            dist_sum += ref_geom.min_dist(p3);
            if ref_geom.planar_faces.iter().any(|pf| {
                pf.normal.dot(cn).abs() > 0.99
                    && (p3 - pf.origin).dot(pf.normal).abs() < 0.25
                    && pf.contains_projected(p3, 2.0)
            }) {
                on_matching_face += 1;
            }
        }
        let frac = in_box as f64 / sample_pts.len() as f64;
        let face_frac = on_matching_face as f64 / sample_pts.len() as f64;
        let mean_dist = dist_sum / sample_pts.len() as f64;
        let is_block_mat = has_block_mats && idx + 3 < cand_len;
        // Точный MathTransform эскиза (`scale == 1.0`) и его столбцовый базис (`idx % 2 == 0`) всегда в приоритете.
        let xf_bonus = if is_math_xf {
            30.0 + if idx % 2 == 0 { 15.0 } else { 0.0 }
        } else if is_block_mat {
            5.0 + if idx % 2 == 0 { 1.0 } else { 0.0 }
        } else {
            0.0
        };
        // Если эскиз прямо на предшествующей вспомогательной плоскости (`Плоскость1/2`), сохраняем её начало координат.
        let same_as_fallback = if (cand.origin - fallback.origin).length() < 0.2
            && cn.dot(fallback.normal()).abs() > 0.99
        {
            8.0
        } else {
            0.0
        };
        let near_zero = if !is_math_xf && cand.origin.length() < 1e-3 { 0.05 } else { 0.0 };
        let order_bias = -(idx as f64) * 1e-4;
        let score =
            frac * 10.0 + face_frac * 12.0 + xf_bonus + same_as_fallback + near_zero - mean_dist * 0.15 + order_bias;
        if score > best_score {
            best_score = score;
            best = cand;
        }
    }
    best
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
        // Иногда перед 12-байтной ссылкой `<tag><id>ffffffff00000000` стоит 2-байтный нулевой разделитель.
        if block[cur..cur + 2] == [0x00, 0x00]
            && cur + 14 <= block.len()
            && block[cur + 6..cur + 10] == [0xff, 0xff, 0xff, 0xff]
        {
            cur += 2;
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

/// Возвращает замкнутые и разомкнутые 2D-контуры эскиза и точки внешних ссылок (`k0 == 8`).
fn extract_sketch_shapes(
    block: &[u8],
    handle_tags: &mut std::collections::HashMap<[u8; 2], HandleKind>,
    saw_arc_globally: &mut bool,
) -> (Vec<crate::sketch::SketchShape>, Vec<glam::DVec2>) {
    use crate::sketch::{bulge_through, PathPoint, SketchShape};
    use glam::DVec2;
    use std::collections::BTreeMap;

    if !find_all(block, b"sgArcHandle").is_empty() {
        *saw_arc_globally = true;
    }
    let has_slot = !find_all(block, b"sgSlot").is_empty();
    let pt_offsets = sketch_point_offsets(block);

    // Определяем теги `Line` и `Arc`: проверяем объявления `sgLineHandle`/`sgArcHandle`
    // (только если за именем следует 12-байтный тег того же типа? Нет: в SolidWorks `ff ff 01 00 <cname>`
    // само содержит id в своих 10 байтах, а следующий элемент списка — другой handle той же точки!).
    // Поэтому надёжнее классифицировать 2-байтные теги по присутствию `k0 == 2` (центры дуг) в `counts`.
    let mut line_tag: Option<[u8; 2]> = None;
    let mut arc_tag: Option<[u8; 2]> = None;
    let has_line = handle_tags.values().any(|&k| k == HandleKind::Line);
    let has_arc = handle_tags.values().any(|&k| k == HandleKind::Arc);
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
                if block[cur..cur + 2] == [0x00, 0x00]
                    && cur + 14 <= block.len()
                    && block[cur + 6..cur + 10] == [0xff, 0xff, 0xff, 0xff]
                {
                    cur += 2;
                }
                if cur + 6 <= block.len() && block[cur..cur + 4] == [0xff, 0xff, 0x01, 0x00] {
                    let clen = u16_at(block, cur + 4) as usize;
                    if !(3..=40).contains(&clen) || cur + 6 + clen + 10 > block.len() {
                        break;
                    }
                    let cname = String::from_utf8_lossy(&block[cur + 6..cur + 6 + clen]);
                    if cname.contains("Arc") {
                        *saw_arc_globally = true;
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
        let known_line = handle_tags
            .iter()
            .find_map(|(t, &k)| (k == HandleKind::Line).then_some(*t));
        let known_arc = handle_tags
            .iter()
            .find_map(|(t, &k)| (k == HandleKind::Arc).then_some(*t));
        // Сначала находим тег дуг (обязательно присутствует на точках центров `k0 == 2`), затем линии.
        if known_arc.is_none() {
            if let Some((tag, _)) = counts
                .iter()
                .filter(|(t, _)| Some(**t) != known_line)
                .filter(|(_, (_, c_n))| *c_n > 0)
                .max_by_key(|(_, (n, c_n))| (*c_n, *n))
            {
                arc_tag = Some(*tag);
            }
        }
        if known_line.is_none() {
            if let Some((tag, _)) = counts
                .iter()
                .filter(|(t, _)| Some(**t) != known_arc && Some(**t) != arc_tag)
                .filter(|(_, (n, c_n))| *c_n == 0 && *n >= 2)
                .max_by_key(|(_, (n, _))| *n)
            {
                line_tag = Some(*tag);
            }
        }
        if !has_arc && arc_tag.is_none() && *saw_arc_globally {
            if let Some((tag, _)) = counts
                .iter()
                .filter(|(t, _)| Some(**t) != known_line && Some(**t) != line_tag)
                .filter(|(_, (n, _))| *n >= 2)
                .max_by_key(|(_, (n, _))| *n)
            {
                arc_tag = Some(*tag);
            }
        }
    }
    if let Some(t) = line_tag {
        handle_tags.insert(t, HandleKind::Line);
    }
    if let Some(t) = arc_tag {
        handle_tags.insert(t, HandleKind::Arc);
    }
    let mut local_tags = handle_tags.clone();

    let mut lines = BTreeMap::<u16, Vec<DVec2>>::new();
    let mut arcs = BTreeMap::<u16, (Vec<DVec2>, Option<DVec2>)>::new();
    let mut hidden_centers = Vec::<DVec2>::new();
    let mut slot_centers = Vec::<DVec2>::new();
    let mut ext_pts = Vec::<DVec2>::new();
    let mut last_unhandled_k0: Option<DVec2> = None;
    let mut circle_pairs = Vec::<(DVec2, DVec2)>::new();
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
        let pos = DVec2::new(x * 1000.0, y * 1000.0);
        if k0 == 1 {
            slot_centers.push(pos);
        }
        if k0 == 8 {
            ext_pts.push(pos);
        }
        let handles = if cnt > 0 && k0 < 6 {
            read_point_handles(block, at + 20, cnt, &mut local_tags)
        } else {
            Vec::new()
        };
        let mut used_known = false;
        for &(kind, id) in &handles {
            match kind {
                HandleKind::Line => {
                    if k0 == 0 {
                        used_known = true;
                        let entry = lines.entry(id).or_default();
                        if !entry.iter().any(|q| (*q - pos).length() < 1e-4) {
                            entry.push(pos);
                        }
                    }
                }
                HandleKind::Arc => {
                    used_known = true;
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
        // В SW2022+ окружность часто задаётся парой: точка контура (k0=0 без дескриптора) сразу перед центром (k0=2).
        if k0 == 2 {
            if let Some(p0) = last_unhandled_k0.take() {
                let r = (p0 - pos).length();
                if (0.05..=200.0).contains(&r) {
                    circle_pairs.push((pos, p0));
                }
            }
        } else if k0 == 0 && !used_known {
            hidden_centers.push(pos);
            last_unhandled_k0 = Some(pos);
        } else {
            last_unhandled_k0 = None;
        }
    }

    #[derive(Clone, Copy)]
    struct Seg {
        a: DVec2,
        b: DVec2,
        bulge: f64,
    }
    let mut segs = Vec::<Seg>::new();
    let mut shapes = Vec::new();
    let mut arc_midpoints = Vec::<DVec2>::new();
    let mut used_circle_centers = Vec::<DVec2>::new();
    let line_pairs: Vec<(DVec2, DVec2)> = lines
        .into_values()
        .filter_map(|pts| {
            (pts.len() == 2 && (pts[0] - pts[1]).length() > 0.02).then(|| (pts[0], pts[1]))
        })
        .collect();

    for (pts, center) in arcs.into_values() {
        if pts.len() == 1 {
            if let Some(c) = center {
                let r = (pts[0] - c).length();
                if r > 0.05 {
                    used_circle_centers.push(c);
                    shapes.push(SketchShape::Circle { cx: c.x, cy: c.y, r });
                }
            }
            continue;
        }
        if pts.len() == 2 && (pts[0] - pts[1]).length() > 0.02 {
            if let Some(c) = center {
                used_circle_centers.push(c);
            }
            let mid = (pts[0] + pts[1]) * 0.5;
            let chord = (pts[0] - pts[1]).length();
            // Ищем скрытый центр дуги среди точек `k0 == 0` без сегментного тега (`0000#0`),
            // либо центр полукруга паза (`k0 == 1`) строго посередине хорды.
            let max_r = (chord * 4.0).max(250.0);
            let resolved_center = center
                .or_else(|| {
                    hidden_centers
                        .iter()
                        .copied()
                        .filter(|c| {
                            let d0 = (*c - pts[0]).length();
                            let d1 = (*c - pts[1]).length();
                            d0 > 0.05 && d0 <= max_r && (d0 - d1).abs() < 0.05
                        })
                        .min_by(|u, v| {
                            (*u - pts[0])
                                .length_squared()
                                .total_cmp(&(*v - pts[0]).length_squared())
                        })
                })
                .or_else(|| {
                    if chord <= 25.0 {
                        slot_centers
                            .iter()
                            .copied()
                            .find(|c| (*c - mid).length() < 0.05)
                    } else {
                        None
                    }
                });
            let bulge = if let Some(c) = resolved_center {
                arc_midpoints.push(c);
                let da = pts[0] - c;
                let db = pts[1] - c;
                let r = da.length();
                if r > 1e-4 && (db.length() - r).abs() < r.max(1.0) * 0.2 {
                    let cross = da.perp_dot(db);
                    let dot = da.dot(db);
                    if cross.abs() < 1e-5 * r * r && dot < 0.0 {
                        // Для 180° дуги выбираем сторону по касательной к примыкающему отрезку,
                        // а при отсутствии стыка — наружу от центров пазов.
                        let d_vec = pts[1] - pts[0];
                        let n_left = DVec2::new(-d_vec.y, d_vec.x).normalize_or_zero();
                        let mid_plus = c + n_left * r;
                        let mid_minus = c - n_left * r;
                        let mut tangent_mid: Option<DVec2> = None;
                        for &(la, lb) in &line_pairs {
                            let tan_dir = if (la - pts[0]).length() < 1e-2 {
                                Some(la - lb)
                            } else if (lb - pts[0]).length() < 1e-2 {
                                Some(lb - la)
                            } else if (la - pts[1]).length() < 1e-2 {
                                Some(la - lb)
                            } else if (lb - pts[1]).length() < 1e-2 {
                                Some(lb - la)
                            } else {
                                None
                            };
                            if let Some(td) = tan_dir {
                                let proj = (mid_plus - c).dot(td);
                                if proj.abs() > 1e-3 {
                                    tangent_mid = Some(if proj >= 0.0 { mid_plus } else { mid_minus });
                                    break;
                                }
                            }
                        }
                        let chosen_mid = tangent_mid.unwrap_or_else(|| {
                            let ref_pt = slot_centers
                                .iter()
                                .copied()
                                .min_by(|u, v| {
                                    (*u - c).length_squared().total_cmp(&(*v - c).length_squared())
                                })
                                .unwrap_or(c);
                            let n_out = (c - ref_pt).normalize_or_zero();
                            if n_out.length_squared() > 0.5 && (mid_plus - c).dot(n_out) < 0.0 {
                                mid_minus
                            } else {
                                mid_plus
                            }
                        });
                        bulge_through(pts[0], pts[1], chosen_mid)
                    } else {
                        let ang = cross.atan2(dot);
                        let mid_ang = da.y.atan2(da.x) + ang * 0.5;
                        let mid = c + DVec2::new(mid_ang.cos(), mid_ang.sin()) * r;
                        bulge_through(pts[0], pts[1], mid)
                    }
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let b = if bulge.abs() < 1e-4 { 0.0 } else { bulge.clamp(-10.0, 10.0) };
            segs.push(Seg { a: pts[0], b: pts[1], bulge: b });
        }
    }

    for (pa, pb) in line_pairs {
        let mid_count = [pa, pb]
            .iter()
            .filter(|p| arc_midpoints.iter().any(|m| (**p - *m).length() < 1e-2))
            .count();
        if has_slot && mid_count == 2 {
            continue;
        }
        segs.push(Seg { a: pa, b: pb, bulge: 0.0 });
    }

    // Сцепляем сегменты в замкнутые (и оставшиеся открытые) контуры.
    let near = |u: DVec2, v: DVec2| (u - v).length() < 1e-2;
    let mut used = vec![false; segs.len()];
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
            if let Some((next_i, rev)) = (0..segs.len()).find_map(|j| {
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
            }) {
                used[next_i] = true;
                let s = segs[next_i];
                let (end_pt, bulge) = if rev { (s.a, -s.bulge) } else { (s.b, s.bulge) };
                pts.last_mut().unwrap().bulge = bulge;
                pts.push(PathPoint::new(end_pt));
                continue;
            }
            if let Some((prev_i, rev_p)) = (0..segs.len()).find_map(|j| {
                if used[j] {
                    return None;
                }
                if near(segs[j].b, head) {
                    Some((j, false))
                } else if near(segs[j].a, head) {
                    Some((j, true))
                } else {
                    None
                }
            }) {
                used[prev_i] = true;
                let s = segs[prev_i];
                let (new_head, b) = if rev_p { (s.b, -s.bulge) } else { (s.a, s.bulge) };
                pts.insert(
                    0,
                    PathPoint { id: 0, x: new_head.x, y: new_head.y, bulge: b, ..Default::default() },
                );
                continue;
            }
            break;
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
    for (c, p0) in circle_pairs {
        if !used_circle_centers.iter().any(|u| (*u - c).length() < 1e-2) {
            let r = (p0 - c).length();
            if r > 0.05 {
                used_circle_centers.push(c);
                shapes.push(SketchShape::Circle { cx: c.x, cy: c.y, r });
            }
        }
    }
    (shapes, ext_pts)
}

#[derive(Default)]
struct OpParamsParsed {
    d1: Option<f64>,
    d2: Option<f64>,
    start_offset: Option<f64>,
    thin_wall: Option<f64>,
    up_to_surface: bool,
    sketch_ref: Option<String>,
    region_idx: Option<usize>,
}

/// Ищет размеры `D1`/`D2`/`D19`/`D5` в миллиметрах и ссылку вида `ЭскизN<K>` в блоке операции.
fn extract_op_params(block: &[u8], str_tag: [u8; 2]) -> OpParamsParsed {
    let mut out = OpParamsParsed::default();
    for s in scan_tagged_strings(block, str_tag) {
        // Не залезаем в дочерние массивы/зеркала внутри блока (их `D1`/`D2` — шаг массива, а не глубина выдавливания).
        if s.text.contains("массив")
            || s.text.contains("Pattern")
            || s.text.contains("Зеркал")
            || s.text.contains("Mirror")
        {
            break;
        }
        if out.sketch_ref.is_none()
            && s.text.contains('<')
            && (s.text.starts_with("Эскиз") || s.text.starts_with("Sketch"))
        {
            if let Some((base, rest)) = s.text.split_once('<') {
                if !base.is_empty() {
                    out.sketch_ref = Some(base.to_string());
                    if let Some(num) = rest.strip_suffix('>').and_then(|n| n.parse::<usize>().ok()) {
                        if num >= 1 {
                            out.region_idx = Some(num - 1);
                        }
                    }
                }
            }
        }
        let is_d1 = matches!(s.text.as_str(), "D1" | "Расстояние1" | "Радиус1");
        let is_d2 = matches!(s.text.as_str(), "D2" | "Расстояние2");
        let is_d19 = s.text == "D19";
        let is_wall = matches!(s.text.as_str(), "D5" | "D6");
        if (is_d1 && out.d1.is_none() && !out.up_to_surface)
            || (is_d2 && out.d2.is_none())
            || (is_d19 && out.start_offset.is_none())
            || (is_wall && out.thin_wall.is_none())
        {
            for off in [18usize, 22, 16, 20, 24] {
                if s.end + off + 8 <= block.len() {
                    let v = f64_at(block, s.end + off);
                    if v.is_finite() {
                        if is_d1 && (1e-6..8e-5).contains(&v.abs()) {
                            out.up_to_surface = true;
                            break;
                        }
                        if (8e-5..10.0).contains(&v.abs()) {
                            let mm = v.abs() * 1000.0;
                            if is_d1 {
                                out.d1 = Some(mm);
                            } else if is_d2 {
                                out.d2 = Some(mm);
                            } else if is_d19 {
                                if mm >= 0.2 {
                                    out.start_offset = Some(mm);
                                }
                            } else if (0.1..=20.0).contains(&mm) {
                                out.thin_wall = Some(mm);
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
    out
}

fn extract_pattern_int(block: &[u8], s: &TaggedString) -> Option<u32> {
    for off in [22usize, 18, 20, 24] {
        if s.end + off + 4 <= block.len() {
            let n = u32::from_le_bytes(block[s.end + off..s.end + off + 4].try_into().unwrap());
            if (1..=500).contains(&n) {
                return Some(n);
            }
        }
    }
    None
}

fn extract_pattern_len_mm(block: &[u8], s: &TaggedString) -> Option<f64> {
    for off in [22usize, 18, 20, 24] {
        if s.end + off + 8 <= block.len() {
            let v = f64_at(block, s.end + off);
            if v.is_finite() && (1e-4..10.0).contains(&v.abs()) {
                return Some(v.abs() * 1000.0);
            }
        }
    }
    None
}

struct LinearPatternParsed {
    count1: u32,
    spacing1: f64,
    count2: u32,
    spacing2: f64,
}

fn extract_linear_pattern_params(block: &[u8], str_tag: [u8; 2]) -> LinearPatternParsed {
    let mut out = LinearPatternParsed {
        count1: 2,
        spacing1: 10.0,
        count2: 1,
        spacing2: 10.0,
    };
    let mut got_c1 = false;
    let mut got_c2 = false;
    let mut got_s1 = false;
    let mut got_s2 = false;
    for s in scan_tagged_strings(block, str_tag) {
        match s.text.as_str() {
            "D1" if !got_c1 => {
                if let Some(n) = extract_pattern_int(block, &s) {
                    out.count1 = n;
                    got_c1 = true;
                }
            }
            "D2" if !got_c2 => {
                if let Some(n) = extract_pattern_int(block, &s) {
                    out.count2 = n;
                    got_c2 = true;
                }
            }
            "D3" if !got_s1 => {
                if let Some(mm) = extract_pattern_len_mm(block, &s) {
                    out.spacing1 = mm;
                    got_s1 = true;
                }
            }
            "D4" if !got_s2 => {
                if let Some(mm) = extract_pattern_len_mm(block, &s) {
                    out.spacing2 = mm;
                    got_s2 = true;
                }
            }
            _ => {}
        }
    }
    out
}

fn dist_pt_to_seg(p: glam::DVec2, a: glam::DVec2, b: glam::DVec2) -> f64 {
    let ab = b - a;
    let l2 = ab.length_squared();
    if l2 < 1e-12 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / l2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

fn pt_on_closed_boundary(p: glam::DVec2, polys: &[Vec<glam::DVec2>]) -> bool {
    polys.iter().any(|poly| {
        if poly.len() < 2 {
            return false;
        }
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            if dist_pt_to_seg(p, a, b) < 0.08 {
                return true;
            }
        }
        false
    })
}

/// Для открытых П-контуров (3+ точек) с внешними ссылками замыкает профиль,
/// сохраняет линии-разделители областей (если эскиз используется с `<K>`),
/// а осевые/одиночные незамкнутые контуры переводит в линии построения.
fn close_ext_contours(
    sketch: &mut crate::sketch::Sketch,
    has_ext_refs: bool,
    ext_pts: &[glam::DVec2],
    keep_dividers: bool,
) {
    // Сначала замыкаем почти сомкнутые внешние контуры (зазор ≤ 2 мм), не строя ложных длинных диагоналей.
    for sh in &mut sketch.shapes {
        if let crate::sketch::SketchShape::Path { points, closed } = sh {
            if !*closed && points.len() >= 4 {
                if let (Some(a), Some(b)) = (points.first(), points.last()) {
                    let gap = glam::DVec2::new(a.x - b.x, a.y - b.y).length();
                    if gap <= 2.0 {
                        *closed = true;
                    }
                }
            }
        }
    }
    let closed_polys: Vec<Vec<glam::DVec2>> = sketch
        .shapes
        .iter()
        .filter(|s| s.is_closed() && !s.is_construction())
        .map(|s| s.outline())
        .collect();
    let has_closed = !closed_polys.is_empty();
    for sh in &mut sketch.shapes {
        if let crate::sketch::SketchShape::Path { points, closed } = sh {
            if !*closed {
                let gap = points
                    .first()
                    .zip(points.last())
                    .map_or(f64::INFINITY, |(a, b)| {
                        glam::DVec2::new(a.x - b.x, a.y - b.y).length()
                    });
                let touches_ext = !ext_pts.is_empty()
                    && points.first().zip(points.last()).is_some_and(|(a, b)| {
                        let pa = glam::DVec2::new(a.x, a.y);
                        let pb = glam::DVec2::new(b.x, b.y);
                        ext_pts.iter().any(|q| (*q - pa).length() < 0.05)
                            || ext_pts.iter().any(|q| (*q - pb).length() < 0.05)
                    });
                let is_divider = keep_dividers
                    && has_closed
                    && points.first().zip(points.last()).is_some_and(|(a, b)| {
                        let pa = glam::DVec2::new(a.x, a.y);
                        let pb = glam::DVec2::new(b.x, b.y);
                        pt_on_closed_boundary(pa, &closed_polys)
                            && pt_on_closed_boundary(pb, &closed_polys)
                    });
                if has_ext_refs && points.len() >= 3 && (touches_ext || (!has_closed && gap <= 25.0)) {
                    *closed = true;
                } else if is_divider {
                    for p in points.iter_mut() {
                        p.construction = false;
                    }
                } else if has_closed {
                    for p in points.iter_mut() {
                        p.construction = true;
                    }
                }
            }
        }
    }
}

/// Оценивает оба направления `flip` (`false`/`true`) для бобышки/выреза: возвращает `(best_flip, score_margin)`.
fn pick_best_extrude_flip_fast(
    sketch: &crate::sketch::Sketch,
    depth: f64,
    is_cut: bool,
    ref_geom: &RefGeometry,
) -> (bool, f64) {
    if ref_geom.bounds.is_none() {
        return (false, 100.0);
    }
    let pts2: Vec<glam::DVec2> = sketch
        .shapes
        .iter()
        .filter(|s| !s.is_construction())
        .flat_map(|s| s.outline())
        .take(32)
        .collect();
    if pts2.is_empty() {
        return (false, 100.0);
    }
    let c2 = pts2.iter().copied().sum::<glam::DVec2>() / pts2.len() as f64;
    let c3 = sketch.plane.to_world(c2);
    let n = sketch.plane.normal();
    let d = depth.max(1.0);
    let mut scores = [0.0f64; 2];
    for (idx, &flip) in [false, true].iter().enumerate() {
        let sign = if flip { -1.0 } else { 1.0 };
        let dir = n * sign;
        let mut inside = 0usize;
        let mut on_face = 0usize;
        let mut min_d = 0.0f64;
        for &p2 in &pts2 {
            let p0 = sketch.plane.to_world(p2);
            let p_end = p0 + dir * d;
            let p_mid = p0 + dir * (d * 0.5);
            if ref_geom.point_in_bounds(p_end, 1.5) && ref_geom.point_in_bounds(p_mid, 1.5) {
                inside += 1;
            }
            if ref_geom.planar_faces.iter().any(|pf| {
                pf.normal.dot(dir).abs() > 0.985
                    && (p_end - pf.origin).dot(dir).abs() < 0.35
                    && pf.contains_projected(p_end, 2.0)
            }) {
                on_face += 1;
            }
            min_d += ref_geom.min_dist(p_end);
        }
        let end_c = c3 + dir * d;
        let cap_outward = if !is_cut
            && ref_geom.planar_faces.iter().any(|pf| {
                pf.normal.dot(dir) > 0.98
                    && (end_c - pf.origin).dot(dir).abs() < 0.35
                    && pf.contains_projected(end_c, 2.5)
            }) {
            25.0
        } else {
            0.0
        };
        let frac = inside as f64 / pts2.len() as f64;
        let face_frac = on_face as f64 / pts2.len() as f64;
        let dist_term = if is_cut { 0.0 } else { min_d / pts2.len() as f64 };
        scores[idx] = frac * 100.0 + face_frac * 40.0 + cap_outward - dist_term;
    }
    let margin = (scores[0] - scores[1]).abs();
    (scores[1] > scores[0], margin)
}

fn set_feature_edges(part: &mut crate::model::Part, op_id: u64, pts: Vec<glam::DVec3>) {
    if let Some(f) = part.feature_mut(op_id) {
        match &mut f.kind {
            crate::model::FeatureKind::Fillet { edges, .. }
            | crate::model::FeatureKind::Chamfer { edges, .. } => *edges = pts,
            _ => {}
        }
    }
}

/// Подбирает рёбра текущего тела, отсутствующие (скруглённые/снятые фаской) на эталонной сетке `DisplayLists`.
fn pick_edges_for_blend(
    part: &mut crate::model::Part,
    eng: &mut crate::model::CadEngine,
    op_id: u64,
    dim: f64,
    is_chamfer: bool,
    ref_geom: &RefGeometry,
) {
    if ref_geom.points.is_empty() || dim < 0.05 {
        return;
    }
    let Some(cur_shape) = eng.rebuild(part, Some(op_id)) else {
        return;
    };
    if cur_shape.mesh_with_tolerance(1.0).is_err() {
        return;
    }
    let expected = dim * if is_chamfer { 0.293 } else { 0.414 };
    let (lo, hi) = if dim >= 10.0 {
        let tol = (dim * 0.08).max(0.45);
        ((expected - tol).max(0.08), expected + tol)
    } else {
        let lo = (dim * 0.20).max(0.08);
        (lo, (dim * 0.65).max(lo + 0.5))
    };
    let try_on_shape = |shape: &opencascade::primitives::Shape| -> Option<Vec<glam::DVec3>> {
        let mut scored = Vec::<(f64, opencascade::primitives::Edge, glam::DVec3)>::new();
        for edge in shape.unique_edges() {
            let pts: Vec<glam::DVec3> = edge.approximation_segments().collect();
            if pts.len() < 2 {
                continue;
            }
            let len: f64 = pts.windows(2).map(|w| (w[1] - w[0]).length()).sum();
            if len < 0.5 {
                continue;
            }
            let mid = crate::mesh::polyline_mid(&pts);
            let d = ref_geom.min_dist(mid);
            if (lo..=hi).contains(&d) {
                scored.push(((d - expected).abs(), edge, mid));
            }
        }
        if scored.is_empty() {
            return None;
        }
        scored.sort_by(|a, b| a.0.total_cmp(&b.0));
        let top: Vec<_> = scored.into_iter().take(10).collect();
        let batch_edges: Vec<&opencascade::primitives::Edge> =
            top.iter().take(6).map(|(_, e, _)| e).collect();
        let batch_pts: Vec<glam::DVec3> = top.iter().take(6).map(|(_, _, p)| *p).collect();

        let try_build = |edges: &[&opencascade::primitives::Edge]| -> Option<opencascade::primitives::Shape> {
            let res = if is_chamfer {
                shape.try_chamfer_edges(dim, edges.iter().copied())
            } else {
                shape.try_fillet_edges(dim, edges.iter().copied())
            }?;
            let ok = res.faces().all(|f| f.surface_area() > 0.0) && res.mesh_with_tolerance(1.0).is_ok();
            ok.then_some(res)
        };

        if try_build(&batch_edges).is_some() {
            return Some(batch_pts);
        }
        for (_, e, pt) in top {
            if try_build(&[&e]).is_some() {
                return Some(vec![pt]);
            }
        }
        None
    };

    if let Some(pts) = try_on_shape(&cur_shape) {
        set_feature_edges(part, op_id, pts);
    }
}

/// Лёгкая сигнатура сетки `(число_вершин, сумма_координат)` для обнаружения холостого выреза (по воздуху).
fn mesh_sig(shape: &opencascade::primitives::Shape) -> Option<(usize, glam::DVec3)> {
    let mesh = shape.mesh_with_tolerance(2.0).ok()?;
    if mesh.vertices.is_empty() {
        return None;
    }
    let sum = mesh.vertices.iter().copied().fold(glam::DVec3::ZERO, |a, b| a + b);
    Some((mesh.vertices.len(), sum))
}

/// Считает штраф несоответствия сетки `Shape` эталонной геометрии `RefGeometry` (в обе стороны).
fn shape_ref_penalty(
    shape: &opencascade::primitives::Shape,
    ref_geom: &RefGeometry,
    check_rev: bool,
) -> Option<f64> {
    let mesh = shape.mesh_with_tolerance(2.0).ok()?;
    if mesh.vertices.is_empty() {
        return None;
    }
    let step = (mesh.vertices.len() / 80).max(1);
    let mut surface_pts: Vec<glam::DVec3> = mesh.vertices.iter().step_by(step).copied().collect();
    if !mesh.indices.is_empty() {
        let tri_cnt = mesh.indices.len() / 3;
        let t_step = (tri_cnt / 120).max(1);
        for t in mesh.indices.chunks_exact(3).step_by(t_step) {
            let a = mesh.vertices[t[0]];
            let b = mesh.vertices[t[1]];
            let c = mesh.vertices[t[2]];
            surface_pts.push((a + b + c) / 3.0);
        }
    }
    let mut out_cnt = 0usize;
    let mut total = 0usize;
    let mut err_sum = 0.0f64;
    let mut m_min = glam::DVec3::splat(f64::INFINITY);
    let mut m_max = glam::DVec3::splat(f64::NEG_INFINITY);
    for &p in &mesh.vertices {
        m_min = m_min.min(p);
        m_max = m_max.max(p);
    }
    for p in &surface_pts {
        total += 1;
        if !ref_geom.point_in_bounds(*p, 0.8) {
            out_cnt += 1;
        }
        err_sum += ref_geom.min_dist(*p);
    }
    let mut pen = (out_cnt as f64 / total.max(1) as f64) * 500.0 + err_sum / total.max(1) as f64;
    // Проверяем, насколько хорошо габарит и точки эталона покрываются текущим телом.
    if check_rev {
        if let Some((rmin, rmax)) = ref_geom.bounds {
            let expand = (m_max.x.min(rmax.x) - m_min.x.max(rmin.x)).max(0.0)
                + (m_max.y.min(rmax.y) - m_min.y.max(rmin.y)).max(0.0)
                + (m_max.z.min(rmax.z) - m_min.z.max(rmin.z)).max(0.0);
            pen -= expand * 2.0;
        }
        if !ref_geom.points.is_empty() {
            let r_step = (ref_geom.points.len() / 80).max(1);
            let mut rev_sum = 0.0f64;
            let mut rev_n = 0usize;
            for rp in ref_geom.points.iter().step_by(r_step) {
                rev_n += 1;
                let d = surface_pts
                    .iter()
                    .map(|q| (*q - *rp).length_squared())
                    .reduce(f64::min)
                    .map_or(0.0, f64::sqrt);
                rev_sum += d;
            }
            pen += rev_sum / rev_n.max(1) as f64;
        }
    }
    Some(pen)
}

#[derive(Clone, Copy)]
struct ExtrudeCand {
    flip: bool,
    depth: Option<f64>,
    both: Option<bool>,
    through_all: Option<bool>,
    through_all2: Option<bool>,
    depth2: Option<f64>,
    start_offset: Option<f64>,
    fill_all_regions: bool,
}

impl ExtrudeCand {
    fn simple(flip: bool, depth: Option<f64>, start_offset: Option<f64>) -> Self {
        Self {
            flip,
            depth,
            both: None,
            through_all: None,
            through_all2: None,
            depth2: None,
            start_offset,
            fill_all_regions: false,
        }
    }
}

/// Уточняет параметры вытягивания/выреза через OCCT, проверяя реальное изменение тела для вырезов.
fn refine_extrude_candidates_occt(
    part: &mut crate::model::Part,
    eng: &mut crate::model::CadEngine,
    sk_id: u64,
    op_id: u64,
    candidates: &[ExtrudeCand],
    is_cut: bool,
    ref_geom: &RefGeometry,
) {
    let set_params = |p: &mut crate::model::Part, c: ExtrudeCand| {
        if let Some(crate::model::FeatureKind::Sketch(sk)) =
            p.feature_mut(sk_id).map(|f| &mut f.kind)
        {
            if c.fill_all_regions {
                sk.set_all_regions(op_id, true);
            } else {
                sk.region_sel.retain(|(fid, _)| *fid != op_id);
            }
        }
        let start_val = c
            .start_offset
            .map(crate::model::ExtrudeStart::Offset)
            .unwrap_or(crate::model::ExtrudeStart::SketchPlane);
        if let Some(f) = p.feature_mut(op_id) {
            match &mut f.kind {
                crate::model::FeatureKind::Boss { flip, depth, both, depth2, start, .. }
                | crate::model::FeatureKind::ThinBoss { flip, depth, both, depth2, start, .. } => {
                    *flip = c.flip;
                    *start = start_val;
                    if let Some(b) = c.both {
                        *both = b;
                    }
                    if let Some(d) = c.depth {
                        *depth = d;
                        *depth2 = c.depth2.unwrap_or(d);
                    } else if let Some(d2) = c.depth2 {
                        *depth2 = d2;
                    }
                }
                crate::model::FeatureKind::Cut {
                    flip,
                    depth,
                    through_all,
                    both,
                    through_all2,
                    depth2,
                    start,
                    ..
                } => {
                    *flip = c.flip;
                    *start = start_val;
                    if let Some(th) = c.through_all {
                        *through_all = th;
                    }
                    if let Some(b) = c.both {
                        *both = b;
                    }
                    if let Some(th2) = c.through_all2 {
                        *through_all2 = th2;
                    }
                    if let Some(d) = c.depth {
                        *depth = d;
                        *depth2 = c.depth2.unwrap_or(d);
                    } else if let Some(d2) = c.depth2 {
                        *depth2 = d2;
                    }
                }
                _ => {}
            }
        }
    };
    let pre_sig = if is_cut {
        eng.rebuild(part, Some(op_id)).and_then(|s| mesh_sig(&s))
    } else {
        None
    };
    let mut best = candidates[0];
    let mut best_score = f64::INFINITY;
    eng.skip_clean_for = Some(op_id);
    for (idx, &cand) in candidates.iter().enumerate() {
        if std::env::var_os("SLDPRT_TRACE").is_some() {
            eprintln!(
                "  [cand {idx}] op={op_id} fl={} dp={:?} both={:?} st={:?} fill={} -> rebuild...",
                cand.flip, cand.depth, cand.both, cand.start_offset, cand.fill_all_regions
            );
        }
        set_params(part, cand);
        // `op_id` только что добавлен в конец дерева, поэтому передаём `None`, чтобы построить его включительно.
        let shape = eng.rebuild(part, None);
        let has_err = part.feature(op_id).is_some_and(|f| f.error.is_some());
        if !has_err {
            if let Some(sh) = shape.as_ref() {
                if let Some(mut pen) = shape_ref_penalty(sh, ref_geom, true) {
                    if let Some((pn, ps)) = pre_sig {
                        if let Some((cn, cs)) = mesh_sig(sh) {
                            if cn == pn && (cs - ps).length() < 1e-2 {
                                // Вырез в эту сторону не затронул ни одного элемента текущего тела (режет воздух).
                                pen += 10_000.0;
                            }
                        }
                    }
                    // Небольшое преимущество первому кандидату при равенстве.
                    let adj = pen + if idx == 0 { 0.0 } else { 0.1 };
                    if adj < best_score {
                        best_score = adj;
                        best = cand;
                    }
                }
            }
        }
    }
    eng.skip_clean_for = None;
    set_params(part, best);
}

fn expand_start_cands(
    base: &[(bool, Option<f64>)],
    start_offset: Option<f64>,
) -> Vec<ExtrudeCand> {
    let Some(off) = start_offset.filter(|v| v.abs() >= 0.2) else {
        return base
            .iter()
            .map(|&(fl, dp)| ExtrudeCand::simple(fl, dp, None))
            .collect();
    };
    let mut out = Vec::with_capacity(base.len() * 3);
    for &(fl, dp) in base {
        out.push(ExtrudeCand::simple(fl, dp, None));
        out.push(ExtrudeCand::simple(fl, dp, Some(-off)));
        out.push(ExtrudeCand::simple(fl, dp, Some(off)));
    }
    out
}

/// Подбирает область `<K>` эскиза и параметры `ExtrudeCand` через OCCT по минимальному штрафу к эталону.
fn refine_extrude_with_regions(
    part: &mut crate::model::Part,
    eng: &mut crate::model::CadEngine,
    sk_id: u64,
    op_id: u64,
    region_idx: Option<usize>,
    candidates: &[ExtrudeCand],
    is_cut: bool,
    both: bool,
    margin: f64,
    ref_geom: &RefGeometry,
) {
    let regs: Vec<_> = if region_idx.is_some() {
        part.sketch(sk_id)
            .map(|sk| sk.extract_regions())
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.area >= 1.0 && r.outer_poly.len() >= 3)
            .collect()
    } else {
        Vec::new()
    };
    if let Some(reg_i) = region_idx {
        if regs.len() > 1 && regs.len() <= 20 {
            let pre_sig = if is_cut {
                eng.rebuild(part, Some(op_id)).and_then(|s| mesh_sig(&s))
            } else {
                None
            };
            let set_op = |p: &mut crate::model::Part, anchor: glam::DVec2, c: ExtrudeCand| {
                if let Some(crate::model::FeatureKind::Sketch(sk)) =
                    p.feature_mut(sk_id).map(|f| &mut f.kind)
                {
                    sk.region_anchors.retain(|(fid, _)| *fid != op_id);
                    sk.region_anchors.push((op_id, vec![anchor]));
                }
                let start_val = c
                    .start_offset
                    .map(crate::model::ExtrudeStart::Offset)
                    .unwrap_or(crate::model::ExtrudeStart::SketchPlane);
                if let Some(f) = p.feature_mut(op_id) {
                    match &mut f.kind {
                        crate::model::FeatureKind::Boss { flip, depth, both, depth2, start, .. }
                        | crate::model::FeatureKind::ThinBoss { flip, depth, both, depth2, start, .. } => {
                            *flip = c.flip;
                            *start = start_val;
                            if let Some(b) = c.both {
                                *both = b;
                            }
                            if let Some(d) = c.depth {
                                *depth = d;
                                *depth2 = c.depth2.unwrap_or(d);
                            }
                        }
                        crate::model::FeatureKind::Cut {
                            flip,
                            depth,
                            through_all,
                            both,
                            through_all2,
                            depth2,
                            start,
                            ..
                        } => {
                            *flip = c.flip;
                            *start = start_val;
                            if let Some(th) = c.through_all {
                                *through_all = th;
                            }
                            if let Some(b) = c.both {
                                *both = b;
                            }
                            if let Some(th2) = c.through_all2 {
                                *through_all2 = th2;
                            }
                            if let Some(d) = c.depth {
                                *depth = d;
                                *depth2 = c.depth2.unwrap_or(d);
                            }
                        }
                        _ => {}
                    }
                }
            };
            let flip_cands: Vec<ExtrudeCand> = if both {
                vec![candidates[0]]
            } else {
                candidates.to_vec()
            };
            let mut best = (regs[0].anchor, flip_cands[0]);
            let mut best_score = f64::INFINITY;
            eng.skip_clean_for = Some(op_id);
            for (ri, r) in regs.iter().enumerate() {
                for (fi, &cand) in flip_cands.iter().enumerate() {
                    set_op(part, r.anchor, cand);
                    let shape = eng.rebuild(part, None);
                    let has_err = part.feature(op_id).is_some_and(|f| f.error.is_some());
                    if !has_err {
                        if let Some(sh) = shape.as_ref() {
                            if let Some(mut pen) = shape_ref_penalty(sh, ref_geom, true) {
                                if let Some((pn, ps)) = pre_sig {
                                    if let Some((cn, cs)) = mesh_sig(sh) {
                                        if cn == pn && (cs - ps).length() < 1e-2 {
                                            pen += 10_000.0;
                                        }
                                    }
                                }
                                let adj = pen + if fi == 0 { 0.0 } else { 0.05 } + (ri as f64) * 1e-4;
                                if adj < best_score {
                                    best_score = adj;
                                    best = (r.anchor, cand);
                                }
                            }
                        }
                    }
                }
            }
            eng.skip_clean_for = None;
            set_op(part, best.0, best.1);
            return;
        }
        if let Some(crate::model::FeatureKind::Sketch(sk)) =
            part.feature_mut(sk_id).map(|f| &mut f.kind)
        {
            if !sk.shapes.iter().all(|s| s.is_closed() || s.is_construction()) {
                // Если мульти-регионы не собрались, незамкнутые разделители переводим в линии построения.
                for sh in &mut sk.shapes {
                    if let crate::sketch::SketchShape::Path { points, closed } = sh {
                        if !*closed {
                            for p in points {
                                p.construction = true;
                            }
                        }
                    }
                }
            }
            if sk
                .shapes
                .get(reg_i)
                .is_some_and(|sh| sh.is_closed() && !sh.is_construction())
            {
                sk.region_sel.push((op_id, vec![reg_i]));
            }
        }
    }
    if !both && (is_cut || candidates.len() > 2 || candidates[0].depth.is_some() || margin < 95.0) {
        refine_extrude_candidates_occt(part, eng, sk_id, op_id, candidates, is_cut, ref_geom);
    }
}

/// Восстанавливает дерево построения детали SolidWorks (эскизы и операции) в `Part`.
pub fn import_solidworks_tree(path: &Path) -> Result<SldTreeImport, String> {
    use crate::model::{DatumPlane, ExtrudeStart, FeatureKind, Part, PlaneDef};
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

    let ref_geom = RefGeometry::from_faces(&display_faces(&streams));
    let strings = scan_tagged_strings(&data, str_tag);
    let entries: Vec<(usize, &TaggedString, TreeFeatKind)> = strings
        .iter()
        .enumerate()
        .filter_map(|(i, s)| classify_tree_feature(s).map(|k| (i, s, k)))
        .collect();
    if entries.is_empty() {
        return Err("в дереве построения SolidWorks не найдено распознаваемых эскизов или операций".into());
    }

    let mut sketch_has_region_refs = std::collections::HashSet::<String>::new();
    for (pos_in_list, &(_, s, kind)) in entries.iter().enumerate() {
        if matches!(kind, TreeFeatKind::Boss | TreeFeatKind::ThinBoss | TreeFeatKind::Cut) {
            let block_end = entries
                .get(pos_in_list + 1)
                .map_or(data.len(), |&(_, next_s, _)| next_s.pos);
            let op = extract_op_params(&data[s.pos..block_end], str_tag);
            if op.region_idx.is_some() {
                if let Some(sk_name) = op.sketch_ref {
                    sketch_has_region_refs.insert(sk_name);
                }
            }
        }
    }

    let mut part = Part::default();
    let mut eng = crate::model::CadEngine::default();
    let mut summary = SldTreeSummary::default();
    let mut sketch_ids = HashMap::<String, u64>::new();
    let mut sketch_ext_flags = HashMap::<u64, (bool, Vec<glam::DVec2>, bool)>::new();
    let mut last_sketch_id: Option<u64> = None;
    let mut last_plane = crate::sketch::Plane::FRONT;
    let mut handle_tags = HashMap::<[u8; 2], HandleKind>::new();
    let mut saw_arc_globally = false;
    let mut unmatched_edges = 0usize;

    for (pos_in_list, &(_, s, kind)) in entries.iter().enumerate() {
        if std::env::var_os("SLDPRT_TRACE").is_some() {
            eprintln!("[SLDPRT_TRACE] #{pos_in_list} {:?} ({kind:?})", s.text);
        }
        let block_end = entries
            .get(pos_in_list + 1)
            .map_or(data.len(), |&(_, next_s, _)| next_s.pos);
        let block = &data[s.pos..block_end];

        match kind {
            TreeFeatKind::Plane => {
                if let Some((plane, _)) = extract_plane_candidates(block).into_iter().next() {
                    if let Ok(mut dp) = DatumPlane::from_def(PlaneDef::Direct(plane)) {
                        dp.visible = false;
                        let id = part.add(&s.text, FeatureKind::Plane(dp));
                        if let Some(f) = part.feature_mut(id) {
                            f.name = s.text.clone();
                        }
                        last_plane = plane;
                    }
                }
            }
            TreeFeatKind::Sketch => {
                let (shapes, ext_pts) =
                    extract_sketch_shapes(block, &mut handle_tags, &mut saw_arc_globally);
                let has_ext = !find_all(block, b"sgExtEnt").is_empty() || !ext_pts.is_empty();
                let plane = choose_sketch_plane(block, &shapes, &ref_geom, last_plane);
                last_plane = plane;
                let id = part.add(&s.text, FeatureKind::Sketch(Sketch::new(plane, shapes)));
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                sketch_ids.insert(s.text.clone(), id);
                let keep_dividers = sketch_has_region_refs.contains(&s.text);
                sketch_ext_flags.insert(id, (has_ext, ext_pts, keep_dividers));
                last_sketch_id = Some(id);
                summary.sketches += 1;
            }
            TreeFeatKind::Boss | TreeFeatKind::ThinBoss => {
                let op = extract_op_params(block, str_tag);
                let Some(sk_id) = op
                    .sketch_ref
                    .as_deref()
                    .and_then(|n| sketch_ids.get(n).copied())
                    .or(last_sketch_id)
                else {
                    summary.skipped += 1;
                    continue;
                };
                if kind == TreeFeatKind::Boss {
                    if let Some((has_ext, ext_pts, keep_dividers)) = sketch_ext_flags.get(&sk_id) {
                        if let Some(FeatureKind::Sketch(sk)) =
                            part.feature_mut(sk_id).map(|f| &mut f.kind)
                        {
                            close_ext_contours(sk, *has_ext, ext_pts, *keep_dividers);
                        }
                    }
                }
                let (depth, pre_flip, margin, two_surface_depths) = if let Some(d) = op.d1.or(op.d2) {
                    let (fl, m) = part
                        .sketch(sk_id)
                        .map_or((false, 100.0), |sk| pick_best_extrude_flip_fast(sk, d, false, &ref_geom));
                    (d, fl, m, None)
                } else {
                    // До поверхности / до вершины (D1 == 0.01/0.05 мм): оцениваем глубину по эталону.
                    let sk_opt = part.sketch(sk_id);
                    let pos_d = sk_opt.and_then(|sk| ref_geom.infer_blind_depth(sk, 1.0));
                    let neg_d = sk_opt.and_then(|sk| ref_geom.infer_blind_depth(sk, -1.0));
                    match (pos_d, neg_d) {
                        (Some((dp, true)), Some((dn, false))) => (dp, false, 30.0, Some((dp, dn))),
                        (Some((dp, false)), Some((dn, true))) => (dn, true, 30.0, Some((dp, dn))),
                        (Some((dp, _)), Some((dn, _))) => {
                            let (fl_p, _) = sk_opt.map_or((false, 0.0), |sk| {
                                pick_best_extrude_flip_fast(sk, dp, false, &ref_geom)
                            });
                            if fl_p {
                                (dn, true, 10.0, Some((dp, dn)))
                            } else {
                                (dp, false, 10.0, Some((dp, dn)))
                            }
                        }
                        (Some((dp, _)), None) => (dp, false, 30.0, None),
                        (None, Some((dn, _))) => (dn, true, 30.0, None),
                        (None, None) => (5.0, false, 5.0, None),
                    }
                };
                let both = kind == TreeFeatKind::Boss
                    && op.d1.is_some()
                    && op.d2.is_some()
                    && !op.up_to_surface;
                let depth2 = op.d2.unwrap_or(depth);
                let feat_kind = if kind == TreeFeatKind::ThinBoss {
                    FeatureKind::ThinBoss {
                        sketch: sk_id,
                        depth,
                        wall: 1.0,
                        flip: pre_flip,
                        both: false,
                        depth2: depth,
                        cut: false,
                        separate: false,
                        start: ExtrudeStart::SketchPlane,
                    }
                } else {
                    FeatureKind::Boss {
                        sketch: sk_id,
                        depth,
                        flip: pre_flip,
                        both,
                        depth2,
                        separate: false,
                        start: ExtrudeStart::SketchPlane,
                    }
                };
                let id = part.add(&s.text, feat_kind);
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                let base_cands: [(bool, Option<f64>); 2] = if let Some((dp, dn)) = two_surface_depths {
                    if pre_flip {
                        [(true, Some(dn)), (false, Some(dp))]
                    } else {
                        [(false, Some(dp)), (true, Some(dn))]
                    }
                } else {
                    [(pre_flip, None), (!pre_flip, None)]
                };
                let cands = expand_start_cands(&base_cands, op.start_offset);
                if std::env::var_os("SLDPRT_TRACE").is_some() {
                    if let Some(sk) = part.sketch(sk_id) {
                        eprintln!("  [Boss pre-refine] id={id} sk={sk_id} d={depth:.3} fl={pre_flip} sh={} orig={:?} n={:?}", sk.shapes.len(), sk.plane.origin, sk.plane.normal());
                    }
                }
                refine_extrude_with_regions(
                    &mut part,
                    &mut eng,
                    sk_id,
                    id,
                    op.region_idx,
                    &cands,
                    false,
                    both,
                    margin,
                    &ref_geom,
                );
                summary.extrudes += 1;
            }
            TreeFeatKind::Cut => {
                let op = extract_op_params(block, str_tag);
                let Some(sk_id) = op
                    .sketch_ref
                    .as_deref()
                    .and_then(|n| sketch_ids.get(n).copied())
                    .or(last_sketch_id)
                else {
                    summary.skipped += 1;
                    continue;
                };
                if let Some((has_ext, ext_pts, keep_dividers)) = sketch_ext_flags.get(&sk_id) {
                    if let Some(FeatureKind::Sketch(sk)) =
                        part.feature_mut(sk_id).map(|f| &mut f.kind)
                    {
                        close_ext_contours(sk, *has_ext, ext_pts, *keep_dividers);
                    }
                }
                let depth = op.d1.or(op.d2).unwrap_or(0.0);
                let through_all = depth <= 0.0;
                let probe_d = if through_all { 5.0 } else { depth };
                let both = op.d1.is_some() && op.d2.is_some() && !op.up_to_surface;
                let depth2 = op.d2.unwrap_or(if through_all { 10.0 } else { depth });
                let (flip, margin) = part
                    .sketch(sk_id)
                    .map_or((false, 100.0), |sk| pick_best_extrude_flip_fast(sk, probe_d, true, &ref_geom));
                let id = part.add(
                    &s.text,
                    FeatureKind::Cut {
                        sketch: sk_id,
                        depth: if through_all { 10.0 } else { depth },
                        through_all,
                        flip,
                        both,
                        through_all2: false,
                        depth2,
                        start: ExtrudeStart::SketchPlane,
                    },
                );
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                if std::env::var_os("SLDPRT_TRACE").is_some() {
                    if let Some(sk) = part.sketch(sk_id) {
                        eprintln!("  [Cut pre-refine] id={id} sk={sk_id} d={depth:.3} fl={flip} sh={} orig={:?} n={:?}", sk.shapes.len(), sk.plane.origin, sk.plane.normal());
                    }
                }
                let cands = expand_start_cands(&[(flip, None), (!flip, None)], op.start_offset);
                refine_extrude_with_regions(
                    &mut part,
                    &mut eng,
                    sk_id,
                    id,
                    op.region_idx,
                    &cands,
                    true,
                    both,
                    margin,
                    &ref_geom,
                );
                summary.extrudes += 1;
            }
            TreeFeatKind::Fillet => {
                let op = extract_op_params(block, str_tag);
                let radius = op.d1.or(op.d2).unwrap_or(2.0);
                let id = part.add(&s.text, FeatureKind::Fillet { edges: Vec::new(), radius });
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                pick_edges_for_blend(&mut part, &mut eng, id, radius, false, &ref_geom);
                if matches!(
                    part.feature(id).map(|f| &f.kind),
                    Some(FeatureKind::Fillet { edges, .. }) if edges.is_empty()
                ) {
                    unmatched_edges += 1;
                }
                summary.fillets += 1;
            }
            TreeFeatKind::Chamfer => {
                let op = extract_op_params(block, str_tag);
                let distance = op.d1.or(op.d2).unwrap_or(1.0);
                let id = part.add(&s.text, FeatureKind::Chamfer { edges: Vec::new(), distance });
                if let Some(f) = part.feature_mut(id) {
                    f.name = s.text.clone();
                }
                pick_edges_for_blend(&mut part, &mut eng, id, distance, true, &ref_geom);
                if matches!(
                    part.feature(id).map(|f| &f.kind),
                    Some(FeatureKind::Chamfer { edges, .. }) if edges.is_empty()
                ) {
                    unmatched_edges += 1;
                }
                summary.chamfers += 1;
            }
            _ => {
                // ThinCut, Revolve, RevCut, Sweep, SweepCut, etc. — не поддерживаются пока
            }
        }
    }

    let mut notes = Vec::new();
    if unmatched_edges > 0 {
        notes.push(format!(
            "Для {unmatched_edges} скруглений/фасок рёбра не удалось подобрать автоматически — укажите их в 3D-виде."
        ));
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
            let mut tree = import_solidworks_tree(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
            assert!(tree.summary.sketches >= min_sketches, "{file}: sketches={}", tree.summary.sketches);
            assert!(tree.summary.extrudes >= min_extrudes, "{file}: extrudes={}", tree.summary.extrudes);
            assert!(tree.summary.fillets >= min_fillets, "{file}: fillets={}", tree.summary.fillets);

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
            let first_has_anchors = !first_sk.region_anchors.is_empty();

            let mut eng = crate::model::CadEngine::default();
            let shape = eng.rebuild(&mut tree.part, None);
            let errs: Vec<_> = tree
                .part
                .features
                .iter()
                .filter_map(|f| f.error.as_ref().map(|e| format!("{}: {e}", f.name)))
                .collect();
            let m = shape
                .unwrap()
                .mesh_with_tolerance(1.0)
                .unwrap_or_else(|e| panic!("{file}: mesh_with_tolerance: {e:?}; errs={errs:?}"));
            let mut bmin = [f64::INFINITY; 3];
            let mut bmax = [f64::NEG_INFINITY; 3];
            for p in &m.vertices {
                let coords = [p.x, p.y, p.z];
                for k in 0..3 {
                    bmin[k] = bmin[k].min(coords[k]);
                    bmax[k] = bmax[k].max(coords[k]);
                }
            }
            if file == "Корпус_040324.SLDPRT" {
                assert!((bmax[0] - bmin[0] - 200.0).abs() < 1.0, "X={bmin:?}..{bmax:?}");
                assert!((bmax[1] - bmin[1] - 60.0).abs() < 1.0, "Y={bmin:?}..{bmax:?}");
                assert!((bmax[2] - bmin[2] - 28.5).abs() < 1.0, "Z={bmin:?}..{bmax:?}");
                for fnm in ["Скругление1", "Скругление2", "Скругление3", "Скругление4", "Скругление5", "Скругление6"] {
                    assert!(
                        tree.part.features.iter().any(|f| f.name == fnm && f.error.is_none()),
                        "Корпус {fnm} failed: errs={errs:?}"
                    );
                }
            } else if file == "1.SLDPRT" {
                assert!((bmax[0] - bmin[0] - 197.0).abs() < 1.0, "1 X={bmin:?}..{bmax:?}");
                assert!((bmin[1] - (-6.7)).abs() < 0.5 && (bmax[1] - 20.5).abs() < 1.0, "1 Y={bmin:?}..{bmax:?}");
                assert!((bmin[2] - (-1.35)).abs() < 0.5 && (bmax[2] - 9.15).abs() < 0.5, "1 Z={bmin:?}..{bmax:?}");
                assert!(first_has_anchors, "1.SLDPRT Эскиз1 должен использовать регионы");
            } else if file.starts_with("WiFi_LoRa_32V3") {
                assert!(errs.is_empty(), "WiFi_LoRa errs={errs:?}");
                assert!((bmin[0] - (-25.255)).abs() < 0.5 && (bmax[0] - 25.60).abs() < 0.5, "WiFi X={bmin:?}..{bmax:?}");
                assert!((bmin[1] - (-12.65)).abs() < 0.5 && (bmax[1] - 12.65).abs() < 0.5, "WiFi Y={bmin:?}..{bmax:?}");
                assert!((bmin[2] - (-3.60)).abs() < 0.5 && (bmax[2] - 6.60).abs() < 0.5, "WiFi Z={bmin:?}..{bmax:?}");
            } else if file == "Дверка посудомойки Bosh.SLDPRT" {
                assert!((bmin[0] - 2.46).abs() < 0.5 && (bmax[0] - 99.36).abs() < 0.5, "Dverka X={bmin:?}..{bmax:?}");
                assert!(bmin[1] > -0.5 && (bmax[1] - 33.30).abs() < 0.5, "Dverka Y={bmin:?}..{bmax:?}");
                for fnm in ["Бобышка-Вытянуть8", "Вырез-Вытянуть7", "Вырез-Вытянуть8"] {
                    assert!(
                        tree.part.features.iter().any(|f| f.name == fnm && f.error.is_none()),
                        "Дверка {fnm} failed: errs={errs:?}"
                    );
                }
            } else if file == "Курок сканера.SLDPRT" {
                assert!(bmax[1] <= 17.6, "Курок Ymax={bmax:?}");
                assert!(
                    tree.part.features.iter().any(|f| {
                        f.name == "Эскиз3"
                            && matches!(&f.kind, crate::model::FeatureKind::Sketch(sk) if sk.plane.normal().x.abs() > 0.9 && sk.plane.normal().z.abs() > 0.2)
                    }),
                    "Курок Эскиз3 должен лежать на наклонной плоскости"
                );
            }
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
            assert!(
                shape.is_some(),
                "перестроение должно дать 3D-тело; errs={errs:?}"
            );
        }
    }

    #[test]
    #[ignore]
    fn diag_tree_vs_display() {
        let files = [
            "Корпус_040324.SLDPRT",
            "1.SLDPRT",
            "Курок сканера.SLDPRT",
            "Дверка посудомойки Bosh.SLDPRT",
            "WiFi_LoRa_32V3,_ESP32S3_+_SX1262_LoRa_Node,_Meshtastic_and_LoRaWAN.SLDPRT",
        ];
        for file in files {
            let Some(path) = sample(file) else { continue };
            println!("\n================ {file} ================");
            let streams = read_file(&path).unwrap();
            let data = resolved_features_bytes(&streams).unwrap();
            let str_tag = detect_string_tag(&data).unwrap();
            let strings = scan_tagged_strings(&data, str_tag);
            println!("--- Tagged strings with class_name or feature-like ---");
            for s in &strings {
                if s.class_name.is_some() || classify_tree_feature(s).is_some() {
                    println!("  @{:#x} cls={:?} text={:?} -> {:?}", s.pos, s.class_name, s.text, classify_tree_feature(s).map(|k| match k {
                        TreeFeatKind::Plane => "Plane",
                        TreeFeatKind::Sketch => "Sketch",
                        TreeFeatKind::Boss => "Boss",
                        TreeFeatKind::ThinBoss => "ThinBoss",
                        TreeFeatKind::Cut => "Cut",
                        TreeFeatKind::Fillet => "Fillet",
                        TreeFeatKind::Chamfer => "Chamfer",
                    }));
                }
            }

            let imp = import_solidworks(&path).unwrap();
            let mut rmin = [f32::INFINITY; 3];
            let mut rmax = [f32::NEG_INFINITY; 3];
            for v in &imp.mesh.vertices {
                for k in 0..3 {
                    rmin[k] = rmin[k].min(v[k]);
                    rmax[k] = rmax[k].max(v[k]);
                }
            }
            println!("DisplayLists bbox: min={rmin:?} max={rmax:?} size={:?}", [rmax[0]-rmin[0], rmax[1]-rmin[1], rmax[2]-rmin[2]]);

            let mut tree = import_solidworks_tree(&path).unwrap();
            println!("Summary: {:?}", tree.summary);
            let mut eng = crate::model::CadEngine::default();
            let mut prev_bbox: Option<([f64; 3], [f64; 3])> = None;
            for f in &tree.part.features {
                let fid = f.id;
                let fname = f.name.clone();
                let desc = match &f.kind {
                    crate::model::FeatureKind::Plane(_) => "Plane".to_string(),
                    crate::model::FeatureKind::Sketch(sk) => {
                        let closed_cnt = sk.shapes.iter().filter(|s| s.is_closed() && !s.is_construction()).count();
                        let open_cnt = sk.shapes.iter().filter(|s| !s.is_closed() && !s.is_construction()).count();
                        let constr_cnt = sk.shapes.iter().filter(|s| s.is_construction()).count();
                        let mut smin = glam::DVec2::splat(f64::INFINITY);
                        let mut smax = glam::DVec2::splat(f64::NEG_INFINITY);
                        for sh in &sk.shapes {
                            if !sh.is_construction() {
                                for p in sh.outline() {
                                    smin = smin.min(p);
                                    smax = smax.max(p);
                                }
                            }
                        }
                        let reg = if sk.region_sel.is_empty() && sk.region_anchors.is_empty() {
                            String::new()
                        } else {
                            format!(" reg={:?} anch={:?}", sk.region_sel, sk.region_anchors)
                        };
                        format!("Sketch(sh={} [c={closed_cnt},o={open_cnt},k={constr_cnt}], 2d=[{:.1}..{:.1},{:.1}..{:.1}], orig=[{:.2},{:.2},{:.2}], n=[{:.2},{:.2},{:.2}]{reg})",
                            sk.shapes.len(), smin.x, smax.x, smin.y, smax.y,
                            sk.plane.origin.x, sk.plane.origin.y, sk.plane.origin.z,
                            sk.plane.normal().x, sk.plane.normal().y, sk.plane.normal().z)
                    }
                    crate::model::FeatureKind::Boss { sketch, depth, flip, both, depth2, .. } => format!("Boss(sk={sketch}, d={depth:.2}, flip={flip}, both={both}, d2={depth2:.2})"),
                    crate::model::FeatureKind::ThinBoss { sketch, depth, wall, flip, .. } => format!("ThinBoss(sk={sketch}, d={depth:.2}, w={wall:.2}, flip={flip})"),
                    crate::model::FeatureKind::Cut { sketch, depth, through_all, flip, both, .. } => format!("Cut(sk={sketch}, d={depth:.2}, thru={through_all}, flip={flip}, both={both})"),
                    crate::model::FeatureKind::Fillet { edges, radius } => format!("Fillet(r={radius:.2}, edges={})", edges.len()),
                    crate::model::FeatureKind::Chamfer { edges, distance } => format!("Chamfer(d={distance:.2}, edges={})", edges.len()),
                    _ => "Other".to_string(),
                };
                let mut part_clone = tree.part.clone();
                let step_shape = eng.rebuild(&mut part_clone, Some(fid));
                let step_err = part_clone.feature(fid).and_then(|ff| ff.error.clone());
                let bbox_str = if let Some(sh) = step_shape {
                    if let Ok(m) = sh.mesh_with_tolerance(2.0) {
                        let mut bmin = [f64::INFINITY; 3];
                        let mut bmax = [f64::NEG_INFINITY; 3];
                        for p in &m.vertices {
                            let c = [p.x, p.y, p.z];
                            for k in 0..3 { bmin[k] = bmin[k].min(c[k]); bmax[k] = bmax[k].max(c[k]); }
                        }
                        let changed = prev_bbox.map_or(true, |(pm, px)| {
                            (0..3).any(|k| (pm[k] - bmin[k]).abs() > 0.05 || (px[k] - bmax[k]).abs() > 0.05)
                        });
                        prev_bbox = Some((bmin, bmax));
                        if changed {
                            format!("bbox=[{:.2}..{:.2}, {:.2}..{:.2}, {:.2}..{:.2}]", bmin[0], bmax[0], bmin[1], bmax[1], bmin[2], bmax[2])
                        } else {
                            "bbox=(unchanged)".to_string()
                        }
                    } else { "mesh_err".to_string() }
                } else { "None".to_string() };
                println!("  feat #{fid}: {fname:?} | {desc} | {bbox_str} | err={step_err:?}");
            }
            let shape = eng.rebuild(&mut tree.part, None);
            if let Some(sh) = shape {
                if let Ok(m) = sh.mesh_with_tolerance(1.0) {
                    let mut bmin = [f64::INFINITY; 3];
                    let mut bmax = [f64::NEG_INFINITY; 3];
                    for p in &m.vertices {
                        let c = [p.x, p.y, p.z];
                        for k in 0..3 { bmin[k] = bmin[k].min(c[k]); bmax[k] = bmax[k].max(c[k]); }
                    }
                    println!("Tree bbox: min={bmin:?} max={bmax:?} size={:?}", [bmax[0]-bmin[0], bmax[1]-bmin[1], bmax[2]-bmin[2]]);
                    let ref_geom = RefGeometry::from_faces(&imp.faces);
                    let pen = shape_ref_penalty(&sh, &ref_geom, true);
                    println!("Tree vs DisplayLists penalty: {pen:?}");
                }
            } else {
                println!("Tree rebuild returned None!");
            }
        }
    }

    #[test]
    #[ignore]
    fn diag_kurek_and_tools() {
        // 1. Курок: Эскиз10/Эскиз11 hex + Эскиз2 regions + тест MidPlane на Вырез-Вытянуть1 / Бобышка-Вытянуть2
        if let Some(path) = sample("Курок сканера.SLDPRT") {
            let streams = read_file(&path).unwrap();
            let imp = import_solidworks(&path).unwrap();
            let ref_geom = RefGeometry::from_faces(&imp.faces);
            let data = resolved_features_bytes(&streams).unwrap();
            let str_tag = detect_string_tag(&data).unwrap();
            let strings = scan_tagged_strings(&data, str_tag);
            let entries: Vec<_> = strings.iter().filter_map(|s| classify_tree_feature(s).map(|k| (s, k))).collect();
            for (i, &(s, _)) in entries.iter().enumerate() {
                let end = entries.get(i + 1).map_or(data.len(), |&(ns, _)| ns.pos);
                let blk = &data[s.pos..end];
                if matches!(s.text.as_str(), "Эскиз10" | "Эскиз11") {
                    println!("=== КУРОК {:?} 0x2c0..0x460 HEX ===", s.text);
                    for off in (0x2c0..blk.len().min(0x460)).step_by(32) {
                        println!("  +{off:03x}: {:02x?}", &blk[off..(off + 32).min(blk.len())]);
                    }
                }
            }
            let tree = import_solidworks_tree(&path).unwrap();
            for f in &tree.part.features {
                if matches!(f.name.as_str(), "Эскиз2" | "Эскиз3" | "Эскиз4" | "Эскиз5" | "Эскиз8") {
                    if let crate::model::FeatureKind::Sketch(sk) = &f.kind {
                        let regs = sk.extract_regions();
                        println!("КУРОК {:?}: sh={} regs={} reg_anch={:?}", f.name, sk.shapes.len(), regs.len(), sk.region_anchors);
                        for (si, sh) in sk.shapes.iter().enumerate() {
                            let ol = sh.outline();
                            println!("  sh[{si}] c={} k={} n={} first={:?} last={:?}", sh.is_closed(), sh.is_construction(), ol.len(), ol.first(), ol.last());
                        }
                        for (ri, r) in regs.iter().enumerate() {
                            println!("  reg[{ri}] area={:.1} d={} anch={:?}", r.area, r.depth, r.anchor);
                        }
                    }
                }
            }
        }

        // 2. Дверка: Эскиз1 ext_pts & sh[0..4] + Эскиз2 Z-range в эталоне
        if let Some(path) = sample("Дверка посудомойки Bosh.SLDPRT") {
            let streams = read_file(&path).unwrap();
            let imp = import_solidworks(&path).unwrap();
            let ref_geom = RefGeometry::from_faces(&imp.faces);
            let data = resolved_features_bytes(&streams).unwrap();
            let str_tag = detect_string_tag(&data).unwrap();
            let strings = scan_tagged_strings(&data, str_tag);
            let entries: Vec<_> = strings.iter().filter_map(|s| classify_tree_feature(s).map(|k| (s, k))).collect();
            for (i, &(s, _)) in entries.iter().enumerate() {
                if s.text == "Эскиз1" {
                    let end = entries.get(i + 1).map_or(data.len(), |&(ns, _)| ns.pos);
                    let blk = &data[s.pos..end];
                    let mut ht = std::collections::HashMap::new();
                    let mut sa = false;
                    let (shs, ext_pts) = extract_sketch_shapes(blk, &mut ht, &mut sa);
                    println!("=== ДВЕРКА Эскиз1 raw sh={} ext_pts={} ===", shs.len(), ext_pts.len());
                    println!("  ext_pts={:?}", ext_pts);
                    for (si, sh) in shs.iter().enumerate() {
                        let ol = sh.outline();
                        println!("  raw sh[{si}] c={} k={} n={} first={:?} last={:?}", sh.is_closed(), sh.is_construction(), ol.len(), ol.first(), ol.last());
                    }
                }
            }
            // Эталонные Z внутри footprint Эскиз2 (X=50..90, Y=2..31)
            let mut zmin = f64::INFINITY;
            let mut zmax = f64::NEG_INFINITY;
            for &p in &ref_geom.points {
                if (55.0..=85.0).contains(&p.x) && (5.0..=28.0).contains(&p.y) && p.z <= 0.1 {
                    zmin = zmin.min(p.z);
                    zmax = zmax.max(p.z);
                }
            }
            println!("=== ДВЕРКА Эскиз2 (X55..85, Y5..28, Z<=0.1): Z=[{zmin:.2}..{zmax:.2}] ===");
            let tree = import_solidworks_tree(&path).unwrap();
            for f in &tree.part.features {
                if matches!(f.name.as_str(), "Эскиз1" | "Эскиз2" | "Бобышка-Вытянуть1" | "Бобышка-Вытянуть2" | "Бобышка-Вытянуть3" | "Бобышка-Вытянуть4") {
                    match &f.kind {
                        crate::model::FeatureKind::Sketch(sk) => {
                            let regs = sk.extract_regions();
                            println!("  DVERKA #{:?} {:?}: sh={} regs={} reg_anch={:?}", f.id, f.name, sk.shapes.len(), regs.len(), sk.region_anchors);
                            for (ri, r) in regs.iter().enumerate() {
                                println!("    reg[{ri}] area={:.1} d={} holes={} anch=({:.2},{:.2})", r.area, r.depth, r.holes.len(), r.anchor.x, r.anchor.y);
                            }
                        }
                        crate::model::FeatureKind::Boss { sketch, depth, flip, both, depth2, .. } => {
                            println!("  DVERKA #{:?} {:?}: Boss(sk={sketch}, d={depth:.2}, flip={flip}, both={both}, d2={depth2:.2})", f.id, f.name);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn diag_dverka_stages() {
        let Some(path) = sample("Дверка посудомойки Bosh.SLDPRT") else {
            return;
        };
        let imp = import_solidworks(&path).unwrap();
        let ref_geom = RefGeometry::from_faces(&imp.faces);
        let (rmin, rmax) = ref_geom.bounds.unwrap();
        println!(
            "=== ЭТАЛОН ЦЕЛИКОМ: faces={} verts={} bbox=[{:.2}..{:.2}, {:.2}..{:.2}, {:.2}..{:.2}] ===",
            imp.faces.len(),
            ref_geom.points.len(),
            rmin.x, rmax.x, rmin.y, rmax.y, rmin.z, rmax.z
        );

        let streams = read_file(&path).unwrap();
        let data = resolved_features_bytes(&streams).unwrap();
        let str_tag = detect_string_tag(&data).unwrap();
        let strings = scan_tagged_strings(&data, str_tag);
        let entries: Vec<_> = strings.iter().filter_map(|s| classify_tree_feature(s).map(|k| (s, k))).collect();
        println!("--- Сырые блоки Дверки ---");
        for (i, &(s, kind)) in entries.iter().enumerate() {
            let end = entries.get(i + 1).map_or(data.len(), |&(ns, _)| ns.pos);
            let blk = &data[s.pos..end];
            if matches!(kind, TreeFeatKind::Boss | TreeFeatKind::ThinBoss | TreeFeatKind::Cut | TreeFeatKind::Sketch) {
                let op = extract_op_params(blk, str_tag);
                let d_list: Vec<_> = scan_tagged_strings(blk, str_tag)
                    .into_iter()
                    .filter(|t| t.text.starts_with('D') || t.text.contains("Эскиз") || t.text.contains('<'))
                    .take(10)
                    .map(|t| t.text)
                    .collect();
                let nums: Vec<_> = scan_tagged_strings(blk, str_tag)
                    .into_iter()
                    .filter(|t| matches!(t.text.as_str(), "D1" | "D2" | "D3" | "D4" | "D5"))
                    .filter_map(|t| {
                        let vals: Vec<_> = [16usize, 18, 20, 22, 24]
                            .into_iter()
                            .filter_map(|o| {
                                (t.end + o + 8 <= blk.len()).then(|| f64_at(blk, t.end + o))
                            })
                            .filter(|v| v.is_finite() && (1e-6..1.0).contains(&v.abs()))
                            .map(|v| format!("{:.3}mm", v * 1000.0))
                            .collect();
                        (!vals.is_empty()).then(|| format!("{}:{:?}", t.text, vals))
                    })
                    .collect();
                println!(
                    "  RAW {:?}: cls={:?} sk={:?} reg={:?} d1={:?} d2={:?} up_to={:?} tags={:?} dvals={:?}",
                    s.text, s.class_name, op.sketch_ref, op.region_idx, op.d1, op.d2, op.up_to_surface, d_list, nums
                );
            }
        }

        // Срез эталона DisplayLists по Y (0..2, 10..23, 31.3..33.3) и X для понимания геометрии Эскиз1.
        for (ylbl, y0, y1) in [("Y0..2", 0.0, 2.01), ("Y10..23", 10.0, 23.0), ("Y31.3..33.3", 31.29, 33.31)] {
            for (lbl, x0, x1) in [("X5..15", 5.0, 15.0), ("X20..40", 20.0, 40.0), ("X50..70", 50.0, 70.0), ("X85..95", 85.0, 95.0)] {
                let mut z0 = f64::INFINITY;
                let mut z1 = f64::NEG_INFINITY;
                let mut pts = Vec::new();
                for &p in &ref_geom.points {
                    if p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1 {
                        z0 = z0.min(p.z);
                        z1 = z1.max(p.z);
                        if pts.len() < 5 { pts.push((p.x.round(), (p.y * 10.0).round() / 10.0, (p.z * 10.0).round() / 10.0)); }
                    }
                }
                println!("  REF {ylbl} [{lbl}]: Z=[{z0:.2}..{z1:.2}] sample={pts:?}");
            }
        }
        for pf in &ref_geom.planar_faces {
            if pf.normal.y.abs() > 0.9 {
                println!("  PF Y={:.2} nY={:.2} X=[{:.1}..{:.1}] Z=[{:.1}..{:.1}]", pf.origin.y, pf.normal.y, pf.bmin.x, pf.bmax.x, pf.bmin.z, pf.bmax.z);
            }
        }
        for (i, &(s, _kind)) in entries.iter().enumerate() {
            let end = entries.get(i + 1).map_or(data.len(), |&(ns, _)| ns.pos);
            let blk = &data[s.pos..end];
            if matches!(s.text.as_str(), "Бобышка-Вытянуть1" | "Бобышка-Вытянуть2" | "Бобышка-Вытянуть3") {
                let all_t: Vec<_> = scan_tagged_strings(blk, str_tag).into_iter().map(|t| format!("{}({:?})", t.text, t.class_name)).collect();
                println!("  ALL TAGS {:?}: {:?}", s.text, all_t);
            }
            if matches!(s.text.as_str(), "Эскиз1" | "Эскиз10" | "Эскиз11") {
                let sg_names: Vec<_> = find_all(blk, b"sg")
                    .into_iter()
                    .filter_map(|p| {
                        let tail = &blk[p..blk.len().min(p + 28)];
                        let len = tail.iter().position(|&b| !b.is_ascii_alphanumeric() && b != b'_').unwrap_or(tail.len());
                        (len >= 4).then(|| String::from_utf8_lossy(&tail[..len]).to_string())
                    })
                    .collect();
                let mut uniq = std::collections::BTreeMap::<String, usize>::new();
                for nm in sg_names { *uniq.entry(nm).or_default() += 1; }
                println!("  SG NAMES {:?}: {:?}", s.text, uniq);
                if s.text == "Эскиз1" {
                    let pt_set: std::collections::HashSet<usize> = sketch_point_offsets(blk).into_iter().collect();
                    let mut p = 0usize;
                    while p + 16 <= blk.len() {
                        let x = f64_at(blk, p) * 1000.0;
                        let y = f64_at(blk, p + 8) * 1000.0;
                        if x.is_finite() && y.is_finite() && (1.5..=105.0).contains(&x) && (-15.0..=15.0).contains(&y) && !pt_set.contains(&p) {
                            let pre = &blk[p.saturating_sub(8)..p];
                            let post = &blk[p+16..blk.len().min(p+40)];
                            let ph: Vec<_> = pre.iter().map(|b| format!("{b:02x}")).collect();
                            let th: Vec<_> = post.iter().map(|b| format!("{b:02x}")).collect();
                            println!("    EXTRA XY @0x{p:x}: ({x:.2}, {y:.2}) pre=[{}] post=[{}]", ph.join(" "), th.join(" "));
                            p += 16;
                            continue;
                        }
                        p += 1;
                    }
                    for p in find_all(blk, &[0x8b, 0x81]) {
                        let id = if p + 4 <= blk.len() { u16_at(blk, p + 2) } else { 9999 };
                        if (13..=22).contains(&id) {
                            let pre = &blk[p.saturating_sub(24)..p];
                            let pre_hex: Vec<_> = pre.iter().map(|b| format!("{b:02x}")).collect();
                            let x_try = if p >= 20 { f64_at(blk, p - 20) * 1000.0 } else { 0.0 };
                            let y_try = if p >= 12 { f64_at(blk, p - 12) * 1000.0 } else { 0.0 };
                            println!("    RAW 8b81#{id} @0x{p:x}: pre={} xy_try=({x_try:.2},{y_try:.2})", pre_hex.join(" "));
                        }
                    }
                    for &at in &sketch_point_offsets(blk) {
                        if at + 20 <= blk.len() {
                            let x = f64_at(blk, at) * 1000.0;
                            let y = f64_at(blk, at + 8) * 1000.0;
                            let k0 = u16_at(blk, at + 16);
                            let cnt = u16_at(blk, at + 18);
                            let mut h_tags = Vec::new();
                            let mut c = at + 20;
                            for _ in 0..cnt.min(6) {
                                if c + 12 > blk.len() { break; }
                                if blk[c..c+2] == [0,0] && c + 14 <= blk.len() && blk[c+6..c+10] == [0xff;4] { c += 2; }
                                if c + 6 <= blk.len() && blk[c..c+4] == [0xff,0xff,0x01,0x00] {
                                    let cl = u16_at(blk, c+4) as usize;
                                    if cl <= 40 && c + 6 + cl + 10 <= blk.len() {
                                        let nm = String::from_utf8_lossy(&blk[c+6..c+6+cl]);
                                        let id = u16_at(blk, c+6+cl);
                                        h_tags.push(format!("{nm}#{id}"));
                                        c += 6 + cl + 10;
                                        continue;
                                    }
                                    break;
                                } else {
                                    let tg = [blk[c], blk[c+1]];
                                    let id = u16_at(blk, c+2);
                                    h_tags.push(format!("{:02x}{:02x}#{id}", tg[0], tg[1]));
                                    c += 12;
                                }
                            }
                            println!("    PT k0={k0} ({x:.2}, {y:.2}) cnt={cnt} h={h_tags:?}");
                        }
                    }
                }
            }
            if s.text.starts_with("Бобышка") || s.text.starts_with("Вырез") {
                let extra: Vec<_> = scan_tagged_strings(blk, str_tag)
                    .into_iter()
                    .filter(|t| t.text != "D1" && (t.text.starts_with('D') || t.text.contains("Эскиз") || t.text.contains('<')))
                    .filter_map(|t| {
                        let vals: Vec<_> = [16usize, 18, 20, 22, 24]
                            .into_iter()
                            .filter_map(|o| (t.end + o + 8 <= blk.len()).then(|| f64_at(blk, t.end + o)))
                            .filter(|v| v.is_finite() && (1e-6..1.0).contains(&v.abs()))
                            .map(|v| format!("{:.2}", v * 1000.0))
                            .collect();
                        Some(format!("{}={:?}", t.text, vals))
                    })
                    .collect();
                let mats = extract_plane_candidates(blk);
                let mo = mats.iter().take(2).map(|(p, m)| format!("(m={m},o=[{:.1},{:.1},{:.1}],n=[{:.2},{:.2},{:.2}])", p.origin.x, p.origin.y, p.origin.z, p.normal().x, p.normal().y, p.normal().z)).collect::<Vec<_>>();
                println!("  OP {:?} {:?}: extra={extra:?} mats={mo:?}", s.text, s.class_name);
            }
        }
        let tree = import_solidworks_tree(&path).unwrap();
        for f in &tree.part.features {
            if matches!(f.name.as_str(), "Эскиз1" | "Эскиз8" | "Эскиз10") {
                if let crate::model::FeatureKind::Sketch(sk) = &f.kind {
                    println!("  RAW SHAPES {:?}:", f.name);
                    for (si, sh) in sk.shapes.iter().enumerate() {
                        if let crate::sketch::SketchShape::Path { points, closed } = sh {
                            let pts: Vec<_> = points.iter().map(|p| format!("({:.2},{:.2},b={:.2})", p.x, p.y, p.bulge)).collect();
                            println!("    sh[{si}] c={closed} k={}: {}", sh.is_construction(), pts.join("->"));
                        }
                    }
                    if f.name == "Эскиз1" {
                        println!("    pf candidates for Эскиз2 (Z=0..+10):");
                    }
                }
            }
            if f.name == "Эскиз2" {
                if let crate::model::FeatureKind::Sketch(sk) = &f.kind {
                    for pf in &ref_geom.planar_faces {
                        if pf.normal.z.abs() > 0.9 && pf.origin.z.abs() <= 12.0 {
                            println!("    pf z={:.2} orig=[{:.1},{:.1},{:.1}] n=[{:.2},{:.2},{:.2}]", pf.origin.z, pf.origin.x, pf.origin.y, pf.origin.z, pf.normal.x, pf.normal.y, pf.normal.z);
                        }
                    }
                    println!("    infer(+1)={:?} infer(-1)={:?}", ref_geom.infer_blind_depth(sk, 1.0), ref_geom.infer_blind_depth(sk, -1.0));
                }
            }
        }
        for f in &tree.part.features {
            if matches!(f.name.as_str(), "Эскиз1" | "Эскиз2" | "Эскиз4" | "Эскиз10" | "Эскиз11") {
                if let crate::model::FeatureKind::Sketch(sk) = &f.kind {
                    let regs = sk.extract_regions();
                    println!("  REGIONS {:?}: count={}", f.name, regs.len());
                    for (ri, r) in regs.iter().enumerate() {
                        let (mut mn, mut mx) = (glam::DVec2::splat(f64::INFINITY), glam::DVec2::splat(f64::NEG_INFINITY));
                        for p in &r.outer_poly { mn = mn.min(*p); mx = mx.max(*p); }
                        println!("    reg[{ri}] area={:.1} depth={} holes={} anchor=({:.2},{:.2}) bbox=[{:.1}..{:.1},{:.1}..{:.1}]",
                            r.area, r.depth, r.holes.len(), r.anchor.x, r.anchor.y, mn.x, mx.x, mn.y, mx.y);
                    }
                }
            }
        }
        let mut eng = crate::model::CadEngine::default();
        let mut prev_verts = 0usize;
        let r_step = (ref_geom.points.len() / 250).max(1);
        let ref_sample: Vec<_> = ref_geom.points.iter().step_by(r_step).copied().collect();

        println!("\n--- Поэтапное сравнение с эталоном ---");
        for idx in 0..tree.part.features.len() {
            let f = &tree.part.features[idx];
            let fid = f.id;
            let fname = f.name.clone();
            let detail = match &f.kind {
                crate::model::FeatureKind::Plane(dp) => {
                    let p = dp.plane;
                    format!("Plane(o=[{:.2},{:.2},{:.2}], n=[{:.2},{:.2},{:.2}])", p.origin.x, p.origin.y, p.origin.z, p.normal().x, p.normal().y, p.normal().z)
                }
                crate::model::FeatureKind::Sketch(sk) => {
                    let sh_info: Vec<_> = sk.shapes.iter().enumerate().map(|(si, sh)| {
                        let ol = sh.outline();
                        let (mut mn, mut mx) = (glam::DVec2::splat(f64::INFINITY), glam::DVec2::splat(f64::NEG_INFINITY));
                        for p in &ol { mn = mn.min(*p); mx = mx.max(*p); }
                        format!("#{si}(c={},k={},[{:.1}..{:.1},{:.1}..{:.1}])", sh.is_closed() as u8, sh.is_construction() as u8, mn.x, mx.x, mn.y, mx.y)
                    }).collect();
                    format!(
                        "Sketch(o=[{:.2},{:.2},{:.2}], x=[{:.2},{:.2},{:.2}], y=[{:.2},{:.2},{:.2}], n=[{:.2},{:.2},{:.2}], shapes=[{}])",
                        sk.plane.origin.x, sk.plane.origin.y, sk.plane.origin.z,
                        sk.plane.x.x, sk.plane.x.y, sk.plane.x.z,
                        sk.plane.y.x, sk.plane.y.y, sk.plane.y.z,
                        sk.plane.normal().x, sk.plane.normal().y, sk.plane.normal().z,
                        sh_info.join(", ")
                    )
                }
                crate::model::FeatureKind::Boss { sketch, depth, flip, both, depth2, .. } => {
                    format!("Boss(sk={sketch}, d={depth:.2}, flip={flip}, both={both}, d2={depth2:.2})")
                }
                crate::model::FeatureKind::Cut { sketch, depth, through_all, flip, both, depth2, .. } => {
                    format!("Cut(sk={sketch}, d={depth:.2}, thru={through_all}, flip={flip}, both={both}, d2={depth2:.2})")
                }
                crate::model::FeatureKind::Fillet { edges, radius } => {
                    format!("Fillet(r={radius:.2}, edges={})", edges.len())
                }
                crate::model::FeatureKind::Chamfer { edges, distance } => {
                    format!("Chamfer(d={distance:.2}, edges={})", edges.len())
                }
                _ => "Other".into(),
            };

            let mut part_prefix = tree.part.clone();
            part_prefix.features.truncate(idx + 1);
            let shape = eng.rebuild(&mut part_prefix, None);
            let err = part_prefix.feature(fid).and_then(|ff| ff.error.clone());
            let mut stats = "no_shape".to_string();
            if let Some(sh) = shape {
                if let Ok(m) = sh.mesh_with_tolerance(1.5) {
                    let mut bmin = glam::DVec3::splat(f64::INFINITY);
                    let mut bmax = glam::DVec3::splat(f64::NEG_INFINITY);
                    let mut out_cnt = 0usize;
                    let mut m2r_sum = 0.0;
                    let mut m2r_max = 0.0f64;
                    let m_step = (m.vertices.len() / 200).max(1);
                    let mut m_cnt = 0usize;
                    let mut m_sample = Vec::new();
                    for (vi, &p) in m.vertices.iter().enumerate() {
                        bmin = bmin.min(p);
                        bmax = bmax.max(p);
                        if vi % m_step == 0 {
                            m_cnt += 1;
                            m_sample.push(p);
                            if !ref_geom.point_in_bounds(p, 0.8) {
                                out_cnt += 1;
                            }
                            let d = ref_geom.min_dist(p);
                            m2r_sum += d;
                            m2r_max = m2r_max.max(d);
                        }
                    }
                    let dist_tri = |p: glam::DVec3, a: glam::DVec3, b: glam::DVec3, c: glam::DVec3| -> f64 {
                        let ab = b - a;
                        let ac = c - a;
                        let ap = p - a;
                        let d1 = ab.dot(ap);
                        let d2 = ac.dot(ap);
                        if d1 <= 0.0 && d2 <= 0.0 { return ap.length(); }
                        let bp = p - b;
                        let d3 = ab.dot(bp);
                        let d4 = ac.dot(bp);
                        if d3 >= 0.0 && d4 <= d3 { return bp.length(); }
                        let vc = d1 * d4 - d3 * d2;
                        if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
                            let v = d1 / (d1 - d3);
                            return (p - (a + ab * v)).length();
                        }
                        let cp = p - c;
                        let d5 = ab.dot(cp);
                        let d6 = ac.dot(cp);
                        if d6 >= 0.0 && d5 <= d6 { return cp.length(); }
                        let vb = d5 * d2 - d1 * d6;
                        if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
                            let w = d2 / (d2 - d6);
                            return (p - (a + ac * w)).length();
                        }
                        let va = d3 * d6 - d5 * d4;
                        if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
                            let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
                            return (p - (b + (c - b) * w)).length();
                        }
                        let denom = 1.0 / (va + vb + vc);
                        let v = vb * denom;
                        let w = vc * denom;
                        (p - (a + ab * v + ac * w)).length()
                    };
                    let mut cov = 0usize;
                    let mut r2m_sum = 0.0;
                    for &rp in &ref_sample {
                        let d = m.indices.chunks_exact(3)
                            .map(|t| dist_tri(rp, m.vertices[t[0]], m.vertices[t[1]], m.vertices[t[2]]))
                            .reduce(f64::min)
                            .unwrap_or(99.0);
                        if d <= 1.0 { cov += 1; }
                        r2m_sum += d;
                    }
                    let dv = m.vertices.len() as isize - prev_verts as isize;
                    prev_verts = m.vertices.len();
                    stats = format!(
                        "verts={} (d={dv:+}) bbox=[{:.1}..{:.1},{:.1}..{:.1},{:.1}..{:.1}] out={:.0}% m->ref={:.2}mm(max {:.1}) ref->m={:.2}mm(cov {:.0}%)",
                        m.vertices.len(),
                        bmin.x, bmax.x, bmin.y, bmax.y, bmin.z, bmax.z,
                        out_cnt as f64 * 100.0 / m_cnt.max(1) as f64,
                        m2r_sum / m_cnt.max(1) as f64,
                        m2r_max,
                        r2m_sum / ref_sample.len().max(1) as f64,
                        cov as f64 * 100.0 / ref_sample.len().max(1) as f64,
                    );
                }
            }
            println!("STEP #{fid} {fname}: {detail}");
            println!("   => {stats} | err={err:?}");
        }
    }
}
