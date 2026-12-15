//! Быстрый софтверный 3D-рендер миниатюры детали (256×256 PNG, base64) для предпросмотра в Проводнике Windows.

use crate::mesh::RenderMesh;
use crate::model::{FeatureKind, Part};
use glam::{DVec3, Vec3};
use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};

const THUMB_SIZE: usize = 256;
const SS: usize = THUMB_SIZE * 2; // 2×2 суперсэмплинг для сглаженных граней и рёбер

/// Кодирует срез байтов в стандартный Base64 (без внешних зависимостей).
pub fn encode_base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let v = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((v >> 18) & 63) as usize] as char);
        out.push(TABLE[((v >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((v >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(v & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Строит PNG-миниатюру детали (прозрачный фон, изометрический вид) и возвращает её в Base64.
pub fn render_thumbnail_base64(mesh: &RenderMesh, part: &Part) -> Option<String> {
    let png = render_thumbnail_png(mesh, part)?;
    Some(encode_base64(&png))
}

/// Строит байты PNG-миниатюры детали `256×256` RGBA.
pub fn render_thumbnail_png(mesh: &RenderMesh, part: &Part) -> Option<Vec<u8>> {
    // Изометрический ракурс как в `Camera::set_iso`: yaw = -45°, pitch = 35.264°.
    let yaw = (-45.0f64).to_radians();
    let pitch = (35.264f64).to_radians();
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let eye = DVec3::new(cp * cy, cp * sy, sp);
    let right = DVec3::new(-sy, cy, 0.0);
    let up = eye.cross(right);

    let proj = |p: DVec3| -> (f32, f32, f32) {
        (p.dot(right) as f32, p.dot(up) as f32, p.dot(eye) as f32)
    };

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;

    let mut consider = |p: DVec3| {
        let (x, y, z) = proj(p);
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        min_z = min_z.min(z);
        max_z = max_z.max(z);
    };

    let has_mesh = !mesh.indices.is_empty() && !mesh.vertices.is_empty();
    if has_mesh {
        for v in mesh.vertices.chunks_exact(7) {
            consider(DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64));
        }
    } else {
        let mut any_sketch = false;
        for f in &part.features {
            if let FeatureKind::Sketch(sk) = &f.kind {
                for sh in &sk.shapes {
                    for q in sh.outline() {
                        consider(sk.plane.to_world(q));
                        any_sketch = true;
                    }
                }
            }
        }
        if !any_sketch {
            return None;
        }
    }

    let span_x = (max_x - min_x).max(1e-3);
    let span_y = (max_y - min_y).max(1e-3);
    let pad = SS as f32 * 0.10;
    let avail = SS as f32 - pad * 2.0;
    let scale = (avail / span_x).min(avail / span_y);
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let depth_span = (max_z - min_z).max(1.0);

    let to_screen = |p: DVec3| -> (f32, f32, f32) {
        let (x, y, z) = proj(p);
        let sx = (SS as f32 * 0.5) + (x - cx) * scale;
        let sy = (SS as f32 * 0.5) - (y - cy) * scale;
        (sx, sy, z)
    };

    let mut rgba = vec![0u8; SS * SS * 4];
    let mut zbuf = vec![f32::NEG_INFINITY; SS * SS];

    let shade_vertex = |n_world: Vec3, base: Vec3, mat: i32, glow: f32| -> (Vec3, u8) {
        let mut n = Vec3::new(
            n_world.dot(right.as_vec3()),
            n_world.dot(up.as_vec3()),
            n_world.dot(eye.as_vec3()),
        )
        .normalize_or_zero();
        if n.z < 0.0 {
            n = -n;
        }
        let ambient =
            Vec3::new(0.36, 0.35, 0.36).lerp(Vec3::new(0.56, 0.59, 0.65), n.y * 0.5 + 0.5);
        let key_dir = Vec3::new(-0.45, 0.65, 0.62).normalize();
        let fill_dir = Vec3::new(0.75, 0.10, 0.45).normalize();
        let key = n.dot(key_dir).max(0.0);
        let fill = n.dot(fill_dir).max(0.0);
        let half_dir = (key_dir + Vec3::Z).normalize();
        let fres = (1.0 - n.z.max(0.0)).powi(3);
        let mut col = base * (ambient + key * 0.54 + fill * 0.24)
            + Vec3::splat(n.dot(half_dir).max(0.0).powf(55.0) * 0.24)
            + Vec3::new(0.65, 0.78, 1.0) * (fres * 0.15);
        let mut alpha = 255u8;
        if mat == 1 || mat == 11 {
            let hl = n
                .dot(half_dir)
                .max(0.0)
                .powf(if mat == 11 { 140.0 } else { 42.0 });
            let env_k = (n.y * 0.5 + 0.5).clamp(0.1, 0.9);
            col = base * (0.25 + env_k * 0.75) + Vec3::splat(hl * 0.95);
        } else if mat == 2 || mat == 10 {
            let hl = n.dot(half_dir).max(0.0).powf(95.0);
            col = base.lerp(Vec3::ONE, if mat == 2 { 0.45 } else { 0.15 })
                * (ambient * 0.7 + key * 0.4)
                + Vec3::splat(hl * 0.9);
            alpha = if mat == 2 { 155 } else { 205 };
        }
        if glow > 0.001 {
            col += base.max(Vec3::splat(0.15)) * (glow * 0.95);
        }
        (col.clamp(Vec3::ZERO, Vec3::ONE), alpha)
    };

    if has_mesh {
        let vcols = part.vertex_colors(mesh, &[]);
        let vcount = mesh.vertices.len() / 7;
        let mut scr = Vec::with_capacity(vcount);
        let mut lit = Vec::with_capacity(vcount);
        for i in 0..vcount {
            let v = &mesh.vertices[i * 7..(i + 1) * 7];
            let p = DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64);
            scr.push(to_screen(p));
            let c = &vcols[i * 4..(i + 1) * 4];
            let style_id = (c[3] + 0.5) as i32;
            let mat = style_id % 100;
            let glow = (style_id / 100) as f32 / 200.0;
            let nw = Vec3::new(v[3], v[4], v[5]);
            lit.push(shade_vertex(nw, Vec3::new(c[0], c[1], c[2]), mat, glow));
        }

        // Сначала непрозрачные треугольники, затем стеклянные.
        for glass_pass in [false, true] {
            for tri in mesh.indices.chunks_exact(3) {
                let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                if i0 >= vcount || i1 >= vcount || i2 >= vcount {
                    continue;
                }
                let is_glass = lit[i0].1 < 255;
                if is_glass != glass_pass {
                    continue;
                }
                let ((x0, y0, z0), (x1, y1, z1), (x2, y2, z2)) = (scr[i0], scr[i1], scr[i2]);
                let area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
                if area.abs() < 1e-4 {
                    continue;
                }
                let inv_area = 1.0 / area;
                let min_px = (x0.min(x1).min(x2).floor() as i32).max(0);
                let max_px = (x0.max(x1).max(x2).ceil() as i32).min(SS as i32 - 1);
                let min_py = (y0.min(y1).min(y2).floor() as i32).max(0);
                let max_py = (y0.max(y1).max(y2).ceil() as i32).min(SS as i32 - 1);

                for py in min_py..=max_py {
                    for px in min_px..=max_px {
                        let fx = px as f32 + 0.5;
                        let fy = py as f32 + 0.5;
                        let w0 = ((x1 - fx) * (y2 - fy) - (x2 - fx) * (y1 - fy)) * inv_area;
                        let w1 = ((x2 - fx) * (y0 - fy) - (x0 - fx) * (y2 - fy)) * inv_area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                            continue;
                        }
                        let z = z0 * w0 + z1 * w1 + z2 * w2;
                        let idx = py as usize * SS + px as usize;
                        if z <= zbuf[idx] {
                            continue;
                        }
                        let c = lit[i0].0 * w0 + lit[i1].0 * w1 + lit[i2].0 * w2;
                        let a = lit[i0].1;
                        let p_off = idx * 4;
                        if a == 255 {
                            zbuf[idx] = z;
                            rgba[p_off] = (c.x * 255.0).round() as u8;
                            rgba[p_off + 1] = (c.y * 255.0).round() as u8;
                            rgba[p_off + 2] = (c.z * 255.0).round() as u8;
                            rgba[p_off + 3] = 255;
                        } else {
                            let af = a as f32 / 255.0;
                            let inv = 1.0 - af;
                            let da = rgba[p_off + 3] as f32 / 255.0;
                            if da > 0.01 {
                                rgba[p_off] =
                                    (c.x * 255.0 * af + rgba[p_off] as f32 * inv).min(255.0) as u8;
                                rgba[p_off + 1] = (c.y * 255.0 * af + rgba[p_off + 1] as f32 * inv)
                                    .min(255.0)
                                    as u8;
                                rgba[p_off + 2] = (c.z * 255.0 * af + rgba[p_off + 2] as f32 * inv)
                                    .min(255.0)
                                    as u8;
                                rgba[p_off + 3] = 255;
                            } else {
                                rgba[p_off] = (c.x * 255.0).round() as u8;
                                rgba[p_off + 1] = (c.y * 255.0).round() as u8;
                                rgba[p_off + 2] = (c.z * 255.0).round() as u8;
                                rgba[p_off + 3] = a;
                            }
                        }
                    }
                }
            }
        }

        // Чёткие контуры видимых рёбер со смещением глубины, как в 3D-окне.
        let z_bias = depth_span * 0.0025;
        let edge_col = [34u8, 40, 50, 230];
        for seg in mesh.edge_lines.chunks_exact(6) {
            let (ax, ay, az) = to_screen(DVec3::new(seg[0] as f64, seg[1] as f64, seg[2] as f64));
            let (bx, by, bz) = to_screen(DVec3::new(seg[3] as f64, seg[4] as f64, seg[5] as f64));
            draw_line_z(&mut rgba, &zbuf, ax, ay, az, bx, by, bz, z_bias, edge_col);
        }
    } else {
        // Если деталь состоит только из эскизов — рисуем их линии сине-голубым цветом чертежа.
        let sketch_col = [95u8, 178, 255, 255];
        for f in &part.features {
            if let FeatureKind::Sketch(sk) = &f.kind {
                for sh in &sk.shapes {
                    let pts = sh.outline();
                    for w in pts.windows(2) {
                        let (ax, ay, az) = to_screen(sk.plane.to_world(w[0]));
                        let (bx, by, bz) = to_screen(sk.plane.to_world(w[1]));
                        draw_line_z(&mut rgba, &zbuf, ax, ay, az, bx, by, bz, 1e6, sketch_col);
                    }
                }
            }
        }
    }

    // Даунсэмплинг 2×2 из SS×SS в THUMB_SIZE×THUMB_SIZE с корректным взвешиванием альфы.
    let mut out = vec![0u8; THUMB_SIZE * THUMB_SIZE * 4];
    for y in 0..THUMB_SIZE {
        for x in 0..THUMB_SIZE {
            let mut sum_a = 0u32;
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let p = ((y * 2 + dy) * SS + (x * 2 + dx)) * 4;
                    let a = rgba[p + 3] as u32;
                    sum_a += a;
                    sum_r += rgba[p] as u32 * a;
                    sum_g += rgba[p + 1] as u32 * a;
                    sum_b += rgba[p + 2] as u32 * a;
                }
            }
            let dst = (y * THUMB_SIZE + x) * 4;
            let a = (sum_a + 2) / 4;
            if a > 0 {
                out[dst] = (sum_r / sum_a).min(255) as u8;
                out[dst + 1] = (sum_g / sum_a).min(255) as u8;
                out[dst + 2] = (sum_b / sum_a).min(255) as u8;
            }
            out[dst + 3] = a.min(255) as u8;
        }
    }

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            &out,
            THUMB_SIZE as u32,
            THUMB_SIZE as u32,
            ColorType::Rgba8.into(),
        )
        .ok()?;
    Some(png)
}

#[allow(clippy::too_many_arguments)]
fn draw_line_z(
    rgba: &mut [u8],
    zbuf: &[f32],
    x0: f32,
    y0: f32,
    z0: f32,
    x1: f32,
    y1: f32,
    z1: f32,
    z_bias: f32,
    color: [u8; 4],
) {
    let steps = ((x1 - x0).abs().max((y1 - y0).abs()).ceil() as usize).max(1);
    let mut prev = None;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = (x0 + (x1 - x0) * t).round() as i32;
        let y = (y0 + (y1 - y0) * t).round() as i32;
        let z = z0 + (z1 - z0) * t + z_bias;
        if x < 1 || y < 1 || x >= SS as i32 - 1 || y >= SS as i32 - 1 {
            continue;
        }
        if prev == Some((x, y)) {
            continue;
        }
        prev = Some((x, y));
        let idx = y as usize * SS + x as usize;
        if z < zbuf[idx] {
            continue;
        }
        // Рисуем 1px основное ребро + мягкое утолщение на 1 соседний пиксель при SS=512.
        for (ox, oy, weight) in [(0, 0, 230u32), (1, 0, 110), (0, 1, 110)] {
            let nx = (x + ox) as usize;
            let ny = (y + oy) as usize;
            let nidx = ny * SS + nx;
            if ox != 0 || oy != 0 {
                if z < zbuf[nidx] {
                    continue;
                }
            }
            let p = nidx * 4;
            let a = (color[3] as u32 * weight) / 255;
            let inv = 255 - a;
            let dst_a = rgba[p + 3] as u32;
            if dst_a == 0 {
                rgba[p] = color[0];
                rgba[p + 1] = color[1];
                rgba[p + 2] = color[2];
                rgba[p + 3] = a.min(255) as u8;
            } else {
                rgba[p] = ((color[0] as u32 * a + rgba[p] as u32 * inv) / 255) as u8;
                rgba[p + 1] = ((color[1] as u32 * a + rgba[p + 1] as u32 * inv) / 255) as u8;
                rgba[p + 2] = ((color[2] as u32 * a + rgba[p + 2] as u32 * inv) / 255) as u8;
                rgba[p + 3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CadEngine, Sketch, SketchShape};
    use crate::sketch::Plane;

    #[test]
    fn renders_256x256_png_thumbnail_for_part() {
        let mut part = Part::default();
        let sk = part.add(
            "Эскиз",
            FeatureKind::Sketch(Sketch::new(
                Plane::TOP,
                vec![SketchShape::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 30.0,
                    h: 20.0,
                }],
            )),
        );
        part.add(
            "Бобышка",
            FeatureKind::Boss {
                sketch: sk,
                depth: 15.0,
                flip: false,
                both: false,
                depth2: 0.0,
                separate: false,
                start: crate::model::ExtrudeStart::SketchPlane,
            },
        );
        part.paint_part_color(Some([220, 120, 40]));
        let mut eng = CadEngine::default();
        let shape = eng.rebuild(&mut part, None).unwrap();
        let mesh = RenderMesh::from_shape(&shape);

        let b64 = render_thumbnail_base64(&mesh, &part).expect("миниатюра должна построиться");
        let png = render_thumbnail_png(&mesh, &part).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (256, 256));
        // В центре должна быть непрозрачная цветная деталь, а по самому углу [0,0] — прозрачный фон.
        assert_eq!(img.get_pixel(0, 0)[3], 0);
        let center = img.get_pixel(128, 128);
        assert_eq!(center[3], 255);
        assert!(center[0] > 40);

        part.thumbnail_png = Some(b64);
        let roundtrip: Part = serde_json::from_str(&serde_json::to_string(&part).unwrap()).unwrap();
        assert_eq!(roundtrip.thumbnail_png, part.thumbnail_png);
    }
}
