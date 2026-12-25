//! Everything that differs between operating systems.

pub mod files;
pub mod fonts;
pub mod instance;
pub mod keyboard;
pub mod paths;
pub mod rights;
pub mod security_key;
pub mod shell;
pub mod verify;
#[cfg(windows)]
pub mod video;
pub mod viewer;
pub mod window;
