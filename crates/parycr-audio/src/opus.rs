//! Pure-Rust RFC 6716 TOC parser and runtime-loaded `libopus` floating-point decoder.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

use crate::dynlib::DynamicLibrary;
use crate::error::AudioError;

/// Opus internal coding mode parsed from an RFC 6716 TOC byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpusMode {
    Silk,
    Hybrid,
    Celt,
}

/// Opus audio bandwidth parsed from an RFC 6716 TOC byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpusBandwidth {
    Narrowband,
    Mediumband,
    Wideband,
    SuperWideband,
    Fullband,
}

/// Decoded metadata from the RFC 6716 Table-of-Contents (TOC) header of an Opus packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpusTocInfo {
    pub mode: OpusMode,
    pub bandwidth: OpusBandwidth,
    pub frame_duration_us: u32,
    pub stereo: bool,
    pub frame_count: u8,
}

impl OpusTocInfo {
    /// Returns the total encoded duration of all frames in this packet, in microseconds.
    pub const fn total_duration_us(self) -> u32 {
        self.frame_duration_us * self.frame_count as u32
    }

    /// Returns the total decoded PCM sample count per channel at `sample_rate`.
    pub fn samples_per_channel(self, sample_rate: u32) -> usize {
        ((u64::from(self.total_duration_us()) * u64::from(sample_rate)) / 1_000_000) as usize
    }
}

/// Parses an RFC 6716 Opus packet TOC byte (and optional frame-count byte for code 3).
pub fn parse_opus_toc(packet: &[u8]) -> Option<OpusTocInfo> {
    let &toc = packet.first()?;
    let config = (toc >> 3) & 0x1f;
    let stereo = (toc & 0x04) != 0;
    let code = toc & 0x03;

    let (mode, bandwidth, frame_duration_us) = match config {
        0..=3 => (
            OpusMode::Silk,
            OpusBandwidth::Narrowband,
            silk_frame_us(config & 0x03),
        ),
        4..=7 => (
            OpusMode::Silk,
            OpusBandwidth::Mediumband,
            silk_frame_us(config & 0x03),
        ),
        8..=11 => (
            OpusMode::Silk,
            OpusBandwidth::Wideband,
            silk_frame_us(config & 0x03),
        ),
        12..=13 => (
            OpusMode::Hybrid,
            OpusBandwidth::SuperWideband,
            hybrid_frame_us(config & 0x01),
        ),
        14..=15 => (
            OpusMode::Hybrid,
            OpusBandwidth::Fullband,
            hybrid_frame_us(config & 0x01),
        ),
        16..=19 => (
            OpusMode::Celt,
            OpusBandwidth::Narrowband,
            celt_frame_us(config & 0x03),
        ),
        20..=23 => (
            OpusMode::Celt,
            OpusBandwidth::Wideband,
            celt_frame_us(config & 0x03),
        ),
        24..=27 => (
            OpusMode::Celt,
            OpusBandwidth::SuperWideband,
            celt_frame_us(config & 0x03),
        ),
        28..=31 => (
            OpusMode::Celt,
            OpusBandwidth::Fullband,
            celt_frame_us(config & 0x03),
        ),
        _ => return None,
    };

    let frame_count = match code {
        0 => 1,
        1 | 2 => 2,
        3 => {
            let &count_byte = packet.get(1)?;
            let m = count_byte & 0x3f;
            if m == 0 || m > 48 {
                return None;
            }
            m
        }
        _ => return None,
    };

    Some(OpusTocInfo {
        mode,
        bandwidth,
        frame_duration_us,
        stereo,
        frame_count,
    })
}

const fn silk_frame_us(idx: u8) -> u32 {
    match idx {
        0 => 10_000,
        1 => 20_000,
        2 => 40_000,
        _ => 60_000,
    }
}

const fn hybrid_frame_us(idx: u8) -> u32 {
    if idx == 0 {
        10_000
    } else {
        20_000
    }
}

const fn celt_frame_us(idx: u8) -> u32 {
    match idx {
        0 => 2_500,
        1 => 5_000,
        2 => 10_000,
        _ => 20_000,
    }
}

fn valid_opus_sample_rate(rate: u32) -> bool {
    matches!(rate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000)
}

#[cfg(target_os = "windows")]
const OPUS_LIB_CANDIDATES: &[&str] = &["opus.dll", "libopus-0.dll", "libopus.dll"];
#[cfg(target_os = "macos")]
const OPUS_LIB_CANDIDATES: &[&str] = &[
    "libopus.0.dylib",
    "libopus.dylib",
    "/opt/homebrew/lib/libopus.dylib",
    "/usr/local/lib/libopus.dylib",
];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const OPUS_LIB_CANDIDATES: &[&str] = &["libopus.so.0", "libopus.so"];

type OpusDecoderCreateFn =
    unsafe extern "C" fn(fs: c_int, channels: c_int, error: *mut c_int) -> *mut c_void;
type OpusDecodeFloatFn = unsafe extern "C" fn(
    st: *mut c_void,
    data: *const u8,
    len: i32,
    pcm: *mut f32,
    frame_size: c_int,
    decode_fec: c_int,
) -> c_int;
type OpusDecoderDestroyFn = unsafe extern "C" fn(st: *mut c_void);
type OpusStrerrorFn = unsafe extern "C" fn(error: c_int) -> *const c_char;

struct LibOpusDecoder {
    state: *mut c_void,
    decode_float: OpusDecodeFloatFn,
    destroy: OpusDecoderDestroyFn,
    strerror: Option<OpusStrerrorFn>,
    // Keep the loaded library alive until after `destroy` runs in `Drop`.
    _lib: DynamicLibrary,
}

unsafe impl Send for LibOpusDecoder {}

impl LibOpusDecoder {
    fn load(sample_rate: u32, channels: u16) -> Result<Option<Self>, AudioError> {
        let Some(lib) = DynamicLibrary::open_any(OPUS_LIB_CANDIDATES) else {
            return Ok(None);
        };
        let (create, decode_float, destroy, strerror) = unsafe {
            let Some(create) = lib.get_symbol::<OpusDecoderCreateFn>("opus_decoder_create") else {
                return Ok(None);
            };
            let Some(decode_float) = lib.get_symbol::<OpusDecodeFloatFn>("opus_decode_float")
            else {
                return Ok(None);
            };
            let Some(destroy) = lib.get_symbol::<OpusDecoderDestroyFn>("opus_decoder_destroy")
            else {
                return Ok(None);
            };
            let strerror = lib.get_symbol::<OpusStrerrorFn>("opus_strerror");
            (create, decode_float, destroy, strerror)
        };

        let mut err: c_int = 0;
        let state = unsafe { create(sample_rate as c_int, c_int::from(channels), &mut err) };
        if state.is_null() || err != 0 {
            if !state.is_null() {
                unsafe { destroy(state) };
            }
            return Err(AudioError::DecodeFailed(err));
        }

        Ok(Some(Self {
            state,
            decode_float,
            destroy,
            strerror,
            _lib: lib,
        }))
    }
}

impl Drop for LibOpusDecoder {
    fn drop(&mut self) {
        if !self.state.is_null() {
            unsafe { (self.destroy)(self.state) };
            self.state = ptr::null_mut();
        }
    }
}

enum DecoderBackend {
    LibOpus(LibOpusDecoder),
    Silence,
}

/// Opus decoder using runtime-loaded `libopus` with clean silence fallback if absent.
pub struct OpusDecoder {
    sample_rate: u32,
    channels: u16,
    backend: DecoderBackend,
}

impl OpusDecoder {
    /// Creates an Opus decoder for the given sample rate and channel count (`1` or `2`).
    ///
    /// If `libopus` is not installed at runtime, falls back cleanly to outputting silence
    /// sized from RFC 6716 TOC metadata rather than failing playback startup.
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, AudioError> {
        if !valid_opus_sample_rate(sample_rate) || !matches!(channels, 1 | 2) {
            return Err(AudioError::InvalidConfig);
        }
        let backend = match LibOpusDecoder::load(sample_rate, channels)? {
            Some(native) => DecoderBackend::LibOpus(native),
            None => DecoderBackend::Silence,
        };
        Ok(Self {
            sample_rate,
            channels,
            backend,
        })
    }

    /// Creates an Opus decoder that returns [`AudioError::DecoderUnavailable`] if `libopus`
    /// cannot be loaded at runtime.
    pub fn new_native(sample_rate: u32, channels: u16) -> Result<Self, AudioError> {
        let dec = Self::new(sample_rate, channels)?;
        if !dec.is_libopus_loaded() {
            return Err(AudioError::DecoderUnavailable);
        }
        Ok(dec)
    }

    /// Returns `true` when real `libopus` decoding is active.
    pub fn is_libopus_loaded(&self) -> bool {
        matches!(self.backend, DecoderBackend::LibOpus(_))
    }

    /// Configured output sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Configured output channel count (`1` or `2`).
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Returns the human-readable `opus_strerror` message when `libopus` is loaded.
    pub fn error_string(&self, code: i32) -> Option<String> {
        match &self.backend {
            DecoderBackend::LibOpus(native) => {
                let func = native.strerror?;
                let ptr = unsafe { func(code) };
                if ptr.is_null() {
                    None
                } else {
                    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
                }
            }
            DecoderBackend::Silence => None,
        }
    }

    /// Decodes an Opus packet into interleaved `f32` PCM samples in `out`.
    ///
    /// Returns the number of decoded PCM samples **per channel**.
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize, AudioError> {
        if packet.is_empty() {
            let default_frame = (self.sample_rate / 50) as usize;
            return self.decode_plc(default_frame, out);
        }
        let ch = usize::from(self.channels);
        let max_frame_size = out.len() / ch;
        if max_frame_size == 0 || packet.len() > i32::MAX as usize {
            return Err(AudioError::InvalidConfig);
        }

        match &mut self.backend {
            DecoderBackend::LibOpus(native) => {
                let ret = unsafe {
                    (native.decode_float)(
                        native.state,
                        packet.as_ptr(),
                        packet.len() as i32,
                        out.as_mut_ptr(),
                        max_frame_size as c_int,
                        0,
                    )
                };
                if ret < 0 {
                    return Err(AudioError::DecodeFailed(ret));
                }
                Ok(ret as usize)
            }
            DecoderBackend::Silence => {
                let fallback = (self.sample_rate / 50) as usize;
                let samples = parse_opus_toc(packet)
                    .map_or(fallback, |toc| toc.samples_per_channel(self.sample_rate))
                    .min(max_frame_size);
                out[..samples * ch].fill(0.0);
                Ok(samples)
            }
        }
    }

    /// Invokes native Opus Packet Loss Concealment (NULL packet pointer) for `frame_samples`.
    ///
    /// Returns the number of concealed PCM samples **per channel**.
    pub fn decode_plc(&mut self, frame_samples: usize, out: &mut [f32]) -> Result<usize, AudioError> {
        let ch = usize::from(self.channels);
        if frame_samples == 0 || out.len() < frame_samples.saturating_mul(ch) {
            return Err(AudioError::InvalidConfig);
        }
        match &mut self.backend {
            DecoderBackend::LibOpus(native) => {
                let ret = unsafe {
                    (native.decode_float)(
                        native.state,
                        ptr::null(),
                        0,
                        out.as_mut_ptr(),
                        frame_samples as c_int,
                        0,
                    )
                };
                if ret < 0 {
                    return Err(AudioError::DecodeFailed(ret));
                }
                Ok(ret as usize)
            }
            DecoderBackend::Silence => {
                out[..frame_samples * ch].fill(0.0);
                Ok(frame_samples)
            }
        }
    }
}

#[cfg(test)]
pub(crate) struct OpusEncoder {
    state: *mut c_void,
    encode_float: unsafe extern "C" fn(
        st: *mut c_void,
        pcm: *const f32,
        frame_size: c_int,
        data: *mut u8,
        max_data_bytes: i32,
    ) -> c_int,
    destroy: unsafe extern "C" fn(st: *mut c_void),
    channels: u16,
    _lib: DynamicLibrary,
}

#[cfg(test)]
impl OpusEncoder {
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, AudioError> {
        const OPUS_APPLICATION_AUDIO: c_int = 2049;
        let lib = DynamicLibrary::open_any(OPUS_LIB_CANDIDATES).ok_or(AudioError::DecoderUnavailable)?;
        type CreateFn = unsafe extern "C" fn(c_int, c_int, c_int, *mut c_int) -> *mut c_void;
        type EncodeFn =
            unsafe extern "C" fn(*mut c_void, *const f32, c_int, *mut u8, i32) -> c_int;
        type DestroyFn = unsafe extern "C" fn(*mut c_void);

        let (create, encode_float, destroy) = unsafe {
            let create = lib
                .get_symbol::<CreateFn>("opus_encoder_create")
                .ok_or(AudioError::DecoderUnavailable)?;
            let encode_float = lib
                .get_symbol::<EncodeFn>("opus_encode_float")
                .ok_or(AudioError::DecoderUnavailable)?;
            let destroy = lib
                .get_symbol::<DestroyFn>("opus_encoder_destroy")
                .ok_or(AudioError::DecoderUnavailable)?;
            (create, encode_float, destroy)
        };

        let mut err: c_int = 0;
        let state = unsafe {
            create(
                sample_rate as c_int,
                c_int::from(channels),
                OPUS_APPLICATION_AUDIO,
                &mut err,
            )
        };
        if state.is_null() || err != 0 {
            if !state.is_null() {
                unsafe { destroy(state) };
            }
            return Err(AudioError::DecodeFailed(err));
        }

        Ok(Self {
            state,
            encode_float,
            destroy,
            channels,
            _lib: lib,
        })
    }

    pub fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize, AudioError> {
        let frame_size = pcm.len() / usize::from(self.channels);
        let ret = unsafe {
            (self.encode_float)(
                self.state,
                pcm.as_ptr(),
                frame_size as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if ret < 0 {
            return Err(AudioError::DecodeFailed(ret));
        }
        Ok(ret as usize)
    }
}

#[cfg(test)]
impl Drop for OpusEncoder {
    fn drop(&mut self) {
        if !self.state.is_null() {
            unsafe { (self.destroy)(self.state) };
            self.state = ptr::null_mut();
        }
    }
}
