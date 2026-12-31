//! The CLAP loader on Linux: the bundle's `x86_64-linux` folder and the ELF header.
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) use super::unix::{Handle, close, open};

/// The executable of the bundle folder `bundle`.
pub(super) fn bundle_executable(bundle: &Path) -> Result<PathBuf, crate::Error> {
    let stem = bundle
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| crate::Error::from("CLAP bundle has no executable name"))?;
    let dir = bundle.join("Contents/x86_64-linux");
    let so = dir.join(format!("{stem}.so"));
    if so.is_file() {
        Ok(so)
    } else {
        Ok(dir.join(stem))
    }
}

/// `exe` must be a little-endian x86-64 ELF shared object. Nothing is loaded.
pub(super) fn check_file(exe: &Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(if cfg!(mutant_elf_check_any_file) {
            0
        } else {
            libc::O_NONBLOCK
        })
        .open(exe)?;
    if !cfg!(mutant_elf_check_any_file) && !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the executable is not a regular file; nothing read",
        ));
    }
    let mut head = [0u8; 20];
    file.read_exact(&mut head)?;
    let e_type = u16::from_le_bytes([head[16], head[17]]);
    let e_machine = u16::from_le_bytes([head[18], head[19]]);
    let ok = head[..7] == *b"\x7fELF\x02\x01\x01"
        && (cfg!(mutant_elf_any_type) || e_type == 3)
        && (cfg!(mutant_elf_any_machine) || e_machine == 62);
    if !ok {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a little-endian x86-64 ELF shared object; nothing loaded",
        ));
    }
    Ok(())
}
