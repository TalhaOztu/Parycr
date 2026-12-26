# `parycr` System Architecture & Crate Design

> Traceable directly to verified `scrcpy 5.2` bottlenecks in [`docs/ANALYSIS.md`](ANALYSIS.md). Targets native execution on **Linux (X11 & Wayland)**, **Windows**, **macOS**, and **FreeBSD** with minimal RAM/CPU footprint, superior GPU scaling, low-latency Opus audio, and echo-free bidirectional clipboard sync.

---

## 1. Goals & Architectural Principles

1. **Deterministic Low-Latency Concurrency (No Heavy Async Runtime):**
   - Use dedicated OS threads for video receive/decode, audio receive/decode, control I/O, and rendering (`winit` event loop on the main thread), connected via wait-free SPSC ring buffers (`rtrb`).
   - Use `std::net` + `socket2` instead of `tokio`, eliminating executor overhead, heap task frames, and binary bloat. Use only tiny `pollster` to block on `wgpu` adapter/device creation during startup.
2. **Zero-Waste Memory & Buffer Ownership:**
   - Pre-allocated reusable packet buffers and a `FramePool` in `parycr-decoder` eliminate per-frame allocations (`demuxer.c:154`, `packet_merger.c:26-44`, `interop_vaapi.c:197-204`).
   - Persistent `wgpu` planar textures eliminate per-frame texture creation (`interop_videotoolbox.c:64,102-111`) and `SDL_FlushRenderer` stalls.
3. **Strict OS Isolation:**
   - All platform-specific code is confined to dedicated `platform/<os>.rs` submodules behind `#[cfg(target_os = "...")]`; core pipeline logic contains zero OS `cfg` branches.
4. **Small, Fast Release Binary:**
   - Workspace `[profile.release]`: `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`, `panic = "abort"`.
   - Zero dependency on SDL3, `libavformat`, `libavdevice`, or `libswresample` (optional `libavcodec`-only feature solely for software HEVC fallback).

---

## 2. Workspace & `android-server/` Layout

```text
parycr/
├── Cargo.toml                     # Root workspace manifest + [profile.release]
├── Cargo.lock                     # Tracked lockfile for reproducible builds
├── docs/
│   ├── ANALYSIS.md                # Phase 1 scrcpy 5.2 analysis
│   └── ARCHITECTURE.md            # This document
├── crates/
│   ├── parycr-protocol/           # Wire protocol v1 (std-only, zero external deps)
│   ├── parycr-adb/                # ADB discovery, forward/reverse tunnel, DEX push, socket tuning
│   ├── parycr-decoder/            # VideoDecoder trait, FramePool, HW backends + SW fallback
│   ├── parycr-render/             # winit + wgpu, YUV->RGB + Lanczos3/Bicubic/CAS shaders, pacing
│   ├── parycr-audio/              # Opus decode, adaptive jitter buffer, drift resampler, audio output
│   ├── parycr-control/            # Input mapping + bidirectional clipboard (echo-suppressed)
│   ├── parycr-core/               # Session orchestration, thread wiring, AIMD bitrate, A/V monitor
│   └── parycr-cli/                # Binary entry point, CLI flags, tracing setup, signal handling
└── android-server/                # Lean Java/DEX agent launched via app_process (API 30–36)
    ├── build.gradle
    └── src/main/java/com/parycr/server/
        ├── Server.java            # Entry point, options parsing, socket lifecycle, cleanup
        ├── DisplayCapture.java    # VirtualDisplay / SurfaceControl fallback (no unneeded GL pass)
        ├── VideoEncoder.java      # MediaCodec H.264/HEVC/AV1 low-latency + dynamic bitrate/IDR
        ├── AudioStreamer.java     # REMOTE_SUBMIX / AudioPolicy loopback -> 10–20 ms Opus
        ├── ControlHandler.java    # Binary command reader, InputManager injection, Pong/ACK
        └── ClipboardWatcher.java  # Primary-clip listener + sequence/hash deduplication
```

### 2.1 Crate Responsibilities

#### `crates/parycr-protocol` (Zero External Dependencies — `std` only)
- **Handshake Header (Session Init, Video Socket):**
  - `magic: u32 = 0x5052_4352` (`"PRCR"`), `version: u16 = 1`, `flags: u16` (audio enabled, control enabled, color range/matrix present).
  - Video stream descriptor: `video_codec: u8` (`H264 = 1`, `H265 = 2`, `AV1 = 3`), `color_matrix: u8` (`Bt709 = 1`, `Bt601 = 2`), `color_range: u8` (`Limited = 0`, `Full = 1`), `reserved: u8`, `width: u32`, `height: u32`, `max_fps: u16`, `reserved2: u16`.
  - Audio stream descriptor: `audio_codec: u8` (`None = 0`, `Opus = 1`), `channels: u8`, `frame_ms: u8`, `reserved: u8`, `sample_rate: u32`.
  - Device name: `name_len: u16` + UTF-8 bytes (max 128 B).
- **16-Byte Aligned Media Packet Header (Big-Endian, Video & Audio Sockets):**
  - `pts_us: u64` (Android `CLOCK_MONOTONIC` microseconds, enabling unified A/V timeline)
  - `flags: u16` (`CONFIG = 1<<0`, `KEY_FRAME = 1<<1`, `SESSION_CHANGE = 1<<2`, `DISCONTINUITY = 1<<3`, `EOS = 1<<4`)
  - `meta: u16` (video: colorimetry nibble + rotation enum; audio: frame duration ms)
  - `payload_len: u32` (bounded by explicit sanity cap: 16 MiB video / 64 KiB audio)
- **Control Messages (Host → Device, `u8` tag + big-endian payload):**
  - `InjectKeycode { action, keycode, repeat, metastate }`
  - `InjectText { text }` (UTF-8, max 4 KiB)
  - `InjectTouch { action, pointer_id, x, y, screen_w, screen_h, pressure_q16, buttons }`
  - `InjectScroll { x, y, screen_w, screen_h, hscroll_q16, vscroll_q16, buttons }`
  - `SetClipboard { sequence: u64, content_hash: u64, paste: bool, text }` (UTF-8, max 256 KiB)
  - `RequestKeyFrame` (instant IDR recovery on corruption or resize)
  - `SetBitrate { bps: u32 }` (runtime `PARAMETER_KEY_VIDEO_BITRATE` adjustment)
  - `SetDisplayPower { on: bool }`
  - `BackOrScreenOn { action }`
  - `Ping { timestamp_us: u64 }` (RTT / clock-offset probe)
- **Device Messages (Device → Host, `u8` tag + big-endian payload):**
  - `DeviceClipboard { sequence: u64, content_hash: u64, text }`
  - `AckClipboard { sequence: u64 }`
  - `VideoConfigChanged { width: u32, height: u32, rotation: u8, color_matrix: u8, color_range: u8 }`
  - `Pong { timestamp_us: u64, server_time_us: u64 }`
- **Content Hashing:** Built-in deterministic 64-bit FNV-1a (`hash_clipboard(bytes: &[u8]) -> u64`) shared conceptually with `ClipboardWatcher.java` so both sides compute identical hashes with zero extra crates.

#### `crates/parycr-adb`
- Discovers connected devices via `adb devices -l` (supports `--serial`).
- Pushes `parycr-server.dex` to `/data/local/tmp/parycr-server.dex` (with atomic overwrite check).
- Establishes ADB tunnel: prefers `adb reverse` (eliminates listen-race retries), falls back to `adb forward` on older/restricted setups.
- Launches `app_process / com.parycr.server.Server` with explicit key/value options and performs deterministic teardown (stops process, removes tunnel & temp DEX on drop/Ctrl-C).
- Configures TCP sockets via `socket2` (replacing `util/net.c:212-216,276`):
  - `TCP_NODELAY = true` on all 3 channels.
  - `SO_RCVBUF`: **2 MiB** (video), **256 KiB** (audio), **64 KiB** (control).
  - `SO_SNDBUF`: **64 KiB** (control).
  - Bounded read/write timeouts (`SO_RCVTIMEO` / `SO_SNDTIMEO`) so shutdown never hangs in blocking `MSG_WAITALL`.

#### `crates/parycr-decoder`
- Exposes `trait VideoDecoder: Send` accepting reusable bitstream slices and yielding `DecodedFrame` backed by a pre-allocated **`FramePool`** (default 6 buffers, ref-counted/returned immediately after GPU upload).
- Unified pixel representation:
  - `PixelFormat::Nv12 { y_stride, uv_stride }` (native output of HW decoders)
  - `PixelFormat::Yuv420p { y_stride, u_stride, v_stride }` (native output of `openh264`/`rav1d`)
  - Explicit `ColorInfo { matrix: ColorMatrix, range: ColorRange }` propagated directly to shaders.
- **Hardware-First Probe & Automatic Software Fallback Chain:**
  - *HW backends (selected by `--hw-decoder auto|<name>|none`, isolated under `src/hw/<os>.rs`):*
    1. **Vulkan Video** (`vulkan-video` feature via `ash` `VK_KHR_video_decode_{h264,h265,av1}`): Linux, Windows, FreeBSD.
    2. **VA-API** (`vaapi` feature, runtime `libloading` of `libva`/`libva-drm` — zero hard link failure if absent): Linux, FreeBSD.
    3. **NVDEC** (`nvdec` feature, runtime `libloading` of `libnvcuvid`): Linux, Windows.
    4. **D3D11VA** (`d3d11va` feature via `windows`): Windows.
    5. **VideoToolbox** (`videotoolbox` feature via `VideoToolbox.framework` FFI): macOS.
  - *SW fallback backends (invoked automatically when HW init or first-frame decode fails):*
    - **H.264:** `openh264` (pure-Cargo build, low-delay mode).
    - **AV1:** `rav1d` (safe, SIMD-accelerated dav1d Rust port).
    - **H.265/HEVC:** HW-first; optional `sw-ffmpeg` feature linking **`libavcodec`-only** (no `libavformat`/`libavdevice`/`libswresample`) or `libde265` FFI if enabled.

#### `crates/parycr-render`
- Windowing via `winit` (X11 + Wayland on Linux & FreeBSD, Win32 on Windows, AppKit on macOS) + rendering via `wgpu`:
  - Preferred backends: **Vulkan** (Linux/Windows/FreeBSD), **Metal** (macOS), **DX12** (Windows); **GL** fallback only when primary adapter probe fails (avoids GL context crashes noted on certain drivers).
- **Persistent Planar GPU Textures (Zero Per-Frame Texture Creation):**
  - NV12: `R8Unorm` (`W×H`) + `Rg8Unorm` (`W/2×H/2`).
  - YUV420p: 3× `R8Unorm` (`W×H`, `W/2×H/2`, `W/2×H/2`).
  - Recreated *only* on resolution/format change (`VideoConfigChanged`).
- **Custom WGSL Shader Pipeline (Direct GPU YUV→RGB + High-Quality Scaling):**
  - **Pass 1 (YUV→RGB + Scaler):**
    - Color conversion directly in fragment shader using uniform BT.709/BT.601 matrices and Limited/Full range expansion (`16..235` / `16..240` → `0..1`).
    - Selectable `--scaler`:
      - `bilinear`: single hardware-filtered sample (ultra-low GPU cost fallback).
      - `bicubic`: 4×4 Catmull-Rom spline with edge clamping.
      - `lanczos3` *(default)*: 6×6 windowed sinc (`a = 3`) with anti-ringing local min/max clamp for razor-sharp UI text and zero halo artifacts.
  - **Pass 2 (Optional `--cas <0.0..1.0>`):**
    - AMD FidelityFX Contrast Adaptive Sharpening (single-pass RGGB/RGB local contrast kernel) skipped with zero cost when strength is `0.0`.
- **HiDPI & Presentation Pacing:**
  - Maps physical viewport rectangle preserving aspect ratio (no `x,y`-only snapping blur).
  - Supports `PresentMode::Mailbox` (default: low-latency tear-free pacing), `PresentMode::Fifo` (strict VSync), and `PresentMode::Immediate` (`--low-latency` on supported drivers).
  - Skips redundant texture uploads when no new frame arrived since the last redraw.

#### `crates/parycr-audio`
- **Opus Decode:** Pure-Rust RFC 6716 decoder (`rusty-opus`: zero dependencies, allocation-free after warm-up, SIMD SSE2/AVX2/NEON with scalar fallback). Optional `system-libopus` feature for environments preferring OS `libopus`.
- **Adaptive Jitter Buffer + SPSC Ring (`rtrb`):**
  - Dedicated audio thread parses 10–20 ms Opus packets, tracks arrival jitter via RFC 3550 EWMA, and writes interleaved `f32` PCM into a wait-free `rtrb` ring buffer (capacity 250 ms; target fill default **20 ms**, configurable via `--audio-buffer`).
  - Re-targets dynamically between `[max(10 ms, user_min), 60 ms]` only when sustained packet jitter or underruns occur.
- **Continuous Micro-Drift Compensation:**
  - 4-point cubic-Hermite fractional resampler driven by a lightweight PI controller evaluated **every packet (50–100 Hz)** instead of `scrcpy`'s 1 Hz cadence (`audio_regulator.c:322`).
  - Clamped to **±1.5%** rate ratio (`[0.985, 1.015]`) with a 2 ms deadband, preventing audible pitch warble while smoothly converging buffer fill.
- **Underrun & Overrun Protection:**
  - Missing packet → Opus PLC (packet-loss concealment).
  - Ring empty in output callback → 2 ms raised-cosine fade-out to silence + fade-in on recovery (zero clicks/pops).
  - Ring overrun (`> target + 25 ms`) → trim oldest frames with 2 ms crossfade.
- **OS-Isolated Output Backends (`src/output/<os>.rs`):**
  - Linux: `cpal` (`pipewire` > `pulseaudio` > `alsa`, explicit fixed low-latency buffer `480` frames / 10 ms at 48 kHz; avoids `BufferSize::Default` pitfalls).
  - Windows: `cpal` (`wasapi` shared low-latency mode).
  - macOS: `cpal` (`coreaudio`, explicit low-latency buffer).
  - FreeBSD: native `#[cfg(target_os = "freebsd")]` **OSSv4 (`/dev/dsp`)** writer using `libc::ioctl` (`SNDCTL_DSP_SETFMT`, `SNDCTL_DSP_CHANNELS`, `SNDCTL_DSP_SPEED`, `SNDCTL_DSP_POLICY` low-latency) because `cpal` does not ship a merged OSS host; optional `pulseaudio` / `sndio` feature gates.

#### `crates/parycr-control`
- Maps `winit` keyboard/mouse/scroll events to Android `AKEYCODE_*`, metastate, and normalized touch coordinates (accounting for letterboxed HiDPI viewport bounds).
- **Bidirectional Clipboard (`arboard`, `default-features = false`):**
  - Linux & FreeBSD: X11 + `wayland-data-control` (with graceful fallback to X11/XWayland when compositor lacks `zwlr_data_control_manager_v1` / `ext_data_control_manager_v1`).
  - Windows: Win32 clipboard API.
  - macOS: AppKit `NSPasteboard`.
- **Echo-Loop Prevention & Instant Paste:**
  - Tracks `(last_host_hash, last_remote_hash, next_seq, pending_paste_seq)` plus origin tagging (`Local` vs `Remote`).
  - Suppresses outbound `SetClipboard` if `hash == last_remote_hash` or origin is `Remote`.
  - On `Ctrl+V` / `Cmd+V`: reads host clipboard immediately; if hash differs from `last_remote_hash`, sends `SetClipboard { sequence, content_hash, paste: true, text }` **atomically** (single message, server applies clipboard and injects `KEYCODE_PASTE` directly without `aoa_hid.c`'s 500 ms drop timeout).
  - `--no-clipboard-autosync` disables background polling while retaining explicit paste-on-demand.

#### `crates/parycr-core` & `crates/parycr-cli`
- `parycr-core` wires sockets, worker threads, `rtrb` rings, `FramePool`, clean shutdown signal (`AtomicBool`), telemetry counters (FPS, dropped frames, decode ms, render ms, audio fill ms, RTT ms, bitrate), and the **AIMD dynamic bitrate controller** (reduces bitrate by 20% on sustained decode/socket backlog; probes +10% after 5 s clean interval, bounded within user min/max).
- `parycr-cli` exposes:
  - `--serial <id>`, `--max-size <px>`, `--max-fps <n>`, `--codec <h264|h265|av1>`
  - `--bitrate <bps>`, `--bitrate-mode <cbr|vbr|cq>`, `--i-frame-interval <s>` (default `2`)
  - `--scaler <bilinear|bicubic|lanczos3>` (default `lanczos3`), `--cas <0.0..1.0>` (default `0.0`)
  - `--low-latency` (enables minimal buffering, `Immediate`/`Mailbox`, disables A/V sync hold)
  - `--hw-decoder <auto|vulkan|vaapi|nvdec|d3d11va|videotoolbox|none>`
  - `--no-audio`, `--audio-bitrate <bps>` (default `128000`), `--audio-buffer <ms>` (default `20`)
  - `--no-clipboard-autosync`, `--adb-path <path>`, `--log-level <level>`

#### `android-server/` (Realistic Non-Root `app_process` DEX Agent)
- Android's `MediaCodec`, `DisplayManager`/`SurfaceControl`, `AudioRecord`, and `ClipboardManager` require the Android runtime (`app_process` / DEX) to run without root (mirroring `scrcpy 5.2`'s proven privilege boundary in `docs/ANALYSIS.md`).
- **Lean Improvements Over `scrcpy 5.2`:**
  - `DisplayCapture.java`: `DisplayManager.createVirtualDisplay()` with `SurfaceControl` fallback; bypasses `OpenGLRunner` unless rotation/crop strictly requires GL transformation.
  - `VideoEncoder.java`: Explicitly configures `KEY_BITRATE_MODE` (CBR/VBR/CQ), `KEY_OPERATING_RATE` (target FPS / `Short.MAX_VALUE`), `KEY_PRIORITY = 0`, `KEY_LATENCY = 1`, API 30+ `KEY_LOW_LATENCY = 1`, `KEY_I_FRAME_INTERVAL = 2` (down from 10 s), explicit color standard/range/transfer (`BT709`, `LIMITED`/`FULL`), bounded 10 ms `dequeueOutputBuffer` poll (fixes `scrcpy` indefinite `-1` block), and handles runtime `PARAMETER_KEY_VIDEO_BITRATE` + `PARAMETER_KEY_REQUEST_SYNC_FRAME`. Avoids silent resolution downsizing unless codec creation itself fails.
  - `AudioStreamer.java`: API 30+ `REMOTE_SUBMIX` with **`2 * minBufferSize`** ring (down from `8 * minBufferSize`), or API 33+ `AudioPolicy` loopback. Encodes **10–20 ms Opus** frames (default 20 ms, optional 10 ms in `--low-latency`) using a lean 2-stage synchronous/single-queue path instead of 3-thread `ArrayBlockingQueue(64)` hops. Retains `CLOCK_MONOTONIC` PTS regeneration workaround for `c2.android.opus.encoder` (`AudioEncoder.java:231`).
  - `ControlHandler.java` & `ClipboardWatcher.java`: Computes identical 64-bit FNV-1a hash on clip changes, suppresses listener callbacks matching `lastRemoteHash` (fixing the synchronous `isSettingClipboard` race), and executes `SetClipboard { paste: true }` atomically before emitting `AckClipboard`.

---

## 3. Crate Selection & Cross-Platform Compatibility Matrix

| Crate | Purpose | Key Features / Lean Policy | Linux (X11) | Linux (Wayland) | Windows | macOS | FreeBSD |
| --- | --- | --- | :---: | :---: | :---: | :---: | :---: |
| `parycr-protocol` (internal) | Framing, messages, FNV-1a | `std` only, **0 deps** | Yes | Yes | Yes | Yes | Yes |
| `socket2` `^0.6` | `TCP_NODELAY`, buf sizes, timeouts | Minimal default | Yes | Yes | Yes | Yes | Yes |
| `rtrb` `^0.3.5` (or `^0.4`) | Wait-free SPSC ring buffers | `std` only, 0 deps (avoids pre-0.3.5 advisory) | Yes | Yes | Yes | Yes | Yes |
| `winit` `^0.30` / `^0.31` | Native window & input events | `x11`, `wayland`, `rwh_06` | Tier 1 | Tier 1 | Tier 1 | Tier 1 | Tier 2 (X11/Wayland) |
| `wgpu` `^25`–`^31` | GPU textures, WGSL shaders, present | Vulkan / Metal / DX12 (GL optional) | Vulkan/GL | Vulkan/GL | DX12/Vulkan | Metal | Vulkan/GL |
| `pollster` `^0.4` | One-shot future poll for `wgpu` init | Zero runtime overhead | Yes | Yes | Yes | Yes | Yes |
| `bytemuck` `^1` | Safe uniform struct byte casting | `derive` only | Yes | Yes | Yes | Yes | Yes |
| `rusty-opus` `^1.2` | Pure-Rust Opus decode (RFC 6716) | **0 deps**, no C toolchain, alloc-free | Yes | Yes | Yes | Yes | Yes |
| `cpal` `^0.18` | Low-latency audio output | Linux: `pipewire`, `pulseaudio`, ALSA | Yes | Yes | WASAPI | CoreAudio | N/A (use OSSv4) |
| `libc` `^0.2` | FreeBSD OSSv4 `/dev/dsp` ioctls | `#[cfg(target_os = "freebsd")]` only | — | — | — | — | Native OSSv4 |
| `arboard` `^3.7` | Bidirectional UTF-8 clipboard | `default-features = false`, `wayland-data-control` | Yes | Yes* | Yes | Yes | Yes* |
| `openh264` `^0.8` | SW H.264 fallback decoder | Pure-Cargo build, low-delay | Yes | Yes | Yes | Yes | Yes |
| `rav1d` (optional) | SW AV1 fallback decoder | Feature-gated (`sw-av1`) | Yes | Yes | Yes | Yes | Yes |
| `libloading` (optional) | Runtime `dlopen` VA-API / NVDEC | Feature-gated HW backends | Yes | Yes | NVDEC | — | VA-API |
| `ash` (optional) | Vulkan Video decode | Feature-gated (`hw-vulkan-video`) | Yes | Yes | Yes | — | Yes |
| `windows` (optional) | D3D11VA decode | `#[cfg(target_os = "windows")]` only | — | — | Yes | — | — |
| `clap` `^4` | CLI flag parsing | `derive` (minimal features) | Yes | Yes | Yes | Yes | Yes |
| `tracing` / `tracing-subscriber` | Structured diagnostics | `fmt`, `env-filter` (no JSON) | Yes | Yes | Yes | Yes | Yes |
| `thiserror` `^2` | Typed crate error enums | Derive only | Yes | Yes | Yes | Yes | Yes |

\* Native Wayland clipboard requires compositor support for `zwlr_data_control_manager_v1` / `ext_data_control_manager_v1`; otherwise falls back cleanly to X11/XWayland without crashing.

### OS-Specific Module Isolation (`#[cfg(target_os = "...")]`)

| Concern | `linux` | `windows` | `macos` | `freebsd` |
| --- | --- | --- | --- | --- |
| Windowing | `winit` X11 + Wayland | `winit` Win32 | `winit` AppKit | `winit` X11 + Wayland |
| Graphics | `wgpu` Vulkan (opt GL) | `wgpu` DX12 / Vulkan | `wgpu` Metal | `wgpu` Vulkan (opt GL) |
| HW Video Decode | Vulkan Video, VA-API, NVDEC | D3D11VA, Vulkan Video, NVDEC | VideoToolbox | Vulkan Video, VA-API |
| Audio Output | `cpal` (PipeWire/Pulse/ALSA) | `cpal` (WASAPI) | `cpal` (CoreAudio) | Native OSSv4 `/dev/dsp` (opt Pulse/sndio) |
| Clipboard | `arboard` (X11 + Wayland data-control) | `arboard` (Win32) | `arboard` (AppKit) | `arboard` (X11 + Wayland data-control) |

---

## 4. Dataflows, Buffering, Frame Pacing & A/V Sync

### 4.1 Video, Audio & Control Pipeline

```mermaid
flowchart LR
    subgraph Android["Android Device (android-server DEX)"]
        VD["DisplayCapture (VirtualDisplay)"] --> VE["VideoEncoder (MediaCodec H264/HEVC/AV1)"]
        AR["AudioStreamer (REMOTE_SUBMIX / Policy)"] --> AE["Opus Encoder (10-20ms)"]
        CH["ControlHandler + ClipboardWatcher"]
    end

    subgraph Host["parycr Host (Rust)"]
        VR["Video Recv Thread (socket2 TCP_NODELAY)"] --> DEC["VideoDecoder (HW / SW + FramePool)"]
        DEC -->|"rtrb cap=3 (smart drop)"| REN["Main Thread: winit + wgpu (YUV->RGB + Lanczos3/CAS)"]
        AUD_R["Audio Recv + rusty-opus Thread"] -->|"rtrb cap=250ms (jitter + PI resample)"| AUD_OUT["Audio Callback (cpal / OSSv4)"]
        CTL_W["Control Writer Thread"]
        CTL_R["Device Msg Reader Thread"]
        CLIP["Clipboard Watcher (arboard + FNV-1a)"]
    end

    VE -->|"Video TCP (16B hdr)"| VR
    AE -->|"Audio TCP (16B hdr)"| AUD_R
    CTL_W -->|"Control TCP (16B hdr/tag)"| CH
    CH -->|"Device Msg TCP"| CTL_R
    CTL_R --> CLIP
    CLIP --> CTL_W
    REN -.->|"Stats / AIMD SetBitrate"| CTL_W
```

### 4.2 Smart Frame-Dropping & Frame Pacing Strategy
- **Producer (`VideoDecoder` → `rtrb` capacity 3):** Pushes decoded `FrameHandle` into the wait-free ring. If full, pops and recycles the *oldest* frame into `FramePool` before pushing the newest frame (never stalls the decoder thread or lets stale frames accumulate).
- **Consumer (`wgpu` Render Loop):**
  - On each redraw tick (driven by `PresentMode::Mailbox` or `Fifo` cadence), drains the ring keeping **only the newest ready frame**, immediately returning superseded frames to `FramePool`.
  - Records `last_pts_us` and `upload_gen`; skips GPU upload when no new frame exists.
  - Emits `RequestKeyFrame` if decoding reports unrecoverable corruption or after >1 s stall recovery.
- **AIMD Dynamic Bitrate Control:** Every 1 s, `parycr-core` inspects dropped-frame ratio and decode queue pressure:
  - Sustained backlog / drops > 5% → send `SetBitrate(current * 0.80)` (floor: 1 Mbps).
  - Clean interval (5 consecutive seconds, drops < 0.5%) → probe `SetBitrate(current * 1.10)` up to user `--bitrate` ceiling.

### 4.3 Audio Jitter Buffer, Drift Compensation & A/V Sync
- **Shared Timeline:** Both video and audio packets carry Android `CLOCK_MONOTONIC` `pts_us` in their 16-byte header.
- **Adaptive Jitter Buffer:** Default target = **20 ms** (vs `scrcpy 5.2`'s 50–120 ms). Tracks RFC 3550 inter-arrival jitter `J += (|D| - J) / 16` per packet, raising target softly up to 60 ms during Wi-Fi/USB spikes and relaxing back to user target once stable.
- **PI Micro-Drift Resampler:** Evaluated every decoded packet (50–100 Hz) with 4-point cubic-Hermite interpolation in `f32`. Error `e = fill_ms - target_ms` (2 ms deadband) adjusts playback ratio within `[0.985, 1.015]` (±1.5%), eliminating clock-drift underruns/overruns without audible pitch shifts.
- **A/V Sync Policy:**
  - *Default mode:* Video always renders the latest frame with zero artificial sleep (preserving responsiveness). The A/V monitor compares estimated `video_latency_ms` vs `audio_latency_ms` and gently biases the audio target inside `[15 ms, 45 ms]` (max ±5 ms step per second) so lip-sync stays tight without adding video lag.
  - *`--low-latency` mode:* Disables A/V bias, clamps audio target to 10–15 ms, requests 10 ms Opus frames, and selects `PresentMode::Immediate` (fallback `Mailbox`).

### 4.4 Bidirectional Clipboard Echo-Prevention State Machine
1. Both host (`parycr-control`) and Android (`ClipboardWatcher`) maintain `last_remote_hash: u64` and `last_local_hash: u64`.
2. **Remote Update Received (`SetClipboard` / `DeviceClipboard`):**
   - If `content_hash == last_local_hash` → ignore (echo suppressed).
   - Otherwise set `last_remote_hash = content_hash`, write OS clipboard with `Origin::Remote`, and (if `paste == true` on Android) inject `KEYCODE_PASTE` immediately before sending `AckClipboard { sequence }`.
3. **Local Clipboard Change Detected:**
   - Compute `h = fnv1a_64(utf8_bytes)`.
   - If `h == last_remote_hash || h == last_local_hash` → ignore (prevents infinite bounce even when OS callbacks fire asynchronously, fixing `Controller.java:687-726`).
   - Otherwise update `last_local_hash = h` and send message with monotonically incremented `sequence`.

---

## 5. Build Profiles, Binary-Size Budget & Phase 3 Readiness

### 5.1 Workspace Feature Flags & Release Target
- Default features enable a lean, self-contained build: `parycr-protocol` (0 deps), `wgpu` (Vulkan/Metal/DX12), `rusty-opus` (pure Rust), `openh264` (SW H.264), `cpal` (PipeWire/Pulse/ALSA on Linux; WASAPI/CoreAudio elsewhere) / OSSv4 on FreeBSD, `arboard` (`wayland-data-control`).
- Opt-in heavy features remain off by default: `hw-vulkan-video`, `hw-vaapi`, `hw-nvdec`, `hw-d3d11va`, `hw-videotoolbox`, `sw-av1`, `sw-ffmpeg` (`libavcodec`-only), `system-libopus`, `freebsd-pulseaudio`, `freebsd-sndio`.
- **Target Binary Size:** **~8–15 MiB** stripped release binary (`lto = "fat"`, `codegen-units = 1`, `panic = "abort"`), avoiding SDL3 + full FFmpeg linkage (`libavformat` + `libavdevice` + `libswresample`).

### 5.2 Phase 3 Cloud Sandbox Prerequisites (Verified)
- **Available now:** `rustc 1.100.0`, `cargo 1.100.0`, `clippy 0.1.100`, `clang`, `gcc`, `cmake`, `pkg-config`, `javac`/`java`, `gradle 8.8`, `/opt/android-sdk` (`android-34/35/36`, `build-tools 33.0.2/34.0.0/35.0.0`, `adb`), `x11`/`xcb`/`xkbcomp` headers.
- **Required before compiling external crates in Phase 3:**
  - Network access to `index.crates.io` (currently unresolvable in this sandbox; `/opt/cargo/registry` is empty). `parycr-protocol` has zero external dependencies and compiles offline immediately.
  - Linux C dev packages when enabling `cpal` ALSA/PipeWire/PulseAudio builds (`libasound2-dev`, optionally `libpipewire-0.3-dev`, `libpulse-dev`).
