//! Claude Code writes its own account and, after setup, the numbers.
//! Even asking the program about its login could change that login.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tokio::time::Instant;

use super::paths::{LocalPaths, find};
use crate::metrics::limits::{Account, Claude, Limits};
use crate::platform::rights;
use crate::usage::setup::{
    CACHE, CHANGED, Files, MOST, Outcome, READ, SCRIPT, SETTINGS, WRITE, edit, forbidden,
    login_file,
};
use crate::usage::{WAIT, cached, checked_account};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    oauth_account: Option<Identity>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    email_address: String,
    organization_name: Option<String>,
    organization_type: Option<String>,
}

fn account(path: &Path) -> Option<Arc<Account>> {
    const MAX: u64 = 4 * 1024 * 1024;
    let target = path.canonicalize().ok()?;
    if login_file(target.file_name()?.as_encoded_bytes()) {
        return None;
    }
    let file = open(&target).ok()?;
    if file.metadata().ok()?.len() > MAX {
        return None;
    }
    // Skip the rest, including project history, without building a JSON tree.
    let mut input = BufReader::new(file.take(MAX + 1));
    let profile: Profile = serde_json::from_reader(&mut input).ok()?;
    if input.get_ref().limit() == 0 {
        return None;
    }
    let identity = profile.oauth_account?;
    let workspace = match identity.organization_type.as_deref() {
        Some("claude_team" | "claude_enterprise") => identity.organization_name,
        _ => None,
    };
    checked_account(identity.email_address, workspace)
}

#[test]
fn the_same_profile_is_ignored_under_a_login_file_name() {
    let folder = tempfile::tempdir().unwrap();
    let profile = r#"{"oauthAccount":{"emailAddress":"dev@example.com"}}"#;
    for name in [".claude.json", ".credentials.json", "auth.json", "AUTH.JSON"] {
        let path = folder.path().join(name);
        fs::write(&path, profile).unwrap();
        assert_eq!(account(&path).is_some(), name == ".claude.json", "{name}");
    }
}

fn numbers(path: &Path) -> Option<Limits> {
    let mut text = String::new();
    open(path).ok()?.take(128).read_to_string(&mut text).ok()?;
    let line = text.strip_suffix('\n').unwrap_or(&text);
    if line.len() >= 127 || !line.bytes().all(|b| b.is_ascii_digit() || b". eE+-".contains(&b)) {
        return None;
    }
    cached(line, jiff::Timestamp::now().as_second())
}

pub(super) fn read(paths: &LocalPaths, search: &[PathBuf]) -> (Claude, Option<Arc<Account>>) {
    let Some(home) = &paths.home else { return (Claude::Absent, None) };
    let folder = home.join(".claude");
    let claude = if folder.join(SCRIPT).symlink_metadata().is_ok_and(|m| m.is_file()) {
        Claude::Installed(numbers(&folder.join(CACHE)).unwrap_or_default())
    } else if find(search, "claude").is_some() {
        Claude::Available
    } else {
        return (Claude::Absent, None);
    };
    (claude, account(&home.join(".claude.json")))
}

pub(super) async fn change(paths: Arc<LocalPaths>, enable: bool) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        if enable && !paths.has_git_bash() {
            return Err("On Windows the status line needs Git for Windows. \
                        Install it and try again. Nothing was changed.");
        }
        let home = paths.home.as_ref().ok_or("Could not find your home folder.")?;
        let files = Folder(home.join(".claude"));
        let deadline = Instant::now() + WAIT;
        tokio::runtime::Handle::current().block_on(edit(&files, enable, deadline))
    })
    .await
    .expect("changing the status line")
    .map_err(str::to_owned)
}

struct Folder(PathBuf);

#[test]
fn an_edit_while_preparing_the_replacement_wins() {
    let home = tempfile::tempdir().unwrap();
    let folder = Folder(home.path().to_owned());
    let file = home.path().join(SETTINGS);
    let later = r#"{"theme":"light"}"#;
    fs::write(&file, later).unwrap();
    assert_eq!(folder.save(SETTINGS, Some("{}"), "new"), Err(CHANGED));
    assert_eq!(fs::read_to_string(file).unwrap(), later);
}

/// Open only a regular file, even if a link took its place after the check.
fn open(path: &Path) -> io::Result<File> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        let fd = open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
        Ok(File::from(fd))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        let file =
            File::options().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(file)
    }
}

fn contents(path: &Path) -> Outcome<Vec<u8>> {
    let mut bytes = Vec::new();
    open(path)
        .and_then(|file| file.take((MOST + 1) as u64).read_to_end(&mut bytes))
        .map_err(|_| READ)?;
    Ok(bytes)
}

impl Folder {
    fn settings(&self) -> Outcome<PathBuf> {
        let target = self.0.join(SETTINGS).canonicalize().map_err(|_| READ)?;
        if forbidden(target.file_name().ok_or(READ)?.as_encoded_bytes()) {
            return Err(READ);
        }
        Ok(target)
    }

    /// Write beside the target, so a link stays a link. A short write or a
    /// full disk leaves the original in place.
    fn save(&self, name: &str, before: Option<&str>, text: &str) -> Outcome<()> {
        let path = if before.is_some() { self.settings()? } else { self.0.join(name) };
        let mut part =
            tempfile::NamedTempFile::new_in(path.parent().ok_or(WRITE)?).map_err(|_| WRITE)?;
        #[cfg(windows)]
        crate::platform::paths::restrict_to_owner(part.path()).map_err(|_| WRITE)?;
        part.write_all(text.as_bytes()).map_err(|_| WRITE)?;
        part.as_file().sync_all().map_err(|_| WRITE)?;
        if let Some(before) = before {
            rights::copy(&path, part.path()).map_err(|_| WRITE)?;
            if self.settings()? != path || contents(&path)? != before.as_bytes() {
                return Err(CHANGED);
            }
            part.persist(path).map_err(|_| WRITE)?;
        } else {
            part.persist_noclobber(path).map_err(|_| WRITE)?;
        }
        Ok(())
    }
}

impl Files for Folder {
    async fn has_folder(&self) -> Outcome<bool> {
        self.0.try_exists().map_err(|_| READ)
    }

    async fn create_folder(&self) -> Outcome<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&self.0).map_err(|_| WRITE)?;
        }
        #[cfg(windows)]
        {
            fs::create_dir(&self.0).map_err(|_| WRITE)?;
            crate::platform::paths::restrict_to_owner(&self.0).map_err(|_| WRITE)?;
        }
        Ok(())
    }

    async fn regular(&self, name: &str) -> Outcome<Option<bool>> {
        match self.0.join(name).symlink_metadata() {
            Ok(info) => Ok(Some(info.is_file())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(READ),
        }
    }

    async fn read(&self, name: &str) -> Outcome<Vec<u8>> {
        let path = if name == SETTINGS { self.settings()? } else { self.0.join(name) };
        contents(&path)
    }

    async fn create(&self, name: &str, text: &str) -> Outcome<()> {
        self.save(name, None, text)
    }

    async fn replace_settings(&self, before: &str, after: &str) -> Outcome<()> {
        self.save(SETTINGS, Some(before), after)
    }

    async fn remove(&self, name: &str) -> Outcome<()> {
        fs::remove_file(self.0.join(name)).map_err(|_| WRITE)
    }
}
