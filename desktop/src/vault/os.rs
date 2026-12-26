//! The operating system's protected storage.

use std::path::Path;

use super::{SecretError, SecretStore};

#[cfg(windows)]
#[path = "dpapi.rs"]
mod platform;
#[cfg(not(windows))]
#[path = "keyring.rs"]
mod platform;

/// Opens the store that belongs to this system. `directory` is used only where
/// the system protects data without keeping it, as DPAPI does.
pub fn open(directory: &Path) -> Result<Box<dyn SecretStore>, SecretError> {
    platform::open(directory)
}
