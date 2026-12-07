//! Operating-system services. Each platform module provides the same functions.

use std::path::PathBuf;

/// A drive or folder offered on the Disk space screen.
#[derive(Clone, Debug)]
pub struct Location {
    pub label: String,
    pub path: PathBuf,
    pub total: u64,
    pub free: u64,
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use self::macos::*;

/// Where RustSweep keeps its own files. `RUSTSWEEP_DATA_DIR` overrides it (used by tests).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUSTSWEEP_DATA_DIR") {
        return PathBuf::from(dir);
    }
    default_data_dir()
}
