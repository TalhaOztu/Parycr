//! Lock-free bounded SPSC frame queue with smart stale-frame dropping
//! and deterministic frame pacing, viewport calculation, and rolling telemetry.

use std::cell::UnsafeCell;
use std::fmt;
use std::mem::MaybeUninit;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parycr_decoder::{DecodedFrame, FramePool};

use crate::RenderError;

/// Logical capacity of the bounded frame queue before oldest frames are evicted.
pub const FRAME_QUEUE_CAPACITY: usize = 3;
/// Physical slot count (capacity + 1) so the consumer may hold one slot concurrently
/// while the producer evicts the oldest queued slot without blocking or spinning.
const QUEUE_SLOTS: usize = FRAME_QUEUE_CAPACITY + 1;

const SLOT_FREE: u8 = 0;
const SLOT_WRITING: u8 = 1;
const SLOT_QUEUED: u8 = 2;
const SLOT_CLAIMED: u8 = 3;

const STATS_WINDOW: usize = 64;

/// Cache-line padded wrapper preventing false sharing between producer and consumer cores.
#[repr(align(64))]
struct CachePadded<T>(T);

struct Slot {
    state: AtomicU8,
    seq: AtomicU64,
    frame: UnsafeCell<MaybeUninit<DecodedFrame>>,
}

impl Slot {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(SLOT_FREE),
            seq: AtomicU64::new(0),
            frame: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }
}

struct SharedQueue {
    slots: [CachePadded<Slot>; QUEUE_SLOTS],
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
    next_seq: CachePadded<AtomicU64>,
    dropped_frames: CachePadded<AtomicU64>,
}

// SAFETY: Access to `Slot::frame` is strictly serialized by atomic transitions on
// `Slot::state` (`SLOT_FREE -> SLOT_WRITING -> SLOT_QUEUED -> SLOT_CLAIMED -> SLOT_FREE`).
unsafe impl Send for SharedQueue {}
unsafe impl Sync for SharedQueue {}

impl SharedQueue {
    fn new() -> Self {
        Self {
            slots: [
                CachePadded(Slot::new()),
                CachePadded(Slot::new()),
                CachePadded(Slot::new()),
                CachePadded(Slot::new()),
            ],
            head: CachePadded(AtomicUsize::new(0)),
            tail: CachePadded(AtomicUsize::new(0)),
            next_seq: CachePadded(AtomicU64::new(1)),
            dropped_frames: CachePadded(AtomicU64::new(0)),
        }
    }
}

impl Drop for SharedQueue {
    fn drop(&mut self) {
        for padded in &mut self.slots {
            let slot = &mut padded.0;
            if *slot.state.get_mut() == SLOT_QUEUED {
                // SAFETY: Slot holds an initialized `DecodedFrame` and no other handle exists.
                unsafe {
                    slot.frame.get_mut().assume_init_drop();
                }
                *slot.state.get_mut() = SLOT_FREE;
            }
        }
    }
}

/// Bounded wait-free SPSC video frame queue backed by cache-line padded slots.
pub struct VideoFrameQueue;

impl VideoFrameQueue {
    /// Creates a connected `(VideoFrameProducer, VideoFrameConsumer)` pair with capacity 3.
    pub fn channel() -> (VideoFrameProducer, VideoFrameConsumer) {
        let shared = Arc::new(SharedQueue::new());
        (
            VideoFrameProducer {
                shared: Arc::clone(&shared),
            },
            VideoFrameConsumer { shared },
        )
    }
}

/// Producer endpoint for pushing decoded frames into the bounded queue.
pub struct VideoFrameProducer {
    shared: Arc<SharedQueue>,
}

// SAFETY: Only one producer exists for each queue instance; `SharedQueue` synchronizes
// slot ownership atomically with the single consumer.
unsafe impl Send for VideoFrameProducer {}

impl VideoFrameProducer {
    /// Attempts to enqueue `frame` without dropping queued frames.
    /// Returns `Err(frame)` when all 3 logical slots are already occupied.
    pub fn try_push(&self, frame: DecodedFrame) -> Result<u64, DecodedFrame> {
        let mut free_idx = None;
        let mut queued_count = 0usize;
        for (idx, padded) in self.shared.slots.iter().enumerate() {
            match padded.0.state.load(Ordering::Acquire) {
                SLOT_QUEUED => queued_count += 1,
                SLOT_FREE if free_idx.is_none() => free_idx = Some(idx),
                _ => {}
            }
        }
        if queued_count >= FRAME_QUEUE_CAPACITY {
            return Err(frame);
        }
        let Some(idx) = free_idx else {
            return Err(frame);
        };
        let slot = &self.shared.slots[idx].0;
        if slot
            .state
            .compare_exchange(SLOT_FREE, SLOT_WRITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(frame);
        }
        let seq = self.shared.next_seq.0.fetch_add(1, Ordering::Relaxed);
        // SAFETY: We exclusively own `slot` in `SLOT_WRITING`.
        unsafe {
            (*slot.frame.get()).write(frame);
        }
        slot.seq.store(seq, Ordering::Relaxed);
        slot.state.store(SLOT_QUEUED, Ordering::Release);
        self.shared.tail.0.fetch_add(1, Ordering::Release);
        Ok(seq)
    }

    /// Enqueues `frame` without blocking. If 3 frames are already queued, evicts the
    /// oldest queued frame directly into `pool` and increments `dropped_frames`.
    ///
    /// Returns `(seq, dropped_oldest)`.
    pub fn push_dropping_oldest(&self, frame: DecodedFrame, pool: &mut FramePool) -> (u64, bool) {
        loop {
            let mut free_idx = None;
            let mut queued_count = 0usize;
            let mut oldest: Option<(usize, u64)> = None;

            for (idx, padded) in self.shared.slots.iter().enumerate() {
                let slot = &padded.0;
                match slot.state.load(Ordering::Acquire) {
                    SLOT_QUEUED => {
                        queued_count += 1;
                        let s = slot.seq.load(Ordering::Acquire);
                        if oldest.map_or(true, |(_, best)| s < best) {
                            oldest = Some((idx, s));
                        }
                    }
                    SLOT_FREE if free_idx.is_none() => free_idx = Some(idx),
                    _ => {}
                }
            }

            if queued_count < FRAME_QUEUE_CAPACITY {
                if let Some(idx) = free_idx {
                    let slot = &self.shared.slots[idx].0;
                    if slot
                        .state
                        .compare_exchange(
                            SLOT_FREE,
                            SLOT_WRITING,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        let seq = self.shared.next_seq.0.fetch_add(1, Ordering::Relaxed);
                        // SAFETY: Exclusive ownership via `SLOT_WRITING`.
                        unsafe {
                            (*slot.frame.get()).write(frame);
                        }
                        slot.seq.store(seq, Ordering::Relaxed);
                        slot.state.store(SLOT_QUEUED, Ordering::Release);
                        self.shared.tail.0.fetch_add(1, Ordering::Release);
                        return (seq, false);
                    }
                }
                continue;
            }

            // Queue is logically full; claim the oldest queued slot, recycle it, and reuse it.
            if let Some((evict_idx, _)) = oldest {
                let slot = &self.shared.slots[evict_idx].0;
                if slot
                    .state
                    .compare_exchange(
                        SLOT_QUEUED,
                        SLOT_CLAIMED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    // SAFETY: Exclusive ownership via `SLOT_CLAIMED` guarantees initialized data.
                    let old_frame = unsafe { (*slot.frame.get()).assume_init_read() };
                    pool.recycle(old_frame);
                    self.shared.dropped_frames.0.fetch_add(1, Ordering::Relaxed);
                    self.shared.head.0.fetch_add(1, Ordering::Release);

                    let seq = self.shared.next_seq.0.fetch_add(1, Ordering::Relaxed);
                    // SAFETY: Still exclusively owned by producer; repurpose directly without releasing.
                    unsafe {
                        (*slot.frame.get()).write(frame);
                    }
                    slot.seq.store(seq, Ordering::Relaxed);
                    slot.state.store(SLOT_QUEUED, Ordering::Release);
                    self.shared.tail.0.fetch_add(1, Ordering::Release);
                    return (seq, true);
                }
            }
        }
    }

    /// Total frames evicted due to full-queue drops or consumer `take_latest` coalescing.
    pub fn dropped_frames(&self) -> u64 {
        self.shared.dropped_frames.0.load(Ordering::Relaxed)
    }

    /// Approximate number of currently queued frames.
    pub fn len(&self) -> usize {
        self.shared
            .slots
            .iter()
            .filter(|s| s.0.state.load(Ordering::Acquire) == SLOT_QUEUED)
            .count()
            .min(FRAME_QUEUE_CAPACITY)
    }

    /// Returns `true` if no frames are currently queued.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Consumer endpoint for popping or coalescing the newest decoded frame.
pub struct VideoFrameConsumer {
    shared: Arc<SharedQueue>,
}

// SAFETY: Only one consumer exists for each queue instance; `SharedQueue` synchronizes
// slot ownership atomically with the single producer.
unsafe impl Send for VideoFrameConsumer {}

impl VideoFrameConsumer {
    /// Pops the oldest queued frame in FIFO order, if available.
    pub fn pop(&self) -> Option<(DecodedFrame, u64)> {
        loop {
            let mut oldest: Option<(usize, u64)> = None;
            for (idx, padded) in self.shared.slots.iter().enumerate() {
                let slot = &padded.0;
                if slot.state.load(Ordering::Acquire) == SLOT_QUEUED {
                    let s = slot.seq.load(Ordering::Acquire);
                    if oldest.map_or(true, |(_, best)| s < best) {
                        oldest = Some((idx, s));
                    }
                }
            }
            let (idx, _) = oldest?;
            let slot = &self.shared.slots[idx].0;
            if slot
                .state
                .compare_exchange(
                    SLOT_QUEUED,
                    SLOT_CLAIMED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                let seq = slot.seq.load(Ordering::Relaxed);
                // SAFETY: Exclusive ownership via `SLOT_CLAIMED`.
                let frame = unsafe { (*slot.frame.get()).assume_init_read() };
                slot.state.store(SLOT_FREE, Ordering::Release);
                self.shared.head.0.fetch_add(1, Ordering::Release);
                return Some((frame, seq));
            }
        }
    }

    /// Immediately drains all superseded frames back into `pool`, counting them in
    /// `dropped_frames`, and returns only the newest available frame.
    pub fn take_latest(&self, pool: &mut FramePool) -> Option<DecodedFrame> {
        self.take_latest_with_seq(pool).map(|(frame, _)| frame)
    }

    /// Like [`Self::take_latest`], but also returns the monotonic frame generation sequence ID.
    pub fn take_latest_with_seq(&self, pool: &mut FramePool) -> Option<(DecodedFrame, u64)> {
        let mut candidates = [(0usize, 0u64); QUEUE_SLOTS];
        let mut count = 0usize;
        for (idx, padded) in self.shared.slots.iter().enumerate() {
            let slot = &padded.0;
            if slot.state.load(Ordering::Acquire) == SLOT_QUEUED {
                candidates[count] = (idx, slot.seq.load(Ordering::Acquire));
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }

        // Insertion sort by sequence ascending (max 4 entries, zero heap allocation).
        for i in 1..count {
            let key = candidates[i];
            let mut j = i;
            while j > 0 && candidates[j - 1].1 > key.1 {
                candidates[j] = candidates[j - 1];
                j -= 1;
            }
            candidates[j] = key;
        }

        let mut latest: Option<(DecodedFrame, u64)> = None;
        for &(idx, _) in &candidates[..count] {
            let slot = &self.shared.slots[idx].0;
            if slot
                .state
                .compare_exchange(
                    SLOT_QUEUED,
                    SLOT_CLAIMED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                let seq = slot.seq.load(Ordering::Relaxed);
                // SAFETY: Exclusive ownership via `SLOT_CLAIMED`.
                let frame = unsafe { (*slot.frame.get()).assume_init_read() };
                slot.state.store(SLOT_FREE, Ordering::Release);
                self.shared.head.0.fetch_add(1, Ordering::Release);

                match latest {
                    Some((prev_frame, prev_seq)) if seq > prev_seq => {
                        pool.recycle(prev_frame);
                        self.shared.dropped_frames.0.fetch_add(1, Ordering::Relaxed);
                        latest = Some((frame, seq));
                    }
                    Some((_, _)) => {
                        // Producer wrapped/reused this slot before CAS with an older seq.
                        pool.recycle(frame);
                        self.shared.dropped_frames.0.fetch_add(1, Ordering::Relaxed);
                    }
                    None => {
                        latest = Some((frame, seq));
                    }
                }
            }
        }
        latest
    }

    /// Total frames dropped due to queue overflow or stale-frame coalescing.
    pub fn dropped_frames(&self) -> u64 {
        self.shared.dropped_frames.0.load(Ordering::Relaxed)
    }

    /// Approximate number of currently queued frames.
    pub fn len(&self) -> usize {
        self.shared
            .slots
            .iter()
            .filter(|s| s.0.state.load(Ordering::Acquire) == SLOT_QUEUED)
            .count()
            .min(FRAME_QUEUE_CAPACITY)
    }

    /// Returns `true` if no frames are currently queued.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Swapchain presentation mode controlling latency vs tear-free pacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PresentMode {
    /// Low-latency non-blocking presentation coalescing to latest frame on display refresh.
    #[default]
    Mailbox,
    /// Strict vsync-paced FIFO presentation locked to the display refresh interval.
    Fifo,
    /// Present immediately with zero wait for minimal latency.
    Immediate,
}

impl PresentMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mailbox => "mailbox",
            Self::Fifo => "fifo",
            Self::Immediate => "immediate",
        }
    }
}

impl fmt::Display for PresentMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PresentMode {
    type Err = RenderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "mailbox" | "triple" => Ok(Self::Mailbox),
            "fifo" | "vsync" => Ok(Self::Fifo),
            "immediate" | "tearing" | "none" => Ok(Self::Immediate),
            _ => Err(RenderError::InvalidConfig(format!(
                "unknown present mode: {s}"
            ))),
        }
    }
}

/// Decision returned by [`FramePacer::check_present`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentDecision {
    /// Present the frame right now.
    PresentNow,
    /// Wait at most the returned duration before presenting.
    Wait(Duration),
}

/// Aspect-ratio-preserving destination rectangle in physical surface pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViewportRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Computes an aspect-ratio-preserving HiDPI physical viewport rect centered inside
/// `(win_w, win_h)`, accounting for clockwise quarter-turn `rotation` (`0..=3`).
pub fn compute_viewport(
    win_w: u32,
    win_h: u32,
    src_w: u32,
    src_h: u32,
    rotation: u8,
) -> ViewportRect {
    if win_w == 0 || win_h == 0 || src_w == 0 || src_h == 0 {
        return ViewportRect::default();
    }
    let (eff_w, eff_h) = if rotation % 2 == 1 {
        (src_h as u64, src_w as u64)
    } else {
        (src_w as u64, src_h as u64)
    };
    let ww = win_w as u64;
    let wh = win_h as u64;

    if ww * eff_h > wh * eff_w {
        // Window is wider than rotated video: pillarbox left/right.
        let vp_w = ((wh * eff_w + eff_h / 2) / eff_h).clamp(1, ww) as u32;
        ViewportRect {
            x: (win_w - vp_w) / 2,
            y: 0,
            width: vp_w,
            height: win_h,
        }
    } else {
        // Window is taller than or equal to rotated video: letterbox top/bottom.
        let vp_h = ((ww * eff_h + eff_w / 2) / eff_w).clamp(1, wh) as u32;
        ViewportRect {
            x: 0,
            y: (win_h - vp_h) / 2,
            width: win_w,
            height: vp_h,
        }
    }
}

/// Converts logical window dimensions into physical HiDPI pixel dimensions.
pub fn physical_size(logical_w: f32, logical_h: f32, scale_factor: f32) -> (u32, u32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let w = (logical_w.max(0.0) * scale).round().max(0.0) as u32;
    let h = (logical_h.max(0.0) * scale).round().max(0.0) as u32;
    (w, h)
}

/// Rolling presentation and pacing telemetry snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RenderStats {
    pub presented_frames: u64,
    pub dropped_frames: u64,
    pub skipped_static_frames: u64,
    pub fps: f64,
    pub avg_frame_time_ms: f64,
    pub jitter_ms: f64,
    pub last_frame_time_ms: f64,
}

/// Deterministic frame pacer with static-frame upload suppression and rolling FPS/jitter stats.
#[derive(Debug)]
pub struct FramePacer {
    present_mode: PresentMode,
    refresh_rate_hz: u32,
    frame_interval: Duration,
    last_uploaded_gen: Option<u64>,
    last_present: Option<Instant>,
    next_deadline: Option<Instant>,
    intervals_ms: [f64; STATS_WINDOW],
    interval_count: usize,
    interval_cursor: usize,
    presented_frames: u64,
    dropped_frames: u64,
    skipped_static_frames: u64,
    last_frame_time_ms: f64,
}

impl FramePacer {
    /// Creates a new pacer configured for `present_mode` and `refresh_rate_hz`.
    pub fn new(present_mode: PresentMode, refresh_rate_hz: u32) -> Self {
        let hz = refresh_rate_hz.max(1);
        let frame_interval = Duration::from_secs_f64(1.0 / hz as f64);
        Self {
            present_mode,
            refresh_rate_hz: hz,
            frame_interval,
            last_uploaded_gen: None,
            last_present: None,
            next_deadline: None,
            intervals_ms: [0.0; STATS_WINDOW],
            interval_count: 0,
            interval_cursor: 0,
            presented_frames: 0,
            dropped_frames: 0,
            skipped_static_frames: 0,
            last_frame_time_ms: 0.0,
        }
    }

    pub fn present_mode(&self) -> PresentMode {
        self.present_mode
    }

    pub fn set_present_mode(&mut self, mode: PresentMode) {
        self.present_mode = mode;
        self.next_deadline = None;
    }

    pub fn refresh_rate_hz(&self) -> u32 {
        self.refresh_rate_hz
    }

    pub fn set_refresh_rate_hz(&mut self, hz: u32) {
        let clamped = hz.max(1);
        self.refresh_rate_hz = clamped;
        self.frame_interval = Duration::from_secs_f64(1.0 / clamped as f64);
    }

    pub fn frame_interval(&self) -> Duration {
        self.frame_interval
    }

    pub fn last_uploaded_gen(&self) -> Option<u64> {
        self.last_uploaded_gen
    }

    /// Returns `true` if `frame_gen` differs from the last uploaded generation.
    pub fn should_upload(&self, frame_gen: u64) -> bool {
        self.last_uploaded_gen != Some(frame_gen)
    }

    /// Records that `frame_gen` has been uploaded to the GPU/surface buffer.
    pub fn mark_uploaded(&mut self, frame_gen: u64) {
        self.last_uploaded_gen = Some(frame_gen);
    }

    /// Forces the next frame generation to be re-uploaded (e.g. after resize or rotation).
    pub fn invalidate_upload(&mut self) {
        self.last_uploaded_gen = None;
    }

    /// Evaluates whether a frame should be presented at `now` according to `present_mode`.
    pub fn check_present(&self, now: Instant) -> PresentDecision {
        match self.present_mode {
            PresentMode::Immediate => PresentDecision::PresentNow,
            PresentMode::Mailbox => match self.last_present {
                None => PresentDecision::PresentNow,
                Some(prev) => {
                    let target = prev + self.frame_interval;
                    if now >= target {
                        PresentDecision::PresentNow
                    } else {
                        PresentDecision::Wait(target - now)
                    }
                }
            },
            PresentMode::Fifo => match self.next_deadline {
                None => PresentDecision::PresentNow,
                Some(deadline) => {
                    if now >= deadline {
                        PresentDecision::PresentNow
                    } else {
                        PresentDecision::Wait(deadline - now)
                    }
                }
            },
        }
    }

    /// Records a completed presentation at `now` and updates rolling FPS/jitter metrics.
    pub fn record_present(&mut self, now: Instant, dropped_frames: u64) {
        if let Some(prev) = self.last_present {
            let dt_ms = now
                .saturating_duration_since(prev)
                .as_secs_f64()
                * 1_000.0;
            self.last_frame_time_ms = dt_ms;
            self.intervals_ms[self.interval_cursor] = dt_ms;
            self.interval_cursor = (self.interval_cursor + 1) % STATS_WINDOW;
            if self.interval_count < STATS_WINDOW {
                self.interval_count += 1;
            }
        }
        self.last_present = Some(now);
        self.presented_frames += 1;
        self.dropped_frames = dropped_frames;

        match self.present_mode {
            PresentMode::Fifo => {
                let next = match self.next_deadline {
                    Some(d) => d + self.frame_interval,
                    None => now + self.frame_interval,
                };
                self.next_deadline = Some(if next < now {
                    now + self.frame_interval
                } else {
                    next
                });
            }
            PresentMode::Mailbox => {
                self.next_deadline = Some(now + self.frame_interval);
            }
            PresentMode::Immediate => {
                self.next_deadline = None;
            }
        }
    }

    /// Records a skipped GPU upload because the incoming frame generation was unchanged.
    pub fn record_static_skip(&mut self) {
        self.skipped_static_frames += 1;
    }

    /// Returns a snapshot of rolling FPS, frame-time average, jitter (stddev), and drop counts.
    pub fn stats(&self) -> RenderStats {
        let (avg, jitter, fps) = if self.interval_count > 0 {
            let slice = &self.intervals_ms[..self.interval_count];
            let sum: f64 = slice.iter().sum();
            let mean = sum / self.interval_count as f64;
            let var: f64 = slice
                .iter()
                .map(|&v| {
                    let d = v - mean;
                    d * d
                })
                .sum::<f64>()
                / self.interval_count as f64;
            let fps = if mean > 0.0 { 1_000.0 / mean } else { 0.0 };
            (mean, var.sqrt(), fps)
        } else {
            (0.0, 0.0, 0.0)
        };

        RenderStats {
            presented_frames: self.presented_frames,
            dropped_frames: self.dropped_frames,
            skipped_static_frames: self.skipped_static_frames,
            fps,
            avg_frame_time_ms: avg,
            jitter_ms: jitter,
            last_frame_time_ms: self.last_frame_time_ms,
        }
    }
}
