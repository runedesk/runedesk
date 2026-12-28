//! Open sessions: the terminal, the buttons above it, and what takes its place
//! while there is nothing to show yet.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use egui::{Align, Context, Id, Key, Layout, Modifiers, Rect, RichText, ScrollArea, Ui, UiBuilder};
use fastframe_ui::{
    AlertDialog, AlertDialogAction, Button, Input, Menu, MenuItem, Notification, NotificationId,
    NotificationPlacement, Notifications, Tooltip, tokens,
};

use super::desktop;
use super::drawer::{self, Tool};
use super::files::{Browser, Room};
use super::forwards::Forwards;
use super::icons::Icon;
use super::keys::{self, Command, Place};
use super::phone::{self, KeyRow};
use super::prompt::Prompt;
use super::rows::{status_color, status_text};
use super::statistics::{self, Statistics};
use super::terminal::{self, Keyboard, Target, View};
use super::widgets::{self, count};
use super::{Action, Scene};
use crate::files::{Answer, Ticket};
use crate::model::Protocol;
use crate::runtime;
use crate::screen;
use crate::terminal::input;
use crate::workspace::{ConnectionId, Tab, TabId, TabState, Window, Workspace, Zoom};

/// How much of a paste its confirmation shows.
const PREVIEW_LINES: usize = 6;
/// From where on there is room for more than icons above a terminal.
const WIDE: f32 = 300.0;
/// Below this, not even all icons fit beside the state of the session.
const NARROW: f32 = 220.0;

/// The open sessions, as far as the window has to remember anything about them.
#[derive(Default)]
pub struct Panes {
    panes: HashMap<TabId, Pane>,
    /// What the tabs show beside their terminal, if anything.
    drawers: HashMap<TabId, Tool>,
    /// What someone looked at last, for the key that shows the drawer again.
    last_tool: Tool,
    /// Whether there are charts above the statistics, in every tab that has some.
    has_charts: bool,
}

#[derive(Default)]
struct Pane {
    messages: VecDeque<Message>,
    view: View,
    desktop: desktop::View,
    find: Option<Find>,
    paste: Option<Paste>,
    prompt: Prompt,
    files: Browser,
    forwards: Forwards,
    statistics: Statistics,
    /// Whether the keyboard belongs to the drawer and not to the terminal. A
    /// menu, a dialog or a click on a button only takes it for a while.
    drawer_owns_keyboard: bool,
    /// Whether the press that is still going on brought this half to the front.
    /// The drawer followed it, so a button that ends it must not hide the drawer.
    comes_by_press: bool,
    /// Whether the menu above the terminal is open. It has the keyboard then.
    menu_is_open: bool,
    /// Only a phone shows it.
    keys: KeyRow,
}

/// Fastframe shows the same notifications in every viewport. Use it only in
/// the main window. A detached tab has room beside its button instead.
pub(super) enum Message {
    Done(String, Instant),
    Warning(String),
    Error(String),
    Unsaved(String),
}

impl Message {
    fn notify(self, ctx: &Context, tab: TabId) {
        let notice = match self {
            Self::Done(text, _) => Notification::success(text),
            Self::Warning(text) => Notification::warning(text).autohide(false),
            Self::Error(text) => Notification::error(text).autohide(false),
            Self::Unsaved(text) => Notification::warning(text)
                .id(unsaved_message(tab))
                .autohide(false)
                // Leave room for the answers to the question about the text.
                .placement(NotificationPlacement::BottomRight),
        };
        Notifications::push(ctx, notice);
    }
}

fn unsaved_message(tab: TabId) -> NotificationId {
    NotificationId::new(("unsaved text", tab))
}

/// The drawer, as the buttons above the terminal show it.
#[derive(Clone, Copy)]
struct Tools {
    /// Nothing for the half that the drawer does not belong to.
    shown: Option<Tool>,
    /// What the key for the drawer shows or hides.
    by_key: Tool,
}

/// What should happen to the drawer.
#[derive(Clone, Copy)]
enum Change {
    Show(Tool),
    Hide,
}

/// Searching the output.
#[derive(Default)]
struct Find {
    text: String,
    found: bool,
    wants_keyboard: bool,
    /// Whether it had the keyboard in the last pass. Escape takes that away
    /// before anyone here can see the key.
    had_keyboard: bool,
}

/// Whether another connection fits beside this one.
pub fn can_split(scene: &Scene, tab: &Tab) -> bool {
    !scene.is_narrow
        && tab.session.fields.protocol.has_terminal()
        && scene.workspace.right_half(tab.id).is_none()
        && scene.workspace.strip_entry(tab.id) == Some(tab.id)
}

/// Several lines that wait for a confirmation. They are for one connection and
/// never go to the next one in the same pane.
struct Paste {
    connection: ConnectionId,
    text: String,
}

impl Panes {
    /// Whether a dialog of the session in front has the keyboard.
    pub fn has_dialog(&self, scene: &Scene) -> bool {
        let front = scene.front().and_then(|tab| self.panes.get(&tab.id));
        front.is_some_and(|pane| {
            pane.paste.is_some()
                || pane.files.has_dialog()
                || pane.forwards.has_dialog()
                || pane.statistics.limits.has_dialog()
        })
    }

    pub fn mask_secrets(&mut self) {
        for pane in self.panes.values_mut() {
            pane.prompt.mask_secrets();
        }
    }

    /// Drops every secret that is being typed.
    pub fn hide_secrets(&mut self) {
        for pane in self.panes.values_mut() {
            pane.prompt.clear_secrets();
        }
    }

    /// Hides the drawer of the session in front. Returns whether there was one.
    pub fn hide_drawer(&mut self, scene: &Scene) -> bool {
        let Some(front) = scene.front() else { return false };
        let is_shown = self.drawers.contains_key(&front.id);
        self.close_drawer(scene, front.id);
        if let Some(pane) = self.panes.get_mut(&front.id).filter(|_| is_shown) {
            pane.view.return_keyboard();
        }
        is_shown
    }

    /// Both halves of a split have the same one.
    fn close_drawer(&mut self, scene: &Scene, tab: TabId) {
        let entry = scene.workspace.strip_entry(tab);
        self.drawers.retain(|id, _| scene.workspace.strip_entry(*id) != entry);
    }

    pub fn received(&mut self, tab: TabId, ticket: Ticket, answer: Answer) {
        let pane = self.panes.entry(tab).or_default();
        pane.files.receive(ticket, answer, &mut pane.messages);
    }

    pub fn error(&mut self, tab: TabId, problem: String) {
        self.panes.entry(tab).or_default().messages.push_back(Message::Error(problem));
    }

    /// One message at a time, also from the other half of a split.
    pub fn message(&mut self, ui: &mut Ui, scene: &Scene) {
        if egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        for tab in scene.workspace.tabs().iter().filter(|tab| tab.window == scene.window) {
            let Some(pane) = self.panes.get_mut(&tab.id) else { continue };
            let Some(message) = pane.messages.front() else { continue };
            let text = match message {
                Message::Done(text, since) => {
                    let left = Duration::from_secs(4).saturating_sub(since.elapsed());
                    if left.is_zero() {
                        pane.messages.pop_front();
                        ui.ctx().request_repaint();
                        continue;
                    }
                    ui.ctx().request_repaint_after(left);
                    text
                }
                Message::Warning(text) | Message::Error(text) | Message::Unsaved(text) => text,
            };
            let dismiss = widgets::icon_button(ui, Icon::Close, "Dismiss message", None);
            ui.add(egui::Label::new(text.as_str()).truncate()).on_hover_text(text);
            if dismiss.clicked() {
                pane.messages.pop_front();
            }
            break;
        }
    }

    /// The files of a tab, whether or not they are on the screen.
    pub fn files(&mut self, tab: TabId) -> &mut Browser {
        &mut self.panes.entry(tab).or_default().files
    }

    /// The tab with a text whose changes would be lost now. Its files open and ask. Without
    /// a connection there are no files, so nobody could answer or save.
    pub fn unsaved_text(&mut self, workspace: &Workspace) -> Option<TabId> {
        let tab = self.panes.iter_mut().find_map(|(id, pane)| {
            let tab = workspace.tab(*id)?;
            let is_all_files = tab.session.fields.protocol == Protocol::Sftp;
            let has_files = is_all_files || offers(tab, Tool::Files);
            let can_ask = tab.state == TabState::Open && has_files;
            (can_ask && pane.files.has_to_stay()).then_some(*id)
        })?;
        let entry = workspace.strip_entry(tab);
        self.drawers.retain(|id, _| workspace.strip_entry(*id) != entry);
        self.drawers.insert(tab, Tool::Files);
        Some(tab)
    }

    pub fn desktop(&mut self, tab: TabId) -> &mut desktop::View {
        &mut self.panes.entry(tab).or_default().desktop
    }

    pub fn moved(&mut self, workspace: &Workspace, window: Window) {
        for tab in workspace.tabs().iter().filter(|tab| tab.window == window) {
            if let Some(pane) = self.panes.get_mut(&tab.id) {
                pane.prompt.moved();
                if pane.drawer_owns_keyboard
                    || pane.files.has_dialog()
                    || tab.session.fields.protocol == Protocol::Sftp
                {
                    pane.files.moved();
                }
                pane.desktop.moved();
                if let Some(find) = &mut pane.find {
                    find.wants_keyboard = find.had_keyboard;
                }
            }
        }
    }

    /// Do this before moving a pane, too. Its old window may never draw it again.
    pub fn leave_window(&mut self, scene: &mut Scene) {
        let workspace = scene.workspace;
        for (id, pane) in &mut self.panes {
            if let Some(tab) = workspace.tab(*id).filter(|tab| tab.window == scene.window) {
                pane.desktop.let_go(scene, tab);
                if let Some(target) = target(scene, *id) {
                    pane.view.leave(scene, target);
                }
            }
        }
    }

    pub fn forwards(&mut self, tab: TabId) -> &mut Forwards {
        &mut self.panes.entry(tab).or_default().forwards
    }

    /// Whether a form for a forward was waiting for this.
    pub fn save_failed(&mut self, reason: &str) -> bool {
        self.panes.values_mut().any(|pane| pane.forwards.save_failed(reason))
    }

    pub fn statistics(&mut self, tab: TabId) -> &mut Statistics {
        &mut self.panes.entry(tab).or_default().statistics
    }

    /// Forgets closed tabs, and takes the keyboard away from hidden ones. Call
    /// it in every pass, whatever is in front.
    pub fn tidy(&mut self, ctx: &Context, scene: &mut Scene) {
        self.panes.retain(|id, _| scene.workspace.tab(*id).is_some());
        self.drawers.retain(|id, _| scene.workspace.tab(*id).is_some());
        let front = scene.front().map(|tab| tab.id);
        for (id, pane) in &mut self.panes {
            let Some(tab) = scene.workspace.tab(*id) else { continue };
            if tab.window != scene.window {
                continue;
            }
            pane.files.keep_up(tab, &mut pane.messages);
            pane.forwards.keep_up(tab, &mut pane.messages);
            if scene.window == Window::Main {
                for message in pane.messages.drain(..) {
                    message.notify(ctx, tab.id);
                }
            }
            pane.statistics.keep_up(tab);
            let is_visible = scene.workspace.is_visible(*id);
            let is_all_files = is_visible && tab.session.fields.protocol == Protocol::Sftp;
            let tool = self.drawers.get(id).copied().filter(|_| is_visible && front == Some(*id));
            let tool = tool.filter(|tool| offers(tab, *tool));
            if !is_all_files && tool != Some(Tool::Files) {
                pane.files.leave(scene);
            }
            if tool != Some(Tool::Forwards) {
                pane.forwards.leave();
            }
            pane.drawer_owns_keyboard &= tool.is_some();
            if !is_visible || !has_statistics(scene, tab) {
                pane.statistics.leave(scene);
            }
            if is_visible {
                continue;
            }
            pane.prompt.leave();
            if let Some(target) = target(scene, *id) {
                pane.view.leave(scene, target);
            }
            if let Some(target) = desktop_of(scene, *id) {
                pane.desktop.leave(scene, target);
            }
        }
    }

    /// Shows the session in front, and the one beside it.
    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let Some(left) = scene.front().and_then(|tab| {
            scene.workspace.strip_entry(tab.id).and_then(|entry| scene.workspace.tab(entry))
        }) else {
            return;
        };
        let right = scene.workspace.right_half(left.id);
        let covered = scene.is_narrow
            && [Some(left), right]
                .into_iter()
                .flatten()
                .any(|half| self.drawers.contains_key(&half.id));
        if covered {
            for half in [Some(left), right].into_iter().flatten() {
                self.statistics(half.id).leave(scene);
            }
        } else if !phone::is_typing(ui.ctx()) {
            self.show_statistics(ui, scene, left, right);
        }
        let has_drawer = self.drawer(ui, scene, left, right);
        if has_drawer && scene.is_narrow {
            return;
        }
        let area = ui.available_rect_before_wrap();
        let Some(right) = right else {
            return self.pane(ui, scene, left, area);
        };
        let middle = area.center().x.round();
        let halves = [(left, area.with_max_x(middle)), (right, area.with_min_x(middle + 1.0))];
        self.settle_keyboard(ui, scene, halves.map(|(tab, area)| (tab.id, area)));
        for (tab, area) in halves {
            self.pane(ui, scene, tab, area);
        }
        ui.painter().vline(middle + 0.5, area.y_range(), (1.0, tokens(ui.ctx()).border));
    }

    /// Shows how busy the server of the half in front is. Both servers are asked,
    /// so the numbers are there when someone goes to the other half.
    fn show_statistics(&mut self, ui: &mut Ui, scene: &mut Scene, left: &Tab, right: Option<&Tab>) {
        for half in [Some(left), right].into_iter().flatten() {
            if has_statistics(scene, half) {
                self.panes.entry(half.id).or_default().statistics.enter(scene, half);
            }
        }
        let front = scene.front().filter(|tab| has_statistics(scene, tab));
        let Some(front) = front else { return };
        let statistics = &mut self.panes.entry(front.id).or_default().statistics;
        let name = right.map(|_| front.session.fields.name.as_str());
        let theme = tokens(ui.ctx());
        let panel = |id: &'static str, height: f32| {
            let margin = egui::Margin { left: 14, right: 8, top: 0, bottom: 0 };
            let frame = egui::Frame::new().fill(theme.background).inner_margin(margin);
            egui::Panel::bottom(id).exact_size(height).show_separator_line(false).frame(frame)
        };
        let bar = panel("statistics", statistics::BAR)
            .show(ui, |ui| statistics.bar(ui, scene, front, name, self.has_charts));
        let mut top = bar.response.rect;
        if self.has_charts && !statistics.has_nothing() {
            let charts = panel("charts", statistics::CHARTS).show(ui, |ui| {
                ui.add_space(6.0);
                statistics.charts(ui);
            });
            top = charts.response.rect;
        }
        ui.painter().hline(top.x_range(), top.top(), (1.0, theme.border));
        self.has_charts ^= bar.inner;
    }

    /// Shows a tool of the half in front beside the terminals, or in place of them where
    /// there is little room. Both halves have it or neither has, so nothing moves when
    /// someone goes to the other. Returns whether there is one.
    fn drawer(&mut self, ui: &mut Ui, scene: &mut Scene, left: &Tab, right: Option<&Tab>) -> bool {
        let halves = || [Some(left), right].into_iter().flatten();
        let Some(tool) = halves().find_map(|half| self.drawers.get(&half.id).copied()) else {
            return false;
        };
        self.drawers.extend(halves().map(|half| (half.id, tool)));
        let Some(front) = scene.front().filter(|tab| offers(tab, tool)) else {
            return false;
        };
        let half = right.map(|right| if right.id == front.id { "right half" } else { "left half" });
        let Some(target) = target(scene, front.id) else { return false };
        let pane = self.panes.entry(front.id).or_default();
        let frame = egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(8);
        let is_narrow = scene.is_narrow;
        let content = |ui: &mut Ui| {
            ui.push_id(front.id, |ui| pane.drawer(ui, scene, target, tool, half)).inner
        };
        let closes = if is_narrow {
            egui::CentralPanel::default().frame(frame).show(ui, content).inner
        } else {
            // The terminal keeps a part of the room, also beside the sidebar.
            let widest = (ui.available_width() - 240.0).clamp(260.0, 560.0);
            let drawer = egui::Panel::right("drawer")
                .default_size(320.0)
                .size_range(260.0..=widest)
                .resizable(true)
                .frame(frame);
            drawer.show(ui, content).inner
        };
        if closes {
            pane.view.return_keyboard();
            self.close_drawer(scene, front.id);
        }
        true
    }

    /// Only the half in front has the keyboard. A control in the other half can
    /// still get it, by Tab or from a screen reader, and brings that half along.
    fn settle_keyboard(&mut self, ui: &Ui, scene: &mut Scene, halves: [(TabId, Rect); 2]) {
        let Some(front) = scene.front().map(|tab| tab.id) else { return };
        if scene.dialog {
            return;
        }
        let last = Id::unique("front-half").with(scene.window);
        let changed = ui.data(|data| data.get_temp(last)) != Some(front);
        ui.data_mut(|data| data.insert_temp(last, front));
        let Some(control) = ui.memory(|memory| memory.focused()) else { return };
        let place = ui.ctx().read_response(control).and_then(|control| {
            let inside = |area: &Rect| area.contains_rect(control.rect);
            let here = halves.iter().find(|(_, area)| inside(area));
            here.filter(|_| control.layer_id == ui.layer_id()).map(|(id, _)| *id)
        });
        match place {
            Some(place) if place == front => {}
            // It may even be scrolled out of sight.
            _ if changed => ui.memory_mut(|memory| memory.surrender_focus(control)),
            Some(place) => scene.actions.push(Action::Focus(place)),
            None => {}
        }
    }

    fn pane(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab, area: Rect) {
        let Some(target) = target(scene, tab.id) else { return };
        let pane = self.panes.entry(tab.id).or_default();
        let in_front = scene.front().is_some_and(|front| front.id == tab.id);
        let shown = self.drawers.get(&tab.id).copied();
        let shown = shown.filter(|tool| in_front && offers(tab, *tool));
        let last = Some(self.last_tool).filter(|tool| offers(tab, *tool));
        let tools = Tools { shown, by_key: shown.or(last).unwrap_or(Tool::Forwards) };
        let builder = UiBuilder::new().id_salt(tab.id).max_rect(area);
        let shown = ui.scope_builder(builder, |ui| {
            ui.set_clip_rect(area.intersect(ui.clip_rect()));
            ui.spacing_mut().item_spacing.y = 0.0;
            pane.show(ui, scene, target, in_front, tools)
        });
        let Some(change) = shown.inner else { return };
        // Of the other half too, which gets the same one in the next pass.
        match change {
            Change::Hide => pane.view.return_keyboard(),
            Change::Show(Tool::Files) => pane.files.take_keyboard(),
            Change::Show(Tool::Forwards) => pane.forwards.take_keyboard(),
        }
        self.close_drawer(scene, tab.id);
        let Change::Show(tool) = change else { return };
        self.drawers.insert(tab.id, tool);
        self.last_tool = tool;
        scene.actions.push(Action::Focus(tab.id));
    }

    pub fn dialogs(&mut self, ctx: &Context, scene: &mut Scene) {
        let Some(target) = scene.front().and_then(|tab| target(scene, tab.id)) else {
            return;
        };
        if let Some(pane) = self.panes.get_mut(&target.tab.id) {
            pane.statistics.limits.dialog(ctx, scene, target.tab);
            pane.confirm_paste(ctx, scene, target);
            if pane.files.has_dialog() {
                // The text that was waiting for its connection is back.
                Notifications::dismiss(ctx, unsaved_message(target.tab.id));
                pane.messages.retain(|message| !matches!(message, Message::Unsaved(_)));
                pane.files.dialogs(ctx, scene, target.tab);
            }
            pane.forwards.dialogs(ctx, scene, target.tab);
        }
    }
}

fn target<'a>(scene: &Scene<'a>, id: TabId) -> Option<Target<'a>> {
    Some(Target { tab: scene.workspace.tab(id)?, terminal: scene.terminals.get(&id)? })
}

/// `None` for a tab that is no remote desktop.
fn desktop_of<'a>(scene: &Scene<'a>, id: TabId) -> Option<desktop::Target<'a>> {
    let tab = scene.workspace.tab(id)?;
    let screen = scene.desktops.get(&id)?;
    (tab.session.fields.protocol == Protocol::Rdp).then_some(desktop::Target { tab, screen })
}

/// Whether there is a bar with statistics below a tab, even while it connects. The
/// terminal has its final size from the start that way.
fn has_statistics(scene: &Scene, tab: &Tab) -> bool {
    tab.session.fields.protocol == Protocol::Ssh && scene.library.settings.show_statistics
}

/// Whether a tab can show this beside its terminal.
fn offers(tab: &Tab, tool: Tool) -> bool {
    let fields = &tab.session.fields;
    fields.protocol == Protocol::Ssh && (tool != Tool::Files || fields.offers_files())
}

impl Pane {
    /// Shows one tool of the connection. Returns whether someone closes it.
    fn drawer(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        target: Target,
        tool: Tool,
        half: Option<&str>,
    ) -> bool {
        let Target { tab, terminal } = target;
        let area = ui.max_rect();
        let keyboard = !scene.dialog && !self.menu_is_open;
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut close = keyboard && self.drawer_owns_keyboard && self.leaves_drawer(ui, tab, tool);
        let is_free = ui.memory(|memory| memory.focused().is_none());
        if keyboard && self.drawer_owns_keyboard && is_free && !self.forwards.menu_is_open() {
            // The list of files does this itself.
            self.forwards.take_keyboard();
        }
        let name = tool.name();
        let title = half.map_or_else(|| name.to_owned(), |half| format!("{name} · {half}"));
        close |= drawer::title(ui, &title, |ui| match tool {
            _ if tab.state != TabState::Open => {}
            Tool::Files => self.files.buttons(ui, scene, tab),
            Tool::Forwards => self.forwards.buttons(ui, scene, tab),
        });
        match tool {
            Tool::Files => {
                let room = Room::Drawer { owns_keyboard: self.drawer_owns_keyboard };
                self.files.show(ui, scene, tab, room, Some(terminal), keyboard);
            }
            Tool::Forwards => self.forwards.show(ui, scene, tab),
        }
        if keyboard {
            // What the drawer shows takes it back if nobody has it.
            let is_inside = drawer::has_keyboard(ui, area);
            self.drawer_owns_keyboard = is_inside.unwrap_or(self.drawer_owns_keyboard);
        }
        close
    }

    /// Whether someone presses a key that hides the drawer.
    fn leaves_drawer(&self, ui: &Ui, tab: &Tab, tool: Tool) -> bool {
        // Escape is for whatever is on top.
        if self.files.menu_is_open() || self.forwards.menu_is_open() {
            return false;
        }
        let is_escaped = match tool {
            Tool::Files => self.files.is_escaped(ui, tab.id),
            Tool::Forwards => ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)),
        };
        is_escaped || !keys::pressed(ui.ctx(), Place::Drawer).is_empty()
    }

    /// Returns what should happen to the drawer beside the terminal.
    fn show(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        target: Target,
        in_front: bool,
        tools: Tools,
    ) -> Option<Change> {
        let Target { tab, terminal } = target;
        let keyboard = in_front && !scene.dialog;
        let finding = self.find.as_ref().is_some_and(|find| find.had_keyboard);
        let searching = finding || scene.on_sidebar;
        if keyboard
            && !searching
            && tab.state.can_retry()
            && !keys::pressed(ui.ctx(), Place::Ended).is_empty()
        {
            scene.actions.push(Action::Retry(tab.id));
        }
        let bar = self.toolbar(ui, scene, target, in_front, tools);
        let opens = !std::mem::replace(&mut self.menu_is_open, bar.menu_is_open);
        if self.menu_is_open
            && opens
            && let Some(control) = ui.memory(|it| it.focused())
        {
            // The menu gets no keys while a control beside it has the keyboard.
            let is_beside = ui.ctx().viewport(|viewport| {
                let control = viewport.this_pass.widgets.get(control);
                control.is_some_and(|control| control.layer_id == ui.layer_id())
            });
            if is_beside {
                ui.memory_mut(|memory| memory.surrender_focus(control));
            }
        }
        if self.find.is_some() {
            self.find_bar(ui, target, keyboard && finding);
        }
        if ui.input(|input| input.pointer.any_pressed())
            && !in_front
            && ui.rect_contains_pointer(ui.max_rect())
        {
            scene.actions.push(Action::Focus(tab.id));
            self.comes_by_press = true;
        }
        self.comes_by_press &= ui.input(|input| input.pointer.any_down());

        if !matches!(tab.state, TabState::Waiting(_)) {
            self.prompt = Prompt::default();
        }
        let protocol = tab.session.fields.protocol;
        if tab.state != TabState::Open {
            // Whoever opens a terminal wants to type, and a desktop needs the room.
            self.keys = KeyRow::new(protocol.has_terminal());
        } else if scene.is_phone && protocol != Protocol::Sftp {
            self.keys.show(ui);
        }
        // What is left for a question, or else for the terminal.
        let menu_is_open =
            bar.menu_is_open || self.files.menu_is_open() || self.forwards.menu_is_open();
        let keyboard = keyboard && !menu_is_open;
        let answering = keyboard && !searching;
        let area = ui.available_rect_before_wrap();
        if tab.state == TabState::Open && tab.session.fields.protocol == Protocol::Sftp {
            let frame = egui::Frame::new().inner_margin(8);
            frame.show(ui, |ui| self.files.show(ui, scene, tab, Room::Pane, None, keyboard));
            return None;
        }
        let desktop = desktop_of(scene, tab.id);
        if let Some(target) = desktop {
            // Already while it connects, so the first picture has the right size. It keeps
            // that below a keyboard, which only covers it for a while.
            if !phone::is_typing(ui.ctx()) {
                let is_row_missing = scene.is_phone && tab.state != TabState::Open;
                let row = if is_row_missing { phone::ROW } else { 0.0 };
                desktop::measure(ui, scene, target, area.with_max_y(area.bottom() - row));
            }
            if tab.state == TabState::Open {
                if self.desktop.show(ui, scene, target, keyboard, &mut self.keys) {
                    ui.memory_mut(|memory| memory.request_focus(bar.menu));
                }
                return None;
            }
            self.desktop.leave(scene, target);
        }
        if tab.state != TabState::Open && terminal.lock().is_blank() {
            // An empty terminal would only be a black hole behind the message.
            if desktop.is_none() {
                terminal::fit(ui, scene, target, area);
            }
            self.view.leave(scene, target);
            widgets::message(ui, |ui| self.message(ui, scene, tab, answering));
            return bar.drawer;
        }
        if tab.state != TabState::Open {
            let frame = egui::Frame::new()
                .fill(tokens(ui.ctx()).background)
                .inner_margin(egui::Margin::symmetric(16, 12));
            let limit = (area.height() - 60.0).max(80.0);
            let panel = egui::Panel::bottom("message").resizable(false).frame(frame);
            let shown = panel.show(ui, |ui| {
                // Without a minimum it would scroll inside whatever height the
                // panel started with.
                let scroll = ScrollArea::vertical().max_height(limit).min_scrolled_height(limit);
                scroll.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.message(ui, scene, tab, answering);
                });
            });
            if (shown.response.rect.bottom() - area.bottom()).abs() > 1.0 {
                ui.ctx().request_discard("the message has another height than the last one");
            }
        }
        let keyboard = match keyboard && !matches!(tab.state, TabState::Waiting(_)) {
            false => Keyboard::Taken,
            true if self.drawer_owns_keyboard => Keyboard::Beside,
            true => Keyboard::Free,
        };
        let wanted = self.view.show(ui, scene, target, area, keyboard, &mut self.keys);
        if wanted.find {
            self.open_find();
        }
        if let Some(text) = wanted.paste {
            self.paste(ui, scene, target, text);
        }
        let by_key = || match tools.shown {
            Some(_) => Change::Hide,
            None => Change::Show(tools.by_key),
        };
        bar.drawer.or_else(|| wanted.drawer.then(by_key))
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        target: Target,
        in_front: bool,
        tools: Tools,
    ) -> Bar {
        let Target { tab, terminal } = target;
        let theme = tokens(ui.ctx());
        let frame = egui::Frame::new().fill(theme.background).inner_margin(egui::Margin {
            left: 14,
            right: 8,
            top: 0,
            bottom: 0,
        });
        let toolbar = egui::Panel::top("toolbar").exact_size(34.0).frame(frame).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let mut bar = self.menu(ui, scene, tab);
                if let Some(target) = desktop_of(scene, tab.id) {
                    bar.menu_is_open |= desktop_buttons(ui, scene, target);
                }
                self.tool_buttons(ui, tab, tools, &mut bar);
                if can_split(scene, tab)
                    && widgets::icon_button(ui, Icon::Split, "Split", None).clicked()
                {
                    scene.actions.push(Action::Split(tab.id));
                }
                if tab.session.fields.protocol.has_terminal() {
                    let find = Some(Command::Find);
                    if !terminal.lock().is_blank()
                        && ui.max_rect().width() >= NARROW
                        && widgets::icon_button(ui, Icon::Search, "Search the output", find)
                            .clicked()
                    {
                        self.open_find();
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let color = status_color(ui, &tab.state);
                    ui.label(RichText::new(status_text(&tab.state)).color(color).size(12.5));
                    // The half that has the keyboard stands out.
                    let color = if in_front { theme.foreground } else { theme.muted_foreground };
                    let target = RichText::new(tab.session.fields.target());
                    let target = target.monospace().size(12.5).color(color);
                    ui.add(egui::Label::new(target).truncate());
                });
                bar
            })
        });
        let line = ui.available_rect_before_wrap();
        ui.painter().hline(line.x_range(), line.top(), (1.0, theme.border));
        toolbar.inner.inner
    }

    /// The buttons for what the drawer can show.
    fn tool_buttons(&self, ui: &mut Ui, tab: &Tab, tools: Tools, bar: &mut Bar) {
        // In a small half, the state of the session needs the room.
        let is_wide = ui.available_width() >= WIDE;
        let is_narrow = ui.max_rect().width() < NARROW;
        for tool in Tool::ALL.into_iter().filter(|tool| offers(tab, *tool)) {
            let running = self.forwards.running();
            let (text, name) = match tool {
                Tool::Files if is_wide => (tool.name().to_owned(), tool.name().to_owned()),
                Tool::Forwards if running > 0 => {
                    let text = if is_narrow { String::new() } else { running.to_string() };
                    (text, format!("{}, {running} running", tool.name()))
                }
                _ => (String::new(), tool.name().to_owned()),
            };
            let icon = widgets::icon(ui, tool.icon());
            let button = if text.is_empty() {
                Button::icon_only(icon)
            } else {
                Button::ghost(text).icon(icon)
            };
            let button = ui.add(button.small().selected(tools.shown == Some(tool)));
            let mut tooltip = Tooltip::new(name.clone());
            if let Some(key) = keys::shortcut(Command::Drawer).filter(|_| tools.by_key == tool) {
                tooltip = tooltip.shortcut(ui.ctx().format_shortcut(&key));
            }
            if tooltip.show(widgets::named(button, &name)).clicked() {
                let hides = tools.shown == Some(tool) && !self.comes_by_press;
                bar.drawer = Some(if hides { Change::Hide } else { Change::Show(tool) });
            }
        }
    }

    fn menu(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab) -> Bar {
        let more = widgets::icon_button(ui, Icon::More, "Session menu", None);
        let protocol = tab.session.fields.protocol;
        // The desktop takes all other keys, also those that work everywhere else.
        let on_desktop = protocol == Protocol::Rdp && tab.state == TabState::Open;
        let shown = Menu::new().show(&more, |menu| {
            let with_key = |label: &'static str, command: Command| {
                let item = MenuItem::new(label);
                let shortcut = match on_desktop {
                    true => keys::desktop_shortcut(command),
                    false => keys::shortcut(command),
                };
                match shortcut {
                    Some(shortcut) => item.shortcut(shortcut),
                    None => item,
                }
            };
            let zooms = [
                ("Larger text", Command::ZoomIn, Zoom::In),
                ("Smaller text", Command::ZoomOut, Zoom::Out),
                ("Normal text size", Command::ZoomReset, Zoom::Reset),
            ];
            let has_text = protocol.has_terminal() || on_desktop;
            let is_fixed = desktop_of(scene, tab.id)
                .is_some_and(|target| target.screen.lock().fixed_scale().is_some());
            for (label, command, zoom) in zooms.into_iter().filter(|_| has_text) {
                if menu.add(with_key(label, command).keep_open().disabled(is_fixed)).clicked() {
                    scene.actions.push(Action::Zoom(tab.id, zoom));
                }
            }
            let full_screen = with_key("Full screen", Command::Fullscreen);
            // An app on a phone always fills it.
            if !scene.is_phone && menu.add(full_screen).clicked() {
                terminal::toggle_fullscreen(menu.ui().ctx());
            }
            menu.separator();
            let saved = scene.library.session(&tab.session.id).is_some();
            if menu.add(MenuItem::new("Edit session").disabled(!saved)).clicked() {
                scene.actions.push(Action::Edit(tab.session.id.clone()));
            }
            if menu.add(with_key("Close", Command::CloseTab)).clicked() {
                scene.actions.push(Action::CloseTab(tab.id));
            }
        });
        Bar { menu: more.id, menu_is_open: shown.is_some(), drawer: None }
    }

    /// What is going on, and what someone can do about it.
    fn message(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab, keyboard: bool) {
        ui.spacing_mut().item_spacing.y = 8.0;
        let fields = &tab.session.fields;
        // Nobody connects to the computer in front of them.
        let (starting, failed, again) = match fields.protocol {
            Protocol::Local => ("Starting", "Could not start", "Start again"),
            _ => ("Connecting to", "Could not connect", "Connect again"),
        };
        let (title, reason) = match &tab.state {
            TabState::Open => return,
            TabState::Waiting(question) => {
                return self.prompt.show(ui, scene, tab, question, keyboard);
            }
            TabState::Connecting => {
                widgets::heading(ui, &format!("{starting} {}…", fields.name));
                widgets::note(ui, fields.target());
                ui.add_space(4.0);
                if ui.add(Button::new("Cancel")).clicked() {
                    scene.actions.push(Action::StopConnecting(tab.connection));
                }
                return;
            }
            TabState::Failed(reason) => (failed, Some(reason)),
            TabState::Ended(reason) => ("Session ended", reason.as_ref()),
        };
        widgets::heading(ui, title);
        if let Some(reason) = reason {
            widgets::note(ui, reason.clone());
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let retry = ui.add(Button::primary(again));
            if widgets::with_key(retry, Command::Retry).clicked() {
                scene.actions.push(Action::Retry(tab.id));
            }
            if scene.library.session(&tab.session.id).is_some()
                && ui.add(Button::new("Edit session")).clicked()
            {
                scene.actions.push(Action::Edit(tab.session.id.clone()));
            }
            if ui.add(Button::new("Close tab")).clicked() {
                scene.actions.push(Action::CloseTab(tab.id));
            }
        });
        if scene.opens_in_viewer(fields) && ui.add(Button::new(widgets::open_viewer())).clicked() {
            scene.actions.push(Action::OpenViewer(fields.host.clone(), fields.port, Some(tab.id)));
        }
    }

    fn open_find(&mut self) {
        self.find.get_or_insert_default().wants_keyboard = true;
    }

    fn find_bar(&mut self, ui: &mut Ui, target: Target, keyboard: bool) {
        let Target { tab, terminal } = target;
        let Some(find) = &mut self.find else { return };
        // Taken before the field can use them.
        let mut close = keyboard
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let commands = if keyboard { keys::pressed(ui.ctx(), Place::Find) } else { Vec::new() };
        let mut step = commands.first().map(|command| *command == Command::FindOlder);
        let frame = egui::Frame::new()
            .fill(tokens(ui.ctx()).background)
            .inner_margin(egui::Margin::symmetric(8, 4));
        egui::Panel::top("find").resizable(false).frame(frame).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                close |= widgets::icon_button(ui, Icon::Close, "Close the search", None).clicked();
                for (icon, name, command, older) in [
                    (Icon::ChevronDown, "Next match, further down", Command::FindNewer, false),
                    (Icon::ChevronUp, "Next match, further up", Command::FindOlder, true),
                ] {
                    if widgets::icon_button(ui, icon, name, Some(command)).clicked() {
                        step = Some(older);
                    }
                }
                if !find.text.is_empty() && !find.found {
                    widgets::note(ui, "No matches");
                }
                let response = Input::search(&mut find.text)
                    // Its own, because the note before it comes and goes.
                    .id(Id::unique("find").with(tab.id))
                    .small()
                    .placeholder("Search the output")
                    .accessibility_label("Search the output")
                    .select_all(find.wants_keyboard)
                    .show(ui)
                    .response;
                if std::mem::take(&mut find.wants_keyboard) {
                    response.request_focus();
                }
                find.had_keyboard = response.has_focus();
                if response.changed() {
                    find.found = terminal.lock().find(&find.text);
                } else if let Some(older) = step {
                    find.found = terminal.lock().find_next(older);
                }
            });
        });
        if close {
            terminal.lock().clear_search();
            self.find = None;
            self.view.return_keyboard();
        }
    }

    /// Sends pasted text, or asks first when a line end in it would run it.
    fn paste(&mut self, ui: &Ui, scene: &mut Scene, target: Target, text: String) {
        // Each of these presses Enter, so each counts as the end of a line.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if scene.library.settings.paste_newline_confirm && text.contains('\n') {
            // A question that opens over nothing takes Enter as a yes. Over a
            // focused control it would start on Cancel.
            ui.memory_mut(|memory| memory.surrender_focus(terminal::id(target.tab.id)));
            self.paste = Some(Paste { connection: target.tab.connection, text });
        } else {
            send_paste(scene, target, &text);
        }
    }

    fn confirm_paste(&mut self, ctx: &Context, scene: &mut Scene, target: Target) {
        let tab = target.tab;
        self.paste
            .take_if(|paste| paste.connection != tab.connection || tab.state != TabState::Open);
        let Some(paste) = &self.paste else { return };
        let lines = paste.text.lines().count();
        let mut preview: Vec<&str> = paste.text.lines().take(PREVIEW_LINES).collect();
        if lines > PREVIEW_LINES {
            preview.push("…");
        }
        let mut open = true;
        let answer = AlertDialog::new("paste-lines")
            .title(format!("Paste {} into {}?", count(lines, "line"), tab.session.fields.name))
            .description("Each line may run as a command.")
            .confirm()
            .ok_text("Paste")
            .show_with_body(ctx, &mut open, |ui| {
                for line in &preview {
                    let line = RichText::new(*line).monospace();
                    ui.add(egui::Label::new(line).truncate());
                }
            });
        if answer.action == Some(AlertDialogAction::Ok) {
            send_paste(scene, target, &paste.text);
        }
        if !open {
            self.paste = None;
            self.view.return_keyboard();
        }
    }
}

/// What someone did with the buttons above a session.
struct Bar {
    /// The button that opens the menu.
    menu: Id,
    menu_is_open: bool,
    drawer: Option<Change>,
}

/// What someone can do with a remote desktop. Returns whether a menu is open.
fn desktop_buttons(ui: &mut Ui, scene: &mut Scene, target: desktop::Target) -> bool {
    let tab = target.tab;
    if tab.state != TabState::Open || ui.max_rect().width() < WIDE {
        return false;
    }
    if !scene.is_phone && widgets::icon_button(ui, Icon::Fullscreen, "Full screen", None).clicked()
    {
        terminal::toggle_fullscreen(ui.ctx());
    }
    let pixels_per_point = ui.ctx().pixels_per_point();
    let zooms = screen::Layout::zooms(pixels_per_point);
    let fixed_scale = target.screen.lock().fixed_scale();
    let mut zoom = |ui: &mut Ui, icon, name, zoom, limit: &i8| {
        // Another monitor may have brought it past the limit.
        let is_at_limit = tab.zoom.clamp(*zooms.start(), *zooms.end()) == *limit;
        let is_possible = !is_at_limit && fixed_scale.is_none();
        let button = |ui: &mut Ui| widgets::icon_button(ui, icon, name, None);
        let mut button = ui.add_enabled_ui(is_possible, button).inner;
        if fixed_scale.is_some() {
            let reason = "This server cannot change its desktop while you are connected.";
            button = button.on_disabled_hover_text(reason);
        }
        if button.clicked() {
            scene.actions.push(Action::Zoom(tab.id, zoom));
        }
    };
    zoom(ui, Icon::Plus, "Larger text", Zoom::In, zooms.end());
    let chosen = screen::Layout::scale(pixels_per_point, tab.zoom);
    let scale = fixed_scale.unwrap_or(chosen);
    widgets::note(ui, format!("{scale}%"));
    zoom(ui, Icon::Minus, "Smaller text", Zoom::Out, zooms.start());
    desktop::send_keys_button(ui, scene, tab)
}

fn send_paste(scene: &mut Scene, Target { tab, terminal }: Target, text: &str) {
    let mut terminal = terminal.lock();
    terminal.clear_selection();
    terminal.scroll_to_latest();
    let bytes = input::paste(text, terminal.mode());
    scene.actions.push(Action::Send(tab.connection, runtime::Input::Keys(bytes)));
}
