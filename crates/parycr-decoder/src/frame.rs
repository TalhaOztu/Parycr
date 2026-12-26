//! Decoded frame types and bounded reusable `FramePool` to avoid heap churn.

use std::collections::VecDeque;

use parycr_protocol::{ColorMatrix, ColorRange};

use crate::error::DecoderError;

/// Maximum accepted width or height for decoded frames to prevent integer overflow/OOM.
pub const MAX_FRAME_DIMENSION: u32 = 16_384;

/// Pixel layout of a [`DecodedFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Semi-planar 4:2:0 (`y` luma plane + interleaved `u_or_uv` chroma plane).
    Nv12,
    /// Planar 4:2:0 (`y`, `u_or_uv`, and `v` planes).
    Yuv420p,
}

/// Colorimetry metadata propagated from session handshake/config to the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorInfo {
    pub matrix: ColorMatrix,
    pub range: ColorRange,
}

impl Default for ColorInfo {
    fn default() -> Self {
        Self {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
        }
    }
}

/// Owned decoded video frame backed by reusable plane buffers.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub y: Vec<u8>,
    pub u_or_uv: Vec<u8>,
    pub v: Vec<u8>,
    pub y_stride: usize,
    pub uv_stride: usize,
    pub v_stride: usize,
    pub width: u32,
    pub height: u32,
    pub pts_us: u64,
    pub format: PixelFormat,
    pub color: ColorInfo,
    pub key_frame: bool,
}

impl DecodedFrame {
    /// Computes `(y_stride, uv_stride, v_stride, y_len, uv_len, v_len)` for a frame layout.
    pub fn layout(
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<(usize, usize, usize, usize, usize, usize), DecoderError> {
        if width == 0 || height == 0 || width > MAX_FRAME_DIMENSION || height > MAX_FRAME_DIMENSION
        {
            return Err(DecoderError::InvalidDimensions { width, height });
        }
        let w = width as usize;
        let h = height as usize;
        let chroma_w = w.div_ceil(2);
        let chroma_h = h.div_ceil(2);

        let y_stride = w;
        let y_len = y_stride
            .checked_mul(h)
            .ok_or(DecoderError::InvalidDimensions { width, height })?;

        match format {
            PixelFormat::Nv12 => {
                let uv_stride = chroma_w
                    .checked_mul(2)
                    .ok_or(DecoderError::InvalidDimensions { width, height })?;
                let uv_len = uv_stride
                    .checked_mul(chroma_h)
                    .ok_or(DecoderError::InvalidDimensions { width, height })?;
                Ok((y_stride, uv_stride, 0, y_len, uv_len, 0))
            }
            PixelFormat::Yuv420p => {
                let uv_stride = chroma_w;
                let v_stride = chroma_w;
                let plane_len = chroma_w
                    .checked_mul(chroma_h)
                    .ok_or(DecoderError::InvalidDimensions { width, height })?;
                Ok((y_stride, uv_stride, v_stride, y_len, plane_len, plane_len))
            }
        }
    }

    /// Reconfigures this frame's metadata and plane lengths in place, preserving
    /// existing `Vec` capacities whenever they already fit.
    pub fn prepare(
        &mut self,
        width: u32,
        height: u32,
        format: PixelFormat,
        color: ColorInfo,
    ) -> Result<(), DecoderError> {
        let (y_stride, uv_stride, v_stride, y_len, uv_len, v_len) =
            Self::layout(width, height, format)?;
        self.y.resize(y_len, 0);
        self.u_or_uv.resize(uv_len, 0);
        self.v.resize(v_len, 0);
        self.y_stride = y_stride;
        self.uv_stride = uv_stride;
        self.v_stride = v_stride;
        self.width = width;
        self.height = height;
        self.pts_us = 0;
        self.format = format;
        self.color = color;
        self.key_frame = false;
        Ok(())
    }

    /// Copies planar I420 source buffers row-by-row into this frame.
    ///
    /// # Safety
    /// The caller must ensure `y_src`, `u_src`, and `v_src` are valid for reads
    /// across `height` / `ceil(height/2)` rows using the given strides.
    pub unsafe fn copy_from_i420_ptrs(
        &mut self,
        y_src: *const u8,
        u_src: *const u8,
        v_src: *const u8,
        src_y_stride: usize,
        src_u_stride: usize,
        src_v_stride: usize,
    ) {
        let w = self.width as usize;
        let h = self.height as usize;
        let chroma_w = w.div_ceil(2);
        let chroma_h = h.div_ceil(2);

        for row in 0..h {
            let src = std::slice::from_raw_parts(y_src.add(row * src_y_stride), w);
            let dst = &mut self.y[row * self.y_stride..row * self.y_stride + w];
            dst.copy_from_slice(src);
        }
        for row in 0..chroma_h {
            let src_u = std::slice::from_raw_parts(u_src.add(row * src_u_stride), chroma_w);
            let dst_u = &mut self.u_or_uv[row * self.uv_stride..row * self.uv_stride + chroma_w];
            dst_u.copy_from_slice(src_u);

            let src_v = std::slice::from_raw_parts(v_src.add(row * src_v_stride), chroma_w);
            let dst_v = &mut self.v[row * self.v_stride..row * self.v_stride + chroma_w];
            dst_v.copy_from_slice(src_v);
        }
    }
}

/// Bounded reusable pool of [`DecodedFrame`] buffers.
#[derive(Debug)]
pub struct FramePool {
    available: VecDeque<DecodedFrame>,
    max_cached: usize,
}

impl FramePool {
    /// Creates a pool retaining up to `max_cached` recycled frames.
    pub fn new(max_cached: usize) -> Self {
        Self {
            available: VecDeque::with_capacity(max_cached),
            max_cached,
        }
    }

    /// Acquires a frame sized for `(width, height, format)` with `color`, reusing
    /// existing buffer capacities from the pool whenever available.
    pub fn acquire(
        &mut self,
        width: u32,
        height: u32,
        format: PixelFormat,
        color: ColorInfo,
    ) -> Result<DecodedFrame, DecoderError> {
        let (_, _, _, y_len, uv_len, v_len) = DecodedFrame::layout(width, height, format)?;

        let reused_idx = self.available.iter().position(|f| {
            f.y.capacity() >= y_len && f.u_or_uv.capacity() >= uv_len && f.v.capacity() >= v_len
        });

        let mut frame = if let Some(idx) = reused_idx {
            self.available.remove(idx).expect("checked index exists")
        } else if let Some(existing) = self.available.pop_front() {
            existing
        } else {
            DecodedFrame {
                y: Vec::with_capacity(y_len),
                u_or_uv: Vec::with_capacity(uv_len),
                v: Vec::with_capacity(v_len),
                y_stride: 0,
                uv_stride: 0,
                v_stride: 0,
                width: 0,
                height: 0,
                pts_us: 0,
                format,
                color,
                key_frame: false,
            }
        };

        frame.prepare(width, height, format, color)?;
        Ok(frame)
    }

    /// Returns a frame to the pool for reuse; drops it if the pool is full.
    pub fn recycle(&mut self, mut frame: DecodedFrame) {
        if self.available.len() >= self.max_cached {
            return;
        }
        frame.pts_us = 0;
        frame.key_frame = false;
        self.available.push_back(frame);
    }

    /// Number of recycled frames currently cached in the pool.
    pub fn available(&self) -> usize {
        self.available.len()
    }

    /// Maximum number of recycled frames retained by the pool.
    pub fn max_cached(&self) -> usize {
        self.max_cached
    }
}
