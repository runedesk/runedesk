//! Where RuneDesk keeps its files, and where the Electron version kept its own.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The native app's private files. Separate from the Electron profile, which
/// stays untouched so people can go back to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    /// The signed-in person's own folder.
    pub fn for_user() -> io::Result<Self> {
        let data = data_home().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "this account has no local data folder")
        })?;
        Ok(Self::at(data.join(APP_FOLDER).join("native")))
    }

    /// Any folder. Tests use a temporary one.
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }

    /// Creates the folder, readable only by its owner.
    pub fn prepare(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        restrict_to_owner(&self.root)
    }

    /// The folder with everything in it.
    pub fn folder(&self) -> &Path {
        &self.root
    }

    pub fn database(&self) -> PathBuf {
        self.root.join("runedesk.sqlite3")
    }

    pub fn vault(&self) -> PathBuf {
        self.root.join("vault")
    }

    /// Where a second start finds the first.
    pub fn instance(&self) -> PathBuf {
        self.root.join("instance")
    }

    /// Where in the program something went wrong, one line each.
    pub fn crashes(&self) -> PathBuf {
        self.root.join("crashes.txt")
    }
}

/// Every Electron profile found in the usual places. More than one means the
/// person has to choose.
pub fn legacy_profiles() -> Vec<PathBuf> {
    config_home().map(|config| legacy_profiles_in(&config)).unwrap_or_default()
}

fn legacy_profiles_in(config: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in ["RuneDesk", "runedesk"] {
        let file = config.join(folder).join("runedesk.json");
        // Where case does not matter both names are the same file.
        let same = |seen: &PathBuf| same_file(seen, &file);
        if file.is_file() && !found.iter().any(same) {
            found.push(file);
        }
    }
    found
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

pub fn home() -> Option<PathBuf> {
    let home = std::env::home_dir().filter(|home| home.is_absolute())?;
    // Programs cannot put anything of their own next to this folder.
    Some(if cfg!(target_os = "ios") { home.join("Library") } else { home })
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute())
}

#[cfg(windows)]
const APP_FOLDER: &str = "RuneDesk";
#[cfg(not(windows))]
const APP_FOLDER: &str = "runedesk";

#[cfg(windows)]
fn data_home() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
}

#[cfg(windows)]
fn config_home() -> Option<PathBuf> {
    absolute("APPDATA")
}

#[cfg(target_os = "macos")]
fn data_home() -> Option<PathBuf> {
    Some(home()?.join("Library/Application Support"))
}

#[cfg(target_os = "ios")]
fn data_home() -> Option<PathBuf> {
    Some(home()?.join("Application Support"))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn config_home() -> Option<PathBuf> {
    data_home()
}

#[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
fn data_home() -> Option<PathBuf> {
    absolute("XDG_DATA_HOME").or_else(|| Some(home()?.join(".local/share")))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
fn config_home() -> Option<PathBuf> {
    absolute("XDG_CONFIG_HOME").or_else(|| Some(home()?.join(".config")))
}

#[cfg(unix)]
pub(crate) fn restrict_to_owner(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
}

/// Replaces inherited access with the current user and the system account.
#[cfg(windows)]
pub(crate) fn restrict_to_owner(directory: &Path) -> io::Result<()> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        SetFileSecurityW,
    };
    use windows::core::HSTRING;

    let sid = current_user_sid()?;
    let access = HSTRING::from(format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)"));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the strings outlive the calls, and the descriptor the system
    // allocates is freed exactly once after its only use.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &access,
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let applied = SetFileSecurityW(
            &HSTRING::from(directory),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        );
        LocalFree(Some(HLOCAL(descriptor.0)));
        applied.ok()?;
    }
    Ok(())
}

#[cfg(windows)]
fn current_user_sid() -> io::Result<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PWSTR;

    // SAFETY: the token handle is closed on every path, the buffer is aligned
    // for TOKEN_USER and as large as the system asked for, and the string the
    // system allocates is copied before it is freed.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut size = 0;
        // The first call only reports the size, so its error is expected.
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        let mut buffer = vec![0_u64; (size as usize).div_ceil(8)];
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        );
        let _ = CloseHandle(token);
        read?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid.map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_each_electron_profile_once() {
        let config = tempfile::tempdir().unwrap();
        assert!(legacy_profiles_in(config.path()).is_empty());
        let folder = config.path().join("RuneDesk");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("runedesk.json"), "{}").unwrap();
        assert_eq!(legacy_profiles_in(config.path()), [folder.join("runedesk.json")]);
    }

    #[test]
    fn the_private_folder_stays_usable_by_its_owner() {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths::at(directory.path().join("RuneDesk").join("native"));
        paths.prepare().unwrap();
        paths.prepare().unwrap();
        fs::write(paths.database(), "x").unwrap();
        assert_eq!(fs::read(paths.database()).unwrap(), b"x");
    }

    #[cfg(unix)]
    #[test]
    fn the_private_folder_is_closed_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("native");
        AppPaths::at(root.clone()).prepare().unwrap();
        assert_eq!(fs::metadata(root).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[cfg(windows)]
    #[test]
    fn the_private_folder_is_closed_to_others() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("native");
        AppPaths::at(root.clone()).prepare().unwrap();
        let listing = std::process::Command::new("icacls").arg(&root).output().unwrap();
        let listing = String::from_utf8_lossy(&listing.stdout).into_owned();
        let entries = listing.matches("(F)").count();
        assert_eq!(entries, 2, "only the user and SYSTEM may have access:\n{listing}");
        assert!(!listing.contains("(I)"), "nothing may be inherited:\n{listing}");
    }
}
