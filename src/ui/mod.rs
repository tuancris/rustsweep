//! Native user interfaces: Win32 on Windows, AppKit on macOS.

#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub use win32::run;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::run;
