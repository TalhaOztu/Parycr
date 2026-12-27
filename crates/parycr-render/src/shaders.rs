//! GPU YUV->RGB conversion, scaling (Bilinear, Bicubic Catmull-Rom, Lanczos3),
//! and AMD FidelityFX CAS shaders in WGSL and GLSL (330 core / ES 3.00),
//! plus 16-byte-aligned uniform layouts shared with the CPU reference pipeline.

use std::mem;

use parycr_decoder::{ColorInfo, PixelFormat};
use parycr_protocol::{ColorMatrix, ColorRange};

use crate::ScalerMode;

/// 16-byte-aligned uniform buffer for the YUV->RGB + scaling pass.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleUniforms {
    /// Source luma texture dimensions `(width, height)` in texels.
    pub src_size: [f32; 2],
    /// Inverse source luma texture dimensions `(1.0 / width, 1.0 / height)`.
    pub inv_src_size: [f32; 2],
    /// Output viewport dimensions `(width, height)` in pixels.
    pub dst_size: [f32; 2],
    /// Inverse output viewport dimensions `(1.0 / width, 1.0 / height)`.
    pub inv_dst_size: [f32; 2],
    /// `0` = NV12 (`R8Unorm` Y + `Rg8Unorm` UV), `1` = YUV420p (`R8Unorm` Y + U + V).
    pub pixel_format: u32,
    /// `0` = BT.709, `1` = BT.601.
    pub color_matrix: u32,
    /// `0` = Limited range (16..235 / 16..240), `1` = Full range (0..255).
    pub color_range: u32,
    /// `0` = Bilinear, `1` = Bicubic (Catmull-Rom 4x4), `2` = Lanczos3 (6x6 anti-ringing).
    pub scaler_mode: u32,
    /// Clockwise quarter-turn rotation (`0..=3`).
    pub rotation: u32,
    /// Explicit padding to maintain 16-byte alignment (total size: 64 bytes).
    pub _pad: [u32; 3],
}

impl ScaleUniforms {
    /// Byte length of [`ScaleUniforms`].
    pub const SIZE_BYTES: usize = 64;

    /// Builds a uniform block from frame metadata and target viewport size.
    pub fn new(
        src_size: (u32, u32),
        dst_size: (u32, u32),
        format: PixelFormat,
        color: ColorInfo,
        scaler: ScalerMode,
        rotation: u8,
    ) -> Self {
        let sw = src_size.0.max(1) as f32;
        let sh = src_size.1.max(1) as f32;
        let dw = dst_size.0.max(1) as f32;
        let dh = dst_size.1.max(1) as f32;
        Self {
            src_size: [sw, sh],
            inv_src_size: [1.0 / sw, 1.0 / sh],
            dst_size: [dw, dh],
            inv_dst_size: [1.0 / dw, 1.0 / dh],
            pixel_format: match format {
                PixelFormat::Nv12 => 0,
                PixelFormat::Yuv420p => 1,
            },
            color_matrix: match color.matrix {
                ColorMatrix::Bt709 => 0,
                ColorMatrix::Bt601 => 1,
            },
            color_range: match color.range {
                ColorRange::Limited => 0,
                ColorRange::Full => 1,
            },
            scaler_mode: scaler.to_uniform_id(),
            rotation: (rotation % 4) as u32,
            _pad: [0; 3],
        }
    }

    /// Serializes the uniform struct in deterministic little-endian byte order.
    pub fn to_bytes(self) -> [u8; Self::SIZE_BYTES] {
        let mut out = [0u8; Self::SIZE_BYTES];
        out[0..4].copy_from_slice(&self.src_size[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.src_size[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.inv_src_size[0].to_le_bytes());
        out[12..16].copy_from_slice(&self.inv_src_size[1].to_le_bytes());
        out[16..20].copy_from_slice(&self.dst_size[0].to_le_bytes());
        out[20..24].copy_from_slice(&self.dst_size[1].to_le_bytes());
        out[24..28].copy_from_slice(&self.inv_dst_size[0].to_le_bytes());
        out[28..32].copy_from_slice(&self.inv_dst_size[1].to_le_bytes());
        out[32..36].copy_from_slice(&self.pixel_format.to_le_bytes());
        out[36..40].copy_from_slice(&self.color_matrix.to_le_bytes());
        out[40..44].copy_from_slice(&self.color_range.to_le_bytes());
        out[44..48].copy_from_slice(&self.scaler_mode.to_le_bytes());
        out[48..52].copy_from_slice(&self.rotation.to_le_bytes());
        out[52..56].copy_from_slice(&self._pad[0].to_le_bytes());
        out[56..60].copy_from_slice(&self._pad[1].to_le_bytes());
        out[60..64].copy_from_slice(&self._pad[2].to_le_bytes());
        out
    }
}

/// 16-byte-aligned uniform buffer for the AMD FidelityFX CAS pass.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CasUniforms {
    /// Inverse RGB texture dimensions `(1.0 / width, 1.0 / height)`.
    pub inv_src_size: [f32; 2],
    /// Sharpening strength clamped to `0.0..=1.0`.
    pub sharpness: f32,
    /// Explicit padding to maintain 16-byte alignment (total size: 16 bytes).
    pub _pad: f32,
}

impl CasUniforms {
    /// Byte length of [`CasUniforms`].
    pub const SIZE_BYTES: usize = 16;

    /// Builds a CAS uniform block with `sharpness` clamped to `0.0..=1.0`.
    pub fn new(width: u32, height: u32, sharpness: f32) -> Self {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        Self {
            inv_src_size: [1.0 / w, 1.0 / h],
            sharpness: sharpness.clamp(0.0, 1.0),
            _pad: 0.0,
        }
    }

    /// Serializes the uniform struct in deterministic little-endian byte order.
    pub fn to_bytes(self) -> [u8; Self::SIZE_BYTES] {
        let mut out = [0u8; Self::SIZE_BYTES];
        out[0..4].copy_from_slice(&self.inv_src_size[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.inv_src_size[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.sharpness.to_le_bytes());
        out[12..16].copy_from_slice(&self._pad.to_le_bytes());
        out
    }
}

const _: () = assert!(mem::size_of::<ScaleUniforms>() == ScaleUniforms::SIZE_BYTES);
const _: () = assert!(mem::size_of::<ScaleUniforms>() % 16 == 0);
const _: () = assert!(mem::align_of::<ScaleUniforms>() == 16);
const _: () = assert!(mem::size_of::<CasUniforms>() == CasUniforms::SIZE_BYTES);
const _: () = assert!(mem::size_of::<CasUniforms>() % 16 == 0);
const _: () = assert!(mem::align_of::<CasUniforms>() == 16);

/// WGSL shader performing direct GPU NV12/YUV420p -> RGB conversion with
/// selectable Bilinear, Bicubic (Catmull-Rom 4x4), and Lanczos3 (6x6 anti-ringing) filtering.
pub const YUV_SCALE_WGSL: &str = r#"
struct ScaleUniforms {
    src_size: vec2<f32>,
    inv_src_size: vec2<f32>,
    dst_size: vec2<f32>,
    inv_dst_size: vec2<f32>,
    pixel_format: u32, // 0 = NV12, 1 = YUV420p
    color_matrix: u32, // 0 = BT.709, 1 = BT.601
    color_range: u32,  // 0 = Limited, 1 = Full
    scaler_mode: u32,  // 0 = Bilinear, 1 = Bicubic, 2 = Lanczos3
    rotation: u32,     // 0 = 0, 1 = 90 CW, 2 = 180, 3 = 270 CW
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> params: ScaleUniforms;
@group(0) @binding(1) var tex_sampler: sampler;
@group(0) @binding(2) var tex_y: texture_2d<f32>;
@group(0) @binding(3) var tex_u_or_uv: texture_2d<f32>;
@group(0) @binding(4) var tex_v: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: VsOut;
    out.pos = vec4<f32>(positions[vid], 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

fn rotate_uv(uv: vec2<f32>, rotation: u32) -> vec2<f32> {
    if (rotation == 1u) {
        return vec2<f32>(uv.y, 1.0 - uv.x);
    } else if (rotation == 2u) {
        return vec2<f32>(1.0 - uv.x, 1.0 - uv.y);
    } else if (rotation == 3u) {
        return vec2<f32>(1.0 - uv.y, uv.x);
    }
    return uv;
}

fn catmull_rom(x: f32) -> f32 {
    let t = abs(x);
    if (t < 1.0) {
        return 1.5 * t * t * t - 2.5 * t * t + 1.0;
    } else if (t < 2.0) {
        return -0.5 * t * t * t + 2.5 * t * t - 4.0 * t + 2.0;
    }
    return 0.0;
}

fn sinc(x: f32) -> f32 {
    let ax = abs(x);
    if (ax < 1e-6) {
        return 1.0;
    }
    let px = 3.14159265358979323846 * ax;
    return sin(px) / px;
}

fn lanczos3(x: f32) -> f32 {
    let ax = abs(x);
    if (ax >= 3.0) {
        return 0.0;
    }
    return sinc(ax) * sinc(ax / 3.0);
}

fn load_clamped(tex: texture_2d<f32>, coord: vec2<i32>, max_xy: vec2<i32>) -> vec2<f32> {
    let c = clamp(coord, vec2<i32>(0, 0), max_xy);
    return textureLoad(tex, c, 0).rg;
}

fn sample_bicubic_rg(tex: texture_2d<f32>, uv: vec2<f32>) -> vec2<f32> {
    let dims_u = textureDimensions(tex, 0);
    let dims = vec2<f32>(f32(dims_u.x), f32(dims_u.y));
    let max_xy = vec2<i32>(i32(dims_u.x) - 1, i32(dims_u.y) - 1);
    let pos = uv * dims - vec2<f32>(0.5, 0.5);
    let base = vec2<i32>(floor(pos));
    let frac = pos - vec2<f32>(floor(pos));

    var sum = vec2<f32>(0.0, 0.0);
    var wsum = 0.0;
    for (var j: i32 = -1; j <= 2; j = j + 1) {
        let wy = catmull_rom(f32(j) - frac.y);
        for (var i: i32 = -1; i <= 2; i = i + 1) {
            let wx = catmull_rom(f32(i) - frac.x);
            let w = wx * wy;
            sum = sum + load_clamped(tex, base + vec2<i32>(i, j), max_xy) * w;
            wsum = wsum + w;
        }
    }
    return sum / max(wsum, 1e-6);
}

fn sample_lanczos3_rg(tex: texture_2d<f32>, uv: vec2<f32>) -> vec2<f32> {
    let dims_u = textureDimensions(tex, 0);
    let dims = vec2<f32>(f32(dims_u.x), f32(dims_u.y));
    let max_xy = vec2<i32>(i32(dims_u.x) - 1, i32(dims_u.y) - 1);
    let pos = uv * dims - vec2<f32>(0.5, 0.5);
    let base = vec2<i32>(floor(pos));
    let frac = pos - vec2<f32>(floor(pos));

    // Local 2x2 neighborhood bounds for anti-ringing clamping.
    let s00 = load_clamped(tex, base + vec2<i32>(0, 0), max_xy);
    let s10 = load_clamped(tex, base + vec2<i32>(1, 0), max_xy);
    let s01 = load_clamped(tex, base + vec2<i32>(0, 1), max_xy);
    let s11 = load_clamped(tex, base + vec2<i32>(1, 1), max_xy);
    let local_min = min(min(s00, s10), min(s01, s11));
    let local_max = max(max(s00, s10), max(s01, s11));

    var sum = vec2<f32>(0.0, 0.0);
    var wsum = 0.0;
    for (var j: i32 = -2; j <= 3; j = j + 1) {
        let wy = lanczos3(f32(j) - frac.y);
        for (var i: i32 = -2; i <= 3; i = i + 1) {
            let wx = lanczos3(f32(i) - frac.x);
            let w = wx * wy;
            sum = sum + load_clamped(tex, base + vec2<i32>(i, j), max_xy) * w;
            wsum = wsum + w;
        }
    }
    return clamp(sum / max(wsum, 1e-6), local_min, local_max);
}

fn sample_plane_rg(tex: texture_2d<f32>, uv: vec2<f32>, mode: u32) -> vec2<f32> {
    if (mode == 1u) {
        return sample_bicubic_rg(tex, uv);
    } else if (mode == 2u) {
        return sample_lanczos3_rg(tex, uv);
    }
    return textureSampleLevel(tex, tex_sampler, uv, 0.0).rg;
}

fn yuv_to_rgb(y_n: f32, u_n: f32, v_n: f32, matrix: u32, range: u32) -> vec3<f32> {
    var y = y_n;
    var u = u_n - (128.0 / 255.0);
    var v = v_n - (128.0 / 255.0);
    if (range == 0u) {
        y = (y_n - (16.0 / 255.0)) * (255.0 / 219.0);
        u = (u_n - (128.0 / 255.0)) * (255.0 / 224.0);
        v = (v_n - (128.0 / 255.0)) * (255.0 / 224.0);
    }

    var r = 0.0;
    var g = 0.0;
    var b = 0.0;
    if (matrix == 1u) {
        // BT.601
        r = y + 1.402 * v;
        g = y - 0.34413629 * u - 0.71413629 * v;
        b = y + 1.772 * u;
    } else {
        // BT.709
        r = y + 1.5748 * v;
        g = y - 0.18732427 * u - 0.46812427 * v;
        b = y + 1.8556 * u;
    }
    return clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = rotate_uv(clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0)), params.rotation);
    let y = sample_plane_rg(tex_y, uv, params.scaler_mode).x;
    var u = 0.5;
    var v = 0.5;
    if (params.pixel_format == 0u) {
        let chroma = sample_plane_rg(tex_u_or_uv, uv, params.scaler_mode);
        u = chroma.x;
        v = chroma.y;
    } else {
        u = sample_plane_rg(tex_u_or_uv, uv, params.scaler_mode).x;
        v = sample_plane_rg(tex_v, uv, params.scaler_mode).x;
    }
    let rgb = yuv_to_rgb(y, u, v, params.color_matrix, params.color_range);
    return vec4<f32>(rgb, 1.0);
}
"#;

/// WGSL AMD FidelityFX CAS (Contrast Adaptive Sharpening) post-process shader.
pub const CAS_WGSL: &str = r#"
struct CasUniforms {
    inv_src_size: vec2<f32>,
    sharpness: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> cas: CasUniforms;
@group(0) @binding(1) var tex_sampler: sampler;
@group(0) @binding(2) var tex_rgb: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: VsOut;
    out.pos = vec4<f32>(positions[vid], 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

fn load_rgb(coord: vec2<i32>, max_xy: vec2<i32>) -> vec3<f32> {
    return textureLoad(tex_rgb, clamp(coord, vec2<i32>(0, 0), max_xy), 0).rgb;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let sharp = clamp(cas.sharpness, 0.0, 1.0);
    if (sharp <= 0.0) {
        return vec4<f32>(textureSampleLevel(tex_rgb, tex_sampler, in.uv, 0.0).rgb, 1.0);
    }

    let dims_u = textureDimensions(tex_rgb, 0);
    let max_xy = vec2<i32>(i32(dims_u.x) - 1, i32(dims_u.y) - 1);
    let p = vec2<i32>(clamp(floor(in.uv * vec2<f32>(f32(dims_u.x), f32(dims_u.y))), vec2<f32>(0.0), vec2<f32>(f32(max_xy.x), f32(max_xy.y))));

    let a = load_rgb(p + vec2<i32>(-1, -1), max_xy);
    let b = load_rgb(p + vec2<i32>( 0, -1), max_xy);
    let c = load_rgb(p + vec2<i32>( 1, -1), max_xy);
    let d = load_rgb(p + vec2<i32>(-1,  0), max_xy);
    let e = load_rgb(p, max_xy);
    let f = load_rgb(p + vec2<i32>( 1,  0), max_xy);
    let g = load_rgb(p + vec2<i32>(-1,  1), max_xy);
    let h = load_rgb(p + vec2<i32>( 0,  1), max_xy);
    let i = load_rgb(p + vec2<i32>( 1,  1), max_xy);

    let mn_cross = min(min(min(d, e), min(f, b)), h);
    let mn_box = min(mn_cross, min(min(a, c), min(g, i)));
    let mn_rgb = mn_cross + mn_box;

    let mx_cross = max(max(max(d, e), max(f, b)), h);
    let mx_box = max(mx_cross, max(max(a, c), max(g, i)));
    let mx_rgb = mx_cross + mx_box;

    let rcp_mx = vec3<f32>(1.0) / max(mx_rgb, vec3<f32>(1e-5));
    var amp = clamp(min(mn_rgb, vec3<f32>(2.0) - mx_rgb) * rcp_mx, vec3<f32>(0.0), vec3<f32>(1.0));
    amp = sqrt(amp);

    let peak = -1.0 / mix(8.0, 5.0, sharp);
    let w_rgb = amp * peak;
    let rcp_weight = vec3<f32>(1.0) / max(vec3<f32>(1.0) + 4.0 * w_rgb, vec3<f32>(1e-5));
    let out_rgb = clamp(((b + d + f + h) * w_rgb + e) * rcp_weight, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(out_rgb, 1.0);
}
"#;

const FULLSCREEN_VERT_BODY: &str = r#"
out vec2 v_uv;

void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_uv = vec2(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const FULLSCREEN_VERT_UPRIGHT_BODY: &str = r#"
out vec2 v_uv;

void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_uv = vec2(pos.x * 0.5 + 0.5, pos.y * 0.5 + 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const YUV_SCALE_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex_y;
uniform sampler2D u_tex_u_or_uv;
uniform sampler2D u_tex_v;
uniform int u_pixel_format; // 0 = NV12, 1 = YUV420p
uniform int u_color_matrix; // 0 = BT.709, 1 = BT.601
uniform int u_color_range;  // 0 = Limited, 1 = Full
uniform int u_scaler_mode;  // 0 = Bilinear, 1 = Bicubic, 2 = Lanczos3
uniform int u_rotation;     // 0 = 0, 1 = 90 CW, 2 = 180, 3 = 270 CW

vec2 rotate_uv(vec2 uv, int rotation) {
    if (rotation == 1) {
        return vec2(uv.y, 1.0 - uv.x);
    } else if (rotation == 2) {
        return vec2(1.0 - uv.x, 1.0 - uv.y);
    } else if (rotation == 3) {
        return vec2(1.0 - uv.y, uv.x);
    }
    return uv;
}

float catmull_rom(float x) {
    float t = abs(x);
    if (t < 1.0) {
        return 1.5 * t * t * t - 2.5 * t * t + 1.0;
    } else if (t < 2.0) {
        return -0.5 * t * t * t + 2.5 * t * t - 4.0 * t + 2.0;
    }
    return 0.0;
}

float sinc(float x) {
    float ax = abs(x);
    if (ax < 1e-6) {
        return 1.0;
    }
    float px = 3.14159265358979323846 * ax;
    return sin(px) / px;
}

float lanczos3(float x) {
    float ax = abs(x);
    if (ax >= 3.0) {
        return 0.0;
    }
    return sinc(ax) * sinc(ax / 3.0);
}

vec2 fetch_clamped(sampler2D tex, ivec2 coord, ivec2 max_xy) {
    return texelFetch(tex, clamp(coord, ivec2(0), max_xy), 0).rg;
}

vec2 sample_bicubic_rg(sampler2D tex, vec2 uv) {
    ivec2 dims_i = textureSize(tex, 0);
    vec2 dims = vec2(dims_i);
    ivec2 max_xy = dims_i - ivec2(1);
    vec2 pos = uv * dims - vec2(0.5);
    ivec2 base = ivec2(floor(pos));
    vec2 frac = pos - floor(pos);

    vec2 sum = vec2(0.0);
    float wsum = 0.0;
    for (int j = -1; j <= 2; ++j) {
        float wy = catmull_rom(float(j) - frac.y);
        for (int i = -1; i <= 2; ++i) {
            float wx = catmull_rom(float(i) - frac.x);
            float w = wx * wy;
            sum += fetch_clamped(tex, base + ivec2(i, j), max_xy) * w;
            wsum += w;
        }
    }
    return sum / max(wsum, 1e-6);
}

vec2 sample_lanczos3_rg(sampler2D tex, vec2 uv) {
    ivec2 dims_i = textureSize(tex, 0);
    vec2 dims = vec2(dims_i);
    ivec2 max_xy = dims_i - ivec2(1);
    vec2 pos = uv * dims - vec2(0.5);
    ivec2 base = ivec2(floor(pos));
    vec2 frac = pos - floor(pos);

    vec2 s00 = fetch_clamped(tex, base + ivec2(0, 0), max_xy);
    vec2 s10 = fetch_clamped(tex, base + ivec2(1, 0), max_xy);
    vec2 s01 = fetch_clamped(tex, base + ivec2(0, 1), max_xy);
    vec2 s11 = fetch_clamped(tex, base + ivec2(1, 1), max_xy);
    vec2 local_min = min(min(s00, s10), min(s01, s11));
    vec2 local_max = max(max(s00, s10), max(s01, s11));

    vec2 sum = vec2(0.0);
    float wsum = 0.0;
    for (int j = -2; j <= 3; ++j) {
        float wy = lanczos3(float(j) - frac.y);
        for (int i = -2; i <= 3; ++i) {
            float wx = lanczos3(float(i) - frac.x);
            float w = wx * wy;
            sum += fetch_clamped(tex, base + ivec2(i, j), max_xy) * w;
            wsum += w;
        }
    }
    return clamp(sum / max(wsum, 1e-6), local_min, local_max);
}

vec2 sample_plane_rg(sampler2D tex, vec2 uv, int mode) {
    if (mode == 1) {
        return sample_bicubic_rg(tex, uv);
    } else if (mode == 2) {
        return sample_lanczos3_rg(tex, uv);
    }
    return texture(tex, uv).rg;
}

vec3 yuv_to_rgb(float y_n, float u_n, float v_n, int matrix, int range) {
    float y = y_n;
    float u = u_n - (128.0 / 255.0);
    float v = v_n - (128.0 / 255.0);
    if (range == 0) {
        y = (y_n - (16.0 / 255.0)) * (255.0 / 219.0);
        u = (u_n - (128.0 / 255.0)) * (255.0 / 224.0);
        v = (v_n - (128.0 / 255.0)) * (255.0 / 224.0);
    }

    float r;
    float g;
    float b;
    if (matrix == 1) {
        // BT.601
        r = y + 1.402 * v;
        g = y - 0.34413629 * u - 0.71413629 * v;
        b = y + 1.772 * u;
    } else {
        // BT.709
        r = y + 1.5748 * v;
        g = y - 0.18732427 * u - 0.46812427 * v;
        b = y + 1.8556 * u;
    }
    return clamp(vec3(r, g, b), vec3(0.0), vec3(1.0));
}

void main() {
    vec2 uv = rotate_uv(clamp(v_uv, vec2(0.0), vec2(1.0)), u_rotation);
    float y = sample_plane_rg(u_tex_y, uv, u_scaler_mode).x;
    float u;
    float v;
    if (u_pixel_format == 0) {
        vec2 chroma = sample_plane_rg(u_tex_u_or_uv, uv, u_scaler_mode);
        u = chroma.x;
        v = chroma.y;
    } else {
        u = sample_plane_rg(u_tex_u_or_uv, uv, u_scaler_mode).x;
        v = sample_plane_rg(u_tex_v, uv, u_scaler_mode).x;
    }
    frag_color = vec4(yuv_to_rgb(y, u, v, u_color_matrix, u_color_range), 1.0);
}
"#;

const CAS_FRAG_BODY: &str = r#"
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex_rgb;
uniform float u_sharpness;

vec3 fetch_rgb(ivec2 coord, ivec2 max_xy) {
    return texelFetch(u_tex_rgb, clamp(coord, ivec2(0), max_xy), 0).rgb;
}

void main() {
    float sharp = clamp(u_sharpness, 0.0, 1.0);
    if (sharp <= 0.0) {
        frag_color = vec4(texture(u_tex_rgb, v_uv).rgb, 1.0);
        return;
    }

    ivec2 dims_i = textureSize(u_tex_rgb, 0);
    ivec2 max_xy = dims_i - ivec2(1);
    ivec2 p = ivec2(clamp(floor(v_uv * vec2(dims_i)), vec2(0.0), vec2(max_xy)));

    vec3 a = fetch_rgb(p + ivec2(-1, -1), max_xy);
    vec3 b = fetch_rgb(p + ivec2( 0, -1), max_xy);
    vec3 c = fetch_rgb(p + ivec2( 1, -1), max_xy);
    vec3 d = fetch_rgb(p + ivec2(-1,  0), max_xy);
    vec3 e = fetch_rgb(p, max_xy);
    vec3 f = fetch_rgb(p + ivec2( 1,  0), max_xy);
    vec3 g = fetch_rgb(p + ivec2(-1,  1), max_xy);
    vec3 h = fetch_rgb(p + ivec2( 0,  1), max_xy);
    vec3 i = fetch_rgb(p + ivec2( 1,  1), max_xy);

    vec3 mn_cross = min(min(min(d, e), min(f, b)), h);
    vec3 mn_box = min(mn_cross, min(min(a, c), min(g, i)));
    vec3 mn_rgb = mn_cross + mn_box;

    vec3 mx_cross = max(max(max(d, e), max(f, b)), h);
    vec3 mx_box = max(mx_cross, max(max(a, c), max(g, i)));
    vec3 mx_rgb = mx_cross + mx_box;

    vec3 rcp_mx = vec3(1.0) / max(mx_rgb, vec3(1e-5));
    vec3 amp = clamp(min(mn_rgb, vec3(2.0) - mx_rgb) * rcp_mx, vec3(0.0), vec3(1.0));
    amp = sqrt(amp);

    float peak = -1.0 / mix(8.0, 5.0, sharp);
    vec3 w_rgb = amp * peak;
    vec3 rcp_weight = vec3(1.0) / max(vec3(1.0) + 4.0 * w_rgb, vec3(1e-5));
    vec3 out_rgb = clamp(((b + d + f + h) * w_rgb + e) * rcp_weight, vec3(0.0), vec3(1.0));
    frag_color = vec4(out_rgb, 1.0);
}
"#;

/// GLSL 330 core fullscreen-triangle vertex shader.
pub const FULLSCREEN_VERT_GLSL: &str = r#"#version 330 core
out vec2 v_uv;

void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_uv = vec2(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

/// GLSL 330 core YUV->RGB + scaling fragment shader.
pub const YUV_SCALE_FRAG_GLSL: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex_y;
uniform sampler2D u_tex_u_or_uv;
uniform sampler2D u_tex_v;
uniform int u_pixel_format; // 0 = NV12, 1 = YUV420p
uniform int u_color_matrix; // 0 = BT.709, 1 = BT.601
uniform int u_color_range;  // 0 = Limited, 1 = Full
uniform int u_scaler_mode;  // 0 = Bilinear, 1 = Bicubic, 2 = Lanczos3
uniform int u_rotation;     // 0 = 0, 1 = 90 CW, 2 = 180, 3 = 270 CW

vec2 rotate_uv(vec2 uv, int rotation) {
    if (rotation == 1) {
        return vec2(uv.y, 1.0 - uv.x);
    } else if (rotation == 2) {
        return vec2(1.0 - uv.x, 1.0 - uv.y);
    } else if (rotation == 3) {
        return vec2(1.0 - uv.y, uv.x);
    }
    return uv;
}

float catmull_rom(float x) {
    float t = abs(x);
    if (t < 1.0) {
        return 1.5 * t * t * t - 2.5 * t * t + 1.0;
    } else if (t < 2.0) {
        return -0.5 * t * t * t + 2.5 * t * t - 4.0 * t + 2.0;
    }
    return 0.0;
}

float sinc(float x) {
    float ax = abs(x);
    if (ax < 1e-6) {
        return 1.0;
    }
    float px = 3.14159265358979323846 * ax;
    return sin(px) / px;
}

float lanczos3(float x) {
    float ax = abs(x);
    if (ax >= 3.0) {
        return 0.0;
    }
    return sinc(ax) * sinc(ax / 3.0);
}

vec2 fetch_clamped(sampler2D tex, ivec2 coord, ivec2 max_xy) {
    return texelFetch(tex, clamp(coord, ivec2(0), max_xy), 0).rg;
}

vec2 sample_bicubic_rg(sampler2D tex, vec2 uv) {
    ivec2 dims_i = textureSize(tex, 0);
    vec2 dims = vec2(dims_i);
    ivec2 max_xy = dims_i - ivec2(1);
    vec2 pos = uv * dims - vec2(0.5);
    ivec2 base = ivec2(floor(pos));
    vec2 frac = pos - floor(pos);

    vec2 sum = vec2(0.0);
    float wsum = 0.0;
    for (int j = -1; j <= 2; ++j) {
        float wy = catmull_rom(float(j) - frac.y);
        for (int i = -1; i <= 2; ++i) {
            float wx = catmull_rom(float(i) - frac.x);
            float w = wx * wy;
            sum += fetch_clamped(tex, base + ivec2(i, j), max_xy) * w;
            wsum += w;
        }
    }
    return sum / max(wsum, 1e-6);
}

vec2 sample_lanczos3_rg(sampler2D tex, vec2 uv) {
    ivec2 dims_i = textureSize(tex, 0);
    vec2 dims = vec2(dims_i);
    ivec2 max_xy = dims_i - ivec2(1);
    vec2 pos = uv * dims - vec2(0.5);
    ivec2 base = ivec2(floor(pos));
    vec2 frac = pos - floor(pos);

    vec2 s00 = fetch_clamped(tex, base + ivec2(0, 0), max_xy);
    vec2 s10 = fetch_clamped(tex, base + ivec2(1, 0), max_xy);
    vec2 s01 = fetch_clamped(tex, base + ivec2(0, 1), max_xy);
    vec2 s11 = fetch_clamped(tex, base + ivec2(1, 1), max_xy);
    vec2 local_min = min(min(s00, s10), min(s01, s11));
    vec2 local_max = max(max(s00, s10), max(s01, s11));

    vec2 sum = vec2(0.0);
    float wsum = 0.0;
    for (int j = -2; j <= 3; ++j) {
        float wy = lanczos3(float(j) - frac.y);
        for (int i = -2; i <= 3; ++i) {
            float wx = lanczos3(float(i) - frac.x);
            float w = wx * wy;
            sum += fetch_clamped(tex, base + ivec2(i, j), max_xy) * w;
            wsum += w;
        }
    }
    return clamp(sum / max(wsum, 1e-6), local_min, local_max);
}

vec2 sample_plane_rg(sampler2D tex, vec2 uv, int mode) {
    if (mode == 1) {
        return sample_bicubic_rg(tex, uv);
    } else if (mode == 2) {
        return sample_lanczos3_rg(tex, uv);
    }
    return texture(tex, uv).rg;
}

vec3 yuv_to_rgb(float y_n, float u_n, float v_n, int matrix, int range) {
    float y = y_n;
    float u = u_n - (128.0 / 255.0);
    float v = v_n - (128.0 / 255.0);
    if (range == 0) {
        y = (y_n - (16.0 / 255.0)) * (255.0 / 219.0);
        u = (u_n - (128.0 / 255.0)) * (255.0 / 224.0);
        v = (v_n - (128.0 / 255.0)) * (255.0 / 224.0);
    }

    float r;
    float g;
    float b;
    if (matrix == 1) {
        // BT.601
        r = y + 1.402 * v;
        g = y - 0.34413629 * u - 0.71413629 * v;
        b = y + 1.772 * u;
    } else {
        // BT.709
        r = y + 1.5748 * v;
        g = y - 0.18732427 * u - 0.46812427 * v;
        b = y + 1.8556 * u;
    }
    return clamp(vec3(r, g, b), vec3(0.0), vec3(1.0));
}

void main() {
    vec2 uv = rotate_uv(clamp(v_uv, vec2(0.0), vec2(1.0)), u_rotation);
    float y = sample_plane_rg(u_tex_y, uv, u_scaler_mode).x;
    float u;
    float v;
    if (u_pixel_format == 0) {
        vec2 chroma = sample_plane_rg(u_tex_u_or_uv, uv, u_scaler_mode);
        u = chroma.x;
        v = chroma.y;
    } else {
        u = sample_plane_rg(u_tex_u_or_uv, uv, u_scaler_mode).x;
        v = sample_plane_rg(u_tex_v, uv, u_scaler_mode).x;
    }
    frag_color = vec4(yuv_to_rgb(y, u, v, u_color_matrix, u_color_range), 1.0);
}
"#;

/// GLSL 330 core AMD FidelityFX CAS sharpening fragment shader.
pub const CAS_FRAG_GLSL: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex_rgb;
uniform float u_sharpness;

vec3 fetch_rgb(ivec2 coord, ivec2 max_xy) {
    return texelFetch(u_tex_rgb, clamp(coord, ivec2(0), max_xy), 0).rgb;
}

void main() {
    float sharp = clamp(u_sharpness, 0.0, 1.0);
    if (sharp <= 0.0) {
        frag_color = vec4(texture(u_tex_rgb, v_uv).rgb, 1.0);
        return;
    }

    ivec2 dims_i = textureSize(u_tex_rgb, 0);
    ivec2 max_xy = dims_i - ivec2(1);
    ivec2 p = ivec2(clamp(floor(v_uv * vec2(dims_i)), vec2(0.0), vec2(max_xy)));

    vec3 a = fetch_rgb(p + ivec2(-1, -1), max_xy);
    vec3 b = fetch_rgb(p + ivec2( 0, -1), max_xy);
    vec3 c = fetch_rgb(p + ivec2( 1, -1), max_xy);
    vec3 d = fetch_rgb(p + ivec2(-1,  0), max_xy);
    vec3 e = fetch_rgb(p, max_xy);
    vec3 f = fetch_rgb(p + ivec2( 1,  0), max_xy);
    vec3 g = fetch_rgb(p + ivec2(-1,  1), max_xy);
    vec3 h = fetch_rgb(p + ivec2( 0,  1), max_xy);
    vec3 i = fetch_rgb(p + ivec2( 1,  1), max_xy);

    vec3 mn_cross = min(min(min(d, e), min(f, b)), h);
    vec3 mn_box = min(mn_cross, min(min(a, c), min(g, i)));
    vec3 mn_rgb = mn_cross + mn_box;

    vec3 mx_cross = max(max(max(d, e), max(f, b)), h);
    vec3 mx_box = max(mx_cross, max(max(a, c), max(g, i)));
    vec3 mx_rgb = mx_cross + mx_box;

    vec3 rcp_mx = vec3(1.0) / max(mx_rgb, vec3(1e-5));
    vec3 amp = clamp(min(mn_rgb, vec3(2.0) - mx_rgb) * rcp_mx, vec3(0.0), vec3(1.0));
    amp = sqrt(amp);

    float peak = -1.0 / mix(8.0, 5.0, sharp);
    vec3 w_rgb = amp * peak;
    vec3 rcp_weight = vec3(1.0) / max(vec3(1.0) + 4.0 * w_rgb, vec3(1e-5));
    vec3 out_rgb = clamp(((b + d + f + h) * w_rgb + e) * rcp_weight, vec3(0.0), vec3(1.0));
    frag_color = vec4(out_rgb, 1.0);
}
"#;

/// Formats the fullscreen vertex shader for either desktop GLSL 330 core or OpenGL ES 3.00.
pub fn fullscreen_vert_glsl(es: bool) -> String {
    if es {
        format!("#version 300 es\n{FULLSCREEN_VERT_BODY}")
    } else {
        format!("#version 330 core\n{FULLSCREEN_VERT_BODY}")
    }
}

/// Formats the upright (non-Y-flipped) fullscreen vertex shader for post-process FBO passes.
pub fn fullscreen_vert_upright_glsl(es: bool) -> String {
    if es {
        format!("#version 300 es\n{FULLSCREEN_VERT_UPRIGHT_BODY}")
    } else {
        format!("#version 330 core\n{FULLSCREEN_VERT_UPRIGHT_BODY}")
    }
}

/// Formats the YUV->RGB + scaling fragment shader for either GLSL 330 core or OpenGL ES 3.00.
pub fn yuv_scale_frag_glsl(es: bool) -> String {
    if es {
        format!("#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler2D;\n{YUV_SCALE_FRAG_BODY}")
    } else {
        format!("#version 330 core\n{YUV_SCALE_FRAG_BODY}")
    }
}

/// Formats the AMD FidelityFX CAS fragment shader for either GLSL 330 core or OpenGL ES 3.00.
pub fn cas_frag_glsl(es: bool) -> String {
    if es {
        format!("#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler2D;\n{CAS_FRAG_BODY}")
    } else {
        format!("#version 330 core\n{CAS_FRAG_BODY}")
    }
}
