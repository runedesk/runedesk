//! The commands with which programs show pictures in a terminal. The protocol is the one of
//! kitty: <https://sw.kovidgoyal.net/kitty/graphics-protocol/>.

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

/// Some programs leave out the padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Action {
    /// Keeps a picture for later.
    #[default]
    Send,
    SendAndPlace,
    /// Asks whether a picture would work, and keeps nothing.
    Ask,
    /// Shows a picture that is here already.
    Place,
    Delete,
    /// Animations, and whatever may come later.
    Unknown,
}

/// What a command says before its data. Zero stands for what it does not say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Command {
    pub action: Action,
    /// Whether it says what it does. The later parts of a picture do not.
    pub has_action: bool,
    /// The program wants no good news with 1, and no news at all with 2.
    pub quiet: u32,
    /// Whether more data for the same picture follows.
    pub has_more: bool,
    pub image: u32,
    /// Another way to name a picture, for programs that do not choose the `image` themselves.
    pub number: u32,
    pub placement: u32,
    /// 24 and 32 are the bits of a pixel, and 100 is a PNG file.
    pub format: u32,
    /// Where the data is. RuneDesk only takes it from the command itself.
    pub medium: u8,
    pub is_compressed: bool,
    /// The size of the picture, which a PNG file says by itself.
    pub size: [u32; 2],
    /// The part of the picture to show.
    pub from: [u32; 2],
    pub part: [u32; 2],
    /// How many cells to fill with it.
    pub columns: u32,
    pub rows: u32,
    /// Where it starts in the first cell.
    pub offset: [u32; 2],
    pub depth: i32,
    pub keeps_cursor: bool,
    /// The program prints a character for each cell of the picture by itself.
    pub is_virtual: bool,
    /// What to delete.
    pub which: u8,
}

impl Command {
    /// Reads one command, and what is encoded in it. `None` for what is not one.
    pub fn read(command: &[u8]) -> Option<(Self, Vec<u8>)> {
        let end = command.iter().position(|byte| *byte == b';').unwrap_or(command.len());
        let data = command.get(end + 1..).unwrap_or_default();
        let mut read = Self { medium: b'd', which: b'a', ..Self::default() };
        for pair in command[..end].split(|byte| *byte == b',').filter(|pair| !pair.is_empty()) {
            let [key, b'=', value @ ..] = pair else { return None };
            read.set(*key, value)?;
        }
        Some((read, BASE64.decode(data).ok()?))
    }

    fn set(&mut self, key: u8, value: &[u8]) -> Option<()> {
        let letter = || (value.len() == 1).then(|| value[0]);
        let text = std::str::from_utf8(value).ok()?;
        let number = || text.parse::<u32>().ok();
        match key {
            b'a' => {
                self.has_action = true;
                self.action = match letter()? {
                    b't' => Action::Send,
                    b'T' => Action::SendAndPlace,
                    b'q' => Action::Ask,
                    b'p' => Action::Place,
                    b'd' => Action::Delete,
                    _ => Action::Unknown,
                };
            }
            b'q' => self.quiet = number()?,
            b'm' => self.has_more = number()? != 0,
            b'i' => self.image = number()?,
            b'I' => self.number = number()?,
            b'p' => self.placement = number()?,
            b'f' => self.format = number()?,
            b't' => self.medium = letter()?,
            b'o' => self.is_compressed = letter()? == b'z',
            b's' => self.size[0] = number()?,
            b'v' => self.size[1] = number()?,
            b'x' => self.from[0] = number()?,
            b'y' => self.from[1] = number()?,
            b'w' => self.part[0] = number()?,
            b'h' => self.part[1] = number()?,
            b'c' => self.columns = number()?,
            b'r' => self.rows = number()?,
            b'X' => self.offset[0] = number()?,
            b'Y' => self.offset[1] = number()?,
            b'z' => self.depth = text.parse().ok()?,
            b'C' => self.keeps_cursor = number()? == 1,
            b'U' => self.is_virtual = number()? == 1,
            b'd' => self.which = letter()?,
            // The others are for files and animations.
            _ => {}
        }
        Some(())
    }

    /// Whether it matters what was printed before it.
    pub fn needs_the_text(&self) -> bool {
        match self.action {
            Action::Place | Action::SendAndPlace => !self.is_virtual,
            Action::Delete => matches!(self.which, b'a' | b'A'),
            Action::Send | Action::Ask | Action::Unknown => false,
        }
    }

    /// What to tell the program, if it wants to know.
    pub fn answer(&self, outcome: Result<(), &str>) -> Option<String> {
        let is_unwanted = self.quiet > 1 || self.quiet == 1 && outcome.is_ok();
        if is_unwanted || self.image == 0 && self.number == 0 {
            return None;
        }
        let mut about = format!("i={}", self.image);
        for (key, value) in [('I', self.number), ('p', self.placement)] {
            if value != 0 {
                about += &format!(",{key}={value}");
            }
        }
        Some(format!("\x1b_G{about};{}\x1b\\", outcome.err().unwrap_or("OK")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_read_with_its_data() {
        let (command, data) = Command::read(b"a=T,U=1,q=2,f=100,i=11085151,c=24,r=8,p=1;QUJD")
            .expect("this is what Claude Code sends");
        assert_eq!((command.action, command.is_virtual), (Action::SendAndPlace, true));
        assert_eq!((command.image, command.placement, command.format), (11_085_151, 1, 100));
        assert_eq!((command.columns, command.rows, command.quiet), (24, 8, 2));
        assert_eq!(data, b"ABC");
        let (rest, data) = Command::read(b"m=1,q=2;QQ").unwrap();
        assert!(!rest.has_action && rest.has_more);
        assert_eq!(data, b"A");
    }

    #[test]
    fn what_is_not_a_command_is_refused() {
        for bad in [&b"a"[..], b"a=", b"i=-1", b"i=x", b"a=T;%%%", b"i=99999999999", b"=1"] {
            assert_eq!(Command::read(bad), None, "{:?}", String::from_utf8_lossy(bad));
        }
        assert!(Command::read(b"").is_some() && Command::read(b",,z=-5,N=1").is_some());
    }

    #[test]
    fn a_program_only_hears_what_it_wants_to() {
        let answer = |command: &[u8], outcome| Command::read(command).unwrap().0.answer(outcome);
        assert_eq!(answer(b"i=31", Ok(())).as_deref(), Some("\x1b_Gi=31;OK\x1b\\"));
        assert_eq!(
            answer(b"i=1,p=2", Err("ENOENT")).as_deref(),
            Some("\x1b_Gi=1,p=2;ENOENT\x1b\\")
        );
        assert_eq!(answer(b"i=1,q=1", Ok(())), None);
        assert!(answer(b"i=1,q=1", Err("ENOENT")).is_some());
        assert_eq!(answer(b"i=1,q=2", Err("ENOENT")), None);
        assert_eq!(answer(b"a=T", Ok(())), None, "it did not say which picture");
    }
}
