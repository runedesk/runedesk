//! Every keyboard shortcut, in one table that both the app and its help read.

use egui::{Context, Event, InputState, Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Search,
    NewSession,
    CloseTab,
    ToggleDrawer,
    NextTab,
    PreviousTab,
    Help,
    MoveUp,
    MoveDown,
    Up,
    Down,
    PageUp,
    PageDown,
    Open,
    ToggleFavorite,
    Details,
    Edit,
    Delete,
    Menu,
    OpenFolder,
    CloseFolder,
    Save,
    SaveAndConnect,
    Test,
    Retry,
    Copy,
    Paste,
    Find,
    FindOlder,
    FindNewer,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Fullscreen,
    /// Shows or hides the drawer beside a terminal.
    Drawer,
    Parent,
    GoTo,
    Refresh,
    Rename,
    /// Goes from the text of a Markdown file to how it looks, or back.
    Preview,
    /// Takes the keyboard back from a remote desktop.
    LeaveDesktop,
    /// Sends the keys that this computer keeps for itself.
    CtrlAltDel,
}

/// Where a shortcut works. Everything else goes to the focused field, or to
/// the remote session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// On every screen, terminals included.
    Everywhere,
    /// On every screen except an open session, which gets these keys itself.
    OutsideSessions,
    /// While the search field or the list under it has focus.
    Results,
    /// While the list of sessions itself has focus.
    List,
    Editor,
    /// While a terminal has the keyboard. All other keys go to the server.
    Terminal,
    /// While someone searches the output of a terminal.
    Find,
    /// While the drawer beside a terminal has the keyboard.
    Drawer,
    /// While the list of files on a server has the keyboard.
    Files,
    /// While the text of a file on a server is open.
    Text,
    /// While a Markdown file shows how it looks. The keys for its text work too.
    Preview,
    /// While a remote desktop has the keyboard. All other keys go there, also those
    /// that work everywhere else.
    Desktop,
    /// While a failed or ended session is in front.
    Ended,
}

impl Place {
    pub const ALL: [Self; 13] = [
        Self::Everywhere,
        Self::OutsideSessions,
        Self::Results,
        Self::List,
        Self::Editor,
        Self::Terminal,
        Self::Find,
        Self::Drawer,
        Self::Files,
        Self::Text,
        Self::Preview,
        Self::Desktop,
        Self::Ended,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Everywhere => "Everywhere except on a remote desktop",
            Self::OutsideSessions => "Outside an open session",
            Self::Results => "While searching",
            Self::List => "In the session list",
            Self::Editor => "While editing a session",
            Self::Terminal => "In a terminal",
            Self::Find => "While searching the output",
            Self::Drawer => "In the drawer beside a terminal",
            Self::Files => "In the files of a server",
            Self::Text => "In a file that is open",
            Self::Preview => "In the preview of a file",
            Self::Desktop => "On a remote desktop",
            Self::Ended => "On a failed or ended session",
        }
    }
}

pub struct Binding {
    pub command: Command,
    pub place: Place,
    pub shortcut: KeyboardShortcut,
    pub help: &'static str,
}

const fn bind(
    place: Place,
    command: Command,
    modifiers: Modifiers,
    key: Key,
    help: &'static str,
) -> Binding {
    Binding { command, place, shortcut: KeyboardShortcut::new(modifiers, key), help }
}

const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_SHIFT: Modifiers = Modifiers::CTRL.plus(Modifiers::SHIFT);
const CTRL_ALT: Modifiers = Modifiers::CTRL.plus(Modifiers::ALT);
const PLAIN: Modifiers = Modifiers::NONE;

#[rustfmt::skip]
pub const BINDINGS: &[Binding] = &[
    bind(Place::Everywhere, Command::PreviousTab, CTRL_SHIFT, Key::Tab, "Previous tab"),
    bind(Place::Everywhere, Command::NextTab, Modifiers::CTRL, Key::Tab, "Next tab"),
    bind(Place::Everywhere, Command::Search, CTRL, Key::K, "Search sessions and commands"),
    bind(Place::Everywhere, Command::CloseTab, CTRL, Key::W, "Close the tab in front"),
    bind(Place::Everywhere, Command::Fullscreen, PLAIN, Key::F11, "Full screen, on or off"),
    bind(Place::OutsideSessions, Command::NewSession, CTRL, Key::N, "New session"),
    bind(Place::OutsideSessions, Command::ToggleDrawer, CTRL, Key::B, "Show or hide details, on the list of sessions"),
    bind(Place::OutsideSessions, Command::Help, PLAIN, Key::F1, "Keyboard shortcuts"),
    bind(Place::Results, Command::MoveUp, Modifiers::ALT, Key::ArrowUp, "Move the session or folder up"),
    bind(Place::Results, Command::MoveDown, Modifiers::ALT, Key::ArrowDown, "Move the session or folder down"),
    bind(Place::Results, Command::Up, PLAIN, Key::ArrowUp, "Previous result"),
    bind(Place::Results, Command::Down, PLAIN, Key::ArrowDown, "Next result"),
    bind(Place::Results, Command::PageUp, PLAIN, Key::PageUp, "Back one page"),
    bind(Place::Results, Command::PageDown, PLAIN, Key::PageDown, "Forward one page"),
    bind(Place::Results, Command::Open, PLAIN, Key::Enter, "Connect, or run the command"),
    bind(Place::List, Command::ToggleFavorite, PLAIN, Key::F, "Add to or remove from favorites"),
    bind(Place::List, Command::Details, PLAIN, Key::Space, "Show or hide details"),
    bind(Place::List, Command::OpenFolder, PLAIN, Key::ArrowRight, "Open the folder"),
    bind(Place::List, Command::CloseFolder, PLAIN, Key::ArrowLeft, "Close the folder, or go to it"),
    bind(Place::List, Command::Edit, PLAIN, Key::E, "Edit, or rename the folder"),
    bind(Place::List, Command::Delete, PLAIN, Key::Delete, "Delete, after a confirmation"),
    bind(Place::List, Command::Menu, Modifiers::SHIFT, Key::F10, "More actions"),
    bind(Place::List, Command::Menu, PLAIN, Key::Menu, "More actions"),
    bind(Place::Editor, Command::Save, CTRL, Key::S, "Save"),
    bind(Place::Editor, Command::SaveAndConnect, CTRL, Key::Enter, "Save and connect"),
    bind(Place::Editor, Command::Test, CTRL, Key::T, "Test the address"),
    bind(Place::Terminal, Command::Copy, CTRL_SHIFT, Key::C, "Copy the selection"),
    bind(Place::Terminal, Command::Copy, CTRL, Key::Insert, "Copy the selection"),
    bind(Place::Terminal, Command::Paste, CTRL_SHIFT, Key::V, "Paste"),
    bind(Place::Terminal, Command::Paste, Modifiers::SHIFT, Key::Insert, "Paste"),
    bind(Place::Terminal, Command::Find, CTRL_SHIFT, Key::F, "Search the output"),
    bind(Place::Terminal, Command::ZoomIn, CTRL, Key::Plus, "Larger text"),
    bind(Place::Terminal, Command::ZoomIn, CTRL, Key::Equals, "Larger text"),
    bind(Place::Terminal, Command::ZoomOut, CTRL, Key::Minus, "Smaller text"),
    bind(Place::Terminal, Command::ZoomReset, CTRL, Key::Num0, "Normal text size"),
    bind(Place::Terminal, Command::PageUp, Modifiers::SHIFT, Key::PageUp, "Back one page"),
    bind(Place::Terminal, Command::PageDown, Modifiers::SHIFT, Key::PageDown, "Forward one page"),
    bind(Place::Terminal, Command::Drawer, CTRL_SHIFT, Key::B, "Show or hide the drawer"),
    bind(Place::Find, Command::FindNewer, Modifiers::SHIFT, Key::Enter, "Next match, further down"),
    bind(Place::Find, Command::FindOlder, PLAIN, Key::Enter, "Next match, further up"),
    bind(Place::Drawer, Command::Drawer, CTRL_SHIFT, Key::B, "Hide the drawer"),
    bind(Place::Drawer, Command::Drawer, CTRL, Key::B, "Hide the drawer"),
    bind(Place::Files, Command::Up, PLAIN, Key::ArrowUp, "Previous file"),
    bind(Place::Files, Command::Down, PLAIN, Key::ArrowDown, "Next file"),
    bind(Place::Files, Command::PageUp, PLAIN, Key::PageUp, "Back one page"),
    bind(Place::Files, Command::PageDown, PLAIN, Key::PageDown, "Forward one page"),
    bind(Place::Files, Command::Open, PLAIN, Key::Enter, "Open the folder or the file"),
    bind(Place::Files, Command::Parent, PLAIN, Key::Backspace, "Go to the parent folder"),
    bind(Place::Files, Command::GoTo, CTRL, Key::L, "Type the folder to go to"),
    bind(Place::Files, Command::Refresh, PLAIN, Key::F5, "Refresh"),
    bind(Place::Files, Command::Rename, PLAIN, Key::F2, "Rename"),
    bind(Place::Files, Command::Delete, PLAIN, Key::Delete, "Delete, after a confirmation"),
    bind(Place::Files, Command::Menu, Modifiers::SHIFT, Key::F10, "More actions"),
    bind(Place::Files, Command::Menu, PLAIN, Key::Menu, "More actions"),
    bind(Place::Text, Command::Save, CTRL, Key::S, "Save"),
    bind(Place::Text, Command::Preview, CTRL, Key::E, "Preview a Markdown file, or go back to its text"),
    bind(Place::Preview, Command::PageUp, PLAIN, Key::PageUp, "Back one page"),
    bind(Place::Preview, Command::PageDown, PLAIN, Key::PageDown, "Forward one page"),
    bind(Place::Desktop, Command::LeaveDesktop, CTRL_ALT, Key::Home, "Go to the buttons above it"),
    bind(Place::Desktop, Command::Fullscreen, CTRL_ALT, Key::Enter, "Full screen, on or off"),
    bind(Place::Desktop, Command::CtrlAltDel, CTRL_ALT, Key::End, "Send Ctrl+Alt+Del"),
    bind(Place::Ended, Command::Retry, PLAIN, Key::R, "Connect again"),
];

/// Takes the shortcuts pressed in one place out of the input, before any
/// widget can see them.
pub fn pressed(ctx: &Context, place: Place) -> Vec<Command> {
    ctx.input_mut(|input| {
        let here = BINDINGS.iter().filter(|binding| binding.place == place);
        here.filter(|binding| take(input, binding)).map(|binding| binding.command).collect()
    })
}

/// What a key means here although a remote desktop has the keyboard.
pub fn on_a_desktop(held: Modifiers, scancode: u16) -> Option<Command> {
    let here = BINDINGS.iter().filter(|binding| binding.place == Place::Desktop);
    here.filter(|binding| scancode_of(binding.shortcut.logical_key) == Some(scancode))
        .find(|binding| held.matches_exact(binding.shortcut.modifiers))
        .map(|binding| binding.command)
}

/// Where a key is that has the same place on every keyboard.
fn scancode_of(key: Key) -> Option<u16> {
    match key {
        Key::Enter => Some(0x1C),
        Key::Home => Some(0xE047),
        Key::End => Some(0xE04F),
        _ => None,
    }
}

/// egui would accept extra Shift and Alt. Those are other keys, and in a terminal
/// they belong to the server.
fn take(input: &mut InputState, binding: &Binding) -> bool {
    let KeyboardShortcut { modifiers, logical_key } = binding.shortcut;
    let shift_is_fine = match logical_key {
        // On many keyboards it takes Shift to type one.
        Key::Plus | Key::Equals => true,
        // Whoever typed a capital may still hold it down.
        Key::Enter => binding.place == Place::Results,
        _ => false,
    };
    let matches = |event: &Event| match event {
        Event::Key { key, pressed: true, modifiers: held, .. } if *key == logical_key => {
            let held = Modifiers { shift: held.shift && !shift_is_fine, ..*held };
            held.matches_exact(modifiers)
        }
        _ => false,
    };
    let before = input.events.len();
    input.events.retain(|event| !matches(event));
    input.events.len() < before
}

/// Where a movement command leads in a list of `count` rows.
pub fn moved(command: Command, from: usize, count: usize, page: usize) -> usize {
    let to = match command {
        Command::Up => from.saturating_sub(1),
        Command::Down => from + 1,
        Command::PageUp => from.saturating_sub(page),
        Command::PageDown => from + page,
        _ => from,
    };
    to.min(count.saturating_sub(1))
}

/// The first shortcut for a command, to show beside its button.
pub fn shortcut(command: Command) -> Option<KeyboardShortcut> {
    BINDINGS.iter().find(|binding| binding.command == command).map(|binding| binding.shortcut)
}

/// The shortcut for a command while a remote desktop has the keyboard.
pub fn desktop_shortcut(command: Command) -> Option<KeyboardShortcut> {
    let here = BINDINGS.iter().filter(|binding| binding.place == Place::Desktop);
    here.filter(|binding| binding.command == command).map(|binding| binding.shortcut).next()
}

/// Bindings to list as help. Two keys for the same command appear once.
pub fn help(place: Place) -> impl Iterator<Item = &'static Binding> {
    let mut last = None;
    BINDINGS.iter().filter(move |binding| {
        binding.place == place && last.replace(binding.command) != Some(binding.command)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_commands_share_a_key_where_both_would_work() {
        let overlaps = |a: Place, b: Place| {
            let session = |place| {
                let places = [Place::Terminal, Place::Find, Place::Drawer, Place::Files];
                places.contains(&place) || [Place::Desktop, Place::Ended].contains(&place)
            };
            let apart = |place| place == Place::Desktop;
            a == b
                || (a == Place::Drawer && b == Place::Files)
                || (a == Place::Text && b == Place::Preview)
                || (a == Place::Everywhere && !apart(b))
                || (b == Place::Everywhere && !apart(a))
                || (a == Place::OutsideSessions && !session(b))
                || (b == Place::OutsideSessions && !session(a))
        };
        for (index, a) in BINDINGS.iter().enumerate() {
            for b in &BINDINGS[index + 1..] {
                let clash = overlaps(a.place, b.place)
                    && a.shortcut == b.shortcut
                    && a.command != b.command;
                assert!(!clash, "{:?} and {:?} share a key", a.command, b.command);
            }
        }
    }

    #[test]
    fn help_lists_every_command_once_per_place() {
        let listed: usize = Place::ALL.iter().map(|place| help(*place).count()).sum();
        let second_keys =
            "the menus, hiding the drawer, zooming in, copying and pasting have a second key";
        assert_eq!(listed, BINDINGS.len() - 6, "only {second_keys}");
    }

    #[test]
    fn a_remote_desktop_keeps_every_key_but_the_ones_in_its_table() {
        let here = BINDINGS.iter().filter(|binding| binding.place == Place::Desktop);
        for binding in here {
            let KeyboardShortcut { modifiers, logical_key } = binding.shortcut;
            let scancode = scancode_of(logical_key).expect("a key with a fixed place");
            assert_eq!(on_a_desktop(modifiers, scancode), Some(binding.command));
            assert_eq!(on_a_desktop(Modifiers::NONE, scancode), None);
            assert_eq!(on_a_desktop(modifiers.plus(Modifiers::SHIFT), scancode), None);
        }
        // F11, and Ctrl with W, K and Tab.
        assert_eq!(on_a_desktop(Modifiers::NONE, 0x57), None);
        for scancode in [0x11, 0x25, 0x0F] {
            assert_eq!(on_a_desktop(CTRL, scancode), None);
        }
    }
}
