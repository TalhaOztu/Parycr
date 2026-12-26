//! FreeBSD audio output cascade: native OSSv4 (`/dev/dsp`) → PulseAudio → `sndio`.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};
use std::io;
use std::mem;
use std::path::Path;
use std::ptr;

use crate::dynlib::DynamicLibrary;
use crate::error::AudioError;
use crate::output::{AudioBackendKind, AudioOutputConfig, AudioSink};

const O_WRONLY: c_int = 1;
const AFMT_S16_LE: c_int = 0x0000_0010;

// FreeBSD <sys/ioccom.h> encoding for <sys/soundcard.h> OSSv4 ioctls.
const IOC_IN: c_ulong = 0x8000_0000;
const IOC_INOUT: c_ulong = 0xc000_0000;
const fn ioctl_cmd(dir: c_ulong, group: u8, num: u8, len: usize) -> c_ulong {
    dir | (((len as c_ulong) & 0x1fff) << 16) | ((group as c_ulong) << 8) | (num as c_ulong)
}
const SNDCTL_DSP_SPEED: c_ulong = ioctl_cmd(IOC_INOUT, b'P', 2, mem::size_of::<c_int>());
const SNDCTL_DSP_SETFMT: c_ulong = ioctl_cmd(IOC_INOUT, b'P', 5, mem::size_of::<c_int>());
const SNDCTL_DSP_CHANNELS: c_ulong = ioctl_cmd(IOC_INOUT, b'P', 6, mem::size_of::<c_int>());
const SNDCTL_DSP_POLICY: c_ulong = ioctl_cmd(IOC_IN, b'P', 10, mem::size_of::<c_int>());

extern "C" {
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn close(fd: c_int) -> c_int;
}

fn f32_to_i16_into(src: &[f32], dst: &mut Vec<i16>) {
    dst.clear();
    dst.reserve(src.len());
    for &s in src {
        let clamped = s.clamp(-1.0, 1.0);
        dst.push((clamped * 32_767.0).round() as i16);
    }
}

struct OssSink {
    config: AudioOutputConfig,
    fd: c_int,
    scratch: Vec<i16>,
}

unsafe impl Send for OssSink {}

impl OssSink {
    fn open(config: AudioOutputConfig) -> Result<Self, AudioError> {
        let path = CString::new("/dev/dsp").map_err(|_| AudioError::InvalidConfig)?;
        let fd = unsafe { open(path.as_ptr(), O_WRONLY) };
        if fd < 0 {
            return Err(AudioError::OutputUnavailable);
        }

        let mut fmt = AFMT_S16_LE;
        let mut ch = c_int::from(config.channels);
        let mut rate = config.sample_rate as c_int;
        let mut policy: c_int = if config.buffer_ms <= 15 { 3 } else { 5 };

        let ok = unsafe {
            ioctl(fd, SNDCTL_DSP_SETFMT, &mut fmt) >= 0
                && fmt == AFMT_S16_LE
                && ioctl(fd, SNDCTL_DSP_CHANNELS, &mut ch) >= 0
                && ioctl(fd, SNDCTL_DSP_SPEED, &mut rate) >= 0
        };
        if !ok {
            unsafe {
                let _ = close(fd);
            }
            return Err(AudioError::OutputUnavailable);
        }
        // Policy tuning is advisory; ignore failure on devices that do not support it.
        unsafe {
            let _ = ioctl(fd, SNDCTL_DSP_POLICY, &mut policy);
        }

        Ok(Self {
            config,
            fd,
            scratch: Vec::new(),
        })
    }
}

impl AudioSink for OssSink {
    fn backend(&self) -> AudioBackendKind {
        AudioBackendKind::Oss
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
        f32_to_i16_into(&samples[..frames * ch], &mut self.scratch);

        let bytes = unsafe {
            std::slice::from_raw_parts(
                self.scratch.as_ptr().cast::<u8>(),
                self.scratch.len() * mem::size_of::<i16>(),
            )
        };
        let mut written = 0usize;
        while written < bytes.len() {
            let n = unsafe { write(self.fd, bytes[written..].as_ptr().cast(), bytes.len() - written) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(AudioError::OutputWriteFailed(err.to_string()));
            }
            if n == 0 {
                break;
            }
            written += n as usize;
        }
        Ok(written / (ch * mem::size_of::<i16>()))
    }
}

impl Drop for OssSink {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                let _ = close(self.fd);
            }
            self.fd = -1;
        }
    }
}

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_SAMPLE_FLOAT32LE: c_int = 5;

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
    *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    *const c_char,
    *const PaSampleSpec,
    *const c_void,
    *const PaBufferAttr,
    *mut c_int,
) -> *mut c_void;
type PaSimpleWriteFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type PaSimpleDrainFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type PaSimpleFreeFn = unsafe extern "C" fn(*mut c_void);

struct PulseSimpleSink {
    config: AudioOutputConfig,
    handle: *mut c_void,
    write: PaSimpleWriteFn,
    drain: PaSimpleDrainFn,
    free: PaSimpleFreeFn,
    _lib: DynamicLibrary,
}

unsafe impl Send for PulseSimpleSink {}

impl PulseSimpleSink {
    fn open(config: AudioOutputConfig) -> Result<Self, AudioError> {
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
        let app = CString::new(config.app_name.as_str()).map_err(|_| AudioError::InvalidConfig)?;
        let stream =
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
                app.as_ptr(),
                PA_STREAM_PLAYBACK,
                ptr::null(),
                stream.as_ptr(),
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
        AudioBackendKind::PulseAudio
    }

    fn config(&self) -> &AudioOutputConfig {
        &self.config
    }

    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError> {
        let ch = usize::from(self.config.channels);
        let frames = samples.len() / ch;
        let bytes = frames * ch * mem::size_of::<f32>();
        let mut err: c_int = 0;
        if unsafe { (self.write)(self.handle, samples.as_ptr().cast(), bytes, &mut err) } < 0 {
            return Err(AudioError::OutputWriteFailed(format!(
                "pa_simple_write failed (code {err})"
            )));
        }
        Ok(frames)
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        let mut err: c_int = 0;
        if unsafe { (self.drain)(self.handle, &mut err) } < 0 {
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

const SIO_PLAY: c_uint = 1;

/// Matches `<sndio.h>` `struct sio_par` 12-`u32` layout with extra trailing padding for ABI safety.
#[repr(C)]
#[derive(Default)]
struct SioPar {
    bits: u32,
    bps: u32,
    sig: u32,
    le: u32,
    msb: u32,
    rchan: u32,
    pchan: u32,
    rate: u32,
    appbufsz: u32,
    bufsz: u32,
    round: u32,
    xrun: u32,
    _pad: [u32; 6],
}

type SioOpenFn = unsafe extern "C" fn(*const c_char, c_uint, c_int) -> *mut c_void;
type SioInitparFn = unsafe extern "C" fn(*mut SioPar);
type SioSetparFn = unsafe extern "C" fn(*mut c_void, *mut SioPar) -> c_int;
type SioStartFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type SioWriteFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> usize;
type SioCloseFn = unsafe extern "C" fn(*mut c_void);

struct SndioSink {
    config: AudioOutputConfig,
    handle: *mut c_void,
    write: SioWriteFn,
    close: SioCloseFn,
    scratch: Vec<i16>,
    _lib: DynamicLibrary,
}

unsafe impl Send for SndioSink {}

impl SndioSink {
    fn open(config: AudioOutputConfig) -> Result<Self, AudioError> {
        let lib = DynamicLibrary::open_any(&["libsndio.so", "libsndio.so.7"])
            .ok_or(AudioError::OutputUnavailable)?;
        let (sio_open, sio_initpar, sio_setpar, sio_start, sio_write, sio_close) = unsafe {
            let sio_open = lib
                .get_symbol::<SioOpenFn>("sio_open")
                .ok_or(AudioError::OutputUnavailable)?;
            let sio_initpar = lib
                .get_symbol::<SioInitparFn>("sio_initpar")
                .ok_or(AudioError::OutputUnavailable)?;
            let sio_setpar = lib
                .get_symbol::<SioSetparFn>("sio_setpar")
                .ok_or(AudioError::OutputUnavailable)?;
            let sio_start = lib
                .get_symbol::<SioStartFn>("sio_start")
                .ok_or(AudioError::OutputUnavailable)?;
            let sio_write = lib
                .get_symbol::<SioWriteFn>("sio_write")
                .ok_or(AudioError::OutputUnavailable)?;
            let sio_close = lib
                .get_symbol::<SioCloseFn>("sio_close")
                .ok_or(AudioError::OutputUnavailable)?;
            (sio_open, sio_initpar, sio_setpar, sio_start, sio_write, sio_close)
        };

        let handle = unsafe { sio_open(ptr::null(), SIO_PLAY, 0) };
        if handle.is_null() {
            return Err(AudioError::OutputUnavailable);
        }

        let mut par = SioPar::default();
        unsafe { sio_initpar(&mut par) };
        par.bits = 16;
        par.bps = 2;
        par.sig = 1;
        par.le = 1;
        par.pchan = u32::from(config.channels);
        par.rate = config.sample_rate;
        par.appbufsz = (u64::from(config.sample_rate) * u64::from(config.buffer_ms) / 1000).max(128) as u32;

        if unsafe { sio_setpar(handle, &mut par) } == 0 || unsafe { sio_start(handle) } == 0 {
            unsafe { sio_close(handle) };
            return Err(AudioError::OutputUnavailable);
        }

        Ok(Self {
            config,
            handle,
            write: sio_write,
            close: sio_close,
            scratch: Vec::new(),
            _lib: lib,
        })
    }
}

impl AudioSink for SndioSink {
    fn backend(&self) -> AudioBackendKind {
        AudioBackendKind::Sndio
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
        f32_to_i16_into(&samples[..frames * ch], &mut self.scratch);
        let byte_len = self.scratch.len() * mem::size_of::<i16>();
        let written = unsafe { (self.write)(self.handle, self.scratch.as_ptr().cast(), byte_len) };
        Ok(written / (ch * mem::size_of::<i16>()))
    }
}

impl Drop for SndioSink {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.close)(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

pub fn probe_backends() -> Vec<AudioBackendKind> {
    let mut out = Vec::new();
    if Path::new("/dev/dsp").exists() {
        out.push(AudioBackendKind::Oss);
    }
    if DynamicLibrary::open_any(&["libpulse-simple.so.0", "libpulse-simple.so"]).is_some() {
        out.push(AudioBackendKind::PulseAudio);
    }
    if DynamicLibrary::open_any(&["libsndio.so", "libsndio.so.7"]).is_some() {
        out.push(AudioBackendKind::Sndio);
    }
    out
}

pub fn open_sink(
    config: AudioOutputConfig,
    preferred: AudioBackendKind,
) -> Result<Box<dyn AudioSink>, AudioError> {
    match preferred {
        AudioBackendKind::Auto => {
            if let Ok(sink) = OssSink::open(config.clone()) {
                return Ok(Box::new(sink));
            }
            if let Ok(sink) = PulseSimpleSink::open(config.clone()) {
                return Ok(Box::new(sink));
            }
            Ok(Box::new(SndioSink::open(config)?))
        }
        AudioBackendKind::Oss => Ok(Box::new(OssSink::open(config)?)),
        AudioBackendKind::PulseAudio => Ok(Box::new(PulseSimpleSink::open(config)?)),
        AudioBackendKind::Sndio => Ok(Box::new(SndioSink::open(config)?)),
        _ => Err(AudioError::OutputUnavailable),
    }
}
