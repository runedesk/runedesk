//! A remote desktop in a pane: its picture, and what the keyboard and the mouse do
//! on it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Color32, ColorImage, Context, CursorIcon, Event, EventFilter, Id, ImeEvent, Key, Modifiers,
    MouseWheelUnit, PointerButton, Pos2, Rect, Response, Role, Sense, TextureHandle,
    TextureOptions, Ui, Vec2, WidgetInfo, vec2,
};
use fastframe_ui::{Menu, MenuItem};

use super::icons::Icon;
use super::keys::{self, Command};
use super::phone::{self, KeyRow};
use super::terminal::toggle_fullscreen;
use super::{Action, Scene, widgets};
use crate::platform::keyboard::{RawKey, scancode_in_english};
use crate::rdp::{MouseButton, MousePosition, Operation, Scancode, Signal, WheelRotations};
use crate::runtime::Input;
use crate::screen::{Change, Clip, Layout, Pointer, ScreenSize, SharedScreen};
use crate::vault::Secret;
use crate::workspace::{ConnectionId, Tab, TabId, TabState};

/// How far the wheel goes in one notch, as Windows counts.
const NOTCH: f32 = 120.0;
/// How far a touchpad has to move to count as one notch, in points.
const TOUCHPAD_NOTCH: f32 = 40.0;
const NOTCHES_PER_PAGE: f32 = 10.0;
/// The protocol has room for no more than this at once.
const LARGEST_TURN: f32 = 240.0;
/// How long after someone has left a desktop the text that they copied there may
/// still arrive. Later it would only replace what they copied here since.
const ARRIVES_WITHIN: Duration = Duration::from_secs(2);
/// Smooth, because a desktop that is larger than its pane is drawn smaller.
const PICTURE: TextureOptions = TextureOptions::LINEAR;

const CTRL_KEYS: [u16; 2] = [0x1D, 0xE01D];
const ALT_KEYS: [u16; 2] = [0x38, 0xE038];
const SHIFT_KEYS: [u16; 2] = [0x2A, 0x36];
const DELETE: Scancode = Scancode::from_u16(0xE053);

/// Keys that this computer may keep for itself, by the name on their menu item.
const COMBINATIONS: [(&str, &[u16], Option<Command>); 4] = [
    ("Ctrl+Alt+Del", &[0x1D, 0x38, 0xE053], Some(Command::CtrlAltDel)),
    ("Windows key", &[0xE05B], None),
    ("Alt+Tab", &[0x38, 0x0F], None),
    ("Alt+F4", &[0x38, 0x3E], None),
];

/// The tab a remote desktop belongs to, and the desktop.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub tab: &'a Tab,
    pub screen: &'a SharedScreen,
}

/// What a pane remembers about its remote desktop between two frames.
#[derive(Default)]
pub struct View {
    /// The picture on the graphics card, and the connection that it comes from.
    picture: Option<(ConnectionId, TextureHandle)>,
    /// What the server wants the mouse to look like.
    pointer: Option<(Arc<ColorImage>, TextureHandle)>,
    /// The buttons that the server knows are down.
    held: Vec<MouseButton>,
    /// Movement that was too small to pass on.
    wheel: Vec2,
    /// How far down the picture the last touch was, from 0 to 1.
    touched: f32,
    /// The scan codes that are down, and those whose release is not for the server.
    down: Vec<u16>,
    kept: Vec<u16>,
    /// Whether the desktop was meant to have the keyboard, and had it.
    ready: bool,
    had_keyboard: bool,
    /// When it last lost the keyboard.
    left: Option<Instant>,
    /// What is on the clipboard here, as this connection knows it.
    copied: Option<(ConnectionId, Clip)>,
}

/// Where the desktop is in the window.
#[derive(Clone, Copy)]
struct Place {
    size: ScreenSize,
    rect: Rect,
}

impl Place {
    fn position(self, at: Pos2) -> MousePosition {
        let (x, y) = self.size.pixel_at(at, self.rect);
        MousePosition { x, y }
    }
}

fn id(tab: TabId) -> Id {
    Id::unique("desktop").with(tab)
}

/// Tells the connection how much room there is.
pub fn measure(ui: &Ui, scene: &mut Scene, target: Target, area: Rect) {
    let Target { tab, screen } = target;
    let pixels_per_point = ui.ctx().pixels_per_point();
    let largest = ui.input(|input| input.max_texture_side) as f32;
    let pixels = (area.size() * pixels_per_point).round().min(Vec2::splat(largest));
    let Some(size) = ScreenSize::filling(pixels) else { return };
    let scale = Layout::scale(pixels_per_point, tab.zoom);
    if screen.lock().want(Layout { size, scale }) && tab.state.is_live() {
        scene.actions.push(Action::Send(tab.connection, Input::Resized));
    }
}

/// The button that sends keys which the keyboard here cannot. Returns whether its menu
/// is open.
pub fn send_keys_button(ui: &mut Ui, scene: &mut Scene, tab: &Tab) -> bool {
    let button = widgets::icon_button(ui, Icon::Keyboard, "Send keys", None);
    Menu::new().show(&button, |menu| send_keys(menu, scene, tab)).is_some()
}

pub fn send_keys(menu: &mut fastframe_ui::MenuUi<'_>, scene: &mut Scene, tab: &Tab) {
    for (name, scancodes, command) in COMBINATIONS {
        let mut item = MenuItem::new(name);
        if let Some(shortcut) = command.and_then(keys::desktop_shortcut) {
            item = item.shortcut(shortcut);
        }
        if menu.add(item).clicked() && scene.front().is_some_and(|front| front.id == tab.id) {
            send(scene, tab, Signal::Do(chord(scancodes)));
        }
    }
}

impl View {
    /// Draws the desktop in the rest of the pane. `keyboard` is whether it may have
    /// the keyboard and the mouse, because nothing is open above it. Returns whether
    /// someone wants to get to the buttons of this window instead.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        target: Target,
        keyboard: bool,
        keys: &mut KeyRow,
    ) -> bool {
        let Target { tab, screen } = target;
        let Some(size) = screen.lock().size() else { return false };
        let largest = ui.input(|input| input.max_texture_side);
        if usize::from(size.width.max(size.height)) > largest {
            self.leave(scene, target);
            // The next one may fit.
            screen.lock().show_again();
            too_large(ui, size);
            return false;
        }
        let area = ui.available_rect_before_wrap();
        let id = id(tab.id);
        let response = ui.interact(area, id, Sense::click_and_drag());
        self.upload(ui.ctx(), target);
        ui.painter().rect_filled(area, 0.0, Color32::BLACK);
        let rect = if phone::is_typing(ui.ctx()) {
            self.place_above_keyboard(size, area, ui.ctx().pixels_per_point())
        } else {
            size.place(area, ui.ctx().pixels_per_point())
        };
        let place = Place { size, rect };
        if let Some((_, picture)) = &self.picture {
            let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter().with_clip_rect(area).image(picture.id(), rect, whole, Color32::WHITE);
        }

        let focused = self.settle_keyboard(ui, scene, tab, &response, keyboard);
        let mut done = Vec::new();
        let mut commands = Vec::new();
        self.input(ui, scene, place, &response, focused, (&mut done, &mut commands));
        if focused && scene.is_phone {
            self.touch(ui, place, &response, &mut done);
            type_on_screen(keys.complete(ui.input(|input| input.events.clone())), &mut done);
            if keys.opens_keyboard {
                phone::ask_for_keyboard(ui, area);
            }
        }
        if focused && response.contains_pointer() {
            self.show_pointer(ui, screen, place);
        }
        if !done.is_empty() {
            send(scene, tab, Signal::Do(done));
        }
        if commands.contains(&Command::Fullscreen) {
            toggle_fullscreen(ui.ctx());
        }
        response.widget_info(|| {
            let name = format!("Remote desktop, {}", tab.session.fields.name);
            WidgetInfo::labeled(Role::Canvas, true, name)
        });
        ui.advance_cursor_after_rect(area);
        commands.contains(&Command::LeaveDesktop)
    }

    /// The picture keeps its width while a keyboard covers the lower part of the pane.
    /// What someone touched last stays in sight.
    fn place_above_keyboard(&self, size: ScreenSize, area: Rect, pixels_per_point: f32) -> Rect {
        let needed = area.width() * f32::from(size.height) / f32::from(size.width);
        let whole = area.with_max_y(area.top() + needed.max(area.height()));
        let picture = size.place(whole, pixels_per_point);
        let hidden = whole.height() - area.height();
        let above = (self.touched * whole.height() - area.height() / 2.0).clamp(0.0, hidden);
        picture.translate(vec2(0.0, -above))
    }

    /// The new window does not know who had the keyboard in the old one.
    pub fn moved(&mut self) {
        self.ready = false;
    }

    /// The desktop is out of sight, or something else took its place.
    pub fn leave(&mut self, scene: &mut Scene, target: Target) {
        self.ready = false;
        self.pointer = None;
        if self.picture.take().is_some() {
            target.screen.lock().show_again();
        }
        self.let_go(scene, target.tab);
    }

    /// Puts what was copied over there on the clipboard here, unless nobody is there.
    pub fn copied_there(
        &mut self,
        ctx: &Context,
        now: Instant,
        connection: ConnectionId,
        clip: Clip,
    ) {
        let left_just_now =
            self.left.is_some_and(|left| now.duration_since(left) <= ARRIVES_WITHIN);
        if !self.had_keyboard && !left_just_now {
            return;
        }
        let as_read_later = match clip {
            Clip::Text(text) => {
                let with_short_ends = text.expose().replace("\r\n", "\n");
                let here = if cfg!(windows) { text.expose() } else { &with_short_ends };
                ctx.copy_text(here.to_owned());
                Clip::Text(Secret::new(with_short_ends))
            }
            Clip::Picture(picture) => {
                ctx.copy_image(ColorImage::clone(&picture));
                Clip::Picture(picture)
            }
        };
        self.copied = Some((connection, as_read_later));
    }

    /// What the server should hear about the clipboard here, if that is new to this
    /// connection. Also if there is none any more, because password
    /// managers take passwords away again.
    pub fn copied_here(&mut self, connection: ConnectionId, clip: Option<Clip>) -> Option<Signal> {
        if !self.had_keyboard {
            return None;
        }
        let last = self.copied.take().filter(|(owner, _)| *owner == connection);
        let is_new = last.map(|(_, clip)| clip) != clip;
        self.copied = clip.clone().map(|clip| (connection, clip));
        is_new.then_some(Signal::Copied(clip))
    }

    /// Returns whether the desktop has the keyboard, and so the mouse.
    fn settle_keyboard(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        tab: &Tab,
        response: &Response,
        keyboard: bool,
    ) -> bool {
        let arrived = !std::mem::replace(&mut self.ready, keyboard);
        let is_wanted = arrived
            || response.is_pointer_button_down_on()
            || ui.memory(|memory| memory.focused().is_none());
        if !keyboard {
            response.surrender_focus();
        } else if is_wanted {
            response.request_focus();
        }
        let focused = keyboard && response.has_focus() && ui.input(|input| input.focused);
        if focused {
            let all = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, all));
            scene.on_desktop = Some(tab.id);
            if !std::mem::replace(&mut self.had_keyboard, true) {
                self.arrive(scene, tab);
            }
        } else {
            self.let_go(scene, tab);
        }
        focused
    }

    /// Has both computers agree on what the keyboard does and what can be pasted.
    fn arrive(&self, scene: &mut Scene, tab: &Tab) {
        if let Some(locks) = (scene.lock_keys)() {
            send(scene, tab, Signal::Locks(locks));
        }
        if tab.session.fields.shares_clipboard() {
            scene.actions.push(Action::ReadClipboard(tab.connection));
        }
    }

    /// Nothing may stay pressed over there while the keyboard is somewhere else.
    pub fn let_go(&mut self, scene: &mut Scene, tab: &Tab) {
        self.held.clear();
        self.down.clear();
        self.kept.clear();
        self.wheel = Vec2::ZERO;
        if std::mem::take(&mut self.had_keyboard) {
            self.left = Some(scene.instant);
            send(scene, tab, Signal::Release);
        }
    }

    fn upload(&mut self, ctx: &Context, Target { tab, screen }: Target) {
        let mut screen = screen.lock();
        if self.picture.as_ref().is_none_or(|(owner, _)| *owner != tab.connection) {
            self.picture = None;
            screen.show_again();
        }
        match (screen.take_change(), &mut self.picture) {
            (None, _) => {}
            (Some(Change::Part(at, part)), Some((_, picture))) => {
                picture.set_partial(at, part, PICTURE);
            }
            (Some(Change::All(image)), Some((_, picture))) => picture.set(image, PICTURE),
            (Some(Change::All(image) | Change::Part(_, image)), slot @ None) => {
                let picture = ctx.load_texture("remote desktop", image, PICTURE);
                *slot = Some((tab.connection, picture));
            }
        }
    }

    /// Turns what happened since the last frame into what the server should hear, in
    /// the same order.
    fn input(
        &mut self,
        ui: &Ui,
        scene: &mut Scene,
        place: Place,
        response: &Response,
        focused: bool,
        (done, commands): (&mut Vec<Operation>, &mut Vec<Command>),
    ) {
        if !focused {
            return;
        }
        let is_over = response.contains_pointer();
        let mut keys = std::mem::take(&mut scene.raw_keys).into_iter().peekable();
        let mut clicks = 0;
        for event in ui.input(|input| input.events.clone()) {
            if matches!(event, Event::PointerButton { .. } | Event::MouseWheel { .. }) {
                while let Some(key) = keys.next_if(|key| key.after <= clicks) {
                    self.key(key, done, commands);
                }
                clicks += 1;
            }
            if !scene.is_phone {
                self.mouse(&event, place, is_over, done);
            }
        }
        for key in keys {
            self.key(key, done, commands);
        }
    }

    fn key(&mut self, key: RawKey, done: &mut Vec<Operation>, commands: &mut Vec<Command>) {
        let RawKey { scancode, pressed, .. } = key;
        self.down.retain(|down| *down != scancode);
        if !pressed {
            if self.kept.contains(&scancode) {
                self.kept.retain(|kept| *kept != scancode);
            } else {
                done.push(Operation::KeyReleased(Scancode::from_u16(scancode)));
            }
            return;
        }
        let command = keys::on_a_desktop(self.modifiers(), scancode);
        self.down.push(scancode);
        let Some(command) = command else {
            done.push(Operation::KeyPressed(Scancode::from_u16(scancode)));
            return;
        };
        if !self.kept.contains(&scancode) {
            self.kept.push(scancode);
            if command == Command::CtrlAltDel {
                // The other two are down already.
                done.extend([Operation::KeyPressed(DELETE), Operation::KeyReleased(DELETE)]);
            }
            commands.push(command);
        }
    }

    fn modifiers(&self) -> Modifiers {
        let held = |keys: [u16; 2]| keys.iter().any(|key| self.down.contains(key));
        let ctrl = held(CTRL_KEYS);
        Modifiers {
            alt: held(ALT_KEYS),
            ctrl,
            shift: held(SHIFT_KEYS),
            mac_cmd: false,
            command: ctrl,
        }
    }

    fn mouse(&mut self, event: &Event, place: Place, is_over: bool, done: &mut Vec<Operation>) {
        match *event {
            Event::PointerMoved(at)
                if is_over && place.rect.contains(at) || !self.held.is_empty() =>
            {
                move_to(done, place.position(at));
            }
            Event::PointerButton { pos, button, pressed, .. } => {
                let button = remote_button(button);
                let known = self.held.contains(&button);
                let starts = pressed && is_over && place.rect.contains(pos);
                if !starts && !(known && !pressed) {
                    return;
                }
                self.held.retain(|held| *held != button);
                self.held.extend(pressed.then_some(button));
                move_to(done, place.position(pos));
                done.push(if pressed {
                    Operation::MouseButtonPressed(button)
                } else {
                    Operation::MouseButtonReleased(button)
                });
            }
            Event::MouseWheel { unit, delta, .. } if is_over => {
                let notches = match unit {
                    MouseWheelUnit::Line => delta,
                    MouseWheelUnit::Point => delta / TOUCHPAD_NOTCH,
                    MouseWheelUnit::Page => delta * NOTCHES_PER_PAGE,
                };
                self.turn_wheel(notches, done);
            }
            _ => {}
        }
    }

    fn turn_wheel(&mut self, notches: Vec2, done: &mut Vec<Operation>) {
        // Here the content goes to the right, and over there the view does.
        self.wheel += vec2(-notches.x, notches.y) * NOTCH;
        turn(&mut self.wheel.y, true, done);
        turn(&mut self.wheel.x, false, done);
    }

    /// What fingers do. A touch is a click and a long one is a click with the right
    /// button. One finger that moves holds the left button, and two turn the wheel.
    fn touch(&mut self, ui: &Ui, place: Place, response: &Response, done: &mut Vec<Operation>) {
        let (at, from, fingers) = ui.input(|input| {
            (input.pointer.interact_pos(), input.pointer.press_origin(), input.multi_touch())
        });
        let Some(at) = at else { return };
        let left = MouseButton::Left;
        let is_holding = self.held.contains(&left);
        if response.long_touched() || response.clicked() {
            let button = if response.long_touched() { MouseButton::Right } else { left };
            move_to(done, place.position(at));
            done.push(Operation::MouseButtonPressed(button));
            done.push(Operation::MouseButtonReleased(button));
        } else if let Some(fingers) = fingers.filter(|_| !is_holding) {
            self.turn_wheel(fingers.translation_delta / TOUCHPAD_NOTCH, done);
        } else if let Some(from) = from.filter(|_| response.drag_started()) {
            self.held.push(left);
            move_to(done, place.position(from));
            done.push(Operation::MouseButtonPressed(left));
            move_to(done, place.position(at));
        } else if is_holding {
            move_to(done, place.position(at));
            if !response.dragged() {
                self.held.clear();
                done.push(Operation::MouseButtonReleased(left));
            }
        } else {
            return;
        }
        self.touched = ((at.y - place.rect.top()) / place.rect.height()).clamp(0.0, 1.0);
    }

    fn show_pointer(&mut self, ui: &Ui, screen: &SharedScreen, place: Place) {
        let pointer = screen.lock().pointer().clone();
        let icon = match &pointer {
            Pointer::Default => CursorIcon::Default,
            Pointer::Hidden | Pointer::Picture { .. } => CursorIcon::None,
        };
        ui.ctx().set_cursor_icon(icon);
        let Pointer::Picture { image, tip } = pointer else { return };
        let Some(at) = ui.input(|input| input.pointer.hover_pos()) else { return };
        if self.pointer.as_ref().is_none_or(|(shown, _)| !Arc::ptr_eq(shown, &image)) {
            let options = TextureOptions::LINEAR;
            let texture = ui.ctx().load_texture("remote pointer", image.clone(), options);
            self.pointer = Some((image, texture));
        }
        let Some((_, texture)) = &self.pointer else { return };
        // As large as everything else on the desktop.
        let scale = place.rect.width() / f32::from(place.size.width);
        let tip = vec2(tip[0].into(), tip[1].into());
        let rect = Rect::from_min_size(at - tip * scale, texture.resolution_vec2() * scale);
        let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter().image(texture.id(), rect, whole, Color32::WHITE);
    }
}

/// Keys that go down one after the other, and up again.
fn chord(scancodes: &[u16]) -> Vec<Operation> {
    let down = scancodes.iter().map(|key| Scancode::from_u16(*key));
    let up = down.clone().rev().map(Operation::KeyReleased);
    down.map(Operation::KeyPressed).chain(up).collect()
}

/// Passes on what comes from a keyboard on the screen. It knows letters and not keys.
fn type_on_screen(events: Vec<Event>, done: &mut Vec<Operation>) {
    let press = |key: Key, held: Modifiers| {
        let key = scancode_in_english(key)?;
        let held = [(held.ctrl, CTRL_KEYS), (held.alt, ALT_KEYS), (held.shift, SHIFT_KEYS)];
        let held = held.into_iter().filter(|(is_held, _)| *is_held).map(|(_, keys)| keys[0]);
        Some(chord(&held.chain([key]).collect::<Vec<_>>()))
    };
    let mut held = Modifiers::NONE;
    for event in events {
        match event {
            Event::ModifiersChanged(modifiers) => held = modifiers,
            Event::Key { key, pressed: true, modifiers, .. } => {
                done.extend(press(key, modifiers).unwrap_or_default());
            }
            Event::Text(text) | Event::Ime(ImeEvent::Commit(text)) => {
                let key = Key::from_name(&text.to_uppercase()).filter(|_| held.any());
                done.extend(key.and_then(|key| press(key, held)).unwrap_or_else(|| {
                    let letters = text.chars().flat_map(|letter| {
                        [
                            Operation::UnicodeKeyPressed(letter),
                            Operation::UnicodeKeyReleased(letter),
                        ]
                    });
                    letters.collect()
                }));
            }
            _ => {}
        }
    }
}

/// Only a session with a size of its own can get here, on an old computer.
fn too_large(ui: &mut Ui, size: ScreenSize) {
    let ScreenSize { width, height } = size;
    widgets::message(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        widgets::heading(ui, "This desktop is too large to show");
        let reason = "That is more than the graphics of this computer can draw. Choose a \
                      smaller desktop size for this session.";
        widgets::note(ui, format!("It has {width} × {height} pixels. {reason}"));
    });
}

fn send(scene: &mut Scene, tab: &Tab, signal: Signal) {
    if tab.state == TabState::Open {
        scene.actions.push(Action::Send(tab.connection, Input::Desktop(signal)));
    }
}

/// Only the last of several movements in a row counts.
fn move_to(done: &mut Vec<Operation>, position: MousePosition) {
    done.pop_if(|last| matches!(last, Operation::MouseMove(_)));
    done.push(Operation::MouseMove(position));
}

/// Passes on the whole part of what the wheel has turned.
fn turn(collected: &mut f32, is_vertical: bool, done: &mut Vec<Operation>) {
    let mut units = collected.trunc();
    *collected -= units;
    while units != 0.0 {
        let step = units.clamp(-LARGEST_TURN, LARGEST_TURN);
        let rotation_units = step as i16;
        done.push(Operation::WheelRotations(WheelRotations { is_vertical, rotation_units }));
        units -= step;
    }
}

fn remote_button(button: PointerButton) -> MouseButton {
    match button {
        PointerButton::Primary => MouseButton::Left,
        PointerButton::Middle => MouseButton::Middle,
        PointerButton::Secondary => MouseButton::Right,
        PointerButton::Extra1 => MouseButton::X1,
        PointerButton::Extra2 => MouseButton::X2,
    }
}
