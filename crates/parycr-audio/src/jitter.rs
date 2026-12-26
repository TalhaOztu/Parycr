//! Adaptive jitter buffer with RFC 3550 jitter estimation, PI clock-drift control,
//! 4-point cubic-Hermite (Catmull-Rom) resampling, and click-free underrun/overrun handling.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::error::AudioError;
use crate::ring::{spsc_ring, Consumer, Producer};

const DEADBAND_MS: f64 = 2.0;
const RATIO_MIN: f64 = 0.985;
const RATIO_MAX: f64 = 1.015;
const OVERRUN_MARGIN_MS: f64 = 25.0;
const FADE_DURATION_MS: usize = 2;
const PI_MIN_INTERVAL_US: u64 = 10_000; // cap controller updates at 100 Hz (normal 20 ms Opus = 50 Hz)

// PI controller gains tuned for 50–100 Hz updates: smooth convergence with ±1.5% clamp.
const PI_KP: f64 = 0.0008; // ratio offset per ms of excess fill error
const PI_KI: f64 = 0.00015; // ratio offset per (ms * second) of excess fill error
const INTEGRATOR_LIMIT: f64 = 0.015;

/// Configuration for [`AdaptiveJitterBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitterConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub target_ms: u32,
    pub min_ms: u32,
    pub max_ms: u32,
    pub low_latency: bool,
}

impl Default for JitterConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            target_ms: 20,
            min_ms: 10,
            max_ms: 60,
            low_latency: false,
        }
    }
}

impl JitterConfig {
    /// Validates sample rate, channel count, and jitter bounds.
    pub fn validate(&self) -> Result<(), AudioError> {
        if self.sample_rate == 0
            || self.channels == 0
            || self.channels > 8
            || self.max_ms == 0
            || self.min_ms > self.max_ms
        {
            return Err(AudioError::InvalidConfig);
        }
        Ok(())
    }
}

/// Snapshot of live jitter buffer, resampler, and concealment telemetry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioStats {
    pub target_ms: f64,
    pub fill_ms: f64,
    pub jitter_ms: f64,
    pub resample_ratio: f64,
    pub underruns: u64,
    pub overruns: u64,
    pub plc_frames: u64,
}

struct JitterTelemetry {
    target_ms_bits: AtomicU64,
    fill_ms_bits: AtomicU64,
    jitter_ms_bits: AtomicU64,
    ratio_bits: AtomicU64,
    underruns: AtomicU64,
    overruns: AtomicU64,
    plc_frames: AtomicU64,
}

impl JitterTelemetry {
    fn new(target_ms: f64) -> Self {
        Self {
            target_ms_bits: AtomicU64::new(target_ms.to_bits()),
            fill_ms_bits: AtomicU64::new(0.0_f64.to_bits()),
            jitter_ms_bits: AtomicU64::new(0.0_f64.to_bits()),
            ratio_bits: AtomicU64::new(1.0_f64.to_bits()),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
            plc_frames: AtomicU64::new(0),
        }
    }

    #[inline]
    fn store_f64(slot: &AtomicU64, val: f64) {
        slot.store(val.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn load_f64(slot: &AtomicU64) -> f64 {
        f64::from_bits(slot.load(Ordering::Relaxed))
    }

    fn snapshot(&self) -> AudioStats {
        AudioStats {
            target_ms: Self::load_f64(&self.target_ms_bits),
            fill_ms: Self::load_f64(&self.fill_ms_bits),
            jitter_ms: Self::load_f64(&self.jitter_ms_bits),
            resample_ratio: Self::load_f64(&self.ratio_bits),
            underruns: self.underruns.load(Ordering::Relaxed),
            overruns: self.overruns.load(Ordering::Relaxed),
            plc_frames: self.plc_frames.load(Ordering::Relaxed),
        }
    }
}

/// Producer half of a split [`AdaptiveJitterBuffer`].
pub struct JitterWriter {
    config: JitterConfig,
    channels: usize,
    fade_frames: usize,
    producer: Producer<f32>,
    telemetry: Arc<JitterTelemetry>,

    // RFC 3550 jitter estimator state
    last_transit_us: Option<i128>,
    jitter_us: f64,
    target_ms: f64,

    // PI clock-drift controller state
    last_pi_us: Option<u64>,
    integrator: f64,
    resample_ratio: f64,

    // 4-point Catmull-Rom resampler staging state
    input_buf: Vec<f32>,
    resample_buf: Vec<f32>,
    frac_pos: f64,
    seeded: bool,

    // Overrun crossfade state
    last_pushed_frame: Vec<f32>,
    pending_crossfade: bool,
}

/// Consumer half of a split [`AdaptiveJitterBuffer`] for lock-free audio output threads.
pub struct JitterReader {
    channels: usize,
    sample_rate: u32,
    fade_frames: usize,
    consumer: Consumer<f32>,
    telemetry: Arc<JitterTelemetry>,

    has_emitted: bool,
    in_underrun: bool,
    fade_out_pos: usize,
    fade_in_pos: usize,
    last_frame: Vec<f32>,
}

/// Combined single-owner adaptive jitter buffer wrapping an SPSC ring buffer.
///
/// For dual-thread playback, call [`AdaptiveJitterBuffer::split`] to move the
/// [`JitterReader`] onto the audio output thread with zero locks.
pub struct AdaptiveJitterBuffer {
    writer: JitterWriter,
    reader: JitterReader,
}

impl AdaptiveJitterBuffer {
    /// Creates an adaptive jitter buffer using the validated `config`.
    pub fn new(config: JitterConfig) -> Result<Self, AudioError> {
        config.validate()?;
        let channels = usize::from(config.channels);
        let initial_target = config.target_ms.clamp(config.min_ms, config.max_ms) as f64;
        let ring_ms = u64::from(config.max_ms).saturating_add(120);
        let ring_frames = ((u64::from(config.sample_rate) * ring_ms) / 1000).max(256) as usize;
        let ring_samples = ring_frames
            .checked_mul(channels)
            .ok_or(AudioError::InvalidConfig)?;

        let (producer, consumer) = spsc_ring::<f32>(ring_samples);
        let fade_frames = ((config.sample_rate as usize * FADE_DURATION_MS) / 1000).max(1);
        let telemetry = Arc::new(JitterTelemetry::new(initial_target));
        let prealloc = ring_samples.min(config.sample_rate as usize * channels / 10).max(channels * 16);

        let writer = JitterWriter {
            config: config.clone(),
            channels,
            fade_frames,
            producer,
            telemetry: Arc::clone(&telemetry),
            last_transit_us: None,
            jitter_us: 0.0,
            target_ms: initial_target,
            last_pi_us: None,
            integrator: 0.0,
            resample_ratio: 1.0,
            input_buf: Vec::with_capacity(prealloc),
            resample_buf: Vec::with_capacity(prealloc),
            frac_pos: 1.0,
            seeded: false,
            last_pushed_frame: vec![0.0; channels],
            pending_crossfade: false,
        };

        let reader = JitterReader {
            channels,
            sample_rate: config.sample_rate,
            fade_frames,
            consumer,
            telemetry,
            has_emitted: false,
            in_underrun: false,
            fade_out_pos: 0,
            fade_in_pos: fade_frames,
            last_frame: vec![0.0; channels],
        };

        Ok(Self { writer, reader })
    }

    /// Splits into independent wait-free [`JitterWriter`] and [`JitterReader`] handles.
    pub fn split(self) -> (JitterWriter, JitterReader) {
        (self.writer, self.reader)
    }

    /// Updates jitter/PI controllers, resamples interleaved `pcm`, and pushes into the ring.
    ///
    /// Returns the number of interleaved **frames** written into the ring buffer.
    pub fn push_pcm(&mut self, pcm: &[f32], pts_us: u64, arrival_us: u64) -> usize {
        self.writer.push_pcm(pcm, pts_us, arrival_us)
    }

    /// Pulls interleaved `f32` samples into `out` with 2 ms raised-cosine underrun fades.
    ///
    /// `out` is always completely filled (real audio, fade-out tail, or silence). Returns the
    /// number of real PCM **frames** retrieved from the ring buffer.
    pub fn pull_frames(&mut self, out: &mut [f32]) -> usize {
        self.reader.pull_frames(out)
    }

    /// Records concealed PLC frames in telemetry.
    pub fn record_plc_frames(&self, frames: u64) {
        self.writer.record_plc_frames(frames);
    }

    /// Returns a lock-free snapshot of current buffer statistics.
    pub fn stats(&self) -> AudioStats {
        self.writer.stats()
    }

    /// Returns the current ring fill level in milliseconds.
    pub fn fill_ms(&self) -> f64 {
        self.writer.fill_ms()
    }
}

impl JitterWriter {
    /// Updates RFC 3550 jitter estimate and PI clock-drift controller, resamples `pcm`
    /// with 4-point Catmull-Rom interpolation, applies overrun trimming/crossfade if needed,
    /// and writes the resulting frames into the SPSC ring buffer.
    ///
    /// Returns the number of interleaved **frames** pushed into the ring.
    pub fn push_pcm(&mut self, pcm: &[f32], pts_us: u64, arrival_us: u64) -> usize {
        let ch = self.channels;
        let in_frames = pcm.len() / ch;
        if in_frames == 0 {
            return 0;
        }
        let aligned_len = in_frames * ch;

        self.update_jitter_estimate(pts_us, arrival_us);
        self.update_pi_controller(arrival_us);
        self.resample_into_scratch(&pcm[..aligned_len]);

        let written_frames = self.push_with_overrun_protection();
        JitterTelemetry::store_f64(&self.telemetry.fill_ms_bits, self.fill_ms());
        written_frames
    }

    /// Increments the PLC frame counter reported by [`AudioStats`].
    pub fn record_plc_frames(&self, frames: u64) {
        self.telemetry.plc_frames.fetch_add(frames, Ordering::Relaxed);
    }

    /// Returns the current buffer fill level in milliseconds.
    pub fn fill_ms(&self) -> f64 {
        frames_to_ms(self.producer.len() / self.channels, self.config.sample_rate)
    }

    /// Returns a lock-free telemetry snapshot.
    pub fn stats(&self) -> AudioStats {
        let mut snap = self.telemetry.snapshot();
        snap.fill_ms = self.fill_ms();
        snap
    }

    /// Returns the configured sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    /// Returns the configured channel count.
    pub fn channels(&self) -> usize {
        self.channels
    }

    fn update_jitter_estimate(&mut self, pts_us: u64, arrival_us: u64) {
        // RFC 3550 §6.4.1 interarrival jitter: J(i) = J(i-1) + (|D(i-1,i)| - J(i-1)) / 16
        let transit = i128::from(arrival_us) - i128::from(pts_us);
        if let Some(prev) = self.last_transit_us {
            let d = (transit - prev).unsigned_abs() as f64;
            self.jitter_us += (d - self.jitter_us) / 16.0;
        }
        self.last_transit_us = Some(transit);

        let jitter_ms = self.jitter_us / 1000.0;
        let base_ms = if self.config.low_latency {
            f64::from(self.config.min_ms)
        } else {
            f64::from(self.config.target_ms)
        };
        let headroom_mult = if self.config.low_latency { 2.0 } else { 3.5 };
        let desired = (base_ms + (jitter_ms - 1.0).max(0.0) * headroom_mult)
            .clamp(f64::from(self.config.min_ms), f64::from(self.config.max_ms));

        // Fast attack under jitter spikes, gentle relaxation once stable.
        let alpha = if desired > self.target_ms { 0.25 } else { 0.04 };
        self.target_ms += (desired - self.target_ms) * alpha;
        self.target_ms = self
            .target_ms
            .clamp(f64::from(self.config.min_ms), f64::from(self.config.max_ms));

        JitterTelemetry::store_f64(&self.telemetry.jitter_ms_bits, jitter_ms);
        JitterTelemetry::store_f64(&self.telemetry.target_ms_bits, self.target_ms);
    }

    fn update_pi_controller(&mut self, arrival_us: u64) {
        let Some(prev_us) = self.last_pi_us else {
            self.last_pi_us = Some(arrival_us);
            return;
        };
        let elapsed_us = arrival_us.saturating_sub(prev_us);
        if elapsed_us < PI_MIN_INTERVAL_US {
            return;
        }
        self.last_pi_us = Some(arrival_us);
        let dt_s = (elapsed_us as f64 / 1_000_000.0).clamp(0.005, 0.1);

        let fill_ms = self.fill_ms();
        let error_ms = fill_ms - self.target_ms;

        if error_ms.abs() <= DEADBAND_MS {
            // Inside the 2 ms deadband: hold integrator steady to cancel constant clock drift.
            self.resample_ratio = (1.0 + self.integrator).clamp(RATIO_MIN, RATIO_MAX);
        } else {
            let excess_ms = error_ms - DEADBAND_MS * error_ms.signum();
            self.integrator =
                (self.integrator + PI_KI * excess_ms * dt_s).clamp(-INTEGRATOR_LIMIT, INTEGRATOR_LIMIT);
            // Positive excess (buffer too full) -> step > 1.0 (emit fewer output frames).
            self.resample_ratio =
                (1.0 + PI_KP * excess_ms + self.integrator).clamp(RATIO_MIN, RATIO_MAX);
        }
        JitterTelemetry::store_f64(&self.telemetry.ratio_bits, self.resample_ratio);
    }

    fn resample_into_scratch(&mut self, pcm: &[f32]) {
        let ch = self.channels;
        if !self.seeded {
            // Prepend one zero frame so output begins at input frame 0 with minimal delay.
            self.input_buf.clear();
            self.input_buf.resize(ch, 0.0);
            self.frac_pos = 1.0;
            self.seeded = true;
        }
        self.input_buf.extend_from_slice(pcm);
        self.resample_buf.clear();

        let total_frames = self.input_buf.len() / ch;
        let step = self.resample_ratio;
        let mut pos = self.frac_pos;

        while (pos as usize) + 2 < total_frames {
            let i = pos as usize;
            let t = (pos - i as f64) as f32;
            let b0 = (i - 1) * ch;
            let b1 = i * ch;
            let b2 = (i + 1) * ch;
            let b3 = (i + 2) * ch;
            for c in 0..ch {
                let y = catmull_rom(
                    self.input_buf[b0 + c],
                    self.input_buf[b1 + c],
                    self.input_buf[b2 + c],
                    self.input_buf[b3 + c],
                    t,
                );
                self.resample_buf.push(y.clamp(-1.0, 1.0));
            }
            pos += step;
        }

        let keep_start = (pos as usize).saturating_sub(1).min(total_frames);
        if keep_start > 0 {
            let drop_samples = keep_start * ch;
            let remaining = self.input_buf.len() - drop_samples;
            self.input_buf.copy_within(drop_samples.., 0);
            self.input_buf.truncate(remaining);
            pos -= keep_start as f64;
        }
        self.frac_pos = pos.max(1.0);
    }

    fn push_with_overrun_protection(&mut self) -> usize {
        let ch = self.channels;
        let out_frames = self.resample_buf.len() / ch;
        if out_frames == 0 {
            return 0;
        }

        let fill_frames = self.producer.len() / ch;
        let max_allowed_frames = ms_to_frames(
            self.target_ms + OVERRUN_MARGIN_MS,
            self.config.sample_rate,
        );
        let free_frames = self.producer.free_space() / ch;
        let allowed_frames = max_allowed_frames
            .saturating_sub(fill_frames)
            .min(free_frames);

        let start_frame = if out_frames > allowed_frames {
            self.telemetry.overruns.fetch_add(1, Ordering::Relaxed);
            if allowed_frames == 0 {
                self.pending_crossfade = true;
                return 0;
            }
            let drop_frames = out_frames - allowed_frames;
            // Crossfade across the trim seam (dropped head into kept tail) for zero click.
            let xfade = self.fade_frames.min(drop_frames).min(allowed_frames);
            for k in 0..xfade {
                let fade_in = raised_cosine_up(k, xfade);
                let fade_out = 1.0 - fade_in;
                let head_base = k * ch;
                let tail_base = (drop_frames + k) * ch;
                for c in 0..ch {
                    self.resample_buf[tail_base + c] = self.resample_buf[head_base + c] * fade_out
                        + self.resample_buf[tail_base + c] * fade_in;
                }
            }
            drop_frames
        } else {
            0
        };

        let slice = &mut self.resample_buf[start_frame * ch..];
        let frames_to_push = slice.len() / ch;

        if self.pending_crossfade && frames_to_push > 0 {
            let xfade = self.fade_frames.min(frames_to_push);
            for k in 0..xfade {
                let fade_in = raised_cosine_up(k, xfade);
                let fade_out = 1.0 - fade_in;
                let base = k * ch;
                for c in 0..ch {
                    slice[base + c] =
                        self.last_pushed_frame[c] * fade_out + slice[base + c] * fade_in;
                }
            }
            self.pending_crossfade = false;
        }

        let pushed_samples = self.producer.push_slice(slice);
        let pushed_frames = pushed_samples / ch;
        if pushed_frames > 0 {
            let last_base = (pushed_frames - 1) * ch;
            self.last_pushed_frame
                .copy_from_slice(&slice[last_base..last_base + ch]);
        }
        pushed_frames
    }
}

impl JitterReader {
    /// Pulls interleaved `f32` audio into `out`.
    ///
    /// Always fills the aligned portion of `out` completely. On underrun, applies a 2 ms
    /// raised-cosine fade-out followed by silence, and on recovery applies a 2 ms
    /// raised-cosine fade-in. Returns the number of real PCM **frames** read from the ring.
    pub fn pull_frames(&mut self, out: &mut [f32]) -> usize {
        let ch = self.channels;
        let req_frames = out.len() / ch;
        if req_frames == 0 {
            return 0;
        }
        let aligned_len = req_frames * ch;
        let got_samples = self.consumer.pop_slice(&mut out[..aligned_len]);
        let got_frames = got_samples / ch;

        if got_frames > 0 {
            if self.in_underrun {
                // Recovered from underrun: transition seamlessly with a 2 ms raised-cosine fade-in.
                self.in_underrun = false;
                self.fade_in_pos = 0;
            }
            if self.fade_in_pos < self.fade_frames {
                for f in 0..got_frames {
                    if self.fade_in_pos >= self.fade_frames {
                        break;
                    }
                    let g_in = raised_cosine_up(self.fade_in_pos, self.fade_frames);
                    let g_out = if self.fade_out_pos < self.fade_frames {
                        let g = raised_cosine_down(self.fade_out_pos, self.fade_frames);
                        self.fade_out_pos += 1;
                        g
                    } else {
                        0.0
                    };
                    let base = f * ch;
                    for c in 0..ch {
                        out[base + c] = self.last_frame[c] * g_out + out[base + c] * g_in;
                    }
                    self.fade_in_pos += 1;
                }
            }
            let last_base = (got_frames - 1) * ch;
            self.last_frame
                .copy_from_slice(&out[last_base..last_base + ch]);
            self.has_emitted = true;
        }

        if got_frames < req_frames {
            if self.has_emitted && !self.in_underrun {
                self.in_underrun = true;
                self.fade_out_pos = 0;
                self.telemetry.underruns.fetch_add(1, Ordering::Relaxed);
            }
            for f in got_frames..req_frames {
                let base = f * ch;
                if self.has_emitted && self.fade_out_pos < self.fade_frames {
                    let g = raised_cosine_down(self.fade_out_pos, self.fade_frames);
                    for c in 0..ch {
                        out[base + c] = self.last_frame[c] * g;
                    }
                    self.fade_out_pos += 1;
                } else {
                    out[base..base + ch].fill(0.0);
                }
            }
            if self.fade_out_pos >= self.fade_frames {
                self.last_frame.fill(0.0);
            }
        }

        let remaining_frames = self.consumer.len() / ch;
        JitterTelemetry::store_f64(
            &self.telemetry.fill_ms_bits,
            frames_to_ms(remaining_frames, self.sample_rate),
        );
        got_frames
    }

    /// Returns a lock-free telemetry snapshot.
    pub fn stats(&self) -> AudioStats {
        self.telemetry.snapshot()
    }

    /// Returns `true` once at least one valid audio frame has been emitted.
    pub fn has_emitted(&self) -> bool {
        self.has_emitted
    }

    /// Returns the number of channels per frame.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Returns the sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

#[inline]
fn raised_cosine_down(idx: usize, len: usize) -> f32 {
    let phase = PI * ((idx + 1) as f32 / len as f32);
    0.5 * (1.0 + phase.cos())
}

#[inline]
fn raised_cosine_up(idx: usize, len: usize) -> f32 {
    let phase = PI * ((idx + 1) as f32 / len as f32);
    0.5 * (1.0 - phase.cos())
}

#[inline]
fn frames_to_ms(frames: usize, sample_rate: u32) -> f64 {
    (frames as f64 * 1000.0) / f64::from(sample_rate)
}

#[inline]
fn ms_to_frames(ms: f64, sample_rate: u32) -> usize {
    if ms <= 0.0 {
        return 0;
    }
    ((ms * f64::from(sample_rate)) / 1000.0).round() as usize
}
