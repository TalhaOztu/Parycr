//! macOS audio output via runtime-loaded `AudioToolbox.framework` (`AudioQueue`).

use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::{Condvar, Mutex};

use crate::dynlib::DynamicLibrary;
use crate::error::AudioError;
use crate::output::{AudioBackendKind, AudioOutputConfig, AudioSink};

const AUDIO_TOOLBOX_CANDIDATES: &[&str] = &[
    "/System/Library/Frameworks/AudioToolbox.framework/AudioToolbox",
    "AudioToolbox.framework/AudioToolbox",
];

const K_AUDIO_FORMAT_LINEAR_PCM: u32 = 0x6c70_636d; // 'lpcm'
const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const QUEUE_BUFFER_COUNT: usize = 3;

#[repr(C)]
struct AudioStreamBasicDescription {
    m_sample_rate: f64,
    m_format_id: u32,
    m_format_flags: u32,
    m_bytes_per_packet: u32,
    m_frames_per_packet: u32,
    m_bytes_per_frame: u32,
    m_channels_per_frame: u32,
    m_bits_per_channel: u32,
    m_reserved: u32,
}

#[repr(C)]
struct AudioQueueBuffer {
    m_audio_data_bytes_capacity: u32,
    m_audio_data: *mut c_void,
    m_audio_data_byte_size: u32,
    m_user_data: *mut c_void,
    m_packet_description_capacity: u32,
    m_packet_descriptions: *const c_void,
    m_packet_description_count: u32,
}

type AudioQueueOutputCallback =
    unsafe extern "C" fn(in_user_data: *mut c_void, in_aq: *mut c_void, in_buffer: *mut AudioQueueBuffer);

type AudioQueueNewOutputFn = unsafe extern "C" fn(
    in_format: *const AudioStreamBasicDescription,
    in_callback_proc: AudioQueueOutputCallback,
    in_user_data: *mut c_void,
    in_callback_run_loop: *mut c_void,
    in_callback_run_loop_mode: *mut c_void,
    in_flags: u32,
    out_aq: *mut *mut c_void,
) -> i32;
type AudioQueueAllocateBufferFn =
    unsafe extern "C" fn(in_aq: *mut c_void, in_buffer_byte_size: u32, out_buffer: *mut *mut AudioQueueBuffer) -> i32;
type AudioQueueEnqueueBufferFn = unsafe extern "C" fn(
    in_aq: *mut c_void,
    in_buffer: *mut AudioQueueBuffer,
    in_num_packet_descs: u32,
    in_packet_descs: *const c_void,
) -> i32;
type AudioQueueStartFn = unsafe extern "C" fn(in_aq: *mut c_void, in_start_time: *const c_void) -> i32;
type AudioQueueStopFn = unsafe extern "C" fn(in_aq: *mut c_void, in_immediate: u8) -> i32;
type AudioQueueDisposeFn = unsafe extern "C" fn(in_aq: *mut c_void, in_immediate: u8) -> i32;

struct PoolState {
    free_buffers: Mutex<Vec<usize>>,
    cv: Condvar,
}

unsafe extern "C" fn aq_output_callback(
    in_user_data: *mut c_void,
    _in_aq: *mut c_void,
    in_buffer: *mut AudioQueueBuffer,
) {
    if in_user_data.is_null() || in_buffer.is_null() {
        return;
    }
    let pool = &*(in_user_data.cast::<PoolState>());
    if let Ok(mut guard) = pool.free_buffers.lock() {
        guard.push(in_buffer as usize);
        pool.cv.notify_one();
    }
}

struct AudioQueueSink {
    config: AudioOutputConfig,
    queue: *mut c_void,
    started: bool,
    pool: Box<PoolState>,
    enqueue: AudioQueueEnqueueBufferFn,
    start: AudioQueueStartFn,
    stop: AudioQueueStopFn,
    dispose: AudioQueueDisposeFn,
    _lib: DynamicLibrary,
}

unsafe impl Send for AudioQueueSink {}

impl AudioQueueSink {
    fn open(config: AudioOutputConfig) -> Result<Self, AudioError> {
        let lib = DynamicLibrary::open_any(AUDIO_TOOLBOX_CANDIDATES)
            .ok_or(AudioError::OutputUnavailable)?;
        let (new_output, alloc_buf, enqueue, start, stop, dispose) = unsafe {
            let new_output = lib
                .get_symbol::<AudioQueueNewOutputFn>("AudioQueueNewOutput")
                .ok_or(AudioError::OutputUnavailable)?;
            let alloc_buf = lib
                .get_symbol::<AudioQueueAllocateBufferFn>("AudioQueueAllocateBuffer")
                .ok_or(AudioError::OutputUnavailable)?;
            let enqueue = lib
                .get_symbol::<AudioQueueEnqueueBufferFn>("AudioQueueEnqueueBuffer")
                .ok_or(AudioError::OutputUnavailable)?;
            let start = lib
                .get_symbol::<AudioQueueStartFn>("AudioQueueStart")
                .ok_or(AudioError::OutputUnavailable)?;
            let stop = lib
                .get_symbol::<AudioQueueStopFn>("AudioQueueStop")
                .ok_or(AudioError::OutputUnavailable)?;
            let dispose = lib
                .get_symbol::<AudioQueueDisposeFn>("AudioQueueDispose")
                .ok_or(AudioError::OutputUnavailable)?;
            (new_output, alloc_buf, enqueue, start, stop, dispose)
        };

        let bytes_per_frame = u32::from(config.channels) * mem::size_of::<f32>() as u32;
        let asbd = AudioStreamBasicDescription {
            m_sample_rate: f64::from(config.sample_rate),
            m_format_id: K_AUDIO_FORMAT_LINEAR_PCM,
            m_format_flags: K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
            m_bytes_per_packet: bytes_per_frame,
            m_frames_per_packet: 1,
            m_bytes_per_frame: bytes_per_frame,
            m_channels_per_frame: u32::from(config.channels),
            m_bits_per_channel: 32,
            m_reserved: 0,
        };

        let mut pool = Box::new(PoolState {
            free_buffers: Mutex::new(Vec::with_capacity(QUEUE_BUFFER_COUNT)),
            cv: Condvar::new(),
        });
        let pool_ptr = (&mut *pool as *mut PoolState).cast::<c_void>();

        let mut queue: *mut c_void = ptr::null_mut();
        let rc = unsafe {
            new_output(
                &asbd,
                aq_output_callback,
                pool_ptr,
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                &mut queue,
            )
        };
        if rc != 0 || queue.is_null() {
            return Err(AudioError::OutputUnavailable);
        }

        let buf_bytes = ((u64::from(config.sample_rate) * u64::from(bytes_per_frame) * u64::from(config.buffer_ms))
            / 1000)
            .max(u64::from(bytes_per_frame) * 256)
            .min(u64::from(u32::MAX)) as u32;

        for _ in 0..QUEUE_BUFFER_COUNT {
            let mut buf: *mut AudioQueueBuffer = ptr::null_mut();
            if unsafe { alloc_buf(queue, buf_bytes, &mut buf) } != 0 || buf.is_null() {
                unsafe {
                    let _ = dispose(queue, 1);
                }
                return Err(AudioError::OutputUnavailable);
            }
            pool.free_buffers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(buf as usize);
        }

        Ok(Self {
            config,
            queue,
            started: false,
            pool,
            enqueue,
            start,
            stop,
            dispose,
            _lib: lib,
        })
    }
}

impl AudioSink for AudioQueueSink {
    fn backend(&self) -> AudioBackendKind {
        AudioBackendKind::CoreAudio
    }

    fn config(&self) -> &AudioOutputConfig {
        &self.config
    }

    fn write_frames(&mut self, samples: &[f32]) -> Result<usize, AudioError> {
        let ch = usize::from(self.config.channels);
        let total_frames = samples.len() / ch;
        let mut written_frames = 0usize;

        while written_frames < total_frames {
            let buf_addr = {
                let mut guard = self
                    .pool
                    .free_buffers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                while guard.is_empty() {
                    guard = self.pool.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                guard.pop().unwrap()
            };
            let buf_ptr = buf_addr as *mut AudioQueueBuffer;
            let cap_bytes = unsafe { (*buf_ptr).m_audio_data_bytes_capacity as usize };
            let cap_frames = cap_bytes / (ch * mem::size_of::<f32>());
            let chunk_frames = (total_frames - written_frames).min(cap_frames);
            let chunk_samples = chunk_frames * ch;
            let chunk_bytes = chunk_samples * mem::size_of::<f32>();

            unsafe {
                ptr::copy_nonoverlapping(
                    samples.as_ptr().add(written_frames * ch).cast::<u8>(),
                    (*buf_ptr).m_audio_data.cast::<u8>(),
                    chunk_bytes,
                );
                (*buf_ptr).m_audio_data_byte_size = chunk_bytes as u32;
            }

            let rc = unsafe { (self.enqueue)(self.queue, buf_ptr, 0, ptr::null()) };
            if rc != 0 {
                self.pool
                    .free_buffers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(buf_addr);
                return Err(AudioError::OutputWriteFailed(format!(
                    "AudioQueueEnqueueBuffer failed (status {rc})"
                )));
            }
            if !self.started {
                let src = unsafe { (self.start)(self.queue, ptr::null()) };
                if src != 0 {
                    return Err(AudioError::OutputWriteFailed(format!(
                        "AudioQueueStart failed (status {src})"
                    )));
                }
                self.started = true;
            }
            written_frames += chunk_frames;
        }
        Ok(written_frames)
    }

    fn drain(&mut self) -> Result<(), AudioError> {
        if self.started {
            let rc = unsafe { (self.stop)(self.queue, 0) };
            self.started = false;
            if rc != 0 {
                return Err(AudioError::OutputWriteFailed(format!(
                    "AudioQueueStop failed (status {rc})"
                )));
            }
        }
        Ok(())
    }
}

impl Drop for AudioQueueSink {
    fn drop(&mut self) {
        if !self.queue.is_null() {
            // Dispose synchronously before `self.pool` is dropped so no callback can fire afterward.
            unsafe {
                let _ = (self.dispose)(self.queue, 1);
            }
            self.queue = ptr::null_mut();
        }
    }
}

pub fn probe_backends() -> Vec<AudioBackendKind> {
    if DynamicLibrary::open_any(AUDIO_TOOLBOX_CANDIDATES).is_some() {
        vec![AudioBackendKind::CoreAudio]
    } else {
        Vec::new()
    }
}

pub fn open_sink(
    config: AudioOutputConfig,
    preferred: AudioBackendKind,
) -> Result<Box<dyn AudioSink>, AudioError> {
    match preferred {
        AudioBackendKind::Auto | AudioBackendKind::CoreAudio => {
            Ok(Box::new(AudioQueueSink::open(config)?))
        }
        _ => Err(AudioError::OutputUnavailable),
    }
}
