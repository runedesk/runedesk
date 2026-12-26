//! What is different on phones and tablets, which people touch: less room, and a keyboard
//! on the screen that lacks some keys.

use egui::os::OperatingSystem;
use egui::output::IMEOutput;
use egui::{
    Align, Context, Event, IMEPurpose, Key, Layout, Modifiers, Plugin, Popup, Pos2, RawInput, Rect,
    ScrollArea, TextEdit, TouchDeviceId, TouchId, TouchPhase, Ui, ViewportCommand, vec2,
};
use fastframe_ui::{Button, tokens};

use super::icons::Icon;
use super::widgets;

/// Below this, there is only room for one thing beside another.
const NARROW: f32 = 600.0;
/// Nothing but a keyboard covers that much at the bottom of a screen.
const KEYBOARD: f32 = 120.0;
/// How high the row of keys is.
pub const ROW: f32 = 40.0;
/// How far beside a button a finger still means it, in points.
const FINGER: f32 = 12.0;

/// What the row has after its first keys. More of them are there for whoever scrolls.
const CAPS: [(&str, Cap); 28] = [
    ("←", Cap::Key(Key::ArrowLeft)),
    ("↓", Cap::Key(Key::ArrowDown)),
    ("↑", Cap::Key(Key::ArrowUp)),
    ("→", Cap::Key(Key::ArrowRight)),
    ("/", Cap::Text),
    ("|", Cap::Text),
    ("-", Cap::Text),
    ("~", Cap::Text),
    ("Home", Cap::Key(Key::Home)),
    ("End", Cap::Key(Key::End)),
    ("PgUp", Cap::Key(Key::PageUp)),
    ("PgDn", Cap::Key(Key::PageDown)),
    ("Ins", Cap::Key(Key::Insert)),
    ("Del", Cap::Key(Key::Delete)),
    ("\\", Cap::Text),
    ("`", Cap::Text),
    ("F1", Cap::Key(Key::F1)),
    ("F2", Cap::Key(Key::F2)),
    ("F3", Cap::Key(Key::F3)),
    ("F4", Cap::Key(Key::F4)),
    ("F5", Cap::Key(Key::F5)),
    ("F6", Cap::Key(Key::F6)),
    ("F7", Cap::Key(Key::F7)),
    ("F8", Cap::Key(Key::F8)),
    ("F9", Cap::Key(Key::F9)),
    ("F10", Cap::Key(Key::F10)),
    ("F11", Cap::Key(Key::F11)),
    ("F12", Cap::Key(Key::F12)),
];

#[derive(Clone, Copy)]
enum Cap {
    Key(Key),
    /// It types what it says.
    Text,
}

pub fn is_phone(ctx: &Context) -> bool {
    matches!(ctx.os(), OperatingSystem::Android | OperatingSystem::IOS)
}

pub fn is_narrow(ctx: &Context) -> bool {
    ctx.content_rect().width() < NARROW
}

/// Whether the keyboard covers a part of the screen.
pub fn is_typing(ctx: &Context) -> bool {
    ctx.input(|input| input.safe_area_insets().0.bottom) > KEYBOARD
}

/// Has the phone show its keyboard, or not hide it, for what is in this area.
pub fn ask_for_keyboard(ui: &Ui, area: Rect) {
    ui.output_mut(|output| {
        output.ime = Some(IMEOutput {
            purpose: IMEPurpose::Terminal,
            rect: area,
            cursor_rect: area,
            should_interrupt_composition: false,
        });
    });
}

/// Keeps the keyboard for the text field that someone types in, and moves the field into view
/// when the keyboard takes the place where it was. For the end of a form that scrolls. egui
/// says nothing of a field that nobody can see, so the phone would hide the keyboard again.
pub fn follow_field(ui: &Ui) {
    let height = ui.clip_rect().height();
    let before = ui.data_mut(|data| {
        let last = data.get_temp_mut_or(ui.scope_id().with("height"), height);
        std::mem::replace(last, height)
    });
    if !is_typing(ui.ctx()) {
        return;
    }
    let field = ui
        .memory(|memory| memory.focused())
        .filter(|id| TextEdit::load_state(ui.ctx(), *id).is_some())
        .and_then(|id| ui.ctx().read_response(id))
        .filter(|field| field.layer_id == ui.layer_id());
    let Some(field) = field else { return };
    if height < before {
        // Its text is only the middle of it.
        ui.scroll_to_rect(field.rect.expand(FINGER), None);
    }
    if ui.output(|output| output.ime.is_none()) {
        ask_for_keyboard(ui, field.rect);
    }
}

/// Fingers are less exact than a mouse, and do not stay still during a long touch.
pub fn expect_fingers(ctx: &Context) {
    ctx.all_styles_mut(|style| style.interaction.interact_radius = FINGER);
    ctx.options_mut(|options| options.input_options.max_click_dist = FINGER);
    ctx.add_plugin(TouchScreen::default());
}

/// Has egui know that there is one. It would only notice with the first touch, which could
/// not scroll anything then.
#[derive(Default)]
struct TouchScreen {
    is_known: bool,
}

impl Plugin for TouchScreen {
    fn debug_name(&self) -> &'static str {
        "touch screen"
    }

    fn input_hook(&mut self, _: &Context, input: &mut RawInput) {
        if !std::mem::replace(&mut self.is_known, true) {
            input.events.push(Event::Touch {
                device_id: TouchDeviceId(0),
                id: TouchId(0),
                phase: TouchPhase::Cancel,
                pos: Pos2::ZERO,
                force: None,
            });
        }
    }
}

/// Whether someone wants to go back from this screen. If something is open above it, the
/// button closes that instead.
pub fn goes_back(ctx: &Context, is_open: bool) -> bool {
    if !ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::BrowserBack)) {
        return false;
    }
    if Popup::is_any_open(ctx) {
        Popup::close_all(ctx);
        return false;
    }
    if is_open {
        ctx.input_mut(|input| input.events.push(press(Key::Escape)));
    }
    !is_open
}

/// Shows whatever was on the screen before RuneDesk, which goes on behind it.
pub fn leave(ctx: &Context) {
    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
}

/// The keys that the keyboard of a phone lacks. Nobody can press any while it is not shown.
#[derive(Default)]
pub struct KeyRow {
    /// They count for the next key, because nobody can hold one key and type another.
    ctrl: bool,
    alt: bool,
    pressed: Vec<Event>,
    /// Whether the session wants the keyboard of the phone to be there.
    pub opens_keyboard: bool,
}

impl KeyRow {
    pub fn new(opens_keyboard: bool) -> Self {
        Self { opens_keyboard, ..Self::default() }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        // Nobody took them, so they were for something that is gone.
        self.pressed.clear();
        let theme = tokens(ui.ctx());
        let frame = egui::Frame::new()
            .fill(theme.sidebar.background)
            .inner_margin(egui::Margin::symmetric(6, 0));
        let panel = egui::Panel::bottom("keys").exact_size(ROW).frame(frame);
        panel.show_separator_line(false).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let name = if self.opens_keyboard { "Hide the keyboard" } else { "Keyboard" };
                let icon = widgets::icon(ui, Icon::Keyboard);
                let keyboard = Button::icon_only(icon)
                    .small()
                    .accessibility_label(name)
                    .selected(self.opens_keyboard);
                if ui.add(keyboard).clicked() {
                    self.opens_keyboard = !self.opens_keyboard;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| self.caps(ui));
                });
            });
        });
    }

    fn caps(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
            for (name, key) in [("Esc", Key::Escape), ("Tab", Key::Tab)] {
                if cap(ui, name, false) {
                    self.pressed.push(press(key));
                }
            }
            for (name, held) in [("Ctrl", &mut self.ctrl), ("Alt", &mut self.alt)] {
                *held ^= cap(ui, name, *held);
            }
            if cap(ui, "Paste", false) {
                ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            for (name, does) in CAPS {
                if cap(ui, name, false) {
                    self.pressed.push(match does {
                        Cap::Key(key) => press(key),
                        Cap::Text => Event::Text(name.to_owned()),
                    });
                }
            }
        });
    }

    /// Adds what someone pressed in the row to what they typed, and has Ctrl and Alt count
    /// for the first of it.
    pub fn complete(&mut self, mut events: Vec<Event>) -> Vec<Event> {
        events.append(&mut self.pressed);
        if !self.ctrl && !self.alt {
            return events;
        }
        let held =
            Modifiers { ctrl: self.ctrl, command: self.ctrl, alt: self.alt, ..Modifiers::NONE };
        let is_typed =
            |event: &Event| matches!(event, Event::Text(_) | Event::Key { pressed: true, .. });
        if let Some(at) = events.iter().position(is_typed) {
            (self.ctrl, self.alt) = (false, false);
            // A real keyboard says which key it was, and then what it typed.
            if let (Event::Key { key, .. }, Some(Event::Text(text))) =
                (&events[at], events.get(at + 1))
                && Key::from_name(&text.to_uppercase()) == Some(*key)
            {
                events.remove(at);
            }
            let event = with_modifiers(events.remove(at), held);
            events.splice(at..at, event);
        }
        events
    }
}

fn cap(ui: &mut Ui, name: &str, is_held: bool) -> bool {
    let button = Button::ghost(name).small().selected(is_held).min_width(34.0);
    ui.add(button).clicked()
}

fn press(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

/// The same as if someone held these keys on a real keyboard.
fn with_modifiers(event: Event, held: Modifiers) -> Vec<Event> {
    match event {
        Event::Text(text) if held.ctrl => match Key::from_name(&text.to_uppercase()) {
            Some(key) => vec![with_held(press(key), held)],
            // It has no key, so Ctrl means nothing with it.
            None => vec![Event::Text(text)],
        },
        // Alt together with a letter still types it.
        Event::Text(text) => vec![
            Event::ModifiersChanged(held),
            Event::Text(text),
            Event::ModifiersChanged(Modifiers::NONE),
        ],
        event => vec![with_held(event, held)],
    }
}

fn with_held(mut event: Event, held: Modifiers) -> Event {
    if let Event::Key { modifiers, .. } = &mut event {
        *modifiers = modifiers.plus(held);
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Vec<Event> {
        vec![Event::Text(text.to_owned())]
    }

    fn held(ctrl: bool, alt: bool) -> KeyRow {
        KeyRow { ctrl, alt, ..KeyRow::default() }
    }

    #[test]
    fn ctrl_counts_for_one_key_and_no_more() {
        let mut row = held(true, false);
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        assert_eq!(row.complete(Vec::new()), [], "it waits for a key");
        assert_eq!(row.complete(typed("c")), [with_held(press(Key::C), ctrl)]);
        assert_eq!(row.complete(typed("c")), typed("c"));
    }

    #[test]
    fn a_letter_from_a_real_keyboard_counts_once() {
        let typed = || vec![press(Key::C), Event::Text("c".to_owned())];
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        assert_eq!(held(true, false).complete(typed()), [with_held(press(Key::C), ctrl)]);
        let alt = held(false, true).complete(typed());
        assert_eq!(alt, held(false, true).complete(vec![Event::Text("c".to_owned())]));
        // They are two when one is no letter.
        let two =
            held(true, false).complete(vec![press(Key::ArrowUp), Event::Text("c".to_owned())]);
        assert_eq!(two, [with_held(press(Key::ArrowUp), ctrl), Event::Text("c".to_owned())]);
    }

    #[test]
    fn alt_still_types_the_letter() {
        let alt = Modifiers { alt: true, ..Modifiers::NONE };
        let expected = [
            Event::ModifiersChanged(alt),
            Event::Text("ñ".to_owned()),
            Event::ModifiersChanged(Modifiers::NONE),
        ];
        assert_eq!(held(false, true).complete(typed("ñ")), expected);
    }

    #[test]
    fn both_count_for_the_keys_of_the_row_too() {
        let mut row = held(true, true);
        row.pressed.push(press(Key::ArrowLeft));
        let [Event::Key { key: Key::ArrowLeft, modifiers, .. }] = row.complete(Vec::new())[..]
        else {
            panic!("the arrow is gone");
        };
        assert!(modifiers.ctrl && modifiers.alt && !modifiers.shift);
    }

    #[test]
    fn a_letter_without_a_key_is_not_lost_with_ctrl() {
        assert_eq!(held(true, false).complete(typed("ñ")), typed("ñ"));
    }
}
