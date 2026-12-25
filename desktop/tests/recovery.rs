//! What happens when the library file is lost or damaged, and when two copies
//! of the app want it at once.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use runedesk::librarian::{self, Desk, Notice};
use runedesk::model::{SessionDraft, SessionFields};
use runedesk::platform::paths::AppPaths;
use runedesk::store::{Backup, Library, Store, StoreError, backups};
use runedesk::vault::SecretError;

const DAY: i64 = 24 * 60 * 60 * 1000;

fn profile(name: &str) -> SessionFields {
    let fields = SessionDraft::new().fields;
    SessionFields { name: name.into(), host: format!("{name}.example"), ..fields }
}

/// A folder with a library that has one session and one backup per day.
struct Folder(tempfile::TempDir);

impl Folder {
    fn with_backups(days: i64) -> Self {
        let folder = Self(tempfile::tempdir().unwrap());
        let mut store = folder.store();
        store.create_session(profile("build"), 0).unwrap();
        for day in 1..=days {
            store.back_up_daily(day * DAY).unwrap();
        }
        folder
    }

    fn database(&self) -> PathBuf {
        self.0.path().join("runedesk.sqlite3")
    }

    fn store(&self) -> Store {
        Store::open(&self.database(), 0).unwrap()
    }

    fn backups(&self) -> Vec<Backup> {
        backups(&self.database()).unwrap()
    }

    /// Changes the file without the app's own checks.
    fn tamper(&self, sql: &str) {
        rusqlite::Connection::open(self.database()).unwrap().execute_batch(sql).unwrap();
    }

    fn start(&self, day: i64) -> Running {
        Running::start(self.0.path(), day)
    }
}

/// A running copy of the app's library thread.
struct Running {
    desk: Desk,
    notices: mpsc::Receiver<Notice>,
}

impl Running {
    fn start(directory: &Path, day: i64) -> Self {
        let (sender, notices) = mpsc::channel();
        // The test may stop listening before the thread is done.
        let notify = move |notice| drop(sender.send(notice));
        let paths = AppPaths::at(directory.to_owned());
        let secrets = |_: &Path| Err(SecretError::Unavailable("no keyring".into()));
        let (desk, _) = librarian::start(paths, secrets, move || day * DAY, notify).unwrap();
        Self { desk, notices }
    }

    fn next(&self) -> Notice {
        self.notices.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    #[track_caller]
    fn library(&self) -> std::sync::Arc<Library> {
        match self.next() {
            Notice::Library(library, _) => library,
            other => panic!("expected the library, got {other:?}"),
        }
    }

    #[track_caller]
    fn problem(&self) -> (String, Vec<Backup>) {
        match self.next() {
            Notice::Unavailable { reason, backups } => (reason, backups),
            other => panic!("expected a problem, got {other:?}"),
        }
    }

    /// Closes this copy and waits until it is gone.
    fn close(self) {
        drop(self.desk);
        while self.notices.recv().is_ok() {}
    }
}

#[test]
fn a_lost_library_offers_its_backups_instead_of_starting_over() {
    for is_missing in [true, false] {
        let folder = Folder::with_backups(1);
        if is_missing {
            fs::remove_file(folder.database()).unwrap();
        } else {
            fs::write(folder.database(), b"").unwrap();
        }

        let running = folder.start(2);
        let (reason, offered) = running.problem();
        assert!(reason.contains(if is_missing { "missing" } else { "empty" }), "{reason}");
        assert_eq!(offered, folder.backups());
        assert_eq!(folder.database().exists(), !is_missing, "looking for it creates nothing");

        running.desk.reopen(Some(offered[0].clone()));
        assert_eq!(running.library().sessions[0].fields.name, "build");
    }
}

#[test]
fn the_first_start_needs_no_backup_and_an_empty_library_makes_none() {
    let folder = Folder(tempfile::tempdir().unwrap());
    let running = folder.start(1);
    assert!(running.library().is_empty());
    running.close();
    assert_eq!(folder.backups(), []);
}

#[test]
fn a_library_that_cannot_be_read_never_pushes_out_good_backups() {
    let damages = [
        "UPDATE sessions SET tags = 'no longer JSON'",
        // One flipped bit is enough to make text invalid.
        "UPDATE sessions SET name = CAST(X'6275FF6C64' AS TEXT)",
    ];
    for damage in damages {
        let folder = Folder::with_backups(5);
        let good = folder.backups();
        folder.tamper(damage);
        for day in 6..=11 {
            let running = folder.start(day);
            assert_eq!(running.problem().1, good, "{damage}");
            running.close();
        }
        assert_eq!(folder.backups(), good);
    }
}

#[test]
fn a_backup_that_cannot_be_made_is_reported_but_keeps_nobody_out() {
    let folder = Folder::with_backups(0);
    fs::write(folder.0.path().join("backups"), "a file where the folder should be").unwrap();
    let running = folder.start(1);
    assert_eq!(running.library().sessions.len(), 1);
    let Notice::Failed(reason) = running.next() else { panic!("nobody was told") };
    assert!(reason.contains("backup"), "{reason}");
}

#[test]
fn a_second_copy_waits_for_the_first_to_close() {
    let folder = Folder::with_backups(1);
    let first = folder.start(1);
    first.library();
    let second = folder.start(1);
    let (reason, offered) = second.problem();
    assert!(reason.contains("already open"), "{reason}");
    assert_eq!(offered, [], "there is nothing to repair");

    drop(first);
    second.desk.reopen(None);
    assert_eq!(second.library().sessions.len(), 1);
}

#[test]
fn going_back_to_an_older_version_offers_the_library_from_before_the_update() {
    let folder = Folder::with_backups(1);
    let from_before = folder.backups();
    folder.tamper("PRAGMA user_version = 1000");
    // The newer version was used for a day, and made a backup that is as new as itself.
    let newer = folder.0.path().join(format!("backups/runedesk-{}.sqlite3", 2 * DAY));
    fs::copy(folder.database(), newer).unwrap();

    let running = folder.start(2);
    let (reason, offered) = running.problem();
    assert!(reason.contains("newer RuneDesk"), "{reason}");
    assert_eq!(offered, from_before, "only what this version can open");

    running.desk.reopen(Some(offered[0].clone()));
    assert_eq!(running.library().sessions.len(), 1);
    let kept = folder.0.path().join(format!("runedesk-replaced-{}.sqlite3", 2 * DAY));
    assert!(kept.exists(), "the newer library waits for a newer version");
}

#[test]
fn a_failing_disk_counts_as_damage_without_saying_so() {
    let failure = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR_READ);
    let error = StoreError::from(rusqlite::Error::SqliteFailure(failure, None));
    assert!(error.is_repairable() && !error.to_string().contains("damaged"), "{error}");
}
