//! The operating system's protected storage.

use std::path::Path;

use super::{SecretError, SecretStore};

#[cfg(windows)]
#[path = "dpapi.rs"]
mod platform;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "keyring.rs"]
mod platform;

/// Opens the store that belongs to this system. `directory` is used only where
/// the system protects data without keeping it, as DPAPI does.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn open(directory: &Path) -> Result<Box<dyn SecretStore>, SecretError> {
    platform::open(directory)
}

/// Other systems have no secure store yet, and plain text is never a fallback.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn open(_directory: &Path) -> Result<Box<dyn SecretStore>, SecretError> {
    Err(SecretError::Unavailable("this system is not supported yet".to_owned()))
}
