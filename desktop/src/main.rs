//! Starts RuneDesk and shuts it down.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::ViewportBuilder;
use runedesk::connector::connector;
use runedesk::crash;
use runedesk::identity;
use runedesk::librarian::{self, Desk, OpenVault};
use runedesk::model::Millis;
use runedesk::platform::files::pick_local;
use runedesk::platform::fonts;
use runedesk::platform::instance::{self, Front, Start};
use runedesk::platform::keyboard::{RawKeys, WithRawKeys, lock_keys};
use runedesk::platform::paths::{self, AppPaths};
use runedesk::platform::security_key;
use runedesk::platform::verify::{can_verify, verify};
use runedesk::platform::viewer;
use runedesk::platform::window::{self, ParentWindow};
use runedesk::runtime::{Connections, Mailbox};
use runedesk::ui::{App, Event, Now, Services};
use runedesk::updates::{self, Aftermath, Releases};
use runedesk::vault;
use winit::event_loop::EventLoop;

const ICON: &[u8] = include_bytes!("../assets/icon.png");
/// How long the program may go on after its window closed, to save the last
/// changes and to say goodbye to servers.
const SHUTDOWN: Duration = Duration::from_secs(5);

const NO_WINDOW: &str = "RuneDesk could not open its window. It needs OpenGL 2.0 or newer.";

/// Closes once the library thread that holds it has saved everything.
type Saving = mpsc::Sender<()>;

fn main() -> ExitCode {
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

/// Waits for the library first. It is done when nobody can send it work any
/// more, which includes the connections that are still closing.
fn shut_down(saved: &mpsc::Receiver<()>, runtime: tokio::runtime::Runtime) {
    let deadline = Instant::now() + SHUTDOWN;
    // Nothing is ever sent. This ends when the library thread does.
    let _ = saved.recv_timeout(SHUTDOWN);
    runtime.shutdown_timeout(deadline.saturating_duration_since(Instant::now()));
}

fn services(
    paths: AppPaths,
    runtime: tokio::runtime::Handle,
    context: &eframe::CreationContext,
    saving: Saving,
    raw_keys: RawKeys,
    aftermath: Aftermath,
) -> std::io::Result<Services> {
    let (mailbox, inbox) = Mailbox::new(context.egui_ctx.clone());
    let data = paths.folder().to_owned();
    let desk = start_library(paths, vault::open_os_store, mailbox.clone(), saving)?;
    let events = mailbox.clone();
    let security_keys = security_key::system(ParentWindow::of(context));
    let connector =
        connector(desk.clone(), security_keys.sign.clone(), move |connection, progress| {
            events.send(Event::Connection(connection, progress));
        });
    let connections = Connections::new(runtime.clone(), connector);
    Ok(Services {
        desk,
        connections,
        runtime,
        mailbox,
        inbox,
        clock: Box::new(|| Now { instant: Instant::now(), millis: millis() }),
        zone: jiff::tz::TimeZone::system(),
        verify,
        can_verify,
        security_keys,
        pick_local: Box::new(pick_local),
        raw_keys,
        lock_keys,
        open_viewer: Box::new(viewer::open),
        updates: Arc::new(Releases::published()),
        find_fonts: fonts::find,
        aftermath,
        // Without one, `~` stays as typed and fails with the path in the message.
        home: paths::home().unwrap_or_default(),
        data,
        legacy_profiles: paths::legacy_profiles(),
    })
}

fn start_library(
    paths: AppPaths,
    open_vault: OpenVault,
    mailbox: Mailbox<Event>,
    saving: Saving,
) -> std::io::Result<Desk> {
    let notify = move |notice| {
        // Goes away together with the thread that owns this closure.
        let _held = &saving;
        mailbox.send(Event::Library(notice));
    };
    let (desk, _) = librarian::start(paths, open_vault, millis, notify)?;
    Ok(desk)
}

fn millis() -> Millis {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Millis::try_from(since.as_millis()).unwrap_or(Millis::MAX)
}

#[cfg(test)]
mod tests {
    use runedesk::librarian::{Request, SecretChange};
    use runedesk::model::SessionDraft;
    use runedesk::store::{SecretRef, Store};
    use runedesk::vault::{Secret, SecretError, SecretStore};

    use super::*;

    /// A keyring that takes its time.
    struct Slow;

    impl SecretStore for Slow {
        fn put(&self, _: &SecretRef, _: &Secret) -> Result<(), SecretError> {
            std::thread::sleep(Duration::from_millis(300));
            Ok(())
        }

        fn read(&self, _: &SecretRef) -> Result<Secret, SecretError> {
            Ok(Secret::new("synthetic".to_owned()))
        }

        fn delete(&self, _: &SecretRef) -> Result<(), SecretError> {
            Ok(())
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
    }

    /// In the order of `main`: the window goes away, and with it the last
    /// sender of requests. Then the program ends.
    #[test]
    fn the_last_save_is_finished_after_the_window_closed() {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths::at(directory.path().to_owned());
        let runtime = runtime();
        let (mailbox, inbox) = Mailbox::new(eframe::egui::Context::default());
        let (saving, saved) = mpsc::channel();
        let desk = start_library(paths.clone(), |_| Ok(Box::new(Slow)), mailbox, saving).unwrap();
        let mut fields = SessionDraft::new().fields;
        (fields.name, fields.host) = ("last".to_owned(), "last.example".to_owned());
        desk.send(Request::SaveSession {
            id: None,
            fields: Box::new(fields),
            password: SecretChange::Set(Secret::new("synthetic".to_owned())),
            passphrase: SecretChange::Keep,
            connect: false,
        });
        drop((desk, inbox));
        shut_down(&saved, runtime);

        let library = Store::open(&paths.database(), millis()).unwrap().load().unwrap();
        assert!(library.sessions.iter().any(|session| session.fields.name == "last"));
        assert_eq!(library.secrets.len(), 1, "the password is saved too");
    }
}
