//! The CLAP loader on macOS: the bundle's one file in `Contents/MacOS`.
use std::io;
use std::path::{Path, PathBuf};

pub(super) use super::unix::{Handle, close, open};

/// The executable of the bundle folder `bundle`.
pub(super) fn bundle_executable(bundle: &Path) -> Result<PathBuf, crate::Error> {
    let dir = bundle.join("Contents/MacOS");
    let files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| crate::Error::from(format!("{}: {e}", dir.display())))?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    match files.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(crate::Error::from(format!(
            "{}: {} executables, not one",
            dir.display(),
            files.len()
        ))),
    }
}

/// Refused here: `summoner-probe` reads the Mach-O slices. Nothing is loaded.
pub(super) fn check_file(_exe: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "macOS checks Mach-O headers in summoner-probe::macho",
    ))
}
