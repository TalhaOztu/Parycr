use std::sync::atomic::{AtomicBool, Ordering};

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` once `SIGINT`/`SIGTERM` (or Windows console close) has been received.
pub fn shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::Acquire)
}

/// Resets and installs OS termination signal handlers using zero external crates.
pub fn install_shutdown_handler() {
    SHUTDOWN_REQUESTED.store(false, Ordering::Release);
    platform::install();
}

#[cfg(unix)]
mod platform {
    use std::ffi::c_int;

    const SIGINT: c_int = 2;
    const SIGTERM: c_int = 15;

    extern "C" fn handle_signal(_sig: c_int) {
        super::SHUTDOWN_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
    }

    extern "C" {
        fn signal(sig: c_int, handler: extern "C" fn(c_int)) -> usize;
    }

    pub fn install() {
        // SAFETY: `handle_signal` only executes an async-signal-safe atomic store.
        unsafe {
            let _ = signal(SIGINT, handle_signal);
            let _ = signal(SIGTERM, handle_signal);
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    extern "system" fn handle_ctrl(_ctrl_type: u32) -> i32 {
        super::SHUTDOWN_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
        1
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    }

    pub fn install() {
        // SAFETY: `handle_ctrl` only executes an atomic store and returns 1 (handled).
        unsafe {
            let _ = SetConsoleCtrlHandler(handle_ctrl, 1);
        }
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
mod platform {
    pub fn install() {}
}
