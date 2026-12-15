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
use std::io::Read;
use std::path::Path;

/// Маркер записи в контейнере.
const SIGNATURE: [u8; 6] = [0x14, 0x00, 0x06, 0x00, 0x08, 0x00];
/// Длина заголовка записи до имени.
const HEADER: usize = 26;

/// Запись контейнера: имя потока и его распакованные данные.
#[derive(Clone, Debug)]
pub struct Stream {
    pub name: String,
    pub data: Vec<u8>,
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

/// Извлекает тесселяцию показа из `Contents/DisplayLists`.
///
/// Поток — сериализованные объекты; геометрия лежит записями вида
/// «u32 счётчик + счётчик троек float32» (вершины, затем нормали). Счётчик занимает
/// 4 байта, поэтому массивы не выровнены по границе тройки — записи ищутся побайтово.
pub fn display_mesh(streams: &[Stream]) -> Option<DisplayMesh> {
    let data = stream(streams, "Contents/DisplayLists")?;
    let mut mesh = DisplayMesh::default();
    for record in records(data) {
        let coords = triples(data, record);
        if coords.iter().any(|p| classify(*p) != Kind::Coord) {
            continue;
        }
        let normals = normals_after(data, record);
        if let Some(triangles) = assemble(&coords, normals.as_ref()) {
            push_patch(&mut mesh, &coords, normals.as_ref(), triangles);
        }
    }
    if mesh.triangles.is_empty() {
        return None;
    }
    mesh.closure = closure(&mesh);
    Some(mesh)
}

/// Запись массива троек: смещение слова-счётчика, число троек и следующая за ним запись.
#[derive(Clone, Copy, Debug)]
struct Record {
    at: usize,
    count: usize,
}

/// Ищет все записи «u32 счётчик + счётчик троек float32», кроме записей нормалей.
fn records(data: &[u8]) -> Vec<Record> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 4 <= data.len() {
        let count = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let end = at + 4 + count * 12;
        if (3..=65536).contains(&count) && end <= data.len() {
            let list = (0..count).map(|i| triple_at(data, at + 4 + i * 12));
            if list.clone().all(|p| p.iter().all(|v| v.is_finite()) && p != [0.0, 0.0, 0.0]) {
                out.push(Record { at, count });
                at = end;
                continue;
            }
        }
        at += 1;
    }
    out
}

fn triple_at(data: &[u8], at: usize) -> [f32; 3] {
    [
        f32::from_le_bytes(data[at..at + 4].try_into().unwrap()),
        f32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()),
        f32::from_le_bytes(data[at + 8..at + 12].try_into().unwrap()),
    ]
}

fn triples(data: &[u8], record: Record) -> Vec<[f32; 3]> {
    (0..record.count)
        .map(|i| triple_at(data, record.at + 4 + i * 12))
        .collect()
}

/// Нормали: следующая запись за координатами, если это запись единичных троек.
fn normals_after(data: &[u8], record: Record) -> Option<Vec<[f32; 3]>> {
    let at = record.at + 4 + record.count * 12;
    if at + 4 > data.len() {
        return None;
    }
    let count = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    if count == 0 || at + 4 + count * 12 > data.len() {
        return None;
    }
    let list: Vec<[f32; 3]> = (0..count)
        .map(|i| triple_at(data, at + 4 + i * 12))
        .collect();
    list.iter().all(|p| classify(*p) == Kind::Normal).then_some(list)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Coord,
    Normal,
    Other,
}

fn classify(p: [f32; 3]) -> Kind {
    if !p.iter().all(|v| v.is_finite()) {
        return Kind::Other;
    }
    let norm = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
    if norm.abs() > 1e4 {
        return Kind::Other;
    }
    if (0.85..=1.15).contains(&norm) {
        return Kind::Normal;
    }
    if norm > 1e-9 {
        return Kind::Coord;
    }
    Kind::Other
}

/// Собирает треугольники участка: индексы, решётка или полоса. Скобки — качество.
fn assemble(coords: &[[f32; 3]], normals: Option<&Vec<[f32; 3]>>) -> Option<Vec<[u32; 3]>> {
    let count = coords.len() as u32;
    let mut best: Option<(f32, Vec<[u32; 3]>)> = None;
    for triangles in [grid(count), strip(count)] {
        if let Some(list) = triangles {
            let score = score(&list, coords, normals);
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, list));
            }
        }
    }
    let (score, triangles) = best?;
    // Рёберная свёртка ловит дыры, согласие нормалей — ложные замкнутые ленты
    // (например, восемь углов ящика, соединённых в «трубу»).
    (score >= 0.85).then_some(triangles)
}

fn grid(count: u32) -> Option<Vec<[u32; 3]>> {
    let n = count as usize;
    let mut best = None;
    for width in 2..=n.min(48) {
        if n % width != 0 {
            continue;
        }
        let rows = n / width;
        if rows < 2 {
            continue;
        }
        let mut list = Vec::with_capacity((rows - 1) * width * 2);
        for row in 0..rows - 1 {
            for col in 0..width {
                let next = if width >= 3 { (col + 1) % width } else { col + 1 };
                if width < 3 && col + 1 >= width {
                    continue;
                }
                let a = (row * width + col) as u32;
                let b = (row * width + next) as u32;
                let c = ((row + 1) * width + next) as u32;
                let d = ((row + 1) * width + col) as u32;
                list.push([a, b, c]);
                list.push([a, c, d]);
            }
        }
        if best.as_ref().is_none_or(|prev: &Vec<[u32; 3]>| list.len() > prev.len()) {
            best = Some(list);
        }
    }
    best
}

fn strip(count: u32) -> Option<Vec<[u32; 3]>> {
    if count < 3 {
        return None;
    }
    Some(
        (0..count - 2)
            .map(|i| {
                if i % 2 == 0 {
                    [i, i + 1, i + 2]
                } else {
                    [i + 1, i, i + 2]
                }
            })
            .collect(),
    )
}

/// Оценка треугольников: доля рёбер с двумя гранями, пониженная при расхождении нормалей.
fn score(triangles: &[[u32; 3]], coords: &[[f32; 3]], normals: Option<&Vec<[f32; 3]>>) -> f32 {
    let mut edges = std::collections::HashMap::<(u32, u32), u32>::new();
    for [a, b, c] in triangles {
        for (u, v) in [(*a, *b), (*b, *c), (*c, *a)] {
            *edges.entry((u.min(v), u.max(v))).or_default() += 1;
        }
    }
    if edges.is_empty() {
        return 0.0;
    }
    let shared = edges.values().filter(|&&n| n == 2).count() as f32 / edges.len() as f32;
    let Some(normals) = normals else {
        return shared;
    };
    if normals.len() != coords.len() {
        return shared;
    }
    let mut agree = 0usize;
    let mut total = 0usize;
    for [a, b, c] in triangles {
        let ia = *a as usize;
        let ib = *b as usize;
        let ic = *c as usize;
        let face = normal_of(coords[ia], coords[ib], coords[ic]);
        if face.length() < 1e-9 {
            continue;
        }
        for index in [ia, ib, ic] {
            total += 1;
            if face.dot(glam::Vec3::from(normals[index])) > 0.0 {
                agree += 1;
            }
        }
    }
    if total == 0 {
        return 0.0;
    }
    shared * (agree as f32 / total as f32).clamp(0.0, 1.0)
}

fn normal_of(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> glam::Vec3 {
    let ab = glam::Vec3::from(b) - glam::Vec3::from(a);
    let ac = glam::Vec3::from(c) - glam::Vec3::from(a);
    ab.cross(ac)
}

fn push_patch(mesh: &mut DisplayMesh, coords: &[[f32; 3]], normals: Option<&Vec<[f32; 3]>>, triangles: Vec<[u32; 3]>) {
    let base = mesh.vertices.len() as u32;
    for (i, p) in coords.iter().enumerate() {
        mesh.vertices.push(*p);
        mesh.normals.push(normals.map_or([0.0; 3], |n| n[i]));
    }
    for [a, b, c] in triangles {
        mesh.triangles.push([a + base, b + base, c + base]);
    }
}

/// Доля рёбер, входящих ровно в два треугольника, по всей собранной сетке.
fn closure(mesh: &DisplayMesh) -> f32 {
    let mut edges = std::collections::HashMap::<(u32, u32), u32>::new();
    for [a, b, c] in &mesh.triangles {
        for (u, v) in [(*a, *b), (*b, *c), (*c, *a)] {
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
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("sldprt_research/in").join(name);
        path.exists().then_some(path)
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
    fn reads_sphere_streams() {
        let Some(path) = sample("f5 - sphere.sldprt") else {
            return;
        };
        let streams = read_file(&path).unwrap();
        assert!(stream(&streams, "Contents/DisplayLists").is_some());
        assert!(stream(&streams, "PreviewPNG").unwrap().starts_with(b"\x89PNG"));
        // Два блока в Config-0-Partition и один в Config-0-GhostPartition.
        let blocks = parasolid_blocks(&streams);
        assert_eq!(blocks.len(), 3);
        assert!(blocks.iter().all(|b| b.starts_with(b"PS")));
    }

    #[test]
    fn reads_box_properties_and_mesh() {
        let Some(path) = sample("f32 - storage box.sldprt") else {
            return;
        };
        let streams = read_file(&path).unwrap();
        let info = doc_info(&streams);
        assert!(info.name.as_deref().unwrap_or_default().contains("storage"));
        assert!(display_box(&streams).is_some());
        let mesh = display_mesh(&streams).expect("тесселяция ящика должна собираться");
        assert_eq!(mesh.vertices.len(), mesh.normals.len());
        assert!(!mesh.triangles.is_empty());
        assert!(mesh.closure > 0.9, "замкнутость сетки {}", mesh.closure);
    }

    #[test]
    fn reads_sphere_mesh() {
        let Some(path) = sample("f5 - sphere.sldprt") else {
            return;
        };
        let streams = read_file(&path).unwrap();
        let mesh = display_mesh(&streams).expect("тесселяция сферы должна собираться");
        assert!(mesh.vertices.len() > 100);
        assert!(mesh.closure > 0.9, "замкнутость сетки {}", mesh.closure);
    }
}
