//! Hears of keys before Windows acts on them. No window hears of the Windows key
//! otherwise, and only a hook comes before that.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread::JoinHandle;

use egui::Modifiers;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, VIRTUAL_KEY, VK_CONTROL, VK_PACKET,
    VK_RSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION,
    KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_EXTENDED, LLKHF_UP, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::scancode::PhysicalKeyExtScancode;

use super::{EarlyKey, RawKeys};

thread_local! {
    /// Windows has no room for anything of ours when it calls the hook, but it calls it
    /// on the thread that set it up.
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

struct Listener {
    keys: RawKeys,
    /// The thread of the window that the keys are for.
    window: u32,
}

/// Works as long as this lives. Every key on this computer waits for it, so it should
/// only live while a remote desktop has the keyboard.
///
/// It has its own thread, because Windows takes away a hook that keeps keys waiting, and
/// a window that draws would.
pub struct Hook {
    thread: Option<JoinHandle<()>>,
    id: u32,
}

impl Hook {
    /// Call it on the thread of the window. Without a hook, Windows goes on as usual.
    pub fn new(keys: RawKeys) -> Option<Self> {
        // SAFETY: it only reads a number.
        let window = unsafe { GetCurrentThreadId() };
        let (ready, id) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("keyboard".to_owned())
            .spawn(move || listen(Listener { keys, window }, &ready))
            .ok()?;
        let id = id.recv().ok()?;
        Some(Self { thread: Some(thread), id })
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the thread runs until it gets this, and has a queue for it.
        let is_told = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();
        if let Some(thread) = self.thread.take()
            && is_told
        {
            let _ = thread.join();
        }
    }
}

/// Passes on keys until someone posts `WM_QUIT`. Says which thread this is once the
/// hook works.
fn listen(listener: Listener, ready: &mpsc::Sender<u32>) {
    let mut message = MSG::default();
    LISTENER.set(Some(listener));
    // SAFETY: the function has the signature for this kind of hook and stays where it is,
    // because it belongs to the program itself. The message outlives the calls.
    unsafe {
        let Ok(program) = GetModuleHandleW(None) else { return };
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(program.into()), 0);
        let Ok(hook) = hook else { return };
        // A thread has no queue before it first looks for a message.
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        if ready.send(GetCurrentThreadId()).is_ok() {
            // Windows calls the hook in here.
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
        }
        // It only fails for a hook that is gone already.
        let _ = UnhookWindowsHookEx(hook);
    }
}

unsafe extern "system" fn on_key(code: i32, message: WPARAM, key: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code, Windows passes such a key.
        let key = unsafe { &*(key.0 as *const KBDLLHOOKSTRUCT) };
        if LISTENER.with_borrow(|listener| listener.as_ref().is_some_and(|it| it.takes(key))) {
            return LRESULT(1);
        }
    }
    // SAFETY: these are the arguments for the next hook.
    unsafe { CallNextHookEx(None, code, message, key) }
}

impl Listener {
    fn takes(&self, key: &KBDLLHOOKSTRUCT) -> bool {
        let pressed = !key.flags.contains(LLKHF_UP);
        // What went down for a desktop goes up there, whatever is in front by then.
        if pressed && !self.is_in_front() {
            return false;
        }
        // SAFETY: it only reads the state of a key. Windows changes it after the hook.
        let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0.into()) } < 0;
        self.keys.early_key(EarlyKey {
            key: code(key),
            pressed,
            repeated: pressed && is_down(VIRTUAL_KEY(key.vkCode as u16)),
            held: Modifiers {
                alt: key.flags.contains(LLKHF_ALTDOWN),
                ctrl: is_down(VK_CONTROL),
                ..Modifiers::NONE
            },
            at: key.time,
        })
    }

    /// Whether the keyboard belongs to our window. Our own state may be a frame behind.
    fn is_in_front(&self) -> bool {
        // SAFETY: they only ask, and no window is an answer too.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), None) == self.window }
    }
}

/// Which key it is, or `None` if nobody pressed one.
fn code(key: &KBDLLHOOKSTRUCT) -> Option<KeyCode> {
    let name = VIRTUAL_KEY(key.vkCode as u16);
    // That is a character, for example from a program for dictation.
    if name == VK_PACKET {
        return None;
    }
    let scancode = match key.scanCode {
        // Some programs that press keys do not say which one it would be.
        // SAFETY: it only looks up a number.
        0 => unsafe { MapVirtualKeyW(key.vkCode, MAPVK_VK_TO_VSC_EX) },
        // It has the flag, but not the code of an extended one.
        code if name == VK_RSHIFT => code,
        code if key.flags.contains(LLKHF_EXTENDED) => code | 0xE000,
        code => code,
    };
    match PhysicalKey::from_scancode(scancode) {
        PhysicalKey::Code(code) => Some(code),
        // Windows makes up a Ctrl for AltGr, and lets go of Shift for the arrows of the
        // number pad. Both have codes that no key has. The computer over there does the
        // same by itself.
        PhysicalKey::Unidentified(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use egui::ViewportId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_CAPITAL, VK_F4, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_NUMLOCK,
        VK_PAUSE, VK_RCONTROL, VK_RMENU, VK_SNAPSHOT, VK_VOLUME_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{KBDLLHOOKSTRUCT_FLAGS, WM_KEYDOWN};

    use super::*;
    use crate::platform::keyboard::Claim;

    const DOWN: KBDLLHOOKSTRUCT_FLAGS = KBDLLHOOKSTRUCT_FLAGS(0);

    fn key(name: VIRTUAL_KEY, code: u32, flags: KBDLLHOOKSTRUCT_FLAGS) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT { vkCode: name.0.into(), scanCode: code, flags, ..Default::default() }
    }

    #[test]
    fn the_hook_knows_every_key_as_the_window_does() {
        for (name, scancode, flags, expected) in [
            (VK_LCONTROL, 0x1D, DOWN, Some(KeyCode::ControlLeft)),
            (VK_RCONTROL, 0x1D, LLKHF_EXTENDED, Some(KeyCode::ControlRight)),
            (VK_RMENU, 0x38, LLKHF_EXTENDED | LLKHF_ALTDOWN, Some(KeyCode::AltRight)),
            (VK_RSHIFT, 0x36, LLKHF_EXTENDED, Some(KeyCode::ShiftRight)),
            (VK_NUMLOCK, 0x45, LLKHF_EXTENDED, Some(KeyCode::NumLock)),
            (VK_PAUSE, 0x45, DOWN, Some(KeyCode::Pause)),
            (VK_SNAPSHOT, 0x37, LLKHF_EXTENDED, Some(KeyCode::PrintScreen)),
            (VK_SNAPSHOT, 0x54, LLKHF_ALTDOWN, Some(KeyCode::PrintScreen)),
            (VK_LEFT, 0x4B, DOWN, Some(KeyCode::Numpad4)),
            (VK_LWIN, 0x5B, LLKHF_EXTENDED, Some(KeyCode::SuperLeft)),
            // From a program that says nothing but the name.
            (VK_CAPITAL, 0, DOWN, Some(KeyCode::CapsLock)),
            (VK_LWIN, 0, DOWN, Some(KeyCode::SuperLeft)),
            // What Windows makes up for AltGr and for Shift with the number pad.
            (VK_LCONTROL, 0x21D, DOWN, None),
            (VK_LSHIFT, 0x22A, LLKHF_UP, None),
            // A character from a program for dictation.
            (VK_PACKET, 0x65, DOWN, None),
        ] {
            assert_eq!(code(&key(name, scancode, flags)), expected, "{name:?} {scancode:#X}");
        }
    }

    /// Nothing presses a key here. That would end up in the window in front.
    #[test]
    fn only_keys_for_a_desktop_are_kept_from_windows() {
        let keys = RawKeys::default();
        // SAFETY: they only ask.
        let in_front = unsafe { GetWindowThreadProcessId(GetForegroundWindow(), None) };
        let press = |name, code, flags| {
            let key = key(name, code, flags);
            let key = LPARAM(&raw const key as isize);
            // SAFETY: the key is what Windows passes, and it is there during the call.
            unsafe { on_key(HC_ACTION as i32, WPARAM(WM_KEYDOWN as usize), key) }.0 == 1
        };
        let heard =
            || keys.take_for(ViewportId::ROOT).iter().map(|key| key.scancode).collect::<Vec<_>>();
        LISTENER.set(Some(Listener { keys: keys.clone(), window: in_front }));
        assert!(!press(VK_LWIN, 0x5B, LLKHF_EXTENDED), "no desktop has the keyboard");
        keys.claim_for(ViewportId::ROOT, Claim::InWindow);
        assert!(press(VK_LWIN, 0x5B, LLKHF_EXTENDED));
        assert!(press(VK_LWIN, 0x5B, LLKHF_EXTENDED | LLKHF_UP));
        assert!(!press(VK_LMENU, 0x38, LLKHF_ALTDOWN));
        assert!(press(VK_F4, 0x3E, LLKHF_ALTDOWN));
        assert!(!press(VK_VOLUME_UP, 0x30, LLKHF_EXTENDED));
        assert_eq!(heard(), [0xE05B, 0xE05B, 0x38, 0x3E]);

        LISTENER.set(Some(Listener { keys: keys.clone(), window: in_front.wrapping_add(1) }));
        assert!(!press(VK_LWIN, 0x5B, LLKHF_EXTENDED), "another window is in front");
        assert!(press(VK_F4, 0x3E, LLKHF_ALTDOWN | LLKHF_UP), "it went down over there");
        assert_eq!(heard(), [0x3E]);
        LISTENER.take();
        assert!(!press(VK_LWIN, 0x5B, LLKHF_EXTENDED));
    }

    #[test]
    fn a_hook_ends_with_its_owner() {
        let keys = RawKeys::default();
        let hook = Hook::new(keys.clone()).expect("a hook");
        assert_eq!(std::sync::Arc::strong_count(&keys.0), 2);
        drop(hook);
        assert_eq!(std::sync::Arc::strong_count(&keys.0), 1, "its thread is over");
    }
}
