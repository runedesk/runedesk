//! The list of saved sessions: one search field, one filter menu, one list.

use egui::scroll_area::ScrollSource;
use egui::{
    CursorIcon, EventFilter, Id, Key, Modifiers, Rect, Response, Role, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, vec2,
};
use fastframe_ui::{
    Button, DropdownButton, Empty, Input, Menu, MenuItem, MenuUi, Tag, TextRole, Tooltip, tokens,
};

use super::folders::FolderDialog;
use super::icons::Icon;
use super::keys::{self, Command, Place};
use super::palette::{self, Entry};
use super::rows::{Rows, paint_folder, paint_session, status_color, status_text};
use super::widgets::{self, count};
use super::{Action, Scene, settings};
use crate::librarian::Request;
use crate::model::{
    AuthMethod, Protocol, Session, SessionDraft, SessionFields, SessionId, Settings,
};
use crate::search::Filter;
use crate::store::{Library, SecretLink, SecretOwner};

const ROW: f32 = 44.0;
/// How close to its edges something dragged scrolls the list, and how fast each second.
const EDGE: f32 = 36.0;
const SCROLL_SPEED: f32 = 500.0;

/// What the list remembers while other tabs are in front.
#[derive(Default)]
pub struct Sessions {
    pub query: String,
    pub filter: Filter,
    pub selected: Option<Entry>,
    /// Where the selected row was, so a neighbor can replace it.
    position: usize,
    /// Whether the selected session's details are beside the list.
    pub details: bool,
    /// The session or folder that someone holds with the mouse.
    dragged: Option<Entry>,
    /// What the open menu is about. Nothing stands for the list itself.
    menu: Option<Entry>,
    /// The selected row should open its menu once it is drawn.
    menu_wanted: bool,
    focus: Option<Focus>,
    /// The search field's own id, once it has been drawn.
    search_field: Option<Id>,
    scroll_to_selected: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Search,
    List,
}

fn search_id() -> Id {
    Id::unique("session-search")
}

fn list_id() -> Id {
    Id::unique("session-list")
}

impl Sessions {
    pub fn focus_search(&mut self) {
        self.focus = Some(Focus::Search);
    }

    pub fn toggle_details(&mut self) {
        self.details = !self.details;
    }

    pub fn focus_list(&mut self) {
        self.focus = Some(Focus::List);
    }

    /// The screen came to the front, and whatever had the keyboard is gone.
    pub fn take_keyboard(&mut self, scene: &Scene) {
        if scene.is_phone {
            // The search would open the keyboard, which covers half of the list.
            self.focus = Some(Focus::List);
        }
        let place = if scene.library.sessions.is_empty() { Focus::Search } else { Focus::List };
        self.focus.get_or_insert(place);
    }

    /// Selects a session and brings it into view, clearing a search or filter
    /// that would hide it.
    pub fn reveal(&mut self, id: SessionId, scene: &Scene) {
        let entry = Entry::Session(id);
        if !self.entries(scene).contains(&entry) {
            self.query.clear();
            self.filter = Filter::default();
        }
        self.select(entry);
    }

    pub fn select(&mut self, entry: Entry) {
        self.selected = Some(entry);
        self.scroll_to_selected = true;
    }

    /// What the list shows. Folders come first, and then the sessions without one.
    fn entries(&self, scene: &Scene) -> Vec<Entry> {
        if !self.shows_all() {
            return palette::entries(scene, &self.filter, &self.query);
        }
        let library = scene.library;
        let entry = |session: &Session| Entry::Session(session.id.clone());
        if !library.settings.show_folders {
            return library.sessions.iter().map(entry).collect();
        }
        let sessions_in = |folder| library.sessions_in(folder).map(entry);
        let mut entries = Vec::new();
        for folder in &library.folders {
            entries.push(Entry::Folder(folder.name.clone()));
            if folder.is_open {
                entries.extend(sessions_in(Some(folder.name.as_str())));
            }
        }
        entries.extend(sessions_in(None));
        entries
    }

    fn selected_session(&self) -> Option<SessionId> {
        self.selected.as_ref()?.session().cloned()
    }

    /// Whether nothing narrows the list. Only then it has the order that people give it,
    /// and places to drag something to.
    fn shows_all(&self) -> bool {
        self.query.trim().is_empty() && !self.filter.is_active()
    }

    fn shows_folders(&self, scene: &Scene) -> bool {
        self.shows_all() && scene.library.settings.show_folders
    }

    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let has_focus = |id| ui.memory(|memory| memory.has_focus(id));
        let list_focused = has_focus(list_id());
        self.keep_selection_valid(scene);
        // Taken before the search field can use them, and followed once it has
        // taken in what was typed just before them.
        let commands = if list_focused || self.search_field.is_some_and(has_focus) {
            keys::pressed(ui.ctx(), Place::Results)
        } else {
            Vec::new()
        };
        if list_focused {
            self.list_commands(ui, scene);
        }

        if self.details && self.selected_session().is_some() {
            if scene.is_narrow {
                egui::CentralPanel::default().show(ui, |ui| self.details(ui, scene));
                return;
            }
            egui::Panel::right("session-details")
                .default_size(300.0)
                .size_range(260.0..=420.0)
                .resizable(true)
                .show(ui, |ui| self.details(ui, scene));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            self.toolbar(ui, scene);
            ui.add_space(8.0);
            self.navigate(ui, scene, commands);
            let is_empty = scene.library.sessions.is_empty() && scene.library.folders.is_empty();
            if is_empty && self.query.trim().is_empty() {
                empty_library(ui, scene);
            } else {
                self.list(ui, scene);
            }
        });
    }

    /// Keeps something selected whenever the list shows anything, so Enter
    /// always has a target. The nearest remaining row replaces a removed one.
    fn keep_selection_valid(&mut self, scene: &Scene) {
        let shown = self.entries(scene);
        let selected = |entry: &Entry| Some(entry) == self.selected.as_ref();
        if let Some(position) = shown.iter().position(selected) {
            self.position = position;
        } else {
            self.position = match self.selected {
                // The first thing that Enter can open.
                None => shown.iter().position(|it| !matches!(it, Entry::Folder(_))).unwrap_or(0),
                Some(_) => self.position.min(shown.len().saturating_sub(1)),
            };
            self.selected = shown.get(self.position).cloned();
            self.scroll_to_selected = true;
        }
    }

    fn navigate(&mut self, ui: &Ui, scene: &mut Scene, commands: Vec<Command>) {
        let entries = self.entries(scene);
        let page = (ui.available_height() / ROW) as usize;
        for command in commands {
            let selected = |entry: &Entry| Some(entry) == self.selected.as_ref();
            let current = entries.iter().position(selected).unwrap_or(0);
            match command {
                Command::MoveUp => self.move_selected(scene, -1),
                Command::MoveDown => self.move_selected(scene, 1),
                Command::Open => scene.actions.extend(self.selected.as_ref().map(Entry::action)),
                _ => {
                    let place = keys::moved(command, current, entries.len(), page);
                    self.selected = entries.get(place).cloned();
                    self.scroll_to_selected = true;
                }
            }
        }
    }

    fn list_commands(&mut self, ui: &Ui, scene: &mut Scene) {
        let Some(selected) = self.selected.clone() else { return };
        for command in keys::pressed(ui.ctx(), Place::List) {
            match (&selected, command) {
                (Entry::Jump(_), _) => {}
                (_, Command::Menu) => {
                    self.menu_wanted = true;
                    self.scroll_to_selected = true;
                }
                (Entry::Session(id), command) => self.session_command(scene, id, command),
                (Entry::Folder(folder), command) => folder_command(scene, folder, command),
            }
        }
        if self.details && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.details = false;
            self.focus_list();
        }
    }

    fn session_command(&mut self, scene: &mut Scene, id: &SessionId, command: Command) {
        let Some(session) = scene.library.session(id) else { return };
        match command {
            Command::ToggleFavorite => scene.actions.push(Action::ToggleFavorite(id.clone())),
            Command::Details => self.details = !self.details,
            Command::Edit => scene.actions.push(Action::Edit(id.clone())),
            Command::Delete => scene.actions.push(Action::AskDelete(id.clone())),
            Command::CloseFolder if self.shows_folders(scene) => {
                if let Some(folder) = &session.fields.folder {
                    self.select(Entry::Folder(folder.clone()));
                }
            }
            _ => {}
        }
    }

    /// Moves the selected session among the ones beside it, or the selected folder.
    fn move_selected(&self, scene: &mut Scene, by: isize) {
        if !self.shows_all() {
            return;
        }
        let library = scene.library;
        let action = match &self.selected {
            Some(Entry::Session(id)) => library.session(id).and_then(|session| {
                let ids: Vec<_> = beside(library, session).map(|it| &it.id).collect();
                let before = moved_before(&ids, &id, by)?;
                place(library, id, session.fields.folder.as_deref(), before.copied().cloned())
            }),
            Some(Entry::Folder(name)) => {
                let names: Vec<_> = library.folders.iter().map(|it| it.name.as_str()).collect();
                moved_before(&names, &name.as_str(), by)
                    .and_then(|before| place_folder(library, name, before.copied()))
            }
            _ => None,
        };
        scene.actions.extend(action);
    }

    fn toolbar(&mut self, ui: &mut Ui, scene: &mut Scene) {
        ui.add_space(12.0);
        let filter_before = self.filter.clone();
        ui.horizontal(|ui| {
            let filter_label = match self.filter.count() {
                0 => "Filters".to_owned(),
                active => format!("Filters ({active})"),
            };
            let mut search = Input::search(&mut self.query)
                .id(search_id())
                .placeholder("Search sessions or commands…")
                .accessibility_label("Search sessions or commands")
                .width(widgets::width_before_buttons(ui))
                .select_all(self.focus == Some(Focus::Search));
            if !scene.is_narrow {
                let shortcut = keys::shortcut(Command::Search).unwrap();
                search = search.end_text(ui.ctx().format_shortcut(&shortcut));
            }
            let search = search.show(ui);
            self.search_field = Some(search.response.id);
            if self.focus == Some(Focus::Search) {
                self.focus = None;
            }
            if search.response.changed() {
                self.selected = None;
                self.position = 0;
                self.keep_selection_valid(scene);
            }
            let buttons = ui.scope(|ui| {
                let icon = widgets::icon(ui, Icon::Filter);
                let filters = if scene.is_narrow {
                    Button::icon_only(icon).accessibility_label(filter_label)
                } else {
                    Button::new(filter_label).icon(icon)
                };
                let filters = ui.add(filters.selected(self.filter.is_active()));
                Menu::new().show(&filters, |menu| self.filter_menu(menu, scene));
                if !scene.library.folders.is_empty() {
                    self.folders_button(ui, scene);
                }
                new_session_button(ui, scene);
            });
            widgets::remember_buttons(ui, buttons.response.rect.width());
        });
        if self.filter != filter_before {
            self.position = 0;
        }
    }

    /// Switches between folders and one list of all sessions.
    fn folders_button(&self, ui: &mut Ui, scene: &mut Scene) {
        let is_on = scene.library.settings.show_folders;
        let name = if is_on { "Show all sessions without folders" } else { "Show folders" };
        let button = Button::icon_only(widgets::icon(ui, Icon::Folder))
            .accessibility_label(name)
            .selected(is_on)
            // What a search finds has no folders anyway.
            .disabled(!self.shows_all());
        if Tooltip::new(name).show(ui.add(button)).clicked() {
            show_folders(scene, !is_on);
        }
    }

    fn filter_menu(&mut self, menu: &mut MenuUi<'_>, scene: &Scene) {
        let filter = &mut self.filter;
        menu.checkbox("Favorites", &mut filter.favorites);
        menu.checkbox("Recently used", &mut filter.recent);
        menu.separator();
        for protocol in scene.protocols() {
            choice(menu, protocol.as_str(), protocol, &mut filter.protocol);
        }
        if !scene.library.folders.is_empty() {
            menu.submenu("Folder", |menu| {
                for folder in &scene.library.folders {
                    choice(menu, &folder.name, folder.name.clone(), &mut filter.folder);
                }
            });
        }
        let tags = scene.library.tags();
        if !tags.is_empty() {
            menu.submenu("Tag", |menu| {
                for tag in tags {
                    choice(menu, &tag.clone(), tag, &mut filter.tag);
                }
            });
        }
        menu.separator();
        let clear = MenuItem::new("Clear filters").disabled(!filter.is_active());
        if menu.add(clear).clicked() {
            *filter = Filter::default();
        }
    }

    fn list(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let area = ui.available_rect_before_wrap();
        let list = ui.interact(area, list_id(), Sense::click());
        list.widget_info(|| WidgetInfo::labeled(Role::ListBox, true, "Sessions"));
        if self.focus == Some(Focus::List) {
            self.focus = None;
            list.request_focus();
        }
        if list.has_focus() {
            let arrows = EventFilter {
                vertical_arrows: true,
                horizontal_arrows: true,
                escape: self.details,
                ..EventFilter::default()
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(list_id(), arrows));
        }

        let entries = self.entries(scene);
        if entries.is_empty() {
            self.no_results(ui);
            return;
        }
        let source =
            ScrollSource { drag: egui::scroll_area::DragScroll::OnTouch, ..Default::default() };
        let mut scroll = ScrollArea::vertical().auto_shrink(false).scroll_source(source);
        if let Some(speed) = self.drag_scroll(ui, area) {
            let by = speed * ui.input(|input| input.stable_dt.min(0.1));
            scroll = scroll.vertical_scroll_offset((Rows::offset(ui, list_id()) + by).max(0.0));
            ui.ctx().request_repaint();
        }
        let reveal = std::mem::take(&mut self.scroll_to_selected).then(|| {
            let selected = |entry: &Entry| Some(entry) == self.selected.as_ref();
            entries.iter().position(selected).unwrap_or(0)
        });
        if self.dragged.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        // One more row leads out of a folder while someone drags a session from there.
        let dragged = self.dragged_session().and_then(|id| scene.library.session(id));
        let leads_out = self.shows_folders(scene)
            && dragged.is_some_and(|session| session.fields.folder.is_some());
        let count = entries.len() + usize::from(leads_out);
        let rows = Rows { id: list_id(), height: ROW, count, view: area.height(), reveal };
        rows.show(ui, scroll, |ui, index| match entries.get(index) {
            Some(Entry::Session(id)) => self.row(ui, scene, id, (index, count), &list),
            Some(Entry::Folder(folder)) => self.folder_row(ui, scene, folder, &list),
            Some(Entry::Jump(jump)) => self.jump_row(ui, scene, jump, &list),
            None => self.way_out(ui, scene),
        });
        self.drag_folder(ui, scene, &entries, area);
        // A drop outside the rows moves nothing.
        if !ui.input(|input| input.pointer.any_down()) {
            self.dragged = None;
        }
        self.menu(scene, &list);
    }

    fn dragged_session(&self) -> Option<&SessionId> {
        self.dragged.as_ref()?.session()
    }

    /// How fast the list has to scroll, so what is dragged gets to rows out of sight.
    fn drag_scroll(&self, ui: &Ui, area: Rect) -> Option<f32> {
        self.dragged.as_ref()?;
        let pointer = ui.input(|input| input.pointer.interact_pos())?;
        if pointer.y < area.top() + EDGE {
            Some(-SCROLL_SPEED)
        } else if pointer.y > area.bottom() - EDGE {
            Some(SCROLL_SPEED)
        } else {
            None
        }
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        id: &SessionId,
        (index, count): (usize, usize),
        list: &Response,
    ) {
        let Some(session) = scene.library.session(id) else { return };
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        // Rows are not tab stops: the list is one, and the arrows move inside it.
        let row = ui.interact(rect, list_id().with(id), row_sense(scene));
        let selected = self.selected_session().as_ref() == Some(id);
        let state = scene.live_state(id);
        let theme = tokens(ui.ctx());
        let (status, status_color) = match (state, session.last_used_at) {
            (Some(state), _) => (status_text(state).to_owned(), status_color(ui, state)),
            (None, _) if scene.library.problem(session).is_some() => {
                ("Needs details".to_owned(), theme.warning.background)
            }
            (None, Some(used)) => (widgets::ago(used, scene.now), theme.muted_foreground),
            (None, None) => (String::new(), theme.muted_foreground),
        };
        let fields = &session.fields;
        let mut about = vec![fields.name.as_str(), fields.protocol.as_str()];
        let target = fields.target();
        about.extend([target.as_str(), status.as_str()].into_iter().filter(|it| !it.is_empty()));
        widgets::describe_row(&row, Some(list_id()), selected, &about.join(", "));
        widgets::row_background(ui, rect.shrink(1.0), selected, row.hovered(), list.has_focus());

        if row.clicked() || row.secondary_clicked() {
            self.selected = Some(Entry::Session(id.clone()));
            list.request_focus();
        }
        let is_opened = if scene.is_phone { row.clicked() } else { row.double_clicked() };
        if is_opened {
            scene.actions.push(Action::Connect(id.clone()));
        }
        if row.secondary_clicked() {
            let at = ui.input(|input| input.pointer.interact_pos()).unwrap_or(rect.center());
            self.menu = Some(Entry::Session(id.clone()));
            Menu::open_at(ui.ctx(), menu_id(), at);
        } else if selected && std::mem::take(&mut self.menu_wanted) {
            self.menu = Some(Entry::Session(id.clone()));
            Menu::open_from_keyboard_at(ui.ctx(), menu_id(), rect.left_bottom() + vec2(38.0, 0.0));
        }
        self.drag(ui, scene, id, (index, count), &row);

        let status = Some((status.as_str(), status_color)).filter(|(text, _)| !text.is_empty());
        let below_folder = self.shows_folders(scene) && session.fields.folder.is_some();
        let columns = paint_session(ui, rect, &session.fields, below_folder, status);
        let star = if session.fields.favorite { Icon::StarFilled } else { Icon::Star };
        let name =
            if session.fields.favorite { "Remove from favorites" } else { "Add to favorites" };
        if row_button(ui, columns.star, star, name, id, session.fields.favorite).clicked() {
            scene.actions.push(Action::ToggleFavorite(id.clone()));
        }
        let more = row_button(ui, columns.menu, Icon::More, "More actions", id, false);
        if more.clicked() {
            self.selected = Some(Entry::Session(id.clone()));
            self.menu = Some(Entry::Session(id.clone()));
            list.request_focus();
            Menu::open_at(ui.ctx(), menu_id(), more.rect.left_bottom());
        }
    }

    fn folder_row(&mut self, ui: &mut Ui, scene: &mut Scene, name: &str, list: &Response) {
        let Some(folder) = scene.library.folder(name) else { return };
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let row = ui.interact(rect, list_id().with(("folder", name)), row_sense(scene));
        let entry = Entry::Folder(name.to_owned());
        if row.drag_started() {
            self.dragged = Some(entry.clone());
        }
        let selected = self.selected.as_ref() == Some(&entry);
        let sessions = scene.library.sessions_in(Some(name)).count();
        let state = if folder.is_open { "open" } else { "closed" };
        let about = format!("{name}, folder, {}, {state}", count(sessions, "session"));
        widgets::describe_row(&row, Some(list_id()), selected, &about);
        widgets::row_background(ui, rect.shrink(1.0), selected, row.hovered(), list.has_focus());
        let menu = paint_folder(ui, rect, folder, sessions);
        let more = row_button(ui, menu, Icon::More, "More actions", ("folder", name), false);
        self.drop_into(ui, scene, name, rect);

        // The second click of a double click means the same folder, not the way back.
        if row.clicked() && !row.double_clicked() {
            scene.actions.push(entry.action());
        }
        let menu_at = if more.clicked() {
            Some(more.rect.left_bottom())
        } else if row.secondary_clicked() {
            ui.input(|input| input.pointer.interact_pos())
        } else {
            None
        };
        if row.clicked() || menu_at.is_some() {
            self.selected = Some(entry.clone());
            list.request_focus();
        }
        if let Some(at) = menu_at {
            self.menu = Some(entry);
            Menu::open_at(ui.ctx(), menu_id(), at);
        } else if selected && std::mem::take(&mut self.menu_wanted) {
            self.menu = Some(entry);
            Menu::open_from_keyboard_at(ui.ctx(), menu_id(), rect.left_bottom() + vec2(38.0, 0.0));
        }
    }

    /// Takes a dragged session into a folder.
    fn drop_into(&mut self, ui: &Ui, scene: &mut Scene, folder: &str, row: Rect) {
        let Some(id) = self.dragged_session() else { return };
        let is_there = scene
            .library
            .session(id)
            .is_none_or(|session| session.fields.folder.as_deref() == Some(folder));
        if is_there || !is_over(ui, row) {
            return;
        }
        let theme = tokens(ui.ctx());
        let line = Stroke::new(2.0, theme.primary.background);
        let frame = row.shrink(2.0);
        ui.painter().rect_stroke(frame, theme.shape.radius, line, StrokeKind::Inside);
        self.drop_at(ui, scene, Some(folder), None);
    }

    /// The row below all others that takes a dragged session out of its folder.
    fn way_out(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let theme = tokens(ui.ctx());
        let is_over = is_over(ui, rect);
        let color = if is_over { theme.primary.background } else { theme.border };
        let line = Stroke::new(if is_over { 2.0 } else { 1.0 }, color);
        let frame = rect.shrink(2.0);
        ui.painter().rect_stroke(frame, theme.shape.radius, line, StrokeKind::Inside);
        let font = TextRole::Callout.font_id(ui.ctx());
        let mut text = rect;
        text.min.x += 38.0;
        let about = "Drop it here to take it out of its folder";
        widgets::line(ui, text, about, font, theme.muted_foreground);
        if is_over {
            self.drop_at(ui, scene, None, None);
        }
    }

    /// Puts the dragged session there once the button is up.
    fn drop_at(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        folder: Option<&str>,
        before: Option<SessionId>,
    ) {
        if ui.input(|input| input.pointer.any_released())
            && let Some(Entry::Session(dragged)) = self.dragged.take()
        {
            scene.actions.extend(place(scene.library, &dragged, folder, before));
        }
    }

    /// Shows between which folders a dragged one would land, and puts it there once the
    /// button is up. An open folder and its sessions stay together.
    fn drag_folder(&mut self, ui: &Ui, scene: &mut Scene, entries: &[Entry], area: Rect) {
        let Some(Entry::Folder(dragged)) = &self.dragged else { return };
        let pointer = ui.input(|input| input.pointer.interact_pos());
        let Some(pointer) = pointer.filter(|pointer| area.contains(*pointer)) else { return };
        let library = scene.library;
        let top = area.top() - Rows::offset(ui, list_id());
        let folders = entries.iter().enumerate().filter_map(|(index, entry)| match entry {
            Entry::Folder(name) => Some((index, Some(name.as_str()))),
            _ => None,
        });
        let end = entries.len() - library.sessions_in(None).count();
        let gaps = folders.chain([(end, None)]);
        let gaps = gaps.map(|(index, before)| (top + index as f32 * ROW, before));
        let distance = |(y, _): &(f32, Option<&str>)| (y - pointer.y).abs();
        let Some((y, before)) = gaps.min_by(|a, b| distance(a).total_cmp(&distance(b))) else {
            return;
        };
        let line = Stroke::new(2.0, tokens(ui.ctx()).primary.background);
        ui.painter().with_clip_rect(area.expand(1.0)).hline(area.x_range(), y, line);
        if ui.input(|input| input.pointer.any_released()) {
            scene.actions.extend(place_folder(library, dragged, before));
            self.dragged = None;
        }
    }

    fn jump_row(&mut self, ui: &mut Ui, scene: &mut Scene, jump: &palette::Jump, list: &Response) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let row = ui.interact(rect, list_id().with(jump.label()), Sense::CLICK);
        let entry = Entry::Jump(jump.clone());
        let selected = self.selected.as_ref() == Some(&entry);
        widgets::describe_row(&row, Some(list_id()), selected, &jump.label());
        widgets::row_background(ui, rect.shrink(1.0), selected, row.hovered(), list.has_focus());
        palette::paint_jump(ui, rect, jump);
        if row.clicked() {
            scene.actions.push(entry.action());
        }
    }

    fn drag(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        id: &SessionId,
        (index, count): (usize, usize),
        row: &Response,
    ) {
        if !self.shows_all() {
            self.dragged = None;
            return;
        }
        if row.drag_started() {
            self.dragged = Some(Entry::Session(id.clone()));
        }
        let library = scene.library;
        let dragged = self.dragged_session().and_then(|id| library.session(id));
        let (Some(dragged), Some(session)) = (dragged, library.session(id)) else { return };
        let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) else { return };
        // The row under the pointer shows where the dragged one would land.
        let first = index == 0 && pointer.y < row.rect.top();
        let last = index + 1 == count && pointer.y >= row.rect.bottom();
        if !(row.rect.y_range().contains(pointer.y) || first || last) {
            return;
        }
        let before = pointer.y < row.rect.center().y;
        let edge = if before { row.rect.top() } else { row.rect.bottom() };
        let line = Stroke::new(2.0, tokens(ui.ctx()).primary.background);
        ui.painter().hline(row.rect.x_range(), edge, line);
        // Without folders in the list, nobody means to change the folder.
        let place = if library.settings.show_folders { session } else { dragged };
        let mut from_here = beside(library, session).skip_while(|it| it.id != *id);
        let next = from_here.nth(usize::from(!before)).map(|session| session.id.clone());
        self.drop_at(ui, scene, place.fields.folder.as_deref(), next);
    }

    /// The menu of one row, or of the empty space below them. The list is what gets the
    /// keyboard back from it.
    fn menu(&mut self, scene: &mut Scene, list: &Response) {
        if list.secondary_clicked() {
            self.menu = None;
        }
        let menu = Menu::new().id(menu_id());
        match self.menu.clone() {
            Some(Entry::Session(id)) => self.session_menu(menu, scene, id, list),
            Some(Entry::Folder(folder)) => {
                menu.show_context(list, |menu| folder_menu(menu, scene, &folder));
            }
            Some(Entry::Jump(_)) => {}
            None => {
                menu.show_context(list, |menu| {
                    if menu.item("New session").clicked() {
                        scene.actions.push(Action::New(None));
                    }
                    if menu.item("New folder…").clicked() {
                        scene.actions.push(Action::AskFolder(FolderDialog::create(None)));
                    }
                });
            }
        }
    }

    fn session_menu(&mut self, menu: Menu, scene: &mut Scene, id: SessionId, list: &Response) {
        let Some(session) = scene.library.session(&id) else { return };
        let fields = &session.fields;
        let (favorite, target) = (fields.favorite, fields.target());
        // Only a tab that leads to where the session points now.
        let jump_hosts = scene.library.route(session).unwrap_or_default();
        let tab = scene.workspace.place_for(session, &jump_hosts);
        let live = tab.is_some_and(|tab| tab.state.is_live());
        menu.show_context(list, |menu| {
            let open = if live { "Go to session" } else { widgets::open_label(fields.protocol) };
            if menu.item(open).clicked() {
                scene.actions.push(Action::Connect(id.clone()));
            }
            if scene.opens_in_viewer(fields) && menu.item(widgets::open_viewer()).clicked() {
                scene.actions.push(Action::OpenViewer(fields.host.clone(), fields.port, None));
            }
            let details =
                MenuItem::new("Details").shortcut(keys::shortcut(Command::Details).unwrap());
            if menu.add(details).clicked() {
                self.selected = Some(Entry::Session(id.clone()));
                self.details = true;
            }
            let edit = MenuItem::new("Edit").shortcut(keys::shortcut(Command::Edit).unwrap());
            if menu.add(edit).clicked() {
                scene.actions.push(Action::Edit(id.clone()));
            }
            let star = if favorite { "Remove from favorites" } else { "Add to favorites" };
            let star =
                MenuItem::new(star).shortcut(keys::shortcut(Command::ToggleFavorite).unwrap());
            if menu.add(star).clicked() {
                scene.actions.push(Action::ToggleFavorite(id.clone()));
            }
            if fields.protocol != Protocol::Local && menu.item("Copy address").clicked() {
                scene.actions.push(Action::Copy(target.clone()));
            }
            menu.submenu("Move to folder", |menu| folder_choices(menu, scene, &id));
            menu.separator();
            let delete = MenuItem::new("Delete…")
                .destructive()
                .shortcut(keys::shortcut(Command::Delete).unwrap());
            if menu.add(delete).clicked() {
                scene.actions.push(Action::AskDelete(id.clone()));
            }
        });
    }

    fn no_results(&mut self, ui: &mut Ui) {
        let filtered = self.filter.is_active();
        let description = if filtered {
            "The filters may be hiding it.".to_owned()
        } else {
            format!("Nothing matches “{}”.", self.query.trim())
        };
        Empty::new()
            .icon(widgets::icon(ui, Icon::Search))
            .title("No sessions found")
            .description(description)
            .min_height(ui.available_height())
            .show(ui, |ui| {
                if filtered && ui.add(Button::new("Clear filters")).clicked() {
                    self.filter = Filter::default();
                }
                let searching = !self.query.trim().is_empty();
                if searching && ui.add(Button::new("Clear search")).clicked() {
                    self.query.clear();
                    self.focus_search();
                }
            });
    }

    fn details(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let Some(id) = self.selected_session() else { return };
        let Some(session) = scene.library.session(&id) else { return };
        let fields = &session.fields;
        ui.add_space(12.0);
        if widgets::drawer_header(ui, &fields.name) {
            self.details = false;
            self.focus_list();
        }
        ui.label(format!("{} · {}", fields.protocol.as_str(), fields.target()));
        ui.add_space(8.0);
        if let Some(problem) = scene.library.problem(session) {
            widgets::error(ui, problem);
        }
        if fields.protocol != Protocol::Local {
            widgets::note(ui, format!("Signs in with {}", sign_in_summary(scene, &id, fields)));
        }
        if let Some(jump_host) = fields.through.as_ref().and_then(|id| scene.library.session(id)) {
            widgets::note(ui, format!("Connects through {}", jump_host.fields.name));
        }
        if let Some(folder) = &fields.folder {
            widgets::note(ui, format!("Folder: {folder}"));
        }
        let used = session.last_used_at.map(|then| widgets::ago(then, scene.now));
        widgets::note(ui, format!("Last used: {}", used.unwrap_or_else(|| "never".to_owned())));
        if !fields.tags.is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for tag in &fields.tags {
                    ui.add(Tag::new(tag.as_str()).small());
                }
            });
        }
        if let Some(notes) = &fields.notes {
            ui.add_space(8.0);
            widgets::subheading(ui, "Notes");
            ScrollArea::vertical().max_height(ui.available_height() - 60.0).show(ui, |ui| {
                ui.label(notes);
            });
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let open = Button::primary(widgets::open_label(fields.protocol));
            if ui.add(open.small()).clicked() {
                scene.actions.push(Action::Connect(id.clone()));
            }
            if ui.add(Button::new("Edit").small()).clicked() {
                scene.actions.push(Action::Edit(id.clone()));
            }
            if ui.add(Button::destructive("Delete").small()).clicked() {
                scene.actions.push(Action::AskDelete(id.clone()));
            }
        });
    }
}

fn menu_id() -> Id {
    Id::unique("session-menu")
}

/// A finger that moves scrolls the list, so nobody can drag a row with it.
fn row_sense(scene: &Scene) -> Sense {
    if scene.is_phone { Sense::CLICK } else { Sense::CLICK | Sense::DRAG }
}

fn is_over(ui: &Ui, row: Rect) -> bool {
    let pointer = ui.input(|input| input.pointer.interact_pos());
    pointer.is_some_and(|pointer| row.y_range().contains(pointer.y))
}

pub fn show_folders(scene: &mut Scene, show_folders: bool) {
    let settings = Settings { show_folders, ..scene.library.settings.clone() };
    settings::change(scene, settings);
}

/// The sessions that one shares its part of the list with, itself included.
fn beside<'a>(library: &'a Library, session: &'a Session) -> impl Iterator<Item = &'a Session> {
    let folder = session.fields.folder.as_deref();
    let all_at_once = !library.settings.show_folders;
    library.sessions.iter().filter(move |it| all_at_once || it.fields.folder.as_deref() == folder)
}

/// What something comes in front of once it moved by some places. Nothing means the end.
fn moved_before<'a, T: PartialEq>(all: &'a [T], it: &T, by: isize) -> Option<Option<&'a T>> {
    let from = all.iter().position(|other| other == it)?;
    let to = from.saturating_add_signed(by).min(all.len() - 1);
    Some(if to > from { all.get(to + 1) } else { all.get(to) })
}

/// Moves a session into a folder, in front of another or last. Does nothing if it is there.
fn place(
    library: &Library,
    id: &SessionId,
    folder: Option<&str>,
    before: Option<SessionId>,
) -> Option<Action> {
    let session = library.session(id)?;
    let next = beside(library, session).skip_while(|it| it.id != *id).nth(1).map(|it| &it.id);
    let is_there = session.fields.folder.as_deref() == folder
        && (before.as_ref() == Some(id) || before.as_ref() == next);
    let (session, folder) = (id.clone(), folder.map(str::to_owned));
    (!is_there).then(|| Action::Library(Request::Place { session, folder, before }))
}

/// Moves a folder in front of another or behind all of them. Does nothing if it is there.
fn place_folder(library: &Library, folder: &str, before: Option<&str>) -> Option<Action> {
    let names = library.folders.iter().map(|it| it.name.as_str());
    let next = names.skip_while(|name| *name != folder).nth(1);
    let is_there = before == Some(folder) || before == next;
    let (folder, before) = (folder.to_owned(), before.map(str::to_owned));
    (!is_there).then(|| Action::Library(Request::PlaceFolder { folder, before }))
}

fn folder_command(scene: &mut Scene, name: &str, command: Command) {
    let Some(folder) = scene.library.folder(name) else { return };
    match command {
        Command::OpenFolder if !folder.is_open => {
            scene.actions.push(Entry::Folder(name.to_owned()).action());
        }
        Command::CloseFolder if folder.is_open => {
            scene.actions.push(Entry::Folder(name.to_owned()).action());
        }
        Command::Edit => {
            scene.actions.push(Action::AskFolder(FolderDialog::rename(name.to_owned())));
        }
        Command::Delete => delete_folder(scene, name),
        _ => {}
    }
}

/// An empty folder goes without a question.
fn delete_folder(scene: &mut Scene, name: &str) {
    let is_empty = scene.library.sessions_in(Some(name)).next().is_none();
    let name = name.to_owned();
    scene.actions.push(if is_empty {
        Action::Library(Request::DeleteFolder(name))
    } else {
        Action::AskFolder(FolderDialog::Delete(name))
    });
}

fn folder_menu(menu: &mut MenuUi<'_>, scene: &mut Scene, name: &str) {
    if menu.item("New session here").clicked() {
        let folder = Some(name.to_owned());
        let fields = SessionFields { folder, ..SessionDraft::new().fields };
        scene.actions.push(Action::New(Some(Box::new(fields))));
    }
    let rename = MenuItem::new("Rename…").shortcut(keys::shortcut(Command::Edit).unwrap());
    if menu.add(rename).clicked() {
        folder_command(scene, name, Command::Edit);
    }
    menu.separator();
    let delete =
        MenuItem::new("Delete").destructive().shortcut(keys::shortcut(Command::Delete).unwrap());
    if menu.add(delete).clicked() {
        delete_folder(scene, name);
    }
}

/// Where a session can go without dragging it.
fn folder_choices(menu: &mut MenuUi<'_>, scene: &mut Scene, id: &SessionId) {
    let library = scene.library;
    let Some(session) = library.session(id) else { return };
    let current = session.fields.folder.as_deref();
    let folders = library.folders.iter().map(|folder| Some(folder.name.as_str()));
    for folder in folders.chain([None]) {
        let label = folder.unwrap_or("No folder");
        let is_chosen = menu.add(MenuItem::new(label).checked(folder == current)).clicked();
        if is_chosen && folder != current {
            scene.actions.extend(place(library, id, folder, None));
        }
    }
    menu.separator();
    if menu.item("New folder…").clicked() {
        scene.actions.push(Action::AskFolder(FolderDialog::create(Some(id.clone()))));
    }
}

/// A checkable menu row that sets `current` to `value`, or clears it.
fn choice<T: PartialEq>(menu: &mut MenuUi<'_>, label: &str, value: T, current: &mut Option<T>) {
    let checked = current.as_ref() == Some(&value);
    if menu.add(MenuItem::new(label).checked(checked)).clicked() {
        *current = (!checked).then_some(value);
    }
}

/// A small icon inside a row that takes clicks but is not a tab stop.
fn row_button(
    ui: &mut Ui,
    area: Rect,
    icon: Icon,
    name: &str,
    row: impl egui::AsIdSalt,
    lit: bool,
) -> Response {
    let rect = Rect::from_center_size(area.center(), Vec2::splat(28.0));
    let response =
        ui.interact(rect, list_id().with((row, area.left() < 60.0, "button")), Sense::CLICK);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let theme = tokens(ui.ctx());
    if response.hovered() {
        ui.painter().rect_filled(rect, theme.shape.radius, theme.secondary.active);
    }
    let color = if lit { theme.warning.background } else { theme.muted_foreground };
    let image = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
    ui.new_child(UiBuilder::new().max_rect(image)).add(icon.image(color, 16.0));
    Tooltip::new(name).show(response)
}

/// How a session signs in, without revealing anything it signs in with.
fn sign_in_summary(scene: &Scene, id: &SessionId, fields: &SessionFields) -> String {
    match fields.auth_method {
        AuthMethod::Password => {
            match scene.library.secrets.get(&SecretOwner::SessionPassword(id.clone())) {
                Some(SecretLink::Stored(_)) => "a saved password".to_owned(),
                Some(SecretLink::NeedsInput) => "a password you need to enter again".to_owned(),
                None => "a password, asked for each time".to_owned(),
            }
        }
        AuthMethod::Key => match fields.key_path() {
            Some(path) => format!("the key file {path}"),
            None => "a key file that is not set".to_owned(),
        },
        AuthMethod::Credential => {
            let credential =
                fields.credential_id.as_ref().and_then(|id| scene.library.credential(id));
            match credential {
                Some(credential) => format!("the shared login “{}”", credential.fields.name),
                None => "a shared login that is not set".to_owned(),
            }
        }
    }
}

fn empty_library(ui: &mut Ui, scene: &mut Scene) {
    let how = if scene.is_phone { "a tap" } else { "a few keys" };
    Empty::new()
        .icon(widgets::icon(ui, Icon::Terminal))
        .title("No sessions yet")
        .description(format!("Save a server once, then open it from here with {how}."))
        .min_height(ui.available_height())
        .show(ui, |ui| {
            if ui.add(Button::primary("New session")).clicked() {
                scene.actions.push(Action::New(None));
            }
            if ui.add(Button::new("Import SSH config")).clicked() {
                scene.actions.push(Action::ImportSshConfig);
            }
        });
}

/// Creates a session, or brings some in from elsewhere.
fn new_session_button(ui: &mut Ui, scene: &mut Scene) {
    let color = tokens(ui.ctx()).primary.foreground;
    let text = if scene.is_narrow { "New" } else { "New session" };
    let new = Button::primary(text).icon(Icon::Plus.image(color, 16.0));
    let new = DropdownButton::split(new).menu_label("New folder or import").show(ui, |menu| {
        if menu.item("New folder…").clicked() {
            scene.actions.push(Action::AskFolder(FolderDialog::create(None)));
        }
        menu.separator();
        if menu.item("Import SSH config…").clicked() {
            scene.actions.push(Action::ImportSshConfig);
        }
        // An import never merges into a library that already has something.
        if scene.library.is_empty() && menu.item("Import RuneDesk data…").clicked() {
            scene.actions.push(Action::ShowWelcome);
        }
    });
    if new.clicked() {
        scene.actions.push(Action::New(None));
    }
}
