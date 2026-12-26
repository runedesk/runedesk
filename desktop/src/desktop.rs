//! RuneDesk on a computer: one copy at a time, in a window, that can replace itself.

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::mpsc;

use eframe::egui::ViewportBuilder;
use runedesk::crash;
use runedesk::identity;
use runedesk::platform::instance::{self, Front, Start};
use runedesk::platform::keyboard::{RawKeys, WithRawKeys};
use runedesk::platform::paths::AppPaths;
use runedesk::platform::window;
use runedesk::start::{services, shut_down};
use runedesk::ui::App;
use runedesk::updates::{self, Aftermath};
use winit::event_loop::EventLoop;

const ICON: &[u8] = include_bytes!("../assets/icon.png");

const NO_WINDOW: &str = "RuneDesk could not open its window. It needs OpenGL 2.0 or newer.";

pub fn main() -> ExitCode {
    // First, because this process may only be here to put a new version in place.
    let launch = fastframe_update::intercept(&updates::CONFIG);
    if launch.arguments.get(1).is_some_and(|argument| argument == "--version") {
        let name = std::env::current_exe().map_or(identity::NAME, |path| identity::name_of(&path));
        println!("{name} {}", identity::VERSION);
        return ExitCode::SUCCESS;
    }
    instance::mark_running();
    let Err(error) = run(launch.into()) else { return ExitCode::SUCCESS };
    eprintln!("{error}");
    // Nobody sees the line above when RuneDesk was started from a menu.
    window::show_failure(&error.to_string());
    ExitCode::FAILURE
}

fn run(aftermath: Aftermath) -> Result<(), Box<dyn std::error::Error>> {
    let paths = AppPaths::for_user()?;
    crash::record(&paths);
    // The library reports it too if this fails, with a window to do so.
    let _ = paths.prepare();
    let front = Front::default();
    // Held until the library is closed.
    let Start::First(_guard) = instance::start(&paths, &front) else { return Ok(()) };
    let crashed = format!(
        "RuneDesk had an internal error and has to close. What you saved is kept. The file {} \
         says where in the program it was.",
        paths.crashes().display()
    );
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let handle = runtime.handle().clone();
    let (saving, saved) = mpsc::channel();
    let options = eframe::NativeOptions {
        // Test builds also compile the other renderer, which would win otherwise.
        renderer: eframe::Renderer::Glow,
        viewport: ViewportBuilder::default()
            .with_title("RuneDesk")
            .with_app_id(identity::NAME)
            .with_icon(eframe::icon_data::from_png_bytes(ICON)?)
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([720.0, 480.0]),
        window_builder: Some(Box::new(window::fit_to_screen)),
        ..Default::default()
    };
    let raw_keys = RawKeys::default();
    let keys = raw_keys.clone();
    // Only a log would say it otherwise when there is no window in the end.
    let failure = Rc::new(RefCell::new(Some(NO_WINDOW.to_owned())));
    let reason = failure.clone();
    let window_opened = front.clone();
    let create: eframe::AppCreator = Box::new(move |context| {
        raw_keys.wake(context.egui_ctx.clone());
        window_opened.opened(context.egui_ctx.clone());
        let services = services(paths, handle, context, saving, raw_keys, aftermath);
        *reason.borrow_mut() = services.as_ref().err().map(ToString::to_string);
        Ok(Box::new(App::new(&context.egui_ctx, services?)))
    });
    let events = EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let app = eframe::create_native("RuneDesk", options, create, &events);
    let mut window = WithRawKeys::new(app, keys);
    let result = crash::contain(|| events.run_app(&mut window));
    front.closed();
    // The app holds connections and the library, which end with it.
    drop(window);
    shut_down(&saved, runtime);
    result.ok_or(crashed)??;
    failure.take().map_or(Ok(()), |reason| Err(reason.into()))
}
