//! What decodes H.264, which remote desktops use for pictures that move.

use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::w;

/// Whether this Windows has Media Foundation. The N editions lack it until somebody adds it.
///
/// `build.rs` has its library loaded at the first use, so RuneDesk starts without it. But that
/// use would then end the program, so nothing may go there before this said yes.
pub fn has_media_foundation() -> bool {
    // SAFETY: a library of the system, which stays loaded.
    unsafe { LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok()
}
