//! Reads the pictures that programs in a terminal on this computer write about.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::files::{Contents, PICTURE, RemotePath};
use crate::picture;
use crate::platform::programs;
use crate::working_directory;

/// Where a path can start.
#[derive(Clone, Default)]
pub struct Places {
    /// The process of the shell. It and its programs may be anywhere by now.
    pub shell: Option<u32>,
    /// The folder that the shell started in.
    pub start: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

impl Places {
    /// Reads the picture that a path leads to, or says why it cannot. The first of the
    /// `others` counts that is there if this one is not. The shell may have said in which
    /// `folder` it is.
    pub fn read(
        &self,
        path: &str,
        others: &[String],
        folder: Option<RemotePath>,
    ) -> Result<Contents, String> {
        let find = |path: &str| self.find(path, folder.as_ref());
        let found = find(path)
            .or_else(|reason| others.iter().find_map(|other| find(other).ok()).ok_or(reason));
        found
            .and_then(|file| read(&file))
            .map_err(|reason| format!("Could not open “{path}”. {reason}"))
    }

    /// The program that wrote a path may be any of those that run in the terminal, so the
    /// first folder counts that has such a file.
    fn find(&self, path: &str, folder: Option<&RemotePath>) -> Result<PathBuf, String> {
        const MISSING: &str = "It is not there.";
        let path = on_a_drive(path);
        if leads_elsewhere(&path) || !picture::is_name_of_one(&path) {
            return Err("RuneDesk only opens pictures on the drives of this computer.".to_owned());
        }
        if Path::new(&path).is_absolute() || Path::new(&path).starts_with("~") {
            let file = working_directory::in_home(&path, self.home.as_deref())?;
            return file.exists().then_some(file).ok_or_else(|| MISSING.to_owned());
        }
        let folder = folder.and_then(|folder| folder.exact().map(on_a_drive));
        // Anything in the terminal can say so.
        let folder = folder.filter(|folder| !leads_elsewhere(folder)).map(PathBuf::from);
        let mut folders: Vec<_> = folder.into_iter().collect();
        folders.extend(self.shell.map(programs::folders).unwrap_or_default());
        folders.extend(self.start.clone());
        let mut files = folders.iter().map(|folder| folder.join(&path));
        files
            .find(|file| file.is_file())
            .ok_or_else(|| "It is not in the folder of any program in this terminal.".to_owned())
    }
}

/// Git Bash, in which Claude Code runs its commands on Windows, writes `/c/` for `C:/`. In a
/// report of a shell it is `/C:/`.
fn on_a_drive(path: &str) -> String {
    match path.as_bytes() {
        [b'/', drive, b'/', ..] if cfg!(windows) && drive.is_ascii_alphabetic() => {
            format!("{}:{}", char::from(*drive), &path[2..])
        }
        [b'/', drive, b':', b'/', ..] if cfg!(windows) && drive.is_ascii_alphabetic() => {
            path[1..].to_owned()
        }
        _ => path.to_owned(),
    }
}

/// Whether a path leads to another computer or to a device. Windows would sign in to that
/// computer with the account of whoever clicked, and anything can write such a path.
fn leads_elsewhere(path: &str) -> bool {
    let is_share = matches!(path.as_bytes(), [b'/' | b'\\', b'/' | b'\\' | b'?', ..]);
    let is_other = match Path::new(path).components().next() {
        Some(Component::Prefix(prefix)) => !matches!(prefix.kind(), Prefix::Disk(_)),
        _ => false,
    };
    cfg!(windows) && (is_share || is_other)
}

fn read(path: &Path) -> Result<Contents, String> {
    let about = path.metadata().map_err(|error| error.to_string())?;
    // Others may never end.
    if !about.is_file() {
        return Err("It is not a file.".to_owned());
    }
    let mut bytes = Vec::new();
    let file = File::open(path).map_err(|error| error.to_string())?;
    // One byte more tells whether there is more.
    let mut start = file.take(PICTURE as u64 + 1);
    start.read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() > PICTURE {
        return Err("It is too large to show it here.".to_owned());
    }
    Ok(Contents(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_found_from_the_home_and_the_start_folder() {
        let folder = tempfile::tempdir().unwrap();
        let (home, start) = (folder.path().join("home"), folder.path().join("a b"));
        for place in [&home, &start.join("out")] {
            std::fs::create_dir_all(place).unwrap();
        }
        std::fs::write(home.join("h.png"), "home").unwrap();
        std::fs::write(start.join("out/s.png"), "start").unwrap();
        std::fs::write(start.join("~s.png"), "start").unwrap();
        std::fs::write(start.join("secret.txt"), "secret").unwrap();
        let whole = start.join("out").join("s.png").display().to_string();
        let places = Places { shell: None, start: Some(start), home: Some(home) };
        let read = |path: &str| places.read(path, &[], None).map(|contents| contents.0);
        for (path, contents) in [
            ("~/h.png", "home"),
            ("out/s.png", "start"),
            ("./out/s.png", "start"),
            ("~s.png", "start"),
            (&whole, "start"),
        ] {
            assert_eq!(read(path), Ok(contents.into()), "{path}");
        }
        let others = ["no.png", "~/h.png", "out/s.png"].map(str::to_owned);
        let read_any = |path| places.read(path, &others, None).map(|contents| contents.0);
        assert_eq!(read_any("out as s.png"), Ok(b"home".to_vec()));
        assert_eq!(read_any("out/s.png"), Ok(b"start".to_vec()));
        let missing = places.read("a.png", &others[..1], None).unwrap_err();
        assert!(missing.contains("“a.png”"), "{missing}");
        for path in ["h.png", "~/s.png", "secret.txt", "out", "", "/s.png"] {
            assert!(read(path).unwrap_err().contains(path), "{path}");
        }
    }

    #[test]
    fn the_folder_that_the_shell_reports_comes_first() {
        let folder = tempfile::tempdir().unwrap();
        let [start, now] = ["start", "now"].map(|name| folder.path().join(name));
        for place in [&start, &now] {
            std::fs::create_dir(place).unwrap();
            std::fs::write(place.join("a.png"), place.file_name().unwrap().as_encoded_bytes())
                .unwrap();
        }
        // As a shell reports it, so `/C:/now` on Windows.
        let reported = now.to_str().unwrap().replace('\\', "/");
        let reported = RemotePath::new(format!("/{}", reported.trim_start_matches('/')));
        let places = Places { start: Some(start), ..Places::default() };
        let read = |folder| places.read("a.png", &[], folder).map(|contents| contents.0);
        assert_eq!(read(Some(reported)), Ok(b"now".to_vec()));
        assert_eq!(read(Some(RemotePath::new("/not/there"))), Ok(b"start".to_vec()));
        assert_eq!(read(None), Ok(b"start".to_vec()));
    }

    #[test]
    fn a_folder_and_a_huge_file_are_no_pictures() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("a.png")).unwrap();
        let huge = File::create(folder.path().join("b.png")).unwrap();
        huge.set_len(PICTURE as u64 + 1).unwrap();
        let places = Places { start: Some(folder.path().to_owned()), ..Places::default() };
        assert!(places.read("a.png", &[], None).is_err());
        assert!(
            places.read("b.png", &[], None).unwrap_err().ends_with("too large to show it here.")
        );
    }

    #[cfg(windows)]
    #[test]
    fn nothing_opens_another_computer_or_a_device() {
        for path in [
            r"\\evil.example\share\a.png",
            "//evil.example/share/a.png",
            r"\/evil.example/a.png",
            r"\\?\UNC\evil.example\share\a.png",
            r"\??\UNC\evil.example\share\a.png",
            r"\\.\pipe\a.png",
            r"\\?\C:\a.png",
        ] {
            assert!(leads_elsewhere(path), "{path}");
            assert!(
                Places::default().read(path, &[], None).unwrap_err().contains("only opens"),
                "{path}"
            );
        }
        for path in
            [r"C:\a.png", "C:/a.png", r"\a\b.png", "/a.png", "a.png", r"..\a.png", "~/a.png"]
        {
            assert!(!leads_elsewhere(path), "{path}");
        }
        assert_eq!(on_a_drive("/d/x/a.png"), "d:/x/a.png");
        assert_eq!(on_a_drive("/D:/x/a.png"), "D:/x/a.png");
    }

    #[test]
    fn the_folder_of_a_program_in_the_shell_counts() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("p.png"), "program").unwrap();
        let mut program = std::process::Command::new(if cfg!(windows) { "cmd" } else { "cat" });
        let input = std::process::Stdio::piped();
        let output = std::process::Stdio::null();
        let mut program =
            program.current_dir(folder.path()).stdin(input).stdout(output).spawn().unwrap();
        // The test itself is the shell.
        let places = Places { shell: Some(std::process::id()), ..Places::default() };
        let found = places.read("p.png", &[], None);
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(found, Ok(Contents(b"program".to_vec())));
    }
}
