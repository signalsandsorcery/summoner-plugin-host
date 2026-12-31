//! The CLAP loader on Windows: the bundle's `x86_64-win` folder, the PE header and `LoadLibraryExW`.
use std::ffi::c_void;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};

pub(super) type Handle = HMODULE;

/// The executable of the bundle folder `bundle`.
pub(super) fn bundle_executable(bundle: &Path) -> Result<PathBuf, crate::Error> {
    let name = bundle
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| crate::Error::from("CLAP bundle has no executable name"))?;
    Ok(bundle.join("Contents").join("x86_64-win").join(name))
}

/// `exe` must be an x86-64 DLL in the 64-bit PE format. Nothing is loaded.
pub(super) fn check_file(exe: &Path) -> io::Result<()> {
    let mut head = Vec::with_capacity(4096);
    std::fs::File::open(exe)?
        .take(4096)
        .read_to_end(&mut head)?;
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?))
    };
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?))
    };
    let ok = (|| -> Option<bool> {
        if head.get(..2)? != b"MZ" {
            return Some(false);
        }
        let pe = usize::try_from(u32_at(0x3c)?).ok()?;
        if head.get(pe..pe + 4)? != b"PE\0\0" {
            return Some(false);
        }
        let machine = u16_at(pe + 4)?;
        let characteristics = u16_at(pe + 22)?;
        let magic = u16_at(pe + 24)?;
        Some(
            (cfg!(mutant_pe_any_machine) || machine == 0x8664)
                && (cfg!(mutant_pe_any_type) || characteristics & 0x2000 != 0)
                && magic == 0x20b,
        )
    })()
    .unwrap_or(false);
    if !ok {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an x86-64 DLL in the 64-bit PE format; nothing loaded",
        ));
    }
    Ok(())
}

/// Loads `binary` and finds its `clap_entry`. On an error nothing stays loaded.
pub(super) fn open(binary: &Path) -> Result<(Handle, *const c_void), crate::Error> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };
    let wide: Vec<u16> = binary
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 path inside the checked bundle.
    let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
    if h.is_null() {
        return Err(crate::Error::from(format!(
            "LoadLibraryExW failed for {}",
            binary.display()
        )));
    }
    // SAFETY: `h` is a live module handle and `c"clap_entry"` is NUL-terminated ASCII.
    let sym = unsafe { GetProcAddress(h, c"clap_entry".as_ptr().cast()) };
    let Some(sym) = sym else {
        // SAFETY: freeing `h` opened above on missing symbol.
        unsafe {
            FreeLibrary(h);
        }
        return Err(crate::Error::from("missing clap_entry symbol"));
    };
    Ok((h, sym as usize as *const c_void))
}

/// Gives a loaded library back.
///
/// # Safety
/// `handle` came from [`open`], is closed once, and nothing of the library is used afterwards.
pub(super) unsafe fn close(handle: Handle) {
    // SAFETY: the caller's.
    unsafe {
        FreeLibrary(handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program is no plugin although its machine and format fit; a library of the system is one by its header.
    /// Mutation `mutant_pe_any_type` fails it.
    #[test]
    fn a_library_passes_and_a_program_or_another_file_does_not() {
        let system = std::env::var_os("SystemRoot").expect("a Windows folder");
        check_file(&Path::new(&system).join("System32").join("kernel32.dll")).expect("a library");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        for file in [std::env::current_exe().expect("this program"), source] {
            let why = check_file(&file).expect_err("refused");
            assert_eq!(why.kind(), io::ErrorKind::InvalidData, "{}", file.display());
        }
    }
}
