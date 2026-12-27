//! Small pieces several screens share.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, Context, Event, FontId, Id, Image, Key, Label, Layout, Modifiers, Pos2,
    Rect, Response, RichText, Role, Ui, WidgetInfo, vec2,
};
use fastframe_ui::{Button, Picker, TextRole, Toggle, Tokens, Tooltip, tokens};

use super::icons::Icon;
use super::keys::{self, Command};
use super::phone;
use crate::model::{Millis, Protocol};
use crate::platform::viewer;
use crate::ui::theme;

/// One line of text in `area`, shortened with an ellipsis when it does not
/// fit. Returns the space it took.
pub fn line(ui: &Ui, area: Rect, text: &str, font: FontId, color: Color32) -> Rect {
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        TextFormat { font_id: font, color, ..TextFormat::default() },
    );
    job.wrap = TextWrapping::truncate_at_width(area.width().max(0.0));
    let galley = ui.painter().layout_job(job);
    let at = Align2::LEFT_CENTER.align_size_within_rect(galley.size(), area);
    ui.painter().with_clip_rect(area.intersect(ui.clip_rect())).galley(at.min, galley, color);
    at
}

/// The protocol's name on a tinted pill, its left edge at `at`.
pub fn protocol_tag(ui: &Ui, at: Pos2, protocol: Protocol) {
    let color = theme::protocol_color(protocol, ui.visuals().dark_mode);
    let rect = Rect::from_center_size(at + vec2(PROTOCOL_TAG / 2.0, 0.0), vec2(PROTOCOL_TAG, 20.0));
    ui.painter().rect_filled(rect, 5.0, color.gamma_multiply(0.14));
    let font = fastframe_fonts::Weight::Medium.font_id(11.5);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, protocol.as_str(), font, color);
}

pub const PROTOCOL_TAG: f32 = 44.0;

/// What a button says that opens a session.
pub fn open_label(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Local => "Open",
        _ => "Connect",
    }
}

/// An icon in the colour of secondary text.
pub fn icon(ui: &Ui, icon: Icon) -> Image<'static> {
    icon.image(tokens(ui.ctx()).muted_foreground, 16.0)
}

/// A quiet button that shows only an icon. Its name is its tooltip too.
pub fn icon_button(ui: &mut Ui, symbol: Icon, name: &str, command: Option<Command>) -> Response {
    let button = Button::icon_only(icon(ui, symbol)).small().accessibility_label(name.to_owned());
    let response = ui.add(button);
    let mut tooltip = Tooltip::new(name);
    if let Some(shortcut) = command.and_then(keys::shortcut) {
        tooltip = tooltip.shortcut(ui.ctx().format_shortcut(&shortcut));
    }
    tooltip.show(response)
}

/// Names a control for screen readers when what it shows does not say enough. A
/// button that has a text is only ever called by that otherwise.
pub fn named(button: Response, name: &str) -> Response {
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    button
}

/// What a pane says while it has nothing else to show.
pub fn message(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let height = ui.available_height();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space((height * 0.24).min(150.0));
        column(ui, 480.0, add);
        ui.add_space(20.0);
        phone::follow_field(ui);
    });
}

/// Shows the key for a button when the pointer rests on it.
pub fn with_key(button: Response, command: Command) -> Response {
    let Some(shortcut) = keys::shortcut(command) else { return button };
    let key = button.ctx.format_shortcut(&shortcut);
    Tooltip::new(key).show(button)
}

/// Call this before a question that nobody may agree to by accident. An alert takes Enter
/// for a yes while nothing has the keyboard, for example right after Escape.
pub fn ignore_stray_enter(ctx: &Context) {
    if ctx.memory(|memory| memory.focused().is_none()) {
        ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
    }
}

/// What the button says that opens a desktop in another program.
pub fn open_viewer() -> String {
    format!("Open in {}", viewer::NAME)
}

/// Secondary text that wraps.
pub fn note(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = tokens(ui.ctx()).muted_foreground;
    ui.label(RichText::new(text).color(color).font(TextRole::Callout.font_id(ui.ctx())))
}

pub fn error(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = tokens(ui.ctx()).danger.background;
    ui.label(RichText::new(text).color(color).font(TextRole::Callout.font_id(ui.ctx())))
}

pub fn heading(ui: &mut Ui, text: &str) -> Response {
    ui.label(RichText::new(text).font(TextRole::Title2.font_id(ui.ctx())))
}

/// The top of a side drawer. A long title gives way to the button. Returns
/// whether the drawer should close.
pub fn drawer_header(ui: &mut Ui, title: &str) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        let close = icon_button(ui, Icon::Close, "Close details", None).clicked();
        ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
            let font = TextRole::Title2.font_id(ui.ctx());
            ui.add(Label::new(RichText::new(title).font(font)).truncate());
        });
        close
    })
    .inner
}

pub fn subheading(ui: &mut Ui, text: &str) -> Response {
    ui.label(RichText::new(text).font(TextRole::Headline.font_id(ui.ctx())))
}

/// One line of a list: a name, something about it, and a button for it.
/// Returns where the middle part is, and whether someone used the button.
pub fn entry(
    ui: &mut Ui,
    name: RichText,
    about: String,
    action: &str,
    enabled: bool,
) -> (Response, bool) {
    // A phone has no room for both beside each other.
    let is_narrow = phone::is_narrow(ui.ctx());
    let height = if is_narrow { 40.0 } else { 24.0 };
    // From the right, so a long name gives way to the button.
    let row = Layout::right_to_left(Align::Center);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), height), row, |ui| {
        let button = ui.add(Button::ghost(action).small().disabled(!enabled));
        set_name(&button, &format!("{action} {}", name.text()));
        let about = if is_narrow {
            let lines = ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add(Label::new(name).truncate());
                note(ui, about)
            });
            lines.inner
        } else {
            let about = note(ui, about);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(name).truncate());
            });
            about
        };
        (about, button.clicked())
    })
    .inner
}

/// A labelled control with an optional problem under it.
pub fn field<R>(
    ui: &mut Ui,
    label: &str,
    problem: Option<&str>,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        let medium = fastframe_fonts::Weight::Medium.font_id(13.0);
        ui.label(RichText::new(label).font(medium));
        let result = add(ui);
        if let Some(problem) = problem {
            error(ui, problem);
        }
        result
    })
    .inner
}

/// A labelled list to choose one value from.
pub fn select<T: Clone + PartialEq, L: Into<egui::WidgetText>>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: impl IntoIterator<Item = (T, L)>,
) {
    field(ui, label, None, |ui| {
        ui.add(Picker::new(label, value).label(label.to_owned()).items(options).width(260.0));
    });
}

/// A switch with a line under it that says more. Screen readers say it too.
pub fn explained(ui: &mut Ui, toggle: Toggle, about: &str) -> Response {
    let response = ui.add(toggle.description(about));
    response.ctx.accesskit_node_builder(response.id, |node| node.set_description(about));
    response
}

/// A few exclusive options side by side.
pub fn choices<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    options: &[T],
    label: impl Fn(T) -> &'static str,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for option in options {
            let selected = option == current;
            if ui.add(Button::new(label(*option)).small().selected(selected)).clicked() {
                *current = *option;
            }
        }
    });
}

/// Keeps a key that is still held down from pressing a button or answering a
/// question. It was meant for whatever was here before.
pub fn ignore_held_keys(ui: &Ui) {
    let is_held = |event: &Event| {
        matches!(event, Event::Key { key: Key::Enter | Key::Space, repeat: true, .. })
    };
    ui.input_mut(|input| input.events.retain(|event| !is_held(event)));
}

/// Whether the dialog around this is on top. In the pass in which it gets there, it takes
/// the keyboard for itself. So a field asks for the keyboard until then, not only once.
pub fn is_on_top(ui: &Ui) -> bool {
    ui.memory(|memory| memory.top_modal_layer()) == Some(ui.layer_id())
}

/// A centred column for forms and settings, no wider than `width`.
pub fn column<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let mut area = ui.available_rect_before_wrap();
    let width = width.min(area.width() - 40.0);
    area = Rect::from_x_y_ranges(
        egui::Rangef::point(area.center().x).expand(width / 2.0),
        area.y_range(),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.set_width(width);
        add(ui)
    })
    .inner
}

/// How wide the search field in this row can be, given the buttons after it.
/// Call [`remember_buttons`] once those are drawn.
pub fn width_before_buttons(ui: &Ui) -> f32 {
    let buttons: f32 =
        ui.data(|data| data.get_temp(ui.scope_id().with("buttons"))).unwrap_or(300.0);
    (ui.available_width() - buttons - ui.spacing().item_spacing.x).max(80.0)
}

pub fn remember_buttons(ui: &Ui, width: f32) {
    let id = ui.scope_id().with("buttons");
    if ui.data(|data| data.get_temp(id)) != Some(width) {
        ui.data_mut(|data| data.insert_temp(id, width));
        ui.ctx().request_discard("the buttons beside a search field changed size");
    }
}

/// Tells screen readers about a row of a list. When the keyboard is in the
/// list itself, `list` makes them announce the selected row.
pub fn describe_row(row: &Response, list: Option<Id>, selected: bool, name: &str) {
    row.widget_info(|| WidgetInfo::labeled(Role::ListBoxOption, true, name));
    row.ctx.accesskit_node_builder(row.id, |node| node.set_selected(selected));
    if let Some(list) = list.filter(|_| selected) {
        let selected = row.id.accesskit_id();
        row.ctx.accesskit_node_builder(list, |node| node.set_active_descendant(selected));
    }
}

/// Names a control for screen readers when what it shows does not say enough.
pub fn set_name(control: &Response, name: &str) {
    control.ctx.accesskit_node_builder(control.id, |node| node.set_label(name));
}

/// The list's selection highlight, with a ring while the keyboard is in it.
pub fn row_background(ui: &Ui, rect: Rect, selected: bool, hovered: bool, focused: bool) {
    let theme: &Tokens = &tokens(ui.ctx());
    let fill = match (selected, hovered) {
        (true, _) => theme.primary.background.gamma_multiply(theme::SELECTED_ROW),
        (false, true) => theme.accent,
        (false, false) => return,
    };
    ui.painter().rect_filled(rect, theme.shape.radius, fill);
    if selected && focused {
        fastframe_ui::paint::focus_ring(ui.painter(), rect.shrink(1.0), theme.shape.radius, theme);
    }
}

/// A number with its noun.
pub fn count(number: usize, name: &str) -> String {
    format!("{number} {name}{}", if number == 1 { "" } else { "s" })
}

/// How long ago something happened, in words short enough for a column.
pub fn ago(then: Millis, now: Millis) -> String {
    const MINUTE: Millis = 60_000;
    const HOUR: Millis = 60 * MINUTE;
    const DAY: Millis = 24 * HOUR;
    match (now - then).max(0) {
        passed if passed < MINUTE => "Just now".to_owned(),
        passed if passed < HOUR => format!("{} min ago", passed / MINUTE),
        passed if passed < DAY => format!("{} ago", count((passed / HOUR) as usize, "hour")),
        passed if passed < 2 * DAY => "Yesterday".to_owned(),
        passed if passed < 60 * DAY => format!("{} days ago", passed / DAY),
        passed if passed < 730 * DAY => format!("{} months ago", passed / (30 * DAY)),
        passed => format!("{} years ago", passed / (365 * DAY)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_reads_naturally() {
        const HOUR: Millis = 3_600_000;
        let at = |hours: Millis| ago(0, hours * HOUR);
        assert_eq!(ago(10, 5), "Just now", "a clock set back is not an error");
        assert_eq!(ago(0, 5 * 60_000), "5 min ago");
        assert_eq!((at(1), at(3)), ("1 hour ago".into(), "3 hours ago".into()));
        assert_eq!((at(30), at(24 * 12)), ("Yesterday".into(), "12 days ago".into()));
        assert_eq!((at(24 * 90), at(24 * 800)), ("3 months ago".into(), "2 years ago".into()));
    }
}
