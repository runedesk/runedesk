//! What only Java can do on Android. `packaging/android/MainActivity.java` has the other
//! half.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

use eframe::{NativeOptions, UserEvent};
use egui::epaint::MarginF32;
use egui::{Event, ImeEvent, Key, Modifiers, SafeAreaInsets};
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jint;
use jni::{JNIEnv, JavaVM};
use parking_lot::Mutex;
use winit::event_loop::EventLoop;
use winit::platform::android::EventLoopBuilderExtAndroid;
use winit::platform::android::activity::AndroidApp;

use super::{Answer, copies, run, tell};
use crate::platform::verify::VerifyError;
use crate::platform::window::ParentWindow;

/// What Java calls the keys that make no letter.
const KEYS: [(jint, Key); 14] = [
    (19, Key::ArrowUp),
    (20, Key::ArrowDown),
    (21, Key::ArrowLeft),
    (22, Key::ArrowRight),
    (61, Key::Tab),
    (66, Key::Enter),
    (67, Key::Backspace),
    (92, Key::PageUp),
    (93, Key::PageDown),
    (111, Key::Escape),
    (112, Key::Delete),
    (122, Key::Home),
    (123, Key::End),
    (124, Key::Insert),
];

static ACTIVITY: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
/// What Java said of the screen last.
static SCREEN: Mutex<Screen> = Mutex::new(Screen { covered: [0; 4], is_dark: false });
/// Whoever waits for a file, and for the person to be verified.
static CHOSEN: Mutex<Option<Answer>> = Mutex::new(None);
static VERIFIED: Mutex<Option<Sender<Result<(), VerifyError>>>> = Mutex::new(None);

struct Screen {
    /// How many pixels the system or the keyboard covers on the left, at the top, on the
    /// right and at the bottom.
    covered: [jint; 4],
    is_dark: bool,
}

/// Android loads a library and calls [`android_main`] instead.
pub fn main() -> ExitCode {
    ExitCode::FAILURE
}

/// The activity calls this in a thread of its own.
// SAFETY: nothing else in the program has this name.
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // SAFETY: both pointers are valid as long as the activity is, which ends the program.
    let activity = unsafe {
        JavaVM::from_raw(app.vm_as_ptr().cast()).and_then(|vm| {
            let activity = JObject::from_raw(app.activity_as_ptr().cast());
            let activity = vm.attach_current_thread_permanently()?.new_global_ref(activity)?;
            Ok((vm, activity))
        })
    };
    let Ok(activity) = activity else { return eprintln!("There is no Java") };
    // There is one activity in the life of the program.
    let _ = ACTIVITY.set(activity);
    let events = EventLoop::<UserEvent>::with_user_event().with_android_app(app).build();
    let options = NativeOptions { renderer: eframe::Renderer::Glow, ..Default::default() };
    if let Err(error) = events.map_err(Into::into).and_then(|events| run(events, options)) {
        eprintln!("{error}");
        fail(&error.to_string());
    }
}

/// Says it in a window of Android, which stays when [`android_main`] ends.
pub fn fail(reason: &str) {
    call_with("fail", reason);
}

/// Calls something in the activity. Java prints why it did not work.
fn call<T>(work: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Option<T> {
    let (vm, activity) = ACTIVITY.get()?;
    let mut env = vm.attach_current_thread_permanently().ok()?;
    // This thread never returns to Java, which would free what the call leaves behind.
    let result = env.with_local_frame(8, |env| work(env, activity.as_obj()));
    if result.is_err() && env.exception_check().unwrap_or_default() {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result.ok()
}

fn call_plain(method: &str) {
    call(|env, activity| env.call_method(activity, method, "()V", &[])?.v());
}

fn call_with(method: &str, text: &str) {
    call(|env, activity| {
        let text = env.new_string(text)?;
        env.call_method(activity, method, "(Ljava/lang/String;)V", &[JValue::Object(&text)])?.v()
    });
}

fn call_if(method: &str, value: bool) {
    call(|env, activity| {
        env.call_method(activity, method, "(Z)V", &[JValue::Bool(value.into())])?.v()
    });
}

fn call_for_text(method: &str) -> Option<String> {
    call(|env, activity| {
        let text = env.call_method(activity, method, "()Ljava/lang/String;", &[])?.l()?;
        if text.is_null() {
            return Ok(None);
        }
        Ok(Some(String::from(env.get_string(&JString::from(text))?)))
    })
    .flatten()
}

pub fn edges(_known: SafeAreaInsets, pixels_per_point: f32) -> SafeAreaInsets {
    let covered = SCREEN.lock().covered;
    let [left, top, right, bottom] = covered.map(|pixels| pixels as f32 / pixels_per_point);
    SafeAreaInsets(MarginF32 { left, right, top, bottom })
}

pub fn is_dark() -> bool {
    SCREEN.lock().is_dark
}

pub fn set_dark(is_dark: bool) {
    call_if("setDark", is_dark);
}

pub fn show_keyboard(is_shown: bool) {
    call_if("showKeyboard", is_shown);
}

pub fn copy(text: &str) {
    call_with("copy", text);
}

pub fn paste() -> Option<String> {
    call_for_text("paste")
}

/// Goes back to whatever was on the screen before.
pub fn leave() {
    call_plain("leave");
}

pub fn downloads() -> Option<PathBuf> {
    call_for_text("downloads").map(PathBuf::from)
}

pub fn choose(answer: Answer) {
    // Only one can be open, so whoever asked before gets no answer any more.
    if let Some(earlier) = CHOSEN.lock().replace(answer) {
        earlier(None);
    }
    call_with("choose", &copies().to_string_lossy());
}

pub fn can_verify() -> Result<(), VerifyError> {
    let can = call(|env, activity| env.call_method(activity, "canVerify", "()Z", &[])?.z());
    if can == Some(true) {
        return Ok(());
    }
    let reason = "Set up a screen lock in the settings of this device to verify it is you.";
    Err(VerifyError::Unavailable(reason.to_owned()))
}

pub fn verify(_window: ParentWindow, reason: &str) -> Result<(), VerifyError> {
    can_verify()?;
    let (answer, answered) = channel();
    *VERIFIED.lock() = Some(answer);
    call_with("verify", reason);
    // Somebody else asked in the meantime if there is none.
    answered.recv().unwrap_or(Err(VerifyError::Canceled))
}

/// A key that went down and up.
fn stroke(key: Key) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    })
}

fn text(env: &mut JNIEnv, text: &JString) -> Option<String> {
    if text.is_null() {
        return None;
    }
    env.get_string(text).ok().map(String::from)
}

/// What the keyboard on the screen has written.
#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_typed(
    mut env: JNIEnv,
    _: JClass,
    typed: JString,
) {
    let Some(typed) = text(&mut env, &typed) else { return };
    let mut events = Vec::new();
    for piece in typed.split_inclusive('\n') {
        let line = piece.trim_end_matches('\n');
        if !line.is_empty() {
            events.push(Event::Text(line.to_owned()));
        }
        if line.len() < piece.len() {
            events.extend(stroke(Key::Enter));
        }
    }
    tell(events);
}

/// What it is still putting together, such as a word in Japanese.
#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_composing(
    mut env: JNIEnv,
    _: JClass,
    composing: JString,
) {
    let Some(text) = text(&mut env, &composing) else { return };
    tell([Event::Ime(ImeEvent::Preedit { text, active_range_chars: None })]);
}

/// A key without a letter.
#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_pressed(_: JNIEnv, _: JClass, code: jint) {
    if let Some((_, key)) = KEYS.iter().find(|(known, _)| *known == code) {
        tell(stroke(*key));
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_covered(
    _: JNIEnv,
    _: JClass,
    left: jint,
    top: jint,
    right: jint,
    bottom: jint,
) {
    SCREEN.lock().covered = [left, top, right, bottom];
    tell([]);
}

#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_darkened(
    _: JNIEnv,
    _: JClass,
    is_dark: jni::sys::jboolean,
) {
    SCREEN.lock().is_dark = is_dark != 0;
    tell([]);
}

/// The path of a copy, or nothing if there is none.
#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_chosen(
    mut env: JNIEnv,
    _: JClass,
    path: JString,
) {
    let path = text(&mut env, &path).map(PathBuf::from);
    let answer = CHOSEN.lock().take();
    if let Some(answer) = answer {
        answer(path);
    }
}

/// How the prompt ended. The codes are those of `BiometricPrompt`, and zero is a success.
#[unsafe(no_mangle)]
extern "system" fn Java_app_runedesk_mobile_MainActivity_verified(
    mut env: JNIEnv,
    _: JClass,
    code: jint,
    message: JString,
) {
    let message = text(&mut env, &message).unwrap_or_default();
    let result = match code {
        0 => Ok(()),
        // By the system, or by the person in two ways.
        5 | 10 | 13 => Err(VerifyError::Canceled),
        _ => Err(VerifyError::NotNow(format!("Android could not verify you: {message}"))),
    };
    if let Some(answer) = VERIFIED.lock().take() {
        // Nobody waits for it any more if the thread is gone.
        let _ = answer.send(result);
    }
}
