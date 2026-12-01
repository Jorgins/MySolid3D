//! Отрисовка тела через OpenGL: мягкий студийный свет + рёбра + GPU-подсветка граней и рёбер.
//! Рисуется только по запросу egui.

use crate::mesh::RenderMesh;
use eframe::glow::{self, HasContext as _};
use glam::DVec3;

const MESH_VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in float a_face;
layout(location = 3) in vec4 a_color;
uniform mat4 u_view_proj;
uniform mat3 u_normal_mat;
out vec3 v_normal;
out vec3 v_obj_n;
flat out float v_face;
flat out vec4 v_color;
out vec3 v_pos;
void main() {
    v_pos = a_pos;
    v_obj_n = a_normal;
    v_normal = u_normal_mat * a_normal;
    v_face = a_face;
    v_color = a_color;
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
}
"#;

const MESH_FS: &str = r#"#version 330 core
in vec3 v_normal;
in vec3 v_obj_n;
flat in float v_face;
flat in vec4 v_color;
in vec3 v_pos;
uniform mat3 u_normal_mat;
uniform sampler2D u_face_flags;
uniform sampler2DArray u_mat_tex;
uniform float u_alpha;
// -1 — прозрачное тело (всё с u_alpha); 0 — непрозрачные материалы; 1 — стекло.
uniform float u_pass;
out vec4 o_color;
void main() {
    vec3 n = normalize(v_normal);
    if (!gl_FrontFacing) n = -n;

    vec3 base = v_color.rgb;
    int style_id = int(v_color.w + 0.5);
    int mat = style_id % 100;
    float glow = float(style_id / 100) / 200.0;
    bool glass = mat == 2 || mat == 10;
    if (u_pass > -0.5) {
        if (u_pass < 0.5 && glass) discard;
        if (u_pass > 0.5 && !glass) discard;
    }

    // Трипланарное наложение бесшовной текстуры материала и микрорельефа (bump) по координатам детали.
    vec3 tex_rgb = vec3(1.0);
    if (!glass && mat != 11) {
        float tex_scale = 0.045;
        float bump_amp = 0.0;
        if (mat == 0) { tex_scale = 0.080; bump_amp = 0.08; }
        else if (mat == 1) { tex_scale = 0.045; bump_amp = 0.24; }
        else if (mat == 3) { tex_scale = 0.032; bump_amp = 0.50; }
        else if (mat == 4) { tex_scale = 0.028; bump_amp = 0.30; }
        else if (mat == 5) { tex_scale = 0.055; bump_amp = 0.22; }
        else if (mat == 6) { tex_scale = 0.038; bump_amp = 0.52; }
        else if (mat == 7) { tex_scale = 0.025; bump_amp = 0.0; }
        else if (mat == 8) { tex_scale = 0.075; bump_amp = 0.38; }
        else if (mat == 9) { tex_scale = 0.045; bump_amp = 0.58; }
        else if (mat == 12) { tex_scale = 0.065; bump_amp = 0.48; }
        else if (mat == 13) { tex_scale = 0.055; bump_amp = 0.65; }
        else if (mat == 14) { tex_scale = 0.060; bump_amp = 0.72; }

        vec3 on = normalize(v_obj_n);
        if (!gl_FrontFacing) on = -on;
        vec3 tw = pow(abs(on), vec3(4.0));
        tw /= max(tw.x + tw.y + tw.z, 1e-5);

        vec2 uvx = v_pos.yz * tex_scale;
        vec2 uvy = v_pos.xz * tex_scale;
        vec2 uvz = v_pos.xy * tex_scale;
        if (mat == 4) {
            uvx = vec2(v_pos.z, v_pos.y * 0.45) * tex_scale;
            uvy = vec2(v_pos.x, v_pos.z * 0.45) * tex_scale;
            uvz = vec2(v_pos.x, v_pos.y * 0.45) * tex_scale;
        }
        float layer = float(clamp(mat, 0, 14));
        vec4 tx = texture(u_mat_tex, vec3(uvx, layer));
        vec4 ty = texture(u_mat_tex, vec3(uvy, layer));
        vec4 tz = texture(u_mat_tex, vec3(uvz, layer));
        tex_rgb = tx.rgb * tw.x + ty.rgb * tw.y + tz.rgb * tw.z;

        if (bump_amp > 0.001) {
            float eps = 1.0 / 256.0;
            float dux = texture(u_mat_tex, vec3(uvx + vec2(eps, 0.0), layer)).a - tx.a;
            float dvx = texture(u_mat_tex, vec3(uvx + vec2(0.0, eps), layer)).a - tx.a;
            float duy = texture(u_mat_tex, vec3(uvy + vec2(eps, 0.0), layer)).a - ty.a;
            float dvy = texture(u_mat_tex, vec3(uvy + vec2(0.0, eps), layer)).a - ty.a;
            float duz = texture(u_mat_tex, vec3(uvz + vec2(eps, 0.0), layer)).a - tz.a;
            float dvz = texture(u_mat_tex, vec3(uvz + vec2(0.0, eps), layer)).a - tz.a;
            vec3 bx = (mat == 4) ? vec3(0.0, dvx, dux) : vec3(0.0, dux, dvx);
            vec3 by = vec3(duy, 0.0, dvy);
            vec3 bz = vec3(duz, dvz, 0.0);
            vec3 bump_obj = (bx * tw.x + by * tw.y + bz * tw.z) * bump_amp * 5.0;
            bump_obj -= on * dot(bump_obj, on);
            n = normalize(n - u_normal_mat * bump_obj);
        }
    }
    vec3 albedo = base * tex_rgb;

    // Полусферическая подсветка: небо сверху, тёплый отсвет снизу.
    vec3 ambient = mix(vec3(0.34, 0.32, 0.32), vec3(0.52, 0.55, 0.60), n.y * 0.5 + 0.5);
    vec3 key_dir = normalize(vec3(-0.45, 0.65, 0.62));
    vec3 fill_dir = normalize(vec3(0.75, 0.10, 0.45));
    float key = max(dot(n, key_dir), 0.0);
    float fill = max(dot(n, fill_dir), 0.0);
    vec3 half_dir = normalize(key_dir + vec3(0.0, 0.0, 1.0));
    float spec = pow(max(dot(n, half_dir), 0.0), 60.0) * 0.22;
    float rim = pow(1.0 - max(n.z, 0.0), 3.0) * 0.16;

    vec3 c = albedo * (ambient + key * 0.52 + fill * 0.24) + spec + rim * vec3(0.65, 0.78, 1.0);
    float alpha = 1.0;
    // Условное окружение: тёмный низ, светлое небо и яркая полоса горизонта — по ним «отражается» металл.
    vec3 refl = reflect(vec3(0.0, 0.0, -1.0), n);
    vec3 env = mix(vec3(0.07, 0.08, 0.10), vec3(0.78, 0.85, 0.97), smoothstep(-0.35, 0.55, refl.y))
        + vec3(0.55) * exp(-pow((refl.y - 0.08) * 7.0, 2.0));
    float fres = pow(1.0 - max(n.z, 0.0), 3.0);
    if (mat == 1) {
        // Шлифованный металл: отражения и блики с продольной риской.
        float hl = pow(max(dot(n, half_dir), 0.0), 42.0);
        c = env * mix(albedo, vec3(1.0), 0.12) * 0.95 + albedo * (ambient + key * 0.5) * 0.07 + hl * 0.85;
    } else if (mat == 2) {
        // Прозрачное стекло: лёгкий оттенок, прозрачность растёт к краям (Френель), блик остаётся ярким.
        float hl = pow(max(dot(n, half_dir), 0.0), 90.0);
        c = mix(base, vec3(1.0), 0.5) * (ambient * 0.45 + key * 0.18) + env * (0.18 + 0.5 * fres) + hl;
        alpha = clamp(mix(0.22, 0.85, fres) + hl, 0.0, 1.0);
    } else if (mat == 10) {
        // Цветное тонированное стекло: насыщенный оттенок выбранного цвета и стеклянный блеск.
        float hl = pow(max(dot(n, half_dir), 0.0), 110.0) * 0.95;
        c = base * (0.48 + ambient * 0.42 + key * 0.30 + fill * 0.12)
            + env * mix(base, vec3(1.0), 0.30) * (0.20 + 0.55 * fres)
            + hl;
        alpha = clamp(mix(0.54, 0.92, fres) + hl * 0.45, 0.0, 1.0);
    } else if (mat == 11) {
        // Полированный зеркальный металл: гладкая поверхность, чистые отражения и резкий блик.
        float hl = pow(max(dot(n, half_dir), 0.0), 180.0);
        c = env * mix(base, vec3(1.0), 0.20) * 1.08 + base * (ambient * 0.14 + key * 0.08) + hl * 1.15;
    } else if (mat == 12) {
        // Ткань: мягкий бархатистый ореол по краям и матовое рассеяние переплетения нитей.
        float wrap = max((dot(n, key_dir) + 0.40) / 1.40, 0.0);
        float sheen = pow(1.0 - max(n.z, 0.0), 2.4) * 0.26;
        c = albedo * (ambient * 1.02 + wrap * 0.45 + fill * 0.20) + sheen * mix(albedo, vec3(1.0), 0.35);
    } else if (mat == 13) {
        // Мех: мягкий пушистый контур и объёмный ворс без глянцевого блика.
        float wrap = max((dot(n, key_dir) + 0.55) / 1.55, 0.0);
        float fuzz = pow(1.0 - max(n.z, 0.0), 1.8) * 0.40;
        c = albedo * (ambient * 0.96 + wrap * 0.46 + fill * 0.24) + fuzz * mix(albedo, vec3(1.0), 0.25);
    } else if (mat == 14) {
        // Шагрень: глубокая пупырчатая фактура с искристым полуматовым бликом.
        float hl = pow(max(dot(n, half_dir), 0.0), 34.0) * 0.36;
        c = albedo * (ambient * 0.90 + key * 0.52 + fill * 0.22) + env * (0.04 + 0.14 * fres) + hl;
    } else if (mat == 3) {
        // Камень: матовый гранит/мрамор с рельефной текстурой.
        c = albedo * (ambient + key * 0.48 + fill * 0.22);
    } else if (mat == 4) {
        // Дерево: годовые кольца, волокна и мягкий полуматовый лак.
        float hl = pow(max(dot(n, half_dir), 0.0), 26.0) * 0.12;
        c = albedo * (ambient + key * 0.50 + fill * 0.22) + hl;
    } else if (mat == 5) {
        // Бумага: полностью матовая (без блика), мягкое рассеянное освещение.
        float wrap = max((dot(n, key_dir) + 0.35) / 1.35, 0.0);
        c = albedo * (ambient * 1.06 + wrap * 0.42 + fill * 0.22);
    } else if (mat == 6) {
        // Картон: матовая волокнистая текстура с рельефом гофра.
        c = albedo * (ambient + key * 0.48 + fill * 0.22);
    } else if (mat == 7) {
        // Фарфор: плотная цветная масса под глянцевой стеклянной глазурью.
        float hl = pow(max(dot(n, half_dir), 0.0), 115.0) * 0.82;
        c = albedo * (ambient * 0.98 + key * 0.54 + fill * 0.26) + env * (0.06 + 0.24 * fres) + hl;
    } else if (mat == 8) {
        // Резина: глубокий матовый материал с шагренью без резких бликов.
        float broad = pow(max(dot(n, half_dir), 0.0), 10.0) * 0.07;
        c = albedo * (ambient * 0.85 + key * 0.48 + fill * 0.18) + broad + rim * 0.35 * albedo;
    } else if (mat == 9) {
        // Кожа: мягкий сатиновый блеск и ячеистая фактура.
        float satin = pow(max(dot(n, half_dir), 0.0), 22.0) * 0.18;
        c = albedo * (ambient * 0.92 + key * 0.50 + fill * 0.22) + satin + rim * 0.4 * vec3(0.9, 0.82, 0.72);
    }
    if (glow > 0.001) {
        // Светящийся цвет: собственное излучение + лёгкое высветление ядра при высокой силе свечения.
        vec3 emit_col = max(albedo, max(base * 0.70, vec3(0.08) * tex_rgb));
        float core = pow(max(n.z, 0.0), 0.7);
        vec3 hot = mix(emit_col, vec3(1.0), clamp((glow - 0.6) * 0.22 * core, 0.0, 0.6));
        c += hot * (glow * 1.15) + emit_col * fres * (glow * 0.45);
        if (glass) {
            alpha = clamp(alpha + glow * 0.30, 0.0, 1.0);
        }
    }
    int fid = int(v_face + 0.5);
    float flag = texelFetch(u_face_flags, ivec2(fid & 255, fid >> 8), 0).r;
    if (flag > 0.87) {
        c = mix(c, vec3(0.20, 0.62, 1.0), 0.50);
    } else if (flag > 0.62) {
        c = mix(c, vec3(1.0, 0.36, 0.24), 0.52);
    } else if (flag > 0.37) {
        c = mix(c, vec3(1.0, 0.72, 0.25), 0.35);
    } else if (flag > 0.12) {
        c = mix(c, vec3(0.20, 0.85, 0.62), 0.48);
    }
    o_color = vec4(c, u_pass < -0.5 ? u_alpha : alpha);
}
"#;

const EDGE_VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
uniform mat4 u_view_proj;
void main() {
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
}
"#;

const EDGE_FS: &str = r#"#version 330 core
uniform vec4 u_color;
out vec4 o_color;
void main() {
    o_color = u_color;
}
"#;

// Расширение отрезка ребра в экранный прямоугольник нужной толщины с учётом глубины.
const HL_EDGE_VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_other;
layout(location = 2) in float a_side;
uniform mat4 u_view_proj;
uniform vec2 u_viewport;
uniform float u_half_width;
void main() {
    vec4 ca = u_view_proj * vec4(a_pos, 1.0);
    vec4 cb = u_view_proj * vec4(a_other, 1.0);
    float wa = abs(ca.w) > 1e-5 ? ca.w : 1e-5;
    float wb = abs(cb.w) > 1e-5 ? cb.w : 1e-5;
    vec2 sa = (ca.xy / wa) * u_viewport * 0.5;
    vec2 sb = (cb.xy / wb) * u_viewport * 0.5;
    vec2 dir = sb - sa;
    float len = length(dir);
    vec2 perp = len > 1e-4 ? vec2(-dir.y, dir.x) / len : vec2(0.0, 1.0);
    vec2 offset = perp * (a_side * u_half_width) / (u_viewport * 0.5);
    ca.xy += offset * wa;
    ca.z -= 0.0006 * abs(wa);
    gl_Position = ca;
}
"#;

const IMG_VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec2 a_uv;
uniform mat4 u_view_proj;
out vec2 v_uv;
void main() {
    v_uv = a_uv;
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
}
"#;

const IMG_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_tex;
uniform float u_alpha;
out vec4 o_color;
void main() {
    vec4 c = texture(u_tex, v_uv);
    o_color = vec4(c.rgb, c.a * u_alpha);
}
"#;

/// Картинка-подложка эскиза в мире: четыре угла (левый нижний, правый нижний, правый верхний, левый верхний),
/// пиксели RGBA построчно сверху вниз и прозрачность.
pub struct ImageItem {
    pub corners: [[f32; 3]; 4],
    pub size: (u32, u32),
    pub rgba: std::sync::Arc<Vec<u8>>,
    pub alpha: f32,
}

struct GlImage {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    texture: glow::Texture,
    alpha: f32,
}

pub struct DrawParams {
    pub view_proj: [f32; 16],
    pub normal_mat: [f32; 9],
    pub viewport: [f32; 2],
    pub mode: RenderMode,
}

/// Режим отрисовки тела.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum RenderMode {
    /// Закрашенное тело с рёбрами.
    #[default]
    Solid,
    /// Закрашенное тело без линий рёбер.
    SolidNoEdges,
    /// Только видимые рёбра; грани не закрашены, но скрывают то, что за ними.
    HiddenLines,
    /// Только рёбра, видны все (в том числе скрытые за деталью).
    Wireframe,
    /// Полупрозрачное тело: сквозь него видны все рёбра.
    XRay,
}

impl RenderMode {
    pub const ALL: [RenderMode; 5] =
        [RenderMode::Solid, RenderMode::SolidNoEdges, RenderMode::HiddenLines, RenderMode::Wireframe, RenderMode::XRay];

    pub fn name(self) -> &'static str {
        match self {
            RenderMode::Solid => "Тело с рёбрами",
            RenderMode::SolidNoEdges => "Тело без рёбер",
            RenderMode::HiddenLines => "Скрытые линии убраны",
            RenderMode::Wireframe => "Каркас",
            RenderMode::XRay => "Прозрачное тело",
        }
    }
}

struct MeshUniforms {
    view_proj: Option<glow::UniformLocation>,
    normal_mat: Option<glow::UniformLocation>,
    face_flags: Option<glow::UniformLocation>,
    mat_tex: Option<glow::UniformLocation>,
    alpha: Option<glow::UniformLocation>,
    pass: Option<glow::UniformLocation>,
}

struct EdgeUniforms {
    view_proj: Option<glow::UniformLocation>,
    color: Option<glow::UniformLocation>,
}

struct HlEdgeUniforms {
    view_proj: Option<glow::UniformLocation>,
    viewport: Option<glow::UniformLocation>,
    half_width: Option<glow::UniformLocation>,
    color: Option<glow::UniformLocation>,
}

struct ImageUniforms {
    view_proj: Option<glow::UniformLocation>,
    tex: Option<glow::UniformLocation>,
    alpha: Option<glow::UniformLocation>,
}

pub struct Renderer {
    mesh_program: glow::Program,
    mesh_u: MeshUniforms,
    edge_program: glow::Program,
    edge_u: EdgeUniforms,
    hl_edge_program: glow::Program,
    hl_edge_u: HlEdgeUniforms,
    image_program: glow::Program,
    image_u: ImageUniforms,

    mesh_vao: glow::VertexArray,
    mesh_vbo: glow::Buffer,
    mesh_ibo: glow::Buffer,
    /// Цвет и материал каждой вершины (r, g, b, материал) — отдельным буфером, чтобы перекрашивать без пересборки сетки.
    color_vbo: glow::Buffer,
    /// 2D-текстура флагов граней (256 × N): 0 — обычная, 128 — наведение, 255 — выделена.
    face_flags_tex: glow::Texture,
    /// Массив бесшовных текстур материалов (RGBA: цвет + карта высот для рельефа).
    mat_tex: glow::Texture,
    face_count: usize,
    cached_hover_face: Option<usize>,
    cached_selected_faces: Vec<usize>,
    cached_feature_faces: (Vec<usize>, bool),

    edge_vao: glow::VertexArray,
    edge_vbo: glow::Buffer,

    hl_edge_vao: glow::VertexArray,
    hl_edge_vbo: glow::Buffer,
    hl_selected_verts: i32,
    hl_hover_verts: i32,
    cached_hover_edge: Option<usize>,
    cached_selected_edges: Vec<usize>,
    hl_mesh_gen: u64,
    mesh_gen: u64,

    index_count: i32,
    edge_vertex_count: i32,
    /// В детали есть стеклянные грани — нужен второй (прозрачный) проход.
    has_glass: bool,
    /// Картинки-подложки рисуются в сцене с проверкой глубины: деталь, которая ближе к глазу, их закрывает.
    images: Vec<GlImage>,
}

fn as_bytes<T: Copy>(data: &[T]) -> &[u8] {
    // SAFETY: f32/u32/u8 — простые типы без выравнивающих зазоров; срез живёт столько же, сколько исходный.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}

unsafe fn compile(gl: &glow::Context, vs: &str, fs: &str) -> Result<glow::Program, String> {
    let program = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, src);
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            return Err(format!("ошибка шейдера: {}", gl.get_shader_info_log(shader)));
        }
        gl.attach_shader(program, shader);
        shaders.push(shader);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(format!("ошибка линковки: {}", gl.get_program_info_log(program)));
    }
    for shader in shaders {
        gl.detach_shader(program, shader);
        gl.delete_shader(shader);
    }
    Ok(program)
}

fn push_segment_quad(out: &mut Vec<f32>, a: DVec3, b: DVec3) {
    let (ax, ay, az) = (a.x as f32, a.y as f32, a.z as f32);
    let (bx, by, bz) = (b.x as f32, b.y as f32, b.z as f32);
    // 6 вершин (2 треугольника) на отрезок: a_pos(3), a_other(3), a_side(1).
    let verts = [
        [ax, ay, az, bx, by, bz, -1.0],
        [ax, ay, az, bx, by, bz, 1.0],
        [bx, by, bz, ax, ay, az, -1.0],
        [ax, ay, az, bx, by, bz, -1.0],
        [bx, by, bz, ax, ay, az, -1.0],
        [bx, by, bz, ax, ay, az, 1.0],
    ];
    for v in verts {
        out.extend_from_slice(&v);
    }
}

impl Renderer {
    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            let mesh_program = compile(gl, MESH_VS, MESH_FS)?;
            let mesh_u = MeshUniforms {
                view_proj: gl.get_uniform_location(mesh_program, "u_view_proj"),
                normal_mat: gl.get_uniform_location(mesh_program, "u_normal_mat"),
                face_flags: gl.get_uniform_location(mesh_program, "u_face_flags"),
                mat_tex: gl.get_uniform_location(mesh_program, "u_mat_tex"),
                alpha: gl.get_uniform_location(mesh_program, "u_alpha"),
                pass: gl.get_uniform_location(mesh_program, "u_pass"),
            };

            let edge_program = compile(gl, EDGE_VS, EDGE_FS)?;
            let edge_u = EdgeUniforms {
                view_proj: gl.get_uniform_location(edge_program, "u_view_proj"),
                color: gl.get_uniform_location(edge_program, "u_color"),
            };

            let hl_edge_program = compile(gl, HL_EDGE_VS, EDGE_FS)?;
            let hl_edge_u = HlEdgeUniforms {
                view_proj: gl.get_uniform_location(hl_edge_program, "u_view_proj"),
                viewport: gl.get_uniform_location(hl_edge_program, "u_viewport"),
                half_width: gl.get_uniform_location(hl_edge_program, "u_half_width"),
                color: gl.get_uniform_location(hl_edge_program, "u_color"),
            };

            let image_program = compile(gl, IMG_VS, IMG_FS)?;
            let image_u = ImageUniforms {
                view_proj: gl.get_uniform_location(image_program, "u_view_proj"),
                tex: gl.get_uniform_location(image_program, "u_tex"),
                alpha: gl.get_uniform_location(image_program, "u_alpha"),
            };

            let mesh_vao = gl.create_vertex_array()?;
            let mesh_vbo = gl.create_buffer()?;
            let mesh_ibo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(mesh_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(mesh_vbo));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(mesh_ibo));
            let stride = 7 * 4;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, stride, 12);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 1, glow::FLOAT, false, stride, 24);
            let color_vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(color_vbo));
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 4, glow::FLOAT, false, 16, 0);

            let face_flags_tex = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(face_flags_tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            let zero = [0u8; 256];
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R8 as i32,
                256,
                1,
                0,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&zero)),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);

            let mat_tex = gl.create_texture()?;
            let atlas = crate::textures::build_material_atlas();
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, Some(mat_tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_3d(
                glow::TEXTURE_2D_ARRAY,
                0,
                glow::RGBA8 as i32,
                crate::textures::TEX_SIZE as i32,
                crate::textures::TEX_SIZE as i32,
                crate::textures::MAT_LAYERS as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&atlas)),
            );
            gl.generate_mipmap(glow::TEXTURE_2D_ARRAY);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR_MIPMAP_LINEAR as i32,
            );
            gl.tex_parameter_i32(glow::TEXTURE_2D_ARRAY, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D_ARRAY, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D_ARRAY, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);

            let edge_vao = gl.create_vertex_array()?;
            let edge_vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(edge_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(edge_vbo));
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 12, 0);

            let hl_edge_vao = gl.create_vertex_array()?;
            let hl_edge_vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(hl_edge_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(hl_edge_vbo));
            let hl_stride = 7 * 4;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, hl_stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, hl_stride, 12);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 1, glow::FLOAT, false, hl_stride, 24);

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);

            Ok(Self {
                mesh_program,
                mesh_u,
                edge_program,
                edge_u,
                hl_edge_program,
                hl_edge_u,
                image_program,
                image_u,
                mesh_vao,
                mesh_vbo,
                mesh_ibo,
                color_vbo,
                face_flags_tex,
                mat_tex,
                face_count: 0,
                cached_hover_face: None,
                cached_selected_faces: Vec::new(),
                cached_feature_faces: (Vec::new(), false),
                edge_vao,
                edge_vbo,
                hl_edge_vao,
                hl_edge_vbo,
                hl_selected_verts: 0,
                hl_hover_verts: 0,
                cached_hover_edge: None,
                cached_selected_edges: Vec::new(),
                hl_mesh_gen: 0,
                mesh_gen: 0,
                index_count: 0,
                edge_vertex_count: 0,
                has_glass: false,
                images: Vec::new(),
            })
        }
    }

    pub fn upload(&mut self, gl: &glow::Context, mesh: &RenderMesh) {
        unsafe {
            gl.bind_vertex_array(Some(self.mesh_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.mesh_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&mesh.vertices), glow::STATIC_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.mesh_ibo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                as_bytes(&mesh.indices),
                glow::STATIC_DRAW,
            );
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.edge_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&mesh.edge_lines), glow::STATIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        self.index_count = mesh.indices.len() as i32;
        self.edge_vertex_count = (mesh.edge_lines.len() / 3) as i32;
        self.face_count = mesh.faces.len();
        self.mesh_gen = self.mesh_gen.wrapping_add(1);
        self.cached_hover_face = Some(usize::MAX);
        self.cached_selected_faces.clear();
        self.hl_selected_verts = 0;
        self.hl_hover_verts = 0;
        self.cached_hover_edge = None;
        self.cached_selected_edges.clear();
    }

    /// Обновляет на видеокарте подсветку граней (боковые поверхности бобышки/выреза, наведение и выделение).
    pub fn sync_face_highlights(
        &mut self,
        gl: &glow::Context,
        hover: Option<usize>,
        selected: &[usize],
        feature_faces: (&[usize], bool),
    ) {
        if self.face_count == 0 {
            return;
        }
        if self.cached_hover_face == hover
            && self.cached_selected_faces == selected
            && self.cached_feature_faces.0 == feature_faces.0
            && (feature_faces.0.is_empty() || self.cached_feature_faces.1 == feature_faces.1)
        {
            return;
        }
        self.cached_hover_face = hover;
        self.cached_selected_faces.clear();
        self.cached_selected_faces.extend_from_slice(selected);
        self.cached_feature_faces.0.clear();
        self.cached_feature_faces.0.extend_from_slice(feature_faces.0);
        self.cached_feature_faces.1 = feature_faces.1;

        let rows = (self.face_count + 255) / 256;
        let mut flags = vec![0u8; rows * 256];
        let feature_tag = if feature_faces.1 { 192 } else { 64 };
        for &f in feature_faces.0 {
            if f < self.face_count {
                flags[f] = feature_tag;
            }
        }
        if let Some(h) = hover {
            if h < self.face_count {
                flags[h] = 128;
            }
        }
        for &s in selected {
            if s < self.face_count {
                flags[s] = 255;
            }
        }
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.face_flags_tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R8 as i32,
                256,
                rows as i32,
                0,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&flags)),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    /// Обновляет на видеокарте геометрию подсвеченных и выбранных рёбер, только если выбор изменился.
    pub fn sync_edge_highlights(
        &mut self,
        gl: &glow::Context,
        mesh: &RenderMesh,
        hover: Option<usize>,
        selected: &[usize],
    ) {
        if self.hl_mesh_gen == self.mesh_gen
            && self.cached_hover_edge == hover
            && self.cached_selected_edges == selected
        {
            return;
        }
        self.hl_mesh_gen = self.mesh_gen;
        self.cached_hover_edge = hover;
        self.cached_selected_edges.clear();
        self.cached_selected_edges.extend_from_slice(selected);

        let mut data: Vec<f32> = Vec::new();
        for &ei in selected {
            if let Some(edge) = mesh.edges.get(ei) {
                for w in edge.points.windows(2) {
                    push_segment_quad(&mut data, w[0], w[1]);
                }
            }
        }
        let sel_verts = (data.len() / 7) as i32;
        if let Some(ei) = hover {
            if let Some(edge) = mesh.edges.get(ei) {
                for w in edge.points.windows(2) {
                    push_segment_quad(&mut data, w[0], w[1]);
                }
            }
        }
        let total_verts = (data.len() / 7) as i32;
        self.hl_selected_verts = sel_verts;
        self.hl_hover_verts = total_verts - sel_verts;

        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.hl_edge_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&data), glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
    }

    /// Заменяет картинки-подложки сцены (старые текстуры освобождаются).
    pub fn set_images(&mut self, gl: &glow::Context, items: &[ImageItem]) {
        unsafe {
            for img in self.images.drain(..) {
                gl.delete_texture(img.texture);
                gl.delete_buffer(img.vbo);
                gl.delete_vertex_array(img.vao);
            }
            for item in items {
                let (Ok(vao), Ok(vbo), Ok(texture)) = (gl.create_vertex_array(), gl.create_buffer(), gl.create_texture())
                else {
                    continue;
                };
                // Позиция (3) и координаты текстуры (2) на вершину; обход: веер из четырёх вершин.
                let uv = [[0.0f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
                let mut data: Vec<f32> = Vec::with_capacity(20);
                for (c, t) in item.corners.iter().zip(uv) {
                    data.extend_from_slice(c);
                    data.extend_from_slice(&t);
                }
                gl.bind_vertex_array(Some(vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&data), glow::STATIC_DRAW);
                gl.enable_vertex_attrib_array(0);
                gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 20, 0);
                gl.enable_vertex_attrib_array(1);
                gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, 20, 12);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    item.size.0 as i32,
                    item.size.1 as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(item.rgba.as_slice())),
                );
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                self.images.push(GlImage { vao, vbo, texture, alpha: item.alpha });
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
    }

    /// Цвета вершин: по четыре числа на вершину (r, g, b, упакованный материал и свечение), в том же порядке, что и в сетке.
    pub fn upload_colors(&mut self, gl: &glow::Context, colors: &[f32]) {
        self.has_glass = colors.chunks_exact(4).any(|c| {
            let m = (c[3].round() as i32) % 100;
            m == 2 || m == 10
        });
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.color_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(colors), glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
    }

    pub fn paint(&self, gl: &glow::Context, p: &DrawParams) {
        if self.index_count == 0 {
            return;
        }
        unsafe {
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.depth_mask(true);
            gl.clear_depth_f32(1.0);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);

            // Грани чуть отодвигаем вглубь, чтобы рёбра рисовались поверх без мерцания.
            gl.enable(glow::POLYGON_OFFSET_FILL);
            gl.polygon_offset(1.0, 1.0);
            gl.use_program(Some(self.mesh_program));
            gl.uniform_matrix_4_f32_slice(self.mesh_u.view_proj.as_ref(), false, &p.view_proj);
            gl.uniform_matrix_3_f32_slice(self.mesh_u.normal_mat.as_ref(), false, &p.normal_mat);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.face_flags_tex));
            gl.uniform_1_i32(self.mesh_u.face_flags.as_ref(), 1);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, Some(self.mat_tex));
            gl.uniform_1_i32(self.mesh_u.mat_tex.as_ref(), 2);
            let xray = p.mode == RenderMode::XRay;
            gl.uniform_1_f32(self.mesh_u.alpha.as_ref(), if xray { 0.28 } else { 1.0 });
            gl.uniform_1_f32(self.mesh_u.pass.as_ref(), if xray { -1.0 } else { 0.0 });
            gl.bind_vertex_array(Some(self.mesh_vao));
            if xray {
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.depth_mask(false);
            }
            // «Скрытые линии»: грани пишут только глубину — цвета не видно, но рёбра за ними пропадают.
            if p.mode == RenderMode::HiddenLines {
                gl.color_mask(false, false, false, false);
            }
            if p.mode != RenderMode::Wireframe {
                gl.draw_elements(glow::TRIANGLES, self.index_count, glow::UNSIGNED_INT, 0);
            }
            // Стекло — вторым проходом, с прозрачностью и без записи глубины.
            if self.has_glass && !xray && matches!(p.mode, RenderMode::Solid | RenderMode::SolidNoEdges) {
                gl.uniform_1_f32(self.mesh_u.pass.as_ref(), 1.0);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.depth_mask(false);
                gl.draw_elements(glow::TRIANGLES, self.index_count, glow::UNSIGNED_INT, 0);
                gl.disable(glow::BLEND);
                gl.depth_mask(true);
            }
            if p.mode == RenderMode::HiddenLines {
                gl.color_mask(true, true, true, true);
            }
            if xray {
                gl.disable(glow::BLEND);
                gl.depth_mask(true);
            }
            gl.disable(glow::POLYGON_OFFSET_FILL);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);

            // Картинки-подложки: после тела, с проверкой глубины (ближняя часть детали закрывает рисунок).
            if !self.images.is_empty() {
                gl.use_program(Some(self.image_program));
                gl.uniform_matrix_4_f32_slice(self.image_u.view_proj.as_ref(), false, &p.view_proj);
                gl.uniform_1_i32(self.image_u.tex.as_ref(), 0);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.depth_mask(false);
                gl.enable(glow::POLYGON_OFFSET_FILL);
                gl.polygon_offset(-2.0, -2.0);
                gl.active_texture(glow::TEXTURE0);
                for img in &self.images {
                    gl.uniform_1_f32(self.image_u.alpha.as_ref(), img.alpha);
                    gl.bind_texture(glow::TEXTURE_2D, Some(img.texture));
                    gl.bind_vertex_array(Some(img.vao));
                    gl.draw_arrays(glow::TRIANGLE_FAN, 0, 4);
                }
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.disable(glow::POLYGON_OFFSET_FILL);
                gl.disable(glow::BLEND);
                gl.depth_mask(true);
            }

            if p.mode != RenderMode::SolidNoEdges {
                gl.use_program(Some(self.edge_program));
                gl.uniform_matrix_4_f32_slice(self.edge_u.view_proj.as_ref(), false, &p.view_proj);
                gl.uniform_4_f32(self.edge_u.color.as_ref(), 0.07, 0.08, 0.10, 1.0);
                gl.bind_vertex_array(Some(self.edge_vao));
                gl.draw_arrays(glow::LINES, 0, self.edge_vertex_count);
            }

            // Выделенные и наведённые рёбра рисуются на GPU с тестом глубины.
            if self.hl_selected_verts > 0 || self.hl_hover_verts > 0 {
                gl.use_program(Some(self.hl_edge_program));
                gl.uniform_matrix_4_f32_slice(self.hl_edge_u.view_proj.as_ref(), false, &p.view_proj);
                gl.uniform_2_f32(self.hl_edge_u.viewport.as_ref(), p.viewport[0].max(1.0), p.viewport[1].max(1.0));
                gl.uniform_1_f32(self.hl_edge_u.half_width.as_ref(), 1.5);
                gl.bind_vertex_array(Some(self.hl_edge_vao));
                if self.hl_selected_verts > 0 {
                    gl.uniform_4_f32(self.hl_edge_u.color.as_ref(), 60.0 / 255.0, 160.0 / 255.0, 1.0, 1.0);
                    gl.draw_arrays(glow::TRIANGLES, 0, self.hl_selected_verts);
                }
                if self.hl_hover_verts > 0 {
                    gl.uniform_4_f32(self.hl_edge_u.color.as_ref(), 1.0, 185.0 / 255.0, 70.0 / 255.0, 1.0);
                    gl.draw_arrays(glow::TRIANGLES, self.hl_selected_verts, self.hl_hover_verts);
                }
            }

            gl.bind_vertex_array(None);
            gl.use_program(None);
            gl.disable(glow::DEPTH_TEST);
            gl.enable(glow::BLEND);
        }
    }
}
