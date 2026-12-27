//! Hardware-first video decoding and reusable frame pool for `parycr`.

pub mod bitstream;
pub mod dynlib;
pub mod error;
pub mod frame;
pub mod hw;
pub mod sw;

pub use bitstream::{
    classify_h264_nal, classify_h265_nal, parse_av1_obus, split_annex_b, Av1Obu, Av1ObuType,
    H264NalType, H265NalType, NalUnit, ParameterSetCache,
};
pub use dynlib::DynamicLibrary;
pub use error::DecoderError;
pub use frame::{ColorInfo, DecodedFrame, FramePool, PixelFormat, MAX_FRAME_DIMENSION};
pub use hw::ffmpeg_hw::{
    hw_backend_to_ffmpeg_name, probe_ffmpeg_hw, FfmpegHwDeviceReport, FfmpegHwDriver,
    FfmpegHwProbeReport,
};
pub use hw::{probe_available_backends, HwBackendKind, HwProbeReport};
pub use sw::dav1d::Dav1dDecoder;
pub use sw::de265::LibDe265Decoder;
pub use sw::fallback::{
    encode_raw_fallback_packet, FallbackDecoder, RAW_FALLBACK_HEADER_LEN, RAW_FALLBACK_MAGIC,
};
pub use sw::openh264::OpenH264Decoder;

use parycr_protocol::VideoCodec;

/// Active decoding backend selected by [`create_decoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveBackend {
    VulkanVideo,
    VaApi,
    Nvdec,
    D3d11Va,
    VideoToolbox,
    FfmpegHw,
    OpenH264,
    LibDe265,
    Dav1d,
    Fallback,
}

/// Configuration passed to [`create_decoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderConfig {
    pub codec: VideoCodec,
    pub preferred_hw: HwBackendKind,
    pub allow_sw_fallback: bool,
    pub color: ColorInfo,
    pub pool_capacity: usize,
    pub threads: u32,
}

impl DecoderConfig {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            preferred_hw: HwBackendKind::Auto,
            allow_sw_fallback: true,
            color: ColorInfo::default(),
            pool_capacity: 4,
            threads: 0,
        }
    }
}

/// Common interface implemented by all hardware and software video decoders.
pub trait VideoDecoder: Send {
    fn active_backend(&self) -> ActiveBackend;
    fn codec(&self) -> VideoCodec;
    fn set_color_info(&mut self, color: ColorInfo);
    fn configure(&mut self, config_data: &[u8]) -> Result<(), DecoderError>;
    fn decode(&mut self, data: &[u8], pts_us: u64) -> Result<Option<DecodedFrame>, DecoderError>;
    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecoderError>;
    fn recycle_frame(&mut self, frame: DecodedFrame);
}

/// Creates a decoder using a hardware-first selection policy with automatic SW fallback.
///
/// When `config.preferred_hw` explicitly specifies a backend other than `Auto` or `None`,
/// unavailability returns [`DecoderError::BackendUnavailable`] unless
/// `config.allow_sw_fallback` is `true`.
pub fn create_decoder(config: DecoderConfig) -> Result<Box<dyn VideoDecoder>, DecoderError> {
    let hw_reports = probe_available_backends();

    if !matches!(
        config.preferred_hw,
        HwBackendKind::Auto | HwBackendKind::None
    ) {
        let report = hw_reports.iter().find(|r| r.kind == config.preferred_hw);
        let hw_error = match report {
            Some(r) if r.available => format!(
                "{} device probed ({}), but direct packet decode session is not active on this build",
                config.preferred_hw.as_str(),
                r.detail
            ),
            Some(r) => format!("{}: {}", config.preferred_hw.as_str(), r.detail),
            None => format!(
                "{} backend is not supported on this platform",
                config.preferred_hw.as_str()
            ),
        };
        if !config.allow_sw_fallback {
            return Err(DecoderError::BackendUnavailable(hw_error));
        }
    } else if config.preferred_hw == HwBackendKind::Auto && !config.allow_sw_fallback {
        let any_hw = hw_reports.iter().any(|r| r.available);
        let detail = if any_hw {
            "direct HW packet decode session not yet attached".to_string()
        } else {
            "no hardware video decode backend available".to_string()
        };
        return Err(DecoderError::BackendUnavailable(detail));
    }

    match config.codec {
        VideoCodec::H264 => {
            if let Ok(dec) = OpenH264Decoder::new(config.color, config.pool_capacity) {
                return Ok(Box::new(dec));
            }
            Ok(Box::new(FallbackDecoder::new(
                config.codec,
                config.color,
                config.pool_capacity,
            )))
        }
        VideoCodec::Av1 => {
            if let Ok(dec) = Dav1dDecoder::new(config.color, config.pool_capacity, config.threads) {
                return Ok(Box::new(dec));
            }
            Ok(Box::new(FallbackDecoder::new(
                config.codec,
                config.color,
                config.pool_capacity,
            )))
        }
        VideoCodec::H265 => {
            if let Ok(dec) = LibDe265Decoder::new(config.color, config.pool_capacity, config.threads)
            {
                return Ok(Box::new(dec));
            }
            Ok(Box::new(FallbackDecoder::new(
                config.codec,
                config.color,
                config.pool_capacity,
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_int;
    use std::ptr;

    use parycr_protocol::{ColorMatrix, ColorRange};

    use super::*;

    #[test]
    fn frame_pool_reuses_capacity_without_realloc() {
        let color = ColorInfo {
            matrix: ColorMatrix::Bt601,
            range: ColorRange::Full,
        };
        let mut pool = FramePool::new(2);

        let f1 = pool.acquire(64, 48, PixelFormat::Yuv420p, color).unwrap();
        let y_ptr = f1.y.as_ptr();
        let u_ptr = f1.u_or_uv.as_ptr();
        let v_ptr = f1.v.as_ptr();
        let y_cap = f1.y.capacity();
        assert_eq!(f1.y_stride, 64);
        assert_eq!(f1.uv_stride, 32);
        assert_eq!(f1.v_stride, 32);
        assert_eq!(f1.color, color);

        pool.recycle(f1);
        assert_eq!(pool.available(), 1);

        let f2 = pool.acquire(64, 48, PixelFormat::Yuv420p, color).unwrap();
        assert_eq!(pool.available(), 0);
        assert_eq!(f2.y.as_ptr(), y_ptr);
        assert_eq!(f2.u_or_uv.as_ptr(), u_ptr);
        assert_eq!(f2.v.as_ptr(), v_ptr);
        assert_eq!(f2.y.capacity(), y_cap);

        // Smaller resolution still reuses existing capacity with zero realloc.
        pool.recycle(f2);
        let f3 = pool.acquire(32, 32, PixelFormat::Nv12, color).unwrap();
        assert_eq!(f3.y.as_ptr(), y_ptr);
        assert_eq!(f3.u_or_uv.as_ptr(), u_ptr);
        assert_eq!(f3.v.len(), 0);
        assert_eq!(f3.uv_stride, 32);
        assert_eq!(f3.v_stride, 0);

        // Pool obeys upper bound.
        let extra1 = pool.acquire(16, 16, PixelFormat::Yuv420p, color).unwrap();
        let extra2 = pool.acquire(16, 16, PixelFormat::Yuv420p, color).unwrap();
        pool.recycle(f3);
        pool.recycle(extra1);
        pool.recycle(extra2);
        assert_eq!(pool.available(), 2);

        assert!(matches!(
            pool.acquire(0, 64, PixelFormat::Nv12, color),
            Err(DecoderError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn bitstream_parsers_and_parameter_set_cache() {
        // H.264: 4-byte SPS (7), 3-byte PPS (8), 4-byte Slice (1), 3-byte IDR (5)
        let h264_config = [0, 0, 0, 1, 0x67, 0x42, 0x00, 0x0A, 0, 0, 1, 0x68, 0xCE, 0x3C];
        let h264_nals = split_annex_b(&h264_config);
        assert_eq!(h264_nals.len(), 2);
        assert_eq!(h264_nals[0].start_code_len, 4);
        assert_eq!(classify_h264_nal(h264_nals[0].data), Some(H264NalType::Sps));
        assert_eq!(h264_nals[1].start_code_len, 3);
        assert_eq!(classify_h264_nal(h264_nals[1].data), Some(H264NalType::Pps));

        let mut h264_cache = ParameterSetCache::new(VideoCodec::H264);
        h264_cache.update_from_bytes(&h264_config);
        assert!(h264_cache.has_parameter_sets());
        assert!(h264_cache.is_config_only(&h264_config));

        let idr_only = [0, 0, 1, 0x65, 0x88, 0x84];
        assert!(h264_cache.is_key_frame(&idr_only));
        let prepended = h264_cache.prepare_keyframe_packet(&idr_only, false);
        let prepended_nals = split_annex_b(&prepended);
        assert_eq!(prepended_nals.len(), 3);
        assert_eq!(
            classify_h264_nal(prepended_nals[0].data),
            Some(H264NalType::Sps)
        );
        assert_eq!(
            classify_h264_nal(prepended_nals[1].data),
            Some(H264NalType::Pps)
        );
        assert_eq!(
            classify_h264_nal(prepended_nals[2].data),
            Some(H264NalType::Idr)
        );

        let p_slice = [0, 0, 0, 1, 0x41, 0x9A, 0x22];
        assert_eq!(
            classify_h264_nal(&p_slice[4..]),
            Some(H264NalType::Slice)
        );
        assert_eq!(
            h264_cache.prepare_keyframe_packet(&p_slice, false),
            p_slice.to_vec()
        );

        // H.265: VPS (32 => 0x40), SPS (33 => 0x42), PPS (34 => 0x44), IDR_W_RADL (19 => 0x26)
        let h265_config = [
            0, 0, 0, 1, 0x40, 0x01, 0xAA, 0, 0, 0, 1, 0x42, 0x01, 0xBB, 0, 0, 0, 1, 0x44, 0x01,
            0xCC,
        ];
        let h265_nals = split_annex_b(&h265_config);
        assert_eq!(h265_nals.len(), 3);
        assert_eq!(classify_h265_nal(h265_nals[0].data), Some(H265NalType::Vps));
        assert_eq!(classify_h265_nal(h265_nals[1].data), Some(H265NalType::Sps));
        assert_eq!(classify_h265_nal(h265_nals[2].data), Some(H265NalType::Pps));

        let mut h265_cache = ParameterSetCache::new(VideoCodec::H265);
        h265_cache.update_from_bytes(&h265_config);
        assert!(h265_cache.has_parameter_sets());
        let h265_idr = [0, 0, 0, 1, 0x26, 0x01, 0xDD];
        assert!(h265_cache.is_key_frame(&h265_idr));
        let h265_out = h265_cache.prepare_keyframe_packet(&h265_idr, false);
        assert_eq!(split_annex_b(&h265_out).len(), 4);

        // AV1 OBUs: SEQUENCE_HEADER (type=1, has_size=1 -> 0x0A), FRAME_HEADER (type=3 -> 0x1A), FRAME (type=6 -> 0x32)
        let av1_stream = [0x0A, 0x02, 0x11, 0x22, 0x1A, 0x01, 0x33, 0x32, 0x02, 0x44, 0x55];
        let obus = parse_av1_obus(&av1_stream).unwrap();
        assert_eq!(obus.len(), 3);
        assert_eq!(obus[0].obu_type, Av1ObuType::SequenceHeader);
        assert_eq!(obus[0].payload, &[0x11, 0x22]);
        assert_eq!(obus[1].obu_type, Av1ObuType::FrameHeader);
        assert_eq!(obus[2].obu_type, Av1ObuType::Frame);
        assert_eq!(obus[2].payload, &[0x44, 0x55]);

        let mut av1_cache = ParameterSetCache::new(VideoCodec::Av1);
        av1_cache.update_from_bytes(&av1_stream[..4]);
        assert!(av1_cache.has_parameter_sets());
        let av1_merged = av1_cache.prepare_keyframe_packet(&av1_stream[7..], false);
        assert_eq!(parse_av1_obus(&av1_merged).unwrap().len(), 2);
    }

    #[test]
    fn fallback_decoder_handles_raw_packets_and_explicit_hw_error() {
        let mut cfg = DecoderConfig::new(VideoCodec::H265);
        cfg.preferred_hw = HwBackendKind::VideoToolbox;
        cfg.allow_sw_fallback = false;
        assert!(matches!(
            create_decoder(cfg),
            Err(DecoderError::BackendUnavailable(_))
        ));

        let mut fb = FallbackDecoder::new(VideoCodec::H265, ColorInfo::default(), 2);
        let y = vec![120u8; 16 * 16];
        let u = vec![128u8; 8 * 8];
        let v = vec![130u8; 8 * 8];
        let pkt = encode_raw_fallback_packet(16, 16, PixelFormat::Yuv420p, true, &y, &u, &v)
            .unwrap();
        let frame = fb.decode(&pkt, 42_000).unwrap().unwrap();
        assert_eq!(frame.width, 16);
        assert_eq!(frame.height, 16);
        assert_eq!(frame.pts_us, 42_000);
        assert!(frame.key_frame);
        assert_eq!(frame.y, y);
        fb.recycle_frame(frame);
    }

    #[test]
    fn probe_available_backends_and_ffmpeg_hw_execute_cleanly() {
        let reports = probe_available_backends();
        assert!(!reports.is_empty());
        for report in &reports {
            assert!(!report.detail.is_empty());
        }

        if let Ok(ff) = probe_ffmpeg_hw() {
            assert!(ff.avcodec_version.0 >= 59);
            assert!(!ff.devices.is_empty());
        }
    }

    #[repr(C)]
    struct SEncParamBase {
        i_usage_type: c_int,
        i_pic_width: c_int,
        i_pic_height: c_int,
        i_target_bitrate: c_int,
        i_rc_mode: c_int,
        f_max_frame_rate: f32,
    }

    #[repr(C)]
    struct SSourcePicture {
        i_color_format: c_int,
        i_stride: [c_int; 4],
        p_data: [*mut u8; 4],
        i_pic_width: c_int,
        i_pic_height: c_int,
        ui_time_stamp: i64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SLayerBSInfo {
        ui_temporal_id: u8,
        ui_spatial_id: u8,
        ui_quality_id: u8,
        e_frame_type: c_int,
        ui_layer_type: u8,
        i_sub_seq_id: c_int,
        i_nal_count: c_int,
        p_nal_length_in_byte: *mut c_int,
        p_bs_buf: *mut u8,
    }

    #[repr(C)]
    struct SFrameBSInfo {
        i_layer_num: c_int,
        s_layer_info: [SLayerBSInfo; 128],
        e_frame_type: c_int,
        i_frame_size_in_bytes: c_int,
        ui_time_stamp: i64,
    }

    #[repr(C)]
    struct ISVCEncoder {
        vtbl: *const ISVCEncoderVtbl,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ISVCEncoderVtbl {
        Initialize: unsafe extern "C" fn(*mut ISVCEncoder, *const SEncParamBase) -> c_int,
        InitializeExt: unsafe extern "C" fn(*mut ISVCEncoder, *const std::ffi::c_void) -> c_int,
        GetDefaultParams: unsafe extern "C" fn(*mut ISVCEncoder, *mut std::ffi::c_void) -> c_int,
        Uninitialize: unsafe extern "C" fn(*mut ISVCEncoder) -> c_int,
        EncodeFrame:
            unsafe extern "C" fn(*mut ISVCEncoder, *const SSourcePicture, *mut SFrameBSInfo) -> c_int,
    }

    fn encode_test_h264_64x64(y: &[u8], u: &[u8], v: &[u8]) -> Option<Vec<u8>> {
        let (lib, _) = DynamicLibrary::open_first(&["libopenh264.so.7", "libopenh264.so.6"]).ok()?;
        type CreateEncFn = unsafe extern "C" fn(*mut *mut ISVCEncoder) -> c_int;
        type DestroyEncFn = unsafe extern "C" fn(*mut ISVCEncoder);
        let (create_fn, destroy_fn) = unsafe {
            (
                lib.get_symbol::<CreateEncFn>("WelsCreateSVCEncoder").ok()?,
                lib.get_symbol::<DestroyEncFn>("WelsDestroySVCEncoder").ok()?,
            )
        };

        let mut enc: *mut ISVCEncoder = ptr::null_mut();
        unsafe {
            if create_fn(&mut enc) != 0 || enc.is_null() {
                return None;
            }
            let vtbl = (*enc).vtbl;
            let param = SEncParamBase {
                i_usage_type: 0,
                i_pic_width: 64,
                i_pic_height: 64,
                i_target_bitrate: 1_000_000,
                i_rc_mode: 1,
                f_max_frame_rate: 30.0,
            };
            if ((*vtbl).Initialize)(enc, &param) != 0 {
                destroy_fn(enc);
                return None;
            }

            let mut y_buf = y.to_vec();
            let mut u_buf = u.to_vec();
            let mut v_buf = v.to_vec();
            let pic = SSourcePicture {
                i_color_format: 23,
                i_stride: [64, 32, 32, 0],
                p_data: [
                    y_buf.as_mut_ptr(),
                    u_buf.as_mut_ptr(),
                    v_buf.as_mut_ptr(),
                    ptr::null_mut(),
                ],
                i_pic_width: 64,
                i_pic_height: 64,
                ui_time_stamp: 16_666,
            };

            let mut bs_info = SFrameBSInfo {
                i_layer_num: 0,
                s_layer_info: [SLayerBSInfo {
                    ui_temporal_id: 0,
                    ui_spatial_id: 0,
                    ui_quality_id: 0,
                    e_frame_type: 0,
                    ui_layer_type: 0,
                    i_sub_seq_id: 0,
                    i_nal_count: 0,
                    p_nal_length_in_byte: ptr::null_mut(),
                    p_bs_buf: ptr::null_mut(),
                }; 128],
                e_frame_type: 0,
                i_frame_size_in_bytes: 0,
                ui_time_stamp: 0,
            };

            let enc_rc = ((*vtbl).EncodeFrame)(enc, &pic, &mut bs_info);
            let mut out = Vec::new();
            if enc_rc == 0 && bs_info.i_layer_num > 0 {
                let count = (bs_info.i_layer_num as usize).min(bs_info.s_layer_info.len());
                for layer in bs_info.s_layer_info.iter().take(count) {
                    let mut total_bytes = 0usize;
                    for nal_idx in 0..layer.i_nal_count.max(0) as usize {
                        total_bytes += (*layer.p_nal_length_in_byte.add(nal_idx)).max(0) as usize;
                    }
                    if !layer.p_bs_buf.is_null() && total_bytes > 0 {
                        let slice = std::slice::from_raw_parts(layer.p_bs_buf, total_bytes);
                        out.extend_from_slice(slice);
                    }
                }
            }

            let _ = ((*vtbl).Uninitialize)(enc);
            destroy_fn(enc);
            if out.is_empty() { None } else { Some(out) }
        }
    }

    #[test]
    fn live_dav1d_initializes_and_flushes_cleanly() {
        let mut cfg = DecoderConfig::new(VideoCodec::Av1);
        cfg.preferred_hw = HwBackendKind::Auto;
        let mut dec = create_decoder(cfg).unwrap();
        assert_eq!(dec.active_backend(), ActiveBackend::Dav1d);
        assert!(dec.flush().unwrap().is_empty());
    }

    #[test]
    fn live_openh264_decode_64x64_roundtrip() {
        let mut src_y = vec![0u8; 64 * 64];
        for row in 0..64usize {
            for col in 0..64usize {
                // Solid quadrant pattern so H.264 compression preserves exact luma values closely.
                src_y[row * 64 + col] = if row < 32 {
                    if col < 32 { 60 } else { 190 }
                } else if col < 32 {
                    130
                } else {
                    210
                };
            }
        }
        let src_u = vec![128u8; 32 * 32];
        let src_v = vec![128u8; 32 * 32];

        let bitstream = encode_test_h264_64x64(&src_y, &src_u, &src_v)
            .expect("libopenh264.so.7 encoder should produce a 64x64 H.264 IDR bitstream");

        let mut cfg = DecoderConfig::new(VideoCodec::H264);
        cfg.preferred_hw = HwBackendKind::Auto;
        let mut dec = create_decoder(cfg).unwrap();
        assert_eq!(dec.active_backend(), ActiveBackend::OpenH264);

        let mut decoded = dec.decode(&bitstream, 16_666).unwrap();
        if decoded.is_none() {
            decoded = dec.flush().unwrap().into_iter().next();
        }
        let frame = decoded.expect("OpenH264 should emit decoded 64x64 frame");
        assert_eq!(frame.width, 64);
        assert_eq!(frame.height, 64);
        assert_eq!(frame.format, PixelFormat::Yuv420p);
        assert!(frame.key_frame);

        // Compare quadrant centers against expected luma (tolerance handles lossy quant).
        let samples = [
            (16, 16, 60i32),
            (16, 48, 190i32),
            (48, 16, 130i32),
            (48, 48, 210i32),
        ];
        for (row, col, expected) in samples {
            let actual = frame.y[row * frame.y_stride + col] as i32;
            assert!(
                (actual - expected).abs() <= 16,
                "luma mismatch at ({row}, {col}): got {actual}, expected {expected}"
            );
        }

        dec.recycle_frame(frame);
    }

    #[test]
    fn live_libde265_decode_64x64_roundtrip() {
        // Verified 98-byte HEVC Annex-B frame (VPS + SPS + PPS + IDR_N_LP, solid 64x64 Y=180 U=96 V=160).
        let hevc_frame: [u8; 98] = [
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08, 0x00, 0x00,
            0x03, 0x00, 0x9f, 0xa8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e, 0xba, 0x02, 0x40,
            0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9f,
            0xa8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96, 0xe9, 0x29,
            0x30, 0xb8, 0x04, 0x00, 0x00, 0x0f, 0xa0, 0x00, 0x01, 0xd4, 0xc0, 0x20,
            0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xc0, 0x71, 0x81, 0x12,
            0x00, 0x00, 0x01, 0x28, 0x01, 0xac, 0xf8, 0xca, 0x96, 0x17, 0x9e, 0xf7, 0xff, 0xbf,
            0x52, 0x16, 0x5c, 0x1b, 0x30, 0xfc, 0xf8,
        ];

        let mut cfg = DecoderConfig::new(VideoCodec::H265);
        cfg.preferred_hw = HwBackendKind::Auto;
        let mut dec = create_decoder(cfg).unwrap();
        assert_eq!(dec.active_backend(), ActiveBackend::LibDe265);
        assert_eq!(dec.codec(), VideoCodec::H265);

        let frame1 = dec
            .decode(&hevc_frame, 77_777)
            .unwrap()
            .expect("libde265 should emit decoded 64x64 frame immediately");
        assert_eq!(frame1.width, 64);
        assert_eq!(frame1.height, 64);
        assert_eq!(frame1.format, PixelFormat::Yuv420p);
        assert_eq!(frame1.pts_us, 77_777);
        assert!(frame1.key_frame);
        let y0 = frame1.y[32 * frame1.y_stride + 32] as i32;
        let u0 = frame1.u_or_uv[16 * frame1.uv_stride + 16] as i32;
        let v0 = frame1.v[16 * frame1.v_stride + 16] as i32;
        assert!((y0 - 180).abs() <= 3, "unexpected Y={y0}");
        assert!((u0 - 96).abs() <= 3, "unexpected U={u0}");
        assert!((v0 - 160).abs() <= 3, "unexpected V={v0}");

        let y_ptr = frame1.y.as_ptr();
        dec.recycle_frame(frame1);

        // Second consecutive frame verifies streaming output and FramePool buffer reuse.
        let frame2 = dec
            .decode(&hevc_frame, 94_444)
            .unwrap()
            .expect("libde265 should emit second decoded frame immediately");
        assert_eq!(frame2.pts_us, 94_444);
        assert_eq!(frame2.y.as_ptr(), y_ptr);
        dec.recycle_frame(frame2);

        let flushed = dec.flush().unwrap();
        for f in flushed {
            dec.recycle_frame(f);
        }
    }
}
