//! Minimal OS-isolated runtime dynamic library loader with zero external crates.

use std::ffi::{c_char, c_void, CString};
use std::mem;
use std::ptr::NonNull;

#[cfg(unix)]
mod imp {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::ptr::NonNull;

    const RTLD_NOW: c_int = 2;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    const RTLD_LOCAL: c_int = 0x4;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    const RTLD_LOCAL: c_int = 0;

    extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    pub fn open(name: &CString) -> Result<NonNull<c_void>, String> {
        // SAFETY: `name` is a valid NUL-terminated C string; `dlopen` accepts it.
        let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        NonNull::new(handle).ok_or_else(|| {
            // SAFETY: `dlerror` returns either null or a valid NUL-terminated string.
            let msg = unsafe {
                let err = dlerror();
                if err.is_null() {
                    "dlopen returned null".to_string()
                } else {
                    CStr::from_ptr(err).to_string_lossy().into_owned()
                }
            };
            format!("failed to load {}: {msg}", name.to_string_lossy())
        })
    }

    pub fn sym(handle: NonNull<c_void>, name: &CString) -> Result<*mut c_void, String> {
        // SAFETY: `handle` is live and `name` is a valid NUL-terminated C string.
        let ptr = unsafe { dlsym(handle.as_ptr(), name.as_ptr()) };
        if ptr.is_null() {
            Err(format!("missing symbol {}", name.to_string_lossy()))
        } else {
            Ok(ptr)
        }
    }

    pub fn close(handle: NonNull<c_void>) {
        // SAFETY: `handle` was returned by `dlopen` and is closed exactly once on Drop.
        unsafe {
            let _ = dlclose(handle.as_ptr());
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::{c_char, c_void, CString};
    use std::ptr::NonNull;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    pub fn open(name: &CString) -> Result<NonNull<c_void>, String> {
        // SAFETY: `name` is a valid NUL-terminated C string.
        let handle = unsafe { LoadLibraryA(name.as_ptr()) };
        NonNull::new(handle).ok_or_else(|| {
            // SAFETY: `GetLastError` has no preconditions.
            let code = unsafe { GetLastError() };
            format!(
                "failed to load {} (win32 error {code})",
                name.to_string_lossy()
            )
        })
    }

    pub fn sym(handle: NonNull<c_void>, name: &CString) -> Result<*mut c_void, String> {
        // SAFETY: `handle` is a valid module handle and `name` is NUL-terminated.
        let ptr = unsafe { GetProcAddress(handle.as_ptr(), name.as_ptr()) };
        if ptr.is_null() {
            Err(format!("missing symbol {}", name.to_string_lossy()))
        } else {
            Ok(ptr)
        }
    }

    pub fn close(handle: NonNull<c_void>) {
        // SAFETY: `handle` was returned by `LoadLibraryA` and is freed once on Drop.
        unsafe {
            let _ = FreeLibrary(handle.as_ptr());
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::ffi::{c_void, CString};
    use std::ptr::NonNull;

    pub fn open(name: &CString) -> Result<NonNull<c_void>, String> {
        Err(format!(
            "dynamic loading unsupported on this platform for {}",
            name.to_string_lossy()
        ))
    }

    pub fn sym(_handle: NonNull<c_void>, name: &CString) -> Result<*mut c_void, String> {
        Err(format!(
            "dynamic symbol lookup unsupported on this platform for {}",
            name.to_string_lossy()
        ))
    }

    pub fn close(_handle: NonNull<c_void>) {}
}

/// Owned handle to a dynamically loaded shared library.
pub struct DynamicLibrary {
    handle: NonNull<c_void>,
    name: String,
}

// SAFETY: OS dynamic library handles are process-global reference-counted objects
// safe to move or share across threads for symbol lookup.
unsafe impl Send for DynamicLibrary {}
unsafe impl Sync for DynamicLibrary {}

impl DynamicLibrary {
    /// Opens a shared library by soname or path.
    pub fn open(name: &str) -> Result<Self, String> {
        let cname = CString::new(name).map_err(|_| format!("library name contains NUL: {name}"))?;
        let handle = imp::open(&cname)?;
        Ok(Self {
            handle,
            name: name.to_string(),
        })
    }

    /// Opens the first shared library from `candidates` that succeeds.
    pub fn open_first<'a>(candidates: &[&'a str]) -> Result<(Self, &'a str), String> {
        let mut errors = Vec::with_capacity(candidates.len());
        for &candidate in candidates {
            match Self::open(candidate) {
                Ok(lib) => return Ok((lib, candidate)),
                Err(err) => errors.push(err),
            }
        }
        Err(if errors.is_empty() {
            "no candidate library names provided".to_string()
        } else {
            errors.join("; ")
        })
    }

    /// Returns the name used to open this library.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Looks up a raw symbol pointer by name.
    pub fn get_raw_symbol(&self, symbol: &str) -> Result<*mut c_void, String> {
        let cname =
            CString::new(symbol).map_err(|_| format!("symbol name contains NUL: {symbol}"))?;
        imp::sym(self.handle, &cname)
    }

    /// Looks up a typed function pointer symbol from the loaded library.
    ///
    /// # Safety
    /// The caller must ensure `T` is a pointer-sized `extern` function pointer
    /// whose ABI and signature match the exported symbol exactly.
    pub unsafe fn get_symbol<T: Copy>(&self, symbol: &str) -> Result<T, String> {
        if mem::size_of::<T>() != mem::size_of::<*mut c_void>() {
            return Err(format!("symbol type for {symbol} is not pointer-sized"));
        }
        let ptr = self.get_raw_symbol(symbol)?;
        let _keep_type = ptr as *const c_char;
        // SAFETY: Caller guarantees `T` is the exact function pointer signature
        // and we checked `size_of::<T>() == size_of::<*mut c_void>()`.
        Ok(mem::transmute_copy(&ptr))
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        imp::close(self.handle);
    }
}
