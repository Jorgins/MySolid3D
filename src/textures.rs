//! Процедурная генерация бесшовных 2D-текстур (цвет + карта высот для рельефа) для материалов 3D-детали.

use std::f32::consts::TAU;

pub const TEX_SIZE: usize = 256;
pub const MAT_LAYERS: usize = 15;

fn hash2(ix: i32, iy: i32, period: i32, seed: u32) -> f32 {
    let x = ix.rem_euclid(period) as u32;
    let y = iy.rem_euclid(period) as u32;
    let mut h = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263) ^ seed.wrapping_mul(1_597_334_677);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn value_noise(u: f32, v: f32, period: i32, seed: u32) -> f32 {
    let fx = u * period as f32;
    let fy = v * period as f32;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let sx = smooth(fx - ix as f32);
    let sy = smooth(fy - iy as f32);
    let n00 = hash2(ix, iy, period, seed);
    let n10 = hash2(ix + 1, iy, period, seed);
    let n01 = hash2(ix, iy + 1, period, seed);
    let n11 = hash2(ix + 1, iy + 1, period, seed);
    let nx0 = n00 + (n10 - n00) * sx;
    let nx1 = n01 + (n11 - n01) * sx;
    nx0 + (nx1 - nx0) * sy
}

/// Анизотропный периодический шум (удобен для вытянутых волокон дерева, бумаги и шлифовки металла).
fn aniso_noise(u: f32, v: f32, px: i32, py: i32, seed: u32) -> f32 {
    let fx = u * px as f32;
    let fy = v * py as f32;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let sx = smooth(fx - ix as f32);
    let sy = smooth(fy - iy as f32);
    let h = |dx: i32, dy: i32| {
        let x = (ix + dx).rem_euclid(px) as u32;
        let y = (iy + dy).rem_euclid(py) as u32;
        let mut v = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263) ^ seed.wrapping_mul(1_597_334_677);
        v = (v ^ (v >> 13)).wrapping_mul(1_274_126_177);
        ((v ^ (v >> 16)) & 0xffff) as f32 / 65535.0
    };
    let nx0 = h(0, 0) + (h(1, 0) - h(0, 0)) * sx;
    let nx1 = h(0, 1) + (h(1, 1) - h(0, 1)) * sx;
    nx0 + (nx1 - nx0) * sy
}

fn fbm(u: f32, v: f32, base_period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm) = (0.0, 0.5, 0.0);
    for o in 0..octaves {
        let p = base_period << o;
        sum += amp * value_noise(u, v, p, seed.wrapping_add(o * 17));
        norm += amp;
        amp *= 0.5;
    }
    sum / norm
}

/// Бесшовный клеточный узор Вороного: `(расстояние_до_ближайшего_центра, граница_f2_minus_f1)`.
fn voronoi(u: f32, v: f32, cells: i32, seed: u32) -> (f32, f32) {
    let fx = u * cells as f32;
    let fy = v * cells as f32;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let (mut d1, mut d2) = (1e9_f32, 1e9_f32);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let cx = ix + dx;
            let cy = iy + dy;
            let rx = 0.16 + 0.68 * hash2(cx, cy, cells, seed);
            let ry = 0.16 + 0.68 * hash2(cx, cy, cells, seed ^ 0x9e37_79b9);
            let dist = ((cx as f32 + rx - fx).powi(2) + (cy as f32 + ry - fy).powi(2)).sqrt();
            if dist < d1 {
                d2 = d1;
                d1 = dist;
            } else if dist < d2 {
                d2 = dist;
            }
        }
    }
    (d1, d2 - d1)
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Возвращает единый массив `TEX_SIZE × TEX_SIZE × MAT_LAYERS × 4` байт (RGBA: RGB — множитель оттенка, A — высота).
pub fn build_material_atlas() -> Vec<u8> {
    let layer_bytes = TEX_SIZE * TEX_SIZE * 4;
    let mut data = vec![0u8; layer_bytes * MAT_LAYERS];

    for layer in 0..MAT_LAYERS {
        let slice = &mut data[layer * layer_bytes..(layer + 1) * layer_bytes];
        for py in 0..TEX_SIZE {
            let v = py as f32 / TEX_SIZE as f32;
            for px in 0..TEX_SIZE {
                let u = px as f32 / TEX_SIZE as f32;
                let (r, g, b, h) = match layer {
                    // 0: Пластик — тонкая однородная матовая шагрень.
                    0 => {
                        let n = fbm(u, v, 24, 2, 11);
                        let c = 0.96 + 0.04 * n;
                        (c, c, c, 0.48 + 0.06 * n)
                    }
                    // 1: Шлифованный металл — тонкая направленная риска.
                    1 => {
                        let streak = 0.65 * aniso_noise(u, v, 4, 64, 21) + 0.35 * aniso_noise(u, v, 8, 128, 22);
                        let c = 0.88 + 0.12 * streak;
                        (c, c, c, 0.42 + 0.22 * streak)
                    }
                    // 2: Стекло — абсолютно гладкое.
                    2 => (1.0, 1.0, 1.0, 0.5),
                    // 3: Камень — гранит/мрамор: зернистость, тёмный слюдяной крап и прожилки.
                    3 => {
                        let base_n = fbm(u, v, 6, 4, 31);
                        let fine = fbm(u, v, 24, 2, 32);
                        let speck = value_noise(u, v, 40, 33);
                        let dark_fleck = if speck > 0.76 { 0.72 } else { 1.0 };
                        let light_fleck = if speck < 0.20 { 1.08 } else { 1.0 };
                        let tone = (0.72 + 0.30 * base_n + 0.10 * fine) * dark_fleck * light_fleck;
                        let height = (0.35 + 0.45 * base_n + 0.22 * fine) * (if speck > 0.76 { 0.75 } else { 1.0 });
                        (tone, tone * 0.99, tone * 0.97, height)
                    }
                    // 4: Дерево — годовые кольца, волнистость волокон и продольные поры древесины.
                    4 => {
                        let warp = (v * TAU * 2.0).sin() * 0.09 + 0.14 * fbm(u, v, 4, 3, 41);
                        let ring_phase = ((u + warp) * 7.0 * TAU).sin() * 0.5 + 0.5;
                        let ring = ring_phase.powf(1.55);
                        let fiber = aniso_noise(u, v, 48, 4, 42);
                        let pores = if aniso_noise(u, v, 64, 8, 43) > 0.80 { 0.82 } else { 1.0 };
                        let tone = (0.64 + 0.30 * ring + 0.10 * fiber) * pores;
                        let r = tone * (1.04 - 0.06 * (1.0 - ring));
                        let g = tone * (0.93 - 0.08 * (1.0 - ring));
                        let b = tone * (0.79 - 0.10 * (1.0 - ring));
                        let height = 0.42 + 0.22 * ring + 0.16 * fiber - (1.0 - pores) * 0.6;
                        (r, g, b, height)
                    }
                    // 5: Бумага — нежные переплетённые целлюлозные волокна.
                    5 => {
                        let n = fbm(u, v, 16, 3, 51);
                        let w1 = aniso_noise(u, v, 32, 6, 52);
                        let w2 = aniso_noise(u, v, 6, 32, 53);
                        let fibers = 0.5 * (w1 + w2);
                        let tone = 0.92 + 0.05 * n + 0.04 * fibers;
                        (tone, tone * 0.995, tone * 0.98, 0.42 + 0.18 * n + 0.16 * fibers)
                    }
                    // 6: Картон — крафт-волокна, мелкие тёмные вкрапления и лёгкая волна гофра.
                    6 => {
                        let flute = (u * TAU * 6.0).sin() * 0.5 + 0.5;
                        let n = fbm(u, v, 12, 3, 61);
                        let fiber = aniso_noise(u, v, 10, 44, 62);
                        let fleck = if value_noise(u, v, 36, 63) > 0.82 { 0.80 } else { 1.0 };
                        let tone = (0.79 + 0.12 * n + 0.08 * fiber + 0.06 * flute) * fleck;
                        let height = 0.30 + 0.28 * flute + 0.22 * n + 0.12 * fiber;
                        (tone * 1.02, tone * 0.97, tone * 0.89, height)
                    }
                    // 7: Фарфор — сверхмягкий почти однородный полутон под гладкой глазурью.
                    7 => {
                        let cloud = fbm(u, v, 4, 2, 71);
                        let c = 0.96 + 0.04 * cloud;
                        (c, c, (c + 0.01).min(1.0), 0.5)
                    }
                    // 8: Резина — плотная вулканизированная шагрень.
                    8 => {
                        let g1 = value_noise(u, v, 32, 81);
                        let g2 = value_noise(u, v, 64, 82);
                        let grain = 0.6 * g1 + 0.4 * g2;
                        let c = 0.85 + 0.14 * grain;
                        (c, c, c, 0.28 + 0.45 * grain)
                    }
                    // 9: Кожа — клеточная фактура Вороного (выпуклые подушечки + тёмные канавки складок).
                    9 => {
                        let (d1, edge) = voronoi(u, v, 10, 91);
                        let fine = fbm(u, v, 24, 2, 92);
                        let groove = (edge / 0.18).clamp(0.0, 1.0);
                        let cushion = (1.0 - (d1 * 1.45).clamp(0.0, 1.0)).powf(0.8);
                        let tone = (0.70 + 0.24 * groove + 0.08 * fine) * (0.94 + 0.06 * cushion);
                        let height = 0.15 + 0.65 * groove * (0.55 + 0.45 * cushion) + 0.10 * fine;
                        (tone * 1.02, tone * 0.98, tone * 0.94, height)
                    }
                    // 10: Цветное стекло — оптически гладкое.
                    10 => (1.0, 1.0, 1.0, 0.5),
                    // 11: Полированный металл — идеально гладкий, без шлифовочной риски.
                    11 => (1.0, 1.0, 1.0, 0.5),
                    // 12: Ткань — гладкое бесшовное полотняное переплетение нитей основы и утка.
                    12 => {
                        let wx = (u * 24.0 * TAU).cos() * 0.5 + 0.5;
                        let wy = (v * 24.0 * TAU).cos() * 0.5 + 0.5;
                        let over = (u * 12.0 * TAU).cos() * (v * 12.0 * TAU).cos();
                        let t = over * 0.5 + 0.5;
                        let thread_h = wx * t + wy * (1.0 - t);
                        let lint = fbm(u, v, 32, 2, 121);
                        let tone = 0.78 + 0.18 * thread_h + 0.06 * lint;
                        let height = 0.16 + 0.72 * thread_h + 0.08 * lint;
                        (tone, tone * 0.99, tone * 0.98, height)
                    }
                    // 13: Мех — мягкие вытянутые пучки ворса и плотная глубина подшёрстка.
                    13 => {
                        let tuft = fbm(u, v, 10, 3, 131);
                        let s1 = aniso_noise(u, v, 72, 8, 132);
                        let s2 = aniso_noise(u, v, 112, 14, 133);
                        let wave = ((u * 5.0 + 0.12 * tuft) * TAU).sin() * 0.5 + 0.5;
                        let hair = 0.55 * s1 + 0.45 * s2;
                        let tone = 0.68 + 0.16 * tuft + 0.18 * hair + 0.05 * wave;
                        let height = 0.15 + 0.30 * tuft + 0.50 * hair;
                        (tone * 1.02, tone * 0.99, tone * 0.95, height)
                    }
                    // 14: Шагрень — плотная пупырчатая фактура порошкового покрытия.
                    _ => {
                        let (d1, edge) = voronoi(u, v, 18, 141);
                        let (d2, _) = voronoi(u, v, 32, 142);
                        let pebble = (1.0 - (d1 * 1.55).clamp(0.0, 1.0)).powf(0.65);
                        let micro = (1.0 - (d2 * 1.5).clamp(0.0, 1.0)).powf(0.8);
                        let seam = (edge / 0.16).clamp(0.0, 1.0);
                        let tone = 0.80 + 0.14 * pebble + 0.06 * micro + 0.04 * seam;
                        let height = 0.12 + 0.58 * pebble * (0.45 + 0.55 * seam) + 0.22 * micro;
                        (tone, tone, tone, height)
                    }
                };
                let idx = (py * TEX_SIZE + px) * 4;
                slice[idx] = to_u8(r);
                slice[idx + 1] = to_u8(g);
                slice[idx + 2] = to_u8(b);
                slice[idx + 3] = to_u8(h);
            }
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_textures_are_tileable_and_distinct() {
        let atlas = build_material_atlas();
        let layer_bytes = TEX_SIZE * TEX_SIZE * 4;
        assert_eq!(atlas.len(), layer_bytes * MAT_LAYERS);

        // Проверяем бесшовность (плавный переход через край x=255 -> x=0 и y=255 -> y=0) и различимость слоёв.
        let mut layer_sums = Vec::new();
        for layer in 0..MAT_LAYERS {
            let s = &atlas[layer * layer_bytes..(layer + 1) * layer_bytes];
            let mut max_edge_jump = 0i32;
            for py in 0..TEX_SIZE {
                let a = (py * TEX_SIZE + (TEX_SIZE - 1)) * 4;
                let b = (py * TEX_SIZE) * 4;
                for c in 0..4 {
                    max_edge_jump = max_edge_jump.max((s[a + c] as i32 - s[b + c] as i32).abs());
                }
            }
            for px in 0..TEX_SIZE {
                let a = ((TEX_SIZE - 1) * TEX_SIZE + px) * 4;
                let b = px * 4;
                for c in 0..4 {
                    max_edge_jump = max_edge_jump.max((s[a + c] as i32 - s[b + c] as i32).abs());
                }
            }
            // У случайного крапа камня/картона порог step <= 75, а у гладких материалов ещё меньше.
            assert!(max_edge_jump <= 90, "слой {layer} имеет слишком резкий шов на краю: {max_edge_jump}");
            let sum: u64 = s.iter().map(|&v| v as u64).sum();
            layer_sums.push(sum);
        }
        // Текстурные слои разных материалов (например, дерево, камень, кожа, ткань, мех, шагрень) не совпадают.
        assert_ne!(layer_sums[3], layer_sums[4]);
        assert_ne!(layer_sums[4], layer_sums[9]);
        assert_ne!(layer_sums[5], layer_sums[6]);
        assert_ne!(layer_sums[12], layer_sums[13]);
        assert_ne!(layer_sums[13], layer_sums[14]);
        assert_ne!(layer_sums[11], layer_sums[14]);
    }
}
