//! What the CLAP loader shares on macOS and Linux: `dlopen` and `dlclose`.
use std::ffi::{CStr, CString, c_void};
use std::path::Path;

pub(super) type Handle = *mut c_void;

/// Loads `binary` and finds its `clap_entry`. On an error nothing stays loaded.
pub(super) fn open(binary: &Path) -> Result<(Handle, *const c_void), crate::Error> {
    use std::os::unix::ffi::OsStrExt;
    let bin_cstr = CString::new(binary.as_os_str().as_bytes())
        .map_err(|_| crate::Error::from("CLAP binary path contains NUL"))?;
    // SAFETY: `bin_cstr` is a valid NUL-terminated path inside the checked bundle; `RTLD_NOW | RTLD_LOCAL`
    // keeps symbols isolated from the host process.
    let h = unsafe { libc::dlopen(bin_cstr.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if h.is_null() {
        // SAFETY: `dlerror` returns a thread-local C string (or null) after a failed `dlopen`.
        let msg = unsafe {
            let p = libc::dlerror();
            if p.is_null() {
                "dlopen failed".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        return Err(crate::Error::from(format!(
            "could not load {}: {msg}",
            binary.display()
        )));
    }
    // SAFETY: `h` is a live `dlopen` handle and `c"clap_entry"` is NUL-terminated.
    let sym = unsafe { libc::dlsym(h, c"clap_entry".as_ptr()) };
    if sym.is_null() {
        // SAFETY: closing the `dlopen` handle opened immediately above on symbol lookup failure.
        unsafe {
            libc::dlclose(h);
        }
        return Err(crate::Error::from("missing clap_entry symbol"));
    }
    Ok((h, sym.cast_const()))
}

/// Gives a loaded library back.
///
/// # Safety
/// `handle` came from [`open`], is closed once, and nothing of the library is used afterwards.
pub(super) unsafe fn close(handle: Handle) {
    // SAFETY: the caller's.
    unsafe {
        libc::dlclose(handle);
    }
}
