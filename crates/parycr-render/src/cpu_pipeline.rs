//! Reference CPU YUV->RGB + scaling + AMD FidelityFX CAS pipeline.
//!
//! Matches the math in `shaders.rs` bit-for-bit in floating point and serves as both
//! the zero-GPU software fallback renderer and the mathematical verification oracle.

use std::f32::consts::PI;

use parycr_decoder::{ColorInfo, DecodedFrame, PixelFormat, MAX_FRAME_DIMENSION};
use parycr_protocol::{ColorMatrix, ColorRange};

use crate::{RenderError, ScalerMode, ViewportRect};

/// Converts one 8-bit `(Y, U, V)` sample using the specified matrix and quantization range
/// into clamped normalized linear `[r, g, b]` in `0.0..=1.0`.
pub fn yuv_to_rgb_f32(y_n: f32, u_n: f32, v_n: f32, color: ColorInfo) -> [f32; 3] {
    let (y, u, v) = match color.range {
        ColorRange::Limited => (
            (y_n - (16.0 / 255.0)) * (255.0 / 219.0),
            (u_n - (128.0 / 255.0)) * (255.0 / 224.0),
            (v_n - (128.0 / 255.0)) * (255.0 / 224.0),
        ),
        ColorRange::Full => (y_n, u_n - (128.0 / 255.0), v_n - (128.0 / 255.0)),
    };

    let (r, g, b) = match color.matrix {
        ColorMatrix::Bt601 => (
            y + 1.402 * v,
            y - 0.344_136_3 * u - 0.714_136_3 * v,
            y + 1.772 * u,
        ),
        ColorMatrix::Bt709 => (
            y + 1.5748 * v,
            y - 0.187_324_27 * u - 0.468_124_27 * v,
            y + 1.8556 * u,
        ),
    };

    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// Converts one 8-bit `(Y, U, V)` triple into rounded `[R, G, B]` bytes.
pub fn yuv_to_rgb(y: u8, u: u8, v: u8, color: ColorInfo) -> [u8; 3] {
    let inv = 1.0 / 255.0;
    let rgb = yuv_to_rgb_f32(y as f32 * inv, u as f32 * inv, v as f32 * inv, color);
    [
        (rgb[0] * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb[1] * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb[2] * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn catmull_rom(x: f32) -> f32 {
    let t = x.abs();
    if t < 1.0 {
        1.5 * t * t * t - 2.5 * t * t + 1.0
    } else if t < 2.0 {
        -0.5 * t * t * t + 2.5 * t * t - 4.0 * t + 2.0
    } else {
        0.0
    }
}

fn sinc(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-6 {
        1.0
    } else {
        let px = PI * ax;
        px.sin() / px
    }
}

fn lanczos3(x: f32) -> f32 {
    let ax = x.abs();
    if ax >= 3.0 {
        0.0
    } else {
        sinc(ax) * sinc(ax / 3.0)
    }
}

struct PlaneView<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
    pixel_step: usize,
    channel_offset: usize,
}

impl<'a> PlaneView<'a> {
    #[inline]
    fn load_clamped(&self, x: isize, y: isize) -> f32 {
        let cx = x.clamp(0, (self.width as isize) - 1) as usize;
        let cy = y.clamp(0, (self.height as isize) - 1) as usize;
        self.data[cy * self.stride + cx * self.pixel_step + self.channel_offset] as f32
            * (1.0 / 255.0)
    }

    fn sample_bilinear(&self, uv_x: f32, uv_y: f32) -> f32 {
        let pos_x = uv_x * self.width as f32 - 0.5;
        let pos_y = uv_y * self.height as f32 - 0.5;
        let fx = pos_x.floor();
        let fy = pos_y.floor();
        let ix = fx as isize;
        let iy = fy as isize;
        let tx = pos_x - fx;
        let ty = pos_y - fy;

        let s00 = self.load_clamped(ix, iy);
        let s10 = self.load_clamped(ix + 1, iy);
        let s01 = self.load_clamped(ix, iy + 1);
        let s11 = self.load_clamped(ix + 1, iy + 1);

        let top = s00 + (s10 - s00) * tx;
        let bot = s01 + (s11 - s01) * tx;
        top + (bot - top) * ty
    }

    fn sample_bicubic(&self, uv_x: f32, uv_y: f32) -> f32 {
        let pos_x = uv_x * self.width as f32 - 0.5;
        let pos_y = uv_y * self.height as f32 - 0.5;
        let fx = pos_x.floor();
        let fy = pos_y.floor();
        let base_x = fx as isize;
        let base_y = fy as isize;
        let frac_x = pos_x - fx;
        let frac_y = pos_y - fy;

        let mut wx = [0.0f32; 4];
        let mut wy = [0.0f32; 4];
        let mut sum_wx = 0.0f32;
        let mut sum_wy = 0.0f32;
        for k in 0..4usize {
            let d = (k as isize - 1) as f32;
            wx[k] = catmull_rom(d - frac_x);
            wy[k] = catmull_rom(d - frac_y);
            sum_wx += wx[k];
            sum_wy += wy[k];
        }
        let inv_wx = 1.0 / sum_wx.max(1e-6);
        let inv_wy = 1.0 / sum_wy.max(1e-6);

        let mut acc = 0.0f32;
        for (j, &wyj) in wy.iter().enumerate() {
            let sy = base_y + j as isize - 1;
            let mut row = 0.0f32;
            for (i, &wxi) in wx.iter().enumerate() {
                let sx = base_x + i as isize - 1;
                row += self.load_clamped(sx, sy) * (wxi * inv_wx);
            }
            acc += row * (wyj * inv_wy);
        }
        acc.clamp(0.0, 1.0)
    }

    fn sample_lanczos3(&self, uv_x: f32, uv_y: f32) -> f32 {
        let pos_x = uv_x * self.width as f32 - 0.5;
        let pos_y = uv_y * self.height as f32 - 0.5;
        let fx = pos_x.floor();
        let fy = pos_y.floor();
        let base_x = fx as isize;
        let base_y = fy as isize;
        let frac_x = pos_x - fx;
        let frac_y = pos_y - fy;

        let s00 = self.load_clamped(base_x, base_y);
        let s10 = self.load_clamped(base_x + 1, base_y);
        let s01 = self.load_clamped(base_x, base_y + 1);
        let s11 = self.load_clamped(base_x + 1, base_y + 1);
        let local_min = s00.min(s10).min(s01.min(s11));
        let local_max = s00.max(s10).max(s01.max(s11));

        let mut wx = [0.0f32; 6];
        let mut wy = [0.0f32; 6];
        let mut sum_wx = 0.0f32;
        let mut sum_wy = 0.0f32;
        for k in 0..6usize {
            let d = (k as isize - 2) as f32;
            wx[k] = lanczos3(d - frac_x);
            wy[k] = lanczos3(d - frac_y);
            sum_wx += wx[k];
            sum_wy += wy[k];
        }
        let inv_wx = 1.0 / sum_wx.max(1e-6);
        let inv_wy = 1.0 / sum_wy.max(1e-6);

        let mut acc = 0.0f32;
        for (j, &wyj) in wy.iter().enumerate() {
            let sy = base_y + j as isize - 2;
            let mut row = 0.0f32;
            for (i, &wxi) in wx.iter().enumerate() {
                let sx = base_x + i as isize - 2;
                row += self.load_clamped(sx, sy) * (wxi * inv_wx);
            }
            acc += row * (wyj * inv_wy);
        }
        acc.clamp(local_min, local_max)
    }

    fn sample(&self, uv_x: f32, uv_y: f32, scaler: ScalerMode) -> f32 {
        match scaler {
            ScalerMode::Bilinear => self.sample_bilinear(uv_x, uv_y),
            ScalerMode::Bicubic => self.sample_bicubic(uv_x, uv_y),
            ScalerMode::Lanczos3 => self.sample_lanczos3(uv_x, uv_y),
        }
    }
}

fn validate_frame(frame: &DecodedFrame) -> Result<(PlaneView<'_>, PlaneView<'_>, PlaneView<'_>), RenderError> {
    if frame.width == 0
        || frame.height == 0
        || frame.width > MAX_FRAME_DIMENSION
        || frame.height > MAX_FRAME_DIMENSION
    {
        return Err(RenderError::InvalidDimensions {
            width: frame.width,
            height: frame.height,
        });
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let chroma_w = w.div_ceil(2);
    let chroma_h = h.div_ceil(2);

    let y_req = frame
        .y_stride
        .checked_mul(h)
        .filter(|&n| frame.y_stride >= w && frame.y.len() >= n)
        .ok_or(RenderError::InvalidDimensions {
            width: frame.width,
            height: frame.height,
        })?;
    let _ = y_req;

    let y_plane = PlaneView {
        data: &frame.y,
        width: w,
        height: h,
        stride: frame.y_stride,
        pixel_step: 1,
        channel_offset: 0,
    };

    match frame.format {
        PixelFormat::Nv12 => {
            let min_uv_stride = chroma_w.checked_mul(2).ok_or(RenderError::InvalidDimensions {
                width: frame.width,
                height: frame.height,
            })?;
            let ok = frame
                .uv_stride
                .checked_mul(chroma_h)
                .is_some_and(|n| frame.uv_stride >= min_uv_stride && frame.u_or_uv.len() >= n);
            if !ok {
                return Err(RenderError::InvalidDimensions {
                    width: frame.width,
                    height: frame.height,
                });
            }
            let u_plane = PlaneView {
                data: &frame.u_or_uv,
                width: chroma_w,
                height: chroma_h,
                stride: frame.uv_stride,
                pixel_step: 2,
                channel_offset: 0,
            };
            let v_plane = PlaneView {
                data: &frame.u_or_uv,
                width: chroma_w,
                height: chroma_h,
                stride: frame.uv_stride,
                pixel_step: 2,
                channel_offset: 1,
            };
            Ok((y_plane, u_plane, v_plane))
        }
        PixelFormat::Yuv420p => {
            let ok_u = frame
                .uv_stride
                .checked_mul(chroma_h)
                .is_some_and(|n| frame.uv_stride >= chroma_w && frame.u_or_uv.len() >= n);
            let ok_v = frame
                .v_stride
                .checked_mul(chroma_h)
                .is_some_and(|n| frame.v_stride >= chroma_w && frame.v.len() >= n);
            if !ok_u || !ok_v {
                return Err(RenderError::InvalidDimensions {
                    width: frame.width,
                    height: frame.height,
                });
            }
            let u_plane = PlaneView {
                data: &frame.u_or_uv,
                width: chroma_w,
                height: chroma_h,
                stride: frame.uv_stride,
                pixel_step: 1,
                channel_offset: 0,
            };
            let v_plane = PlaneView {
                data: &frame.v,
                width: chroma_w,
                height: chroma_h,
                stride: frame.v_stride,
                pixel_step: 1,
                channel_offset: 0,
            };
            Ok((y_plane, u_plane, v_plane))
        }
    }
}

#[inline]
fn rotate_uv(u: f32, v: f32, rotation: u8) -> (f32, f32) {
    match rotation % 4 {
        1 => (v, 1.0 - u),
        2 => (1.0 - u, 1.0 - v),
        3 => (1.0 - v, u),
        _ => (u, v),
    }
}

fn apply_cas(src_rgb: &[f32], width: usize, height: usize, sharpness: f32) -> impl Iterator<Item = [u8; 4]> + '_ {
    let sharp = sharpness.clamp(0.0, 1.0);
    let peak = -1.0 / (8.0 + (5.0 - 8.0) * sharp);
    let max_x = (width as isize) - 1;
    let max_y = (height as isize) - 1;

    let load = move |x: isize, y: isize| -> [f32; 3] {
        let cx = x.clamp(0, max_x) as usize;
        let cy = y.clamp(0, max_y) as usize;
        let idx = (cy * width + cx) * 3;
        [src_rgb[idx], src_rgb[idx + 1], src_rgb[idx + 2]]
    };

    (0..height).flat_map(move |y| {
        let yi = y as isize;
        (0..width).map(move |x| {
            let xi = x as isize;
            let a = load(xi - 1, yi - 1);
            let b = load(xi, yi - 1);
            let c = load(xi + 1, yi - 1);
            let d = load(xi - 1, yi);
            let e = load(xi, yi);
            let f = load(xi + 1, yi);
            let g = load(xi - 1, yi + 1);
            let h = load(xi, yi + 1);
            let i = load(xi + 1, yi + 1);

            let mut rgba = [0u8, 0u8, 0u8, 255u8];
            for ch in 0..3 {
                let mn_cross = d[ch].min(e[ch]).min(f[ch].min(b[ch])).min(h[ch]);
                let mn_box = mn_cross.min(a[ch].min(c[ch]).min(g[ch].min(i[ch])));
                let mn = mn_cross + mn_box;

                let mx_cross = d[ch].max(e[ch]).max(f[ch].max(b[ch])).max(h[ch]);
                let mx_box = mx_cross.max(a[ch].max(c[ch]).max(g[ch].max(i[ch])));
                let mx = mx_cross + mx_box;

                let amp = (mn.min(2.0 - mx) / mx.max(1e-5)).clamp(0.0, 1.0).sqrt();
                let w = amp * peak;
                let rcp_weight = 1.0 / (1.0 + 4.0 * w).max(1e-5);
                let out = (((b[ch] + d[ch] + f[ch] + h[ch]) * w + e[ch]) * rcp_weight)
                    .clamp(0.0, 1.0);
                rgba[ch] = (out * 255.0).round() as u8;
            }
            rgba
        })
    })
}

/// Target surface and post-processing options for [`render_frame_into_surface`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceParams {
    pub surface_w: u32,
    pub surface_h: u32,
    pub viewport: ViewportRect,
    pub scaler: ScalerMode,
    pub cas_strength: f32,
    pub rotation: u8,
}

/// Converts, scales, optionally rotates, and optionally sharpens `frame` into `dst_rgba`,
/// filling any letterbox/pillarbox margin around `params.viewport` with opaque black.
pub fn render_frame_into_surface(
    frame: &DecodedFrame,
    params: SurfaceParams,
    dst_rgba: &mut Vec<u8>,
    cas_scratch: &mut Vec<f32>,
) -> Result<(), RenderError> {
    let SurfaceParams {
        surface_w,
        surface_h,
        viewport,
        scaler,
        cas_strength,
        rotation,
    } = params;
    if surface_w == 0 || surface_h == 0 || surface_w > MAX_FRAME_DIMENSION || surface_h > MAX_FRAME_DIMENSION {
        return Err(RenderError::InvalidDimensions {
            width: surface_w,
            height: surface_h,
        });
    }
    if viewport.width == 0
        || viewport.height == 0
        || viewport.x.saturating_add(viewport.width) > surface_w
        || viewport.y.saturating_add(viewport.height) > surface_h
    {
        return Err(RenderError::InvalidDimensions {
            width: viewport.width,
            height: viewport.height,
        });
    }
    let (y_plane, u_plane, v_plane) = validate_frame(frame)?;

    let sw = surface_w as usize;
    let sh = surface_h as usize;
    let total_bytes = sw
        .checked_mul(sh)
        .and_then(|px| px.checked_mul(4))
        .ok_or(RenderError::InvalidDimensions {
            width: surface_w,
            height: surface_h,
        })?;
    dst_rgba.resize(total_bytes, 0);

    // Fill surface with opaque black only when letterbox/pillarbox margins exist.
    let full_cover =
        viewport.x == 0 && viewport.y == 0 && viewport.width == surface_w && viewport.height == surface_h;
    if !full_cover {
        for px in dst_rgba.chunks_exact_mut(4) {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 255;
        }
    }

    let vw = viewport.width as usize;
    let vh = viewport.height as usize;
    let vx = viewport.x as usize;
    let vy = viewport.y as usize;
    let inv_vw = 1.0 / viewport.width as f32;
    let inv_vh = 1.0 / viewport.height as f32;
    let sharp = cas_strength.clamp(0.0, 1.0);

    if sharp > 0.0 {
        let rgb_len = vw
            .checked_mul(vh)
            .and_then(|px| px.checked_mul(3))
            .ok_or(RenderError::InvalidDimensions {
                width: viewport.width,
                height: viewport.height,
            })?;
        cas_scratch.resize(rgb_len, 0.0);
        for row in 0..vh {
            let v_coord = (row as f32 + 0.5) * inv_vh;
            for col in 0..vw {
                let u_coord = (col as f32 + 0.5) * inv_vw;
                let (su, sv) = rotate_uv(u_coord, v_coord, rotation);
                let y = y_plane.sample(su, sv, scaler);
                let u = u_plane.sample(su, sv, scaler);
                let v = v_plane.sample(su, sv, scaler);
                let rgb = yuv_to_rgb_f32(y, u, v, frame.color);
                let idx = (row * vw + col) * 3;
                cas_scratch[idx] = rgb[0];
                cas_scratch[idx + 1] = rgb[1];
                cas_scratch[idx + 2] = rgb[2];
            }
        }
        let mut iter = apply_cas(&cas_scratch[..rgb_len], vw, vh, sharp);
        for row in 0..vh {
            let row_start = ((vy + row) * sw + vx) * 4;
            let row_slice = &mut dst_rgba[row_start..row_start + vw * 4];
            for px in row_slice.chunks_exact_mut(4) {
                if let Some(rgba) = iter.next() {
                    px.copy_from_slice(&rgba);
                }
            }
        }
    } else {
        for row in 0..vh {
            let v_coord = (row as f32 + 0.5) * inv_vh;
            let row_start = ((vy + row) * sw + vx) * 4;
            let row_slice = &mut dst_rgba[row_start..row_start + vw * 4];
            for (col, px) in row_slice.chunks_exact_mut(4).enumerate() {
                let u_coord = (col as f32 + 0.5) * inv_vw;
                let (su, sv) = rotate_uv(u_coord, v_coord, rotation);
                let y = y_plane.sample(su, sv, scaler);
                let u = u_plane.sample(su, sv, scaler);
                let v = v_plane.sample(su, sv, scaler);
                let rgb = yuv_to_rgb_f32(y, u, v, frame.color);
                px[0] = (rgb[0] * 255.0).round() as u8;
                px[1] = (rgb[1] * 255.0).round() as u8;
                px[2] = (rgb[2] * 255.0).round() as u8;
                px[3] = 255;
            }
        }
    }

    Ok(())
}

/// Bit-exact CPU reference renderer matching the GPU shaders.
///
/// Converts `frame` (NV12 or YUV420p, BT.709/BT.601, Limited/Full range) to `out_w x out_h`
/// tightly packed `RGBA8` pixels using `scaler` and optional AMD FidelityFX CAS sharpening.
pub fn render_frame_rgba(
    frame: &DecodedFrame,
    out_w: u32,
    out_h: u32,
    scaler: ScalerMode,
    cas_strength: f32,
    dst_rgba: &mut Vec<u8>,
) -> Result<(), RenderError> {
    let mut cas_scratch = Vec::new();
    let params = SurfaceParams {
        surface_w: out_w,
        surface_h: out_h,
        viewport: ViewportRect {
            x: 0,
            y: 0,
            width: out_w,
            height: out_h,
        },
        scaler,
        cas_strength,
        rotation: 0,
    };
    render_frame_into_surface(frame, params, dst_rgba, &mut cas_scratch)
}
