//! Windows audio output via runtime-loaded `winmm.dll` (`waveOut*`) plus WASAPI probe.

use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::thread;
use std::time::Duration;

use crate::dynlib::DynamicLibrary;
use crate::error::AudioError;
use crate::output::{AudioBackendKind, AudioOutputConfig, AudioSink};

const WAVE_MAPPER: u32 = u32::MAX;
const WAVE_FORMAT_PCM: u16 = 1;
const CALLBACK_NULL: u32 = 0;
const MMSYSERR_NOERROR: u32 = 0;
const WHDR_DONE: u32 = 0x0000_0001;
const WHDR_PREPARED: u32 = 0x0000_0002;
const RING_SLOTS: usize = 4;

#[repr(C)]
struct WaveFormatEx {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

#[repr(C)]
struct WaveHdr {
    lp_data: *mut u8,
    dw_buffer_length: u32,
    dw_bytes_recorded: u32,
    dw_user: usize,
    dw_flags: u32,
    dw_loops: u32,
    lp_next: *mut WaveHdr,
    reserved: usize,
}

type WaveOutOpenFn = unsafe extern "system" fn(
    phwo: *mut *mut c_void,
    u_device_id: u32,
    pwfx: *const WaveFormatEx,
    dw_callback: usize,
    dw_instance: usize,
    fdw_open: u32,
) -> u32;
type WaveOutPrepareHeaderFn =
    unsafe extern "system" fn(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
type WaveOutUnprepareHeaderFn =
    unsafe extern "system" fn(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
type WaveOutWriteFn =
    unsafe extern "system" fn(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
type WaveOutResetFn = unsafe extern "system" fn(hwo: *mut c_void) -> u32;
type WaveOutCloseFn = unsafe extern "system" fn(hwo: *mut c_void) -> u32;

struct Slot {
    hdr: Box<WaveHdr>,
    data: Vec<i16>,
    in_flight: bool,
}

struct WaveOutSink {
    config: AudioOutputConfig,
    handle: *mut c_void,
    slots: Vec<Slot>,
    next_slot: usize,
    prepare: WaveOutPrepareHeaderFn,
    unprepare: WaveOutUnprepareHeaderFn,
    write: WaveOutWriteFn,
    reset: WaveOutResetFn,
    close: WaveOutCloseFn,
    _lib: DynamicLibrary,
}

unsafe impl Send for WaveOutSink {}

impl WaveOutSink {
    fn open(config: AudioOutputConfig) -> Result<Self, AudioError> {
        let lib = DynamicLibrary::open("winmm.dll").ok_or(AudioError::OutputUnavailable)?;
        let (open, prepare, unprepare, write, reset, close) = unsafe {
            let open = lib
                .get_symbol::<WaveOutOpenFn>("waveOutOpen")
                .ok_or(AudioError::OutputUnavailable)?;
            let prepare = lib
                .get_symbol::<WaveOutPrepareHeaderFn>("waveOutPrepareHeader")
                .ok_or(AudioError::OutputUnavailable)?;
            let unprepare = lib
                .get_symbol::<WaveOutUnprepareHeaderFn>("waveOutUnprepareHeader")
                .ok_or(AudioError::OutputUnavailable)?;
            let write = lib
                .get_symbol::<WaveOutWriteFn>("waveOutWrite")
                .ok_or(AudioError::OutputUnavailable)?;
            let reset = lib
                .get_symbol::<WaveOutResetFn>("waveOutReset")
                .ok_or(AudioError::OutputUnavailable)?;
            let close = lib
                .get_symbol::<WaveOutCloseFn>("waveOutClose")
                .ok_or(AudioError::OutputUnavailable)?;
            (open, prepare, unprepare, write, reset, close)
        };

        let block_align = config.channels.saturating_mul(2);
        let fmt = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: config.channels,
            n_samples_per_sec: config.sample_rate,
            n_avg_bytes_per_sec: config.sample_rate.saturating_mul(u32::from(block_align)),
            n_block_align: block_align,
            w_bits_per_sample: 16,
            cb_size: 0,
        };

        let mut handle: *mut c_void = ptr::null_mut();
        let rc = unsafe { open(&mut handle, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) };
        if rc != MMSYSERR_NOERROR || handle.is_null() {
            return Err(AudioError::OutputUnavailable);
        }

        let mut slots = Vec::with_capacity(RING_SLOTS);
        for _ in 0..RING_SLOTS {
            slots.push(Slot {
                hdr: Box::new(WaveHdr {
                    lp_data: ptr::null_mut(),
                    dw_buffer_length: 0,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: 0,
                    dw_loops: 0,
                    lp_next: ptr::null_mut(),
                    reserved: 0,
                }),
                data: Vec::new(),
                in_flight: false,
            });
        }

        Ok(Self {
            config,
            handle,
            slots,
            next_slot: 0,
            prepare,
            unprepare,
            write,
            reset,
            close,
            _lib: lib,
        })
    }

    fn reclaim_slot(&mut self, idx: usize) {
        let slot = &mut self.slots[idx];
        if !slot.in_flight {
            return;
        }
        for _ in 0..200 {
            if (slot.hdr.dw_flags & WHDR_DONE) != 0 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        if (slot.hdr.dw_flags & WHDR_PREPARED) != 0 {
            unsafe {
                let _ = (self.unprepare)(
                    self.handle,
                    slot.hdr.as_mut(),
                    mem::size_of::<WaveHdr>() as u32,
                );
            }
        }
        slot.in_flight = false;
    }
}

impl AudioSink for WaveOutSink {
    fn backend(&self) -> AudioBackendKind {
        if wasapi_available() {
            AudioBackendKind::Wasapi
        } else {
            AudioBackendKind::Auto
        }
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

        let idx = self.next_slot;
        self.next_slot = (self.next_slot + 1) % self.slots.len();
        self.reclaim_slot(idx);

        let slot = &mut self.slots[idx];
        slot.data.clear();
        slot.data.reserve(frames * ch);
        for &s in &samples[..frames * ch] {
            slot.data.push((s.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
        }

        let byte_len = slot.data.len() * mem::size_of::<i16>();
        slot.hdr.lp_data = slot.data.as_mut_ptr().cast();
        slot.hdr.dw_buffer_length = byte_len as u32;
        slot.hdr.dw_flags = 0;

        let hdr_size = mem::size_of::<WaveHdr>() as u32;
        let rc_prep = unsafe { (self.prepare)(self.handle, slot.hdr.as_mut(), hdr_size) };
        if rc_prep != MMSYSERR_NOERROR {
            return Err(AudioError::OutputWriteFailed(format!(
                "waveOutPrepareHeader failed (code {rc_prep})"
            )));
        }
        let rc_write = unsafe { (self.write)(self.handle, slot.hdr.as_mut(), hdr_size) };
        if rc_write != MMSYSERR_NOERROR {
            unsafe {
                let _ = (self.unprepare)(self.handle, slot.hdr.as_mut(), hdr_size);
            }
            return Err(AudioError::OutputWriteFailed(format!(
                "waveOutWrite failed (code {rc_write})"
            )));
        }
        slot.in_flight = true;
        Ok(frames)
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        for idx in 0..self.slots.len() {
            self.reclaim_slot(idx);
        }
        Ok(())
    }
}

impl Drop for WaveOutSink {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = (self.reset)(self.handle);
            }
            let hdr_size = mem::size_of::<WaveHdr>() as u32;
            for slot in &mut self.slots {
                if slot.in_flight || (slot.hdr.dw_flags & WHDR_PREPARED) != 0 {
                    unsafe {
                        let _ = (self.unprepare)(self.handle, slot.hdr.as_mut(), hdr_size);
                    }
                    slot.in_flight = false;
                }
            }
            unsafe {
                let _ = (self.close)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

fn wasapi_available() -> bool {
    DynamicLibrary::open("mmdevapi.dll").is_some() && DynamicLibrary::open("ole32.dll").is_some()
}

pub fn probe_backends() -> Vec<AudioBackendKind> {
    let mut out = Vec::new();
    if wasapi_available() {
        out.push(AudioBackendKind::Wasapi);
    }
    out
}

pub fn open_sink(
    config: AudioOutputConfig,
    preferred: AudioBackendKind,
) -> Result<Box<dyn AudioSink>, AudioError> {
    match preferred {
        AudioBackendKind::Auto | AudioBackendKind::Wasapi => Ok(Box::new(WaveOutSink::open(config)?)),
        _ => Err(AudioError::OutputUnavailable),
    }
}
