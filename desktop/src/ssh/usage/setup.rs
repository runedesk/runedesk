//! Access to the Claude Code files on a server.

use russh::client::Handle;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::time::{Instant, timeout_at};

use super::{Handler, WAIT};
use crate::files::{FileName, RemotePath};
use crate::ssh::sftp::{self, PART, Sftp};
use crate::usage::setup::{Files, MOST, Outcome, READ, SETTINGS, SLOW, WRITE, edit, forbidden};

pub(super) async fn change(connection: &Handle<Handler>, enable: bool) -> Result<bool, String> {
    let deadline = Instant::now() + WAIT;
    let files = timeout_at(deadline, Sftp::open(connection)).await.map_err(|_| SLOW)?.map_err(|_| {
        "This server does not offer SFTP for this session. RuneDesk needs it to change the Claude Code status line."
    })?;
    let folder = files.home.join(&FileName::new(b".claude").unwrap());
    edit(&Remote { files, folder }, enable, deadline).await.map_err(str::to_owned)
}

fn private(mode: u32) -> FileAttributes {
    FileAttributes { permissions: Some(mode), ..FileAttributes::empty() }
}

struct Remote {
    files: Sftp,
    folder: RemotePath,
}

impl Remote {
    fn path(&self, name: &str) -> RemotePath {
        self.folder.join(&FileName::new(name.as_bytes()).unwrap())
    }
}

impl Files for Remote {
    async fn has_folder(&self) -> Outcome<bool> {
        Ok(self.files.look(&self.folder).await.map_err(|_| READ)?.is_some())
    }

    async fn create_folder(&self) -> Outcome<()> {
        self.files.raw.mkdir(self.folder.as_bytes(), private(0o700)).await.map_err(|_| WRITE)?;
        Ok(())
    }

    async fn regular(&self, name: &str) -> Outcome<Option<bool>> {
        Ok(self
            .files
            .look(&self.path(name))
            .await
            .map_err(|_| READ)?
            .map(|attrs| attrs.is_regular()))
    }

    async fn read(&self, name: &str) -> Outcome<Vec<u8>> {
        let mut path = self.path(name);
        if name == SETTINGS {
            path = sftp::real_path(&self.files.raw, &path).await.map_err(|_| READ)?;
            let name = path.as_bytes().rsplit(|&c| c == b'/').next().ok_or(READ)?;
            if forbidden(name)
                || !self
                    .files
                    .look(&path)
                    .await
                    .map_err(|_| READ)?
                    .is_some_and(|attrs| attrs.is_regular())
            {
                return Err(READ);
            }
        }
        self.files.start_of(&path, MOST + 1).await.map_err(|_| READ)
    }

    /// Never follow a link in place of a new file, even if it appeared just now.
    async fn create(&self, name: &str, text: &str) -> Outcome<()> {
        let files = &self.files;
        let path = self.path(name);
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let handle =
            files.raw.open(path.as_bytes(), flags, private(0o600)).await.map_err(|_| WRITE)?.handle;
        let mut written = true;
        for (index, part) in text.as_bytes().chunks(PART).enumerate() {
            if files.raw.write(handle.clone(), (index * PART) as u64, part.to_vec()).await.is_err()
            {
                written = false;
                break;
            }
        }
        if files.raw.close(handle).await.is_err() || !written {
            let _ = files.raw.remove(path.as_bytes()).await;
            return Err(WRITE);
        }
        Ok(())
    }

    async fn replace_settings(&self, _before: &str, after: &str) -> Outcome<()> {
        self.files.write_over(&self.path(SETTINGS), after.as_bytes()).await.map_err(|_| {
            "Could not save the Claude Code settings. Check settings.json. It may be incomplete."
        })
    }

    async fn remove(&self, name: &str) -> Outcome<()> {
        self.files.raw.remove(self.path(name).as_bytes()).await.map_err(|_| WRITE)?;
        Ok(())
    }
}
