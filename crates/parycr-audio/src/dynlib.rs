//! OS-isolated runtime dynamic library loader (`dlopen` on Unix, `LoadLibraryA` on Windows).

use std::ffi::{c_void, CString};
use std::mem;

#[cfg(unix)]
mod imp {
    use std::ffi::{c_char, c_int, c_void};

    #[cfg(target_os = "macos")]
    const RTLD_NOW: c_int = 0x2;
    #[cfg(target_os = "macos")]
    const RTLD_LOCAL: c_int = 0x4;

    #[cfg(not(target_os = "macos"))]
    const RTLD_NOW: c_int = 2;
    #[cfg(not(target_os = "macos"))]
    const RTLD_LOCAL: c_int = 0;

    extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    pub unsafe fn open(name: *const c_char) -> *mut c_void {
        dlopen(name, RTLD_NOW | RTLD_LOCAL)
    }

    pub unsafe fn sym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        dlsym(handle, name)
    }

    pub unsafe fn close(handle: *mut c_void) {
        let _ = dlclose(handle);
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::{c_char, c_void};

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    pub unsafe fn open(name: *const c_char) -> *mut c_void {
        LoadLibraryA(name)
    }

    pub unsafe fn sym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        GetProcAddress(handle, name)
    }

    pub unsafe fn close(handle: *mut c_void) {
        let _ = FreeLibrary(handle);
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::ffi::{c_char, c_void};
    use std::ptr;

    pub unsafe fn open(_name: *const c_char) -> *mut c_void {
        ptr::null_mut()
    }

    pub unsafe fn sym(_handle: *mut c_void, _name: *const c_char) -> *mut c_void {
        ptr::null_mut()
    }

    pub unsafe fn close(_handle: *mut c_void) {}
}

/// Owned handle to a dynamically loaded shared library.
///
/// Structs that cache function pointers obtained from a [`DynamicLibrary`] must store
/// the library field *after* any opaque native handles so Rust drops handles before
/// calling `dlclose`/`FreeLibrary`.
pub struct DynamicLibrary {
    handle: *mut c_void,
}

// OS dynamic loader handles are safe to transfer across threads once exclusively owned.
unsafe impl Send for DynamicLibrary {}
unsafe impl Sync for DynamicLibrary {}

impl DynamicLibrary {
    /// Attempts to load a single shared library by filename or full path.
    pub fn open(name: &str) -> Option<Self> {
        let cname = CString::new(name).ok()?;
        let handle = unsafe { imp::open(cname.as_ptr()) };
        if handle.is_null() {
            None
        } else {
            Some(Self { handle })
        }
    }

    /// Attempts to load the first available shared library from `candidates`.
    pub fn open_any(candidates: &[&str]) -> Option<Self> {
        for &candidate in candidates {
            if let Some(lib) = Self::open(candidate) {
                return Some(lib);
            }
        }
        None
    }

    /// Resolves a raw symbol pointer by NUL-free C symbol name.
    pub fn symbol(&self, name: &str) -> Option<*mut c_void> {
        let cname = CString::new(name).ok()?;
        let ptr = unsafe { imp::sym(self.handle, cname.as_ptr()) };
        if ptr.is_null() {
            None
        } else {
            Some(ptr)
        }
    }

    /// Resolves a typed function pointer symbol from the loaded library.
    ///
    /// # Safety
    /// The caller must ensure `T` is a `Copy` function pointer matching the exact ABI
    /// and signature of `name`, and must not invoke it after `self` is dropped.
    pub unsafe fn get_symbol<T: Copy>(&self, name: &str) -> Option<T> {
        debug_assert_eq!(mem::size_of::<T>(), mem::size_of::<*mut c_void>());
        if mem::size_of::<T>() != mem::size_of::<*mut c_void>() {
            return None;
        }
        let ptr = self.symbol(name)?;
        Some(mem::transmute_copy::<*mut c_void, T>(&ptr))
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { imp::close(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}
