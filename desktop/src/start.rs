//! What starts and ends RuneDesk on every system, around the window.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::connector::connector;
use crate::librarian::{self, Desk, OpenVault};
use crate::model::Millis;
use crate::platform::files::{pick, pick_local};
use crate::platform::fonts;
use crate::platform::keyboard::{RawKeys, lock_keys};
use crate::platform::paths::{self, AppPaths};
use crate::platform::security_key;
use crate::platform::verify::{can_verify, verify};
use crate::platform::viewer;
use crate::platform::window::ParentWindow;
use crate::runtime::{Connections, Mailbox};
use crate::ui::{Event, Now, Services};
use crate::updates::{Aftermath, Releases};
use crate::vault;

/// How long the program may go on after its window closed, to save the last
/// changes and to say goodbye to servers.
const SHUTDOWN: Duration = Duration::from_secs(5);

/// Closes once the library thread that holds it has saved everything.
type Saving = mpsc::Sender<()>;

/// Waits for the library first. It is done when nobody can send it work any
/// more, which includes the connections that are still closing.
pub fn shut_down(saved: &mpsc::Receiver<()>, runtime: tokio::runtime::Runtime) {
    let deadline = Instant::now() + SHUTDOWN;
    // Nothing is ever sent. This ends when the library thread does.
    let _ = saved.recv_timeout(SHUTDOWN);
    runtime.shutdown_timeout(deadline.saturating_duration_since(Instant::now()));
}

/// Starts everything that the window needs.
pub fn services(
    paths: AppPaths,
    runtime: tokio::runtime::Handle,
    context: &eframe::CreationContext,
    saving: Saving,
    raw_keys: RawKeys,
    aftermath: Aftermath,
) -> std::io::Result<Services> {
    let (mailbox, inbox) = Mailbox::new(context.egui_ctx.clone());
    let data = paths.folder().to_owned();
    let desk = start_library(paths, vault::open_os_store, mailbox.clone(), saving)?;
    let events = mailbox.clone();
    let security_keys = security_key::system(ParentWindow::of(context));
    let home = paths::home();
    let connector = connector(
        desk.clone(),
        security_keys.sign.clone(),
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        local_paths(home.clone()),
        move |connection, progress| {
            events.send(Event::Connection(connection, progress));
        },
    );
    let connections = Connections::new(runtime.clone(), connector);
    Ok(Services {
        desk,
        connections,
        runtime,
        mailbox,
        inbox,
        clock: Box::new(|| Now { instant: Instant::now(), millis: millis() }),
        zone: jiff::tz::TimeZone::system(),
        verify,
        can_verify,
        security_keys,
        pick: Box::new(pick),
        pick_local: Box::new(pick_local),
        raw_keys,
        lock_keys,
        open_viewer: Box::new(viewer::open),
        updates: Arc::new(Releases::published()),
        find_fonts: fonts::find,
        aftermath,
        // Without one, `~` stays as typed and fails with the path in the message.
        home: home.unwrap_or_default(),
        data,
        legacy_profiles: paths::legacy_profiles(),
    })
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn local_paths(home: Option<std::path::PathBuf>) -> crate::connector::LocalPaths {
    use std::env::{split_paths, var_os};
    use std::path::PathBuf;

    let mut paths = crate::connector::LocalPaths::new(home);
    let path = var_os("PATH").unwrap_or_default();
    paths.search = split_paths(&path).filter(|p| p.is_absolute()).collect();
    paths.codex_home = var_os("CODEX_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    #[cfg(unix)]
    {
        paths.extra.push("/usr/local/bin".into());
        #[cfg(target_os = "macos")]
        paths.extra.push("/opt/homebrew/bin".into());
    }
    #[cfg(windows)]
    {
        paths.bash = var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
        paths.programs = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(|name| {
                let path = PathBuf::from(var_os(name)?);
                Some(if name == "LOCALAPPDATA" { path.join("Programs") } else { path })
            })
            .collect();
    }
    paths
}

fn start_library(
    paths: AppPaths,
    open_vault: OpenVault,
    mailbox: Mailbox<Event>,
    saving: Saving,
) -> std::io::Result<Desk> {
    let notify = move |notice| {
        // Goes away together with the thread that owns this closure.
        let _held = &saving;
        mailbox.send(Event::Library(notice));
    };
    let (desk, _) = librarian::start(paths, open_vault, millis, notify)?;
    Ok(desk)
}

fn millis() -> Millis {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Millis::try_from(since.as_millis()).unwrap_or(Millis::MAX)
}

#[cfg(test)]
mod tests {
    use crate::librarian::{Request, SecretChange};
    use crate::model::SessionDraft;
    use crate::store::{SecretRef, Store};
    use crate::vault::{Secret, SecretError, SecretStore};

    use super::*;

    /// A keyring that takes its time.
    struct Slow;

    impl SecretStore for Slow {
        fn put(&self, _: &SecretRef, _: &Secret) -> Result<(), SecretError> {
            std::thread::sleep(Duration::from_millis(300));
            Ok(())
        }

        fn read(&self, _: &SecretRef) -> Result<Secret, SecretError> {
            Ok(Secret::new("synthetic".to_owned()))
        }

        fn delete(&self, _: &SecretRef) -> Result<(), SecretError> {
            Ok(())
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
    }

    /// In the order of `main`: the window goes away, and with it the last
    /// sender of requests. Then the program ends.
    #[test]
    fn the_last_save_is_finished_after_the_window_closed() {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths::at(directory.path().to_owned());
        let runtime = runtime();
        let (mailbox, inbox) = Mailbox::new(eframe::egui::Context::default());
        let (saving, saved) = mpsc::channel();
        let desk = start_library(paths.clone(), |_| Ok(Box::new(Slow)), mailbox, saving).unwrap();
        let mut fields = SessionDraft::new().fields;
        (fields.name, fields.host) = ("last".to_owned(), "last.example".to_owned());
        desk.send(Request::SaveSession {
            id: None,
            fields: Box::new(fields),
            password: SecretChange::Set(Secret::new("synthetic".to_owned())),
            passphrase: SecretChange::Keep,
            connect: false,
        });
        drop((desk, inbox));
        shut_down(&saved, runtime);

        let library = Store::open(&paths.database(), millis()).unwrap().load().unwrap();
        assert!(library.sessions.iter().any(|session| session.fields.name == "last"));
        assert_eq!(library.secrets.len(), 1, "the password is saved too");
    }
}
