//! Everything that differs between operating systems.

pub mod files;
pub mod fonts;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod instance;
pub mod keyboard;
pub mod paths;
#[cfg(any(target_os = "android", target_os = "ios"))]
pub mod phone;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod programs;
pub mod rights;
pub mod security_key;
pub mod shell;
pub mod verify;
#[cfg(windows)]
pub mod video;
pub mod viewer;
pub mod window;
