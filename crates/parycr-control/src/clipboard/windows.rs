//! Native Win32 Unicode clipboard backend (`CF_UNICODETEXT`) without external crates.

use std::ffi::c_void;
use std::ptr;
use std::slice;

use crate::error::ControlError;

use super::{ClipboardBackend, ClipboardBackendKind};

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalLock(mem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(mem: *mut c_void) -> i32;
    fn GlobalFree(mem: *mut c_void) -> *mut c_void;
    fn GlobalSize(mem: *mut c_void) -> usize;
}

struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn acquire() -> Result<Self, ControlError> {
        // SAFETY: Passing NULL associates the clipboard with the current task.
        if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
            return Err(ControlError::ClipboardFailed(
                "Win32 OpenClipboard failed".into(),
            ));
        }
        Ok(Self)
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Guard is only created after a successful OpenClipboard call.
        unsafe {
            CloseClipboard();
        }
    }
}

struct GlobalLockGuard {
    handle: *mut c_void,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    unsafe fn lock(handle: *mut c_void) -> Result<Self, ControlError> {
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return Err(ControlError::ClipboardFailed(
                "Win32 GlobalLock failed".into(),
            ));
        }
        Ok(Self { handle, ptr })
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful GlobalLock on `self.handle`.
        unsafe {
            GlobalUnlock(self.handle);
        }
    }
}

pub(super) struct Win32Clipboard;

impl ClipboardBackend for Win32Clipboard {
    fn kind(&self) -> ClipboardBackendKind {
        ClipboardBackendKind::Win32
    }

    fn get_text(&self) -> Result<String, ControlError> {
        let _clip = OpenClipboardGuard::acquire()?;

        // SAFETY: Clipboard is open for the lifetime of `_clip`.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return Ok(String::new());
        }

        // SAFETY: `handle` is owned by the clipboard while open; bounded by GlobalSize.
        let max_bytes = unsafe { GlobalSize(handle) };
        let max_units = max_bytes / std::mem::size_of::<u16>();
        if max_units == 0 {
            return Ok(String::new());
        }

        let lock = unsafe { GlobalLockGuard::lock(handle)? };
        let units = unsafe { slice::from_raw_parts(lock.ptr as *const u16, max_units) };
        let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        Ok(String::from_utf16_lossy(&units[..len]))
    }

    fn set_text(&mut self, text: &str) -> Result<(), ControlError> {
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = utf16
            .len()
            .checked_mul(std::mem::size_of::<u16>())
            .ok_or_else(|| ControlError::ClipboardFailed("clipboard buffer overflow".into()))?;

        // SAFETY: Allocates a moveable global buffer for Win32 clipboard transfer.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
        if handle.is_null() {
            return Err(ControlError::ClipboardFailed(
                "Win32 GlobalAlloc failed".into(),
            ));
        }

        let copy_result = (|| -> Result<(), ControlError> {
            let lock = unsafe { GlobalLockGuard::lock(handle)? };
            // SAFETY: Allocation holds exactly `utf16.len()` `u16` elements.
            unsafe {
                ptr::copy_nonoverlapping(utf16.as_ptr(), lock.ptr as *mut u16, utf16.len());
            }
            Ok(())
        })();
        if let Err(err) = copy_result {
            unsafe {
                GlobalFree(handle);
            }
            return Err(err);
        }

        let clip = match OpenClipboardGuard::acquire() {
            Ok(guard) => guard,
            Err(err) => {
                unsafe {
                    GlobalFree(handle);
                }
                return Err(err);
            }
        };

        // SAFETY: Clipboard is open for the lifetime of `clip`.
        if unsafe { EmptyClipboard() } == 0 {
            unsafe {
                GlobalFree(handle);
            }
            return Err(ControlError::ClipboardFailed(
                "Win32 EmptyClipboard failed".into(),
            ));
        }

        // SAFETY: Ownership of `handle` transfers to Windows only when SetClipboardData returns non-null.
        if unsafe { SetClipboardData(CF_UNICODETEXT, handle) }.is_null() {
            unsafe {
                GlobalFree(handle);
            }
            return Err(ControlError::ClipboardFailed(
                "Win32 SetClipboardData failed".into(),
            ));
        }

        drop(clip);
        Ok(())
    }
}

pub(super) fn probe() -> ClipboardBackendKind {
    ClipboardBackendKind::Win32
}

pub(super) fn open() -> Box<dyn ClipboardBackend> {
    Box::new(Win32Clipboard)
}
