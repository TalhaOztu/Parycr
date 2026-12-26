//! Linux audio output cascade: PipeWire/PulseAudio (`libpulse-simple.so.0`) → ALSA (`libasound.so.2`).

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::mem;
use std::ptr;

use crate::dynlib::DynamicLibrary;
use crate::error::AudioError;
use crate::output::{AudioBackendKind, AudioOutputConfig, AudioSink};

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_SAMPLE_FLOAT32LE: c_int = 5;

const SND_PCM_STREAM_PLAYBACK: c_int = 0;
const SND_PCM_FORMAT_FLOAT_LE: c_int = 14;
const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

type PaSimpleNewFn = unsafe extern "C" fn(
    server: *const c_char,
    name: *const c_char,
    dir: c_int,
    dev: *const c_char,
    stream_name: *const c_char,
    ss: *const PaSampleSpec,
    map: *const c_void,
    attr: *const PaBufferAttr,
    error: *mut c_int,
) -> *mut c_void;
type PaSimpleWriteFn = unsafe extern "C" fn(
    s: *mut c_void,
    data: *const c_void,
    bytes: usize,
    error: *mut c_int,
) -> c_int;
type PaSimpleDrainFn = unsafe extern "C" fn(s: *mut c_void, error: *mut c_int) -> c_int;
type PaSimpleFreeFn = unsafe extern "C" fn(s: *mut c_void);

struct PulseSimpleSink {
    backend_kind: AudioBackendKind,
    config: AudioOutputConfig,
    handle: *mut c_void,
    write: PaSimpleWriteFn,
    drain: PaSimpleDrainFn,
    free: PaSimpleFreeFn,
    _lib: DynamicLibrary,
}

unsafe impl Send for PulseSimpleSink {}

impl PulseSimpleSink {
    fn open(config: AudioOutputConfig, backend_kind: AudioBackendKind) -> Result<Self, AudioError> {
        let lib = DynamicLibrary::open_any(&["libpulse-simple.so.0", "libpulse-simple.so"])
            .ok_or(AudioError::OutputUnavailable)?;
        let (pa_new, pa_write, pa_drain, pa_free) = unsafe {
            let pa_new = lib
                .get_symbol::<PaSimpleNewFn>("pa_simple_new")
                .ok_or(AudioError::OutputUnavailable)?;
            let pa_write = lib
                .get_symbol::<PaSimpleWriteFn>("pa_simple_write")
                .ok_or(AudioError::OutputUnavailable)?;
            let pa_drain = lib
                .get_symbol::<PaSimpleDrainFn>("pa_simple_drain")
                .ok_or(AudioError::OutputUnavailable)?;
            let pa_free = lib
                .get_symbol::<PaSimpleFreeFn>("pa_simple_free")
                .ok_or(AudioError::OutputUnavailable)?;
            (pa_new, pa_write, pa_drain, pa_free)
        };

        let app_name =
            CString::new(config.app_name.as_str()).map_err(|_| AudioError::InvalidConfig)?;
        let stream_name =
            CString::new(config.stream_name.as_str()).map_err(|_| AudioError::InvalidConfig)?;

        let bytes_per_frame = u64::from(config.channels) * mem::size_of::<f32>() as u64;
        let tlength = ((u64::from(config.sample_rate) * bytes_per_frame * u64::from(config.buffer_ms))
            / 1000)
            .max(bytes_per_frame * 64)
            .min(u64::from(u32::MAX)) as u32;

        let ss = PaSampleSpec {
            format: PA_SAMPLE_FLOAT32LE,
            rate: config.sample_rate,
            channels: config.channels as u8,
        };
        let attr = PaBufferAttr {
            maxlength: tlength.saturating_mul(3),
            tlength,
            prebuf: tlength / 2,
            minreq: (tlength / 4).max(bytes_per_frame as u32),
            fragsize: u32::MAX,
        };

        let mut err: c_int = 0;
        let handle = unsafe {
            pa_new(
                ptr::null(),
                app_name.as_ptr(),
                PA_STREAM_PLAYBACK,
                ptr::null(),
                stream_name.as_ptr(),
                &ss,
                ptr::null(),
                &attr,
                &mut err,
            )
        };
        if handle.is_null() {
            return Err(AudioError::OutputUnavailable);
        }

        Ok(Self {
            backend_kind,
            config,
            handle,
            write: pa_write,
            drain: pa_drain,
            free: pa_free,
            _lib: lib,
        })
    }
}

impl AudioSink for PulseSimpleSink {
    fn backend(&self) -> AudioBackendKind {
        self.backend_kind
    }

    fn config(&self) -> &AudioOutputConfig {
        &self.config
    }

    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError> {
        let ch = usize::from(self.config.channels);
        let frames = samples.len() / ch;
        if frames == 0 {
            return Ok(0);
        }
        let bytes = frames * ch * mem::size_of::<f32>();
        let mut err: c_int = 0;
        let ret = unsafe { (self.write)(self.handle, samples.as_ptr().cast(), bytes, &mut err) };
        if ret < 0 {
            return Err(AudioError::OutputWriteFailed(format!(
                "pa_simple_write failed (code {err})"
            )));
        }
        Ok(frames)
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        let mut err: c_int = 0;
        let ret = unsafe { (self.drain)(self.handle, &mut err) };
        if ret < 0 {
            return Err(AudioError::OutputWriteFailed(format!(
                "pa_simple_drain failed (code {err})"
            )));
        }
        Ok(())
    }
}

impl Drop for PulseSimpleSink {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.free)(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

type SndPcmOpenFn =
    unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
type SndPcmSetParamsFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
type SndPcmWriteiFn = unsafe extern "C" fn(*mut c_void, *const c_void, c_ulong) -> c_long;
type SndPcmRecoverFn = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
type SndPcmDrainFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type SndPcmCloseFn = unsafe extern "C" fn(*mut c_void) -> c_int;

struct AlsaSink {
    config: AudioOutputConfig,
    pcm: *mut c_void,
    writei: SndPcmWriteiFn,
    recover: SndPcmRecoverFn,
    drain: SndPcmDrainFn,
    close: SndPcmCloseFn,
    _lib: DynamicLibrary,
}

unsafe impl Send for AlsaSink {}

impl AlsaSink {
    fn open(config: AudioOutputConfig) -> Result<Self, AudioError> {
        let lib = DynamicLibrary::open_any(&["libasound.so.2", "libasound.so"])
            .ok_or(AudioError::OutputUnavailable)?;
        let (open, set_params, writei, recover, drain, close) = unsafe {
            let open = lib
                .get_symbol::<SndPcmOpenFn>("snd_pcm_open")
                .ok_or(AudioError::OutputUnavailable)?;
            let set_params = lib
                .get_symbol::<SndPcmSetParamsFn>("snd_pcm_set_params")
                .ok_or(AudioError::OutputUnavailable)?;
            let writei = lib
                .get_symbol::<SndPcmWriteiFn>("snd_pcm_writei")
                .ok_or(AudioError::OutputUnavailable)?;
            let recover = lib
                .get_symbol::<SndPcmRecoverFn>("snd_pcm_recover")
                .ok_or(AudioError::OutputUnavailable)?;
            let drain = lib
                .get_symbol::<SndPcmDrainFn>("snd_pcm_drain")
                .ok_or(AudioError::OutputUnavailable)?;
            let close = lib
                .get_symbol::<SndPcmCloseFn>("snd_pcm_close")
                .ok_or(AudioError::OutputUnavailable)?;
            (open, set_params, writei, recover, drain, close)
        };

        let dev = CString::new("default").map_err(|_| AudioError::InvalidConfig)?;
        let mut pcm: *mut c_void = ptr::null_mut();
        if unsafe { open(&mut pcm, dev.as_ptr(), SND_PCM_STREAM_PLAYBACK, 0) } < 0 || pcm.is_null() {
            return Err(AudioError::OutputUnavailable);
        }

        let latency_us = config.buffer_ms.saturating_mul(1000).max(5_000);
        let rc = unsafe {
            set_params(
                pcm,
                SND_PCM_FORMAT_FLOAT_LE,
                SND_PCM_ACCESS_RW_INTERLEAVED,
                c_uint::from(config.channels),
                config.sample_rate,
                1,
                latency_us,
            )
        };
        if rc < 0 {
            unsafe {
                let _ = close(pcm);
            }
            return Err(AudioError::OutputUnavailable);
        }

        Ok(Self {
            config,
            pcm,
            writei,
            recover,
            drain,
            close,
            _lib: lib,
        })
    }
}

impl AudioSink for AlsaSink {
    fn backend(&self) -> AudioBackendKind {
        AudioBackendKind::Alsa
    }

    fn config(&self) -> &AudioOutputConfig {
        &self.config
    }

    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError> {
        let ch = usize::from(self.config.channels);
        let total_frames = samples.len() / ch;
        let mut offset = 0usize;
        while offset < total_frames {
            let remaining = total_frames - offset;
            let ptr = unsafe { samples.as_ptr().add(offset * ch) };
            let ret = unsafe { (self.writei)(self.pcm, ptr.cast(), remaining as c_ulong) };
            if ret < 0 {
                let rec = unsafe { (self.recover)(self.pcm, ret as c_int, 1) };
                if rec < 0 {
                    return Err(AudioError::OutputWriteFailed(format!(
                        "snd_pcm_writei/recover failed (code {rec})"
                    )));
                }
                continue;
            }
            if ret == 0 {
                break;
            }
            offset += ret as usize;
        }
        Ok(offset)
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        let rc = unsafe { (self.drain)(self.pcm) };
        if rc < 0 {
            return Err(AudioError::OutputWriteFailed(format!(
                "snd_pcm_drain failed (code {rc})"
            )));
        }
        Ok(())
    }
}

impl Drop for AlsaSink {
    fn drop(&mut self) {
        if !self.pcm.is_null() {
            unsafe {
                let _ = (self.close)(self.pcm);
            }
            self.pcm = ptr::null_mut();
        }
    }
}

fn pipewire_lib_present() -> bool {
    DynamicLibrary::open_any(&["libpipewire-0.3.so.0", "libpipewire-0.3.so"]).is_some()
}

fn pulse_simple_lib_present() -> bool {
    DynamicLibrary::open_any(&["libpulse-simple.so.0", "libpulse-simple.so"]).is_some()
}

fn alsa_lib_present() -> bool {
    DynamicLibrary::open_any(&["libasound.so.2", "libasound.so"]).is_some()
}

pub fn probe_backends() -> Vec<AudioBackendKind> {
    let mut out = Vec::new();
    if pipewire_lib_present() {
        out.push(AudioBackendKind::PipeWire);
    }
    if pulse_simple_lib_present() {
        out.push(AudioBackendKind::PulseAudio);
    }
    if alsa_lib_present() {
        out.push(AudioBackendKind::Alsa);
    }
    out
}

pub fn open_sink(
    config: AudioOutputConfig,
    preferred: AudioBackendKind,
) -> Result<Box<dyn AudioSink>, AudioError> {
    match preferred {
        AudioBackendKind::Auto => {
            // Prefer PipeWire (via pipewire-pulse) / PulseAudio, then fall back to ALSA.
            let label = if pipewire_lib_present() {
                AudioBackendKind::PipeWire
            } else {
                AudioBackendKind::PulseAudio
            };
            if let Ok(sink) = PulseSimpleSink::open(config.clone(), label) {
                return Ok(Box::new(sink));
            }
            Ok(Box::new(AlsaSink::open(config)?))
        }
        AudioBackendKind::PipeWire => {
            if !pipewire_lib_present() {
                return Err(AudioError::OutputUnavailable);
            }
            Ok(Box::new(PulseSimpleSink::open(
                config,
                AudioBackendKind::PipeWire,
            )?))
        }
        AudioBackendKind::PulseAudio => Ok(Box::new(PulseSimpleSink::open(
            config,
            AudioBackendKind::PulseAudio,
        )?)),
        AudioBackendKind::Alsa => Ok(Box::new(AlsaSink::open(config)?)),
        _ => Err(AudioError::OutputUnavailable),
    }
}
