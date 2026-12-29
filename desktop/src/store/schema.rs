//! Opening, upgrading, backing up and recovering the native database file.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use super::StoreError;
use crate::model::Millis;

/// Ordered schema steps. `PRAGMA user_version` counts how many have been applied,
/// so released entries are never edited, only appended to.
pub(super) const MIGRATIONS: &[&str] = &[
    r"
CREATE TABLE credentials (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL,
    kind                TEXT NOT NULL CHECK (kind IN ('password', 'key', 'windows', 'token')),
    identifier          TEXT,
    notes               TEXT,
    favorite            INTEGER NOT NULL,
    last_used_at        INTEGER,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    legacy_keychain_ref TEXT
) STRICT;

CREATE TABLE sessions (
    id                    TEXT PRIMARY KEY,
    position              INTEGER NOT NULL,
    name                  TEXT NOT NULL,
    protocol              TEXT NOT NULL CHECK (protocol IN ('SSH', 'RDP', 'SFTP')),
    host                  TEXT NOT NULL,
    port                  INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username              TEXT,
    auth_method           TEXT NOT NULL CHECK (auth_method IN ('password', 'key', 'credential')),
    credential_id         TEXT REFERENCES credentials (id),
    missing_credential_id TEXT,
    group_name            TEXT,
    tags                  TEXT NOT NULL,
    notes                 TEXT,
    favorite              INTEGER NOT NULL,
    last_used_at          INTEGER,
    created_at            INTEGER NOT NULL,
    updated_at            INTEGER NOT NULL,
    ssh_options           TEXT,
    rdp_options           TEXT
) STRICT;
CREATE INDEX sessions_by_credential ON sessions (credential_id);

CREATE TABLE settings (
    id    INTEGER PRIMARY KEY CHECK (id = 1),
    value TEXT NOT NULL
) STRICT;

CREATE TABLE known_hosts (
    host               TEXT NOT NULL,
    port               INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    algorithm          TEXT NOT NULL,
    public_key         TEXT,
    legacy_fingerprint TEXT,
    verified_at        INTEGER NOT NULL,
    PRIMARY KEY (host, port, algorithm),
    CHECK ((public_key IS NULL) <> (legacy_fingerprint IS NULL))
) STRICT;

CREATE TABLE secrets (
    owner_kind TEXT NOT NULL
        CHECK (owner_kind IN ('credential', 'session-password', 'session-passphrase')),
    owner_id   TEXT NOT NULL,
    reference  TEXT UNIQUE,
    PRIMARY KEY (owner_kind, owner_id)
) STRICT;

CREATE TABLE retired_secrets (
    reference TEXT PRIMARY KEY
) STRICT;

CREATE TABLE vault (
    id     INTEGER PRIMARY KEY CHECK (id = 1),
    locked INTEGER NOT NULL
) STRICT;

CREATE TABLE imports (
    source_digest TEXT PRIMARY KEY,
    completed_at  INTEGER NOT NULL,
    summary       TEXT NOT NULL
) STRICT;
",
    r"
CREATE TABLE passkeys (
    handle     BLOB PRIMARY KEY,
    name       TEXT NOT NULL,
    public_key BLOB NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
",
    r"
ALTER TABLE sessions ADD COLUMN forwards TEXT NOT NULL DEFAULT '[]';
",
    r"
ALTER TABLE vault RENAME COLUMN locked TO locks_app;
UPDATE vault SET locks_app = 0;
",
    r"
CREATE TABLE folders (
    name    TEXT PRIMARY KEY,
    is_open INTEGER NOT NULL
) STRICT;
INSERT INTO folders SELECT DISTINCT group_name, 1 FROM sessions WHERE group_name IS NOT NULL;
ALTER TABLE sessions ADD COLUMN folder TEXT
    REFERENCES folders (name) ON UPDATE CASCADE ON DELETE SET NULL;
UPDATE sessions SET folder = group_name;
ALTER TABLE sessions DROP COLUMN group_name;
CREATE INDEX sessions_by_folder ON sessions (folder);
",
    // SQLite cannot change a CHECK in place.
    r"
CREATE TABLE new_sessions (
    id                    TEXT PRIMARY KEY,
    position              INTEGER NOT NULL,
    name                  TEXT NOT NULL,
    protocol              TEXT NOT NULL CHECK (protocol IN ('SSH', 'RDP', 'SFTP', 'Local')),
    host                  TEXT NOT NULL,
    port                  INTEGER NOT NULL
        CHECK (port BETWEEN 1 AND 65535 OR protocol = 'Local'),
    username              TEXT,
    auth_method           TEXT NOT NULL CHECK (auth_method IN ('password', 'key', 'credential')),
    credential_id         TEXT REFERENCES credentials (id),
    missing_credential_id TEXT,
    folder                TEXT REFERENCES folders (name) ON UPDATE CASCADE ON DELETE SET NULL,
    tags                  TEXT NOT NULL,
    notes                 TEXT,
    favorite              INTEGER NOT NULL,
    last_used_at          INTEGER,
    created_at            INTEGER NOT NULL,
    updated_at            INTEGER NOT NULL,
    ssh_options           TEXT,
    rdp_options           TEXT,
    forwards              TEXT NOT NULL DEFAULT '[]',
    program               TEXT
) STRICT;
INSERT INTO new_sessions SELECT id, position, name, protocol, host, port, username, auth_method,
    credential_id, missing_credential_id, folder, tags, notes, favorite, last_used_at,
    created_at, updated_at, ssh_options, rdp_options, forwards, NULL FROM sessions;
DROP TABLE sessions;
ALTER TABLE new_sessions RENAME TO sessions;
CREATE INDEX sessions_by_credential ON sessions (credential_id);
CREATE INDEX sessions_by_folder ON sessions (folder);
",
    // One test build put a terminal on this computer into every library. A button opens it
    // now. One that somebody made their own stays.
    r"
DELETE FROM sessions WHERE id = 'local-terminal' AND name = 'Local terminal'
    AND program IS NULL AND notes IS NULL AND tags = '[]' AND favorite = 0;
",
    // Folders were sorted by name before. That is where their own order starts.
    r"
ALTER TABLE folders ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
UPDATE folders SET position = sorted.place FROM (
    SELECT name, row_number() OVER (ORDER BY name COLLATE NOCASE, name) AS place FROM folders
) AS sorted WHERE sorted.name = folders.name;
",
    // Checked at the end of a change, because an import brings sessions that name each other.
    r"
ALTER TABLE sessions ADD COLUMN through TEXT
    REFERENCES sessions (id) DEFERRABLE INITIALLY DEFERRED;
CREATE INDEX sessions_by_jump_host ON sessions (through);
",
    "ALTER TABLE sessions ADD COLUMN working_directory TEXT;",
];

const BACKUPS_KEPT: usize = 5;
const DAY: Millis = 24 * 60 * 60 * 1000;
/// How long another copy of the app may take to finish closing.
const CLAIM_WITHIN: Duration = Duration::from_secs(2);

/// Keeps other running copies away from this library until the returned file is
/// closed. Two copies would undo each other's changes.
pub fn claim(database: &Path) -> Result<File, StoreError> {
    let path = database.with_extension("lock");
    let failed = |source| StoreError::io(&path, source);
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(&path);
    let file = file.map_err(failed)?;
    let deadline = Instant::now() + CLAIM_WITHIN;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => return Err(StoreError::AlreadyOpen),
            Err(TryLockError::Error(source)) => return Err(failed(source)),
        }
    }
}

/// Opens the database, creating it only when nothing was ever saved here.
pub(super) fn open(
    path: &Path,
    migrations: &[&str],
    now: Millis,
) -> Result<Connection, StoreError> {
    let size = match fs::metadata(path) {
        Ok(file) => Some(file.len()),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(StoreError::io(path, error)),
    };
    // Checked before SQLite can create the file. Backups mean that there was a
    // library, and losing it must not look like a first start.
    let lost = match size {
        None => Some("it is missing"),
        Some(0) => Some("it is empty"),
        Some(_) => None,
    };
    if let Some(reason) = lost
        && !backups(path)?.is_empty()
    {
        return Err(StoreError::Damaged(reason.to_owned()));
    }
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if size.is_none() {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let mut connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "foreign_keys", true)?;

    if size.is_some() {
        check_integrity(&connection)?;
    }
    let version = user_version(&connection)?;
    if version > migrations.len() {
        return Err(StoreError::NewerVersion { found: version, supported: migrations.len() });
    }
    if version > 0 && version < migrations.len() {
        back_up(&connection, path, now)?;
    }
    apply(&mut connection, &migrations[version..], version)?;
    Ok(connection)
}

fn check_integrity(connection: &Connection) -> Result<(), StoreError> {
    let report: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if report == "ok" { Ok(()) } else { Err(StoreError::Damaged(report)) }
}

fn user_version(connection: &Connection) -> Result<usize, StoreError> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    usize::try_from(version).map_err(|_| StoreError::Damaged(format!("schema version {version}")))
}

fn apply(connection: &mut Connection, steps: &[&str], from: usize) -> Result<(), StoreError> {
    if steps.is_empty() {
        return Ok(());
    }
    let transaction = connection.transaction()?;
    for step in steps {
        transaction.execute_batch(step)?;
    }
    let version = i64::try_from(from + steps.len()).expect("migration count fits in i64");
    transaction.pragma_update(None, "user_version", version)?;
    transaction.commit()?;
    Ok(())
}

/// A consistent copy of the database. Backups hold metadata, never secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub path: PathBuf,
    pub taken_at: Millis,
}

fn backup_dir(database: &Path) -> PathBuf {
    database.with_file_name("backups")
}

/// Existing backups, newest first.
pub fn backups(database: &Path) -> Result<Vec<Backup>, StoreError> {
    let directory = backup_dir(database);
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(StoreError::io(&directory, error)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.map_err(|source| StoreError::io(&directory, source))?.path();
        let taken_at = path.file_name().and_then(|name| name.to_str()).and_then(|name| {
            name.strip_prefix("runedesk-")?.strip_suffix(".sqlite3")?.parse().ok()
        });
        if let Some(taken_at) = taken_at {
            found.push(Backup { path, taken_at });
        }
    }
    found.sort_by_key(|backup| std::cmp::Reverse(backup.taken_at));
    Ok(found)
}

/// The backups that this version can open, newest first. A damaged one is among them,
/// because only restoring it shows what is wrong.
pub fn usable_backups(database: &Path) -> Result<Vec<Backup>, StoreError> {
    let is_too_new = |backup: &Backup| {
        Connection::open_with_flags(&backup.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(StoreError::from)
            .and_then(|connection| user_version(&connection))
            .is_ok_and(|version| version > MIGRATIONS.len())
    };
    Ok(backups(database)?.into_iter().filter(|backup| !is_too_new(backup)).collect())
}

fn back_up(connection: &Connection, database: &Path, now: Millis) -> Result<(), StoreError> {
    let directory = backup_dir(database);
    fs::create_dir_all(&directory).map_err(|source| StoreError::io(&directory, source))?;
    // Under this name an interrupted copy is never offered as a backup, and the
    // next one replaces it.
    let unfinished = directory.join("unfinished.sqlite3");
    let failed = |source| StoreError::io(&unfinished, source);
    match fs::remove_file(&unfinished) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let text = unfinished
        .to_str()
        .ok_or_else(|| failed(io::Error::other("the backup path is not valid Unicode")))?;
    connection.execute("VACUUM INTO ?1", [text])?;
    // SQLite leaves this copy to the system, which may still hold it in memory.
    sync(&unfinished).map_err(failed)?;
    let finished = directory.join(format!("runedesk-{now}.sqlite3"));
    fs::rename(&unfinished, finished).map_err(failed)
}

/// Copies the database if that was not done in the last day, and removes the
/// oldest copies. Call this only once the content has been read: copies of a
/// damaged library would push out the good ones.
pub(super) fn back_up_daily(
    connection: &Connection,
    database: &Path,
    now: Millis,
) -> Result<(), StoreError> {
    let is_past = |backup: &Backup| backup.taken_at <= now;
    // A date in the future comes from a clock that was wrong. It says nothing.
    let newest = backups(database)?.into_iter().find(is_past);
    if newest.is_some_and(|newest| now - newest.taken_at < DAY) {
        return Ok(());
    }
    back_up(connection, database, now)?;
    let (past, future): (Vec<_>, Vec<_>) = backups(database)?.into_iter().partition(is_past);
    for old in past.into_iter().chain(future).skip(BACKUPS_KEPT) {
        // One that another program is reading goes on another day.
        let _ = fs::remove_file(&old.path);
    }
    Ok(())
}

/// Makes sure that a file survives a power cut.
fn sync(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Puts a backup in place of a database that does not open or is gone. A file that
/// was there is kept under a new name, which is returned, and the backup itself stays
/// where it is. If this fails, the database is what it was.
pub fn restore(
    database: &Path,
    backup: &Backup,
    now: Millis,
) -> Result<Option<PathBuf>, StoreError> {
    let connection = Connection::open_with_flags(&backup.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_integrity(&connection)?;
    if user_version(&connection)? == 0 {
        return Err(StoreError::Damaged("this backup is empty".to_owned()));
    }
    drop(connection);

    // Everything that can take long or fail comes before the renames.
    let staged = database.with_file_name(format!("runedesk-restoring-{now}.sqlite3"));
    let copied = fs::copy(&backup.path, &staged).and_then(|_| sync(&staged));
    copied.map_err(|source| StoreError::io(&staged, source))?;
    let old = database.with_file_name(format!("runedesk-replaced-{now}.sqlite3"));
    // SQLite would apply a leftover journal of the old file to the new one.
    let (journal, old_journal) = (journal_of(database), journal_of(&old));
    let mut set_aside = Vec::new();
    let replaced = [(database, old.as_path()), (&journal, &old_journal)]
        .into_iter()
        .try_for_each(|(file, kept)| {
            if rename_if_there(file, kept)? {
                set_aside.push((file, kept));
            }
            Ok(())
        })
        .and_then(|()| fs::rename(&staged, database));
    if let Err(source) = replaced {
        // If this fails too, the next start finds the file missing and offers
        // the backups again.
        for (file, kept) in set_aside {
            let _ = fs::rename(kept, file);
        }
        let _ = fs::remove_file(&staged);
        return Err(StoreError::io(database, source));
    }
    let existed = set_aside.iter().any(|(file, _)| *file == database);
    Ok(existed.then_some(old))
}

fn journal_of(database: &Path) -> PathBuf {
    let mut name = OsString::from(database);
    name.push("-journal");
    name.into()
}

/// Returns whether there was a file.
fn rename_if_there(from: &Path, to: &Path) -> io::Result<bool> {
    match fs::rename(from, to) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "CREATE TABLE notes (text TEXT) STRICT;";
    const V2: &str = "ALTER TABLE notes ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;";

    fn database() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("runedesk.sqlite3");
        (directory, path)
    }

    #[test]
    fn an_upgrade_backs_up_the_old_version_first() {
        let (_directory, path) = database();
        let connection = open(&path, &[V1], 1).unwrap();
        connection.execute("INSERT INTO notes VALUES ('kept')", []).unwrap();
        drop(connection);

        let upgraded = open(&path, &[V1, V2], 2).unwrap();
        let pinned: i64 =
            upgraded.query_row("SELECT pinned FROM notes", [], |row| row.get(0)).unwrap();
        assert_eq!(pinned, 0);

        let backups = backups(&path).unwrap();
        assert_eq!(backups.len(), 1);
        let backup = Connection::open(&backups[0].path).unwrap();
        assert_eq!(user_version(&backup).unwrap(), 1);
    }

    /// The first step is out in the world, so a library made with it has to open.
    #[test]
    fn a_library_from_before_passkeys_opens_with_everything_in_it() {
        let (_directory, path) = database();
        let connection = open(&path, &MIGRATIONS[..1], 1).unwrap();
        connection.execute("INSERT INTO vault VALUES (1, 1)", []).unwrap();
        drop(connection);
        let upgraded = open(&path, MIGRATIONS, 2).unwrap();
        let count = |sql| upgraded.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT locks_app FROM vault"), 0, "only someone's wish turns that on");
        assert_eq!(count("SELECT count(*) FROM passkeys"), 0);
    }

    #[test]
    fn groups_from_before_become_folders_with_their_sessions_in_them() {
        let (_directory, path) = database();
        let connection = open(&path, &MIGRATIONS[..4], 1).unwrap();
        for (id, group) in [("a", Some("Lab")), ("b", None), ("c", Some("Lab")), ("d", Some("Web"))]
        {
            let insert =
                "INSERT INTO sessions (id, position, name, protocol, host, port, auth_method,
                group_name, tags, favorite, created_at, updated_at)
                VALUES (?1, 0, ?1, 'SSH', 'host.invalid', 22, 'password', ?2, '[]', 0, 1, 1)";
            connection.execute(insert, (id, group)).unwrap();
        }
        drop(connection);

        let upgraded = open(&path, &MIGRATIONS[..5], 2).unwrap();
        let list = |sql| {
            let mut statement = upgraded.prepare(sql).unwrap();
            let rows = statement.query_map([], |row| row.get::<_, String>(0)).unwrap();
            rows.collect::<Result<Vec<_>, _>>().unwrap()
        };
        assert_eq!(list("SELECT name || is_open FROM folders ORDER BY name"), ["Lab1", "Web1"]);
        let placed = "SELECT id || ':' || coalesce(folder, '-') FROM sessions ORDER BY id";
        assert_eq!(list(placed), ["a:Lab", "b:-", "c:Lab", "d:Web"]);
        assert!(list("SELECT \"table\" FROM pragma_foreign_key_check").is_empty());
    }

    #[test]
    fn sessions_can_be_on_this_computer_and_the_others_stay_as_they_were() {
        let (_directory, path) = database();
        let connection = open(&path, &MIGRATIONS[..5], 1).unwrap();
        connection
            .execute_batch(
                "INSERT INTO credentials (id, name, kind, favorite, created_at, updated_at)
                    VALUES ('login', 'shared', 'password', 0, 1, 1);
                INSERT INTO sessions (id, position, name, protocol, host, port, username,
                    auth_method, credential_id, tags, notes, favorite, last_used_at, created_at,
                    updated_at, ssh_options, forwards)
                    VALUES ('a', 0, 'web', 'SSH', 'web.invalid', 2222, 'dev', 'credential',
                    'login', '[\"x\"]', 'n', 1, 5, 6, 7, '{}', '[]');",
            )
            .unwrap();
        let everything = "SELECT * FROM sessions WHERE id = 'a'";
        let values = |connection: &Connection| -> Vec<(String, rusqlite::types::Value)> {
            let mut statement = connection.prepare(everything).unwrap();
            let names: Vec<_> = statement.column_names().map(str::to_owned).collect();
            let value = |row: &rusqlite::Row<'_>| {
                names.iter().map(|name| Ok((name.clone(), row.get(name.as_str())?))).collect()
            };
            let mut values: Vec<_> = statement.query_row([], value).unwrap();
            values.sort_by(|a, b| a.0.cmp(&b.0));
            values
        };
        let before = values(&connection);
        drop(connection);

        let upgraded = open(&path, MIGRATIONS, 2).unwrap();
        let mut after = values(&upgraded);
        after.retain(|(name, _)| {
            !["program", "through", "working_directory"].contains(&name.as_str())
        });
        assert_eq!(after, before);
    }

    #[test]
    fn an_older_session_keeps_its_program_and_can_choose_a_starting_folder() {
        use crate::store::Store;

        let (_directory, path) = database();
        let connection = open(&path, &MIGRATIONS[..9], 1).unwrap();
        let insert = "INSERT INTO sessions (id, position, name, protocol, host, port,
            auth_method, tags, favorite, created_at, updated_at, program)
            VALUES ('tools', 0, 'Tools', 'Local', '', 0, 'password', '[]', 0, 1, 1, 'fish')";
        connection.execute(insert, []).unwrap();
        drop(connection);

        let mut store = Store::open(&path, 2).unwrap();
        let mut session = store.load().unwrap().sessions.remove(0);
        assert_eq!(session.fields.program.as_deref(), Some("fish"));
        assert_eq!(session.fields.working_directory, None);
        session.fields.working_directory = Some("~/work here".into());
        store.update_session(&session.id, &session.fields, 3).unwrap();
        drop(store);
        let library = Store::open(&path, 4).unwrap().load().unwrap();
        assert_eq!(library.sessions[0].fields, session.fields);
    }

    #[test]
    fn the_terminal_of_a_test_build_goes_unless_somebody_changed_it() {
        for (change, left) in [("id = id", 0), ("program = 'cmd'", 1), ("name = 'Mine'", 1)] {
            let (_directory, path) = database();
            let connection = open(&path, &MIGRATIONS[..6], 1).unwrap();
            let insert = "INSERT INTO sessions (id, position, name, protocol, host, port,
                auth_method, tags, favorite, created_at, updated_at)
                VALUES ('local-terminal', -1, 'Local terminal', 'Local', '', 0, 'password', '[]',
                0, 1, 1)";
            connection.execute(insert, []).unwrap();
            connection.execute(&format!("UPDATE sessions SET {change}"), []).unwrap();
            drop(connection);
            let upgraded = open(&path, MIGRATIONS, 2).unwrap();
            let count = "SELECT count(*) FROM sessions";
            let count: i64 = upgraded.query_row(count, [], |row| row.get(0)).unwrap();
            assert_eq!(count, left, "{change}");
        }
    }

    #[test]
    fn folders_keep_the_order_they_had_when_people_can_change_it() {
        let (_directory, path) = database();
        let connection = open(&path, &MIGRATIONS[..7], 1).unwrap();
        for name in ["web", "Lab", "attic", "Office"] {
            connection.execute("INSERT INTO folders VALUES (?1, 0)", [name]).unwrap();
        }
        drop(connection);
        let upgraded = open(&path, MIGRATIONS, 2).unwrap();
        let mut statement = upgraded.prepare("SELECT name FROM folders ORDER BY position").unwrap();
        let names = statement.query_map([], |row| row.get::<_, String>(0)).unwrap();
        let names: Vec<_> = names.map(Result::unwrap).collect();
        assert_eq!(names, ["attic", "Lab", "Office", "web"]);
    }

    #[test]
    fn a_failed_upgrade_leaves_the_old_version_usable() {
        let (_directory, path) = database();
        drop(open(&path, &[V1], 1).unwrap());
        assert!(open(&path, &[V1, V2, "NOT SQL"], 2).is_err());
        let connection = open(&path, &[V1], 3).unwrap();
        assert_eq!(user_version(&connection).unwrap(), 1);
        assert!(connection.prepare("SELECT pinned FROM notes").is_err());
    }

    #[test]
    fn a_newer_database_is_refused_unchanged() {
        let (_directory, path) = database();
        drop(open(&path, &[V1, V2], 1).unwrap());
        let before = fs::read(&path).unwrap();
        let error = open(&path, &[V1], 2).unwrap_err();
        assert!(matches!(error, StoreError::NewerVersion { found: 2, supported: 1 }));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn an_upgrade_without_a_backup_does_not_start() {
        let (_directory, path) = database();
        drop(open(&path, &[V1], 1).unwrap());
        fs::write(backup_dir(&path), "a file where the folder should be").unwrap();
        assert!(matches!(open(&path, &[V1, V2], 2), Err(StoreError::Io { .. })));
        let connection = open(&path, &[V1], 3).unwrap();
        assert_eq!(user_version(&connection).unwrap(), 1);
    }

    /// The days of the backups, newest first, after opening on `days`.
    fn backed_up(path: &Path, days: impl IntoIterator<Item = Millis>) -> Vec<Millis> {
        for day in days {
            for now in [day * DAY, day * DAY + 1] {
                let connection = open(path, &[V1], now).unwrap();
                back_up_daily(&connection, path, now).unwrap();
            }
        }
        backups(path).unwrap().iter().map(|backup| backup.taken_at / DAY).collect()
    }

    #[test]
    fn daily_backups_are_pruned() {
        let (_directory, path) = database();
        assert_eq!(backed_up(&path, 1..=8), [8, 7, 6, 5, 4]);
    }

    #[test]
    fn a_wrong_clock_does_not_stop_or_displace_later_backups() {
        let (_directory, path) = database();
        assert_eq!(backed_up(&path, [900, 901, 902, 903, 904]).len(), 5);
        assert_eq!(backed_up(&path, [10]), [904, 903, 902, 901, 10], "the new one stays");
        assert_eq!(backed_up(&path, 11..=15), [15, 14, 13, 12, 11]);
    }

    #[test]
    fn an_unfinished_backup_is_never_offered() {
        let (_directory, path) = database();
        backed_up(&path, [1]);
        // What a power cut while copying leaves behind.
        let unfinished = backup_dir(&path).join("unfinished.sqlite3");
        fs::write(&unfinished, b"").unwrap();
        assert_eq!(backed_up(&path, []), [1]);
        assert_eq!(backed_up(&path, [2]), [2, 1]);
        assert!(!unfinished.exists());
    }

    #[test]
    fn an_empty_backup_cannot_be_restored() {
        let (_directory, path) = database();
        drop(open(&path, &[V1], 1).unwrap());
        let before = fs::read(&path).unwrap();
        let empty = Backup { path: path.with_file_name("empty.sqlite3"), taken_at: 1 };
        fs::write(&empty.path, b"").unwrap();
        assert!(restore(&path, &empty, 2).unwrap_err().is_repairable());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn restoring_keeps_both_the_damaged_file_and_the_backup() {
        let (_directory, path) = database();
        backed_up(&path, [1]);
        fs::write(&path, b"this is not a database, and it is long enough to be read").unwrap();
        fs::write(journal_of(&path), b"changes to the damaged file").unwrap();
        assert!(open(&path, &[V1], 3 * DAY).is_err());

        let backup = backups(&path).unwrap().remove(0);
        let damaged = restore(&path, &backup, 3 * DAY).unwrap().unwrap();
        assert!(fs::read(damaged).unwrap().starts_with(b"this is not"));
        assert!(backup.path.exists());
        assert!(!journal_of(&path).exists(), "it does not belong to the restored file");
        assert!(open(&path, &[V1], 3 * DAY).is_ok());
    }

    #[test]
    fn a_restore_that_fails_halfway_leaves_the_database_in_place() {
        let (_directory, path) = database();
        backed_up(&path, [1]);
        fs::write(&path, b"damaged").unwrap();
        fs::write(journal_of(&path), b"its journal").unwrap();
        // The journal cannot take the place of a folder, so the second step fails.
        let in_the_way = path.with_file_name("runedesk-replaced-7.sqlite3-journal");
        fs::create_dir_all(in_the_way.join("folder")).unwrap();

        let backup = backups(&path).unwrap().remove(0);
        restore(&path, &backup, 7).unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"damaged");
        assert_eq!(fs::read(journal_of(&path)).unwrap(), b"its journal");
        assert!(restore(&path, &backup, 8).is_ok());
    }
}
