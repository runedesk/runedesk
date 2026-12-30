//! One SFTP channel, and what can be done with the files behind it.

use std::time::{Duration, Instant};

use futures_util::stream::{self, FuturesOrdered};
use futures_util::{FutureExt, Stream, StreamExt};
use russh::client::Handle;
use russh_sftp::client::error::Error;
use russh_sftp::client::{Config, RawSftpSession};
use russh_sftp::protocol::{
    FileAttributes, FileType, Name, OpenFlags, SftpHandle, Status, StatusCode,
};
use tokio::sync::oneshot;

use super::handler::Handler;
use super::{describe, granted};
use crate::files::{
    Answer, Contents, Entry, FileName, Kind, Listing, PICTURE, PREVIEW, Preview, RemotePath,
    Transfer, Work,
};
use crate::model::Millis;
use crate::picture;

/// How much of a file one request reads or writes. Every server has to take
/// this much.
pub(super) const PART: usize = 32 * 1024;
/// How long a request may go unanswered. Some servers copy a whole file to
/// rename it.
const TIMEOUT_SECONDS: u64 = 60;
/// More entries than this only make a list slow that nobody reads.
const MOST_ENTRIES: usize = 100_000;
/// No system has longer names or paths, but a server could make them up to fill
/// the memory.
const LONGEST_NAME: usize = 1024;
const LONGEST_PATH: usize = 4096;
/// A text with more lines than this is slow to show to a screen reader.
const MOST_LINES: usize = 10_000;

/// Resolves, or is dropped on the other side, when the work has to stop.
pub(super) type Stop = oneshot::Receiver<()>;

/// How many parts of a file are on their way at the same time. A fast line
/// needs many of them. On a slow one, whatever else is asked waits behind them.
pub(super) struct Flow {
    pub parts: usize,
    /// How long an answer takes if nothing is in its way.
    shortest: Duration,
}

impl Flow {
    const MOST: usize = 64;
    /// How long something else may have to wait.
    const WAIT: Duration = Duration::from_millis(500);

    pub fn new() -> Self {
        Self { parts: 4, shortest: Duration::MAX }
    }

    pub fn answered(&mut self, after: Duration) {
        self.shortest = self.shortest.min(after);
        self.parts = if after - self.shortest < Self::WAIT {
            (self.parts + 1).min(Self::MOST)
        } else {
            (self.parts - 1).max(2)
        };
    }
}

/// Why something did not work.
#[derive(Debug)]
pub(super) struct Problem {
    pub reason: String,
    /// Whether the channel is of no use any more.
    pub is_broken: bool,
}

impl Problem {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), is_broken: false }
    }

    /// Says what did not work before the reason.
    pub fn at(self, what: &str) -> Self {
        Self { reason: format!("{what} {}", self.reason), ..self }
    }
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        let reason = match &error {
            Error::Status(status) => return Self::new(refusal(status)),
            Error::Timeout => "The server did not answer in time.",
            _ => "The connection for files broke.",
        };
        Self { reason: reason.to_owned(), is_broken: true }
    }
}

fn refusal(status: &Status) -> String {
    match status.status_code {
        StatusCode::NoSuchFile => "It is not there.".to_owned(),
        StatusCode::PermissionDenied => "The server does not allow it.".to_owned(),
        StatusCode::OpUnsupported => "The server does not know how to do that.".to_owned(),
        _ => {
            let said = status.error_message.chars().filter(|it| !it.is_control());
            let said: String = said.take(200).collect();
            match said.trim() {
                "" | "Failure" => "The server did not say why.".to_owned(),
                said => format!("The server said: {said}"),
            }
        }
    }
}

pub(super) type Outcome<T> = Result<T, Problem>;

pub struct Sftp {
    pub(super) raw: RawSftpSession,
    pub(super) home: RemotePath,
}

impl Sftp {
    /// Opens a channel of its own beside whatever else the connection does.
    pub async fn open(connection: &Handle<Handler>) -> Result<Self, String> {
        let mut channel = connection.channel_open_session().await.map_err(|error| match error {
            russh::Error::ChannelOpenFailure(_) => {
                "The server does not allow another channel for files.".to_owned()
            }
            error => describe(&error),
        })?;
        channel.request_subsystem(true, "sftp").await.map_err(|error| describe(&error))?;
        if !granted(&mut channel, |_| {}).await {
            // The server counts it until then.
            let _ = channel.close().await;
            return Err("The server does not give access to files (SFTP).".to_owned());
        }
        let config = Config { request_timeout_secs: TIMEOUT_SECONDS, ..Config::default() };
        let raw = RawSftpSession::new_with_config(channel.into_stream(), config);
        let ready = async {
            raw.init().await?;
            real_path(&raw, &RemotePath::new(".")).await
        };
        match ready.await {
            Ok(home) => Ok(Self { raw, home }),
            Err(problem) => Err(problem.at("Files are not available.").reason),
        }
    }

    /// Does what was asked for. `say` passes on how far a transfer is.
    pub async fn perform(
        &self,
        work: Work,
        mut stop: Stop,
        say: impl Fn(Answer) + Send + Sync,
    ) -> Outcome<Answer> {
        match work {
            Work::List(folder) => self.list(folder.as_ref(), &mut stop).await,
            Work::Open(path) => self.follow(&path, &mut stop).await,
            Work::Look { path, or, folder } => {
                let place = self.choose(&path, &or, folder.as_ref()).await;
                self.open_picture(&place, &mut stop).await
            }
            Work::Save { file, contents, before } => {
                self.save(&file, &contents, before.as_ref()).await
            }
            Work::CreateFolder(path) => self.create_folder(&path).await,
            Work::Rename { from, to } => self.rename(&from, &to).await,
            Work::Remove { path, kind } => self.remove(&path, kind).await,
            Work::Transfer(Transfer::Download { from, to }) => {
                self.download(&from, &to, stop, &say).await
            }
            Work::Transfer(Transfer::Upload { from, to, replace }) => {
                self.upload(&from, &to, replace, stop, &say).await
            }
        }
    }

    async fn list(&self, folder: Option<&RemotePath>, stop: &mut Stop) -> Outcome<Answer> {
        let Some(asked) = folder else { return self.entries(self.home.clone(), stop).await };
        let opened = async { self.entries(real_path(&self.raw, asked).await?, stop).await };
        opened.await.map_err(|problem| problem.at(&format!("Could not open “{asked}”.")))
    }

    async fn entries(&self, folder: RemotePath, stop: &mut Stop) -> Outcome<Answer> {
        let handle = self.raw.opendir(folder.as_bytes()).await?.handle;
        let listed = tokio::select! {
            listed = self.read_folder(&handle, folder) => listed.map(Answer::Listed),
            _ = stop => Ok(Answer::Stopped),
        };
        self.let_go(handle);
        listed
    }

    async fn read_folder(&self, handle: &SftpHandle, folder: RemotePath) -> Outcome<Listing> {
        let mut entries = Vec::new();
        let (mut left_out, mut is_cut) = (0, false);
        while !is_cut {
            let Name { files, .. } = match self.raw.readdir(handle.clone()).await {
                // Some servers say with an empty answer that this was all.
                Ok(some) if some.files.is_empty() => break,
                Ok(some) => some,
                Err(error) if is(&error, StatusCode::Eof) => break,
                Err(error) => return Err(error.into()),
            };
            for file in files {
                let name = file.filename.as_bytes();
                match FileName::new(name).filter(|_| name.len() <= LONGEST_NAME) {
                    Some(name) => entries.push(Entry {
                        name,
                        kind: kind(&file.attrs)
                            .or_else(|| kind_in_text(file.longname.as_bytes()))
                            .unwrap_or(Kind::Other),
                        size: file.attrs.size,
                        modified: file.attrs.mtime.map(|seconds| Millis::from(seconds) * 1000),
                        mode: file.attrs.permissions,
                    }),
                    None if matches!(name, b"." | b"..") => {}
                    None => left_out += 1,
                }
            }
            is_cut = entries.len() + left_out >= MOST_ENTRIES;
        }
        let mut listing = Listing::new(folder, self.home.clone(), entries, left_out);
        listing.is_cut = is_cut;
        Ok(listing)
    }

    /// Lists a folder or reads a text file, whichever is at the end of the
    /// links that start here.
    async fn follow(&self, path: &RemotePath, stop: &mut Stop) -> Outcome<Answer> {
        let opened = async {
            let about = self.raw.stat(path.as_bytes()).await?.attrs;
            let is_file = kind(&about) == Some(Kind::File);
            if is_file && picture::is_name_of_one(&path.to_string()) {
                return self.picture(path, about.size, stop).await;
            }
            let list = async { self.entries(real_path(&self.raw, path).await?, stop).await };
            match kind(&about) {
                Some(Kind::Folder) => return list.await,
                Some(Kind::Link | Kind::Other) => {
                    return Err(Problem::new("It is neither a file nor a folder."));
                }
                Some(Kind::File) => {}
                // Only a folder can be listed.
                None => {
                    if let Ok(answer) = list.await {
                        return Ok(answer);
                    }
                }
            }
            self.preview(path).await.map(Answer::Read)
        };
        opened.await.map_err(|problem| problem.at(&format!("Could not open “{path}”.")))
    }

    /// Where a path leads, or the first of the `others` that has something if it has nothing.
    async fn choose(
        &self,
        path: &str,
        others: &[String],
        folder: Option<&RemotePath>,
    ) -> RemotePath {
        let folder = folder.unwrap_or(&self.home);
        let place = folder.resolve(path, &self.home);
        if others.is_empty() || matches!(self.look(&place).await, Ok(Some(_))) {
            return place;
        }
        for other in others.iter().map(|other| folder.resolve(other, &self.home)) {
            if matches!(self.look(&other).await, Ok(Some(_))) {
                return other;
            }
        }
        place
    }

    /// Reads a picture, and nothing else that may be there.
    async fn open_picture(&self, path: &RemotePath, stop: &mut Stop) -> Outcome<Answer> {
        let opened = async {
            let about = self.raw.stat(path.as_bytes()).await?.attrs;
            match kind(&about) {
                Some(Kind::File) | None => self.picture(path, about.size, stop).await,
                Some(_) => Err(Problem::new("It is not a file.")),
            }
        };
        opened.await.map_err(|problem| problem.at(&format!("Could not open “{path}”.")))
    }

    async fn picture(
        &self,
        file: &RemotePath,
        size: Option<u64>,
        stop: &mut Stop,
    ) -> Outcome<Answer> {
        let too_large = || Problem::new("It is too large to show it here.");
        if size.is_some_and(|size| size > PICTURE as u64) {
            return Err(too_large());
        }
        let handle = self.open_file(file, OpenFlags::READ).await?;
        let read = tokio::select! {
            // One byte more tells whether there is more.
            bytes = self.read_start(&handle, PICTURE + 1) => match bytes {
                Ok(bytes) if bytes.len() > PICTURE => Err(too_large()),
                bytes => bytes.map(|bytes| Answer::Picture(Contents(bytes))),
            },
            _ = stop => Ok(Answer::Stopped),
        };
        self.let_go(handle);
        read
    }

    async fn preview(&self, file: &RemotePath) -> Outcome<Preview> {
        // One byte more tells whether there is more.
        let mut bytes = self.start_of(file, PREVIEW + 1).await?;
        let mut is_cut = bytes.len() > PREVIEW;
        bytes.truncate(PREVIEW);
        if bytes.contains(&0) {
            return Err(Problem::new("It is not a text file."));
        }
        if is_cut {
            // The cut may have gone through the middle of a character.
            let end = bytes.utf8_chunks().last().map_or(0, |last| last.invalid().len());
            bytes.truncate(bytes.len() - end);
        }
        let mut ends = bytes.iter().enumerate().filter(|(_, byte)| **byte == b'\n');
        if let Some((end, _)) = ends.nth(MOST_LINES - 1)
            && end + 1 < bytes.len()
        {
            bytes.truncate(end + 1);
            is_cut = true;
        }
        Ok(Preview { file: file.clone(), contents: Contents(bytes), is_cut })
    }

    /// The first bytes of a file, no more than `limit`.
    pub(super) async fn start_of(&self, file: &RemotePath, limit: usize) -> Outcome<Vec<u8>> {
        let handle = self.open_file(file, OpenFlags::READ).await?;
        let bytes = self.read_start(&handle, limit).await;
        self.let_go(handle);
        bytes
    }

    async fn read_start(&self, file: &SftpHandle, limit: usize) -> Outcome<Vec<u8>> {
        let mut parts = std::pin::pin!(self.parts(file, limit as u64));
        let mut bytes = Vec::new();
        while let Some(part) = parts.next().await {
            let part = part?;
            bytes.extend_from_slice(&part);
            if part.len() < PART {
                break;
            }
        }
        bytes.truncate(limit);
        Ok(bytes)
    }

    async fn save(
        &self,
        file: &RemotePath,
        contents: &Contents,
        before: Option<&Contents>,
    ) -> Outcome<Answer> {
        let saved = async {
            if let Some(before) = before
                && !self.still_is(file, before).await?
            {
                return Ok(Answer::Changed);
            }
            self.write_over(file, &contents.0).await?;
            Ok(Answer::Done)
        };
        saved.await.map_err(|problem: Problem| problem.at(&format!("Could not save “{file}”.")))
    }

    async fn still_is(&self, file: &RemotePath, before: &Contents) -> Outcome<bool> {
        match self.raw.stat(file.as_bytes()).await {
            Err(error) if is(&error, StatusCode::NoSuchFile) => return Ok(false),
            other => other?,
        };
        // One byte more tells whether something was added.
        Ok(self.start_of(file, before.0.len() + 1).await? == before.0)
    }

    /// Writes into the file itself, for the same reasons as an upload that replaces one.
    pub(super) async fn write_over(&self, file: &RemotePath, contents: &[u8]) -> Outcome<()> {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
        let handle = self.open_file(file, flags).await?;
        let written = async {
            let mut waiting = Vec::new();
            for (place, part) in contents.chunks(PART).enumerate() {
                waiting.push(self.raw.write_nowait(&handle, (place * PART) as u64, part)?);
            }
            for part in waiting {
                part.await?;
            }
            Outcome::Ok(())
        };
        let ended = match written.await {
            // Some servers only notice here that the disk is full.
            Ok(()) => self.raw.close(handle).await.map(|_| ()).map_err(Problem::from),
            Err(problem) => {
                self.let_go(handle);
                Err(problem)
            }
        };
        ended.map_err(|problem| {
            let damage = " The file on the server is incomplete now. Your text is still here.";
            Problem { reason: problem.reason + damage, ..problem }
        })
    }

    async fn create_folder(&self, path: &RemotePath) -> Outcome<Answer> {
        let created = async {
            self.expect_free(path).await?;
            self.raw.mkdir(path.as_bytes(), FileAttributes::empty()).await?;
            Ok(Answer::Done)
        };
        created.await.map_err(|problem: Problem| problem.at("The folder was not created."))
    }

    async fn rename(&self, from: &RemotePath, to: &RemotePath) -> Outcome<Answer> {
        let renamed = async {
            self.expect_free(to).await?;
            self.raw.rename(from.as_bytes(), to.as_bytes()).await?;
            Ok(Answer::Done)
        };
        renamed.await.map_err(|problem: Problem| problem.at("It was not renamed."))
    }

    async fn remove(&self, path: &RemotePath, agreed: Kind) -> Outcome<Answer> {
        let removed = async {
            // Whoever agreed saw what was here a while ago. If the server does not
            // say what it is now, it still only removes what the request is for.
            let now = self.look(path).await?;
            if !now.is_some_and(|now| kind(&now).is_none_or(|now| now == agreed)) {
                return Err(Problem::new("It has changed. Refresh the folder and look again."));
            }
            if agreed != Kind::Folder {
                self.raw.remove(path.as_bytes()).await?;
            } else if let Err(error) = self.raw.rmdir(path.as_bytes()).await {
                // Most servers do not say so themselves.
                let hint = is(&error, StatusCode::Failure).then_some(" It may not be empty.");
                let mut problem = Problem::from(error);
                problem.reason += hint.unwrap_or_default();
                return Err(problem);
            }
            Ok(Answer::Done)
        };
        removed.await.map_err(|problem| problem.at(&format!("“{path}” was not deleted.")))
    }

    /// Some servers replace what is in the way without a word.
    async fn expect_free(&self, path: &RemotePath) -> Outcome<()> {
        match self.look(path).await? {
            Some(_) => Err(Problem::new("There already is something with this name.")),
            None => Ok(()),
        }
    }

    /// What is at a path itself, without following a link.
    pub(super) async fn look(&self, path: &RemotePath) -> Outcome<Option<FileAttributes>> {
        match self.raw.lstat(path.as_bytes()).await {
            Ok(found) => Ok(Some(found.attrs)),
            Err(error) if is(&error, StatusCode::NoSuchFile) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn open_file(
        &self,
        path: &RemotePath,
        flags: OpenFlags,
    ) -> Result<SftpHandle, Error> {
        Ok(self.raw.open(path.as_bytes(), flags, FileAttributes::empty()).await?.handle)
    }

    /// Closes a file or folder when it does not matter whether that works.
    pub(super) fn let_go(&self, handle: SftpHandle) {
        // The request is out after the first look at it.
        let _ = self.raw.close(handle).now_or_never();
    }

    /// The first `limit` bytes of a file, many parts at a time but in order.
    /// Only the last part of a file is shorter than [`PART`].
    pub(super) fn parts<'a>(
        &'a self,
        file: &'a SftpHandle,
        limit: u64,
    ) -> impl Stream<Item = Result<Vec<u8>, Error>> + 'a {
        let state = (FuturesOrdered::new(), 0, Flow::new());
        stream::unfold(state, move |(mut waiting, mut start, mut flow)| async move {
            while waiting.len() < flow.parts && start < limit {
                let asked = Instant::now();
                waiting.push_back(async move { (self.part(file, start).await, asked.elapsed()) });
                start += PART as u64;
            }
            let (part, after) = waiting.next().await?;
            flow.answered(after);
            Some((part, (waiting, start, flow)))
        })
    }

    async fn part(&self, file: &SftpHandle, start: u64) -> Result<Vec<u8>, Error> {
        let mut part = Vec::with_capacity(PART);
        // A server may send less than it was asked for.
        while part.len() < PART {
            let missing = PART - part.len();
            let at = start + part.len() as u64;
            match self.raw.read(file.clone(), at, missing as u32).await {
                Ok(more) if more.data.is_empty() => break,
                Ok(more) if more.data.len() > missing => return Err(Error::UnexpectedPacket),
                Ok(more) => part.extend_from_slice(&more.data),
                Err(error) if is(&error, StatusCode::Eof) => break,
                Err(error) => return Err(error),
            }
        }
        Ok(part)
    }
}

pub(super) async fn real_path(raw: &RawSftpSession, path: &RemotePath) -> Outcome<RemotePath> {
    let answer = raw.realpath(path.as_bytes()).await?.files.into_iter().next();
    let mut real = answer.map(|file| file.filename.into_bytes()).unwrap_or_default();
    // It is the same folder without a slash at the end, but this names it.
    while real.len() > 1 && real.ends_with(b"/") {
        real.pop();
    }
    if real.len() > LONGEST_PATH {
        return Err(Problem::new("The server says that its path is longer than any can be."));
    }
    Some(RemotePath::new(real))
        .filter(RemotePath::is_absolute)
        .ok_or_else(|| Problem::new("The server did not say where that is."))
}

fn is(error: &Error, code: StatusCode) -> bool {
    matches!(error, Error::Status(status) if status.status_code == code)
}

/// `None` if the server does not say what it is.
pub(super) fn kind(attributes: &FileAttributes) -> Option<Kind> {
    attributes.permissions?;
    Some(match attributes.file_type() {
        FileType::Dir => Kind::Folder,
        FileType::File => Kind::File,
        FileType::Symlink => Kind::Link,
        FileType::Other => Kind::Other,
    })
}

/// What a line looks like that `ls -l` would show for it.
fn kind_in_text(line: &[u8]) -> Option<Kind> {
    match line.first()? {
        b'd' => Some(Kind::Folder),
        b'-' => Some(Kind::File),
        b'l' => Some(Kind::Link),
        _ => None,
    }
}

/// Whether it is a file, as far as the server says what it is.
pub(super) fn may_be_file(attributes: &FileAttributes) -> bool {
    kind(attributes).is_none_or(|kind| kind == Kind::File)
}
