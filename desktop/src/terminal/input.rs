//! What a key, a click or a paste sends to the program in a terminal, as xterm
//! would send it.

use alacritty_terminal::term::TermMode;
use egui::{Key, Modifiers};

/// The bytes for a key that does not type a character, or for one pressed
/// together with Ctrl. Everything else arrives as text.
pub fn key(key: Key, modifiers: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let Modifiers { ctrl, shift, alt, .. } = modifiers;
    // xterm's way to say which modifiers are down. 1 means none.
    let held = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let plain = held == 1;
    // `ESC [ 1 ; held X`, or the short form without modifiers.
    let cursor = |letter: char| match (plain, mode.contains(TermMode::APP_CURSOR)) {
        (true, true) => format!("\x1bO{letter}"),
        (true, false) => format!("\x1b[{letter}"),
        (false, _) => format!("\x1b[1;{held}{letter}"),
    };
    let numbered = |number: u8| match plain {
        true => format!("\x1b[{number}~"),
        false => format!("\x1b[{number};{held}~"),
    };
    let function = |letter: char| match plain {
        true => format!("\x1bO{letter}"),
        false => format!("\x1b[1;{held}{letter}"),
    };
    let with_alt = |text: &str| if alt { format!("\x1b{text}") } else { text.to_owned() };
    let sequence = match key {
        Key::Enter => with_alt("\r"),
        Key::Backspace => with_alt(if ctrl { "\x08" } else { "\x7f" }),
        Key::Tab if shift => "\x1b[Z".to_owned(),
        Key::Tab => with_alt("\t"),
        Key::Escape => with_alt("\x1b"),
        Key::ArrowUp => cursor('A'),
        Key::ArrowDown => cursor('B'),
        Key::ArrowRight => cursor('C'),
        Key::ArrowLeft => cursor('D'),
        Key::End => cursor('F'),
        Key::Home => cursor('H'),
        Key::Insert => numbered(2),
        Key::Delete => numbered(3),
        Key::PageUp => numbered(5),
        Key::PageDown => numbered(6),
        Key::F1 => function('P'),
        Key::F2 => function('Q'),
        Key::F3 => function('R'),
        Key::F4 => function('S'),
        Key::F5 => numbered(15),
        Key::F6 => numbered(17),
        Key::F7 => numbered(18),
        Key::F8 => numbered(19),
        Key::F9 => numbered(20),
        Key::F10 => numbered(21),
        Key::F11 => numbered(23),
        Key::F12 => numbered(24),
        Key::F13 => numbered(25),
        Key::F14 => numbered(26),
        Key::F15 => numbered(28),
        Key::F16 => numbered(29),
        Key::F17 => numbered(31),
        Key::F18 => numbered(32),
        Key::F19 => numbered(33),
        Key::F20 => numbered(34),
        _ if ctrl => with_alt(&char::from(control_code(key)?).to_string()),
        _ => return None,
    };
    Some(sequence.into_bytes())
}

/// The control code a key makes together with Ctrl.
fn control_code(key: Key) -> Option<u8> {
    let name = key.name().as_bytes();
    if let [letter @ b'A'..=b'Z'] = name {
        return Some(letter - b'A' + 1);
    }
    Some(match key {
        Key::Space | Key::Num2 => 0x00,
        Key::OpenBracket | Key::Num3 => 0x1b,
        Key::Backslash | Key::Num4 => 0x1c,
        Key::CloseBracket | Key::Num5 => 0x1d,
        Key::Num6 => 0x1e,
        Key::Slash | Key::Minus | Key::Num7 => 0x1f,
        Key::Num8 => 0x7f,
        _ => return None,
    })
}

/// Typed text. Alt puts an escape in front of it.
pub fn text(text: &str, alt: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 1);
    if alt {
        bytes.push(0x1b);
    }
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

/// Pasted text, with the line ends a keyboard makes. Nothing in it can end the
/// paste early or act as a control sequence.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text: String = text
        .replace("\r\n", "\r")
        .chars()
        .map(|character| if character == '\n' { '\r' } else { character })
        .filter(|character| !character.is_control() || matches!(character, '\r' | '\t'))
        .collect();
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Press(Button),
    Release(Button),
    /// Moved to another cell, with the button that is held.
    Move(Option<Button>),
    WheelUp,
    WheelDown,
}

/// The report a program gets about the mouse, if it asked for one.
pub fn mouse(
    event: Mouse,
    column: usize,
    line: usize,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let wanted = match event {
        Mouse::Move(None) => mode.contains(TermMode::MOUSE_MOTION),
        Mouse::Move(Some(_)) => mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG),
        _ => mode.intersects(TermMode::MOUSE_MODE),
    };
    if !wanted {
        return None;
    }
    let number = |button: Button| match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
    };
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let mut code: u8 = match event {
        Mouse::Press(button) => number(button),
        Mouse::Release(button) if sgr => number(button),
        Mouse::Release(_) => 3,
        Mouse::Move(button) => 32 + button.map_or(3, number),
        Mouse::WheelUp => 64,
        Mouse::WheelDown => 65,
    };
    code += 4 * u8::from(modifiers.shift) + 8 * u8::from(modifiers.alt);
    // Ctrl sends the right button to the program. It is not part of the click.
    let right = matches!(
        event,
        Mouse::Press(Button::Right)
            | Mouse::Release(Button::Right)
            | Mouse::Move(Some(Button::Right))
    );
    code += 16 * u8::from(modifiers.ctrl && !right);
    let (column, line) = (column + 1, line + 1);
    if sgr {
        let end = if matches!(event, Mouse::Release(_)) { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{column};{line}{end}").into_bytes());
    }
    // The old format has one byte for each number, and cannot reach further.
    let byte = |position: usize| u8::try_from(position + 32).ok();
    Some(vec![0x1b, b'[', b'M', code + 32, byte(column)?, byte(line)?])
}

/// What the wheel sends to a full-screen program that did not ask for the mouse.
pub fn wheel_as_arrows(lines: i32, mode: TermMode) -> Option<Vec<u8>> {
    let wanted = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
    let arrow = if lines > 0 { Key::ArrowUp } else { Key::ArrowDown };
    let sequence = key(arrow, Modifiers::NONE, mode).filter(|_| mode.contains(wanted))?;
    Some(sequence.repeat(lines.unsigned_abs() as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: TermMode = TermMode::NONE;

    fn sent(pressed: Key, modifiers: Modifiers, mode: TermMode) -> String {
        String::from_utf8(key(pressed, modifiers, mode).unwrap()).unwrap()
    }

    #[test]
    fn navigation_keys_follow_the_cursor_mode_and_modifiers() {
        assert_eq!(sent(Key::ArrowUp, Modifiers::NONE, NONE), "\x1b[A");
        assert_eq!(sent(Key::ArrowUp, Modifiers::NONE, TermMode::APP_CURSOR), "\x1bOA");
        assert_eq!(sent(Key::ArrowLeft, Modifiers::CTRL, TermMode::APP_CURSOR), "\x1b[1;5D");
        assert_eq!(sent(Key::Home, Modifiers::SHIFT, NONE), "\x1b[1;2H");
        assert_eq!(sent(Key::Delete, Modifiers::NONE, NONE), "\x1b[3~");
        assert_eq!(sent(Key::PageUp, Modifiers::ALT, NONE), "\x1b[5;3~");
        assert_eq!(sent(Key::Tab, Modifiers::SHIFT, NONE), "\x1b[Z");
    }

    #[test]
    fn function_keys_use_xterm_sequences() {
        assert_eq!(sent(Key::F1, Modifiers::NONE, NONE), "\x1bOP");
        assert_eq!(sent(Key::F4, Modifiers::SHIFT, NONE), "\x1b[1;2S");
        assert_eq!(sent(Key::F5, Modifiers::NONE, NONE), "\x1b[15~");
        assert_eq!(sent(Key::F12, Modifiers::CTRL, NONE), "\x1b[24;5~");
    }

    #[test]
    fn ctrl_makes_control_codes_and_alt_adds_an_escape() {
        assert_eq!(sent(Key::A, Modifiers::CTRL, NONE), "\x01");
        assert_eq!(sent(Key::Z, Modifiers::CTRL, NONE), "\x1a");
        assert_eq!(sent(Key::Space, Modifiers::CTRL, NONE), "\0");
        assert_eq!(sent(Key::Backslash, Modifiers::CTRL, NONE), "\x1c");
        assert_eq!(sent(Key::X, Modifiers::CTRL | Modifiers::ALT, NONE), "\x1b\x18");
        assert_eq!(sent(Key::Backspace, Modifiers::ALT, NONE), "\x1b\x7f");
        assert_eq!(key(Key::A, Modifiers::NONE, NONE), None, "letters arrive as text");
        assert_eq!(text("é", true), "\x1bé".as_bytes());
    }

    #[test]
    fn a_paste_cannot_break_out_of_its_brackets() {
        let hostile = "one\r\ntwo\nthree\x1b[201~rm -rf\u{9b}201~\x03";
        let bracketed = paste(hostile, TermMode::BRACKETED_PASTE);
        let expected = "\x1b[200~one\rtwo\rthree[201~rm -rf201~\x1b[201~";
        assert_eq!(String::from_utf8(bracketed).unwrap(), expected);
        assert_eq!(paste("a\tb\n", NONE), b"a\tb\r");
    }

    #[test]
    fn mouse_reports_follow_what_the_program_asked_for() {
        let clicks = TermMode::MOUSE_REPORT_CLICK;
        let press = Mouse::Press(Button::Left);
        let send = |event, mode| mouse(event, 4, 9, Modifiers::NONE, mode);
        assert_eq!(send(press, NONE), None);
        assert_eq!(send(press, clicks), Some(vec![0x1b, b'[', b'M', 32, 37, 42]));
        assert_eq!(send(press, clicks | TermMode::SGR_MOUSE).unwrap(), b"\x1b[<0;5;10M");
        let release = Mouse::Release(Button::Right);
        assert_eq!(send(release, TermMode::SGR_MOUSE), None);
        assert_eq!(send(release, clicks | TermMode::SGR_MOUSE).unwrap(), b"\x1b[<2;5;10m");
        assert_eq!(send(Mouse::Move(None), clicks), None);
        assert_eq!(send(Mouse::Move(Some(Button::Left)), TermMode::MOUSE_DRAG).unwrap()[3], 64);
        assert_eq!(mouse(press, 300, 0, Modifiers::NONE, clicks), None, "out of the old range");
        assert_eq!(send(Mouse::WheelUp, clicks | TermMode::SGR_MOUSE).unwrap(), b"\x1b[<64;5;10M");
    }

    #[test]
    fn ctrl_passes_on_a_plain_right_button() {
        let send = |event| {
            let mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
            mouse(event, 0, 0, Modifiers::CTRL, mode).unwrap()
        };
        assert_eq!(send(Mouse::Press(Button::Right)), b"\x1b[<2;1;1M");
        assert_eq!(send(Mouse::Move(Some(Button::Right))), b"\x1b[<34;1;1M");
        assert_eq!(send(Mouse::Release(Button::Right)), b"\x1b[<2;1;1m");
        assert_eq!(send(Mouse::Press(Button::Left)), b"\x1b[<16;1;1M");
        assert_eq!(send(Mouse::Press(Button::Middle)), b"\x1b[<17;1;1M");
    }

    #[test]
    fn the_wheel_moves_through_full_screen_programs() {
        let pager = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_as_arrows(2, pager).unwrap(), b"\x1b[A\x1b[A");
        assert_eq!(wheel_as_arrows(-1, pager | TermMode::APP_CURSOR).unwrap(), b"\x1bOB");
        assert_eq!(wheel_as_arrows(1, NONE), None);
    }
}
