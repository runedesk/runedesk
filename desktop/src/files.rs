//! Files on a server: where they are, what is known about them, and what the
//! window and a connection say to each other about them.
//!
//! A [`RemotePath`] is never a [`PathBuf`], so a path on the server cannot end
//! up where one on this computer belongs, or the other way around.

use std::fmt;
use std::path::PathBuf;

use crate::model::Millis;

/// How much of a file a preview shows.
pub const PREVIEW: usize = 256 * 1024;
/// The largest file that is shown as a picture. A photo in full quality fits.
pub const PICTURE: usize = 32 * 1024 * 1024;

/// A path on a server. Servers do not have to use UTF-8, so it holds the bytes
/// they sent.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RemotePath(Vec<u8>);

impl RemotePath {
    pub fn new(path: impl Into<Vec<u8>>) -> Self {
        Self(path.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn is_absolute(&self) -> bool {
        self.0.starts_with(b"/")
    }

    /// The path of something in this folder.
    pub fn join(&self, name: &FileName) -> Self {
        self.append(&name.0)
    }

    fn append(&self, rest: &[u8]) -> Self {
        let slash: &[u8] = if self.0.ends_with(b"/") { b"" } else { b"/" };
        Self([&self.0, slash, rest].concat())
    }

    /// The folder this is in. The root is in none.
    pub fn parent(&self) -> Option<Self> {
        let name = self.name()?;
        let end = self.0.len() - name.0.len();
        let folder = self.0[..end].strip_suffix(b"/").unwrap_or(&self.0[..end]);
        Some(Self(if folder.is_empty() { b"/".to_vec() } else { folder.to_vec() }))
    }

    /// The last part of the path.
    pub fn name(&self) -> Option<FileName> {
        FileName::new(self.0.rsplit(|byte| *byte == b'/').next()?)
    }

    /// Every folder on the way here, from the root to this one.
    pub fn trail(&self) -> Vec<Self> {
        let mut trail = vec![self.clone()];
        while let Some(parent) = trail.last().and_then(Self::parent) {
            trail.push(parent);
        }
        trail.reverse();
        trail
    }

    /// The path as text that leads there again. `None` if text cannot hold it, or
    /// if pasting it could do more than that.
    pub fn exact(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok().filter(|text| !text.contains(char::is_control))
    }

    /// Whether what someone wrote leads to the same place from every folder.
    pub fn is_whole(typed: &str) -> bool {
        let is_on_drive = Self::on_drive(typed).is_some();
        typed.starts_with('/') || typed == "~" || typed.starts_with("~/") || is_on_drive
    }

    /// Where a path like `C:\out` leads. The SFTP server of Windows calls that `/C:/out`.
    /// `None` for all others.
    pub fn on_drive(typed: &str) -> Option<Self> {
        let [drive, b':', b'/' | b'\\', ..] = typed.as_bytes() else { return None };
        let path = || Self::new(format!("/{}", typed.replace('\\', "/")));
        drive.is_ascii_alphabetic().then(path)
    }

    /// Where `typed` leads from this folder. `~` stands for `home`.
    pub fn resolve(&self, typed: &str, home: &Self) -> Self {
        let typed = typed.trim();
        match typed.strip_prefix('~') {
            Some("") => home.clone(),
            Some(rest) if rest.starts_with('/') => home.append(rest.trim_matches('/').as_bytes()),
            _ if typed.starts_with('/') => Self::new(typed),
            _ => Self::on_drive(typed).unwrap_or_else(|| self.append(typed.as_bytes())),
        }
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<_> = self.0.split(|byte| *byte == b'/').map(readable).collect();
        out.write_str(&parts.join("/"))
    }
}

impl fmt::Debug for RemotePath {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "“{self}”")
    }
}

/// The name of one file or folder. It never leads anywhere else.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FileName(Vec<u8>);

impl FileName {
    /// `None` for what cannot be the name of a file.
    pub fn new(name: &[u8]) -> Option<Self> {
        let is_name = !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/');
        (is_name && !name.contains(&0)).then(|| Self(name.to_vec()))
    }

    /// Reads what someone typed, or says why it is not a name.
    pub fn typed(text: &str) -> Result<Self, &'static str> {
        match text.trim() {
            "" => Err("Enter a name."),
            "." | ".." => Err("This name stands for a folder that is already there."),
            name => Self::new(name.as_bytes()).ok_or("A name cannot contain a slash."),
        }
    }

    /// Whether people see exactly this name, and nothing is spelled out.
    pub fn is_shown_exactly(&self) -> bool {
        self.to_string().as_bytes() == self.0
    }

    pub fn is_hidden(&self) -> bool {
        self.0.starts_with(b".")
    }

    /// Something close to this that every system takes as the name of a file.
    pub fn for_this_computer(&self) -> String {
        const DEVICES: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
        let is_bad = |it: char| it.is_control() || r#"<>:"/\|?*"#.contains(it);
        let name: String = String::from_utf8_lossy(&self.0)
            .chars()
            .map(|it| if is_bad(it) || is_misleading(it) { '_' } else { it })
            .collect();
        let name = name.trim_end_matches(['.', ' ']);
        let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let is_number = |it: &str| it.chars().count() == 1 && "123456789¹²³".contains(it);
        let is_port =
            ["COM", "LPT"].iter().any(|port| stem.strip_prefix(port).is_some_and(is_number));
        if name.is_empty() || is_port || DEVICES.contains(&stem.as_str()) {
            return format!("_{name}");
        }
        name.to_owned()
    }
}

impl fmt::Display for FileName {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&readable(&self.0))
    }
}

impl fmt::Debug for FileName {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "“{self}”")
    }
}

/// What a name looks like on the screen. It can hold anything, so what could
/// not be seen, or would make it look like another name, is spelled out.
pub fn readable(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            if character.is_control() || is_misleading(character) {
                text.extend(character.escape_default());
            } else {
                text.push(character);
            }
        }
        text += &chunk.invalid().escape_ascii().to_string();
    }
    let rest = text.trim_start_matches(' ');
    let name = rest.trim_end_matches(' ');
    let spaces = |count: usize| r"\u{20}".repeat(count);
    spaces(text.len() - rest.len()) + name + &spaces(rest.len() - name.len())
}

/// Whether a character changes the order in which others are shown, starts
/// another line or cannot be seen.
pub(crate) fn is_misleading(character: char) -> bool {
    matches!(
        character,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}'
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    /// Something that stands for another file or folder.
    Link,
    /// A device, a socket or anything else that is not a file to read.
    Other,
}

/// One row of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: FileName,
    pub kind: Kind,
    /// The server may leave out any of these.
    pub size: Option<u64>,
    pub modified: Option<Millis>,
    pub mode: Option<u32>,
}

/// What was in a folder when the server listed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub folder: RemotePath,
    /// Where the server starts people off.
    pub home: RemotePath,
    entries: Vec<Entry>,
    /// How many entries are missing here, because what the server called them
    /// is not a name.
    pub left_out: usize,
    /// Whether the folder has even more than this.
    pub is_cut: bool,
}

impl Listing {
    pub fn new(folder: RemotePath, home: RemotePath, entries: Vec<Entry>, left_out: usize) -> Self {
        let mut listing = Self { folder, home, entries, left_out, is_cut: false };
        // Folders come first, and capitals make no difference.
        listing.entries.sort_by_cached_key(|entry| {
            let name = String::from_utf8_lossy(&entry.name.0).to_lowercase();
            (entry.kind != Kind::Folder, name, entry.name.0.clone())
        });
        listing
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

/// What is in a file. That can be a secret, so it is never part of a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Contents(pub Vec<u8>);

impl fmt::Debug for Contents {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} bytes", self.0.len())
    }
}

/// The start of a text file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub file: RemotePath,
    pub contents: Contents,
    /// Whether the file goes on after this.
    pub is_cut: bool,
}

/// Tells the requests of one screen apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ticket(pub u64);

/// What a screen tells a connection. The answers have the ticket of the work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    Start(Ticket, Work),
    Stop(Ticket),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Work {
    /// Lists a folder. `None` is the one the server starts in.
    List(Option<RemotePath>),
    /// Lists the folder or reads the text or the picture that a path leads to.
    Open(RemotePath),
    /// Reads a picture that a program in the terminal wrote about. If the path starts in no
    /// folder, that is the one of the program, or else this one. If nothing is there, the
    /// first of the others counts that leads to something.
    Look {
        path: String,
        or: Vec<String>,
        folder: Option<RemotePath>,
    },
    /// Writes a text file, but only if it still is what it was before. With `None`, it
    /// does not matter what is there now.
    Save {
        file: RemotePath,
        contents: Contents,
        before: Option<Contents>,
    },
    CreateFolder(RemotePath),
    Rename {
        from: RemotePath,
        to: RemotePath,
    },
    /// Removes a file, a link or an empty folder, but only if it still is what
    /// someone agreed to remove.
    Remove {
        path: RemotePath,
        kind: Kind,
    },
    Transfer(Transfer),
}

/// Work that takes a while, so it reports how far it is and can be stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transfer {
    /// Replaces what is at `to`. The picker has asked about that.
    Download {
        from: RemotePath,
        to: PathBuf,
    },
    Upload {
        from: PathBuf,
        to: RemotePath,
        replace: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Listed(Listing),
    Read(Preview),
    /// The whole file of a picture.
    Picture(Contents),
    /// So many bytes of a transfer are done. More answers follow.
    Moved {
        done: u64,
        total: u64,
    },
    Done,
    /// There already is a file where an upload would go.
    Exists,
    /// A file is not what it was before, so it was not saved.
    Changed,
    /// The work was stopped and left nothing behind.
    Stopped,
    Failed(String),
}

/// `rwxr-xr-x`, as `ls` shows it.
pub fn permissions(mode: u32) -> String {
    let bits = (0..9).rev().map(|bit| (mode >> bit & 1 == 1, bit % 3));
    bits.map(|(is_set, kind)| if is_set { ['x', 'w', 'r'][kind] } else { '-' }).collect()
}

/// A number of bytes, short enough for a column.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // What would be rounded up to 1024 is one of the next unit.
    while value >= 1023.5 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value < 9.95 { 1 } else { 0 };
    format!("{value:.digits$} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> RemotePath {
        RemotePath::new(text)
    }

    #[test]
    fn a_parent_is_the_folder_above_this_one() {
        let parent = |text| path(text).parent().map(|parent| parent.to_string());
        assert_eq!(parent("/var/log"), Some("/var".to_owned()));
        assert_eq!(parent("/var"), Some("/".to_owned()));
        assert_eq!(parent("/"), None);
        let trail: Vec<_> = path("/var/log/x").trail().iter().map(ToString::to_string).collect();
        assert_eq!(trail, ["/", "/var", "/var/log", "/var/log/x"]);
    }

    #[test]
    fn typed_paths_start_in_the_folder_in_front() {
        let resolve = |typed| path("/srv").resolve(typed, &path("/home/dev")).to_string();
        assert_eq!(resolve("www"), "/srv/www");
        assert_eq!(resolve(" ../etc "), "/srv/../etc", "the server knows what that means");
        assert_eq!(resolve("/var/log"), "/var/log");
        assert_eq!(resolve("~"), "/home/dev");
        assert_eq!(resolve("~/"), "/home/dev/");
        assert_eq!(resolve("~/notes/"), "/home/dev/notes");
        assert_eq!(resolve("~backup"), "/srv/~backup", "a file can have this name");
        assert_eq!(resolve(r"C:\My out\a.png"), "/C:/My out/a.png", "as SFTP on Windows wants it");
        assert_eq!(resolve("c:/"), "/c:/");
        assert_eq!(resolve("c:a"), "/srv/c:a");
        assert_eq!(path("/").resolve("etc", &path("/")).to_string(), "/etc");
    }

    #[test]
    fn only_a_name_is_a_name() {
        for bad in [b"".as_slice(), b".", b"..", b"a/b", b"/", b"a\0b"] {
            assert_eq!(FileName::new(bad), None, "{bad:?}");
        }
        for good in [b"a b".as_slice(), b"...", b".a", b"\xff", "ä".as_bytes()] {
            assert_eq!(FileName::new(good).unwrap().0, good);
        }
        assert_eq!(FileName::typed("  new  "), Ok(FileName(b"new".to_vec())));
        for bad in ["", "  ", ".", "..", "../up", "a/b"] {
            assert!(FileName::typed(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn names_that_look_like_others_are_spelled_out() {
        let shown = |name: &[u8]| FileName::new(name).unwrap().to_string();
        assert_eq!(shown("Übersicht 2026 ✓.txt".as_bytes()), "Übersicht 2026 ✓.txt");
        assert_eq!(shown(b"caf\xe9"), r"caf\xe9");
        assert_eq!(shown(b"a\nb\x1b[31m"), r"a\nb\u{1b}[31m");
        assert_eq!(shown("a\u{202e}txt.exe".as_bytes()), r"a\u{202e}txt.exe");
        assert_eq!(shown(b" a b  "), r"\u{20}a b\u{20}\u{20}");
        for hidden in "\u{ad}\u{200d}\u{2060}\u{206a}\u{3164}\u{fe0f}\u{e0041}".chars() {
            assert!(!shown(format!("a{hidden}").as_bytes()).contains(hidden), "{hidden:?}");
        }
        assert_eq!(path("/a /b\n").to_string(), r"/a\u{20}/b\n");
    }

    #[test]
    fn a_path_is_only_copied_if_it_leads_there_again() {
        assert_eq!(path("/srv/a \u{200d}").exact(), Some("/srv/a \u{200d}"));
        assert_eq!(path("/srv/a\nreboot\n").exact(), None);
        assert_eq!(RemotePath::new(b"/srv/caf\xe9".as_slice()).exact(), None);
    }

    #[test]
    fn a_download_gets_a_name_that_works_here() {
        let local = |name: &str| FileName::new(name.as_bytes()).unwrap().for_this_computer();
        assert_eq!(local("notes.txt"), "notes.txt");
        assert_eq!(local(".bashrc"), ".bashrc");
        assert_eq!(local(r"..\..\evil:stream.exe"), ".._.._evil_stream.exe");
        assert_eq!(local("a\u{202e}txt.exe"), "a_txt.exe");
        assert_eq!(local("trailing. . "), "trailing");
        for device in ["con", "NUL.txt", "com1", "LPT9.log", "aux .txt"] {
            assert_eq!(local(device), format!("_{device}"));
        }
        for fine in ["console", "com10", "coma.txt"] {
            assert_eq!(local(fine), fine);
        }
        assert_eq!(local("..."), "_");
    }

    #[test]
    fn folders_come_first_and_capitals_do_not_matter() {
        let entry = |name: &str, kind| Entry {
            name: FileName::new(name.as_bytes()).unwrap(),
            kind,
            size: None,
            modified: None,
            mode: None,
        };
        let entries = vec![
            entry("b", Kind::File),
            entry("Z", Kind::Folder),
            entry("C", Kind::Link),
            entry("a", Kind::File),
            entry("y", Kind::Folder),
            entry("A", Kind::File),
        ];
        let listing = Listing::new(path("/"), path("/"), entries, 0);
        let names: Vec<_> = listing.entries().iter().map(|it| it.name.to_string()).collect();
        assert_eq!(names, ["y", "Z", "A", "a", "b", "C"]);
    }

    #[test]
    fn sizes_and_permissions_read_like_in_a_shell() {
        assert_eq!(
            (permissions(0o100_755), permissions(0o640)),
            ("rwxr-xr-x".into(), "rw-r-----".into())
        );
        let sizes = [0, 1023, 1024, 1536, 10 * 1024, 1_048_575, 5 << 20, u64::MAX];
        let sizes = sizes.map(size);
        assert_eq!(
            sizes,
            ["0 B", "1023 B", "1.0 KB", "1.5 KB", "10 KB", "1.0 MB", "5.0 MB", "16384 PB"]
        );
    }
}
