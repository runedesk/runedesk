//! One search for sessions and commands, shown in the Sessions list and, from
//! any other tab, in a picker over it.

use std::borrow::Cow;

use egui::{Context, Id, Rect, ScrollArea, Sense, Ui, Vec2, vec2};
use fastframe_fonts::Weight;
use fastframe_ui::{Dialog, Input, tokens};

use super::folders::FolderDialog;
use super::icons::Icon;
use super::keys::{self, Command, Place};
use super::rows::{Rows, paint_session, status_color, status_text};
use super::{Action, Page, Scene};
use super::{pane, widgets};
use crate::librarian::Request;
use crate::model::{LOCAL_TERMINAL, Session, SessionFields, SessionId};
use crate::search::{self, Filter};
use crate::workspace::{TabId, Window, Workspace};

/// Something a search can find.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Session(SessionId),
    /// Only in the list, and only while nothing narrows it.
    Folder(String),
    Jump(Jump),
}

/// The commands a search offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Jump {
    NewSession,
    /// A session for an address that was typed and is not saved yet.
    NewSessionFor(Box<SessionFields>),
    NewFolder,
    /// Opens the usual shell of this computer.
    LocalTerminal,
    Sessions,
    Settings,
    ImportSshConfig,
    Lock,
    Shortcuts,
    /// For the open session in front.
    Rename(TabId),
    Duplicate(TabId),
    Detach(TabId),
    Split(TabId),
    Repeat(TabId),
    Edit(SessionId),
}

impl Jump {
    fn available(scene: &Scene) -> impl Iterator<Item = Self> {
        let lock = scene.can_lock().then_some(Self::Lock);
        let front = scene.workspace.focused();
        let rename = front.and_then(|tab| scene.workspace.strip_entry(tab.id)).map(Self::Rename);
        let duplicate = front.map(|tab| Self::Duplicate(tab.id));
        let split = front.filter(|tab| pane::can_split(scene, tab)).map(|tab| Self::Split(tab.id));
        let edit = front.and_then(|tab| scene.library.session(&tab.session.id));
        let edit = edit.map(|session| Self::Edit(session.id.clone()));
        let local = scene.has_shell().then_some(Self::LocalTerminal);
        let others = [
            Self::NewSession,
            Self::NewFolder,
            Self::Sessions,
            Self::Settings,
            Self::ImportSshConfig,
        ];
        rename
            .into_iter()
            .chain(duplicate)
            .chain(front.filter(|_| !scene.is_phone).map(|tab| Self::Detach(tab.id)))
            .chain(split)
            .chain(edit)
            .chain(local)
            .chain(others)
            .chain(lock)
            .chain([Self::Shortcuts])
    }

    pub fn label(&self) -> Cow<'static, str> {
        let label = match self {
            Self::NewSessionFor(fields) => {
                return format!("New session for {}", fields.target()).into();
            }
            Self::NewSession => "New session",
            Self::NewFolder => "New folder",
            Self::LocalTerminal => LOCAL_TERMINAL,
            Self::Sessions => "Show all sessions",
            Self::Settings => "Open settings",
            Self::ImportSshConfig => "Import SSH config",
            Self::Lock => "Lock RuneDesk",
            Self::Shortcuts => "Keyboard shortcuts",
            Self::Rename(_) => "Rename this tab",
            Self::Detach(_) => "Detach this tab",
            Self::Duplicate(_) => "Duplicate this session",
            Self::Split(_) => "Split this session",
            Self::Repeat(_) => "Same session again",
            Self::Edit(_) => "Edit this session",
        };
        label.into()
    }

    fn icon(&self) -> Icon {
        match self {
            Self::NewSession | Self::NewSessionFor(_) => Icon::Plus,
            Self::Sessions => Icon::Terminal,
            Self::Settings => Icon::Settings,
            Self::NewFolder => Icon::Folder,
            Self::LocalTerminal => Icon::Monitor,
            Self::ImportSshConfig => Icon::Upload,
            Self::Lock => Icon::Lock,
            Self::Shortcuts => Icon::Bolt,
            Self::Detach(_) => Icon::Monitor,
            Self::Duplicate(_) | Self::Repeat(_) => Icon::Copy,
            Self::Split(_) => Icon::Split,
            Self::Rename(_) | Self::Edit(_) => Icon::Edit,
        }
    }

    fn command(&self) -> Option<Command> {
        match self {
            Self::NewSession => Some(Command::NewSession),
            Self::Shortcuts => Some(Command::Help),
            _ => None,
        }
    }

    fn action(&self) -> Action {
        match self {
            Self::NewSession => Action::New(None),
            Self::NewSessionFor(fields) => Action::New(Some(fields.clone())),
            Self::NewFolder => Action::AskFolder(FolderDialog::create(None)),
            Self::LocalTerminal => Action::OpenLocalTerminal,
            Self::Sessions => Action::Show(Page::Sessions),
            Self::Settings => Action::Show(Page::Settings),
            Self::ImportSshConfig => Action::ImportSshConfig,
            Self::Lock => Action::Lock,
            Self::Shortcuts => Action::ShowShortcuts,
            Self::Rename(tab) => Action::AskTabName(*tab),
            Self::Detach(tab) => Action::Detach(*tab, None),
            Self::Duplicate(tab) => Action::Duplicate(*tab),
            Self::Split(tab) => Action::Split(*tab),
            Self::Repeat(tab) => Action::Repeat(*tab),
            Self::Edit(id) => Action::Edit(id.clone()),
        }
    }
}

impl Entry {
    pub fn action(&self) -> Action {
        match self {
            Self::Session(id) => Action::Connect(id.clone()),
            Self::Folder(name) => Action::Library(Request::ToggleFolder(name.clone())),
            Self::Jump(jump) => jump.action(),
        }
    }

    pub fn session(&self) -> Option<&SessionId> {
        match self {
            Self::Session(id) => Some(id),
            Self::Folder(_) | Self::Jump(_) => None,
        }
    }
}

/// What a search finds, in the order it is drawn and Enter follows. Commands
/// come after real matches but before sessions that only share some letters.
/// An address nobody saved yet can become a session.
pub fn entries(scene: &Scene, filter: &Filter, query: &str) -> Vec<Entry> {
    let matches = search::matching(&scene.library.sessions, filter, query);
    let session = |session: &Session| Entry::Session(session.id.clone());
    let mut entries: Vec<Entry> = matches.close.into_iter().map(session).collect();
    if !query.trim().is_empty() {
        let address = SessionFields::from_address(query).filter(|address| {
            let mut saved = scene.library.sessions.iter();
            !saved.any(|session| session.fields.target() == address.target())
        });
        entries.extend(address.map(|fields| Entry::Jump(Jump::NewSessionFor(Box::new(fields)))));
        let named = Jump::available(scene).filter(|jump| search::names(&jump.label(), query));
        entries.extend(named.map(Entry::Jump));
    }
    entries.extend(matches.fuzzy.into_iter().map(session));
    entries
}

/// Paints a command as a row of the list.
pub fn paint_jump(ui: &mut Ui, rect: Rect, jump: &Jump) {
    let theme = tokens(ui.ctx());
    let image = Rect::from_center_size(rect.left_center() + vec2(20.0, 0.0), Vec2::splat(16.0));
    let builder = egui::UiBuilder::new().max_rect(image);
    ui.new_child(builder).add(widgets::icon(ui, jump.icon()));
    let mut text = rect;
    text.min.x += 38.0;
    widgets::line(ui, text, &jump.label(), Weight::Medium.font_id(14.0), theme.foreground);
    if let Some(shortcut) = jump.command().and_then(keys::shortcut) {
        let label = ui.ctx().format_shortcut(&shortcut);
        let font = egui::FontId::proportional(12.0);
        let at = rect.right_center() - vec2(16.0, 0.0);
        ui.painter().text(at, egui::Align2::RIGHT_CENTER, label, font, theme.muted_foreground);
    }
}

/// The search over the tab in front.
#[derive(Default)]
pub struct Palette {
    after: Option<TabId>,
    query: String,
    selected: usize,
    /// What was picked in the last pass.
    chosen: Option<Entry>,
}

const ROW: f32 = 40.0;
const ROWS: f32 = 9.0;

impl Palette {
    pub fn split(after: TabId) -> Self {
        Self { after: Some(after), ..Self::default() }
    }

    pub fn belongs_to(&self, workspace: &Workspace, window: Window) -> bool {
        self.after.is_none_or(|id| workspace.front(window).is_some_and(|tab| tab.id == id))
    }

    /// Returns whether it stays open.
    pub fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        if self.after.is_some() && scene.is_narrow {
            return false;
        }
        // Once it is gone, it gives the keyboard back to what had it before. Whatever
        // comes in front now has to come after that, or it would lose the keyboard.
        if let Some(entry) = self.chosen.take() {
            let action = match (self.after, entry) {
                (Some(tab), Entry::Session(id)) => Action::Add(tab, Some(id)),
                (Some(tab), Entry::Jump(Jump::LocalTerminal)) => Action::Add(tab, None),
                (_, entry) => entry.action(),
            };
            scene.actions.push(action);
            return false;
        }
        // Taken before the search field can use them, and followed once it has
        // taken in what was typed just before them.
        let commands = keys::pressed(ctx, Place::Results);
        let mut moved = !commands.is_empty();
        let mut open = true;
        Dialog::new(("palette", scene.window, self.after))
            .width(620.0)
            .margin_top(72.0)
            .close_button(false)
            .padding(12.0)
            .show(ctx, &mut open, |ui| {
                let label = if let Some(tab) = self.after.and_then(|id| scene.workspace.tab(id)) {
                    widgets::heading(ui, &format!("Open beside {}", tab.title()));
                    "Search sessions"
                } else {
                    "Search sessions or commands"
                };
                let search = Input::search(&mut self.query)
                    .id(Id::unique("palette-search").with(scene.window))
                    .clear_on_escape(false)
                    .placeholder(format!("{label}…"))
                    .accessibility_label(label)
                    .show(ui);
                if search.response.changed() {
                    self.selected = 0;
                    moved = true;
                }
                search.response.request_focus();
                let entries = self.entries(scene);
                for command in commands {
                    if command == Command::Open {
                        self.chosen = entries.get(self.selected).cloned();
                    }
                    self.selected =
                        keys::moved(command, self.selected, entries.len(), ROWS as usize);
                }
                ui.add_space(8.0);
                if entries.is_empty() {
                    widgets::note(ui, "Nothing found. Press Esc to go back.");
                }
                let rows = Rows {
                    id: Id::unique("palette-results").with(scene.window),
                    height: ROW,
                    count: entries.len(),
                    view: ROW * ROWS,
                    reveal: moved.then_some(self.selected),
                };
                rows.show(ui, ScrollArea::vertical().max_height(ROW * ROWS), |ui, index| {
                    let size = vec2(ui.available_width(), ROW);
                    let (rect, row) = ui.allocate_exact_size(size, Sense::CLICK);
                    show_entry(ui, scene, rect, &entries[index], &row, index == self.selected);
                    if row.clicked() {
                        self.chosen = Some(entries[index].clone());
                    }
                });
            });
        if self.chosen.is_some() {
            ctx.request_repaint();
            return true;
        }
        open
    }

    /// What the search finds. Before anything is typed, everything that opens in a tab
    /// and then every other command.
    fn entries(&self, scene: &Scene) -> Vec<Entry> {
        if let Some(tab) = self.after {
            let choices =
                [Some(Jump::Repeat(tab)), scene.has_shell().then_some(Jump::LocalTerminal)];
            let choices = choices.into_iter().flatten().filter(|choice| {
                self.query.trim().is_empty() || search::names(&choice.label(), &self.query)
            });
            let found = search::matching(&scene.library.sessions, &Filter::default(), &self.query);
            let sessions =
                found.close.into_iter().chain(found.fuzzy).map(|s| Entry::Session(s.id.clone()));
            return choices.map(Entry::Jump).chain(sessions).collect();
        }
        let found = entries(scene, &Filter::default(), &self.query);
        if !self.query.trim().is_empty() {
            return found;
        }
        let (first, others): (Vec<_>, Vec<_>) =
            Jump::available(scene).partition(|jump| *jump == Jump::LocalTerminal);
        let first = first.into_iter().map(Entry::Jump);
        first.chain(found).chain(others.into_iter().map(Entry::Jump)).collect()
    }
}

fn show_entry(
    ui: &mut Ui,
    scene: &Scene,
    rect: Rect,
    entry: &Entry,
    row: &egui::Response,
    selected: bool,
) {
    widgets::row_background(ui, rect, selected, row.hovered(), false);
    match entry {
        Entry::Jump(jump) => {
            widgets::describe_row(row, None, selected, &jump.label());
            paint_jump(ui, rect, jump);
        }
        Entry::Session(id) => {
            let Some(session) = scene.library.session(id) else { return };
            widgets::describe_row(row, None, selected, &session.fields.name);
            let state = scene.live_state(id);
            let status = state.map(|state| (status_text(state), status_color(ui, state)));
            paint_session(ui, rect, &session.fields, false, status);
        }
        // Only the list shows these.
        Entry::Folder(_) => {}
    }
}
