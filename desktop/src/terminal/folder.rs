//! Which folder the shell is in: what the server knows about it, or what it says
//! itself (OSC 7).

use alacritty_terminal::vte::{Params, Parser, Perform};

use super::limit::CUT;
use super::questions::Question;
use crate::files::{RemotePath, readable};

/// Listens to everything a terminal prints. Nothing is ever typed to find out.
#[derive(Default)]
pub struct Listener {
    parser: Parser,
    heard: Heard,
    lookup: Lookup,
}

/// What the server knows about the shell. It cannot be wrong about the computer,
/// so what the shell says only matters without it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Lookup {
    /// It has not been asked, or has not answered yet.
    #[default]
    Pending,
    Found(RemotePath),
    Impossible,
}

/// Has bash say which folder it is in, as a line for its startup file. It keeps
/// the exit status for whatever comes after it.
pub const BASH_REPORT: &str = concat!(
    r#"report_folder() { local status=$? folder=${PWD//%/%25}; "#,
    r#"printf '\033]7;file://%s%s\033\\' "$HOSTNAME" "${folder//[[:cntrl:]]/_}"; "#,
    r#"return $status; }; "#,
    r#"PROMPT_COMMAND="report_folder${PROMPT_COMMAND:+;$PROMPT_COMMAND}""#
);

/// Where the shell is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// That is still being looked up.
    Pending,
    /// The server cannot tell, and the shell has not said so.
    Unknown,
    /// In this folder on the computer that RuneDesk signed in to.
    Here(RemotePath),
    /// On the computer with this name, which may be another one.
    Somewhere(String),
}

#[derive(Default)]
struct Heard {
    /// What the computer calls itself that RuneDesk signed in to. Someone may go
    /// on to others from there, and their folders are not here.
    host: Option<Vec<u8>>,
    /// Whether anything was typed. From then on, a report can come from anywhere.
    has_input: bool,
    /// The last report, if it is not clear whether it is from here.
    unclear: Option<(Vec<u8>, RemotePath)>,
    folder: Option<RemotePath>,
    questions: Vec<Question>,
}

impl Listener {
    pub fn listen(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.heard, bytes);
    }

    /// What programs asked since the last time.
    pub fn questions(&mut self) -> impl Iterator<Item = Question> {
        self.heard.questions.drain(..)
    }

    /// Something was typed into the shell.
    pub fn note_input(&mut self) {
        self.heard.has_input = true;
    }

    pub fn place(&self) -> Place {
        match (&self.lookup, &self.heard.folder, &self.heard.unclear) {
            (Lookup::Pending, ..) => Place::Pending,
            (Lookup::Found(folder), ..) | (_, Some(folder), _) => Place::Here(folder.clone()),
            (_, None, Some((host, _))) => Place::Somewhere(readable(host)),
            (_, None, None) => Place::Unknown,
        }
    }

    /// The folder, also while nobody has asked the server.
    pub fn folder(&self) -> Option<RemotePath> {
        match &self.lookup {
            Lookup::Found(folder) => Some(folder.clone()),
            _ => self.heard.folder.clone(),
        }
    }

    pub fn is_looked_up(&self) -> bool {
        matches!(self.lookup, Lookup::Found(_))
    }

    /// Returns whether that is news.
    pub fn set_lookup(&mut self, lookup: Lookup) -> bool {
        let is_new = self.lookup != lookup;
        self.lookup = lookup;
        is_new
    }

    /// Someone says that the shell is on the right computer.
    pub fn accept(&mut self) {
        if let Some((host, folder)) = self.heard.unclear.take() {
            (self.heard.host, self.heard.folder) = (Some(host), Some(folder));
        }
    }
}

impl Perform for Heard {
    fn csi_dispatch(&mut self, params: &Params, between: &[u8], is_cut: bool, action: char) {
        self.questions.extend(Question::read(params, between, action).filter(|_| !is_cut));
    }

    fn osc_dispatch(&mut self, parts: &[&[u8]], _: bool) {
        // The parser drops whatever comes after this many.
        const MOST_PARTS: usize = 16;
        let [b"7", address @ ..] = parts else { return };
        if parts.len() == MOST_PARTS {
            return;
        }
        // A semicolon in the address is not the end of it.
        let Some((host, folder)) = read(&address.join(&b';')) else { return };
        if self.host.is_none() && self.has_input {
            self.unclear = Some((host, folder));
        } else if *self.host.get_or_insert_with(|| host.clone()) == host {
            self.folder = Some(folder);
        }
    }
}

/// Reads `file://host/folder`. Anything else is not a folder.
fn read(address: &[u8]) -> Option<(Vec<u8>, RemotePath)> {
    // It was too long, and this is only the start of it.
    if address.contains(&CUT) {
        return None;
    }
    let rest = address.strip_prefix(b"file://")?;
    let (host, path) = rest.split_at(rest.iter().position(|byte| *byte == b'/')?);
    let path = decode(path)?;
    (!path.contains(&0)).then(|| (host.to_ascii_lowercase(), RemotePath::new(path)))
}

/// The folder in the usual prompt of PowerShell. It does not tell the system where it goes.
pub fn in_prompt(shown: &str) -> Option<RemotePath> {
    let (folder, _) = shown.strip_prefix("PS ")?.split_once('>')?;
    RemotePath::on_drive(folder)
}

/// Replaces each `%` and the two digits after it with the byte they stand for.
pub fn decode(text: &[u8]) -> Option<Vec<u8>> {
    let digit = |digit: u8| char::from(digit).to_digit(16);
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.iter().copied();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => (digit(rest.next()?)? * 16 + digit(rest.next()?)?) as u8,
            byte => byte,
        });
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{GridSize, Terminal};

    /// Of a server that cannot look for itself.
    fn listener() -> Listener {
        Listener { lookup: Lookup::Impossible, ..Listener::default() }
    }

    fn after(outputs: &[&str]) -> Option<String> {
        let mut listener = listener();
        outputs.iter().for_each(|output| listener.listen(output.as_bytes()));
        folder(&listener)
    }

    fn folder(listener: &Listener) -> Option<String> {
        match listener.place() {
            Place::Here(folder) => Some(folder.to_string()),
            _ => None,
        }
    }

    #[test]
    fn a_folder_is_heard_wherever_the_output_is_split() {
        for end in ["\x07", "\x1b\\"] {
            let output = format!("$ \x1b]7;file://web/srv/a%20b%3B;c/%C3%A4{end}ls\r\n");
            for cut in 0..output.len() {
                let (left, right) = output.as_bytes().split_at(cut);
                let mut listener = listener();
                listener.listen(left);
                listener.listen(right);
                assert_eq!(folder(&listener).as_deref(), Some("/srv/a b;;c/ä"), "cut at {cut}");
            }
        }
    }

    #[test]
    fn a_report_counts_before_the_server_was_asked() {
        let mut listener = Listener::default();
        assert_eq!(listener.folder(), None);
        listener.listen(b"\x1b]7;file://web/srv\x07");
        assert_eq!(
            (listener.place(), listener.folder()),
            (Place::Pending, Some(RemotePath::new("/srv")))
        );
        listener.set_lookup(Lookup::Found(RemotePath::new("/etc")));
        assert_eq!(listener.folder(), Some(RemotePath::new("/etc")));
    }

    #[test]
    fn the_prompt_of_powershell_names_its_folder() {
        let mut terminal = Terminal::new(GridSize::DEFAULT);
        terminal.feed(b"PS C:\\> cd 'D:\\My work'\r\nPS D:\\My work> ");
        assert_eq!(terminal.folder(), Some(RemotePath::new("/D:/My work")));
        terminal.feed(b"python plot.py\r\nSaved plot.png\r\n");
        assert_eq!(terminal.folder(), None, "a program runs");
        for other in ["PS HKLM:\\>", "PS C:\\", "C:\\>", "PS >", "PS \\\\evil\\share>"] {
            assert_eq!(in_prompt(other), None, "{other}");
        }
    }

    #[test]
    fn what_is_not_a_folder_changes_nothing() {
        let home = "\x1b]7;file://web/home\x07";
        for other in [
            "\x1b]7;\x07",
            "\x1b]7;/srv\x07",
            "\x1b]7;http://web/srv\x07",
            "\x1b]7;file://web\x07",
            "\x1b]7;file://web/srv%2\x07",
            "\x1b]7;file://web/srv%zz\x07",
            "\x1b]7;file://web/srv%00\x07",
            "\x1b]0;file://web/srv\x07",
            "\x1b]70;file://web/srv\x07",
            "file://web/srv",
            // Not all of these gets here.
            &format!("\x1b]7;file://web/srv/{}\x07", "a;".repeat(20)),
            &format!("\x1b]7;file://web/srv/{}\x07", "a".repeat(5000)),
        ] {
            let mut terminal = Terminal::new(GridSize::DEFAULT);
            terminal.set_lookup(Lookup::Impossible);
            terminal.feed(home.as_bytes());
            terminal.feed(other.as_bytes());
            assert_eq!(terminal.place(), Place::Here(RemotePath::new("/home")), "{other:?}");
        }
    }

    #[test]
    fn folders_of_other_computers_are_not_mixed_up_with_this_one() {
        let at = |host: &str, folder: &str| format!("\x1b]7;file://{host}{folder}\x07");
        let (web, db) = (at("web", "/srv"), at("db", "/data"));
        assert_eq!(after(&[&web, &db]).as_deref(), Some("/srv"));
        assert_eq!(after(&[&web, &db, &at("WEB", "/etc")]).as_deref(), Some("/etc"));
        // It has a name, and this has none.
        assert_eq!(after(&[&web, &at("", "/etc")]).as_deref(), Some("/srv"));
        assert_eq!(after(&[&at("", "/tmp"), &at("", "/etc")]).as_deref(), Some("/etc"));
    }

    #[test]
    fn only_someone_can_tell_where_a_shell_is_that_reports_after_they_typed() {
        let at = |host: &str, folder: &str| format!("\x1b]7;file://{host}{folder}\x07");
        let mut listener = listener();
        listener.note_input();
        // It may as well be `ssh db` that they typed.
        listener.listen(at("db", "/data").as_bytes());
        assert_eq!(listener.place(), Place::Somewhere("db".to_owned()));
        listener.listen(at("web", "/srv").as_bytes());
        assert_eq!(listener.place(), Place::Somewhere("web".to_owned()));
        listener.accept();
        assert_eq!(listener.place(), Place::Here(RemotePath::new("/srv")));
        listener.listen(at("db", "/data").as_bytes());
        listener.listen(at("web", "/etc").as_bytes());
        assert_eq!(listener.place(), Place::Here(RemotePath::new("/etc")));

        let mut listener = self::listener();
        listener.listen(at("web", "/srv").as_bytes());
        listener.note_input();
        listener.listen(at("web", "/etc").as_bytes());
        assert_eq!(listener.place(), Place::Here(RemotePath::new("/etc")));
    }

    #[test]
    fn what_the_server_finds_counts_more_than_what_the_shell_says() {
        let mut listener = Listener::default();
        listener.listen(b"\x1b]7;file://web/srv\x07");
        assert_eq!(listener.place(), Place::Pending);
        assert!(listener.set_lookup(Lookup::Found(RemotePath::new("/etc"))));
        assert!(!listener.set_lookup(Lookup::Found(RemotePath::new("/etc"))));
        // This may as well be from another computer.
        listener.listen(b"\x1b]7;file://web/tmp\x07");
        assert_eq!(listener.place(), Place::Here(RemotePath::new("/etc")));
        listener.set_lookup(Lookup::Impossible);
        assert_eq!(listener.place(), Place::Here(RemotePath::new("/tmp")));
    }

    /// Runs the line in bash and lets it show a prompt in a folder.
    #[cfg(unix)]
    fn reported_by_bash(before: &str, folder: &std::path::Path) -> (String, Option<String>) {
        let script = format!(
            "{before}\nHOSTNAME=web\n{BASH_REPORT}\ncd \"$1\"\nfalse\n\
             eval \"$PROMPT_COMMAND\""
        );
        let bash = std::process::Command::new("bash")
            .args(["--norc", "-c", &script, "bash"])
            .arg(folder)
            .output()
            .unwrap();
        let output = String::from_utf8(bash.stdout).unwrap();
        (output.clone(), after(&[&output]))
    }

    #[cfg(unix)]
    #[test]
    fn bash_reports_its_folder_whatever_that_is_called() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        for (name, shown) in [
            ("plain", "plain"),
            ("100% done", "100% done"),
            ("%2e%2e", "%2e%2e"),
            ("a;b", "a;b"),
            ("ä", "ä"),
            ("x\x07\x1b[2J", "x__[2J"),
        ] {
            let folder = root.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let (output, heard) = reported_by_bash("", &folder);
            let heard = heard.unwrap();
            assert_eq!(heard, format!("{}/{shown}", root.display()));
            assert_eq!(output.matches('\x1b').count(), 2, "{output:?}");
        }
        // Whatever was there before still runs, and still sees how a command ended.
        let (output, heard) = reported_by_bash("PROMPT_COMMAND='echo \"[$?]\"'", &root);
        assert_eq!(heard, Some(root.display().to_string()));
        assert!(output.ends_with("[1]\n"), "{output:?}");
    }
}
