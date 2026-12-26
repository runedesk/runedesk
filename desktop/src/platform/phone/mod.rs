//! RuneDesk on a phone or a tablet: how it starts there, and what egui leaves to the
//! program. That is the keyboard on the screen, the clipboard, what covers the edges of
//! the screen, and files.

#[cfg(target_os = "android")]
#[path = "android.rs"]
mod system;
#[cfg(target_os = "ios")]
#[path = "ios.rs"]
mod system;

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::{NativeOptions, UserEvent};
use egui::{
    Context, Event, FullOutput, OutputCommand, Plugin, RawInput, SafeAreaInsets, Theme,
    ViewportCommand, ViewportId,
};
use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;
use winit::event_loop::EventLoop;

use super::files::{Local, Pick, free};
use super::keyboard::{RawKeys, WithRawKeys};
use super::paths::{self, AppPaths};
use crate::crash;
use crate::start::services;
use crate::ui::App;
use crate::updates::Aftermath;

pub use system::main;
#[cfg(target_os = "android")]
pub use system::{can_verify, verify};

/// The window, and what it has not heard of yet.
static WINDOW: Mutex<Window> = Mutex::new(Window { context: None, events: Vec::new() });

struct Window {
    context: Option<Context>,
    events: Vec<Event>,
}

/// Runs until the system ends it, which does not tell anyone.
fn run(events: EventLoop<UserEvent>, options: NativeOptions) -> Result<(), Box<dyn Error>> {
    log::set_logger(&Ending)?;
    log::set_max_level(LevelFilter::Error);
    let paths = AppPaths::for_user()?;
    crash::record(&paths);
    // The library reports it too if this fails, with a window to do so.
    let _ = paths.prepare();
    // The copies of the last time. Nobody has to hear that there are none.
    let _ = fs::remove_dir_all(copies());
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let handle = runtime.handle().clone();
    // Held until the end, although nobody waits for the last save here. It is quick, and
    // the system gives nobody the time.
    let (saving, _saved) = mpsc::channel();
    let raw_keys = RawKeys::default();
    let keys = raw_keys.clone();
    let create: eframe::AppCreator = Box::new(move |context| {
        raw_keys.wake(context.egui_ctx.clone());
        WINDOW.lock().context = Some(context.egui_ctx.clone());
        context.egui_ctx.add_plugin(Phone::default());
        let aftermath = Aftermath::default();
        let services = services(paths, handle, context, saving, raw_keys, aftermath)?;
        Ok(Box::new(App::new(&context.egui_ctx, services)))
    });
    let app = eframe::create_native("RuneDesk", options, create, &events);
    events.run_app(&mut WithRawKeys::new(app, keys))?;
    Ok(())
}

/// Hears why eframe ends the program, which it only writes into the log. Without this, the app
/// would just go away on Android. On iOS no program can end itself, so the screen would stay
/// black.
struct Ending;

impl Log for Ending {
    fn enabled(&self, about: &Metadata) -> bool {
        about.level() == Level::Error && about.target() == "eframe::native::run"
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let reason = record.args().to_string();
            eprintln!("{reason}");
            system::fail(&reason);
        }
    }

    fn flush(&self) {}
}

/// Tells the window of something in the next frame, which starts now.
fn tell(events: impl IntoIterator<Item = Event>) {
    let mut window = WINDOW.lock();
    window.events.extend(events);
    let context = window.context.clone();
    // Whoever draws takes the lock too.
    drop(window);
    if let Some(context) = context {
        context.request_repaint();
    }
}

pub fn paste() {
    tell(system::paste().map(Event::Paste));
}

/// Stands between egui and what it knows of the system.
#[derive(Default)]
struct Phone {
    edges: SafeAreaInsets,
    is_typing: bool,
    is_dark: Option<bool>,
}

impl Plugin for Phone {
    fn debug_name(&self) -> &'static str {
        "phone"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        input.events.append(&mut WINDOW.lock().events);
        if let Some(edges) = input.safe_area_insets {
            self.edges = edges;
        }
        input.safe_area_insets = Some(system::edges(self.edges, ctx.pixels_per_point()));
        input.system_theme = Some(if system::is_dark() { Theme::Dark } else { Theme::Light });
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        let is_typing = output.platform_output.ime.is_some();
        // Someone can hide the keyboard without leaving the field. A tap brings it back.
        let is_wanted_again = is_typing && ctx.input(|input| input.pointer.any_click());
        if is_typing != self.is_typing || is_wanted_again {
            system::show_keyboard(is_typing);
        }
        self.is_typing = is_typing;
        if cfg!(target_os = "android") {
            // winit would hide the keyboard whenever egui starts over with a text.
            output.platform_output.ime = None;
        }

        let is_dark = ctx.theme() == Theme::Dark;
        if self.is_dark.replace(is_dark) != Some(is_dark) {
            system::set_dark(is_dark);
        }
        output.platform_output.commands.retain(|command| match command {
            OutputCommand::CopyText(text) => {
                system::copy(text);
                false
            }
            _ => true,
        });
        let Some(viewport) = output.viewport_output.get_mut(&ViewportId::ROOT) else { return };
        viewport.commands.retain(|command| match command {
            ViewportCommand::RequestPaste => {
                paste();
                false
            }
            ViewportCommand::Minimized(true) => {
                system::leave();
                false
            }
            _ => true,
        });
    }
}

/// Where files wait that someone chose. RuneDesk only ever gets to see copies.
fn copies() -> PathBuf {
    std::env::temp_dir().join("chosen")
}

/// Works like the one for computers, but new files go to where the system keeps downloads.
pub fn pick_local<W>(_window: &W, which: Local, answer: Answer) {
    match which {
        Local::Existing => system::choose(answer),
        Local::New(name) => {
            let folder = system::downloads();
            answer(
                folder
                    .filter(|folder| fs::create_dir_all(folder).is_ok())
                    .map(|folder| free(&folder, &name)),
            );
        }
    }
}

type Answer = Box<dyn FnOnce(Option<PathBuf>) + Send>;

/// Works like the one for computers.
pub fn pick<W>(_window: &W, what: Pick, answer: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    system::choose(Box::new(move |path| {
        answer(path.and_then(|path| match what {
            // The session needs it every time, and copies do not last.
            Pick::KeyFile => keep_key(&path).ok(),
            Pick::LegacyProfile | Pick::SshConfig | Pick::KnownHosts | Pick::SharedFolder => {
                Some(path)
            }
        }));
    }));
}

/// Moves a key to where only RuneDesk gets at it. The path starts with `~`, because the
/// folder behind that has another name after an update of RuneDesk on some systems.
fn keep_key(chosen: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let not_found = || io::Error::from(io::ErrorKind::NotFound);
    let home = paths::home().ok_or_else(not_found)?;
    let name = chosen.file_name().ok_or_else(not_found)?.to_string_lossy();
    let folder = home.join(".ssh");
    fs::create_dir_all(&folder)?;
    let kept = free(&folder, &name);
    fs::rename(chosen, &kept)?;
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o600))?;
    let short = kept.strip_prefix(&home).map_err(io::Error::other)?;
    Ok(Path::new("~").join(short))
}
