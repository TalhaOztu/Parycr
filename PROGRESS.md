# `parycr` Progress

- **Current Status:** Phase 2 complete — awaiting approval before Phase 3 (`Milestone 3.1`)
- **Completed Milestones:**
  - `Phase 1` (`f8cc7f4`): Deep analysis of uploaded `scrcpy 5.2` source (`docs/ANALYSIS.md`)
  - `Phase 2`: Architecture & crate design (`docs/ARCHITECTURE.md`)
- **Environment & Toolchain:**
  - Rust: `rustc 1.100.0`, `cargo 1.100.0`, `clippy 0.1.100` (`/opt/cargo/bin`)
  - Native/Android tools: `clang`, `gcc`, `cmake`, `pkg-config`, `javac`/`java`, `gradle 8.8`, `/opt/android-sdk` (`android-34/35/36`, `build-tools 33.0.2/34.0.0/35.0.0`, `adb`)
  - Reference source: `/tmp/scrcpy-ref/scrcpy-master` (untracked; never copy into repo)
- **Created / Modified Files:**
  - `docs/ARCHITECTURE.md` (new)
  - `PROGRESS.md` (updated)
- **Last Passing `cargo` Command:** `cargo --version && cargo clippy --version` (workspace starts in Milestone 3.1)
- **Git Commit:** `docs: phase 2 architecture design` (Phase 1 SHA: `f8cc7f4`; Phase 2 SHA recorded in Milestone 3.1 update)
- **Known Issues / Phase 3 Pre-Flight Notes:**
  - `index.crates.io` is currently unreachable in this cloud sandbox (`Could not resolve host: index.crates.io`) and `/opt/cargo/registry` is empty; external crate compilation in Phase 3 requires crates.io access (or vendored crates). Zero-dep `parycr-protocol` compiles offline.
  - Linux audio/codec dev headers (`libasound2-dev`, `libopus-dev`, `libavcodec-dev`) are not pre-installed (`x11`/`xcb`/`xkbcomp` are present). `android-server/` uses pure-Java Android SDK 34–36 APIs already installed.
  - FreeBSD audio uses native `#[cfg(target_os = "freebsd")]` OSSv4 `/dev/dsp` backend (since `cpal` lacks a merged OSS host), plus optional PulseAudio/sndio gates.
- **Next Milestone ID:** `Milestone 3.1` (Root workspace `Cargo.toml`, `parycr-protocol`, `parycr-adb`, and `android-server/` skeleton)
