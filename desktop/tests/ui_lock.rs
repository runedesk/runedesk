//! RuneDesk while it is locked: what opens it, and what stays hidden until then.

mod harness;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use egui::Key;
use egui_kittest::kittest::Queryable;
use harness::{CTRL, Desktop, Gate, LOCKED, Memory, Options, Scene, Slow};
use runedesk::librarian::Notice;
use runedesk::platform::verify::VerifyError;
use runedesk::platform::window::ParentWindow;
use runedesk::runtime::{Input, Progress, SecretAnswer};
use runedesk::store::SecretOwner;
use runedesk::ui::Event;
use runedesk::workspace::{Question, SecretKind, SecretRequest};

const SWITCH: &str = "Lock RuneDesk";
const FORGET: &str = "Forget all secrets…";
const SECRET: &str = "synthetic-reveal-me";
const QUARTER: Duration = Duration::from_secs(15 * 60);

/// Its settings ask for a lock after 15 minutes.
fn shared() -> Options {
    Options { fixture: Some("shared-credentials.json"), ..Options::default() }
}

fn unavailable() -> Result<(), VerifyError> {
    Err(VerifyError::Unavailable("No way to verify you here.".into()))
}

#[test]
fn it_asks_as_soon_as_it_opens_and_shows_nothing_before() {
    static PROMPT: Gate = Gate::open();
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    fn verify(_: ParentWindow, reason: &str) -> Result<(), VerifyError> {
        assert_eq!(reason, "Unlock RuneDesk");
        ASKED.fetch_add(1, Ordering::Relaxed);
        PROMPT.pass();
        Ok(())
    }
    let prompt = PROMPT.close();
    let mut desktop = Desktop::new(Options { verify, ..shared() }.locked());
    desktop.settle();
    assert_eq!(ASKED.load(Ordering::Relaxed), 1, "it asks once, and nobody clicked");
    assert!(desktop.shows(LOCKED) && !desktop.is_enabled("Unlock"));
    for hidden in ["Sessions", "Settings", "web-a", "New session"] {
        assert!(!desktop.shows(hidden) && !desktop.paints(hidden), "{hidden}");
    }
    desktop.press_with(CTRL, Key::K);
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    desktop.settle();
    assert!(desktop.shows(LOCKED) && desktop.connects().is_empty());

    drop(prompt);
    desktop.wait_gone(LOCKED);
    assert_eq!(desktop.listed().len(), 4);
    desktop.type_text("web-b");
    assert_eq!(desktop.listed(), ["web-b"], "the search has the keyboard, and was empty");
}

#[test]
fn whoever_gives_up_stays_outside_and_can_try_again() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    fn verify(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        match ASKED.fetch_add(1, Ordering::Relaxed) {
            0 => Err(VerifyError::Canceled),
            1 => Err(VerifyError::Refused),
            _ => Ok(()),
        }
    }
    let mut desktop = Desktop::new(Options { verify, ..shared() }.locked());
    desktop.wait_for("Verification was canceled.");
    desktop.settle();
    assert_eq!(ASKED.load(Ordering::Relaxed), 1, "it does not ask again by itself");
    assert!(desktop.shows(LOCKED) && !desktop.shows(FORGET), "the system could unlock it");
    // The button has the keyboard.
    desktop.press(Key::Enter);
    desktop.wait_for("Verification failed.");
    assert!(desktop.shows(LOCKED) && !desktop.shows("canceled"));
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
}

#[test]
fn it_only_locks_for_someone_who_wants_that() {
    let mut desktop = Desktop::new(shared());
    assert!(!desktop.shows("Lock"));
    desktop.skip(4 * QUARTER);
    assert!(!desktop.shows(LOCKED));
    desktop.click("Settings");
    assert!(!desktop.shows("Lock it by itself"));
    desktop.click(SWITCH);
    desktop.wait_for("Lock it by itself");
    assert!(!desktop.shows(LOCKED), "not right away");
    // This has nothing to do with the settings that anyone may restore.
    desktop.click("Restore default settings");
    desktop.click("Restore defaults");
    desktop.settle();

    let mut desktop = desktop.restart_with(Options { verify: harness::canceled, ..shared() });
    desktop.wait_for("Verification was canceled.");
    assert!(desktop.shows(LOCKED));
    let mut desktop = desktop.restart();
    desktop.wait_gone(LOCKED);
    desktop.click("Settings");
    desktop.click(SWITCH);
    desktop.wait_gone("Lock it by itself");
    let desktop = desktop.restart_with(Options { verify: harness::canceled, ..shared() });
    assert!(!desktop.shows(LOCKED));
}

#[test]
fn turning_it_on_or_off_needs_someone_to_be_verified() {
    let mut desktop = Desktop::new(Options { verify: harness::canceled, ..shared() });
    desktop.click("Settings");
    desktop.click(SWITCH);
    desktop.wait_for("Verification was canceled.");
    desktop.settle();
    assert!(!desktop.shows("Lock it by itself"));

    static ASKED: AtomicUsize = AtomicUsize::new(0);
    fn once(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        let is_first = ASKED.fetch_add(1, Ordering::Relaxed) == 0;
        if is_first { Ok(()) } else { Err(VerifyError::Canceled) }
    }
    let mut desktop = Desktop::unlocked(Options { verify: once, ..shared() });
    desktop.click("Settings");
    desktop.click(SWITCH);
    desktop.wait_for("Verification was canceled.");
    desktop.settle();
    assert!(desktop.shows("Lock it by itself"));
}

#[test]
fn the_button_hides_every_session_and_the_connections_go_on() {
    let mut desktop = Desktop::unlocked(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "visible");
    desktop.typed(&connect);
    desktop.click("Lock");
    assert!(desktop.shows(LOCKED) && desktop.shows("Open connections keep running."));
    for hidden in ["web-a", "visible", "Sessions"] {
        assert!(!desktop.shows(hidden) && !desktop.paints(hidden), "{hidden}");
    }
    assert!(desktop.terminals("web-a").is_empty());
    desktop.settle();
    assert!(desktop.shows(LOCKED), "it asks when someone wants to come back, not before");
    desktop.type_text("lost");
    desktop.print(&connect, " and more");
    assert_eq!(desktop.typed(&connect), "");
    assert_eq!(desktop.ended(), []);

    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    assert_eq!(desktop.terminals("web-a"), ["visible and more"], "back where they were");
    desktop.type_text("on");
    assert_eq!(desktop.typed(&connect), "on");
}

#[test]
fn a_key_that_is_still_down_does_not_open_it_again() {
    let mut desktop = Desktop::unlocked(shared());
    desktop.focus("Lock");
    for _ in 0..3 {
        desktop.window.key_down(Key::Enter);
        desktop.window.run_ok();
    }
    desktop.settle();
    assert!(desktop.shows(LOCKED));
    desktop.window.key_up(Key::Enter);
    desktop.press(Key::Enter);
    desktop.wait_gone(LOCKED);
}

#[test]
fn work_in_another_window_keeps_every_window_open_until_they_lock_together() {
    let mut desktop = Desktop::unlocked(shared());
    let connect = desktop.open("web-a");
    let mut child = desktop.detach("web-a");
    child.step();
    desktop.skip(QUARTER - Duration::from_secs(1));
    child.send(egui::Event::Text("here".into()));
    assert_eq!(desktop.typed(&connect), "here");
    desktop.skip(Duration::from_secs(2));
    assert!(!desktop.shows(LOCKED));
    desktop.runs_hidden(QUARTER);
    child.send(egui::Event::Text("lost".into()));
    assert!(child.paints(LOCKED));
    assert!(!child.paints("Back to main window"));
    assert_eq!(desktop.typed(&connect), "");
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    assert!(desktop.shows(LOCKED));
    let builder = &desktop.window.output().viewport_output[&child.id].builder;
    assert_eq!(builder.title.as_deref(), Some("RuneDesk"));
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    child.step();
    child.send(egui::Event::Text("back".into()));
    assert_eq!(desktop.typed(&connect), "back");
    assert_eq!(desktop.connects().len(), 1);
}

#[test]
fn it_locks_when_nobody_was_here_for_long() {
    let mut desktop = Desktop::unlocked(shared());
    let connect = desktop.open("web-a");
    desktop.skip(QUARTER - Duration::from_secs(1));
    desktop.print(&connect, "traffic");
    assert!(!desktop.shows(LOCKED));
    desktop.settle();
    let output = &desktop.window.output().viewport_output[&egui::ViewportId::ROOT];
    assert!(output.repaint_delay <= Duration::from_secs(1), "it wakes up for that");
    // Too late to count.
    desktop.window.key_press(Key::ArrowDown);
    desktop.skip(Duration::from_secs(1));
    assert!(desktop.shows(LOCKED));
    desktop.settle();
    assert!(desktop.shows(LOCKED), "nobody is here to answer");
}

#[test]
fn a_search_is_over_after_the_lock() {
    let mut desktop = Desktop::unlocked(shared());
    let connect = desktop.open("web-a");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web");
    desktop.skip(QUARTER);
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&connect), "ls");
}

#[test]
fn someone_can_choose_when_it_locks() {
    let mut desktop = Desktop::unlocked(shared());
    desktop.click("Settings");
    desktop.click("Lock it by itself");
    desktop.click("After 30 minutes without input");
    desktop.wait_until_saved("the choice", |it| it.settings.auto_lock_minutes == 30);
    desktop.settle();
    desktop.skip(Duration::from_secs(29 * 60));
    assert!(!desktop.shows(LOCKED));
    desktop.skip(Duration::from_secs(60));
    assert!(desktop.shows(LOCKED));
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    desktop.click("Lock it by itself");
    desktop.click("Only when RuneDesk opens");
    desktop.wait_until_saved("the choice", |it| it.settings.auto_lock_minutes == 0);
    desktop.settle();
    desktop.skip(10 * QUARTER);
    assert!(!desktop.shows(LOCKED));
}

#[test]
fn a_hidden_window_locks_in_time() {
    let mut desktop = Desktop::unlocked(shared());
    // The last thing that happens before somebody minimizes the window.
    desktop.window.key_press(Key::ArrowDown);
    desktop.window.step();
    for _ in 0..15 {
        // Something arrives from a server all the time.
        desktop.runs_hidden(Duration::from_secs(60));
    }
    desktop.window.run_ok();
    assert!(desktop.shows(LOCKED));
}

#[test]
fn it_never_locks_when_nothing_could_unlock_it() {
    let verify = |_: ParentWindow, _: &str| unavailable();
    let mut desktop = Desktop::new(Options { can_verify: unavailable, verify, ..shared() });
    desktop.save_login();
    desktop.wait_for("Nothing could unlock it for now. No way to verify you here.");
    assert!(!desktop.is_enabled(SWITCH));

    // A reveal still needs the check, until someone says otherwise.
    desktop.click("Reveal");
    desktop.wait_until("the refusal shows", |window| {
        window.query_all_by_label("No way to verify you here.").next().is_some()
    });
    desktop.settle();
    assert!(!desktop.shows(SECRET));
    desktop.click("Verify it is you before each reveal");
    desktop.settle();
    assert!(!desktop.saved().settings.require_os_auth);
}

#[test]
fn it_stays_open_once_nothing_could_unlock_it_any_more() {
    static IS_BROKEN: AtomicBool = AtomicBool::new(false);
    fn verify(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        if IS_BROKEN.load(Ordering::Relaxed) { unavailable() } else { Ok(()) }
    }
    let mut desktop = Desktop::unlocked(Options {
        can_verify: || verify(ParentWindow(0), ""),
        verify,
        ..shared()
    });
    assert!(desktop.shows("Lock"));
    IS_BROKEN.store(true, Ordering::Relaxed);
    // It looks again whenever someone goes there.
    desktop.click("Settings");
    desktop.wait_for("For now it does not, because nothing could unlock it.");
    assert!(desktop.window.query_by_label("Lock").is_none());
    desktop.skip(4 * QUARTER);
    assert!(!desktop.shows(LOCKED));
    // Or nobody would get in the next time.
    assert!(desktop.is_enabled(SWITCH));
    desktop.click(SWITCH);
    desktop.wait_gone("Lock it by itself");
    let desktop = desktop.restart_with(Options { can_verify: unavailable, verify, ..shared() });
    assert!(!desktop.shows(LOCKED));
}

#[test]
fn whoever_cannot_get_in_gives_up_the_secrets_and_what_is_open() {
    static IS_BROKEN: AtomicBool = AtomicBool::new(false);
    fn verify(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        if IS_BROKEN.load(Ordering::Relaxed) { unavailable() } else { Ok(()) }
    }
    let mut desktop = Desktop::unlocked(Options { verify, ..shared() });
    desktop.save_login();
    let connects = [desktop.open("web-a"), desktop.open("web-b")];
    desktop.click("Lock");
    IS_BROKEN.store(true, Ordering::Relaxed);
    assert!(!desktop.shows(FORGET), "nobody has tried yet");
    desktop.click("Unlock");
    desktop.wait_for("Nothing can unlock it for now. No way to verify you here.");
    desktop.click(FORGET);
    assert!(desktop.shows("It also ends every open session"));
    desktop.click("Cancel");
    assert_eq!(desktop.ended(), []);
    desktop.click(FORGET);
    desktop.click("Forget all secrets");
    desktop.wait_gone(LOCKED);
    assert_eq!(desktop.ended(), connects.map(|connect| connect.connection));
    assert!(!desktop.shows("Close web-a") && !desktop.shows("Close web-b"));
    desktop.click("Sessions");
    assert_eq!(desktop.listed().len(), 4);
    desktop.click("Settings");
    assert!(!desktop.shows("Lock it by itself"), "it would be locked for good");
    assert!(desktop.shows("This secret is not saved here. Enter it again."));
    let mut desktop = desktop.restart_with(Options { verify, ..shared() });
    desktop.settle();
    assert!(!desktop.shows(LOCKED), "it stays that way");
}

#[test]
fn a_way_out_that_fails_says_so_where_someone_looks() {
    static DELETING: Gate = Gate::open();
    static IS_BROKEN: AtomicBool = AtomicBool::new(false);
    fn verify(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        if IS_BROKEN.load(Ordering::Relaxed) { unavailable() } else { Ok(()) }
    }
    let open_vault = |_: &Path| Ok(Box::new(Slow(Memory::default(), &DELETING)) as _);
    let mut desktop = Desktop::unlocked(Options { verify, open_vault, ..shared() });
    desktop.save_login();
    desktop.click("Lock");
    IS_BROKEN.store(true, Ordering::Relaxed);
    desktop.click("Unlock");
    desktop.wait_for(FORGET);
    let failed = |reason: &str| Event::Library(Notice::Failed(reason.to_owned()));
    desktop.deliver(failed("web-a did not work"));
    assert!(!desktop.shows("web-a did not work"), "that could name anything");

    let deleting = DELETING.close();
    desktop.click(FORGET);
    desktop.click("Forget all secrets");
    desktop.deliver(failed("no room"));
    assert!(desktop.shows(LOCKED) && desktop.shows("no room"));
    drop(deleting);
    desktop.wait_gone(LOCKED);
    assert!(desktop.shows("web-a did not work"), "it had to wait");
}

#[test]
fn an_answer_from_before_the_lock_reveals_nothing() {
    static PROMPT: Gate = Gate::open();
    fn verify(_: ParentWindow, reason: &str) -> Result<(), VerifyError> {
        if reason.contains("secret") {
            PROMPT.pass();
        }
        Ok(())
    }
    let answer = PROMPT.close();
    let mut desktop = Desktop::unlocked(Options { verify, ..shared() });
    desktop.reveal();
    desktop.settle();
    desktop.click("Lock");
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    desktop.click("Reveal");
    desktop.settle();
    answer.send(()).unwrap();
    desktop.settle();
    assert!(!desktop.shows(SECRET), "that was the first prompt");
    answer.send(()).unwrap();
    desktop.wait_for(SECRET);
}

#[test]
fn a_secret_that_is_being_read_does_not_show_after_the_lock() {
    static READING: Gate = Gate::open();
    static PROMPT: Gate = Gate::open();
    fn verify(_: ParentWindow, reason: &str) -> Result<(), VerifyError> {
        if reason.contains("secret") {
            PROMPT.pass();
        }
        Ok(())
    }
    let open_vault = |_: &Path| Ok(Box::new(Slow(Memory::default(), &READING)) as _);
    let mut desktop = Desktop::unlocked(Options { open_vault, verify, ..shared() });
    desktop.save_login();
    let read = READING.close();
    desktop.click("Reveal");
    desktop.settle();
    desktop.click("Lock");
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    let answer = PROMPT.close();
    desktop.click("Reveal");
    drop(read);
    desktop.settle();
    assert!(!desktop.shows(SECRET), "nobody has answered the second prompt");
    drop(answer);
    desktop.wait_for(SECRET);
}

#[test]
fn locking_wipes_a_password_that_is_being_typed() {
    let mut desktop = Desktop::unlocked(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    desktop.fill("Host", "fresh.example");
    desktop.fill("Username", "dev");
    desktop.fill("Password", "synthetic-1");
    desktop.rest();
    desktop.click("Lock");
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    assert_eq!(desktop.value("Password").as_deref(), Some(""));
    assert_eq!(desktop.value("Name").as_deref(), Some("fresh"), "the rest stays");
    desktop.fill("Password", "");
    desktop.press_with(CTRL, Key::Z);
    assert_eq!(desktop.value("Password").as_deref(), Some(""), "undo does not bring it back");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("dev@fresh.example");
    let library = desktop.saved();
    let saved = library.sessions.iter().find(|it| it.fields.name == "fresh").unwrap();
    assert!(!library.secrets.contains_key(&SecretOwner::SessionPassword(saved.id.clone())));
}

/// It needs the saved password at a moment when nobody may have it.
#[test]
fn a_connection_that_waited_goes_on_once_it_is_unlocked() {
    let mut desktop = Desktop::unlocked(shared());
    let connect = desktop.open("web-a");
    desktop.inputs(&connect);
    desktop.click("Lock");
    let request = SecretRequest {
        saved_but_locked: true,
        remember: Some(true),
        ..SecretRequest::new(SecretKind::Password { credential: None })
    };
    desktop.report(&connect, Progress::Asked(Question::Secret(request)));
    desktop.settle();
    let answers = desktop.inputs(&connect);
    let is_answer = |input: &Input| matches!(input, Input::Secret(_));
    assert!(desktop.shows(LOCKED) && !answers.iter().any(is_answer), "{answers:?}");
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    desktop.settle();
    let answers = desktop.inputs(&connect);
    let used = answers.iter().filter(|it| matches!(it, Input::Secret(SecretAnswer::UseSaved)));
    assert_eq!(used.count(), 1, "{answers:?}");
}

#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    let locked: fn() -> Options = || Options { verify: harness::canceled, ..shared() }.locked();
    let light: fn() -> Options = || {
        let prepare = Box::new(|store: &mut runedesk::store::Store| {
            let mut settings = store.load().unwrap().settings;
            settings.theme = runedesk::model::Theme::Light;
            store.save_settings(&settings).unwrap();
        });
        Options { verify: harness::canceled, prepare, ..shared() }.locked()
    };
    let lost: fn() -> Options = || Options { verify: |_, _| unavailable(), ..shared() }.locked();
    let open: fn() -> Options = || shared().locked();
    let scenes: Vec<Scene> = vec![
        ("locked", locked, |desktop| desktop.wait_for("Verification was canceled.")),
        ("locked-light", light, |desktop| desktop.wait_for("Verification was canceled.")),
        ("locked-lost", lost, |desktop| desktop.wait_for(FORGET)),
        ("locked-start-over", lost, |desktop| {
            desktop.wait_for(FORGET);
            desktop.click(FORGET);
        }),
        ("lock-given-up", lost, |desktop| {
            desktop.wait_for(FORGET);
            desktop.click(FORGET);
            desktop.click("Forget all secrets");
            desktop.wait_gone(LOCKED);
        }),
        ("lock-button", open, |desktop| {
            desktop.wait_gone(LOCKED);
            let connect = desktop.open("web-a");
            desktop.print(&connect, "dev@web-a:~$ ");
            desktop.click("Lock");
            desktop.wait_for("Open connections");
        }),
        ("lock-settings", open, |desktop| {
            desktop.wait_gone(LOCKED);
            desktop.click("Settings");
            desktop.click("Open deploy key");
        }),
        ("login-in-editor", open, |desktop| {
            desktop.wait_gone(LOCKED);
            desktop.focus_list();
            desktop.press(Key::E);
        }),
        ("login-form", open, |desktop| {
            desktop.wait_gone(LOCKED);
            desktop.click("Settings");
            desktop.click("Add a shared login…");
        }),
    ];
    harness::draw(scenes);
}

#[test]
fn the_lock_covers_the_whole_grid_and_gives_the_keyboard_back() {
    let mut desktop = Desktop::unlocked(shared());
    let first = desktop.open("web-a");
    desktop.split();
    let second = desktop.connects().pop().unwrap();
    desktop.report(&second, Progress::Opened);
    desktop.print(&first, "first pane");
    desktop.print(&second, "second pane");
    desktop.click("Lock");
    for text in ["web-a", "first pane", "second pane", "Session menu"] {
        assert!(!desktop.paints(text) && !desktop.shows(text), "{text}");
    }
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    assert_eq!(desktop.terminals("web-a"), ["first pane", "second pane"]);
    desktop.type_text("back");
    assert_eq!(desktop.typed(&first), "");
    assert_eq!(desktop.typed(&second), "back");
}
