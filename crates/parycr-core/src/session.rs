use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parycr_adb::{
    accept_with_timeout, connect_with_retry, AdbClient, ChannelRole, ServerProcess, Tunnel,
    TunnelMode,
};
use parycr_audio::{
    open_audio_sink, AudioBackendKind, AudioEngine, AudioSink, AudioStats, NullSink,
};
use parycr_control::{
    ClipboardBackend, ClipboardStats, ClipboardSyncConfig, ControlRouter, HostInputEvent, HostKey,
    KeyModifiers, MouseButton, ViewportGeometry,
};
use parycr_decoder::{
    create_decoder, ActiveBackend, ColorInfo, DecodedFrame, FramePool, ParameterSetCache,
};
use parycr_protocol::{
    read_packet_into, ControlMessage, DeviceMessage, SessionHandshake, MAX_AUDIO_PACKET_LEN,
    MAX_VIDEO_PACKET_LEN,
};
use parycr_render::{
    GraphicsBackend, NativeWindow, RenderStats, Renderer, VideoFrameConsumer, VideoFrameQueue,
    WindowConfig, WindowEvent, WindowKey, WindowModifiers, WindowMouseButton,
};

use crate::adaptive::{AvSyncMonitor, BitrateController};
use crate::config::SessionConfig;
use crate::error::CoreError;

const CONTROL_QUEUE_CAPACITY: usize = 256;
const FRAME_RETURN_CAPACITY: usize = 8;
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(150);
const ADAPTIVE_TICK_INTERVAL: Duration = Duration::from_secs(1);
const PING_INTERVAL: Duration = Duration::from_secs(2);

fn map_window_key(key: WindowKey) -> HostKey {
    match key {
        WindowKey::A => HostKey::A,
        WindowKey::B => HostKey::B,
        WindowKey::C => HostKey::C,
        WindowKey::D => HostKey::D,
        WindowKey::E => HostKey::E,
        WindowKey::F => HostKey::F,
        WindowKey::G => HostKey::G,
        WindowKey::H => HostKey::H,
        WindowKey::I => HostKey::I,
        WindowKey::J => HostKey::J,
        WindowKey::K => HostKey::K,
        WindowKey::L => HostKey::L,
        WindowKey::M => HostKey::M,
        WindowKey::N => HostKey::N,
        WindowKey::O => HostKey::O,
        WindowKey::P => HostKey::P,
        WindowKey::Q => HostKey::Q,
        WindowKey::R => HostKey::R,
        WindowKey::S => HostKey::S,
        WindowKey::T => HostKey::T,
        WindowKey::U => HostKey::U,
        WindowKey::V => HostKey::V,
        WindowKey::W => HostKey::W,
        WindowKey::X => HostKey::X,
        WindowKey::Y => HostKey::Y,
        WindowKey::Z => HostKey::Z,
        WindowKey::Digit0 => HostKey::Digit0,
        WindowKey::Digit1 => HostKey::Digit1,
        WindowKey::Digit2 => HostKey::Digit2,
        WindowKey::Digit3 => HostKey::Digit3,
        WindowKey::Digit4 => HostKey::Digit4,
        WindowKey::Digit5 => HostKey::Digit5,
        WindowKey::Digit6 => HostKey::Digit6,
        WindowKey::Digit7 => HostKey::Digit7,
        WindowKey::Digit8 => HostKey::Digit8,
        WindowKey::Digit9 => HostKey::Digit9,
        WindowKey::Minus => HostKey::Minus,
        WindowKey::Equals => HostKey::Equals,
        WindowKey::LeftBracket => HostKey::LeftBracket,
        WindowKey::RightBracket => HostKey::RightBracket,
        WindowKey::Backslash => HostKey::Backslash,
        WindowKey::Semicolon => HostKey::Semicolon,
        WindowKey::Apostrophe => HostKey::Apostrophe,
        WindowKey::Grave => HostKey::Grave,
        WindowKey::Comma => HostKey::Comma,
        WindowKey::Period => HostKey::Period,
        WindowKey::Slash => HostKey::Slash,
        WindowKey::Enter => HostKey::Enter,
        WindowKey::Escape => HostKey::Escape,
        WindowKey::Backspace => HostKey::Backspace,
        WindowKey::Tab => HostKey::Tab,
        WindowKey::Space => HostKey::Space,
        WindowKey::Delete => HostKey::Delete,
        WindowKey::Insert => HostKey::Insert,
        WindowKey::ArrowUp => HostKey::ArrowUp,
        WindowKey::ArrowDown => HostKey::ArrowDown,
        WindowKey::ArrowLeft => HostKey::ArrowLeft,
        WindowKey::ArrowRight => HostKey::ArrowRight,
        WindowKey::Home => HostKey::Home,
        WindowKey::End => HostKey::End,
        WindowKey::PageUp => HostKey::PageUp,
        WindowKey::PageDown => HostKey::PageDown,
        WindowKey::F1 => HostKey::F1,
        WindowKey::F2 => HostKey::F2,
        WindowKey::F3 => HostKey::F3,
        WindowKey::F4 => HostKey::F4,
        WindowKey::F5 => HostKey::F5,
        WindowKey::F6 => HostKey::F6,
        WindowKey::F7 => HostKey::F7,
        WindowKey::F8 => HostKey::F8,
        WindowKey::F9 => HostKey::F9,
        WindowKey::F10 => HostKey::F10,
        WindowKey::F11 => HostKey::F11,
        WindowKey::F12 => HostKey::F12,
        WindowKey::ShiftLeft => HostKey::ShiftLeft,
        WindowKey::ShiftRight => HostKey::ShiftRight,
        WindowKey::ControlLeft => HostKey::ControlLeft,
        WindowKey::ControlRight => HostKey::ControlRight,
        WindowKey::AltLeft => HostKey::AltLeft,
        WindowKey::AltRight => HostKey::AltRight,
        WindowKey::MetaLeft => HostKey::MetaLeft,
        WindowKey::MetaRight => HostKey::MetaRight,
        WindowKey::VolumeUp => HostKey::VolumeUp,
        WindowKey::VolumeDown => HostKey::VolumeDown,
        WindowKey::Power => HostKey::Power,
        WindowKey::AndroidBack => HostKey::AndroidBack,
        WindowKey::AndroidHome => HostKey::AndroidHome,
        WindowKey::AndroidAppSwitch => HostKey::AndroidAppSwitch,
        WindowKey::Unknown => HostKey::Unknown,
    }
}

fn map_window_modifiers(m: WindowModifiers) -> KeyModifiers {
    let mut out = KeyModifiers::empty();
    if m.shift {
        out = out.with(KeyModifiers::SHIFT);
    }
    if m.ctrl {
        out = out.with(KeyModifiers::CTRL);
    }
    if m.alt {
        out = out.with(KeyModifiers::ALT);
    }
    if m.meta {
        out = out.with(KeyModifiers::META);
    }
    out
}

/// Converts a native window input event into a control-layer [`HostInputEvent`].
/// Returns `None` for window lifecycle events (`CloseRequested`, `Resized`, `RedrawRequested`).
pub fn translate_window_event(ev: WindowEvent) -> Option<HostInputEvent> {
    match ev {
        WindowEvent::Key {
            key,
            pressed,
            repeat,
            modifiers,
            text,
        } => Some(HostInputEvent::Key {
            key: map_window_key(key),
            pressed,
            repeat,
            modifiers: map_window_modifiers(modifiers),
            text,
        }),
        WindowEvent::PointerButton {
            button,
            pressed,
            x,
            y,
        } => Some(HostInputEvent::PointerButton {
            button: match button {
                WindowMouseButton::Left => MouseButton::Left,
                WindowMouseButton::Right => MouseButton::Right,
                WindowMouseButton::Middle => MouseButton::Middle,
                WindowMouseButton::Back => MouseButton::Back,
                WindowMouseButton::Forward => MouseButton::Forward,
            },
            pressed,
            x,
            y,
        }),
        WindowEvent::PointerMove { x, y } => Some(HostInputEvent::PointerMove { x, y }),
        WindowEvent::Scroll { x, y, dx, dy } => Some(HostInputEvent::Scroll { x, y, dx, dy }),
        WindowEvent::CloseRequested | WindowEvent::Resized { .. } | WindowEvent::RedrawRequested => {
            None
        }
    }
}

fn fit_window_size(dev_w: u32, dev_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let mw = max_w.max(1);
    let mh = max_h.max(1);
    if dev_w == 0 || dev_h == 0 {
        return (mw, mh);
    }
    let scale = (mw as f64 / dev_w as f64).min(mh as f64 / dev_h as f64);
    let mut w = (dev_w as f64 * scale).round() as u32;
    let mut h = (dev_h as f64 * scale).round() as u32;
    if mw >= 160 && mh >= 160 {
        w = w.max(160).min(mw);
        h = h.max(160).min(mh);
    } else {
        w = w.clamp(1, mw);
        h = h.clamp(1, mh);
    }
    (w, h)
}

/// Connected, already-tuned TCP streams for a mirroring session.
pub struct SessionStreams {
    pub video: TcpStream,
    pub audio: Option<TcpStream>,
    pub control: TcpStream,
}

/// Snapshot of runtime telemetry across video, audio, control, and adaptive loops.
#[derive(Debug, Clone)]
pub struct SessionStats {
    pub device_name: String,
    pub width: u32,
    pub height: u32,
    pub video_backend: ActiveBackend,
    pub graphics_backend: GraphicsBackend,
    pub audio_backend: Option<AudioBackendKind>,
    pub current_bitrate_bps: u32,
    pub rtt_us: Option<u64>,
    pub av_skew_ms: f64,
    pub video_packets: u64,
    pub audio_packets: u64,
    pub render_stats: RenderStats,
    pub audio_stats: Option<AudioStats>,
    pub clipboard_stats: ClipboardStats,
}

struct SharedTelemetry {
    running: AtomicBool,
    video_packets: AtomicU64,
    audio_packets: AtomicU64,
    last_video_pts_us: AtomicU64,
    last_video_rx_us: AtomicU64,
    last_audio_pts_us: AtomicU64,
    last_audio_rx_us: AtomicU64,
    last_rtt_us: AtomicU64,
    has_rtt: AtomicBool,
    inbound_device_msgs: Mutex<Vec<DeviceMessage>>,
    audio_stats: Mutex<Option<AudioStats>>,
    epoch: Instant,
}

impl SharedTelemetry {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            video_packets: AtomicU64::new(0),
            audio_packets: AtomicU64::new(0),
            last_video_pts_us: AtomicU64::new(0),
            last_video_rx_us: AtomicU64::new(0),
            last_audio_pts_us: AtomicU64::new(0),
            last_audio_rx_us: AtomicU64::new(0),
            last_rtt_us: AtomicU64::new(0),
            has_rtt: AtomicBool::new(false),
            inbound_device_msgs: Mutex::new(Vec::new()),
            audio_stats: Mutex::new(None),
            epoch: Instant::now(),
        }
    }

    fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros().min(u64::MAX as u128) as u64
    }

    fn rtt_us(&self) -> Option<u64> {
        if self.has_rtt.load(Ordering::Acquire) {
            Some(self.last_rtt_us.load(Ordering::Acquire))
        } else {
            None
        }
    }
}

/// Active mirroring session owning worker threads, renderer, control router, and optional ADB guards.
pub struct MirrorSession {
    config: SessionConfig,
    handshake: SessionHandshake,
    video_backend: ActiveBackend,
    audio_backend: Option<AudioBackendKind>,
    renderer: Renderer,
    render_pool: FramePool,
    frame_consumer: VideoFrameConsumer,
    frame_return_tx: SyncSender<DecodedFrame>,
    control_router: ControlRouter,
    control_tx: SyncSender<ControlMessage>,
    bitrate_ctrl: BitrateController,
    av_sync: AvSyncMonitor,
    shared: Arc<SharedTelemetry>,
    video_sock: TcpStream,
    audio_sock: Option<TcpStream>,
    control_sock: TcpStream,
    workers: Vec<JoinHandle<()>>,
    server_process: Option<ServerProcess>,
    tunnel: Option<Tunnel>,
    last_clip_poll: Instant,
    last_adaptive_tick: Instant,
    last_ping: Instant,
    rotation: u8,
    device_width: u32,
    device_height: u32,
    shut_down: bool,
}

impl MirrorSession {
    /// Discovers the target Android device, deploys `parycr-server.dex`, opens the ADB tunnel,
    /// spawns `app_process`, connects video/audio/control streams, and starts session workers.
    pub fn connect_adb(config: SessionConfig) -> Result<Self, CoreError> {
        config.validate()?;
        let adb = match &config.adb_path {
            Some(p) => AdbClient::with_path(p),
            None => AdbClient::new(),
        };
        let device = adb.resolve_device(config.serial.as_deref())?;
        let dex_path = config.resolve_server_dex_path();
        let launch_base = config.to_server_launch_config("parycr".to_string(), false);
        adb.push_server(&device.serial, &dex_path, &launch_base.remote_dex_path)?;

        let (tunnel, listener) = if config.force_adb_forward {
            let socket_name = parycr_adb::unique_socket_name();
            (adb.setup_forward(&device.serial, &socket_name)?, None)
        } else {
            adb.setup_tunnel_auto(&device.serial)?
        };

        let is_forward = tunnel.mode() == TunnelMode::Forward;
        let launch_cfg = config.to_server_launch_config(tunnel.socket_name().to_string(), is_forward);
        let server_process = adb.spawn_server(&device.serial, &launch_cfg)?;

        let timeout = config.connect_timeout;
        let streams = if let Some(ref listener) = listener {
            let video = accept_with_timeout(listener, ChannelRole::Video, timeout)?;
            let audio = if config.audio_enabled {
                Some(accept_with_timeout(listener, ChannelRole::Audio, timeout)?)
            } else {
                None
            };
            let control = accept_with_timeout(listener, ChannelRole::Control, timeout)?;
            SessionStreams {
                video,
                audio,
                control,
            }
        } else {
            let addr = SocketAddr::from(([127, 0, 0, 1], tunnel.local_port()));
            let video = connect_with_retry(addr, ChannelRole::Video, timeout)?;
            let audio = if config.audio_enabled {
                Some(connect_with_retry(addr, ChannelRole::Audio, timeout)?)
            } else {
                None
            };
            let control = connect_with_retry(addr, ChannelRole::Control, timeout)?;
            SessionStreams {
                video,
                audio,
                control,
            }
        };

        let mut session = Self::from_streams(config, streams, None, None)?;
        session.server_process = Some(server_process);
        session.tunnel = Some(tunnel);
        Ok(session)
    }

    /// Initializes a live session directly over pre-connected TCP streams (used by both ADB
    /// startup and end-to-end loopback integration tests).
    pub fn from_streams(
        mut config: SessionConfig,
        mut streams: SessionStreams,
        clipboard_override: Option<Box<dyn ClipboardBackend>>,
        audio_sink_override: Option<Box<dyn AudioSink>>,
    ) -> Result<Self, CoreError> {
        config.validate()?;
        let handshake = SessionHandshake::read_from(&mut streams.video)?;
        let color = ColorInfo {
            matrix: handshake.color_matrix,
            range: handshake.color_range,
        };

        let mut decoder = create_decoder(config.to_decoder_config(handshake.video_codec, color))?;
        let video_backend = decoder.active_backend();

        let render_cfg = config.to_render_config(0);
        let renderer = if !config.headless {
            let (win_w, win_h) = fit_window_size(
                handshake.width,
                handshake.height,
                config.window_width,
                config.window_height,
            );
            let win_cfg = WindowConfig {
                title: format!("parycr - {}", handshake.device_name),
                width: win_w,
                height: win_h,
                present_mode: config.effective_present_mode(),
                resizable: true,
            };
            match NativeWindow::open(win_cfg) {
                Ok(win) => {
                    let (actual_w, actual_h) = win.size();
                    config.window_width = actual_w;
                    config.window_height = actual_h;
                    Renderer::with_window(render_cfg, win)?
                }
                Err(_) => Renderer::new(render_cfg)?,
            }
        } else {
            Renderer::new(render_cfg)?
        };

        let (frame_producer, frame_consumer) = VideoFrameQueue::channel();
        let (frame_return_tx, frame_return_rx) =
            mpsc::sync_channel::<DecodedFrame>(FRAME_RETURN_CAPACITY);

        let shared = Arc::new(SharedTelemetry::new());

        let video_sock = streams.video.try_clone()?;
        let audio_sock = match &streams.audio {
            Some(s) => Some(s.try_clone()?),
            None => None,
        };
        let control_sock = streams.control.try_clone()?;
        let control_rx_stream = streams.control.try_clone()?;
        let control_tx_stream = streams.control;

        let mut workers = Vec::with_capacity(4);

        // 1. Video receive + decode thread (reuses packet buffer + recycles FramePool buffers).
        let video_codec = handshake.video_codec;
        let video_shared = Arc::clone(&shared);
        let mut video_reader = streams.video;
        let video_handle = thread::Builder::new()
            .name("parycr-video-rx".to_string())
            .spawn(move || {
                let mut pkt_buf = Vec::with_capacity(64 * 1024);
                let mut evict_pool = FramePool::new(4);
                let mut param_cache = ParameterSetCache::new(video_codec);
                let mut combined_buf = Vec::new();
                while video_shared.running.load(Ordering::Acquire) {
                    while let Ok(returned) = frame_return_rx.try_recv() {
                        decoder.recycle_frame(returned);
                    }
                    match read_packet_into(&mut video_reader, MAX_VIDEO_PACKET_LEN, &mut pkt_buf) {
                        Ok(header) => {
                            if header.flags.is_eos() {
                                break;
                            }
                            video_shared.video_packets.fetch_add(1, Ordering::Relaxed);
                            if header.flags.is_config() {
                                param_cache.update_from_bytes(&pkt_buf);
                                let _ = decoder.configure(&pkt_buf);
                                continue;
                            }
                            let decode_slice = param_cache.prepare_packet_into(
                                &pkt_buf,
                                header.flags.is_key_frame(),
                                &mut combined_buf,
                            );
                            if let Ok(Some(frame)) = decoder.decode(decode_slice, header.pts_us) {
                                video_shared
                                    .last_video_pts_us
                                    .store(header.pts_us, Ordering::Release);
                                video_shared
                                    .last_video_rx_us
                                    .store(video_shared.now_us(), Ordering::Release);
                                let _ = frame_producer.push_dropping_oldest(frame, &mut evict_pool);
                                if evict_pool.available() > 0 {
                                    // Recycle pool is bounded; re-inject frames directly on next pass.
                                    while let Ok(f) = evict_pool.acquire(
                                        1,
                                        1,
                                        parycr_decoder::PixelFormat::Yuv420p,
                                        color,
                                    ) {
                                        decoder.recycle_frame(f);
                                        if evict_pool.available() == 0 {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            video_shared.running.store(false, Ordering::Release);
                            break;
                        }
                    }
                }
            })?;
        workers.push(video_handle);

        // 2. Optional audio receive + decode + playback thread.
        let audio_backend = if config.audio_enabled && handshake.flags.audio_enabled() {
            if let Some(mut audio_reader) = streams.audio {
                let sample_rate = if handshake.audio_sample_rate > 0 {
                    handshake.audio_sample_rate
                } else {
                    48_000
                };
                let channels = if handshake.audio_channels > 0 {
                    u16::from(handshake.audio_channels)
                } else {
                    2
                };
                let audio_cfg = config.to_audio_config(sample_rate, channels);
                let mut audio_engine = AudioEngine::new(audio_cfg.clone())?;
                let sink: Box<dyn AudioSink> = match audio_sink_override {
                    Some(s) => s,
                    None => open_audio_sink(audio_cfg.output.clone(), config.audio_backend)
                        .unwrap_or_else(|_| Box::new(NullSink::new(audio_cfg.output.clone()))),
                };
                let chosen_backend = sink.backend();
                audio_engine.start_playback(sink)?;

                let audio_shared = Arc::clone(&shared);
                let frame_samples = ((u64::from(sample_rate)
                    * u64::from(handshake.audio_frame_ms.max(10)))
                    / 1000) as usize;
                let audio_handle = thread::Builder::new()
                    .name("parycr-audio-rx".to_string())
                    .spawn(move || {
                        let mut pkt_buf = Vec::with_capacity(4096);
                        while audio_shared.running.load(Ordering::Acquire) {
                            match read_packet_into(
                                &mut audio_reader,
                                MAX_AUDIO_PACKET_LEN,
                                &mut pkt_buf,
                            ) {
                                Ok(header) => {
                                    if header.flags.is_eos() {
                                        break;
                                    }
                                    let now_us = audio_shared.now_us();
                                    audio_shared.audio_packets.fetch_add(1, Ordering::Relaxed);
                                    let pushed = if header.flags.is_discontinuity() {
                                        audio_engine.push_opus_plc(
                                            frame_samples,
                                            header.pts_us,
                                            now_us,
                                        )
                                    } else {
                                        audio_engine.push_opus_packet(
                                            &pkt_buf,
                                            header.pts_us,
                                            now_us,
                                        )
                                    };
                                    if pushed.is_ok() {
                                        audio_shared
                                            .last_audio_pts_us
                                            .store(header.pts_us, Ordering::Release);
                                        audio_shared
                                            .last_audio_rx_us
                                            .store(now_us, Ordering::Release);
                                    }
                                    if let Ok(mut slot) = audio_shared.audio_stats.lock() {
                                        *slot = Some(audio_engine.stats());
                                    }
                                }
                                Err(_) => {
                                    break;
                                }
                            }
                        }
                        audio_engine.stop_playback();
                    })?;
                workers.push(audio_handle);
                Some(chosen_backend)
            } else {
                None
            }
        } else {
            None
        };

        // 3. Device-to-host control reader thread.
        let ctrl_rx_shared = Arc::clone(&shared);
        let mut ctrl_reader = control_rx_stream;
        let ctrl_rx_handle = thread::Builder::new()
            .name("parycr-ctrl-rx".to_string())
            .spawn(move || {
                while ctrl_rx_shared.running.load(Ordering::Acquire) {
                    match DeviceMessage::read_from(&mut ctrl_reader) {
                        Ok(DeviceMessage::Pong { timestamp_us, .. }) => {
                            let now = ctrl_rx_shared.now_us();
                            let rtt = now.saturating_sub(timestamp_us);
                            ctrl_rx_shared.last_rtt_us.store(rtt, Ordering::Release);
                            ctrl_rx_shared.has_rtt.store(true, Ordering::Release);
                        }
                        Ok(msg) => {
                            if let Ok(mut q) = ctrl_rx_shared.inbound_device_msgs.lock() {
                                q.push(msg);
                            }
                        }
                        Err(_) => {
                            ctrl_rx_shared.running.store(false, Ordering::Release);
                            break;
                        }
                    }
                }
            })?;
        workers.push(ctrl_rx_handle);

        // 4. Host-to-device control writer thread (sole owner of outbound control writes).
        let (control_tx, control_rx): (SyncSender<ControlMessage>, Receiver<ControlMessage>) =
            mpsc::sync_channel(CONTROL_QUEUE_CAPACITY);
        let ctrl_tx_shared = Arc::clone(&shared);
        let mut ctrl_writer = control_tx_stream;
        let ctrl_tx_handle = thread::Builder::new()
            .name("parycr-ctrl-tx".to_string())
            .spawn(move || {
                while let Ok(msg) = control_rx.recv() {
                    if msg.write_to(&mut ctrl_writer).is_err() {
                        ctrl_tx_shared.running.store(false, Ordering::Release);
                        break;
                    }
                }
            })?;
        workers.push(ctrl_tx_handle);

        let viewport = ViewportGeometry {
            win_x: 0.0,
            win_y: 0.0,
            win_w: config.window_width as f32,
            win_h: config.window_height as f32,
            device_w: handshake.width.min(u16::MAX as u32) as u16,
            device_h: handshake.height.min(u16::MAX as u32) as u16,
            rotation: 0,
        };
        let clip_cfg = ClipboardSyncConfig {
            autosync: config.clipboard_autosync,
            max_text_len: parycr_protocol::MAX_CLIPBOARD_TEXT_LEN,
        };
        let control_router = match clipboard_override {
            Some(backend) => ControlRouter::new(viewport, backend, clip_cfg),
            None => ControlRouter::with_host_clipboard(viewport, clip_cfg),
        };

        let bitrate_ctrl = BitrateController::new(
            config.dynamic_bitrate,
            config.bitrate_bps,
            config.effective_min_bitrate_bps(),
            config.bitrate_bps,
        );
        let av_sync = AvSyncMonitor::new(config.low_latency, config.effective_audio_buffer_ms());

        let now = Instant::now();
        Ok(Self {
            device_width: handshake.width,
            device_height: handshake.height,
            config,
            handshake,
            video_backend,
            audio_backend,
            renderer,
            render_pool: FramePool::new(4),
            frame_consumer,
            frame_return_tx,
            control_router,
            control_tx,
            bitrate_ctrl,
            av_sync,
            shared,
            video_sock,
            audio_sock,
            control_sock,
            workers,
            server_process: None,
            tunnel: None,
            last_clip_poll: now,
            last_adaptive_tick: now,
            last_ping: now,
            rotation: 0,
            shut_down: false,
        })
    }

    pub fn handshake(&self) -> &SessionHandshake {
        &self.handshake
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::Acquire)
    }

    pub fn renderer(&self) -> &Renderer {
        &self.renderer
    }

    /// Returns `true` when attached to an interactive native desktop window.
    pub fn has_window(&self) -> bool {
        self.renderer.has_window()
    }

    /// Drains native window lifecycle and input events. Returns `Ok(false)` when the user
    /// requested window close (`CloseRequested`) and session shutdown has been triggered.
    pub fn poll_window_events(&mut self) -> Result<bool, CoreError> {
        let events = self.renderer.poll_window_events();
        for ev in events {
            match ev {
                WindowEvent::CloseRequested => {
                    self.request_shutdown();
                    return Ok(false);
                }
                WindowEvent::Resized { width, height } => {
                    if width > 0 && height > 0 {
                        self.resize(width, height)?;
                        let _ = self.renderer.redraw_window();
                    }
                }
                WindowEvent::RedrawRequested => {
                    let _ = self.renderer.redraw_window();
                }
                other => {
                    if let Some(inp) = translate_window_event(other) {
                        let _ = self.send_input(inp);
                    }
                }
            }
        }
        Ok(true)
    }

    /// Processes pending window/device messages, polls clipboard autosync, renders the newest
    /// ready frame (returning it to the decoder pool), and runs periodic AIMD/A-V/Ping ticks.
    pub fn step_render(&mut self) -> Result<bool, CoreError> {
        if !self.poll_window_events()? {
            return Ok(false);
        }
        self.drain_device_messages()?;

        let now = Instant::now();
        if self.config.clipboard_autosync
            && now.duration_since(self.last_clip_poll) >= CLIPBOARD_POLL_INTERVAL
        {
            self.last_clip_poll = now;
            self.poll_clipboard()?;
        }

        if now.duration_since(self.last_ping) >= PING_INTERVAL {
            self.last_ping = now;
            let _ = self.control_tx.try_send(ControlMessage::Ping {
                timestamp_us: self.shared.now_us(),
            });
        }

        if now.duration_since(self.last_adaptive_tick) >= ADAPTIVE_TICK_INTERVAL {
            self.last_adaptive_tick = now;
            self.tick_adaptive();
        }

        let Some((frame, seq)) = self
            .frame_consumer
            .take_latest_with_seq(&mut self.render_pool)
        else {
            return Ok(false);
        };
        let dropped = self.frame_consumer.dropped_frames();
        let res = self.renderer.render_frame_with_gen(&frame, seq, dropped);
        let _ = self.frame_return_tx.try_send(frame);
        Ok(res?)
    }

    /// Processes any queued device-to-host control messages (`DeviceClipboard`, `AckClipboard`,
    /// `VideoConfigChanged`).
    pub fn drain_device_messages(&mut self) -> Result<(), CoreError> {
        let msgs: Vec<DeviceMessage> = {
            let mut guard = self
                .shared
                .inbound_device_msgs
                .lock()
                .map_err(|_| CoreError::Disconnected("inbound control mutex poisoned"))?;
            std::mem::take(&mut *guard)
        };
        for msg in msgs {
            if let DeviceMessage::VideoConfigChanged {
                width,
                height,
                rotation,
                ..
            } = msg
            {
                self.device_width = width;
                self.device_height = height;
                self.rotation = rotation % 4;
                self.renderer.set_rotation(self.rotation);
                self.control_router.set_viewport(self.current_viewport());
            } else {
                let _ = self.control_router.handle_device_message(&msg)?;
            }
        }
        Ok(())
    }

    /// Immediately polls the host clipboard and queues a `SetClipboard` message if changed.
    pub fn poll_clipboard(&mut self) -> Result<(), CoreError> {
        if let Some(msg) = self.control_router.poll_clipboard()? {
            let _ = self.control_tx.try_send(msg);
        }
        Ok(())
    }

    /// Sends a single host input event (key, pointer, scroll, or paste shortcut) to the device.
    pub fn send_input(&mut self, event: HostInputEvent) -> Result<(), CoreError> {
        if let Some(msg) = self.control_router.handle_input(event)? {
            self.control_tx
                .try_send(msg)
                .map_err(|_| CoreError::Disconnected("control tx queue"))?;
        }
        Ok(())
    }

    /// Sends a `Ping` immediately using the session monotonic clock.
    pub fn send_ping(&self) -> Result<(), CoreError> {
        self.control_tx
            .try_send(ControlMessage::Ping {
                timestamp_us: self.shared.now_us(),
            })
            .map_err(|_| CoreError::Disconnected("control tx queue"))
    }

    /// Requests an immediate IDR keyframe from Android's `MediaCodec` encoder.
    pub fn request_key_frame(&self) -> Result<(), CoreError> {
        self.control_tx
            .try_send(ControlMessage::RequestKeyFrame)
            .map_err(|_| CoreError::Disconnected("control tx queue"))
    }

    /// Updates host window dimensions in both `Renderer` and `ControlRouter`.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), CoreError> {
        self.config.window_width = width;
        self.config.window_height = height;
        self.renderer.resize(width, height)?;
        self.control_router.set_viewport(self.current_viewport());
        Ok(())
    }

    /// Returns a snapshot of current session telemetry.
    pub fn stats(&self) -> SessionStats {
        let audio_stats = self.shared.audio_stats.lock().ok().and_then(|g| *g);
        SessionStats {
            device_name: self.handshake.device_name.clone(),
            width: self.device_width,
            height: self.device_height,
            video_backend: self.video_backend,
            graphics_backend: self.renderer.active_backend(),
            audio_backend: self.audio_backend,
            current_bitrate_bps: self.bitrate_ctrl.current_bps(),
            rtt_us: self.shared.rtt_us(),
            av_skew_ms: self.av_sync.skew_ms(),
            video_packets: self.shared.video_packets.load(Ordering::Relaxed),
            audio_packets: self.shared.audio_packets.load(Ordering::Relaxed),
            render_stats: self.renderer.stats(),
            audio_stats,
            clipboard_stats: self.control_router.clipboard_stats(),
        }
    }

    /// Signals all worker threads and sockets to stop cleanly.
    pub fn request_shutdown(&self) {
        self.shared.running.store(false, Ordering::Release);
        let _ = self.video_sock.shutdown(Shutdown::Both);
        if let Some(a) = &self.audio_sock {
            let _ = a.shutdown(Shutdown::Both);
        }
        let _ = self.control_sock.shutdown(Shutdown::Both);
    }

    /// Stops all worker threads, tears down ADB guards, and returns final telemetry.
    pub fn shutdown(mut self) -> SessionStats {
        self.stop_inner();
        self.stats()
    }

    fn tick_adaptive(&mut self) {
        let rstats = self.renderer.stats();
        if let Some(msg) = self.bitrate_ctrl.evaluate(
            rstats.presented_frames,
            rstats.dropped_frames,
            self.shared.rtt_us(),
        ) {
            let _ = self.control_tx.try_send(msg);
        }
        let v_pts = self.shared.last_video_pts_us.load(Ordering::Acquire);
        let v_rx = self.shared.last_video_rx_us.load(Ordering::Acquire);
        if v_rx > 0 {
            self.av_sync.record_video(v_pts, v_rx);
        }
        let a_pts = self.shared.last_audio_pts_us.load(Ordering::Acquire);
        let a_rx = self.shared.last_audio_rx_us.load(Ordering::Acquire);
        if a_rx > 0 {
            self.av_sync.record_audio(a_pts, a_rx);
        }
        let _ = self.av_sync.evaluate();
    }

    fn current_viewport(&self) -> ViewportGeometry {
        ViewportGeometry {
            win_x: 0.0,
            win_y: 0.0,
            win_w: self.config.window_width as f32,
            win_h: self.config.window_height as f32,
            device_w: self.device_width.min(u16::MAX as u32) as u16,
            device_h: self.device_height.min(u16::MAX as u32) as u16,
            rotation: self.rotation,
        }
    }

    fn stop_inner(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.request_shutdown();
        // Drop outbound control sender channel so `parycr-ctrl-tx` exits its `recv()`.
        let (dummy_tx, _) = mpsc::sync_channel(1);
        let old_tx = std::mem::replace(&mut self.control_tx, dummy_tx);
        drop(old_tx);

        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
        if let Some(mut proc) = self.server_process.take() {
            proc.stop();
        }
        if let Some(mut tunnel) = self.tunnel.take() {
            tunnel.close();
        }
    }
}

impl Drop for MirrorSession {
    fn drop(&mut self) {
        self.stop_inner();
    }
}
