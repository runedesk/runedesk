//! The files of the test server. They are only in memory, so a test can have
//! links, names and refusals that the computer it runs on would not allow.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
    StatusCode, Version,
};

/// When everything in the fixture was changed: 2 March 2026, 04:05:06 UTC.
pub const CHANGED: u32 = 1_772_424_306;
pub const HOME: &str = "/home/dev";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Folder,
    File(Vec<u8>),
    /// Where it leads, from the folder it is in or from the root.
    Link(Vec<u8>),
    Device,
}

/// Everything on the server, by its full path.
pub struct Disk {
    pub nodes: BTreeMap<Vec<u8>, (Node, u32)>,
    /// What this person may not touch.
    pub denied: HashSet<Vec<u8>>,
    /// Every request, in order.
    pub requests: Vec<String>,
    /// How long it takes to read, to write and to list. Tests change it while
    /// something is going on.
    pub pace: Duration,
    /// How long an open for writing takes after it has emptied the file.
    pub after_truncate: Duration,
    /// The most it sends for one request to read.
    pub most: usize,
    /// How much still fits on it.
    pub room: usize,
    /// Whether it only says that it is full once a file is closed.
    pub full_at_the_end: bool,
    /// Whether it says what is a file and what is a folder.
    pub tells_kinds: bool,
    /// Whether a list also has every line as `ls -l` would write it.
    pub writes_lines: bool,
    /// How large it says every file is, if that is not true.
    pub claims: Option<u64>,
    /// What it says the full path of everything is, if that is not true.
    pub real: Option<Vec<u8>>,
    /// How long the names are that it makes up for as long as anyone asks.
    pub invents: Option<usize>,
    /// How often it was asked for more names.
    pub reads: usize,
    /// Whether a list ends with an empty answer.
    pub ends_with_nothing: bool,
    /// Whether reading fails where a list or a file should go on.
    pub is_worn: bool,
    /// Whether it lets nobody delete a file.
    pub keeps_files: bool,
    /// How many files and folders are open.
    pub open: usize,
    /// Whether renaming replaces what is in the way.
    pub replaces: bool,
    /// Something that shows up right before the next rename.
    pub surprise: Option<(Vec<u8>, Node)>,
    /// Whether it lets people see any files at all.
    pub offers_files: bool,
    /// How many channels for files were opened.
    pub channels: usize,
    /// Whether the next request ends the channel instead of an answer.
    pub hangs_up: bool,
}

pub type SharedDisk = Arc<Mutex<Disk>>;

impl Default for Disk {
    fn default() -> Self {
        let mut disk = Self {
            nodes: BTreeMap::new(),
            denied: HashSet::new(),
            requests: Vec::new(),
            pace: Duration::ZERO,
            after_truncate: Duration::ZERO,
            most: usize::MAX,
            room: usize::MAX,
            full_at_the_end: false,
            tells_kinds: true,
            writes_lines: false,
            claims: None,
            real: None,
            invents: None,
            reads: 0,
            ends_with_nothing: false,
            is_worn: false,
            keeps_files: false,
            open: 0,
            replaces: false,
            surprise: None,
            offers_files: true,
            channels: 0,
            hangs_up: false,
        };
        for folder in ["/", "/home", HOME, "/home/dev/Documents", "/srv", "/srv/www"] {
            disk.put(folder, Node::Folder);
        }
        disk.put("/home/dev/notes.txt", Node::File(b"first line\nsecond line\n".to_vec()));
        disk.put("/home/dev/.profile", Node::File(b"export EDITOR=vi\n".to_vec()));
        disk.put("/home/dev/site", Node::Link(b"/srv/www".to_vec()));
        disk.put("/srv/www/index.html", Node::File(b"<h1>It works</h1>\n".to_vec()));
        disk
    }
}

impl Disk {
    pub fn put(&mut self, path: impl AsRef<[u8]>, node: Node) {
        let mode = match node {
            Node::Folder => 0o040_755,
            Node::File(_) => 0o100_644,
            Node::Link(_) => 0o120_777,
            Node::Device => 0o020_660,
        };
        self.nodes.insert(path.as_ref().to_vec(), (node, mode));
    }

    pub fn file(&self, path: impl AsRef<[u8]>) -> Option<&[u8]> {
        match self.nodes.get(path.as_ref()) {
            Some((Node::File(bytes), _)) => Some(bytes),
            _ => None,
        }
    }

    /// The full paths of everything in a folder.
    pub fn inside(&self, folder: impl AsRef<[u8]>) -> Vec<Vec<u8>> {
        let is_inside = |path: &&Vec<u8>| parent(path).as_deref() == Some(folder.as_ref());
        self.nodes.keys().filter(is_inside).cloned().collect()
    }

    /// The path without `.`, `..` and links. Only what a last link leads to is
    /// left out if `follow` is not set.
    fn resolve(&self, path: &[u8], follow: bool) -> Result<Vec<u8>, StatusCode> {
        self.walk(path, follow, 0)
    }

    fn walk(&self, path: &[u8], follow: bool, depth: usize) -> Result<Vec<u8>, StatusCode> {
        if depth > 8 {
            return Err(StatusCode::Failure);
        }
        let path = if path.starts_with(b"/") { path.to_vec() } else { join(HOME.as_bytes(), path) };
        let mut parts =
            path.split(|byte| *byte == b'/').filter(|it| !matches!(*it, b"" | b".")).peekable();
        let mut at = b"/".to_vec();
        while let Some(part) = parts.next() {
            if part == b".." {
                at = parent(&at).unwrap_or_else(|| b"/".to_vec());
                continue;
            }
            let next = join(&at, part);
            at = match self.nodes.get(&next) {
                Some((Node::Link(target), _)) if follow || parts.peek().is_some() => {
                    let from_here =
                        if target.starts_with(b"/") { target.clone() } else { join(&at, target) };
                    self.walk(&from_here, true, depth + 1)?
                }
                Some((Node::File(_) | Node::Device, _)) if parts.peek().is_some() => {
                    return Err(StatusCode::NoSuchFile);
                }
                None if parts.peek().is_some() => return Err(StatusCode::NoSuchFile),
                _ => next,
            };
        }
        Ok(at)
    }

    fn look(&self, path: &[u8], follow: bool) -> Result<(Vec<u8>, FileAttributes), StatusCode> {
        let path = self.resolve(path, follow)?;
        let (node, mode) = self.nodes.get(&path).ok_or(StatusCode::NoSuchFile)?;
        let mut attributes = self.attributes(node, *mode);
        if let (Node::File(_), Some(size)) = (node, self.claims) {
            attributes.size = Some(size);
        }
        Ok((path, attributes))
    }

    fn attributes(&self, node: &Node, mode: u32) -> FileAttributes {
        let size = match node {
            Node::File(bytes) => bytes.len(),
            Node::Link(target) => target.len(),
            Node::Folder | Node::Device => 4096,
        };
        FileAttributes {
            size: Some(size as u64),
            permissions: self.tells_kinds.then_some(mode),
            mtime: Some(CHANGED),
            ..FileAttributes::empty()
        }
    }

    /// One of the entries of a folder, as a list has it.
    fn entry(&self, path: &[u8]) -> File {
        let name = path[path.iter().rposition(|byte| *byte == b'/').unwrap() + 1..].to_vec();
        let (node, mode) = &self.nodes[path];
        let kind = match node {
            Node::Folder => 'd',
            Node::File(_) => '-',
            Node::Link(_) => 'l',
            Node::Device => 'c',
        };
        let line = format!("{kind}rw-r--r--    1 dev      dev            23 Mar  2 04:05 a name");
        File {
            filename: name.into(),
            longname: if self.writes_lines { line } else { String::new() },
            attrs: self.attributes(node, *mode),
        }
    }

    fn check(&self, path: &[u8]) -> Result<(), StatusCode> {
        let is_denied = self.denied.contains(path)
            || parent(path).is_some_and(|parent| self.denied.contains(&parent));
        if is_denied { Err(StatusCode::PermissionDenied) } else { Ok(()) }
    }
}

fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    let slash: &[u8] = if folder.ends_with(b"/") { b"" } else { b"/" };
    [folder, slash, name].concat()
}

fn parent(path: &[u8]) -> Option<Vec<u8>> {
    let end = path.iter().rposition(|byte| *byte == b'/')?;
    (path.len() > 1).then(|| path[..end.max(1)].to_vec())
}

/// One channel for files.
pub struct Files {
    disk: SharedDisk,
    next: u32,
    files: HashMap<SftpHandle, Vec<u8>>,
    /// What has not been listed yet.
    folders: HashMap<SftpHandle, Vec<File>>,
}

impl Files {
    pub fn new(disk: SharedDisk) -> Self {
        disk.lock().unwrap().channels += 1;
        Self { disk, next: 0, files: HashMap::new(), folders: HashMap::new() }
    }

    fn note(&self, request: &str, path: &SftpString) {
        self.disk.lock().unwrap().requests.push(format!("{request} {path}"));
    }

    async fn take_time(&self) {
        let pace = self.disk.lock().unwrap().pace;
        if !pace.is_zero() {
            tokio::time::sleep(pace).await;
        }
    }

    fn handle(&mut self) -> SftpHandle {
        self.disk.lock().unwrap().open += 1;
        self.next += 1;
        SftpHandle::from(self.next.to_be_bytes().to_vec())
    }
}

fn done(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
        self.note("realpath", &path);
        let hangs_up = std::mem::take(&mut self.disk.lock().unwrap().hangs_up);
        if hangs_up {
            // Its channel goes away together with this.
            panic!("the test wanted this");
        }
        self.take_time().await;
        let disk = self.disk.lock().unwrap();
        let real = disk.resolve(path.as_bytes(), true)?;
        Ok(Name { id, files: vec![File::dummy(disk.real.clone().unwrap_or(real))] })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        self.note("stat", &path);
        Ok(Attrs { id, attrs: self.disk.lock().unwrap().look(path.as_bytes(), true)?.1 })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        self.note("lstat", &path);
        self.take_time().await;
        Ok(Attrs { id, attrs: self.disk.lock().unwrap().look(path.as_bytes(), false)?.1 })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, StatusCode> {
        let path = self.files.get(&handle).ok_or(StatusCode::Failure)?;
        Ok(Attrs { id, attrs: self.disk.lock().unwrap().look(path, true)?.1 })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        self.note("opendir", &path);
        self.take_time().await;
        let files = {
            let disk = self.disk.lock().unwrap();
            let folder = disk.resolve(path.as_bytes(), true)?;
            disk.check(&folder)?;
            if !matches!(disk.nodes.get(&folder), Some((Node::Folder, _))) {
                return Err(StatusCode::NoSuchFile);
            }
            let dots = [b".".to_vec(), b"..".to_vec()].map(File::dummy);
            let inside = disk.inside(&folder).into_iter().map(|path| disk.entry(&path));
            dots.into_iter().chain(inside).collect()
        };
        let handle = self.handle();
        self.folders.insert(handle.clone(), files);
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let rest = self.folders.get_mut(&handle).ok_or(StatusCode::Failure)?;
        let mut files: Vec<_> = rest.drain(..rest.len().min(100)).collect();
        let (invents, ends_with_nothing) = {
            let mut disk = self.disk.lock().unwrap();
            disk.reads += 1;
            if files.is_empty() && disk.is_worn {
                return Err(StatusCode::Failure);
            }
            (disk.invents.map(|length| (length, disk.reads)), disk.ends_with_nothing)
        };
        if let Some((length, reads)) = invents {
            self.take_time().await;
            let invent = |number| File::dummy(format!("{reads:0length$}.{number:02}"));
            files.extend((0..100).map(invent));
        }
        let is_over = files.is_empty() && !ends_with_nothing;
        if is_over { Err(StatusCode::Eof) } else { Ok(Name { id, files }) }
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let request = match flags.contains(OpenFlags::WRITE) {
            true if flags.contains(OpenFlags::EXCLUDE) => "write new",
            true => "write",
            false => "read",
        };
        self.note(request, &path);
        // The protocol does not allow one without the other.
        if flags.contains(OpenFlags::TRUNCATE) && !flags.contains(OpenFlags::CREATE) {
            return Err(StatusCode::BadMessage);
        }
        let path = {
            let mut disk = self.disk.lock().unwrap();
            let is_new = flags.contains(OpenFlags::EXCLUDE);
            let path = disk.resolve(path.as_bytes(), !is_new)?;
            disk.check(&path)?;
            match (disk.nodes.contains_key(&path), flags.contains(OpenFlags::CREATE)) {
                (true, _) if is_new => return Err(StatusCode::Failure),
                (false, false) => return Err(StatusCode::NoSuchFile),
                (false, true) => disk.put(&path, Node::File(Vec::new())),
                (true, _) => {}
            }
            if let Some((Node::File(bytes), _)) = disk.nodes.get_mut(&path)
                && flags.contains(OpenFlags::TRUNCATE)
            {
                bytes.clear();
            }
            path
        };
        if flags.contains(OpenFlags::TRUNCATE) {
            let delay = self.disk.lock().unwrap().after_truncate;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }
        let handle = self.handle();
        self.files.insert(handle.clone(), path);
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusCode> {
        let was_open = self.files.remove(&handle).is_some();
        if was_open && self.disk.lock().unwrap().full_at_the_end {
            self.disk.lock().unwrap().open -= 1;
            return Err(StatusCode::Failure);
        }
        let known = was_open || self.folders.remove(&handle).is_some();
        if !known {
            return Err(StatusCode::Failure);
        }
        self.disk.lock().unwrap().open -= 1;
        Ok(done(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        length: u32,
    ) -> Result<Data, StatusCode> {
        self.take_time().await;
        let path = self.files.get(&handle).ok_or(StatusCode::Failure)?;
        let disk = self.disk.lock().unwrap();
        if disk.is_worn && offset > 0 {
            return Err(StatusCode::Failure);
        }
        let bytes = disk.file(path).ok_or(StatusCode::NoSuchFile)?;
        let rest = bytes.get(offset as usize..).filter(|rest| !rest.is_empty());
        let rest = rest.ok_or(StatusCode::Eof)?;
        let data = rest[..rest.len().min(length as usize).min(disk.most)].to_vec();
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        self.take_time().await;
        let path = self.files.get(&handle).ok_or(StatusCode::Failure)?;
        let mut disk = self.disk.lock().unwrap();
        disk.room = disk.room.checked_sub(data.len()).ok_or(StatusCode::Failure)?;
        let Some((Node::File(bytes), _)) = disk.nodes.get_mut(path) else {
            return Err(StatusCode::NoSuchFile);
        };
        let end = offset as usize + data.len();
        bytes.resize(bytes.len().max(end), 0);
        bytes[offset as usize..end].copy_from_slice(&data);
        Ok(done(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        self.note("mkdir", &path);
        let mut disk = self.disk.lock().unwrap();
        let path = disk.resolve(path.as_bytes(), false)?;
        disk.check(&path)?;
        if disk.nodes.contains_key(&path) {
            return Err(StatusCode::Failure);
        }
        disk.put(path, Node::Folder);
        Ok(done(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        self.note("rmdir", &path);
        let mut disk = self.disk.lock().unwrap();
        let path = disk.resolve(path.as_bytes(), false)?;
        disk.check(&path)?;
        if !matches!(disk.nodes.get(&path), Some((Node::Folder, _)))
            || !disk.inside(&path).is_empty()
        {
            return Err(StatusCode::Failure);
        }
        disk.nodes.remove(&path);
        Ok(done(id))
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        self.note("remove", &path);
        let mut disk = self.disk.lock().unwrap();
        let path = disk.resolve(path.as_bytes(), false)?;
        disk.check(&path)?;
        if disk.keeps_files {
            return Err(StatusCode::PermissionDenied);
        }
        match disk.nodes.get(&path) {
            None => return Err(StatusCode::NoSuchFile),
            Some((Node::Folder, _)) => return Err(StatusCode::Failure),
            Some(_) => disk.nodes.remove(&path),
        };
        Ok(done(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        from: SftpString,
        to: SftpString,
    ) -> Result<Status, StatusCode> {
        self.note("rename", &from);
        let mut disk = self.disk.lock().unwrap();
        if let Some((path, node)) = disk.surprise.take() {
            disk.put(path, node);
        }
        let (from, to) =
            (disk.resolve(from.as_bytes(), false)?, disk.resolve(to.as_bytes(), false)?);
        disk.check(&from)?;
        disk.check(&to)?;
        if disk.nodes.contains_key(&to) && !disk.replaces {
            return Err(StatusCode::Failure);
        }
        let node = disk.nodes.remove(&from).ok_or(StatusCode::NoSuchFile)?;
        disk.nodes.insert(to, node);
        Ok(done(id))
    }
}
