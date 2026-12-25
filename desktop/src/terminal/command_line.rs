//! What is known about the command that someone types for the shell.
//!
//! RuneDesk types a command itself when the shell has to go somewhere. It must not become
//! a part of another one. No shell tells whether it has one, so in doubt it does.

/// Follows what is typed and what the shell shows for it.
#[derive(Default)]
pub struct CommandLine {
    state: State,
    /// What the shell showed before someone began to type.
    prompt: String,
    last_typed: Option<u8>,
    /// Whether another program has the keyboard, as the server sees it.
    pub is_busy: bool,
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Empty,
    /// The shell has it, and may ask for more.
    Sent,
    /// Another program got it. If that had ended by then, the shell did.
    ForProgram,
    /// There may be something in it. Nobody can tell when all of it was removed again.
    Unsent,
}

impl CommandLine {
    /// Someone typed something, while `shown` was before the cursor.
    pub fn note(&mut self, typed: &[u8], shown: String, is_full_screen: bool) {
        let is_for_program = is_full_screen || self.is_busy;
        // The server may not have shown it yet, and what the shell completes was not typed.
        let ends_with_backslash = |before: &[u8]| {
            before.last().or(self.last_typed.as_ref()) == Some(&b'\\') || shown.ends_with('\\')
        };
        let state = match typed {
            // The command goes on in the next line.
            [before @ .., b'\r' | b'\n'] if ends_with_backslash(before) => State::Unsent,
            // Enter, Ctrl+C.
            [.., b'\r' | b'\n'] | [3] => State::Sent,
            // Ctrl+D does nothing if there is something in the line, and Ctrl+L keeps it.
            [4 | 12] => self.state,
            _ if is_for_program => State::ForProgram,
            _ => State::Unsent,
        };
        if !is_for_program && matches!(self.state, State::Empty | State::Sent) {
            self.prompt = shown;
        }
        self.state = state;
        self.last_typed = typed.last().copied();
    }

    /// RuneDesk typed a whole command, which leaves nothing in the line.
    pub fn note_command(&mut self) {
        self.state = State::Empty;
    }

    /// Whether the shell may have a part of a command, now that `shown` is before the cursor.
    pub fn is_unfinished(&self, shown: &str) -> bool {
        match self.state {
            State::Empty => false,
            State::Sent => asks_for_more(shown),
            State::ForProgram => shown.is_empty() || shown != self.prompt,
            State::Unsent => true,
        }
    }
}

/// Shells do that with `> `, zsh also with `quote> ` and the like, and fish with nothing
/// at all.
fn asks_for_more(shown: &str) -> bool {
    let is_word = |text: &str| text.chars().all(|c| c.is_ascii_lowercase() || c == ' ');
    shown.is_empty() || shown.strip_suffix('>').is_some_and(is_word)
}
