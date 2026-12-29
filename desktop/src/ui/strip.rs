//! The one strip of tabs along the top: Sessions first, open sessions in the
//! middle, Settings always on the right. Also the dialog for the name of a tab.

use egui::{
    Align, Context, CursorIcon, Event, Id, Key, Layout, Modifiers, PointerButton, Pos2, Rect,
    Response, Role, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2, WidgetInfo, vec2,
};
use fastframe_fonts::Weight;
use fastframe_ui::{Badge, Button, Menu, tokens};

use super::icons::Icon;
use super::naming::{Answer, NameForm, Question};
use super::rows::{status_color, status_text};
use super::widgets;
use super::{Action, Page, Scene};
use crate::model::Protocol;
use crate::workspace::{Grid, Position, TabId, TabState};

pub const HEIGHT: f32 = 40.0;
const TAB: f32 = 200.0;
/// What the button behind the last tab takes.
const NEW_TAB: f32 = 36.0;

pub fn show(ui: &mut Ui, scene: &mut Scene) {
    let page = scene.page;
    let theme = tokens(ui.ctx());
    let front = scene.workspace.focused().and_then(|tab| scene.workspace.strip_entry(tab.id));
    // A phone shows the time above it.
    let above = ui.ctx().viewport_rect().with_max_y(ui.max_rect().top());
    ui.painter().rect_filled(above, 0.0, theme.sidebar.background);
    let frame = egui::Frame::new()
        .fill(theme.sidebar.background)
        .inner_margin(egui::Margin::symmetric(8, 0));
    egui::Panel::top("tabs").exact_size(HEIGHT).frame(frame).show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let selected = front.is_none() && page == Page::Sessions;
            if page_button(ui, scene, Icon::Terminal, "Sessions", selected) {
                scene.actions.push(Action::Show(Page::Sessions));
            }
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let selected = front.is_none() && page == Page::Settings;
                if page_button(ui, scene, Icon::Settings, "Settings", selected) {
                    scene.actions.push(Action::Show(Page::Settings));
                }
                if scene.can_lock() && page_button(ui, scene, Icon::Lock, "Lock", false) {
                    scene.actions.push(Action::Lock);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    tabs(ui, scene, front);
                });
            });
        });
    });
}

fn page_button(ui: &mut Ui, scene: &Scene, icon: Icon, name: &str, selected: bool) -> bool {
    let icon = widgets::icon(ui, icon);
    let button = if scene.is_narrow {
        Button::icon_only(icon).accessibility_label(name.to_owned())
    } else {
        Button::ghost(name).icon(icon)
    };
    ui.add(button.small().selected(selected)).clicked()
}

fn tabs(ui: &mut Ui, scene: &mut Scene, front: Option<TabId>) {
    let tabs: Vec<&Grid> = scene.workspace.strip().collect();
    let strip = Rect::from_x_y_ranges(ui.ctx().viewport_rect().x_range(), ui.max_rect().y_range());
    let count = tabs.len().max(1) as f32;
    let space = ui.available_width() - NEW_TAB;
    let width = (space / count - 4.0).clamp(110.0, TAB);
    let mut wanted = Vec::new();
    // Only when it changes, so someone can still scroll away from it.
    let (last, now) = (Id::unique("front-tab"), (front, tabs.len()));
    let moved = ui.data(|data| data.get_temp(last)) != Some(now);
    ui.data_mut(|data| data.insert_temp(last, now));
    ScrollArea::horizontal().max_width(space).auto_shrink([true, false]).show(ui, |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for tab in tabs {
                let selected = front == Some(tab.first().id);
                let (response, action) = show_tab(ui, scene, tab, width, selected);
                if selected && moved {
                    response.scroll_to_me(None);
                }
                wanted.extend(action);
                if !scene.is_phone {
                    drag(ui, scene, tab, &response, strip);
                }
            }
        });
    });
    scene.actions.extend(wanted);
    if widgets::icon_button(ui, Icon::Plus, "New tab", None).clicked() {
        scene.actions.push(Action::ShowPicker);
    }
}

pub struct Drag {
    tab: TabId,
    at: Pos2,
    outside: bool,
    released: bool,
}

fn drag(ui: &Ui, scene: &mut Scene, tab: &Grid, response: &Response, strip: Rect) {
    if response.dragged_by(PointerButton::Primary) {
        // Keep Escape here, even above a remote desktop.
        scene.dialog = true;
        if let Some(at) = response.interact_pointer_pos() {
            scene.drag = Some(Drag {
                tab: tab.first().id,
                at,
                outside: !strip.contains(at),
                released: false,
            });
        }
    }
    scene.dialog |= response.drag_stopped();
    // egui ends a drag on Escape, also when the button goes up in the same pass.
    if !response.drag_stopped()
        || ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        return;
    }
    // The pointer may already have moved again since the button went up.
    let released = ui.input(|input| {
        input.events.iter().find_map(|event| match event {
            Event::PointerButton {
                pos, button: PointerButton::Primary, pressed: false, ..
            } => Some(*pos),
            _ => None,
        })
    });
    if let Some(at) = released.filter(|at| !strip.contains(*at)) {
        scene.drag = Some(Drag { tab: tab.first().id, at, outside: true, released: true });
    }
}

/// Only the panes themselves are targets. Everything else keeps Detach.
pub fn over_pane(ui: &Ui, scene: &mut Scene, id: TabId, area: Rect, tall: bool) {
    let Some(drag) = &scene.drag else { return };
    if scene.is_narrow
        || !drag.outside
        || !area.contains(drag.at)
        || scene.workspace.strip_entry(id) == Some(drag.tab)
    {
        return;
    }
    let drag = scene.drag.take().unwrap();
    let source = scene.workspace.grid(drag.tab).unwrap();
    let target = scene.workspace.grid(id).unwrap();
    let fits = target.has_room_for(source.panes().len());
    let middle = area.center();
    let (position, highlight, label) = if tall {
        if drag.at.y < middle.y {
            (Position::Before, area.with_max_y(middle.y), "Release to add above")
        } else {
            (Position::After, area.with_min_y(middle.y), "Release to add below")
        }
    } else if drag.at.x < middle.x {
        (Position::Before, area.with_max_x(middle.x), "Release to add before")
    } else {
        (Position::After, area.with_min_x(middle.x), "Release to add after")
    };
    if drag.released {
        if fits {
            scene.actions.push(Action::Join(drag.tab, id, position));
        }
        return;
    }
    if fits {
        let color = tokens(ui.ctx()).primary.background;
        ui.painter().rect_filled(highlight, 0.0, color.gamma_multiply(0.24));
        ui.painter().rect_stroke(highlight, 0.0, (2.0, color), egui::StrokeKind::Inside);
    }
    let label = if fits { label } else { "Not enough room in this grid" };
    preview(ui.ctx(), source, drag.at, Some(label));
}

pub fn finish_drag(ctx: &Context, scene: &mut Scene) {
    let Some(drag) = scene.drag.take() else { return };
    if drag.released {
        scene.actions.push(Action::Detach(drag.tab, Some(drag.at)));
    } else if let Some(grid) = scene.workspace.grid(drag.tab) {
        preview(ctx, grid, drag.at, drag.outside.then_some("Release to open a window"));
    }
}

fn preview(ctx: &Context, tab: &Grid, at: Pos2, label: Option<&str>) {
    ctx.set_cursor_icon(CursorIcon::Grabbing);
    egui::Area::new(Id::unique("dragged-tab"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fixed_pos(at + vec2(12.0, 12.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(TAB);
                ui.add(egui::Label::new(tab.title().as_ref()).truncate());
                if let Some(label) = label {
                    ui.label(label);
                }
            });
        });
}

fn show_tab(
    ui: &mut Ui,
    scene: &Scene,
    tab: &Grid,
    width: f32,
    selected: bool,
) -> (Response, Option<Action>) {
    let theme = tokens(ui.ctx());
    let sense = if scene.is_phone { Sense::click() } else { Sense::click_and_drag() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEIGHT - 8.0), sense);
    let unread = tab.panes().iter().any(|pane| pane.unread > 0);
    let state = tab.panes().iter().map(|pane| &pane.state).reduce(worse).unwrap();
    response.widget_info(|| {
        let mut name = format!("{}, {}", tab.title(), status_text(state));
        if unread {
            name += ", new output";
        }
        WidgetInfo::selected(Role::Tab, true, selected, name)
    });

    let fill = match (selected, response.hovered()) {
        (true, _) => theme.background,
        (false, true) => theme.accent,
        (false, false) => egui::Color32::TRANSPARENT,
    };
    ui.painter().rect_filled(rect, theme.shape.radius, fill);
    if selected {
        let line = Stroke::new(2.0, theme.primary.background);
        ui.painter().hline(rect.x_range().shrink(6.0), rect.bottom() - 1.0, line);
    }
    if response.has_focus() {
        fastframe_ui::paint::focus_ring(ui.painter(), rect.shrink(1.0), theme.shape.radius, &theme);
    }
    ui.painter().circle_filled(rect.left_center() + vec2(12.0, 0.0), 3.5, status_color(ui, state));

    let close = Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), Vec2::splat(20.0));
    let mut text = rect;
    text.min.x += 24.0;
    text.max.x = close.left() - if unread { 20.0 } else { 2.0 };
    let color = if selected { theme.foreground } else { theme.muted_foreground };
    let label = if tab.panes().len() > 1 {
        format!("{} ⏐ {}", tab.title(), tab.panes().len())
    } else {
        match tab.first().session.fields.protocol {
            Protocol::Local => tab.title().into_owned(),
            remote => format!("{} · {}", tab.title(), remote.as_str()),
        }
    };
    widgets::line(ui, text, &label, Weight::Medium.font_id(13.0), color);
    if unread {
        let at = close.left_center() - vec2(9.0, 0.0);
        Badge::new().dot().paint_at(ui, response.id.with("unread"), at);
    }

    let closing = ui.interact(close, response.id.with("close"), Sense::CLICK);
    closing
        .widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Close {}", tab.title())));
    if closing.hovered() {
        ui.painter().rect_filled(close, 4.0, theme.secondary.active);
    }
    ui.new_child(UiBuilder::new().max_rect(close.shrink(4.0)))
        .add(Icon::Close.image(theme.muted_foreground, 12.0));

    let pane = tab.front().id;
    let mut action = if closing.clicked() || response.middle_clicked() {
        Some(Action::CloseTab(pane))
    } else if response.double_clicked() {
        Some(Action::AskTabName(pane))
    } else if response.clicked() {
        Some(Action::Focus(pane))
    } else {
        None
    };
    Menu::new().show_context(&response, |menu| {
        if menu.item("Rename…").clicked() {
            action = Some(Action::AskTabName(pane));
        }
        if menu.item("Duplicate").clicked() {
            action = Some(Action::Duplicate(pane));
        }
        if !scene.is_phone && menu.item("Detach").clicked() {
            action = Some(Action::Detach(pane, None));
        }
        if !selected
            && !scene.is_narrow
            && let Some(front) = scene.front().and_then(|front| scene.workspace.grid(front.id))
            && front.has_room_for(tab.panes().len())
            && menu.item("Add to the tab in front").clicked()
        {
            let end = front.panes().last().unwrap().id;
            action = Some(Action::Join(pane, end, Position::After));
        }
        if tab.panes().len() > 1 && menu.item(format!("Close all {}", tab.panes().len())).clicked()
        {
            action = Some(Action::CloseGrid(pane));
        }
        if menu.item("Close").clicked() {
            action = Some(Action::CloseTab(pane));
        }
    });
    (response, action)
}

/// Asks what an open tab is called. The saved session keeps its name.
pub struct TabName {
    tab: TabId,
    form: NameForm,
}

impl TabName {
    pub fn new(tab: &Grid) -> Self {
        Self { tab: tab.first().id, form: NameForm::new(tab.title().into_owned()) }
    }

    /// Returns whether it stays open.
    pub fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        let Some(grid) = scene.workspace.grid(self.tab) else { return false };
        let usual =
            if grid.panes().len() == 1 { grid.first().usual_title() } else { grid.first().title() };
        let title = "Rename this tab until it closes".to_owned();
        let question = Question { title, save: "Rename", label: "Tab name", hint: &usual };
        match self.form.show(ctx, question) {
            Answer::Waiting => return true,
            Answer::Canceled => {}
            Answer::Named(name) => {
                // So it keeps following the saved name when it connects again.
                let name = if name == usual { String::new() } else { name };
                scene.actions.push(Action::RenameTab(self.tab, name));
            }
        }
        false
    }
}

/// The state that most needs attention.
fn worse<'a>(left: &'a TabState, right: &'a TabState) -> &'a TabState {
    let urgency = |state: &TabState| match state {
        TabState::Waiting(_) => 4,
        TabState::Failed(_) => 3,
        TabState::Ended(_) => 2,
        TabState::Connecting => 1,
        TabState::Open => 0,
    };
    if urgency(right) > urgency(left) { right } else { left }
}
