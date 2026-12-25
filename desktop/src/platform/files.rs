//! The system's own file pickers.

use std::path::PathBuf;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

/// What someone is choosing a file or a folder for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    KeyFile,
    LegacyProfile,
    SshConfig,
    KnownHosts,
    /// This one is a folder.
    SharedFolder,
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

/// Asks for a file that goes to a server or comes from one. Works like [`pick`].
pub fn pick_local<W: HasWindowHandle + HasDisplayHandle>(
    window: &W,
    which: Local,
    answer: Box<dyn FnOnce(Option<PathBuf>) + Send>,
) {
    let dialog = rfd::FileDialog::new().set_parent(window);
    std::thread::spawn(move || {
        answer(match which {
            Local::Existing => dialog.set_title("Choose a file to upload").pick_file(),
            Local::New(name) => {
                dialog.set_title("Save the file as").set_file_name(name).save_file()
            }
        });
    });
}

/// Opens a picker in front of the window and reports the choice, or `None`
/// when it was canceled. Returns at once.
pub fn pick<W: HasWindowHandle + HasDisplayHandle>(
    window: &W,
    what: Pick,
    answer: impl FnOnce(Option<PathBuf>) + Send + 'static,
) {
    let title = match what {
        Pick::KeyFile => "Choose a private key",
        Pick::LegacyProfile => "Choose a RuneDesk 0.1 profile",
        Pick::SshConfig => "Choose an SSH config file",
        Pick::KnownHosts => "Choose a known_hosts file",
        Pick::SharedFolder => "Choose a folder to share with the remote desktop",
    };
    let mut dialog = rfd::FileDialog::new().set_title(title).set_parent(window);
    match what {
        Pick::LegacyProfile => dialog = dialog.add_filter("RuneDesk profile", &["json"]),
        Pick::KeyFile | Pick::SshConfig | Pick::KnownHosts => {
            if let Some(ssh) = super::paths::home().map(|home| home.join(".ssh")) {
                dialog = dialog.set_directory(ssh);
            }
        }
        Pick::SharedFolder => {}
    }
    // The picker waits for the person, so it gets a thread of its own.
    std::thread::spawn(move || {
        answer(match what {
            Pick::SharedFolder => dialog.pick_folder(),
            _ => dialog.pick_file(),
        });
    });
}
