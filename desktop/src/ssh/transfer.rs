//! Sending files to a server and getting them from one.
//!
//! A new file has another name until all of it has arrived, on both sides. So
//! nobody can take half of a file for the whole one.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use russh_sftp::protocol::{OpenFlags, SftpHandle};
use tempfile::{NamedTempFile, TempPath};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::sftp::{Flow, Outcome, PART, Problem, Sftp, Stop, kind, may_be_file};
use crate::files::{Answer, FileName, Kind, RemotePath};
use crate::platform::rights;

/// How often a transfer says how far it is.
const PROGRESS: Duration = Duration::from_millis(100);
const PART_PREFIX: &str = ".runedesk-";
const PART_SUFFIX: &str = ".part";
/// How often a finished download tries to get its name, and how long it waits
/// in between.
const TRIES: usize = 10;
const TRY_AGAIN: Duration = Duration::from_millis(200);

type Say<'a> = &'a (dyn Fn(Answer) + Send + Sync);

impl Sftp {
    pub(super) async fn download(
        &self,
        from: &RemotePath,
        to: &Path,
        mut stop: Stop,
        say: Say<'_>,
    ) -> Outcome<Answer> {
        let downloaded = async {
            let about = self.raw.stat(from.as_bytes()).await?.attrs;
            if !may_be_file(&about) {
                return Err(Problem::new("It is not a file."));
            }
            let handle = self.open_file(from, OpenFlags::READ).await?;
            let meter = Meter::new(about.size.unwrap_or(0), say);
            let received = tokio::select! {
                received = self.receive(&handle, to, meter) => received.map(|()| Answer::Done),
                _ = &mut stop => Ok(Answer::Stopped),
            };
            self.let_go(handle);
            received
        };
        downloaded.await.map_err(|problem| problem.at(&format!("Could not download “{from}”.")))
    }

    async fn receive(&self, from: &SftpHandle, to: &Path, mut meter: Meter<'_>) -> Outcome<()> {
        let cannot_save = |error: io::Error| {
            Problem::new(format!("“{}” could not be saved: {error}", to.display()))
        };
        // Goes away by itself, unless it gets its final name below.
        let (file, unfinished) = part_beside(to).map_err(cannot_save)?.into_parts();
        // A private file stays private, even before this takes its place.
        rights::copy(to, &unfinished).map_err(cannot_save)?;
        let mut file = File::from_std(file);
        let mut parts = std::pin::pin!(self.parts(from, u64::MAX));
        while let Some(part) = parts.next().await {
            let part = part?;
            file.write_all(&part).await.map_err(cannot_save)?;
            meter.add(part.len());
            if part.len() < PART {
                break;
            }
        }
        // Some files never have as much in them as the server says.
        if meter.done < meter.total {
            let now = self.raw.fstat(from.clone()).await;
            if !now.is_ok_and(|now| now.attrs.size == Some(meter.total)) {
                return Err(got_shorter());
            }
        }
        // Only this tells whether the last part was written.
        file.flush().await.map_err(cannot_save)?;
        file.sync_all().await.map_err(cannot_save)?;
        drop(file.into_std().await);
        put_in_place(unfinished, to).await.map_err(cannot_save)
    }

    pub(super) async fn upload(
        &self,
        from: &Path,
        to: &RemotePath,
        replace: bool,
        mut stop: Stop,
        say: Say<'_>,
    ) -> Outcome<Answer> {
        let uploaded = async {
            let look = async {
                let source = Source::open(from, say).await?;
                Outcome::Ok((source, self.is_taken(to).await?))
            };
            // Nothing has changed on the server before this is over.
            let (source, is_taken) = tokio::select! {
                biased;
                _ = &mut stop => return Ok(Answer::Stopped),
                looked = look => looked?,
            };
            match is_taken {
                false => self.send_new(source, to, stop).await,
                true if !replace => Ok(Answer::Exists),
                true => self.send_over(source, to, stop).await,
            }
        };
        let what = format!("Could not upload “{}”.", from.display());
        uploaded.await.map_err(|problem| problem.at(&what))
    }

    /// Whether there is a file at the place where another one should go.
    async fn is_taken(&self, place: &RemotePath) -> Outcome<bool> {
        match self.look(place).await? {
            None => Ok(false),
            Some(it) if kind(&it) == Some(Kind::Folder) => {
                Err(Problem::new("There already is a folder with this name."))
            }
            Some(_) if may_be_file(&self.raw.stat(place.as_bytes()).await?.attrs) => Ok(true),
            Some(_) => Err(Problem::new("What is there now is not a file.")),
        }
    }

    async fn send_new(&self, source: Source<'_>, to: &RemotePath, stop: Stop) -> Outcome<Answer> {
        let name = part_name()?;
        let part = to.parent().map(|folder| folder.join(&name));
        let part = part.ok_or_else(|| Problem::new("This is not a place for a file."))?;
        // Never a file or a link that someone else put there.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let handle = self.open_file(&part, flags).await?;
        let sent = match self.send(source, handle, stop).await {
            Ok(Answer::Done) => self.give_name(&part, to).await,
            other => other,
        };
        if matches!(sent, Ok(Answer::Done)) {
            return sent;
        }
        let Err(error) = self.raw.remove(part.as_bytes()).await else { return sent };
        let Problem { reason, is_broken } =
            sent.err().unwrap_or_else(|| Problem::new("You stopped it."));
        let left = format!(" An unfinished copy may be left there. Its name is “{name}”.");
        Err(Problem {
            reason: reason + &left,
            is_broken: is_broken || Problem::from(error).is_broken,
        })
    }

    async fn give_name(&self, part: &RemotePath, to: &RemotePath) -> Outcome<Answer> {
        // Some servers would replace a file that appeared in the meantime.
        if self.look(to).await?.is_some() {
            return Ok(Answer::Exists);
        }
        self.raw.rename(part.as_bytes(), to.as_bytes()).await?;
        Ok(Answer::Done)
    }

    /// Writes into a file that is already there. It keeps its owner, its
    /// permissions and the links to it, which a new file would not have.
    async fn send_over(&self, source: Source<'_>, to: &RemotePath, stop: Stop) -> Outcome<Answer> {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
        let handle = self.open_file(to, flags).await?;
        let damage = " The file on the server is incomplete now.";
        match self.send(source, handle, stop).await {
            Ok(Answer::Stopped) => Err(Problem::new(format!("You stopped it.{damage}"))),
            Err(problem) => Err(Problem { reason: problem.reason + damage, ..problem }),
            sent => sent,
        }
    }

    /// Sends everything and closes the file, unless it is stopped before.
    async fn send(&self, source: Source<'_>, to: SftpHandle, mut stop: Stop) -> Outcome<Answer> {
        let sent = tokio::select! {
            sent = self.send_parts(source, &to) => sent,
            _ = &mut stop => {
                self.let_go(to);
                return Ok(Answer::Stopped);
            }
        };
        if let Err(problem) = sent {
            self.let_go(to);
            return Err(problem);
        }
        // Some servers only notice here that the disk is full.
        self.raw.close(to).await?;
        Ok(Answer::Done)
    }

    async fn send_parts(&self, mut source: Source<'_>, to: &SftpHandle) -> Outcome<()> {
        let mut waiting = VecDeque::new();
        let mut flow = Flow::new();
        let mut start = 0;
        loop {
            let part = source.next().await?;
            let is_last = part.is_empty();
            if is_last && start < source.meter.total {
                return Err(got_shorter());
            }
            if !is_last {
                let written = self.raw.write_nowait(to, start, &part)?;
                waiting.push_back((written, part.len(), Instant::now()));
                start += part.len() as u64;
            }
            while waiting.len() >= flow.parts || is_last {
                let Some((written, length, asked)) = waiting.pop_front() else { return Ok(()) };
                written.await?;
                flow.answered(asked.elapsed());
                source.meter.add(length);
            }
        }
    }
}

/// A file on this computer that is being sent.
struct Source<'a> {
    file: File,
    /// The next part. Whoever has a source knows that its file can be read.
    ahead: Vec<u8>,
    meter: Meter<'a>,
}

impl<'a> Source<'a> {
    async fn open(path: &Path, say: Say<'a>) -> Outcome<Self> {
        let file = File::open(path).await.map_err(cannot_read)?;
        let about = file.metadata().await.map_err(cannot_read)?;
        if !about.is_file() {
            return Err(Problem::new("It is not a file."));
        }
        let mut source = Self { file, ahead: Vec::new(), meter: Meter::new(about.len(), say) };
        source.next().await?;
        Ok(source)
    }

    /// The next part of the file. An empty one means that this was all.
    async fn next(&mut self) -> Outcome<Vec<u8>> {
        let mut part = Vec::with_capacity(PART);
        let read = (&mut self.file).take(PART as u64).read_to_end(&mut part).await;
        read.map_err(cannot_read)?;
        Ok(std::mem::replace(&mut self.ahead, part))
    }
}

fn cannot_read(error: io::Error) -> Problem {
    Problem::new(format!("It could not be read: {error}"))
}

fn got_shorter() -> Problem {
    Problem::new("The file got shorter in the meantime. Try again.")
}

/// Counts what has arrived and passes it on, but no more often than anyone can
/// follow.
struct Meter<'a> {
    done: u64,
    total: u64,
    told: Option<Instant>,
    say: Say<'a>,
}

impl<'a> Meter<'a> {
    fn new(total: u64, say: Say<'a>) -> Self {
        Self { done: 0, total, told: None, say }
    }

    fn add(&mut self, bytes: usize) {
        self.done += bytes as u64;
        if self.told.is_none_or(|told| told.elapsed() >= PROGRESS) {
            self.told = Some(Instant::now());
            (self.say)(Answer::Moved { done: self.done, total: self.total });
        }
    }
}

/// An empty file in the folder of `path`, so it can take that place at once.
fn part_beside(path: &Path) -> io::Result<NamedTempFile> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut part = tempfile::Builder::new();
    part.prefix(PART_PREFIX).suffix(PART_SUFFIX);
    // Like any other new file, and not only for this person.
    #[cfg(unix)]
    part.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    part.tempfile_in(folder)
}

/// Gives a finished file its name. On Windows a virus scanner that looks at it
/// is in the way for a moment.
async fn put_in_place(mut file: TempPath, to: &Path) -> io::Result<()> {
    for _ in 1..TRIES {
        let Err(problem) = file.persist(to) else { return Ok(()) };
        file = problem.path;
        tokio::time::sleep(TRY_AGAIN).await;
    }
    file.persist(to).map_err(|problem| problem.error)
}

/// A name for an unfinished file on the server that nobody else uses.
fn part_name() -> Outcome<FileName> {
    let number = getrandom::u64()
        .map_err(|error| Problem::new(format!("The system has no random numbers: {error}")))?;
    let name = format!("{PART_PREFIX}{number:016x}{PART_SUFFIX}");
    FileName::new(name.as_bytes()).ok_or_else(|| Problem::new("There is no free name."))
}
