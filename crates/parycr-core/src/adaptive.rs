use parycr_protocol::ControlMessage;

const DROP_DECREASE_RATIO: f64 = 0.05;
const DROP_CLEAN_RATIO: f64 = 0.005;
const RTT_CONGESTED_US: u64 = 80_000;
const RTT_CLEAN_US: u64 = 40_000;
const CLEAN_WINDOWS_BEFORE_INCREASE: u32 = 5;

/// AIMD dynamic bitrate controller emitting `SetBitrate` updates on sustained drops or high RTT.
#[derive(Debug, Clone)]
pub struct BitrateController {
    enabled: bool,
    current_bps: u32,
    min_bps: u32,
    max_bps: u32,
    prev_presented: u64,
    prev_dropped: u64,
    clean_windows: u32,
}

impl BitrateController {
    pub fn new(enabled: bool, initial_bps: u32, min_bps: u32, max_bps: u32) -> Self {
        let max_bps = max_bps.max(initial_bps).max(1);
        let min_bps = min_bps.min(max_bps).max(1);
        let current_bps = initial_bps.clamp(min_bps, max_bps);
        Self {
            enabled,
            current_bps,
            min_bps,
            max_bps,
            prev_presented: 0,
            prev_dropped: 0,
            clean_windows: 0,
        }
    }

    pub fn current_bps(&self) -> u32 {
        self.current_bps
    }

    /// Evaluates one periodic window (typically 1 s) and optionally returns a `SetBitrate` message.
    pub fn evaluate(
        &mut self,
        total_presented: u64,
        total_dropped: u64,
        rtt_us: Option<u64>,
    ) -> Option<ControlMessage> {
        let d_pres = total_presented.saturating_sub(self.prev_presented);
        let d_drop = total_dropped.saturating_sub(self.prev_dropped);
        self.prev_presented = total_presented;
        self.prev_dropped = total_dropped;

        if !self.enabled {
            return None;
        }

        let total = d_pres + d_drop;
        let drop_ratio = if total > 0 {
            d_drop as f64 / total as f64
        } else {
            0.0
        };
        let rtt_congested = rtt_us.is_some_and(|r| r > RTT_CONGESTED_US);
        let rtt_clean = rtt_us.map_or(true, |r| r < RTT_CLEAN_US);

        if drop_ratio > DROP_DECREASE_RATIO || rtt_congested {
            self.clean_windows = 0;
            let next = ((self.current_bps as f64) * 0.80).round() as u32;
            let clamped = next.clamp(self.min_bps, self.max_bps);
            if clamped != self.current_bps {
                self.current_bps = clamped;
                return Some(ControlMessage::SetBitrate { bps: clamped });
            }
            return None;
        }

        if drop_ratio < DROP_CLEAN_RATIO && rtt_clean {
            self.clean_windows = self.clean_windows.saturating_add(1);
            if self.clean_windows >= CLEAN_WINDOWS_BEFORE_INCREASE {
                self.clean_windows = 0;
                let next = ((self.current_bps as f64) * 1.10).round() as u32;
                let clamped = next.clamp(self.min_bps, self.max_bps);
                if clamped != self.current_bps {
                    self.current_bps = clamped;
                    return Some(ControlMessage::SetBitrate { bps: clamped });
                }
            }
        } else {
            self.clean_windows = 0;
        }

        None
    }
}

/// Tracks A/V presentation skew on Android's shared `CLOCK_MONOTONIC` microsecond timeline.
///
/// Video is never artificially delayed; in normal mode, the monitor computes a gentle audio
/// target bias within `[15 ms, 45 ms]` (max ±5 ms step per evaluation). In `--low-latency`
/// mode, bias adjustment is disabled.
#[derive(Debug, Clone)]
pub struct AvSyncMonitor {
    low_latency: bool,
    video_sample: Option<(u64, u64)>, // (pts_us, host_rx_us)
    audio_sample: Option<(u64, u64)>, // (pts_us, host_rx_us)
    last_skew_ms: f64,
    current_bias_ms: f64,
}

impl AvSyncMonitor {
    pub fn new(low_latency: bool, initial_audio_target_ms: u32) -> Self {
        Self {
            low_latency,
            video_sample: None,
            audio_sample: None,
            last_skew_ms: 0.0,
            current_bias_ms: (initial_audio_target_ms as f64).clamp(15.0, 45.0),
        }
    }

    pub fn record_video(&mut self, pts_us: u64, host_rx_us: u64) {
        self.video_sample = Some((pts_us, host_rx_us));
    }

    pub fn record_audio(&mut self, pts_us: u64, host_rx_us: u64) {
        self.audio_sample = Some((pts_us, host_rx_us));
    }

    /// Latest signed A/V skew in milliseconds (`> 0` means video lags behind audio).
    pub fn skew_ms(&self) -> f64 {
        self.last_skew_ms
    }

    /// Recomputes skew and returns an optional gentle audio jitter-target bias in ms.
    pub fn evaluate(&mut self) -> Option<u32> {
        let (v_pts, v_rx) = self.video_sample?;
        let (a_pts, a_rx) = self.audio_sample?;

        // Relative transit difference: (v_rx - v_pts) - (a_rx - a_pts) in microseconds.
        let v_transit = v_rx as i128 - v_pts as i128;
        let a_transit = a_rx as i128 - a_pts as i128;
        let skew_us = (v_transit - a_transit).clamp(-500_000, 500_000);
        self.last_skew_ms = skew_us as f64 / 1000.0;

        if self.low_latency {
            return None;
        }

        // Only adjust audio target when video meaningfully trails or leads audio (> 5 ms).
        let delta = if self.last_skew_ms > 5.0 {
            ((self.last_skew_ms - 5.0) * 0.5).min(5.0)
        } else if self.last_skew_ms < -5.0 {
            ((self.last_skew_ms + 5.0) * 0.5).max(-5.0)
        } else {
            return None;
        };

        let next = (self.current_bias_ms + delta).clamp(15.0, 45.0);
        if (next - self.current_bias_ms).abs() >= 1.0 {
            self.current_bias_ms = next;
            Some(next.round() as u32)
        } else {
            None
        }
    }
}
