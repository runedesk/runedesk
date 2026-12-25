//! Who may use a file on this computer.

use std::io;
use std::path::Path;

/// Gives a file the rights of another one that it is going to replace. There is
/// nothing to do if there is no such file yet.
#[cfg(unix)]
pub fn copy(from: &Path, to: &Path) -> io::Result<()> {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    match fs::metadata(from) {
        // Not whose rights a program runs with. This is another program now.
        Ok(about) => {
            let mode = about.permissions().mode() & 0o777;
            fs::set_permissions(to, Permissions::from_mode(mode))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Gives a file the rights of another one that it is going to replace. There is
/// nothing to do if there is no such file yet.
#[cfg(windows)]
pub fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if !from.exists() {
        return Ok(());
    }
    let Some(rights) = windows_rights::of(from)? else { return Ok(()) };
    // Both got them from their folder, unless someone changed them since. Not
    // every drive lets people set rights, so it only happens if it has to.
    if windows_rights::of(to)?.as_ref() == Some(&rights) {
        return Ok(());
    }
    windows_rights::set(to, rights)
}

#[cfg(windows)]
mod windows_rights {
    use std::io;
    use std::path::Path;

    use windows::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED};
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetFileSecurityW, PSECURITY_DESCRIPTOR, SetFileSecurityW,
    };
    use windows::core::HSTRING;

    /// A security descriptor. It has to start where a number of this size may.
    type Rights = Vec<u64>;

    /// `None` on a drive that knows no rights.
    pub fn of(file: &Path) -> io::Result<Option<Rights>> {
        let file = HSTRING::from(file);
        let what = DACL_SECURITY_INFORMATION.0;
        let mut bytes = 0;
        // This only tells how much room it takes.
        // SAFETY: The path ends in a zero, and `bytes` outlives the call.
        let _ = unsafe { GetFileSecurityW(&file, what, None, 0, &mut bytes) };
        let mut rights: Rights = vec![0; (bytes as usize).div_ceil(size_of::<u64>())];
        let place = PSECURITY_DESCRIPTOR(rights.as_mut_ptr().cast());
        // SAFETY: There are at least `bytes` bytes at `place`.
        let read = unsafe { GetFileSecurityW(&file, what, Some(place), bytes, &mut bytes) };
        match read.ok() {
            Ok(()) => Ok(Some(rights)),
            Err(error)
                if [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED]
                    .iter()
                    .any(|unknown| unknown.to_hresult() == error.code()) =>
            {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn set(file: &Path, mut rights: Rights) -> io::Result<()> {
        let place = PSECURITY_DESCRIPTOR(rights.as_mut_ptr().cast());
        // SAFETY: Windows wrote these rights itself, and they outlive the call.
        let set =
            unsafe { SetFileSecurityW(&HSTRING::from(file), DACL_SECURITY_INFORMATION, place) };
        Ok(set.ok()?)
    }
}
