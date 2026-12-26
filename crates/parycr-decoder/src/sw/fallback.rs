//! Pure-Rust deterministic fallback decoder supporting explicit raw-plane packets
//! and codec configuration validation when no dynamic codec library is available.

use parycr_protocol::VideoCodec;

use crate::bitstream::ParameterSetCache;
use crate::error::DecoderError;
use crate::frame::{ColorInfo, DecodedFrame, FramePool, PixelFormat};
use crate::{ActiveBackend, VideoDecoder};

/// Magic prefix identifying an explicit raw-plane fallback packet (`"PRFW"`).
pub const RAW_FALLBACK_MAGIC: [u8; 4] = *b"PRFW";
/// Fixed 16-byte header length for raw fallback packets.
pub const RAW_FALLBACK_HEADER_LEN: usize = 16;

/// Encodes a raw-plane packet accepted by [`FallbackDecoder`].
///
/// Header layout (16 bytes, big-endian):
/// - `0..4`: `b"PRFW"`
/// - `4`: format (`0 = Nv12`, `1 = Yuv420p`)
/// - `5`: `key_frame` (`0` or `1`)
/// - `6..8`: reserved (`0`)
/// - `8..12`: `width: u32`
/// - `12..16`: `height: u32`
///
/// Followed immediately by tightly packed `y`, `u_or_uv`, and (for YUV420p) `v` bytes.
pub fn encode_raw_fallback_packet(
    width: u32,
    height: u32,
    format: PixelFormat,
    key_frame: bool,
    y: &[u8],
    u_or_uv: &[u8],
    v: &[u8],
) -> Result<Vec<u8>, DecoderError> {
    let (_, _, _, y_len, uv_len, v_len) = DecodedFrame::layout(width, height, format)?;
    if y.len() != y_len || u_or_uv.len() != uv_len || v.len() != v_len {
        return Err(DecoderError::InvalidBitstream(
            "raw fallback plane length mismatch".to_string(),
        ));
    }

    let mut out = Vec::with_capacity(RAW_FALLBACK_HEADER_LEN + y_len + uv_len + v_len);
    out.extend_from_slice(&RAW_FALLBACK_MAGIC);
    out.push(match format {
        PixelFormat::Nv12 => 0,
        PixelFormat::Yuv420p => 1,
    });
    out.push(u8::from(key_frame));
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(y);
    out.extend_from_slice(u_or_uv);
    out.extend_from_slice(v);
    Ok(out)
}

/// Pure-Rust deterministic fallback decoder when native codec libraries are unavailable.
pub struct FallbackDecoder {
    codec: VideoCodec,
    color: ColorInfo,
    pool: FramePool,
    param_cache: ParameterSetCache,
}

impl FallbackDecoder {
    pub fn new(codec: VideoCodec, color: ColorInfo, pool_capacity: usize) -> Self {
        Self {
            codec,
            color,
            pool: FramePool::new(pool_capacity),
            param_cache: ParameterSetCache::new(codec),
        }
    }

    /// Returns whether valid parameter sets for the configured codec have been observed.
    pub fn has_parameter_sets(&self) -> bool {
        self.param_cache.has_parameter_sets()
    }
}

impl VideoDecoder for FallbackDecoder {
    fn active_backend(&self) -> ActiveBackend {
        ActiveBackend::Fallback
    }

    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn set_color_info(&mut self, color: ColorInfo) {
        self.color = color;
    }

    fn configure(&mut self, config_data: &[u8]) -> Result<(), DecoderError> {
        if config_data.is_empty() {
            return Ok(());
        }
        self.param_cache.update_from_bytes(config_data);
        if !self.param_cache.has_parameter_sets() {
            return Err(DecoderError::InvalidBitstream(format!(
                "missing required {} parameter sets in config packet",
                self.codec
            )));
        }
        Ok(())
    }

    fn decode(&mut self, data: &[u8], pts_us: u64) -> Result<Option<DecodedFrame>, DecoderError> {
        if data.is_empty() {
            return Ok(None);
        }

        if data.starts_with(&RAW_FALLBACK_MAGIC) {
            if data.len() < RAW_FALLBACK_HEADER_LEN {
                return Err(DecoderError::InvalidBitstream(
                    "truncated raw fallback packet header".to_string(),
                ));
            }
            let format = match data[4] {
                0 => PixelFormat::Nv12,
                1 => PixelFormat::Yuv420p,
                other => {
                    return Err(DecoderError::InvalidBitstream(format!(
                        "unknown raw fallback pixel format {other}"
                    )));
                }
            };
            let key_frame = data[5] != 0;
            let width = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
            let height = u32::from_be_bytes([data[12], data[13], data[14], data[15]]);
            let (_, _, _, y_len, uv_len, v_len) = DecodedFrame::layout(width, height, format)?;
            let expected = RAW_FALLBACK_HEADER_LEN + y_len + uv_len + v_len;
            if data.len() != expected {
                return Err(DecoderError::InvalidBitstream(format!(
                    "raw fallback payload length {} != expected {expected}",
                    data.len()
                )));
            }

            let mut frame = self.pool.acquire(width, height, format, self.color)?;
            let mut offset = RAW_FALLBACK_HEADER_LEN;
            frame.y.copy_from_slice(&data[offset..offset + y_len]);
            offset += y_len;
            frame
                .u_or_uv
                .copy_from_slice(&data[offset..offset + uv_len]);
            offset += uv_len;
            if v_len > 0 {
                frame.v.copy_from_slice(&data[offset..offset + v_len]);
            }
            frame.pts_us = pts_us;
            frame.key_frame = key_frame;
            return Ok(Some(frame));
        }

        self.param_cache.update_from_bytes(data);
        if self.param_cache.is_config_only(data) {
            return Ok(None);
        }

        Err(DecoderError::InvalidBitstream(format!(
            "no native {} codec library loaded and packet lacks raw PRFW header",
            self.codec
        )))
    }

    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecoderError> {
        Ok(Vec::new())
    }

    fn recycle_frame(&mut self, frame: DecodedFrame) {
        self.pool.recycle(frame);
    }
}
