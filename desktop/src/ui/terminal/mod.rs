//! The terminal in a pane: where its cells are, and what the keyboard and the
//! mouse do in it.

mod draw;
mod pictures;

use std::time::Duration;

use egui::{
    Context, CursorIcon, Event, EventFilter, FontId, IMEPurpose, Id, ImeEvent, Key, Modifiers,
    MouseWheelUnit, OpenUrl, OutputCommand, PointerButton, Pos2, Rect, Response, Role, Sense, Ui,
    Vec2, ViewportCommand, WidgetInfo, pos2, vec2,
};
use fastframe_ui::{Notification, Notifications};

use super::keys::{self, Command, Place};
use super::phone::{self, KeyRow};
use super::theme;
use super::{Action, Scene};
use crate::model::Protocol;
use crate::runtime::Input;
use crate::terminal::input::{self, Button, Mouse};
use crate::terminal::{GridSize, Link, LinkKind, Select, SharedTerminal, Spot, TermMode, Terminal};
use crate::workspace::{Tab, TabId, TabState, Zoom};
use draw::Metrics;
use pictures::Textures;

const PADDING: Vec2 = vec2(12.0, 8.0);
const SCROLLBAR: f32 = 10.0;
/// How far one notch of the wheel goes.
const LINES_PER_NOTCH: f32 = 3.0;
/// How far a touchpad has to move to count as one notch, in points.
const NOTCH: f32 = 40.0;

/// What a pane remembers about its terminal between two frames.
#[derive(Default)]
pub struct View {
    wheel: Wheel,
    /// The buttons the program knows are down.
    held: Vec<Button>,
    /// Even a program that asks for every move should not hear of this drag.
    right_here: bool,
    reported: Option<(usize, usize)>,
    /// A click on a link that the program has not heard of. It only does if this turns out
    /// to be a drag.
    on_link: Option<LinkClick>,
    /// The path of a picture that was clicked, and when. A second click selects the path, so
    /// the picture only opens once it is too late for one.
    clicked_picture: Option<(Link, f64)>,
    selecting: bool,
    /// Whether the terminal was meant to have the keyboard, and had it.
    ready: bool,
    had_keyboard: bool,
    /// The keys like Shift that were down at the end of the last frame.
    modifiers: Modifiers,
    /// Text an input method is still composing.
    composing: String,
    /// When the cursor last started to blink.
    blink_from: f64,
    textures: Textures,
}

/// The left button is down on a link.
struct LinkClick {
    link: Link,
    at: (usize, usize),
    modifiers: Modifiers,
}

/// Movement that is not a whole step yet.
#[derive(Default)]
struct Wheel {
    lines: f32,
    zoom: f32,
}

/// The tab a terminal belongs to, and the terminal.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub tab: &'a Tab,
    pub terminal: &'a SharedTerminal,
}

/// What someone wants from the pane around the terminal.
#[derive(Default)]
pub struct Wanted {
    pub find: bool,
    pub drawer: bool,
    pub paste: Option<String>,
    /// The path of one to look at, as a program wrote it.
    pub picture: Option<Link>,
}

/// Whether a terminal can have the keyboard.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Keyboard {
    /// Something above it has it.
    Taken,
    /// Something beside it has it, until someone clicks the terminal.
    Beside,
    /// It has it whenever nothing else does.
    Free,
}

/// Where the cells are on the screen.
pub(super) struct Layout {
    /// The part of the pane that is not covered.
    rect: Rect,
    grid: GridSize,
    /// The top left corner of the first cell, on a whole pixel.
    origin: Pos2,
    metrics: Metrics,
}

impl Layout {
    /// Fills `pane` with cells.
    fn new(ctx: &Context, pane: Rect, size: f32) -> Self {
        let metrics = Metrics::measure(ctx, size);
        let room = pane.size() - 2.0 * PADDING - vec2(SCROLLBAR - PADDING.x, 0.0);
        let count = |room: f32, cell: f32| (room / cell).max(0.0) as u16;
        let (columns, lines) = (count(room.x, metrics.cell.x), count(room.y, metrics.cell.y));
        let origin = snap(ctx, pane.min + PADDING);
        Self { rect: pane, grid: GridSize { columns, lines }, origin, metrics }
    }

    /// Moves the cells up when only `visible` is left of the pane, but no
    /// further than it takes to see the first `lines` of them.
    fn cover(&mut self, ctx: &Context, visible: Rect, lines: usize) {
        let needed = lines as f32 * self.metrics.cell.y + 2.0 * PADDING.y;
        let hidden = (needed - visible.height()).clamp(0.0, self.rect.height() - visible.height());
        self.origin = snap(ctx, self.origin - vec2(0.0, hidden));
        self.rect = visible;
    }

    fn cell(&self, column: usize, line: usize) -> Pos2 {
        self.origin + vec2(column as f32, line as f32) * self.metrics.cell
    }

    fn spot(&self, at: Pos2) -> Spot {
        let position = ((at - self.origin) / self.metrics.cell).max(Vec2::ZERO);
        Spot {
            column: position.x as usize,
            line: position.y as usize,
            right_half: position.x.fract() >= 0.5,
        }
    }
}

/// The nearest whole pixel.
fn snap(ctx: &Context, at: Pos2) -> Pos2 {
    let scale = ctx.pixels_per_point();
    ((at.to_vec2() * scale).round() / scale).to_pos2()
}

pub fn id(tab: TabId) -> Id {
    Id::unique("terminal").with(tab)
}

impl View {
    /// Draws the terminal in the rest of `pane`. What is missing at its bottom is
    /// covered only for now, so the grid stays as large as the pane.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        target: Target,
        pane: Rect,
        keyboard: Keyboard,
        keys: &mut KeyRow,
    ) -> Wanted {
        let Target { tab, terminal } = target;
        let mut wanted = Wanted::default();
        let rect = ui.available_rect_before_wrap();
        let mut layout = fit(ui, scene, target, pane);
        layout.cover(ui.ctx(), rect, terminal.lock().lines_in_use());

        let id = id(tab.id);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        self.scrollbar(ui, terminal, &layout, id);
        let may_have_it = keyboard != Keyboard::Taken;
        let arrived = !std::mem::replace(&mut self.ready, may_have_it);
        let is_wanted = arrived || ui.memory(|memory| memory.focused().is_none());
        // A tap can be over within one frame, and then the button is never seen down.
        let is_tapped =
            response.clicked() || response.secondary_clicked() || response.middle_clicked();
        if response.is_pointer_button_down_on() || is_tapped {
            scene.actions.push(Action::Focus(tab.id));
            response.request_focus();
        } else if is_wanted && keyboard == Keyboard::Free {
            response.request_focus();
        } else if !may_have_it {
            // Whatever is open above it could not have its keys otherwise.
            response.surrender_focus();
        }

        let focused = may_have_it && response.has_focus();
        if focused {
            let all = EventFilter {
                // Without a program to use it, Tab leads to the buttons.
                tab: tab.state == TabState::Open,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, all));
            self.shortcuts(ui.ctx(), scene, target, &mut wanted);
            let events = ui.input(|input| input.filtered_events(&all));
            self.keyboard(ui, scene, target, keys.complete(events), &mut wanted);
        }
        self.modifiers = ui.input(|input| input.modifiers);
        if focused && !self.had_keyboard {
            self.blink_from = ui.input(|input| input.time);
        }
        self.tell_focus(scene, target, focused);
        if scene.is_phone {
            if let Some(link) = self.touch(ui, scene, target, &layout, &response, keys) {
                self.follow(ui, link);
            }
        } else if scene.drag.is_none() {
            // A program that follows every move must not hear a tab being dragged over it.
            self.mouse(ui, scene, target, &layout, &response, &mut wanted);
        }
        wanted.picture = self.picture_to_open(ui, tab);

        let mut screen = terminal.lock().screen();
        // Nothing can be typed any more, or not yet.
        screen.cursor = screen.cursor.filter(|_| tab.state == TabState::Open);
        let time = ui.input(|input| input.time);
        self.textures.keep_up(ui.ctx(), &screen.pictures);
        let blinking = time - self.blink_from;
        draw::screen(ui, &layout, &screen, &self.textures, focused, blinking);
        if focused && (keys.opens_keyboard || !scene.is_phone) {
            self.input_method(ui, &layout, &screen, id);
        }
        response.widget_info(|| {
            let name = format!("Terminal, {}", tab.session.fields.name);
            WidgetInfo::labeled(Role::Terminal, true, name)
        });
        ui.ctx().accesskit_node_builder(id, |node| node.set_value(screen.text()));
        ui.advance_cursor_after_rect(rect);
        wanted
    }

    /// Takes the keyboard back the next time the terminal may have it.
    pub fn return_keyboard(&mut self) {
        self.ready = false;
    }

    /// The terminal is out of sight, or something else took its place.
    pub fn leave(&mut self, scene: &mut Scene, target: Target) {
        self.return_keyboard();
        self.clicked_picture = None;
        self.tell_focus(scene, target, false);
    }

    fn shortcuts(&mut self, ctx: &Context, scene: &mut Scene, target: Target, wanted: &mut Wanted) {
        let Target { tab, terminal } = target;
        for command in keys::pressed(ctx, Place::Terminal) {
            match command {
                Command::Find => wanted.find = true,
                Command::Drawer => wanted.drawer = true,
                Command::ZoomIn => scene.actions.push(Action::Zoom(tab.id, Zoom::In)),
                Command::ZoomOut => scene.actions.push(Action::Zoom(tab.id, Zoom::Out)),
                Command::ZoomReset => scene.actions.push(Action::Zoom(tab.id, Zoom::Reset)),
                Command::Copy => {
                    scene.actions.extend(terminal.lock().selected_text().map(Action::Copy));
                }
                Command::Paste => scene.actions.push(Action::ReadClipboard(tab.connection)),
                Command::PageUp => terminal.lock().scroll_page(true),
                Command::PageDown => terminal.lock().scroll_page(false),
                _ => {}
            }
        }
    }

    fn keyboard(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        target: Target,
        events: Vec<Event>,
        wanted: &mut Wanted,
    ) {
        let Target { tab, terminal } = target;
        let open = tab.state == TabState::Open;
        let mode = terminal.lock().mode();
        let mut typed = Vec::new();
        // Followed one by one, because they may be up again by the end of a slow
        // frame.
        let mut held = self.modifiers;
        // Its Command key leaves Ctrl to the program, and its Option key types characters
        // such as @.
        let is_mac = ui.ctx().os().is_mac();
        // The Alt of an iPhone comes from the row of keys, so it is no Option key.
        let has_alt = !is_mac || phone::is_phone(ui.ctx());
        for event in events {
            match event {
                Event::ModifiersChanged(modifiers) => held = modifiers,
                Event::Copy => {
                    let mut terminal = terminal.lock();
                    if let Some(text) = terminal.selected_text() {
                        terminal.clear_selection();
                        scene.actions.push(Action::Copy(text));
                    } else if !is_mac {
                        let key = input::key(Key::C, Modifiers::CTRL, mode);
                        typed.extend(key.unwrap_or_default());
                    }
                }
                Event::Cut if !is_mac => {
                    // Windows says the same for Shift+Delete.
                    let shift = (Key::Delete, Modifiers::SHIFT);
                    let (key, with) = if held.shift { shift } else { (Key::X, Modifiers::CTRL) };
                    typed.extend(input::key(key, with, mode).unwrap_or_default());
                }
                Event::Paste(text) if open => wanted.paste = Some(text),
                Event::Text(text) => typed.extend(input::text(&text, held.alt && has_alt)),
                Event::Ime(ImeEvent::Preedit { text, .. }) => self.composing = text,
                Event::Ime(ImeEvent::Commit(text)) => {
                    self.composing.clear();
                    typed.extend(text.into_bytes());
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    typed.extend(input::key(key, modifiers, mode).unwrap_or_default());
                }
                _ => {}
            }
        }
        if !typed.is_empty() && open {
            let mut terminal = terminal.lock();
            terminal.clear_selection();
            terminal.scroll_to_latest();
            self.blink_from = ui.input(|input| input.time);
            scene.actions.push(Action::Send(tab.connection, Input::Keys(typed)));
        }
    }

    /// Some programs want to know whether anybody is looking at them.
    fn tell_focus(&mut self, scene: &mut Scene, target: Target, focused: bool) {
        let Target { tab, terminal } = target;
        if !focused {
            // The end of it goes to whatever has the keyboard then.
            self.composing.clear();
        }
        if std::mem::replace(&mut self.had_keyboard, focused) == focused {
            return;
        }
        let wanted = terminal.lock().mode().contains(TermMode::FOCUS_IN_OUT);
        if wanted && tab.state == TabState::Open {
            let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
            scene.actions.push(Action::Send(tab.connection, Input::Keys(report.to_vec())));
        }
    }

    fn mouse(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        target: Target,
        layout: &Layout,
        response: &Response,
        wanted: &mut Wanted,
    ) {
        let Target { tab, terminal } = target;
        let mode = terminal.lock().mode();
        let modifiers = ui.input(|input| input.modifiers);
        let remote = uses_mouse(tab, mode, modifiers);
        self.wheel(ui, scene, target, layout, response, remote);
        let is_dragging = self.selecting || !self.held.is_empty();
        let link = response
            .hover_pos()
            .filter(|_| !is_dragging)
            .and_then(|at| link_at(target, layout.spot(at)));
        if let Some(link) = &link {
            draw::link(ui, layout, link);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        } else if response.hovered() && !remote {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        // A button pressed for the program must never paste on release.
        if remote && !self.selecting || !self.held.is_empty() || self.on_link.is_some() {
            if let Some(link) = self.report_mouse(ui, scene, target, layout, response, mode) {
                self.follow(ui, link);
            }
            return;
        }
        if let Some(link) = self.select(ui, scene, terminal, layout, response, link) {
            self.follow(ui, link);
        }
        // On Linux the middle button pastes what was selected last, anywhere.
        if tab.state == TabState::Open && response.contains_pointer() {
            ui.input(|input| {
                for event in &input.events {
                    if let Event::MiddleClickPaste { text, .. } = event {
                        wanted.paste = Some(text.clone());
                    }
                }
            });
        }
        self.right_here = ui.input(|input| input.pointer.secondary_down());
        if response.secondary_clicked() {
            right_click(scene, target);
        }
    }

    /// Selects text. Returns the link below the pointer if this was a click on it.
    fn select(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        terminal: &SharedTerminal,
        layout: &Layout,
        response: &Response,
        link: Option<Link>,
    ) -> Option<Link> {
        let (pressed_at, now_at, alt) = ui.input(|input| {
            let pointer = &input.pointer;
            (pointer.press_origin(), pointer.interact_pos(), input.modifiers.alt)
        });
        let mut terminal = terminal.lock();
        let (mut selected, mut clicked) = (false, None);
        if response.drag_started_by(PointerButton::Primary)
            && let Some(from) = pressed_at
        {
            let what = if alt { Select::Block } else { Select::Characters };
            terminal.select(what, layout.spot(from));
            self.selecting = true;
            self.clicked_picture = None;
        }
        if self.selecting
            && let Some(to) = now_at
        {
            extend_selection(ui, &mut terminal, layout, to);
        }
        if response.drag_stopped() {
            selected = std::mem::take(&mut self.selecting);
        } else if let Some(at) = response.interact_pointer_pos().filter(|_| response.clicked()) {
            if response.triple_clicked() || response.double_clicked() {
                let lines = response.triple_clicked();
                terminal.select(if lines { Select::Lines } else { Select::Words }, layout.spot(at));
                selected = true;
                self.clicked_picture = None;
            } else if link.is_some() {
                clicked = link;
            } else {
                terminal.clear_selection();
            }
        }
        if selected && let Some(text) = terminal.selected_text() {
            // For the middle button. It is not the clipboard, and only Linux has it.
            ui.ctx().send_cmd(OutputCommand::TextSelectionSettled(text.clone()));
            if scene.library.settings.copy_on_select {
                scene.actions.push(Action::Copy(text));
            }
        }
        clicked
    }

    /// Opens a link that was clicked, or notes that it has to be opened soon.
    fn follow(&mut self, ui: &Ui, link: Link) {
        match link.kind {
            LinkKind::Web => ui.ctx().open_url(OpenUrl::new_tab(link.url)),
            LinkKind::Picture => {
                self.clicked_picture = Some((link, ui.input(|input| input.time)));
            }
        }
    }

    /// The path of the picture that was clicked, once that was no double click.
    fn picture_to_open(&mut self, ui: &Ui, tab: &Tab) -> Option<Link> {
        self.clicked_picture.take_if(|_| tab.state != TabState::Open);
        let (_, clicked_at) = self.clicked_picture.as_ref()?;
        let (now, is_down) = ui.input(|input| (input.time, input.pointer.any_down()));
        let delay = ui.ctx().options(|options| options.input_options.max_double_click_delay);
        let left = clicked_at + delay - now;
        if left > 0.0 {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(left));
        } else if !is_down {
            return self.clicked_picture.take().map(|(link, _)| link);
        }
        None
    }

    fn wheel(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        target: Target,
        layout: &Layout,
        response: &Response,
        remote: bool,
    ) {
        let Some(at) = response.hover_pos() else { return };
        let events = ui.input(|input| input.events.clone());
        for event in events {
            let Event::MouseWheel { unit, delta, modifiers, .. } = event else { continue };
            let page = f32::from(layout.grid.lines);
            let notches = match unit {
                MouseWheelUnit::Line => delta.y,
                MouseWheelUnit::Point => delta.y / NOTCH,
                MouseWheelUnit::Page => delta.y * page / LINES_PER_NOTCH,
            };
            if modifiers.command {
                for _ in 0..whole_steps(&mut self.wheel.zoom, notches).unsigned_abs() {
                    let zoom = if notches > 0.0 { Zoom::In } else { Zoom::Out };
                    scene.actions.push(Action::Zoom(target.tab.id, zoom));
                }
                continue;
            }
            let lines = match unit {
                // A program that hears of the wheel decides itself how far it goes.
                _ if remote => notches,
                MouseWheelUnit::Point => delta.y / layout.metrics.cell.y,
                MouseWheelUnit::Line | MouseWheelUnit::Page => notches * LINES_PER_NOTCH,
            };
            self.scroll(scene, target, (layout.spot(at), modifiers), lines, remote);
        }
    }

    /// Scrolls once this makes a whole line, or tells the program about it.
    fn scroll(
        &mut self,
        scene: &mut Scene,
        Target { tab, terminal }: Target,
        (spot, modifiers): (Spot, Modifiers),
        lines: f32,
        remote: bool,
    ) {
        let lines = whole_steps(&mut self.wheel.lines, lines);
        if lines == 0 {
            return;
        }
        let mut terminal = terminal.lock();
        let mode = terminal.mode();
        let sent = if remote {
            let wheel = if lines > 0 { Mouse::WheelUp } else { Mouse::WheelDown };
            let report = input::mouse(wheel, spot.column, spot.line, modifiers, mode);
            report.map(|report| report.repeat(lines.unsigned_abs() as usize))
        } else {
            input::wheel_as_arrows(lines, mode).filter(|_| tab.state == TabState::Open)
        };
        match sent {
            Some(bytes) => scene.actions.push(Action::Send(tab.connection, Input::Keys(bytes))),
            None => terminal.scroll(lines),
        }
    }

    /// What fingers do. They have no wheel and no second button, so one that moves
    /// scrolls. One that stays selects the word below it, and more while it moves on.
    /// Returns the link that one touched.
    fn touch(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        target: Target,
        layout: &Layout,
        response: &Response,
        keys: &mut KeyRow,
    ) -> Option<Link> {
        let Target { tab, terminal } = target;
        let pointer = ui.input(|input| (input.pointer.interact_pos(), input.pointer.any_down()));
        let (Some(at), is_down) = pointer else { return None };
        let spot = layout.spot(at);
        let mode = terminal.lock().mode();
        let remote = tab.state == TabState::Open && mode.intersects(TermMode::MOUSE_MODE);
        if response.long_touched() {
            terminal.lock().select(Select::Words, spot);
            self.selecting = true;
        } else if self.selecting {
            let mut terminal = terminal.lock();
            if is_down {
                extend_selection(ui, &mut terminal, layout, at);
                return None;
            }
            self.selecting = false;
            // There is no key for it.
            if let Some(text) = terminal.selected_text() {
                scene.actions.push(Action::Copy(text));
                Notifications::push(ui.ctx(), Notification::success("Copied."));
            }
        } else if response.dragged() {
            let lines = response.drag_delta().y / layout.metrics.cell.y;
            let lines = if remote { lines / LINES_PER_NOTCH } else { lines };
            self.scroll(scene, target, (spot, Modifiers::NONE), lines, remote);
        } else if response.clicked() {
            let link = link_at(target, spot);
            if link.is_some() {
                return link;
            }
            terminal.lock().clear_selection();
            keys.opens_keyboard = true;
            let click = [Mouse::Press(Button::Left), Mouse::Release(Button::Left)];
            let reports = click
                .map(|event| input::mouse(event, spot.column, spot.line, Modifiers::NONE, mode));
            if remote {
                let sent = reports.into_iter().flatten().flatten().collect();
                scene.actions.push(Action::Send(tab.connection, Input::Keys(sent)));
            }
        }
        None
    }

    /// Passes clicks and movement to a program that asked for them. A click on a link is
    /// not for the program: it may run on a server, which has no browser to open it in. So
    /// this returns the link.
    fn report_mouse(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        target: Target,
        layout: &Layout,
        response: &Response,
        mode: TermMode,
    ) -> Option<Link> {
        let tab = target.tab;
        let events = ui.input(|input| input.events.clone());
        let last = layout.grid;
        let place = |at: Pos2| {
            let spot = layout.spot(at);
            let last = (usize::from(last.columns.max(1)) - 1, usize::from(last.lines.max(1)) - 1);
            (spot.column.min(last.0), spot.line.min(last.1))
        };
        let (mut sent, mut clicked) = (Vec::new(), None);
        for event in events {
            let (event, at, modifiers) = match event {
                Event::PointerButton { pos, button, pressed: true, modifiers } => {
                    let Some(button) = remote_button(button) else { continue };
                    if !response.contains_pointer() {
                        continue;
                    }
                    if button == Button::Right {
                        self.right_here = !modifiers.ctrl || !uses_mouse(tab, mode, modifiers);
                        if self.right_here {
                            continue;
                        }
                    }
                    let at = place(pos);
                    if button == Button::Left && self.held.is_empty() {
                        let link = link_at(target, layout.spot(pos));
                        self.on_link = link.map(|link| LinkClick { link, at, modifiers });
                        if self.on_link.is_some() {
                            continue;
                        }
                    }
                    self.held.retain(|held| *held != button);
                    self.held.push(button);
                    (Mouse::Press(button), at, modifiers)
                }
                Event::PointerButton { pos, button, pressed: false, modifiers } => {
                    let Some(button) = remote_button(button) else { continue };
                    if button == Button::Right && std::mem::take(&mut self.right_here) {
                        if response.secondary_clicked() {
                            right_click(scene, target);
                        }
                        continue;
                    }
                    if button == Button::Left
                        && let Some(click) = self.on_link.take()
                    {
                        clicked = Some(click.link);
                        continue;
                    }
                    let Some(index) = self.held.iter().position(|held| *held == button) else {
                        continue;
                    };
                    self.held.remove(index);
                    (Mouse::Release(button), place(pos), modifiers)
                }
                Event::PointerMoved(pos)
                    if response.contains_pointer() || !self.held.is_empty() =>
                {
                    let at = place(pos);
                    if self.reported == Some(at) {
                        continue;
                    }
                    if let Some(LinkClick { at: from, modifiers, .. }) =
                        self.on_link.take_if(|click| click.at != at)
                    {
                        self.held.push(Button::Left);
                        let press = Mouse::Press(Button::Left);
                        let press = input::mouse(press, from.0, from.1, modifiers, mode);
                        sent.extend(press.unwrap_or_default());
                    }
                    let button = self.held.last().copied();
                    if button.is_none() && self.right_here {
                        continue;
                    }
                    (Mouse::Move(button), at, ui.input(|input| input.modifiers))
                }
                _ => continue,
            };
            self.reported = Some(at);
            sent.extend(input::mouse(event, at.0, at.1, modifiers, mode).unwrap_or_default());
        }
        if !sent.is_empty() {
            scene.actions.push(Action::Send(tab.connection, Input::Keys(sent)));
        }
        clicked
    }

    fn scrollbar(&self, ui: &Ui, terminal: &SharedTerminal, layout: &Layout, id: Id) {
        let (scrolled, history) = terminal.lock().scroll_position();
        if history == 0 {
            return;
        }
        let track = layout.rect.with_min_x(layout.rect.right() - SCROLLBAR);
        let bar = ui.interact(track, id.with("scrollbar"), Sense::DRAG);
        let lines = f32::from(layout.grid.lines.max(1));
        let length = (track.height() * lines / (lines + history as f32)).max(24.0);
        let room = track.height() - length;
        if let Some(at) = bar.interact_pointer_pos().filter(|_| bar.dragged()) {
            let part = ((at.y - track.top() - length / 2.0) / room).clamp(0.0, 1.0);
            let target = ((1.0 - part) * history as f32).round() as i32;
            terminal.lock().scroll(target - scrolled as i32);
        }
        let top = track.bottom() - length - room * scrolled as f32 / history as f32;
        let thumb = Rect::from_min_size(pos2(track.left(), top), vec2(SCROLLBAR, length));
        draw::scrollbar(ui, thumb, bar.hovered() || bar.dragged());
    }

    /// Lets input methods for Chinese, Japanese and others work at the cursor.
    fn input_method(&self, ui: &Ui, layout: &Layout, screen: &crate::terminal::Screen, id: Id) {
        if !ui.memory(|memory| memory.owns_ime_events(id)) {
            return;
        }
        let at = screen.cursor.map_or(layout.origin, |it| layout.cell(it.column, it.line));
        if !self.composing.is_empty() {
            draw::composing(ui, layout, at, &self.composing);
        }
        ui.output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                purpose: IMEPurpose::Terminal,
                rect: layout.rect,
                cursor_rect: Rect::from_min_size(at, layout.metrics.cell),
                should_interrupt_composition: false,
            });
        });
    }
}

/// What a click there opens.
fn link_at(Target { tab, terminal }: Target, spot: Spot) -> Option<Link> {
    let fields = &tab.session.fields;
    let has_pictures = tab.state == TabState::Open
        && (fields.protocol == Protocol::Local || fields.offers_files());
    let link = terminal.lock().link_at(spot.column, spot.line)?;
    (link.kind == LinkKind::Web || has_pictures).then_some(link)
}

/// Gives the terminal as many cells as fit, and tells the connection.
pub(super) fn fit(ui: &Ui, scene: &mut Scene, target: Target, pane: Rect) -> Layout {
    let Target { tab, terminal } = target;
    let size = theme::terminal_size(&scene.library.settings, tab.zoom);
    let layout = Layout::new(ui.ctx(), pane, size);
    let pixels = layout.metrics.cell * ui.ctx().pixels_per_point();
    let cell = (pixels.x.round() as u16, pixels.y.round() as u16);
    if terminal.lock().resize(layout.grid, cell) && tab.state.is_live() {
        scene.actions.push(Action::Send(tab.connection, Input::Resized));
    }
    layout
}

pub fn toggle_fullscreen(ctx: &Context) {
    let full = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
}

/// Selects up to there. Past the edge, that goes on through the scrollback.
fn extend_selection(ui: &Ui, terminal: &mut Terminal, layout: &Layout, to: Pos2) {
    let above = to.y < layout.origin.y;
    if above || to.y > layout.rect.bottom() {
        terminal.scroll(if above { 1 } else { -1 });
        ui.ctx().request_repaint();
    }
    terminal.extend_selection(layout.spot(to));
}

/// Adds to what has been collected and takes the whole steps out of it.
fn whole_steps(collected: &mut f32, more: f32) -> i32 {
    // Turning around starts over, or the first step back would be lost.
    if collected.signum() != more.signum() {
        *collected = 0.0;
    }
    *collected += more;
    let steps = collected.trunc();
    *collected -= steps;
    steps as i32
}

/// Shift takes the mouse back from a program that uses it.
fn uses_mouse(tab: &Tab, mode: TermMode, modifiers: Modifiers) -> bool {
    tab.state == TabState::Open && mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift
}

fn right_click(scene: &mut Scene, Target { tab, terminal }: Target) {
    let mut terminal = terminal.lock();
    if let Some(text) = terminal.selected_text() {
        terminal.clear_selection();
        scene.actions.push(Action::Copy(text));
    } else {
        scene.actions.push(Action::ReadClipboard(tab.connection));
    }
}

fn remote_button(button: PointerButton) -> Option<Button> {
    match button {
        PointerButton::Primary => Some(Button::Left),
        PointerButton::Middle => Some(Button::Middle),
        PointerButton::Secondary => Some(Button::Right),
        PointerButton::Extra1 | PointerButton::Extra2 => None,
    }
}

/// The terminal's typeface.
fn font(bold: bool, size: f32) -> FontId {
    FontId::new(size, theme::terminal_font(bold))
}
