//! What a remote desktop gets when someone presses keys. One test presses them on this
//! computer, as a keyboard would. They go to whatever window is in front, and one of them
//! closes it, so that is only for a machine that nobody uses.
#![cfg(windows)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use eframe::UserEvent;
use egui::ViewportId;
use parking_lot::Mutex;
use runedesk::platform::keyboard::{Claim, RawKeys, WithRawKeys};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KLF_ACTIVATE, LoadKeyboardLayoutW,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput,
    VK_LCONTROL,
};
use windows::Win32::UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
use windows::core::w;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::windows::EventLoopBuilderExtWindows;
use winit::window::{Window, WindowId};

const CTRL: u16 = 0x1D;
const ALT: u16 = 0x38;
const ALT_GR: u16 = 0xE038;
const WINDOWS: u16 = 0xE05B;
const TAB: u16 = 0x0F;
const F4: u16 = 0x3E;
const A: u16 = 0x1E;
const D: u16 = 0x20;
const Q: u16 = 0x10;

#[derive(Default)]
struct Shared {
    is_focused: AtomicBool,
    is_over: AtomicBool,
    /// How many milliseconds each turn of the event loop takes, as if it was drawing.
    busy: AtomicU64,
    /// The middle of the window.
    center: Mutex<(i32, i32)>,
    /// What reached the window itself.
    reached: Mutex<Vec<String>>,
}

struct App {
    shared: Arc<Shared>,
    window: Option<Window>,
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let attributes = Window::default_attributes().with_inner_size(PhysicalSize::new(400, 300));
        let window = event_loop.create_window(attributes).unwrap();
        window.focus_window();
        self.window = Some(window);
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::Focused(is_focused) => {
                if is_focused {
                    // It has an AltGr key, which the American one has not. Windows chooses one
                    // itself whenever a window gets the keyboard, so earlier would be too early.
                    // SAFETY: it changes the layout for this thread.
                    unsafe { LoadKeyboardLayoutW(w!("00000407"), KLF_ACTIVATE) }.unwrap();
                }
                self.shared.is_focused.store(is_focused, Ordering::SeqCst);
            }
            WindowEvent::CloseRequested => self.shared.reached.lock().push("close".to_owned()),
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let key = |state| format!("{:?} {state:?}", event.physical_key);
                let mut reached = self.shared.reached.lock();
                // winit does not always hide the end of the Ctrl that Windows makes up for
                // AltGr. A key that goes up without having gone down means nothing.
                if event.state.is_pressed() || reached.contains(&key(ElementState::Pressed)) {
                    reached.push(key(event.state));
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.shared.is_over.load(Ordering::SeqCst) {
            event_loop.exit();
        }
        if let Some(window) = &self.window {
            let (corner, size) = (window.inner_position().unwrap(), window.inner_size());
            *self.shared.center.lock() =
                (corner.x + size.width as i32 / 2, corner.y + size.height as i32 / 2);
        }
        std::thread::sleep(Duration::from_millis(self.shared.busy.load(Ordering::SeqCst)));
        let soon = Instant::now() + Duration::from_millis(5);
        event_loop.set_control_flow(ControlFlow::WaitUntil(soon));
    }
}

/// Ends the event loop, also when the test fails.
struct EndsLoop(Arc<Shared>);

impl Drop for EndsLoop {
    fn drop(&mut self) {
        self.0.is_over.store(true, Ordering::SeqCst);
    }
}

fn key(code: u16, pressed: bool) -> INPUT {
    let mut flags = KEYEVENTF_SCANCODE;
    if code & 0xE000 != 0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !pressed {
        flags |= KEYEVENTF_KEYUP;
    }
    let flags: KEYBD_EVENT_FLAGS = flags;
    let ki = KEYBDINPUT { wScan: code & 0xFF, dwFlags: flags, ..Default::default() };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn mouse(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    let mi = MOUSEINPUT { dwFlags: flags, ..Default::default() };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}

/// All at once, as some mice and programs do.
fn send(inputs: &[INPUT]) {
    // SAFETY: they are complete, and the size is that of one of them.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "Windows takes them");
}

/// Holds these keys, one after the other, and lets go of them again.
fn chord(codes: &[u16]) -> Vec<(u16, bool)> {
    let down = codes.iter().map(|code| (*code, true));
    down.chain(codes.iter().rev().map(|code| (*code, false))).collect()
}

fn play(keys: &[(u16, bool)], gap: Duration) {
    if gap.is_zero() {
        send(&keys.iter().map(|(code, pressed)| key(*code, *pressed)).collect::<Vec<_>>());
        return;
    }
    for (code, pressed) in keys {
        send(&[key(*code, *pressed)]);
        std::thread::sleep(gap);
    }
}

struct Desktop {
    shared: Arc<Shared>,
    keys: RawKeys,
}

impl Desktop {
    /// Long enough for the slowest turn of the event loop here.
    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(300));
    }

    fn claim(&self, claim: Claim) {
        self.keys.claim_for(ViewportId::ROOT, claim);
        self.settle();
    }

    /// What arrived since the last time.
    fn heard(&self) -> Vec<(u16, bool)> {
        self.settle();
        self.keys
            .take_for(ViewportId::ROOT)
            .into_iter()
            .map(|key| (key.scancode, key.pressed))
            .collect()
    }

    fn gets(&self, keys: &[(u16, bool)], gap: Duration, what: &str) {
        play(keys, gap);
        let (heard, reached) = (self.heard(), self.shared.reached.lock().clone());
        assert_eq!(heard, keys, "{what}. The window itself got {reached:?}");
        assert_eq!(reached, Vec::<String>::new(), "{what}");
        assert!(self.shared.is_focused.load(Ordering::SeqCst), "{what}: the window is in front");
    }

    fn run(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.shared.is_focused.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the window did not come to the front");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.claim(Claim::InWindow);
        for busy in [0, 16, 60] {
            self.shared.busy.store(busy, Ordering::SeqCst);
            for gap in [0, 10, 30].map(Duration::from_millis) {
                let what = |name: &str| format!("{name}, {gap:?} apart, busy for {busy} ms");
                self.gets(&chord(&[ALT, F4]), gap, &what("Alt+F4"));
                self.gets(&chord(&[WINDOWS, D]), gap, &what("Windows+D"));
                let typed = chord(&[A]).repeat(20);
                self.gets(&typed, gap / 5, &what("a letter, again and again"));
            }
            self.alt_gr(busy);
            self.ctrl_click(busy);
        }
        self.claim(Claim::FullScreen);
        self.gets(&chord(&[ALT, TAB]), Duration::ZERO, "Alt+Tab in full screen");

        // The desktop goes away while someone holds these.
        play(&[(ALT, true), (F4, true)], Duration::ZERO);
        self.settle();
        self.claim(Claim::Nothing);
        play(&[(F4, true), (F4, true), (F4, false)], Duration::ZERO);
        self.settle();
        assert!(!self.shared.reached.lock().contains(&"close".to_owned()));
        play(&[(ALT, false)], Duration::ZERO);
        self.settle();
        self.keys.take_for(ViewportId::ROOT);
        self.shared.reached.lock().clear();
        play(&chord(&[A]), Duration::ZERO);
        assert_eq!(self.heard(), []);
        assert_eq!(self.shared.reached.lock().len(), 2, "the window has the keyboard again");
    }

    /// Windows makes up a Ctrl for it.
    fn alt_gr(&self, busy: u64) {
        play(&[(ALT_GR, true)], Duration::ZERO);
        self.settle();
        // SAFETY: it only reads the state of a key.
        let is_ctrl_made_up = unsafe { GetAsyncKeyState(VK_LCONTROL.0.into()) } < 0;
        play(&[(ALT_GR, false)], Duration::ZERO);
        assert!(is_ctrl_made_up, "otherwise this shows nothing");
        assert_eq!(self.heard(), chord(&[ALT_GR]));
        let keys = chord(&[ALT_GR, Q]).repeat(10);
        self.gets(&keys, Duration::ZERO, &format!("AltGr+Q, busy for {busy} ms"));
        self.gets(&keys, Duration::from_millis(3), &format!("AltGr+Q, slowly, busy for {busy} ms"));
    }

    fn ctrl_click(&self, busy: u64) {
        let (x, y) = *self.shared.center.lock();
        // SAFETY: it only moves the pointer.
        unsafe { SetCursorPos(x, y) }.unwrap();
        self.settle();
        self.keys.take_for(ViewportId::ROOT);
        for step in [key(CTRL, true), mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)] {
            send(&[step]);
            std::thread::sleep(Duration::from_millis(20));
        }
        send(&[key(CTRL, false)]);
        self.settle();
        let heard: Vec<_> = self
            .keys
            .take_for(ViewportId::ROOT)
            .iter()
            .map(|key| (key.scancode, key.after))
            .collect();
        assert_eq!(heard, [(CTRL, 0), (CTRL, 2)], "Ctrl and a click, busy for {busy} ms");
    }
}

/// Only looks how winit has set things up, without a window.
#[derive(Default)]
struct Looks(Option<bool>);

impl ApplicationHandler<UserEvent> for Looks {
    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.0 = Some(listens_to_devices());
        event_loop.exit();
    }
}

/// Whether this program hears of keyboards and mice other than through its window.
fn listens_to_devices() -> bool {
    let mut count = 0;
    let size = size_of::<RAWINPUTDEVICE>() as u32;
    // SAFETY: without room for them, it only counts.
    unsafe { GetRegisteredRawInputDevices(None, &mut count, size) };
    count > 0
}

/// Otherwise Windows does not call the hook for keys to our own window, as others found.
#[test]
fn the_window_does_not_listen_to_the_keyboard_itself() {
    let events = EventLoop::<UserEvent>::with_user_event().with_any_thread(true).build().unwrap();
    assert!(listens_to_devices(), "winit does by itself, or this shows nothing");
    let mut app = Looks::default();
    events.run_app(&mut WithRawKeys::new(&mut app, RawKeys::default())).unwrap();
    assert_eq!(app.0, Some(false));
}

#[test]
#[ignore = "presses keys on this computer"]
fn a_desktop_gets_every_key_once_and_in_order() {
    assert!(std::env::var_os("CI").is_some(), "Someone may be using this computer.");
    let shared = Arc::<Shared>::default();
    let keys = RawKeys::default();
    let desktop = Desktop { shared: shared.clone(), keys: keys.clone() };
    let events = EventLoop::<UserEvent>::with_user_event().with_any_thread(true).build().unwrap();
    let person = std::thread::spawn(move || {
        let _end = EndsLoop(desktop.shared.clone());
        desktop.run();
    });
    events.run_app(&mut WithRawKeys::new(App { shared, window: None }, keys)).unwrap();
    person.join().unwrap();
}
