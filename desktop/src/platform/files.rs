//! The system's own file pickers.

#[cfg(any(target_os = "android", target_os = "ios", test))]
use std::path::Path;
use std::path::PathBuf;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

#[cfg(any(target_os = "android", target_os = "ios"))]
pub use super::phone::{pick, pick_local};

/// What someone is choosing a file or a folder for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    KeyFile,
    LegacyProfile,
    SshConfig,
    KnownHosts,
    SharedFolder,
    WorkingDirectory,
}

/// Which way a file goes that someone chooses here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Local {
    /// One that is already there.
    Existing,
    /// A new one that starts out with this name. The picker itself asks before
    /// it takes the place of another.
    New(String),
}

/// Hears of the choice, or `None` when it was canceled.
pub type Answer = Box<dyn FnOnce(Option<PathBuf>) + Send>;

/// Asks for a file that goes to a server or comes from one. Works like [`pick`].
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn pick_local<W: HasWindowHandle + HasDisplayHandle>(
    window: Option<&W>,
    which: Local,
    answer: Answer,
) {
    // eframe only gives us a native handle for the main window.
    let mut dialog = rfd::FileDialog::new();
    if let Some(window) = window {
        dialog = dialog.set_parent(window);
    }
    std::thread::spawn(move || {
        answer(match which {
            Local::Existing => dialog.set_title("Choose a file to upload").pick_file(),
            Local::New(name) => {
                dialog.set_title("Save the file as").set_file_name(name).save_file()
            }
        });
    });
}

/// Opens a picker in front of the window and reports the choice. Returns at once.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn pick<W: HasWindowHandle + HasDisplayHandle>(window: &W, what: Pick, answer: Answer) {
    let title = match what {
        Pick::KeyFile => "Choose a private key",
        Pick::LegacyProfile => "Choose a RuneDesk 0.1 profile",
        Pick::SshConfig => "Choose an SSH config file",
        Pick::KnownHosts => "Choose a known_hosts file",
        Pick::SharedFolder => "Choose a folder to share with the remote desktop",
        Pick::WorkingDirectory => "Choose a folder to start in",
    };
    let mut dialog = rfd::FileDialog::new().set_title(title).set_parent(window);
    match what {
        Pick::LegacyProfile => dialog = dialog.add_filter("RuneDesk profile", &["json"]),
        Pick::KeyFile | Pick::SshConfig | Pick::KnownHosts => {
            if let Some(ssh) = super::paths::home().map(|home| home.join(".ssh")) {
                dialog = dialog.set_directory(ssh);
            }
        }
        Pick::SharedFolder | Pick::WorkingDirectory => {}
    }
    // The picker waits for the person, so it gets a thread of its own.
    std::thread::spawn(move || {
        answer(match what {
            Pick::SharedFolder | Pick::WorkingDirectory => dialog.pick_folder(),
            _ => dialog.pick_file(),
        });
    });
}

/// A path in this folder at which there is nothing yet, with a name as close to this one
/// as possible.
#[cfg(any(target_os = "android", target_os = "ios", test))]
pub(super) fn free(folder: &Path, name: &str) -> PathBuf {
    // It comes from a server, or from another program.
    let name = name.replace(['/', '\0'], "_");
    let name = if matches!(name.as_str(), "" | "." | "..") { "file" } else { &name };
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let end = path.extension().map(|end| format!(".{}", end.to_string_lossy()));
    let end = end.unwrap_or_default();
    std::iter::once(name.to_owned())
        .chain((2..).map(|number| format!("{stem} ({number}){end}")))
        .map(|name| folder.join(name))
        .find(|path| !path.exists())
        .expect("there is no end to the numbers")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_never_takes_the_place_of_another() {
        let folder = tempfile::tempdir().unwrap();
        let next = |name: &str| {
            let path = free(folder.path(), name);
            std::fs::write(&path, "x").unwrap();
            path.strip_prefix(folder.path()).unwrap().to_str().unwrap().to_owned()
        };
        assert_eq!(next("notes.txt"), "notes.txt");
        assert_eq!(next("notes.txt"), "notes (2).txt");
        assert_eq!(next("notes.txt"), "notes (3).txt");
        assert_eq!(next("id_ed25519"), "id_ed25519");
        assert_eq!(next("id_ed25519"), "id_ed25519 (2)");
    }

    #[test]
    fn a_new_file_stays_in_its_folder_whatever_a_server_calls_it() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["../out", "/etc/passwd", "..", ".", ""] {
            let path = free(folder.path(), name);
            assert_eq!(path.parent(), Some(folder.path()), "{name}");
            assert!(path.file_name().is_some(), "{name}");
        }
    }
}
