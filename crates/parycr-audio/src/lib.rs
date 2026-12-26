//! Low-latency audio decoding, adaptive jitter buffering, and cross-platform playback for `parycr`.

pub mod dynlib;
pub mod error;
pub mod jitter;
pub mod opus;
pub mod output;
pub mod ring;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use parycr_protocol::MAX_AUDIO_PACKET_LEN;

pub use error::AudioError;
pub use jitter::{AdaptiveJitterBuffer, AudioStats, JitterConfig, JitterReader, JitterWriter};
pub use opus::{parse_opus_toc, OpusBandwidth, OpusDecoder, OpusMode, OpusTocInfo};
pub use output::{
    open_audio_sink, probe_audio_backends, AudioBackendKind, AudioOutputConfig, AudioSink,
    CaptureSink, NullSink,
};
pub use ring::{spsc_ring, Consumer, Producer};

/// RFC 6716 maximum encoded packet duration (120 ms at 48 kHz).
const MAX_OPUS_FRAME_SAMPLES: usize = 5760;

/// Configuration for [`AudioEngine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEngineConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub jitter: JitterConfig,
    pub output: AudioOutputConfig,
    pub preferred_backend: AudioBackendKind,
}

impl Default for AudioEngineConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            jitter: JitterConfig::default(),
            output: AudioOutputConfig::default(),
            preferred_backend: AudioBackendKind::Auto,
        }
    }
}

impl AudioEngineConfig {
    /// Validates top-level and nested jitter/output settings for consistency.
    pub fn validate(&self) -> Result<(), AudioError> {
        self.jitter.validate()?;
        self.output.validate()?;
        if self.sample_rate != self.jitter.sample_rate
            || self.channels != self.jitter.channels
            || self.sample_rate != self.output.sample_rate
            || self.channels != self.output.channels
        {
            return Err(AudioError::InvalidConfig);
        }
        Ok(())
    }
}

struct PlaybackWorker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<JitterReader>,
}

/// High-level audio pipeline wiring [`OpusDecoder`], [`AdaptiveJitterBuffer`], and [`AudioSink`].
///
/// Supports synchronous pull (`push_opus_packet` + `pull_output_frames`) as well as an optional
/// lock-free background playback thread started via [`AudioEngine::start_playback`] or
/// [`AudioEngine::start_default_playback`].
pub struct AudioEngine {
    config: AudioEngineConfig,
    decoder: OpusDecoder,
    writer: JitterWriter,
    reader: Option<JitterReader>,
    decode_buf: Vec<f32>,
    worker: Option<PlaybackWorker>,
}

/// Alias matching player-oriented naming conventions.
pub type AudioPlayer = AudioEngine;

impl AudioEngine {
    /// Constructs a new [`AudioEngine`] ready for synchronous or threaded playback.
    pub fn new(config: AudioEngineConfig) -> Result<Self, AudioError> {
        config.validate()?;
        let decoder = OpusDecoder::new(config.sample_rate, config.channels)?;
        let jitter = AdaptiveJitterBuffer::new(config.jitter.clone())?;
        let (writer, reader) = jitter.split();
        let decode_buf = vec![0.0_f32; MAX_OPUS_FRAME_SAMPLES * usize::from(config.channels)];
        Ok(Self {
            config,
            decoder,
            writer,
            reader: Some(reader),
            decode_buf,
            worker: None,
        })
    }

    /// Returns the validated engine configuration.
    pub fn config(&self) -> &AudioEngineConfig {
        &self.config
    }

    /// Returns `true` if native `libopus` decoding is active (vs. silence fallback).
    pub fn is_libopus_loaded(&self) -> bool {
        self.decoder.is_libopus_loaded()
    }

    /// Returns `true` when the background playback thread is running.
    pub fn is_playing(&self) -> bool {
        self.worker.is_some()
    }

    /// Decodes an Opus packet and pushes resampled PCM into the adaptive jitter buffer.
    ///
    /// Returns the number of interleaved **frames** written into the SPSC ring buffer.
    pub fn push_opus_packet(
        &mut self,
        packet: &[u8],
        pts_us: u64,
        arrival_us: u64,
    ) -> Result<usize, AudioError> {
        if packet.len() > MAX_AUDIO_PACKET_LEN {
            return Err(AudioError::InvalidConfig);
        }
        let samples_per_ch = self.decoder.decode(packet, &mut self.decode_buf)?;
        let ch = usize::from(self.config.channels);
        Ok(self
            .writer
            .push_pcm(&self.decode_buf[..samples_per_ch * ch], pts_us, arrival_us))
    }

    /// Synthesizes concealed audio via native Opus PLC and queues it in the jitter buffer.
    ///
    /// Returns the number of interleaved **frames** written into the SPSC ring buffer.
    pub fn push_opus_plc(
        &mut self,
        frame_samples: usize,
        pts_us: u64,
        arrival_us: u64,
    ) -> Result<usize, AudioError> {
        let ch = usize::from(self.config.channels);
        if frame_samples == 0 || frame_samples * ch > self.decode_buf.len() {
            return Err(AudioError::InvalidConfig);
        }
        let concealed = self.decoder.decode_plc(frame_samples, &mut self.decode_buf)?;
        self.writer.record_plc_frames(concealed as u64);
        Ok(self
            .writer
            .push_pcm(&self.decode_buf[..concealed * ch], pts_us, arrival_us))
    }

    /// Pushes raw interleaved `f32` PCM frames directly through the adaptive jitter buffer.
    pub fn push_pcm_frames(&mut self, pcm: &[f32], pts_us: u64, arrival_us: u64) -> usize {
        self.writer.push_pcm(pcm, pts_us, arrival_us)
    }

    /// Pulls interleaved `f32` PCM frames synchronously when no background thread is active.
    ///
    /// Returns `0` if playback is currently driven by a background thread.
    pub fn pull_output_frames(&mut self, out: &mut [f32]) -> usize {
        match &mut self.reader {
            Some(reader) => reader.pull_frames(out),
            None => 0,
        }
    }

    /// Returns a lock-free snapshot of jitter buffer and concealment telemetry.
    pub fn stats(&self) -> AudioStats {
        self.writer.stats()
    }

    /// Spawns a background playback thread draining the wait-free SPSC ring into `sink`.
    pub fn start_playback(&mut self, mut sink: Box<dyn AudioSink>) -> Result<(), AudioError> {
        if self.worker.is_some() {
            return Err(AudioError::InvalidConfig);
        }
        let mut reader = self.reader.take().ok_or(AudioError::InvalidConfig)?;
        let ch = reader.channels();
        let rate = reader.sample_rate();
        let chunk_ms = self.config.output.buffer_ms.clamp(5, 20);
        let chunk_frames = ((u64::from(rate) * u64::from(chunk_ms)) / 1000).max(64) as usize;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = thread::Builder::new()
            .name("parycr-audio-out".to_string())
            .spawn(move || {
                let mut scratch = vec![0.0_f32; chunk_frames * ch];
                let mut trailing_fade_emitted = false;
                while !stop_flag.load(Ordering::Acquire) {
                    let got = reader.pull_frames(&mut scratch);
                    if got > 0 {
                        trailing_fade_emitted = false;
                        if sink.write_frames(&scratch).is_err() {
                            break;
                        }
                    } else if reader.has_emitted() && !trailing_fade_emitted {
                        // Emit the 2 ms raised-cosine underrun fade-out once, then park briefly.
                        trailing_fade_emitted = true;
                        if sink.write_frames(&scratch).is_err() {
                            break;
                        }
                    } else {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                let _ = sink.drain();
                reader
            })?;

        self.worker = Some(PlaybackWorker { stop, handle });
        Ok(())
    }

    /// Opens the configured OS audio backend and starts background playback.
    pub fn start_default_playback(&mut self) -> Result<AudioBackendKind, AudioError> {
        let sink = open_audio_sink(self.config.output.clone(), self.config.preferred_backend)?;
        let kind = sink.backend();
        self.start_playback(sink)?;
        Ok(kind)
    }

    /// Signals the background playback thread to stop, joins it, and restores synchronous mode.
    pub fn stop_playback(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop.store(true, Ordering::Release);
            if let Ok(reader) = worker.handle.join() {
                self.reader = Some(reader);
            }
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop_playback();
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;
    use std::thread;
    use std::time::Duration;

    use crate::opus::OpusEncoder;

    use super::*;

    fn make_sine_stereo(sample_rate: u32, frames: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let phase = 2.0 * PI * freq_hz * (n as f32 / sample_rate as f32);
            let s = phase.sin() * amp;
            out.push(s);
            out.push(s * 0.8);
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
        (sum_sq / samples.len() as f32).sqrt()
    }

    #[test]
    fn spsc_ring_two_thread_fifo_100k() {
        const TOTAL: u32 = 100_000;
        let (mut prod, mut cons) = spsc_ring::<u32>(1024);
        assert!(prod.capacity() >= 1024);
        assert_eq!(prod.free_space(), prod.capacity());

        let producer = thread::spawn(move || {
            let mut next = 0u32;
            let mut chunk = [0u32; 73];
            while next < TOTAL {
                let n = ((TOTAL - next) as usize).min(chunk.len());
                for (i, slot) in chunk[..n].iter_mut().enumerate() {
                    *slot = next + i as u32;
                }
                let pushed = prod.push_slice(&chunk[..n]);
                if pushed == 0 {
                    thread::yield_now();
                } else {
                    next += pushed as u32;
                }
            }
        });

        let mut received = Vec::with_capacity(TOTAL as usize);
        let mut out = [0u32; 59];
        while received.len() < TOTAL as usize {
            let popped = cons.pop_slice(&mut out);
            if popped == 0 {
                thread::yield_now();
            } else {
                received.extend_from_slice(&out[..popped]);
            }
        }
        producer.join().unwrap();

        assert_eq!(received.len(), TOTAL as usize);
        for (i, &val) in received.iter().enumerate() {
            assert_eq!(val, i as u32, "FIFO mismatch at index {i}");
        }
        assert!(cons.is_empty());
    }

    #[test]
    fn parse_opus_toc_covers_modes_bandwidths_and_frame_counts() {
        // SILK NB 20 ms mono code 0 -> config 1
        let silk_nb = parse_opus_toc(&[(1 << 3)]).unwrap();
        assert_eq!(
            silk_nb,
            OpusTocInfo {
                mode: OpusMode::Silk,
                bandwidth: OpusBandwidth::Narrowband,
                frame_duration_us: 20_000,
                stereo: false,
                frame_count: 1,
            }
        );

        // SILK WB 60 ms stereo code 1 -> config 11
        let silk_wb = parse_opus_toc(&[(11 << 3) | 0x04 | 0x01]).unwrap();
        assert_eq!(silk_wb.mode, OpusMode::Silk);
        assert_eq!(silk_wb.bandwidth, OpusBandwidth::Wideband);
        assert_eq!(silk_wb.frame_duration_us, 60_000);
        assert!(silk_wb.stereo);
        assert_eq!(silk_wb.frame_count, 2);
        assert_eq!(silk_wb.total_duration_us(), 120_000);

        // Hybrid FB 20 ms stereo code 2 -> config 15
        let hybrid = parse_opus_toc(&[(15 << 3) | 0x04 | 0x02]).unwrap();
        assert_eq!(hybrid.mode, OpusMode::Hybrid);
        assert_eq!(hybrid.bandwidth, OpusBandwidth::Fullband);
        assert_eq!(hybrid.frame_duration_us, 20_000);
        assert!(hybrid.stereo);
        assert_eq!(hybrid.frame_count, 2);

        // CELT SWB 2.5 ms mono code 3, 6 frames -> config 24
        let celt = parse_opus_toc(&[(24 << 3) | 0x03, 0x80 | 6]).unwrap();
        assert_eq!(celt.mode, OpusMode::Celt);
        assert_eq!(celt.bandwidth, OpusBandwidth::SuperWideband);
        assert_eq!(celt.frame_duration_us, 2_500);
        assert!(!celt.stereo);
        assert_eq!(celt.frame_count, 6);
        assert_eq!(celt.samples_per_channel(48_000), 720);

        // Invalid / truncated packets
        assert!(parse_opus_toc(&[]).is_none());
        assert!(parse_opus_toc(&[(28 << 3) | 0x03]).is_none());
        assert!(parse_opus_toc(&[(28 << 3) | 0x03, 0]).is_none());
    }

    #[test]
    fn opus_live_roundtrip_and_plc() {
        const SR: u32 = 48_000;
        const CH: u16 = 2;
        const FRAME: usize = 960; // 20 ms

        let mut encoder = OpusEncoder::new(SR, CH).expect("libopus.so.0 encoder must be available");
        let mut decoder =
            OpusDecoder::new_native(SR, CH).expect("libopus.so.0 decoder must be available");
        assert!(decoder.is_libopus_loaded());
        assert!(decoder.error_string(0).is_some());

        let mut pkt = vec![0u8; 4000];
        let mut decoded = vec![0.0_f32; FRAME * usize::from(CH)];
        let mut last_rms = 0.0_f32;
        let mut total_frames = 0usize;

        for idx in 0..10 {
            let phase_offset = idx * FRAME;
            let mut input = Vec::with_capacity(FRAME * 2);
            for n in 0..FRAME {
                let t = (phase_offset + n) as f32 / SR as f32;
                let s = (2.0 * PI * 440.0 * t).sin() * 0.5;
                input.push(s);
                input.push(s);
            }
            let enc_len = encoder.encode(&input, &mut pkt).unwrap();
            assert!(enc_len > 0);
            let toc = parse_opus_toc(&pkt[..enc_len]).unwrap();
            assert_eq!(toc.samples_per_channel(SR), FRAME);

            let got = decoder.decode(&pkt[..enc_len], &mut decoded).unwrap();
            assert_eq!(got, FRAME);
            last_rms = rms(&decoded);
            total_frames += got;
        }
        assert_eq!(total_frames, 10 * FRAME);
        assert!(last_rms > 0.15, "decoded sine RMS unexpectedly low: {last_rms}");

        // Exercise native Opus PLC (NULL packet pointer).
        let plc_got = decoder.decode_plc(FRAME, &mut decoded).unwrap();
        assert_eq!(plc_got, FRAME);
        assert!(rms(&decoded) > 0.01, "expected non-zero concealed PLC energy");
    }

    #[test]
    fn jitter_buffer_adapts_and_pi_resampler_converges() {
        let cfg = JitterConfig {
            sample_rate: 48_000,
            channels: 2,
            target_ms: 20,
            min_ms: 10,
            max_ms: 60,
            low_latency: false,
        };
        let mut jb = AdaptiveJitterBuffer::new(cfg).unwrap();
        let frame = 960usize; // 20 ms
        let pcm = make_sine_stereo(48_000, frame, 440.0, 0.5);
        let mut out = vec![0.0_f32; frame * 2];

        // Induce alternating ±15 ms arrival jitter spikes and verify target expands.
        let initial_target = jb.stats().target_ms;
        for i in 0..40u64 {
            let pts_us = i * 20_000;
            let jitter_offset = if i % 2 == 0 { 15_000 } else { 0 };
            jb.push_pcm(&pcm, pts_us, pts_us + jitter_offset);
            let _ = jb.pull_frames(&mut out);
        }
        let spiked_stats = jb.stats();
        assert!(
            spiked_stats.target_ms > initial_target + 5.0,
            "target should rise on sustained jitter: {spiked_stats:?}"
        );
        assert!(
            (0.985..=1.015).contains(&spiked_stats.resample_ratio),
            "ratio out of bounds: {}",
            spiked_stats.resample_ratio
        );

        // Stabilize arrivals and verify target relaxes cleanly downward.
        for i in 40..200u64 {
            let pts_us = i * 20_000;
            jb.push_pcm(&pcm, pts_us, pts_us);
            let _ = jb.pull_frames(&mut out);
        }
        let relaxed_stats = jb.stats();
        assert!(
            relaxed_stats.target_ms < spiked_stats.target_ms - 5.0,
            "target should relax when stable: spiked={spiked_stats:?} relaxed={relaxed_stats:?}"
        );

        // Test PI drift convergence from high fill (40 ms excess over 20 ms target).
        let mut jb_drift = AdaptiveJitterBuffer::new(JitterConfig::default()).unwrap();
        jb_drift.push_pcm(&pcm, 0, 0);
        jb_drift.push_pcm(&pcm, 20_000, 20_000);
        assert!(jb_drift.fill_ms() > 35.0);

        let mut ratios = Vec::new();
        for i in 2..150u64 {
            let ts = i * 20_000;
            jb_drift.push_pcm(&pcm, ts, ts);
            let _ = jb_drift.pull_frames(&mut out);
            ratios.push(jb_drift.stats().resample_ratio);
        }
        assert!(ratios.iter().all(|&r| (0.985..=1.015).contains(&r)));
        assert!(
            ratios.iter().any(|&r| r > 1.002),
            "expected PI controller to speed up consumption (>1.0) when overfilled"
        );
        let final_fill = jb_drift.fill_ms();
        assert!(
            final_fill < 30.0,
            "expected fill to converge smoothly toward 20 ms target, got {final_fill:.2} ms"
        );
    }

    #[test]
    fn underrun_raised_cosine_fade_and_overrun_trim() {
        let mut jb = AdaptiveJitterBuffer::new(JitterConfig::default()).unwrap();
        let frame = 960usize; // 20 ms
        // Constant DC-like level makes any abrupt click jump immediately obvious.
        let loud = vec![0.8_f32; frame * 2];
        jb.push_pcm(&loud, 0, 0);

        // Drain the valid 20 ms first.
        let mut block = vec![0.0_f32; frame * 2];
        let got = jb.pull_frames(&mut block);
        assert!(got > 900);
        let last_valid = block[(got - 1) * 2];

        // Trigger underrun: expect smooth fade-out from `last_valid` down to 0.0 (no click jump).
        let mut under = vec![0.0_f32; 480 * 2]; // 10 ms
        let got_under = jb.pull_frames(&mut under);
        assert_eq!(got_under, 0);
        assert_eq!(jb.stats().underruns, 1);

        let first_step = (under[0] - last_valid).abs();
        assert!(
            first_step < 0.05,
            "underrun fade-out jumped abruptly: {last_valid} -> {} (diff {first_step})",
            under[0]
        );
        let mut prev = under[0];
        for frame_idx in 1..480 {
            let cur = under[frame_idx * 2];
            assert!((cur - prev).abs() < 0.05, "click during fade-out at {frame_idx}");
            prev = cur;
        }
        assert!(under[479 * 2].abs() < 1e-5, "tail after 2 ms fade-out should be silent");

        // Recover with loud audio: expect smooth 2 ms fade-in starting near 0.0.
        jb.push_pcm(&loud, 20_000, 20_000);
        let mut recov = vec![0.0_f32; 480 * 2];
        let got_recov = jb.pull_frames(&mut recov);
        assert_eq!(got_recov, 480);
        assert!(
            recov[0].abs() < 0.05,
            "recovery should fade in smoothly from silence, got {}",
            recov[0]
        );
        assert!(
            (recov[479 * 2] - 0.8).abs() < 0.05,
            "recovery should reach steady level after 2 ms fade-in, got {}",
            recov[479 * 2]
        );

        // Overrun protection: push 80 ms without pulling (threshold = target 20 + 25 = 45 ms).
        let mut jb_over = AdaptiveJitterBuffer::new(JitterConfig::default()).unwrap();
        for i in 0..4u64 {
            jb_over.push_pcm(&loud, i * 20_000, i * 20_000);
        }
        let stats = jb_over.stats();
        assert!(stats.overruns >= 1, "expected overrun trim to trigger: {stats:?}");
        assert!(
            stats.fill_ms <= 46.0,
            "buffer fill should stay capped near target + 25 ms, got {:.2} ms",
            stats.fill_ms
        );
    }

    #[test]
    fn audio_engine_end_to_end_capture_sink_and_probe() {
        let backends = probe_audio_backends();
        assert!(backends.contains(&AudioBackendKind::Null));

        let cfg = AudioEngineConfig::default();
        let mut engine = AudioEngine::new(cfg.clone()).unwrap();
        let mut encoder = OpusEncoder::new(cfg.sample_rate, cfg.channels).unwrap();
        let capture = CaptureSink::new(cfg.output.clone());
        let shared = capture.shared_buffer();

        engine.start_playback(Box::new(capture)).unwrap();
        assert!(engine.is_playing());

        let frame = 960usize;
        let mut pkt = vec![0u8; 4000];
        for i in 0..6u64 {
            // Pace bursts gently so the worker consumes frames without tripping overrun protection.
            for _ in 0..50 {
                if engine.stats().fill_ms < 25.0 {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
            let pcm = make_sine_stereo(cfg.sample_rate, frame, 440.0, 0.4);
            let len = encoder.encode(&pcm, &mut pkt).unwrap();
            engine
                .push_opus_packet(&pkt[..len], i * 20_000, i * 20_000)
                .unwrap();
        }
        // Queue one PLC packet as well once buffer headroom is available.
        for _ in 0..50 {
            if engine.stats().fill_ms < 25.0 {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        engine.push_opus_plc(frame, 120_000, 120_000).unwrap();

        // Allow background playback thread to drain the SPSC ring cleanly.
        for _ in 0..100 {
            let captured = shared.lock().unwrap().len() / 2;
            if captured >= 6 * frame {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        // Clean shutdown via stop_playback (Drop also calls stop_playback).
        engine.stop_playback();
        assert!(!engine.is_playing());

        let captured = shared.lock().unwrap().clone();
        assert!(
            captured.len() / 2 >= 6 * frame,
            "expected >= {} captured frames, got {}",
            6 * frame,
            captured.len() / 2
        );
        assert!(
            rms(&captured) > 0.05,
            "expected audible captured sine wave, got RMS {}",
            rms(&captured)
        );
        assert_eq!(engine.stats().plc_frames, frame as u64);

        // Verify NullSink opens cleanly regardless of headless VM audio daemon state.
        let mut null_sink = open_audio_sink(cfg.output, AudioBackendKind::Null).unwrap();
        assert_eq!(null_sink.backend(), AudioBackendKind::Null);
        assert_eq!(null_sink.write_frames(&[0.0; 16]).unwrap(), 8);
    }
}
