# parycr

A high-performance, cross-platform Android screen mirroring application written in **Rust** with a lean non-root Android DEX server (`android-server/`). Designed directly from a source-level bottleneck analysis of `scrcpy 5.2` (see [`docs/ANALYSIS.md`](docs/ANALYSIS.md) and [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)).

## Key Improvements Over `scrcpy 5.2`

- **Higher Perceived Bitrate & Lower Encoder Latency:** Explicitly configures Android `MediaCodec` with `KEY_BITRATE_MODE` (`cbr`/`vbr`/`cq`), `KEY_OPERATING_RATE`, `KEY_PRIORITY = 0`, `KEY_LATENCY = 1`, API 30+ `KEY_LOW_LATENCY`, shorter `KEY_I_FRAME_INTERVAL` (default `2s` vs `10s`), H.264 / H.265 / AV1 selection, bounded output polling, and an AIMD dynamic bitrate controller (`--no-dynamic-bitrate` to disable).
- **Deterministic High FPS & Frame Pacing:** `TCP_NODELAY` + tuned `SO_RCVBUF`/`SO_SNDBUF` + bounded I/O timeouts; reusable packet headers and `FramePool` buffer reuse; wait-free SPSC `VideoFrameQueue` (capacity 3) with oldest-frame dropping so stale frames never pile up; `Mailbox`/`Fifo`/`Immediate` pacing with static-frame upload skipping.
- **Interactive GPU Window, Color Conversion & Superior Scaling:** OS-isolated native window backends (`NativeWindow`: X11+EGL on Linux/FreeBSD, Win32+WGL on Windows, AppKit+NSOpenGL on macOS) driving an OpenGL 3.3 Core / ES 3.0 shader pipeline (`GlShaderPipeline`) plus WGSL shaders. Converts `NV12`/`YUV420p` (BT.709/BT.601, Limited/Full range) directly to RGB on GPU with selectable **Bilinear**, **Bicubic** (4x4 Catmull-Rom), or **Lanczos3** (6x6 windowed sinc with anti-ringing clamp) plus two-pass FBO **AMD FidelityFX CAS** sharpening (`--cas 0.0..=1.0`). Use `--headless` to run without opening a window.
- **Full Software Codec Coverage (incl. H.265):** Hardware-first probes (`Vulkan Video`/`VA-API`/`NVDEC`/`D3D11VA`/`VideoToolbox` + FFmpeg bridge) with automatic runtime-loaded software fallbacks for **H.264** (`libopenh264`), **H.265/HEVC** (`libde265`, `ActiveBackend::LibDe265`), and **AV1** (`libdav1d`), plus raw `PRFW` fallback.
- **Low-Latency Opus Audio (10-20 ms):** Dedicated audio TCP channel independent of video; `AudioRecord` / `REMOTE_SUBMIX` capture with lean buffering; RFC 6716 Opus decoding with PLC; 20 ms default adaptive jitter buffer (RFC 3550 EWMA) with continuous 50-100 Hz PI Catmull-Rom drift resampling (±1.5%), 2 ms raised-cosine underrun fade, and overrun crossfade trimming.
- **Bidirectional UTF-8 Clipboard Sync:** Echo-free 64-bit FNV-1a content hashing shared identically between Rust (`parycr-protocol`) and Java (`android-server`), eliminating the `isSettingClipboard` bounce race; instant atomic `Ctrl+V` / `Cmd+V` host-to-device paste even when `--no-clipboard-autosync` is enabled.
- **Zero External `crates.io` Dependencies:** Every workspace crate builds 100% offline with Rust `std` only. Optional native media, audio, windowing, and graphics libraries are loaded dynamically at runtime (`dlopen`/`LoadLibraryA`) so the compiled binary stays tiny and never hard-links FFmpeg, SDL, Opus, Vulkan, X11, EGL, or `libde265`.

## Workspace Layout

| Component | Path | Responsibility |
| --- | --- | --- |
| `parycr-protocol` | [`crates/parycr-protocol`](crates/parycr-protocol) | `PRCR` v1 session handshake, 16-byte BE media framing, 10 control & 4 device messages, FNV-1a 64-bit hash |
| `parycr-adb` | [`crates/parycr-adb`](crates/parycr-adb) | `adb devices -l` discovery, reverse-first auto-tunnel RAII, DEX push/launch guard, tuned TCP sockets |
| `parycr-decoder` | [`crates/parycr-decoder`](crates/parycr-decoder) | `FramePool`, Annex-B/OBU parser, `ParameterSetCache`, HW probes (`Vulkan Video`/`VA-API`/`NVDEC`/`D3D11VA`/`VideoToolbox` + FFmpeg bridge), SW `libopenh264`/`libde265`/`libdav1d` + raw `PRFW` fallback |
| `parycr-audio` | [`crates/parycr-audio`](crates/parycr-audio) | Cache-padded wait-free SPSC ring, RFC 6716 TOC + runtime `libopus` (with PLC), adaptive jitter buffer, PI Catmull-Rom resampler, OS output backends (Linux/FreeBSD/Windows/macOS) |
| `parycr-render` | [`crates/parycr-render`](crates/parycr-render) | WGSL & GLSL YUV->RGB + Bilinear/Bicubic/Lanczos3/CAS shaders, `GlShaderPipeline` (OpenGL 3.3 Core / ES 3.0 + CAS FBO), OS-isolated `NativeWindow` (X11+EGL, Win32+WGL, AppKit+NSOpenGL), `VideoFrameQueue`, `FramePacer`, CPU reference oracle |
| `parycr-control` | [`crates/parycr-control`](crates/parycr-control) | Android `AKEYCODE_*`/`AMETA_*`, HiDPI 4-rotation `InputMapper`, OS-isolated clipboard (`wl-clipboard`, `xclip`/`xsel`, Win32, `pbcopy`/`pbpaste`, memory), FNV-1a `ClipboardSync` |
| `parycr-core` | [`crates/parycr-core`](crates/parycr-core) | `SessionConfig` (incl. `headless`), AIMD `BitrateController`, `AvSyncMonitor`, `SystemDiagnostics`, `translate_window_event`, 4-thread `MirrorSession` with live window/input event loop |
| `parycr-cli` | [`crates/parycr-cli`](crates/parycr-cli) | `parycr` binary entry point, CLI flag parser (incl. `--headless`), `--probe`, `--list-devices`, OS-isolated shutdown signals |
| `android-server` | [`android-server`](android-server) | Non-root Java/DEX agent (`app_process`, API 30-36): `DisplayCapture`, `VideoEncoder`, `AudioStreamer`, `ClipboardWatcher`, `ControlHandler`, `Server` |

## Release Optimization & Measured Footprint

Configured in [`Cargo.toml`](Cargo.toml) (`[profile.release]`):

```toml
[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
strip = true
panic = "abort"
```

Measured on **linux-x86_64** (Rust 1.100.0, Android SDK API 35 / build-tools 35.0.0):

- **Stripped `target/release/parycr` binary:** `762,952` bytes (**746 KiB**), stripped ELF 64-bit LSB pie executable
- **Dynamic linkage (`ldd target/release/parycr`):** `linux-vdso.so.1`, `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `/lib64/ld-linux-x86-64.so.2` (zero hard-linked FFmpeg/SDL/Opus/Vulkan/X11/EGL/`libde265` libraries)
- **Android server (`android-server/build/parycr-server.dex`):** `30,144` bytes (**29.4 KiB**)

## Quick Start & CLI Reference

```bash
# Build host binary and Android DEX server
cargo build --release --offline --workspace
./android-server/build-dex.sh

# Probe host graphics, HW decoders, audio backends, clipboard, and ADB
./target/release/parycr --probe

# List attached ADB devices
./target/release/parycr --list-devices

# High-quality 12 Mbps 60 FPS mirroring with Lanczos3 + subtle CAS sharpening
./target/release/parycr --bitrate 12M --max-fps 60 --codec h264 --scaler lanczos3 --cas 0.25

# H.265/HEVC mirroring (HW-first with runtime libde265 software fallback)
./target/release/parycr --codec h265 --bitrate 10M --scaler lanczos3

# Ultra-low-latency mode (10 ms Opus, minimal buffering, immediate presentation)
./target/release/parycr --low-latency --audio-buffer 10 --audio-bitrate 128K

# Headless mode without opening a desktop window (also disables background clipboard polling)
./target/release/parycr --headless --no-audio --no-clipboard-autosync
```

All flags implemented in [`crates/parycr-cli/src/args.rs`](crates/parycr-cli/src/args.rs) (supports `--flag value` and `--flag=value`):

| Flag | Default | Description |
| --- | --- | --- |
| `-s, --serial <ID>` | auto | Target specific ADB device serial |
| `-m, --max-size <PX>` | `0` (native) | Limit max video dimension |
| `-b, --bitrate <RATE>` | `12M` | Video bitrate (`K`/`M`/`G` suffixes supported) |
| `--bitrate-mode <MODE>` | `cbr` | `cbr \| vbr \| cq` |
| `--max-fps <FPS>` | `60` | Maximum encoder FPS |
| `--codec <CODEC>` | `h264` | `h264 \| h265 \| av1` |
| `--i-frame-interval <SEC>` | `2` | Keyframe interval in seconds |
| `--scaler <FILTER>` | `lanczos3` | `bilinear \| bicubic \| lanczos3` |
| `--cas <STRENGTH>` | `0.0` | Contrast Adaptive Sharpening (`0.0..=1.0`) |
| `--low-latency` | off | Minimal buffering, 10 ms Opus, immediate present |
| `--no-audio` | off | Disable Android audio forwarding |
| `--audio-bitrate <RATE>` | `128K` | Opus bitrate |
| `--audio-buffer <MS>` | `20` | Adaptive audio jitter buffer target (ms) |
| `--no-clipboard-autosync` | off | Disable background clipboard polling (`Ctrl+V` / `Cmd+V` still syncs) |
| `--no-dynamic-bitrate` | off | Disable AIMD automatic bitrate adaptation |
| `--hw-decoder <BACKEND>` | `auto` | `auto \| vulkan \| vaapi \| nvdec \| d3d11va \| videotoolbox \| none` |
| `--graphics-backend <API>` | `auto` | `auto \| vulkan \| metal \| dx12 \| opengl \| software` |
| `--audio-backend <API>` | `auto` | `auto \| pipewire \| pulseaudio \| alsa \| wasapi \| coreaudio \| oss \| sndio \| null` |
| `--adb-path <PATH>` | `adb` | Override `adb` executable path |
| `--server-path <PATH>` | auto | Override `parycr-server.dex` path (also via `PARYCR_SERVER_PATH`) |
| `--force-adb-forward` | off | Force `adb forward` instead of `adb reverse` |
| `--headless` | off | Run without opening a desktop window |
| `--probe` | — | Probe host graphics, HW decode, audio, clipboard, and ADB |
| `--list-devices` | — | List connected ADB devices and exit |
| `-h, --help` | — | Show help message |
| `-V, --version` | — | Show version information |

## Building & Runtime Dependencies by Platform

All platforms require **Rust 1.80+** (`rust-version = "1.80"`) and `adb` on `PATH` (or `--adb-path`). Build with:

```bash
cargo build --release --offline --workspace
```

### Linux (X11 & Wayland/XWayland)

- **Audio backends (runtime-loaded):** PipeWire (`libpipewire-0.3.so.0`), PulseAudio (`libpulse-simple.so.0`), ALSA (`libasound.so.2`), or `null`.
- **Video decode (runtime-loaded):** Vulkan Video (`libvulkan.so.1`), VA-API (`libva.so.2` + `libva-drm.so.2`), NVDEC (`libnvcuvid.so.1`), FFmpeg HW bridge (`libavcodec.so.61/60/59` + `libavutil.so.59/58/57`), OpenH264 (`libopenh264.so.7/6`), libde265 (`libde265.so.0` for software H.265/HEVC), dav1d (`libdav1d.so.7`).
- **Windowing, Graphics & Clipboard:** X11/XWayland interactive window (`libX11.so.6` + `libEGL.so.1` + `libGL.so.1` running OpenGL 3.3 Core / ES 3.0 shaders); Vulkan probe (`libvulkan.so.1`); `wl-clipboard` (`wl-paste`/`wl-copy`) on Wayland or `xclip`/`xsel` on X11.

### Windows

- **Build:** Install Rust (`x86_64-pc-windows-msvc` or `-gnu`) and Android Platform Tools (`adb.exe`).
- **Built-in OS APIs (runtime-loaded):** Win32 + WGL OpenGL 3.3 Core interactive window (`user32.dll`, `gdi32.dll`, `opengl32.dll`, `kernel32.dll`), `winmm.dll` audio output, Win32 `CF_UNICODETEXT` clipboard, `d3d11.dll` / `nvcuvid.dll` decode probes, `d3d12.dll` / `vulkan-1.dll` probes.
- **Optional DLLs on `PATH`:** `openh264.dll` (or `openh264-7.dll`), `de265.dll` (or `libde265.dll` for software H.265/HEVC), `dav1d.dll`, `opus.dll` (or `libopus-0.dll`).

### macOS

- **Build:** Install Xcode Command Line Tools, Rust, and Android Platform Tools (`brew install android-platform-tools`).
- **Built-in OS APIs:** AppKit + `NSOpenGLContext` (OpenGL 3.2 Core) interactive window (`libobjc.A.dylib`, `AppKit.framework`, `OpenGL.framework`), `VideoToolbox`, `Metal`, `AudioToolbox`, and `pbcopy`/`pbpaste` clipboard.
- **Optional Homebrew libraries:** `openh264` (`libopenh264.dylib`), `libde265` (`libde265.0.dylib` for software H.265/HEVC), `dav1d` (`libdav1d.7.dylib`), `opus`, and FFmpeg (`libavcodec.61/60.dylib` + `libavutil.59/58.dylib`).

### FreeBSD

- **Build:** Install Rust (`pkg install rust`) and `android-tools-adb`.
- **Audio:** Built-in native **OSSv4 (`/dev/dsp`)** low-latency output (no external crate required), plus optional PulseAudio and `sndio` (`libsndio.so.7`).
- **Optional packages:** `opus`, `openh264`, `libde265`, `dav1d`, `libva`, `mesa-libs`, `xclip` or `wl-clipboard`. Interactive window uses X11/XWayland + EGL (`libX11.so.6`, `libEGL.so.1`, `libGL.so.1`).

## Building the Android DEX Server

Requires JDK 11+ (`javac --release 11`) and the Android SDK (`android.jar` + `d8`). Run:

```bash
ANDROID_HOME=/opt/android-sdk PARYCR_ANDROID_API=35 PARYCR_BUILD_TOOLS=35.0.0 ./android-server/build-dex.sh
```

Output is written to `android-server/build/parycr-server.dex` (gitignored). Pass it at runtime with `--server-path <PATH>` or the `PARYCR_SERVER_PATH` environment variable.

## Verification & Diagnostics

```bash
cargo check --workspace --offline
cargo test --workspace --offline
cargo test --release --offline --workspace
cargo clippy --workspace --offline --all-targets -- -D warnings
./target/release/parycr --probe
```

All **45** unit and integration tests pass in both debug and release builds, including:
- Live `libopenh264` H.264 64×64 decode roundtrip, live `libde265` H.265/HEVC 64×64 streaming decode & `FramePool` reuse (`ActiveBackend::LibDe265`), and live `libdav1d` init/flush.
- Live `libopus` encode/decode/PLC roundtrip and adaptive jitter/drift resampler tests.
- Live `Xvfb` X11+EGL+OpenGL 3.3 Core window verification: single-pass Lanczos3 YUV->RGB shader, two-pass upright Lanczos3 + AMD CAS FBO shader, black pillarbox bars, and synthetic `XSendEvent` (`KeyPress`, `PointerButton`, `WM_DELETE_WINDOW`).
- End-to-end 3-socket loopback `MirrorSession` tests (both headless and live X11+EGL windowed) decoding real HEVC via `libde265`, Opus audio + PLC, RTT `Ping`/`Pong`, echo-suppressed bidirectional clipboard sync, and atomic `Ctrl+V` paste.

## Current Scope & Known Caveats

- **Offline Zero-Crate Build:** Because `index.crates.io` was unreachable in the build environment, all 8 workspace crates use zero external `crates.io` dependencies and load native libraries dynamically via FFI. [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) also documents the originally planned online crate stack (`wgpu`, `winit`, `cpal`, `arboard`, `rtrb`).
- **Wayland Surfaces Without XWayland:** On Linux/FreeBSD, the interactive window backend targets X11/XWayland (`DISPLAY`). Pure Wayland compositors without XWayland fall back cleanly to headless rendering unless a native `wl_surface` + `xdg_shell` backend is added.
- **Cross-Platform & Physical Device Testing:** Non-Linux `#[cfg(target_os = ...)]` modules (`windows.rs`, `macos.rs`, `freebsd.rs`) were audited manually and have not been cross-compiled on this Linux x86_64 host; end-to-end ADB/DEX flows were verified with loopback mocks rather than a physical Android phone.
