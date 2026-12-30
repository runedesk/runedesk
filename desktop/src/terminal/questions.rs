//! What programs ask a terminal that the emulator has no answer to.

use alacritty_terminal::vte::Params;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Which program this is (XTVERSION).
    Version,
    /// How large a cell is, in pixels.
    CellSize,
}

impl Question {
    pub fn read(params: &Params, between: &[u8], action: char) -> Option<Self> {
        let first = params.iter().next().and_then(|param| param.first()).copied().unwrap_or(0);
        match (between, action, first) {
            (b">", 'q', 0) => Some(Self::Version),
            (b"", 't', 16) => Some(Self::CellSize),
            _ => None,
        }
    }

    pub fn answer(self, (width, height): (u16, u16)) -> String {
        match self {
            // Claude Code only shows pictures in terminals that it knows by name, and it goes
            // by how this starts. Ghostty takes the same commands for pictures.
            Self::Version => {
                format!("\x1bP>|ghostty (RuneDesk {})\x1b\\", env!("CARGO_PKG_VERSION"))
            }
            Self::CellSize => format!("\x1b[6;{height};{width}t"),
        }
    }
}
