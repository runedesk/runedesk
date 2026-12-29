//! The entries of one folder.

use egui::scroll_area::{DragScroll, ScrollSource};
use egui::{
    EventFilter, FontId, Id, Key, Modifiers, Popup, Rect, Response, Role, ScrollArea, Sense, Ui,
    UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use fastframe_fonts::Weight;
use fastframe_ui::{Button, Empty, Menu, MenuItem, tokens};
use jiff::tz::TimeZone;

use super::{Room, with_key};
use crate::files::{Entry, FileName, Kind, Listing, permissions, size};
use crate::model::Millis;
use crate::ui::icons::Icon;
use crate::ui::keys::{self, Command};
use crate::ui::rows::Rows;
use crate::ui::{phone, widgets};
use crate::workspace::TabId;

pub const ROW: f32 = 32.0;
/// Narrower than this, a row only has a name and a size.
const WIDE: f32 = 600.0;

/// Something to do with the selected entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Goes into a folder, or shows a text file to change it.
    Open,
    Download,
    CopyPath,
    Rename,
    Delete,
}

/// What the list remembers about a folder.
#[derive(Default)]
pub struct List {
    selected: Option<FileName>,
    /// What to select once the folder is listed again, because it is new there.
    expected: Option<FileName>,
    /// Where the selected row was, so a neighbor can replace it.
    position: usize,
    pub show_hidden: bool,
    /// The selected row should open its menu once it is drawn.
    menu_wanted: bool,
    /// The menu of a row is no longer about what is selected.
    menu_is_old: bool,
    pub wants_keyboard: bool,
    /// Whether the list was meant to have the keyboard in the last pass.
    ready: bool,
    scroll_to_selected: bool,
}

fn id(tab: TabId) -> Id {
    Id::unique("files").with(tab)
}

fn menu_id(tab: TabId) -> Id {
    id(tab).with("menu")
}

impl List {
    fn shown<'a>(&self, listing: &'a Listing) -> Vec<&'a Entry> {
        let is_shown = |entry: &&Entry| self.show_hidden || !entry.name.is_hidden();
        listing.entries().iter().filter(is_shown).collect()
    }

    fn select(&mut self, name: Option<FileName>) {
        self.menu_is_old |= self.selected != name;
        self.selected = name;
        self.scroll_to_selected = true;
    }

    /// The list is out of sight.
    pub fn leave(&mut self) {
        (self.ready, self.wants_keyboard) = (false, false);
    }

    /// Selects something that the next listing of this folder has.
    pub fn expect(&mut self, name: FileName) {
        self.expected = Some(name);
    }

    pub fn selected<'a>(&self, listing: &'a Listing) -> Option<&'a Entry> {
        let name = self.selected.as_ref()?;
        self.shown(listing).into_iter().find(|entry| entry.name == *name)
    }

    /// Another listing takes the place of the last one.
    pub fn arrive(&mut self, before: Option<&Listing>, now: &Listing) {
        let expected = self.expected.take();
        if before.is_some_and(|before| before.folder == now.folder) {
            if expected.is_some() {
                self.select(expected);
            }
            return;
        }
        self.position = 0;
        // Whatever it is about, it was in the other folder.
        self.menu_is_old = true;
        // The folder someone came out of, if this is the one it is in.
        let left = before.map(|before| &before.folder);
        let left = left.filter(|left| left.parent().as_ref() == Some(&now.folder));
        self.select(left.and_then(|left| left.name()));
    }

    /// Keeps something selected whenever there is anything.
    fn keep_selection_valid(&mut self, shown: &[&Entry]) {
        let is_selected = |entry: &&Entry| Some(&entry.name) == self.selected.as_ref();
        if let Some(position) = shown.iter().position(is_selected) {
            self.position = position;
        } else {
            self.position = self.position.min(shown.len().saturating_sub(1));
            self.select(shown.get(self.position).map(|entry| entry.name.clone()));
        }
    }

    /// Follows a key that moves the selection or opens its menu.
    pub fn follow(&mut self, listing: &Listing, command: Command, page: usize) {
        let shown = self.shown(listing);
        if command == Command::Menu {
            (self.menu_wanted, self.scroll_to_selected) = (!shown.is_empty(), true);
            return;
        }
        let place = keys::moved(command, self.position, shown.len(), page.max(1));
        self.position = place;
        self.select(shown.get(place).map(|entry| entry.name.clone()));
    }

    pub fn has_keyboard(&self, ui: &Ui, tab: TabId) -> bool {
        ui.memory(|memory| memory.has_focus(id(tab)))
    }

    /// Takes Escape, if it is meant for the list.
    pub fn is_escaped(&self, ui: &Ui, tab: TabId) -> bool {
        self.has_keyboard(ui, tab)
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    }

    /// The place of the list, which has the keyboard for all of its rows.
    pub fn area(&mut self, ui: &Ui, tab: TabId, room: Room, keyboard: bool) -> Response {
        let list = ui.interact(ui.available_rect_before_wrap(), id(tab), Sense::click());
        list.widget_info(|| WidgetInfo::labeled(Role::ListBox, true, "Files"));
        self.wants_keyboard |= list.clicked() || list.secondary_clicked();
        self.settle_keyboard(ui, &list, room, keyboard);
        list
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        listing: &Listing,
        tab: TabId,
        list: &Response,
        zone: &TimeZone,
    ) -> Option<Choice> {
        let shown = self.shown(listing);
        self.keep_selection_valid(&shown);
        if std::mem::take(&mut self.menu_is_old) {
            Popup::close_id(ui.ctx(), menu_id(tab));
        }
        if shown.is_empty() {
            self.nothing(ui, listing);
            return None;
        }
        if ui.available_width() >= WIDE {
            headings(ui);
        }
        let area = ui.available_rect_before_wrap();
        let source = ScrollSource { drag: DragScroll::OnTouch, ..Default::default() };
        let scroll = ScrollArea::vertical().auto_shrink(false).scroll_source(source);
        let reveal = std::mem::take(&mut self.scroll_to_selected).then_some(self.position);
        let rows =
            Rows { id: list.id, height: ROW, count: shown.len(), view: area.height(), reveal };
        let mut choice = None;
        rows.show(ui, scroll, |ui, index| {
            if self.row(ui, shown[index], tab, list, zone) {
                choice = Some(Choice::Open);
            }
        });
        // A click beside the rows is not about any of them.
        let selected = self.selected(listing).filter(|_| !list.secondary_clicked())?;
        let chosen = menu(list, tab, selected.kind);
        if chosen.is_some() {
            // A click in the menu takes it away. A question that opens now would
            // otherwise start on its dangerous button.
            list.request_focus();
        }
        choice.or(chosen)
    }

    fn settle_keyboard(&mut self, ui: &Ui, list: &Response, room: Room, keyboard: bool) {
        let arrived = !std::mem::replace(&mut self.ready, keyboard) && keyboard;
        let is_free = keyboard && ui.memory(|memory| memory.focused().is_none());
        // Beside a terminal, the terminal is what has it by itself.
        let by_itself = match room {
            Room::Pane => arrived || is_free,
            Room::Drawer { owns_keyboard } => owns_keyboard && is_free,
        };
        if keyboard && std::mem::take(&mut self.wants_keyboard) || by_itself {
            list.request_focus();
        }
        if list.has_focus() {
            let keys = EventFilter {
                vertical_arrows: true,
                horizontal_arrows: true,
                escape: room != Room::Pane,
                ..EventFilter::default()
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(list.id, keys));
        }
    }

    /// Returns whether someone opens the entry.
    fn row(
        &mut self,
        ui: &mut Ui,
        entry: &Entry,
        tab: TabId,
        list: &Response,
        zone: &TimeZone,
    ) -> bool {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        // Rows are not tab stops: the list is one, and the arrows move inside it.
        let row = ui.interact(rect, list.id.with(&entry.name), Sense::CLICK);
        let selected = self.selected.as_ref() == Some(&entry.name);
        let name = entry.name.to_string();
        let kind = match entry.kind {
            Kind::Folder => "folder",
            Kind::File => "file",
            Kind::Link => "link",
            Kind::Other => "special file",
        };
        let size = entry.size.filter(|_| entry.kind == Kind::File).map(size);
        let changed = entry.modified.and_then(|at| time(at, zone));
        let about = [Some(name.clone()), Some(kind.to_owned()), size.clone(), changed.clone()];
        let about: Vec<_> = about.into_iter().flatten().collect();
        widgets::describe_row(&row, Some(list.id), selected, &about.join(", "));
        widgets::row_background(ui, rect.shrink(1.0), selected, row.hovered(), list.has_focus());

        if row.clicked() || row.secondary_clicked() {
            self.selected = Some(entry.name.clone());
            list.request_focus();
        }
        if row.secondary_clicked() {
            let at = ui.input(|input| input.pointer.interact_pos()).unwrap_or(rect.center());
            Menu::open_at(ui.ctx(), menu_id(tab), at);
        } else if selected && std::mem::take(&mut self.menu_wanted) {
            let at = rect.left_bottom() + vec2(30.0, 0.0);
            Menu::open_from_keyboard_at(ui.ctx(), menu_id(tab), at);
        }

        let theme = tokens(ui.ctx());
        let columns = Columns::new(rect);
        let (icon, color) = match entry.kind {
            Kind::Folder => (Icon::Folder, theme.primary.background),
            Kind::File | Kind::Other => (Icon::File, theme.muted_foreground),
            Kind::Link => (Icon::Link, theme.muted_foreground),
        };
        ui.new_child(UiBuilder::new().max_rect(columns.icon)).add(icon.image(color, 16.0));
        widgets::line(ui, columns.name, &name, Weight::Medium.font_id(13.0), theme.foreground);
        let small = FontId::proportional(12.0);
        if let (Some(area), Some(size)) = (columns.size, size) {
            widgets::line(ui, area, &size, small.clone(), theme.muted_foreground);
        }
        if let (Some(area), Some(changed)) = (columns.changed, changed) {
            widgets::line(ui, area, &changed, small, theme.muted_foreground);
        }
        if let (Some(area), Some(mode)) = (columns.mode, entry.mode) {
            let mono = FontId::monospace(12.0);
            widgets::line(ui, area, &permissions(mode), mono, theme.muted_foreground);
        }
        if self.more(ui, columns.menu, &row, &name) {
            self.selected = Some(entry.name.clone());
            list.request_focus();
            Menu::open_at(ui.ctx(), menu_id(tab), columns.menu.left_bottom());
        }
        row.double_clicked() || phone::is_phone(ui.ctx()) && row.clicked()
    }

    /// The button for the menu of a row. It is not a tab stop.
    fn more(&self, ui: &mut Ui, area: Rect, row: &Response, name: &str) -> bool {
        let button = ui.interact(area, row.id.with("more"), Sense::CLICK);
        button.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("More actions for {name}"))
        });
        let theme = tokens(ui.ctx());
        if button.hovered() {
            ui.painter().rect_filled(area, theme.shape.radius, theme.secondary.active);
        }
        let image = Rect::from_center_size(area.center(), Vec2::splat(16.0));
        ui.new_child(UiBuilder::new().max_rect(image))
            .add(Icon::More.image(theme.muted_foreground, 16.0));
        button.clicked()
    }

    fn nothing(&mut self, ui: &mut Ui, listing: &Listing) {
        let hidden = listing.entries().len();
        let title = match hidden {
            0 => "This folder is empty".to_owned(),
            _ => format!("Only {} here", widgets::count(hidden, "hidden file")),
        };
        Empty::new().icon(widgets::icon(ui, Icon::Folder)).title(title).show(ui, |ui| {
            if hidden > 0 && ui.add(Button::new("Show hidden files")).clicked() {
                self.show_hidden = true;
            }
        });
    }

    /// How much is in the folder. Where the rows have no room for it, also more
    /// about the selected one.
    pub fn summary(&self, listing: &Listing, zone: &TimeZone, width: f32) -> String {
        let shown = self.shown(listing).len();
        let hidden = listing.entries().len() - shown;
        let mut parts = vec![widgets::count(shown, "item")];
        if hidden > 0 {
            parts.push(format!("{hidden} hidden"));
        }
        if listing.left_out > 0 {
            parts.push(format!("{} left out", listing.left_out));
        }
        if listing.is_cut {
            parts.push("more than can be shown".to_owned());
        }
        if let Some(entry) = self.selected(listing).filter(|_| width < WIDE) {
            let changed = entry.modified.and_then(|at| time(at, zone));
            parts.extend(entry.mode.map(permissions).into_iter().chain(changed));
        }
        parts.join(" · ")
    }
}

fn menu(list: &Response, tab: TabId, kind: Kind) -> Option<Choice> {
    let mut choice = None;
    Menu::new().id(menu_id(tab)).show_context(list, |menu| {
        let mut items = vec![(MenuItem::new("Open"), Some(Command::Open), Choice::Open)];
        if kind != Kind::Folder {
            items.push((MenuItem::new("Download…"), None, Choice::Download));
        }
        items.push((MenuItem::new("Copy path"), None, Choice::CopyPath));
        items.push((MenuItem::new("Rename…"), Some(Command::Rename), Choice::Rename));
        let delete = MenuItem::new("Delete…").destructive();
        items.push((delete, Some(Command::Delete), Choice::Delete));
        for (item, command, chosen) in items {
            let item = match command {
                Some(command) => with_key(item, command),
                None => item,
            };
            if menu.add(item).clicked() {
                choice = Some(chosen);
            }
        }
    });
    choice
}

/// Where each part of a row goes.
struct Columns {
    icon: Rect,
    name: Rect,
    size: Option<Rect>,
    changed: Option<Rect>,
    mode: Option<Rect>,
    menu: Rect,
}

impl Columns {
    fn new(row: Rect) -> Self {
        const GAP: f32 = 12.0;
        let part = |left: f32, right: f32| {
            Rect::from_min_max(pos2(left, row.top()), pos2(right.max(left), row.bottom()))
        };
        let icon = row.left_center() + vec2(16.0, 0.0);
        let mut end = row.right() - 4.0;
        let mut take = |width: f32| {
            let taken = part(end - width, end);
            end -= width + GAP;
            taken
        };
        let menu = take(24.0);
        let is_wide = row.width() >= WIDE;
        let mode = is_wide.then(|| take(76.0));
        let changed = is_wide.then(|| take(108.0));
        let size = (row.width() >= 200.0).then(|| take(58.0));
        Self {
            icon: Rect::from_center_size(icon, Vec2::splat(16.0)),
            name: part(icon.x + 16.0, end),
            size,
            changed,
            mode,
            menu: Rect::from_center_size(menu.center(), Vec2::splat(24.0)),
        }
    }
}

fn headings(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let columns = Columns::new(rect);
    let theme = tokens(ui.ctx());
    for (area, text) in [
        (Some(columns.name), "Name"),
        (columns.size, "Size"),
        (columns.changed, "Changed"),
        (columns.mode, "Permissions"),
    ] {
        if let Some(area) = area {
            let font = Weight::Medium.font_id(11.5);
            widgets::line(ui, area, text, font, theme.muted_foreground);
        }
    }
    ui.painter().hline(rect.x_range(), rect.bottom(), (1.0, theme.border));
}

/// Like 2026-03-02 04:05, where this computer is.
fn time(at: Millis, zone: &TimeZone) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(at).ok()?.to_zoned_datetime(zone.clone());
    Some(at.strftime("%Y-%m-%d %H:%M").to_string())
}
