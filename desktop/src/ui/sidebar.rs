//! The saved sessions beside an open one, for people who go from one to the next all the
//! time. It is off until someone turns it on in the settings.

use egui::{Id, Key, Modifiers, Panel, Rect, Response, ScrollArea, Sense, Ui, UiBuilder, vec2};
use fastframe_fonts::Weight;
use fastframe_ui::{Input, tokens};

use super::icons::Icon;
use super::keys::{self, Command, Place};
use super::palette::Entry;
use super::rows::{
    Rows, folder_text, paint_folder, session_text, status_color, status_text, two_lines,
};
use super::widgets::{self, PROTOCOL_TAG};
use super::{Scene, sessions};
use crate::model::SessionId;
use crate::search::{self, Filter};
use crate::store::Library;

/// What the session keeps. With less, a terminal with its files open would be too small
/// for its own buttons.
const SESSION: f32 = 560.0;
const WIDTH: f32 = 240.0;
const ROW: f32 = 46.0;
const GAP: f32 = 8.0;
/// How far a session starts behind its folder.
const INDENT: f32 = 14.0;

#[derive(Default)]
pub struct Sidebar {
    query: String,
    /// Which of the sessions that the search found Enter opens.
    chosen: usize,
    /// Whether the search had the keyboard in the last pass. Escape takes that away
    /// before anyone here can see the key.
    had_keyboard: bool,
    /// The session that was in front in the last pass.
    front: Option<SessionId>,
}

impl Sidebar {
    /// Call it while a session is in front. It leaves the rest of `ui` to that one.
    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        // Full screen is for the session alone.
        let is_full_screen = ui.input(|input| input.viewport().fullscreen == Some(true));
        let room = ui.available_width() - SESSION;
        if !scene.library.settings.show_sidebar || is_full_screen || room < WIDTH {
            return;
        }
        let had_keyboard = self.had_keyboard;
        let frame = egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(8);
        let panel = Panel::left("sidebar").resizable(true);
        let panel = panel.default_size(WIDTH).size_range(180.0..=room.min(400.0));
        panel.frame(frame).show(ui, |ui| {
            // Taken before the search field can use them, and followed once it has
            // taken in what was typed just before them.
            let commands = match had_keyboard {
                true => keys::pressed(ui.ctx(), Place::Results),
                false => Vec::new(),
            };
            let field = self.search(ui);
            ui.add_space(GAP);
            let entries = self.entries(scene.library);
            let mut reveal = self.follow_front(scene, &entries);
            if field.changed() {
                self.chosen = 0;
                reveal = Some(0);
            }
            if self.is_searching() {
                let page = (ui.available_height() / ROW) as usize;
                for command in commands {
                    if command != Command::Open {
                        self.chosen = keys::moved(command, self.chosen, entries.len(), page);
                        reveal = Some(self.chosen);
                    } else if let Some(entry) = entries.get(self.chosen) {
                        scene.actions.push(entry.action());
                        self.query.clear();
                        field.surrender_focus();
                    }
                }
            }
            self.list(ui, scene, &entries, reveal);
        });
        scene.on_sidebar = had_keyboard || self.had_keyboard;
    }

    fn is_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn search(&mut self, ui: &mut Ui) -> Response {
        let field = Input::search(&mut self.query)
            .id(Id::unique("sidebar-search"))
            .placeholder("Search sessions")
            .accessibility_label("Search sessions")
            .show(ui)
            .response;
        if std::mem::replace(&mut self.had_keyboard, field.has_focus()) {
            // It only gave up the keyboard. The session, which gets that now, must not
            // hear of the key.
            ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        }
        field
    }

    /// The same as in the list of sessions, or what the search finds.
    fn entries(&self, library: &Library) -> Vec<Entry> {
        if !self.is_searching() {
            return sessions::everything(library);
        }
        let found = search::matching(&library.sessions, &Filter::default(), &self.query);
        found.all().map(|session| Entry::Session(session.id.clone())).collect()
    }

    /// The row of the session in front, if another one was there before. Only then, so
    /// someone can still scroll away from it.
    fn follow_front(&mut self, scene: &Scene, entries: &[Entry]) -> Option<usize> {
        let front = scene.front().map(|tab| &tab.session.id);
        if self.front.as_ref() == front {
            return None;
        }
        self.front = front.cloned();
        entries.iter().position(|entry| entry.session() == front)
    }

    fn list(&self, ui: &mut Ui, scene: &mut Scene, entries: &[Entry], reveal: Option<usize>) {
        if entries.is_empty() {
            let is_searching = self.is_searching();
            let why = if is_searching { "No sessions found" } else { "No saved sessions yet" };
            widgets::note(ui, why);
            return;
        }
        let rows = Rows {
            id: Id::unique("sidebar-sessions"),
            height: ROW,
            count: entries.len(),
            view: ui.available_height(),
            reveal,
        };
        rows.show(ui, ScrollArea::vertical().auto_shrink(false), |ui, index| {
            let entry = &entries[index];
            let size = vec2(ui.available_width(), ROW);
            // Not a tab stop. The search leads to every session from the keyboard.
            let (rect, row) = ui.allocate_exact_size(size, Sense::CLICK);
            let is_chosen = self.had_keyboard && self.is_searching() && index == self.chosen;
            match entry {
                Entry::Session(id) => self.session_row(ui, scene, id, rect, &row, is_chosen),
                Entry::Folder(name) => folder_row(ui, scene, name, rect, &row),
                Entry::Jump(_) => {}
            }
            // One click is enough here. Whoever is used to two does not want the folder back
            // as it was.
            let undoes = row.double_clicked() && matches!(entry, Entry::Folder(_));
            if row.clicked() && !undoes {
                scene.actions.push(entry.action());
            }
        });
    }

    fn session_row(
        &self,
        ui: &mut Ui,
        scene: &Scene,
        id: &SessionId,
        rect: Rect,
        row: &Response,
        is_chosen: bool,
    ) {
        let Some(session) = scene.library.session(id) else { return };
        let fields = &session.fields;
        let state = scene.live_state(id);
        let is_front = self.front.as_ref() == Some(id);
        let about = session_text(fields, state.map_or("", status_text));
        widgets::describe_row(row, None, is_front, &about);
        let is_lit = row.hovered() || is_chosen;
        widgets::row_background(ui, rect.shrink(1.0), is_front, is_lit, is_chosen);

        let theme = tokens(ui.ctx());
        let is_below_folder =
            !self.is_searching() && scene.library.settings.show_folders && fields.folder.is_some();
        let mut text = rect.shrink2(vec2(GAP, 0.0));
        text.min.x += if is_below_folder { INDENT } else { 0.0 };
        widgets::protocol_tag(ui, text.left_center(), fields.protocol);
        text.min.x += PROTOCOL_TAG + GAP;
        if let Some(state) = state {
            let dot = text.right_center() - vec2(4.0, 0.0);
            ui.painter().circle_filled(dot, 3.5, status_color(ui, state));
            text.max.x -= 8.0 + GAP;
        }
        if fields.favorite {
            let star =
                Rect::from_center_size(text.right_center() - vec2(6.0, 0.0), vec2(12.0, 12.0));
            let icon = Icon::StarFilled.image(theme.warning.background, 12.0);
            ui.new_child(UiBuilder::new().max_rect(star)).add(icon);
            text.max.x -= 12.0 + GAP;
        }
        let (upper, lower) = two_lines(text);
        widgets::line(ui, upper, &fields.name, Weight::Medium.font_id(13.5), theme.foreground);
        let mono = egui::FontId::monospace(11.5);
        widgets::line(ui, lower, &fields.target(), mono, theme.muted_foreground);
    }
}

fn folder_row(ui: &mut Ui, scene: &Scene, name: &str, rect: Rect, row: &Response) {
    let Some(folder) = scene.library.folder(name) else { return };
    let sessions = scene.library.sessions_in(Some(name)).count();
    widgets::describe_row(row, None, false, &folder_text(folder, sessions));
    widgets::row_background(ui, rect.shrink(1.0), false, row.hovered(), false);
    paint_folder(ui, rect, folder, sessions);
}
