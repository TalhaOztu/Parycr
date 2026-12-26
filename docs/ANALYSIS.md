# Deep Technical Analysis of `scrcpy 5.2`

Reference source inspected read-only at `/tmp/scrcpy-ref/scrcpy-master` (version `5.2` per `meson.build:2`; untracked and excluded from this repository). Server paths below are relative to `server/src/main/java/com/genymobile/scrcpy/`; client paths are relative to `app/src/`.

## 1. Codebase & Protocol Overview

- **Hybrid Architecture:** `scrcpy 5.2` pairs an Android Java/DEX server executed via `app_process` (reflective access to hidden Android display/input/clipboard APIs without root) with a native C11 client (`app/meson.build`) linking **SDL3** (`>= 3.2.0`), `libavformat`, `libavcodec`, `libavutil`, `libswresample`, and optionally `libavdevice` / `libusb-1.0` (`app/meson.build:147-176`). Note: `scrcpy 5.2` has migrated from SDL2 to **SDL3** (`receiver.c:6`, `app/meson.build:152`) and already includes experimental `hwdec.c`, `interop/*.c`, and `video_regulator.c` (disabled by default).
- **Separate Streams & Framing:** `DesktopConnection.java:95-110` establishes separate `LocalSocket` channels for video, audio, and control with `setSoTimeout(10000)` (`SEND_TIMEOUT_MS`), and no `TCP_NODELAY` or socket buffer tuning on the server side (`DesktopConnection.java:22,107-110`).
- **Packet Header:** `Streamer.java:17-26,93-123` prepends a 12-byte big-endian header: 64-bit `pts | flags` (`PACKET_FLAG_SESSION = 1<<63`, `PACKET_FLAG_CONFIG = 1<<62`, `PACKET_FLAG_KEY_FRAME = 1<<61`) followed by 32-bit `packetSize`. Session metadata packs `flags | width | height` into the same 12-byte buffer.
- **I/O Layer:** Server writes loop on `Os.write` for `EINTR` (`util/IO.java:25,34-38`). Client receives via `net_recv_all()` using blocking `recv(..., MSG_WAITALL)` (`util/net.c:212-216`) inside a heap-allocated socket wrapper (`util/net.c:62`).

## 2. Video Capture, Encoding & Perceived Bitrate Bottlenecks

- **Capture Path:** `ScreenCapture.java:136,149-153,218,224-225` uses `DisplayManager.createVirtualDisplay()` with fallback to `SurfaceControl.createDisplay("scrcpy", secure)`. New virtual displays configure extensive `DisplayManager` flags (`NewDisplayCapture.java:233-260,295-302`). Hidden-API reflection lives in `wrappers/SurfaceControl.java:40-82,184` and `wrappers/DisplayManager.java:173-183,204`.
- **Optional GL Filter Thread:** When a transform or filter is active (`ScreenCapture.java:127`, `NewDisplayCapture.java:295`), `OpenGLRunner.java:50,166-199` runs `updateTexImage()`, `draw()`, `eglPresentationTimeANDROID()`, and `eglSwapBuffers()` on a shared `HandlerThread` with no frame pacing or stale-frame drop—adding GPU copy latency and bursty submission.
- **Defaults & `MediaCodec` Configuration (`Options.java:31-38`, `SurfaceEncoder.java:31-33,315-341`):**
  - Default video codec is H.264 (`Options.java:31`; also supports H.265/AV1/VP8/VP9 via `VideoCodec.java:9-14`), default bitrate **8 Mbps** (`Options.java:36`), `maxFps = 0` (`Options.java:38`), `downsizeOnError = true` (`Options.java:63`).
  - Sets `KEY_FRAME_RATE = 60`, `KEY_COLOR_FORMAT = COLOR_FormatSurface`, `KEY_COLOR_RANGE = COLOR_RANGE_LIMITED` (API 24+, `SurfaceEncoder.java:324`), `KEY_I_FRAME_INTERVAL = 10` s (`SurfaceEncoder.java:31,326`), `KEY_REPEAT_PREVIOUS_FRAME_AFTER = 100_000` µs (`SurfaceEncoder.java:32,328`), `KEY_PRIORITY = 0` (API 23+, `SurfaceEncoder.java:331`), `KEY_LATENCY = 1` (API 26+, `SurfaceEncoder.java:335`), and vendor/private float `"max-fps-to-encoder"` when `maxFps > 0` (`SurfaceEncoder.java:33,341`).
- **Root Causes of Low Perceived Bitrate & Quality Loss:**
  1. **Omitted `KEY_BITRATE_MODE`:** `SurfaceEncoder.java:315-350` never sets `KEY_BITRATE_MODE` (CBR/VBR/CQ), leaving rate control to unpredictable OEM defaults that frequently undershoot or aggressively quantize static-to-motion transitions.
  2. **Omitted `KEY_OPERATING_RATE` & API 30+ `KEY_LOW_LATENCY`:** Neither `KEY_OPERATING_RATE` nor `MediaFormat.KEY_LOW_LATENCY` is set, permitting encoders to batch or clock-scale down under thermal/load transitions.
  3. **10 s `KEY_I_FRAME_INTERVAL`:** Prolonged recovery after packet loss, dynamic bitrate shifts, or motion bursts causes smeared/blocky frames for up to 10 seconds (`SurfaceEncoder.java:31`).
  4. **Silent Resolution Downsizing & Fixed 8 Mbps:** `prepareRetry()` (`SurfaceEncoder.java:196-247`) can step down along `{2560, 1920, 1600, 1280, 1024, 800}` on startup errors without dynamic bitrate adaptation.
  5. **Limited Color Range Without Explicit Colorimetry:** Sets `COLOR_RANGE_LIMITED` (`SurfaceEncoder.java:324`) without explicit transfer/matrix control, risking slight contrast/chroma mismatch during playback.

## 3. Transport, Demuxing, Decoding & FPS Jitter Bottlenecks

- **Socket Tuning Gaps:** Client sets `TCP_NODELAY` (`util/net.c:276`), while neither client nor server sets `SO_RCVBUF`/`SO_SNDBUF` or non-blocking I/O (`O_NONBLOCK`), and `net_recv_all()` blocks in `MSG_WAITALL` (`util/net.c:212-216`).
- **Per-Packet Allocations & Copies:** `demuxer.c:154` calls `av_new_packet()` per frame. `packet_merger.c:26,32,38,44` caches SPS/PPS/config via `malloc`+`memcpy` and prepends config via `av_grow_packet`+`memcpy`.
- **Decoding & HW Interop:** `decoder.c:31` sets `AV_CODEC_FLAG_LOW_DELAY` (and optionally `AV_CODEC_FLAG_COPY_OPAQUE`). `hwdec.c:89-121` supports VA-API, D3D11VA (`ID3D10Multithread`, `hwdec.c:39-46`), and VideoToolbox, with runtime SW fallback when `!hw_forced` (`hwdec.c:213-218`, `scrcpy.c:318-328`, `texture.c:144-154`). However, interop incurs notable per-frame churn:
  - **VA-API** (`interop/interop_vaapi.c:197-204,240-264`): per-frame `av_frame_alloc` + `av_hwframe_map(DIRECT)` + 2× `EGLImage` import + `SDL_FlushRenderer`.
  - **D3D11VA** (`interop/interop_d3d11va.c:135-141`): `SDL_FlushRenderer` + extra GPU `CopySubresourceRegion`.
  - **VideoToolbox** (`interop/interop_videotoolbox.c:64,102-111`): recreates `SDL_Texture` every frame.
  - **Software** (`interop/interop_software.c:29,138-149`, `opengl.c:88-95`): CPU-to-GPU `SDL_UpdateYUVTexture` + 3-plane `glGenerateMipmap`.
- **Buffering, Locking & Frame Pacing (Root Causes of FPS Jitter):**
  1. **Blocking Server Output Loop:** `SurfaceEncoder.java:263` calls `codec.dequeueOutputBuffer(bufferInfo, -1)` indefinitely with no adaptive rate/backpressure hook.
  2. **Single-Slot Mutex Queue:** `frame_buffer.c:47-70` holds a single `AVFrame` protected by `screen->mutex` (`screen.c:498-516`); unconsumed frames are silently dropped while coalescing UI events.
  3. **No VSync or Presentation Pacing by Default:** `screen.c:636` creates the renderer with `SDL_CreateRenderer(window, NULL)` and zero `VSYNC`/`PRESENTVSYNC` hints. `SDL_WaitEvent` (`scrcpy.c:98,145`) renders immediately on `SC_EVENT_NEW_FRAME` (`screen.c:1243-1249`), causing uneven frame intervals and tearing/judder.
  4. **Coarse Optional Video Regulator:** `video_regulator.c:47-100,175-221` is off by default (`options.c:70`); when enabled, it allocates/refs `AVFrame` (`:16-26`) and sleeps via `sc_cond_timedwait` rounded up to 1 ms granularity (`util/thread.c:159`).

## 4. Scaling Quality, Color Conversion & Resource Footprint

- **Subpar Scaling Quality:** Although `.mipmaps = true` by default (`options.c:92`), mipmaps only activate on **software decoding + OpenGL** (`texture.c:44-46`, `opengl.c:76-80`: `GL_LINEAR_MIPMAP_LINEAR` with `LOD_BIAS -1`). Mipmaps are explicitly disabled for VA-API (`interop/interop_vaapi.c:331-333`) and unimplemented for D3D11VA/VideoToolbox (`interop/interop.c:50-59`). Neither `SDL_SetTextureScaleMode` nor custom fragment shaders (Bicubic/Lanczos/CAS) exist.
- **Color Conversion & Viewport Rounding:** YUV→RGB conversion is delegated to SDL3's internal renderer (`interop/interop.c:130-152`, `interop/interop_vaapi.c:323`). `screen.c:294,320-354` clears and renders via `SDL_RenderTexture` / `Rotated` snapping only `x,y` coordinates, producing soft text and shimmering edges on non-integer scaling factors.
- **Library & Runtime Footprint:** Linking full `libavformat`, `libavcodec`, `libavutil`, `libswresample`, and SDL3 (`app/meson.build:147-153`), plus keeping the X11 compositor active and forcing EGL/D3D threadsafe hints (`sdl_hints.c:29,55,64`), inflates binary size, memory usage, and driver-interop complexity.

## 5. Audio Capture, Encoding & Playback Latency Bottlenecks

- **Capture & Server Buffering:** `AudioConfig.java:6-16` fixes 48 kHz stereo PCM-16 with `MAX_READ_SIZE = 4096` bytes (**1024 samples ≈ 21.3 ms** per read). `AudioDirectCapture.java:47-50,109-120` uses `REMOTE_SUBMIX` (API 30+ only, 5×100 ms startup retry) with an **`8 * minBufferSize`** `AudioRecord` ring buffer. `AudioPlaybackCapture.java:99-136,145` uses API 33+ `AudioPolicy` (`LOOP_BACK[_RENDER]`). `AudioRecordReader.java:31-65` provides monotonic `AudioTimestamp` + `nextPts` fallback.
- **Server Encoder Thread Hops:** `AudioEncoder.java:63-64,85-88,107-151,230-237` creates an async `MediaCodec` callback thread (`media-codec`) plus two `ArrayBlockingQueue(64)` queues and `audio-in`/`audio-out` threads—3-thread hops before socket write—while setting only MIME, bitrate (default 128 kbps, `Options.java:37`), channel count, and sample rate (no complexity/DTX/low-latency hints). For `c2.android.opus.encoder` and `c2.android.flac.encoder`, it rewrites PTS to `now - duration` to preserve drift and silence gaps (`AudioEncoder.java:231`).
- **Client Audio Latency & Drift Recovery:**
  - Default target buffer is **50 ms** (120 ms for FLAC) with a 10 ms output buffer hint (`cli.c:3120-3129`, `options.c:71-72`).
  - `audio_player.c:84-94,106-108` outputs `F32LE` via SDL3 with `aout_buffer ≥ 1024` samples (~21.3 ms floor at 48 kHz).
  - `audio_regulator.c:75-119,149-169,225,249-359,404` allocates a `target + 1 s` ring buffer, pre-fills silence on startup, inserts silence on underflow without catching up, drops old samples on overflow, resets on >100 ms PTS gaps, and runs `swr_set_compensation` only **once per second** (`:322`) with ±4/1 ms hysteresis and a ±2% rate cap (`:347`).

## 6. Control Channel & Bidirectional Clipboard Sync

- **Protocol:** `ControlChannel.java:12-23`, `ControlMessage.java:18-19,34-38`, and `DeviceMessage.java:5-29` carry `TYPE_CLIPBOARD = 0` and `TYPE_ACK_CLIPBOARD = 1` with a 64-bit `sequence` (`SEQUENCE_INVALID = 0`).
- **Server Deduplication Race:** `Controller.java:149-158,687-726` and `wrappers/ClipboardManager.java:26-42` guard the primary-clip listener with `isSettingClipboard` (reset synchronously before Android fires the async callback), relying on string-equality comparison to suppress echo loops. `paste` injects `KEYCODE_PASTE` asynchronously; `sequence != 0` emits ACK.
- **Client Handling:** `controller.c:145-153,163-210` runs a sender thread with a static buffer and blocking `net_send_all`. `receiver.c:97-113` and `util/acksync.c:31-37` track ack sequences; on `Ctrl+V` (`input_manager.c:684-708`), `keyboard_sdk.c:273-277` skips waiting for the ack (relying on socket ordering), whereas AOA HID waits ≤500 ms (`usb/aoa_hid.c:337-342`) and drops the paste on timeout.

## 7. Actionable Design Requirements Mapped to `parycr`

| Verified `scrcpy 5.2` Bottleneck | `file:line` Evidence | `parycr` Target Solution |
| --- | --- | --- |
| Omitted `KEY_BITRATE_MODE`, `KEY_OPERATING_RATE`, API 30+ `KEY_LOW_LATENCY`; 10 s I-frame | `SurfaceEncoder.java:31,315-341` | Configure explicit CBR/VBR/CQ mode, `KEY_OPERATING_RATE`, `KEY_LOW_LATENCY`, shorter `KEY_I_FRAME_INTERVAL` (e.g., 1–2 s), H.264/HEVC/AV1, and dynamic bitrate control message. |
| Blocking `dequeueOutputBuffer(-1)` & unpaced GL filter thread | `SurfaceEncoder.java:263`, `OpenGLRunner.java:166-199` | Bounded poll timeout with clean shutdown + frame-drop awareness in lean `android-server/`; avoid unnecessary GL copy passes. |
| Blocking `MSG_WAITALL`, untuned socket buffers, per-packet `av_new_packet`/`av_grow_packet` | `util/net.c:212-216,276`, `demuxer.c:154`, `packet_merger.c:26-44` | `TCP_NODELAY`, tuned `SO_RCVBUF`/`SO_SNDBUF`, compact framing in `parycr-protocol`, reusable slab/bytes buffers with zero unnecessary copies. |
| Single-slot mutex drop, no VSync/pacing, 1 ms `timedwait` video regulator | `frame_buffer.c:47-70`, `screen.c:636,1243-1249`, `util/thread.c:159` | Lock-free ring buffer with smart stale-frame dropping and deterministic VSync/Mailbox presentation pacing in `parycr-render`. |
| Mipmaps disabled on HW/non-GL; SDL3 bilinear/internal YUV→RGB; per-frame texture/EGLImage churn | `texture.c:44-46`, `interop_vaapi.c:197-264,331`, `interop_videotoolbox.c:64-111` | Cross-platform `wgpu` pipeline (Vulkan/Metal/DX12/GL) with persistent planar/NV12 textures, GPU YUV→RGB conversion, **Lanczos3 / Bicubic** scaling, and optional **CAS** sharpening. |
| Full FFmpeg + SDL3 linkage & platform interop bloat | `app/meson.build:147-153` | Lean Rust workspace (`lto = "fat"`, `codegen-units = 1`, `strip = true`), HW decode (VA-API/NVDEC/VideoToolbox/D3D11VA/Vulkan Video) with SW fallback. |
| 21.3 ms audio reads, `8*minBufferSize`, 3-thread queues, 50–120 ms target, 1 s drift cadence | `AudioConfig.java:13`, `AudioDirectCapture.java:112`, `AudioEncoder.java:63-64`, `audio_regulator.c:322,347,404` | 10–20 ms Opus frames, lean server capture-to-socket path, dedicated audio channel, adaptive jitter buffer with continuous micro-drift compensation, and native low-latency output (`cpal`/PipeWire/Pulse/ALSA/WASAPI/CoreAudio/OSS/sndio). |
| Async `isSettingClipboard` race; no content-hash dedup; HID paste drop | `ClipboardManager.java:26-42`, `Controller.java:687-726`, `usb/aoa_hid.c:337-342` | Bidirectional UTF-8 clipboard over control channel with sequence ID + content-hash deduplication, instant host-to-device paste sync, and `--no-clipboard-autosync`. |
