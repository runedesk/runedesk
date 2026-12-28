//! Keys as the keyboard sends them. A remote desktop needs these, because the
//! computer over there decides what they mean.

use std::sync::Arc;

use eframe::UserEvent;
use egui::{Context, Modifiers, ViewportId};
use parking_lot::Mutex;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
#[cfg(windows)]
use winit::event_loop::DeviceEvents;
#[cfg(target_os = "android")]
use winit::keyboard::ModifiersState;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::WindowId;

#[cfg(windows)]
mod hook;

/// Stands for the Pause key, which has no code of its own.
pub const PAUSE: u16 = 0xE045;
/// Windows looks at the clock again before it tells the window of a key, in milliseconds.
/// So the same key can be later there than it was for the hook.
const SAME_KEY: u32 = 200;

/// A key that went down or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawKey {
    /// From the first set of scan codes, with `0xE000` for the extended ones.
    pub scancode: u16,
    pub pressed: bool,
    /// How many clicks and turns of the wheel came before it in the same frame.
    pub after: usize,
}

/// How much of the keyboard a remote desktop gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Claim {
    #[default]
    Nothing,
    /// Everything but the keys that lead to another window here.
    InWindow,
    FullScreen,
}

/// A key of which nothing else on this computer has heard yet, not even the system.
#[derive(Clone, Copy, Debug)]
pub struct EarlyKey {
    /// `None` if nobody pressed it, or if it has no code.
    pub key: Option<KeyCode>,
    pub pressed: bool,
    /// It was down already, as far as the system knows.
    pub repeated: bool,
    /// What the system sees held along with it. Only Ctrl and Alt matter.
    pub held: Modifiers,
    /// In milliseconds, by the clock that the messages to a window have too.
    pub at: u32,
}

/// Where keys wait while a remote desktop has the keyboard. Everything else gets
/// them from egui.
///
/// On Windows they come from a hook, which hears of all of them in order. The window
/// then only hears of them a second time. It hears of the first ones alone, before the
/// hook works, and of all of them where there is none.
#[derive(Clone, Default)]
pub struct RawKeys(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    claim: Claim,
    viewport: ViewportId,
    waiting: Vec<Waiting>,
    /// What is down over there.
    sent: Vec<u16>,
    /// What went down in this window for a remote desktop. The rest of such a key means
    /// nothing here either.
    kept: Vec<u16>,
    /// The keys of which the system here does not know that they are down.
    taken: Vec<u16>,
    clicks: usize,
    /// Until when the hook has heard of every key.
    heard: Option<u32>,
    /// The window heard of a key before the hook did.
    is_hook_gone: bool,
    window: Option<Context>,
}

struct Waiting {
    key: RawKey,
    /// Only the hook knows it, and only its keys can be here before an earlier click.
    at: Option<u32>,
}

impl State {
    fn take(&mut self) -> Vec<RawKey> {
        self.clicks = 0;
        std::mem::take(&mut self.waiting).into_iter().map(|waiting| waiting.key).collect()
    }

    fn is_claimed(&self) -> bool {
        self.claim != Claim::Nothing
    }

    /// Passes on a key to the remote desktop, if one still has the keyboard. Returns
    /// the window that has to draw then.
    fn pass_on(&mut self, scancode: u16, pressed: bool, at: Option<u32>) -> Option<Context> {
        self.sent.retain(|sent| *sent != scancode);
        if !self.is_claimed() {
            return None;
        }
        self.sent.extend(pressed.then_some(scancode));
        self.waiting.push(Waiting { key: RawKey { scancode, pressed, after: self.clicks }, at });
        self.window.clone()
    }

    fn key(
        &mut self,
        key: KeyCode,
        pressed: bool,
        repeated: bool,
        at: Option<u32>,
    ) -> (bool, Option<Context>) {
        const NOT_OURS: (bool, Option<Context>) = (false, None);
        let is_heard = match (at, self.heard) {
            (Some(at), Some(heard)) if is_later(at, heard.wrapping_add(SAME_KEY)) => {
                // Windows takes away a hook that was slow once, and says nothing.
                (self.is_hook_gone, self.heard) = (true, None);
                false
            }
            (at, heard) => at.is_some() && heard.is_some(),
        };
        let Some(scancode) = scancode(key) else { return NOT_OURS };
        let is_new = pressed && !repeated;
        if is_new && !self.is_claimed() {
            // On Wayland, nobody hears that a key goes up while another window is in
            // front.
            self.kept.retain(|kept| *kept != scancode);
            return NOT_OURS;
        }
        // Windows never says to a window that this one went down.
        let is_first_half_missing = cfg!(windows)
            && key == KeyCode::PrintScreen
            && !pressed
            && self.is_claimed()
            && !self.kept.contains(&scancode);
        // One that was already down when the desktop got the keyboard meant
        // something here.
        if !is_new && !is_first_half_missing && !self.kept.contains(&scancode) {
            return NOT_OURS;
        }
        self.kept.retain(|kept| *kept != scancode);
        self.kept.extend(pressed.then_some(scancode));
        if is_heard {
            return (true, None);
        }
        if is_first_half_missing {
            self.pass_on(scancode, true, None);
        }
        // One that went down over there before does not come back.
        let is_known = is_new || self.sent.contains(&scancode);
        (true, is_known.then(|| self.pass_on(scancode, pressed, None)).flatten())
    }

    fn early_key(&mut self, key: EarlyKey) -> (bool, Option<Context>) {
        const NOT_OURS: (bool, Option<Context>) = (false, None);
        if self.heard.is_none_or(|heard| is_later(key.at, heard)) {
            self.heard = Some(key.at);
        }
        let Some(name) = key.key else { return NOT_OURS };
        let code = match name {
            KeyCode::SuperLeft => Some(0xE05B),
            KeyCode::SuperRight => Some(0xE05C),
            _ => scancode(name),
        };
        let Some(code) = code else { return NOT_OURS };
        // The system would take the rest of such a key for a new one.
        let was_taken = self.taken.contains(&code);
        if !key.pressed {
            self.taken.retain(|taken| *taken != code);
            let is_there = self.sent.contains(&code);
            return (
                was_taken,
                is_there.then(|| self.pass_on(code, false, Some(key.at))).flatten(),
            );
        }
        if was_taken {
            return (true, self.pass_on(code, true, Some(key.at)));
        }
        if !self.is_claimed() || key.repeated && !self.sent.contains(&code) {
            return NOT_OURS;
        }
        let is_acted_on = match who_gets(name, key.held) {
            None => false,
            // Someone who holds Alt since before the desktop had the keyboard is still
            // busy here, for example on the way to another window.
            Some(least) if self.claim < least || who_gets(name, self.held()).is_none() => {
                return NOT_OURS;
            }
            Some(_) => true,
        };
        self.taken.extend(is_acted_on.then_some(code));
        (is_acted_on, self.pass_on(code, true, Some(key.at)))
    }

    /// What is held over there.
    fn held(&self) -> Modifiers {
        let is_down = |key| scancode(key).is_some_and(|key| self.sent.contains(&key));
        Modifiers {
            alt: is_down(KeyCode::AltLeft) || is_down(KeyCode::AltRight),
            ctrl: is_down(KeyCode::ControlLeft) || is_down(KeyCode::ControlRight),
            ..Modifiers::NONE
        }
    }

    fn click(&mut self, at: Option<u32>) {
        self.clicks += 1;
        let Some(at) = at else { return };
        for Waiting { key, at: pressed_at } in &mut self.waiting {
            // The clock is slow. Whoever clicks at the same moment holds the key.
            key.after += usize::from(pressed_at.is_some_and(|pressed_at| {
                is_later(pressed_at, at) || pressed_at == at && !key.pressed
            }));
        }
    }
}

impl RawKeys {
    /// Has this window drawn when there is something waiting.
    pub fn wake(&self, window: Context) {
        self.0.lock().window = Some(window);
    }

    fn release(&self) {
        let mut state = self.0.lock();
        state.claim = Claim::Nothing;
        state.sent.clear();
        state.waiting.clear();
        state.taken.clear();
        state.clicks = 0;
    }

    /// Only the window with the keyboard can give it up. A repaint of another
    /// window must neither take its keys nor change its claim.
    pub fn claim_for(&self, viewport: ViewportId, claim: Claim) {
        let mut state = self.0.lock();
        if state.viewport != viewport && claim == Claim::Nothing {
            return;
        }
        if state.viewport != viewport || claim == Claim::Nothing {
            state.waiting.clear();
            state.sent.clear();
            state.clicks = 0;
        }
        state.viewport = viewport;
        state.claim = claim;
    }

    pub fn take_for(&self, viewport: ViewportId) -> Vec<RawKey> {
        let mut state = self.0.lock();
        if state.viewport == viewport { state.take() } else { Vec::new() }
    }

    /// Passes on a key of which the window heard. Returns whether it was for a remote
    /// desktop.
    pub fn key(&self, key: KeyCode, pressed: bool, repeated: bool) -> bool {
        self.change(|state| state.key(key, pressed, repeated, message_time()))
    }

    /// Passes on a key before the system here acts on it. Returns whether the system must
    /// not hear of it.
    pub fn early_key(&self, key: EarlyKey) -> bool {
        self.change(|state| state.early_key(key))
    }

    /// Notes a click or a turn of the wheel, which egui delivers.
    pub fn click(&self) {
        self.0.lock().click(message_time());
    }

    fn change(&self, change: impl FnOnce(&mut State) -> (bool, Option<Context>)) -> bool {
        // Drawing needs locks of its own.
        let mut state = self.0.lock();
        let (is_ours, window) = change(&mut state);
        let viewport = state.viewport;
        drop(state);
        if let Some(ctx) = window {
            ctx.request_repaint_of(viewport);
        }
        is_ours
    }
}

/// How much of the keyboard a remote desktop needs to get this key, if the system here
/// would act on it.
fn who_gets(key: KeyCode, held: Modifiers) -> Option<Claim> {
    match key {
        KeyCode::SuperLeft | KeyCode::SuperRight => Some(Claim::InWindow),
        // They would close this window and open its menu.
        KeyCode::F4 | KeyCode::Space if held.alt => Some(Claim::InWindow),
        // The start menu and the task manager.
        KeyCode::Escape if held.ctrl => Some(Claim::InWindow),
        KeyCode::Tab | KeyCode::Escape if held.alt => Some(Claim::FullScreen),
        _ => None,
    }
}

/// The clock starts again after 49 days.
fn is_later(at: u32, than: u32) -> bool {
    at.wrapping_sub(than).cast_signed() > 0
}

/// When the event happened that the window is just hearing of, where that is known.
#[cfg(windows)]
fn message_time() -> Option<u32> {
    // SAFETY: it only reads a number.
    let at = unsafe { windows::Win32::UI::WindowsAndMessaging::GetMessageTime() };
    Some(at.cast_unsigned())
}

#[cfg(not(windows))]
fn message_time() -> Option<u32> {
    None
}

/// The window's own event handler, behind the keys for remote desktops.
pub struct WithRawKeys<App> {
    app: App,
    keys: RawKeys,
    /// Whether the Command key of a Mac is down. Shortcuts with it are for this computer.
    is_command_held: bool,
    focused: Option<WindowId>,
    pointer: super::window::Pointer,
    /// What happened to the window before there was one, which Android can report. eframe
    /// would end the program. Nothing is held back any more once there is a window.
    early: Option<Vec<(WindowId, WindowEvent)>>,
    #[cfg(target_os = "android")]
    held: ModifiersState,
    #[cfg(windows)]
    hook: Option<hook::Hook>,
}

impl<App> WithRawKeys<App> {
    pub fn new(app: App, keys: RawKeys) -> Self {
        Self {
            app,
            keys,
            is_command_held: false,
            focused: None,
            pointer: super::window::Pointer::default(),
            early: Some(Vec::new()),
            #[cfg(target_os = "android")]
            held: ModifiersState::empty(),
            #[cfg(windows)]
            hook: None,
        }
    }

    /// Hears of keys before Windows does, but only while they are for a remote desktop.
    #[cfg(windows)]
    fn update_hook(&mut self) {
        let mut state = self.keys.0.lock();
        let is_needed = state.is_claimed() || !state.taken.is_empty();
        let is_gone = std::mem::take(&mut state.is_hook_gone);
        // The hook may be waiting for it.
        drop(state);
        if !is_needed || is_gone {
            self.hook = None;
            self.keys.0.lock().heard = None;
        }
        if is_needed && self.hook.is_none() {
            self.hook = hook::Hook::new(self.keys.clone());
        }
    }
}

#[cfg(target_os = "android")]
impl<App: ApplicationHandler<UserEvent>> WithRawKeys<App> {
    /// Tells egui which keys are held, because winit does not on Android.
    fn hold(&mut self, event_loop: &ActiveEventLoop, id: WindowId, key: KeyCode, pressed: bool) {
        let modifier = match key {
            KeyCode::ControlLeft | KeyCode::ControlRight => ModifiersState::CONTROL,
            KeyCode::ShiftLeft | KeyCode::ShiftRight => ModifiersState::SHIFT,
            // The right one is for more characters.
            KeyCode::AltLeft => ModifiersState::ALT,
            _ => return,
        };
        self.held.set(modifier, pressed);
        let held = WindowEvent::ModifiersChanged(self.held.into());
        self.app.window_event(event_loop, id, held);
    }
}

impl<App: ApplicationHandler<UserEvent>> ApplicationHandler<UserEvent> for WithRawKeys<App> {
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(early) = &mut self.early {
            return early.push((id, event));
        }
        #[cfg(target_os = "ios")]
        let event = as_typed(event);
        // winit can switch windows before either of them paints again.
        let elsewhere = self.focused.is_some_and(|front| front != id);
        match &event {
            WindowEvent::KeyboardInput { .. } | WindowEvent::ModifiersChanged(_) if elsewhere => {}
            WindowEvent::KeyboardInput { event: key, is_synthetic, .. } => {
                let pressed = key.state == ElementState::Pressed;
                #[cfg(target_os = "android")]
                if let PhysicalKey::Code(code) = key.physical_key {
                    self.hold(event_loop, id, code, pressed);
                }
                // This one belongs to the phone and not to a keyboard.
                let is_back = cfg!(target_os = "android")
                    && key.physical_key == PhysicalKey::Code(KeyCode::BrowserBack);
                // Nobody pressed a synthetic one. Its release is real enough.
                let is_for_us = *is_synthetic || self.is_command_held || is_back;
                if let PhysicalKey::Code(code) = key.physical_key
                    && !(is_for_us && pressed)
                    && self.keys.key(code, pressed, key.repeat)
                {
                    return;
                }
                // egui does not get at the clipboard there.
                #[cfg(target_os = "android")]
                if pressed
                    && key.physical_key == PhysicalKey::Code(KeyCode::KeyV)
                    && self.held.control_key()
                {
                    super::phone::paste();
                }
            }
            WindowEvent::ModifiersChanged(held) => {
                self.is_command_held = cfg!(target_os = "macos") && held.state().super_key();
            }
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } if !elsewhere => {
                self.keys.click()
            }
            WindowEvent::Focused(true) => {
                if elsewhere {
                    self.keys.release();
                }
                self.focused = Some(id);
            }
            // Whatever is still down goes up somewhere else, such as on the lock screen.
            WindowEvent::Focused(false) if !elsewhere => {
                self.focused = None;
                self.is_command_held = false;
                self.keys.release();
                #[cfg(target_os = "android")]
                {
                    self.held = ModifiersState::empty();
                }
            }
            _ => {}
        }
        // eframe skips the callback of a hidden child. The main window
        // still has to let go of its keys and stop its statistics.
        let changed = matches!(
            event,
            WindowEvent::Focused(_)
                | WindowEvent::Occluded(_)
                | WindowEvent::Resized(_)
                | WindowEvent::CloseRequested
        );
        self.pointer.forward(id, event, |event| self.app.window_event(event_loop, id, event));
        if changed {
            let window = self.keys.0.lock().window.clone();
            if let Some(ctx) = window {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.app.new_events(event_loop, cause);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Windows is known not to call a hook for keys to our own window while we also
        // listen to the devices themselves, which winit does unless it is told not to.
        #[cfg(windows)]
        event_loop.listen_device_events(DeviceEvents::Never);
        self.app.resumed(event_loop);
        for (id, event) in self.early.take().unwrap_or_default() {
            self.window_event(event_loop, id, event);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.app.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.app.device_event(event_loop, id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.app.about_to_wait(event_loop);
        #[cfg(windows)]
        self.update_hook();
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.app.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.app.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.app.memory_warning(event_loop);
    }
}

/// The keyboard on the screen of an iPhone knows letters and not keys. winit says that each
/// was a key too, so a remote desktop would get it twice. For Return it types a line break,
/// which egui would not take for the key.
#[cfg(target_os = "ios")]
fn as_typed(mut event: WindowEvent) -> WindowEvent {
    use winit::keyboard::{Key, NamedKey, NativeKey};

    if let WindowEvent::KeyboardInput { event: key, .. } = &mut event
        && let Key::Character(text) = &key.logical_key
    {
        if text == "\n" {
            key.logical_key = Key::Named(NamedKey::Enter);
            key.physical_key = PhysicalKey::Code(KeyCode::Enter);
            key.text = None;
        } else {
            key.logical_key = Key::Unidentified(NativeKey::Unidentified);
        }
    }
    event
}

/// Which of the keys that stay on are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LockKeys {
    pub scroll: bool,
    pub num: bool,
    pub caps: bool,
}

/// `None` where nobody can tell. Call it on the thread of the window.
#[cfg(windows)]
pub fn lock_keys() -> Option<LockKeys> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VIRTUAL_KEY, VK_CAPITAL, VK_NUMLOCK, VK_SCROLL,
    };

    // SAFETY: it only reads the state of a key.
    let is_on = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0.into()) } & 1 != 0;
    Some(LockKeys { scroll: is_on(VK_SCROLL), num: is_on(VK_NUMLOCK), caps: is_on(VK_CAPITAL) })
}

#[cfg(not(windows))]
pub fn lock_keys() -> Option<LockKeys> {
    None
}

/// The layout of the keyboard as Windows numbers them, or 0 if that is not known.
/// The server then uses its own. Call it on the thread of the window.
#[cfg(windows)]
pub fn layout() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutNameW;

    // Eight hexadecimal digits and the end.
    let mut name = [0u16; 9];
    // SAFETY: the buffer has the length that this function asks for.
    let found = unsafe { GetKeyboardLayoutNameW(&mut name) }.is_ok();
    let name = String::from_utf16_lossy(&name[..8]);
    found.then(|| u32::from_str_radix(&name, 16).ok()).flatten().unwrap_or(0)
}

#[cfg(not(windows))]
pub fn layout() -> u32 {
    0
}

/// The code of the key that a keyboard for English in the United States has for this. The
/// one on the screen of a phone only says what a key means.
pub fn scancode_in_english(key: egui::Key) -> Option<u16> {
    use egui::Key;

    // The keys of a row follow each other.
    const ROWS: [(u16, &[u8]); 4] =
        [(0x02, b"1234567890"), (0x10, b"QWERTYUIOP"), (0x1E, b"ASDFGHJKL"), (0x2C, b"ZXCVBNM")];
    if let [letter] = key.name().as_bytes() {
        return ROWS.iter().find_map(|(first, row)| {
            let place = row.iter().position(|it| it == letter)?;
            Some(first + u16::try_from(place).ok()?)
        });
    }
    let function = |first: Key, code: u16| code + (key as u16 - first as u16);
    Some(match key {
        Key::Escape => 0x01,
        Key::Minus => 0x0C,
        Key::Backspace => 0x0E,
        Key::Tab => 0x0F,
        Key::OpenBracket => 0x1A,
        Key::CloseBracket => 0x1B,
        Key::Enter => 0x1C,
        Key::Backslash => 0x2B,
        Key::Slash => 0x35,
        Key::Space => 0x39,
        Key::F1
        | Key::F2
        | Key::F3
        | Key::F4
        | Key::F5
        | Key::F6
        | Key::F7
        | Key::F8
        | Key::F9
        | Key::F10 => function(Key::F1, 0x3B),
        Key::F11 | Key::F12 => function(Key::F11, 0x57),
        Key::Home => 0xE047,
        Key::ArrowUp => 0xE048,
        Key::PageUp => 0xE049,
        Key::ArrowLeft => 0xE04B,
        Key::ArrowRight => 0xE04D,
        Key::End => 0xE04F,
        Key::ArrowDown => 0xE050,
        Key::PageDown => 0xE051,
        Key::Insert => 0xE052,
        Key::Delete => 0xE053,
        _ => return None,
    })
}

/// `None` for keys that only mean something to this computer, such as the volume.
/// The Windows key is one of them, because the system here acts on it as well, unless
/// it can be taken before.
fn scancode(key: KeyCode) -> Option<u16> {
    use KeyCode::*;
    Some(match key {
        Escape => 0x01,
        Digit1 => 0x02,
        Digit2 => 0x03,
        Digit3 => 0x04,
        Digit4 => 0x05,
        Digit5 => 0x06,
        Digit6 => 0x07,
        Digit7 => 0x08,
        Digit8 => 0x09,
        Digit9 => 0x0A,
        Digit0 => 0x0B,
        Minus => 0x0C,
        Equal => 0x0D,
        Backspace => 0x0E,
        Tab => 0x0F,
        KeyQ => 0x10,
        KeyW => 0x11,
        KeyE => 0x12,
        KeyR => 0x13,
        KeyT => 0x14,
        KeyY => 0x15,
        KeyU => 0x16,
        KeyI => 0x17,
        KeyO => 0x18,
        KeyP => 0x19,
        BracketLeft => 0x1A,
        BracketRight => 0x1B,
        Enter => 0x1C,
        ControlLeft => 0x1D,
        KeyA => 0x1E,
        KeyS => 0x1F,
        KeyD => 0x20,
        KeyF => 0x21,
        KeyG => 0x22,
        KeyH => 0x23,
        KeyJ => 0x24,
        KeyK => 0x25,
        KeyL => 0x26,
        Semicolon => 0x27,
        Quote => 0x28,
        Backquote => 0x29,
        ShiftLeft => 0x2A,
        Backslash => 0x2B,
        KeyZ => 0x2C,
        KeyX => 0x2D,
        KeyC => 0x2E,
        KeyV => 0x2F,
        KeyB => 0x30,
        KeyN => 0x31,
        KeyM => 0x32,
        Comma => 0x33,
        Period => 0x34,
        Slash => 0x35,
        ShiftRight => 0x36,
        NumpadMultiply => 0x37,
        AltLeft => 0x38,
        Space => 0x39,
        CapsLock => 0x3A,
        F1 => 0x3B,
        F2 => 0x3C,
        F3 => 0x3D,
        F4 => 0x3E,
        F5 => 0x3F,
        F6 => 0x40,
        F7 => 0x41,
        F8 => 0x42,
        F9 => 0x43,
        F10 => 0x44,
        // Windows itself says 0xE045 here, but the protocol does not.
        NumLock => 0x45,
        ScrollLock => 0x46,
        Numpad7 => 0x47,
        Numpad8 => 0x48,
        Numpad9 => 0x49,
        NumpadSubtract => 0x4A,
        Numpad4 => 0x4B,
        Numpad5 => 0x4C,
        Numpad6 => 0x4D,
        NumpadAdd => 0x4E,
        Numpad1 => 0x4F,
        Numpad2 => 0x50,
        Numpad3 => 0x51,
        Numpad0 => 0x52,
        NumpadDecimal => 0x53,
        IntlBackslash => 0x56,
        F11 => 0x57,
        F12 => 0x58,
        NumpadEqual => 0x59,
        F13 => 0x64,
        F14 => 0x65,
        F15 => 0x66,
        F16 => 0x67,
        F17 => 0x68,
        F18 => 0x69,
        F19 => 0x6A,
        F20 => 0x6B,
        F21 => 0x6C,
        F22 => 0x6D,
        F23 => 0x6E,
        KanaMode => 0x70,
        Lang2 => 0x71,
        Lang1 => 0x72,
        IntlRo => 0x73,
        F24 => 0x76,
        Convert => 0x79,
        NonConvert => 0x7B,
        IntlYen => 0x7D,
        NumpadComma => 0x7E,
        NumpadEnter => 0xE01C,
        ControlRight => 0xE01D,
        NumpadDivide => 0xE035,
        PrintScreen => 0xE037,
        AltRight => 0xE038,
        Pause => PAUSE,
        Home => 0xE047,
        ArrowUp => 0xE048,
        PageUp => 0xE049,
        ArrowLeft => 0xE04B,
        ArrowRight => 0xE04D,
        End => 0xE04F,
        ArrowDown => 0xE050,
        PageDown => 0xE051,
        Insert => 0xE052,
        Delete => 0xE053,
        ContextMenu => 0xE05D,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(keys: &RawKeys) -> Vec<(u16, bool)> {
        keys.take_for(ViewportId::ROOT).into_iter().map(|key| (key.scancode, key.pressed)).collect()
    }

    #[test]
    fn a_repaint_of_another_window_does_not_take_the_keys() {
        let first = ViewportId::from_hash_of("first");
        let second = ViewportId::from_hash_of("second");
        let keys = RawKeys::default();
        keys.claim_for(first, Claim::InWindow);
        keys.key(KeyCode::KeyA, true, false);
        keys.claim_for(second, Claim::Nothing);
        assert!(keys.take_for(second).is_empty());
        assert!(keys.key(KeyCode::KeyA, false, false));
        assert_eq!(keys.take_for(first).len(), 2);
        keys.key(KeyCode::KeyB, true, false);
        keys.claim_for(second, Claim::FullScreen);
        assert!(keys.take_for(second).is_empty(), "the old key was for the other desktop");
    }

    #[test]
    fn keys_belong_to_a_desktop_only_while_it_has_the_keyboard() {
        let keys = RawKeys::default();
        assert!(!keys.key(KeyCode::KeyA, true, false));
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        assert!(!keys.key(KeyCode::KeyA, true, true), "it is still held from before");
        assert!(!keys.key(KeyCode::KeyA, false, false));
        assert!(keys.key(KeyCode::KeyB, true, false));
        assert!(keys.key(KeyCode::KeyB, true, true));
        assert!(keys.key(KeyCode::KeyB, false, false));
        assert_eq!(waiting(&keys), [(0x30, true), (0x30, true), (0x30, false)]);
        assert_eq!(waiting(&keys), []);
        assert!(!keys.key(KeyCode::AudioVolumeUp, true, false), "this computer is louder then");
        assert!(!keys.key(KeyCode::SuperLeft, true, false), "its menu opens here");
    }

    #[test]
    fn a_key_without_a_place_gets_the_one_it_has_in_english() {
        use egui::Key;
        let same = [
            (Key::Num1, KeyCode::Digit1),
            (Key::Num0, KeyCode::Digit0),
            (Key::P, KeyCode::KeyP),
            (Key::L, KeyCode::KeyL),
            (Key::M, KeyCode::KeyM),
            (Key::F1, KeyCode::F1),
            (Key::F10, KeyCode::F10),
            (Key::F12, KeyCode::F12),
            (Key::ArrowLeft, KeyCode::ArrowLeft),
        ];
        for (key, place) in same {
            assert_eq!(scancode_in_english(key), scancode(place), "{key:?}");
        }
        assert_eq!(scancode_in_english(Key::BrowserBack), None);
    }

    #[test]
    fn a_key_that_went_up_unheard_works_again() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        keys.key(KeyCode::Home, true, false);
        keys.claim_for(ViewportId::ROOT, Claim::Nothing);
        assert!(!keys.key(KeyCode::Home, true, false));
        assert!(!keys.key(KeyCode::Home, false, false));
    }

    #[cfg(windows)]
    #[test]
    fn print_screen_goes_down_before_it_goes_up() {
        let keys = RawKeys::default();
        assert!(!keys.key(KeyCode::PrintScreen, false, false));
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        assert!(keys.key(KeyCode::PrintScreen, false, false));
        assert_eq!(waiting(&keys), [(0xE037, true), (0xE037, false)]);
    }

    #[test]
    fn a_key_that_went_down_over_there_never_types_here() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        keys.key(KeyCode::Home, true, false);
        keys.take_for(ViewportId::ROOT);
        keys.claim_for(ViewportId::ROOT, Claim::Nothing);
        assert!(keys.key(KeyCode::Home, true, true));
        assert!(keys.key(KeyCode::Home, false, false));
        assert_eq!(waiting(&keys), [], "nobody waits for it");
        assert!(!keys.key(KeyCode::Home, true, false));
    }

    const ALT: Modifiers = Modifiers::ALT;
    const CTRL: Modifiers = Modifiers::CTRL;
    const NONE: Modifiers = Modifiers::NONE;

    /// What the hook hears of a key. Returns whether the system hears nothing of it.
    fn early(keys: &RawKeys, key: KeyCode, pressed: bool, held: Modifiers, at: u32) -> bool {
        let key = Some(key);
        keys.early_key(EarlyKey { key, pressed, repeated: false, held, at })
    }

    /// Presses a key while others are held, and lets go of it again. Returns whether the
    /// system heard nothing of it, and what the desktop got.
    fn tap(keys: &RawKeys, key: KeyCode, held: Modifiers) -> (bool, Vec<(u16, bool)>) {
        let holds = [(held.alt, KeyCode::AltLeft), (held.ctrl, KeyCode::ControlLeft)];
        let holds: Vec<_> = holds.iter().filter(|(is_held, _)| *is_held).collect();
        for (_, key) in &holds {
            assert!(!early(keys, *key, true, NONE, 0), "the system needs to know {key:?}");
        }
        keys.take_for(ViewportId::ROOT);
        let is_taken = early(keys, key, true, held, 0);
        let is_taken_at_the_end = early(keys, key, false, NONE, 0);
        assert_eq!(is_taken_at_the_end, is_taken, "{key:?} goes up where it went down");
        let heard = waiting(keys);
        for (_, key) in &holds {
            early(keys, *key, false, NONE, 0);
        }
        (is_taken, heard)
    }

    #[test]
    fn a_desktop_gets_the_keys_that_the_system_acts_on() {
        use KeyCode::{Escape, F4, KeyA, Space, SuperLeft, SuperRight, Tab};
        let system = [
            (SuperLeft, NONE, 0xE05B, Claim::InWindow),
            (SuperRight, NONE, 0xE05C, Claim::InWindow),
            (F4, ALT, 0x3E, Claim::InWindow),
            (Space, ALT, 0x39, Claim::InWindow),
            (Escape, CTRL, 0x01, Claim::InWindow),
            (Escape, CTRL.plus(Modifiers::SHIFT), 0x01, Claim::InWindow),
            // They lead to another window here.
            (Tab, ALT, 0x0F, Claim::FullScreen),
            (Tab, ALT.plus(Modifiers::SHIFT), 0x0F, Claim::FullScreen),
            (Escape, ALT, 0x01, Claim::FullScreen),
        ];
        let ordinary = [
            (F4, NONE, 0x3E),
            (Space, NONE, 0x39),
            (Escape, NONE, 0x01),
            (Tab, NONE, 0x0F),
            (Tab, CTRL, 0x0F),
            (KeyA, ALT, 0x1E),
        ];
        for claim in [Claim::Nothing, Claim::InWindow, Claim::FullScreen] {
            let keys = RawKeys::default();
            keys.claim_for(ViewportId::ROOT, claim);
            let expected = |scancode, is_there| match is_there {
                true => vec![(scancode, true), (scancode, false)],
                false => Vec::new(),
            };
            for (key, held, scancode, least) in system {
                let is_there = claim >= least;
                let expected = (is_there, expected(scancode, is_there));
                assert_eq!(tap(&keys, key, held), expected, "{claim:?}: {key:?} with {held:?}");
            }
            for (key, held, scancode) in ordinary {
                let expected = (false, expected(scancode, claim != Claim::Nothing));
                assert_eq!(tap(&keys, key, held), expected, "{claim:?}: {key:?} with {held:?}");
            }
        }
    }

    #[test]
    fn the_system_never_misses_half_of_a_key() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        // It went down as an ordinary key.
        assert!(!early(&keys, KeyCode::F4, true, NONE, 0));
        assert!(!early(&keys, KeyCode::AltLeft, true, NONE, 0));
        assert!(!early(&keys, KeyCode::F4, false, ALT, 0));
        assert_eq!(waiting(&keys), [(0x3E, true), (0x38, true), (0x3E, false)]);
        // It is still down when Alt is not.
        assert!(early(&keys, KeyCode::F4, true, ALT, 0));
        assert!(!early(&keys, KeyCode::AltLeft, false, NONE, 0));
        assert!(early(&keys, KeyCode::F4, true, NONE, 0));
        assert!(early(&keys, KeyCode::F4, false, NONE, 0));
        assert_eq!(waiting(&keys), [(0x3E, true), (0x38, false), (0x3E, true), (0x3E, false)]);
    }

    #[test]
    fn a_key_held_past_the_end_of_a_desktop_does_nothing_here() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        early(&keys, KeyCode::AltLeft, true, NONE, 0);
        assert!(early(&keys, KeyCode::F4, true, ALT, 0));
        keys.claim_for(ViewportId::ROOT, Claim::Nothing);
        keys.take_for(ViewportId::ROOT);
        // It would close this window.
        assert!(early(&keys, KeyCode::F4, true, ALT, 0));
        assert!(early(&keys, KeyCode::F4, false, ALT, 0));
        assert!(!early(&keys, KeyCode::F4, true, ALT, 0), "that is a new one");
        assert_eq!(waiting(&keys), []);
    }

    #[test]
    fn alt_from_before_still_means_something_here() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::FullScreen);
        for key in [KeyCode::Tab, KeyCode::Escape, KeyCode::F4] {
            assert!(!early(&keys, key, true, ALT, 0), "{key:?}");
            assert!(!early(&keys, key, false, ALT, 0), "{key:?}");
        }
        assert_eq!(waiting(&keys), []);
    }

    #[test]
    fn a_key_from_before_is_not_for_the_desktop() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        let key = Some(KeyCode::KeyA);
        let repeat = EarlyKey { key, pressed: true, repeated: true, held: NONE, at: 0 };
        assert!(!keys.early_key(repeat));
        early(&keys, KeyCode::KeyA, false, NONE, 0);
        assert_eq!(waiting(&keys), []);
        early(&keys, KeyCode::KeyA, true, NONE, 0);
        keys.early_key(repeat);
        assert_eq!(waiting(&keys), [(0x1E, true), (0x1E, true)]);
    }

    /// The window hears of a key at this time.
    fn late(keys: &RawKeys, key: KeyCode, pressed: bool, at: u32) -> bool {
        keys.0.lock().key(key, pressed, false, Some(at)).0
    }

    #[test]
    fn nothing_arrives_twice_or_in_another_order() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        // The window is busy meanwhile, and hears of the ones that it may hear of later.
        early(&keys, KeyCode::AltLeft, true, NONE, 10);
        early(&keys, KeyCode::F4, true, ALT, 20);
        early(&keys, KeyCode::F4, false, ALT, 30);
        early(&keys, KeyCode::AltLeft, false, NONE, 40);
        assert!(late(&keys, KeyCode::AltLeft, true, 10));
        assert!(late(&keys, KeyCode::AltLeft, false, 40));
        let sent = [(0x38, true), (0x3E, true), (0x3E, false), (0x38, false)];
        assert_eq!(waiting(&keys), sent);
        assert!(!late(&keys, KeyCode::AltLeft, false, 40), "it is up for the window too");
    }

    #[test]
    fn a_key_arrives_once_when_the_clock_has_moved_on_in_between() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        early(&keys, KeyCode::KeyA, true, NONE, 100);
        assert!(late(&keys, KeyCode::KeyA, true, 116));
        early(&keys, KeyCode::KeyA, false, NONE, 116);
        assert!(late(&keys, KeyCode::KeyA, false, 132));
        assert_eq!(waiting(&keys), [(0x1E, true), (0x1E, false)]);
        assert!(!keys.0.lock().is_hook_gone);
    }

    #[test]
    fn a_ctrl_that_nobody_pressed_stays_here() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        let made_up = |pressed, at| {
            keys.early_key(EarlyKey { key: None, pressed, repeated: false, held: NONE, at })
        };
        assert!(!made_up(true, 10));
        early(&keys, KeyCode::AltRight, true, NONE, 10);
        // The window cannot always tell.
        assert!(late(&keys, KeyCode::ControlLeft, true, 10));
        assert!(late(&keys, KeyCode::AltRight, true, 10));
        assert_eq!(waiting(&keys), [(0xE038, true)]);
    }

    #[test]
    fn the_window_helps_out_when_the_hook_hears_nothing() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        assert!(late(&keys, KeyCode::KeyA, true, 10), "there is no hook yet");
        early(&keys, KeyCode::KeyA, false, NONE, 20);
        assert!(late(&keys, KeyCode::KeyA, false, 20));
        assert_eq!(waiting(&keys), [(0x1E, true), (0x1E, false)]);
        assert!(!keys.0.lock().is_hook_gone);

        assert!(late(&keys, KeyCode::KeyB, true, 300));
        assert!(keys.0.lock().is_hook_gone);
        assert!(late(&keys, KeyCode::KeyB, false, 310));
        assert_eq!(waiting(&keys), [(0x30, true), (0x30, false)]);
    }

    #[test]
    fn a_hook_is_not_gone_when_the_clock_starts_again() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        early(&keys, KeyCode::KeyA, true, NONE, u32::MAX);
        early(&keys, KeyCode::KeyA, false, NONE, 5);
        // Some programs press keys with a time of their own.
        early(&keys, KeyCode::KeyB, true, NONE, u32::MAX - 100);
        assert!(late(&keys, KeyCode::KeyA, true, u32::MAX));
        assert!(late(&keys, KeyCode::KeyA, false, 5));
        assert!(!keys.0.lock().is_hook_gone);
        assert_eq!(waiting(&keys).len(), 3);
        late(&keys, KeyCode::KeyC, true, 300);
        assert!(keys.0.lock().is_hook_gone, "now it is");
    }

    #[test]
    fn a_click_finds_its_place_between_keys_that_came_early() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        let click = |at| keys.0.lock().click(Some(at));
        let after =
            || keys.take_for(ViewportId::ROOT).iter().map(|key| key.after).collect::<Vec<_>>();
        early(&keys, KeyCode::ControlLeft, true, NONE, 10);
        early(&keys, KeyCode::ControlLeft, false, NONE, 40);
        click(20);
        click(30);
        early(&keys, KeyCode::KeyA, true, NONE, 50);
        assert_eq!(after(), [0, 2, 2]);
        // All at the same moment, as far as the clock can tell.
        early(&keys, KeyCode::ControlLeft, true, NONE, 60);
        early(&keys, KeyCode::ControlLeft, false, NONE, 60);
        click(60);
        assert_eq!(after(), [0, 1]);
    }

    #[test]
    fn keys_know_how_many_clicks_came_before_them() {
        let keys = RawKeys::default();
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        for step in 0..2 {
            keys.key(KeyCode::ControlLeft, true, false);
            keys.click();
            keys.click();
            keys.key(KeyCode::ControlLeft, false, false);
            let after: Vec<_> =
                keys.take_for(ViewportId::ROOT).iter().map(|key| key.after).collect();
            assert_eq!(after, [0, 2], "{step}");
        }
    }
}
