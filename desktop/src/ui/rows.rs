//! Drawing the rows of sessions that the list and the picker share.

use egui::{Color32, Id, Rect, ScrollArea, Ui, UiBuilder, Vec2, pos2, vec2};
use fastframe_fonts::Weight;
use fastframe_ui::{TextRole, tokens};

use super::icons::Icon;
use super::widgets::{self, PROTOCOL_TAG};
use crate::model::SessionFields;
use crate::store::Folder;
use crate::workspace::TabState;

const GAP: f32 = 12.0;
const MENU: f32 = 32.0;
const STATUS: f32 = 110.0;
/// Below this, the target goes under the name.
const NARROW: f32 = 480.0;
/// How far a session starts behind its folder.
const INDENT: f32 = 22.0;

/// Where each part of a row goes.
pub struct Columns {
    pub star: Rect,
    name: Rect,
    protocol: Rect,
    target: Rect,
    status: Option<Rect>,
    pub menu: Rect,
}

impl Columns {
    /// The status is the first to give way, so the target can use its place. Only the
    /// start of the row moves with `indent`. A row on a phone has two lines instead.
    fn new(row: Rect, indent: f32, with_status: bool) -> Self {
        let part = |left: f32, right: f32| {
            Rect::from_min_max(pos2(left, row.top()), pos2(right.max(left), row.bottom()))
        };
        let start = row.left() + 34.0;
        let star = part(start - 28.0 + indent, start + indent);
        let menu = part(row.right() - MENU - 4.0, row.right() - 4.0);
        let end = menu.left() - GAP;
        if row.width() < NARROW {
            let (upper, lower) = two_lines(row);
            let across = |half: Rect, left: f32, right: f32| {
                Rect::from_x_y_ranges(left..=right.max(left), half.y_range())
            };
            let left = star.right() + 4.0;
            let protocol = end - PROTOCOL_TAG;
            let status = with_status.then(|| across(lower, end - STATUS, end));
            let target_end = status.map_or(end, |status| status.left() - GAP);
            let name = across(upper, left, protocol - GAP);
            let protocol = across(upper, protocol, end);
            let target = across(lower, left, target_end);
            return Self { star, name, protocol, target, status, menu };
        }
        let status = part(end - STATUS, end);
        // The same with and without a status, so rows line up.
        let reserved = if row.width() >= 520.0 { STATUS + GAP } else { 0.0 };
        let flexible = end - reserved - start - PROTOCOL_TAG - 2.0 * GAP - 4.0;
        let name = part(star.right() + 4.0, start + 4.0 + flexible * 0.45);
        let protocol = part(name.right() + GAP, name.right() + GAP + PROTOCOL_TAG);
        let with_status = with_status && reserved > 0.0;
        let target_end = if with_status { status.left() - GAP } else { end };
        let target = part(protocol.right() + GAP, target_end);
        Self { star, name, protocol, target, status: with_status.then_some(status), menu }
    }
}

/// The two lines of a row that has little room.
pub fn two_lines(row: Rect) -> (Rect, Rect) {
    row.shrink2(vec2(0.0, 3.0)).split_top_bottom_at_fraction(0.5)
}

/// What a screen reader says about a session.
pub fn session_text(fields: &SessionFields, status: &str) -> String {
    let target = fields.target();
    let parts = [fields.name.as_str(), fields.protocol.as_str(), &target, status];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

/// The same about a folder.
pub fn folder_text(folder: &Folder, sessions: usize) -> String {
    let state = if folder.is_open { "open" } else { "closed" };
    format!("{}, folder, {}, {state}", folder.name, widgets::count(sessions, "session"))
}

/// Paints a session and, if the target leaves room for it, its status. One that is below
/// its folder is indented, and does not name it again.
pub fn paint_session(
    ui: &Ui,
    row: Rect,
    fields: &SessionFields,
    below_folder: bool,
    status: Option<(&str, Color32)>,
) -> Columns {
    let theme = tokens(ui.ctx());
    let target = fields.target();
    let mono = egui::FontId::monospace(12.5);
    let width =
        ui.painter().layout_no_wrap(target.clone(), mono.clone(), theme.foreground).size().x;
    let indent = if below_folder { INDENT } else { 0.0 };
    let mut columns = Columns::new(row, indent, status.is_some());
    if width > columns.target.width() {
        columns = Columns::new(row, indent, false);
    }

    let mut name = columns.name;
    let used =
        widgets::line(ui, name, &fields.name, Weight::Medium.font_id(14.0), theme.foreground);
    name.min.x = used.right() + 10.0;
    let has_room = !below_folder && name.width() > 40.0;
    if let Some(folder) = fields.folder.as_ref().filter(|_| has_room) {
        let small = TextRole::Caption.font_id(ui.ctx());
        widgets::line(ui, name, folder, small, theme.muted_foreground);
    }
    widgets::protocol_tag(ui, columns.protocol.left_center(), fields.protocol);
    widgets::line(ui, columns.target, &target, mono, theme.muted_foreground);
    if let (Some(area), Some((text, color))) = (columns.status, status) {
        widgets::line(ui, area, text, TextRole::Callout.font_id(ui.ctx()), color);
    }
    columns
}

/// Paints a folder and how many sessions are in it. Returns where its menu goes.
pub fn paint_folder(ui: &mut Ui, row: Rect, folder: &Folder, sessions: usize) -> Rect {
    let theme = tokens(ui.ctx());
    let columns = Columns::new(row, 0.0, false);
    let arrow = if folder.is_open { Icon::ChevronDown } else { Icon::ChevronRight };
    let mut name =
        Rect::from_x_y_ranges(columns.name.left()..=columns.menu.left() - GAP, row.y_range());
    let icons =
        [(arrow, columns.star.center()), (Icon::Folder, name.left_center() + vec2(8.0, 0.0))];
    for (icon, center) in icons {
        let area = Rect::from_center_size(center, Vec2::splat(16.0));
        ui.new_child(UiBuilder::new().max_rect(area)).add(widgets::icon(ui, icon));
    }
    name.min.x += 26.0;
    let font = Weight::Medium.font_id(14.0);
    let used = widgets::line(ui, name, &folder.name, font, theme.foreground);
    name.min.x = used.right() + 10.0;
    let small = TextRole::Caption.font_id(ui.ctx());
    widgets::line(ui, name, &sessions.to_string(), small, theme.muted_foreground);
    columns.menu
}

pub fn status_text(state: &TabState) -> &'static str {
    match state {
        TabState::Connecting => "Connecting…",
        TabState::Waiting(_) => "Needs an answer",
        TabState::Open => "Open",
        TabState::Failed(_) => "Failed",
        TabState::Ended(_) => "Ended",
    }
}

pub fn status_color(ui: &Ui, state: &TabState) -> Color32 {
    let theme = tokens(ui.ctx());
    match state {
        TabState::Open => theme.success.background,
        TabState::Connecting | TabState::Waiting(_) => theme.warning.background,
        TabState::Failed(_) => theme.danger.background,
        TabState::Ended(_) => theme.muted_foreground,
    }
}

/// A scrolling list of equal rows that draws only the visible ones.
pub struct Rows {
    pub id: Id,
    pub height: f32,
    pub count: usize,
    /// How much of the list shows at once.
    pub view: f32,
    /// A row to bring into view. The list scrolls no further than it has to.
    pub reveal: Option<usize>,
}

impl Rows {
    /// How far down the list with this ID was in the last pass.
    pub fn offset(ui: &Ui, id: Id) -> f32 {
        ui.data(|data| data.get_temp(id)).unwrap_or(0.0)
    }

    pub fn show(self, ui: &mut Ui, mut scroll: ScrollArea, mut add: impl FnMut(&mut Ui, usize)) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let offset = Self::offset(ui, self.id);
        if let Some(row) = self.reveal {
            let (top, bottom) = (row as f32 * self.height, (row + 1) as f32 * self.height);
            if top < offset {
                scroll = scroll.vertical_scroll_offset(top);
            } else if bottom > offset + self.view {
                scroll = scroll.vertical_scroll_offset(bottom - self.view);
            }
        }
        let output = scroll.id_salt(self.id).show_rows(ui, self.height, self.count, |ui, rows| {
            rows.for_each(|row| add(ui, row));
        });
        ui.data_mut(|data| data.insert_temp(self.id, output.state.clamped_offset().y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_rows_drop_the_status_before_they_squeeze_the_target() {
        let row = |width, status| {
            Columns::new(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 44.0)), 0.0, status)
        };
        assert!(row(984.0, true).status.is_some());
        let narrow = row(500.0, true);
        assert!(narrow.status.is_none());
        assert!(narrow.target.width() >= 150.0 && narrow.name.width() >= 120.0);
        for width in [500.0, 700.0, 1400.0] {
            let (with, without) = (row(width, true), row(width, false));
            let end = with.status.unwrap_or(with.target).right();
            assert!(end <= with.menu.left(), "nothing overlaps at {width}");
            assert_eq!(with.protocol, without.protocol, "rows line up at {width}");
            assert!(without.target.width() >= with.target.width());
        }
    }
}
