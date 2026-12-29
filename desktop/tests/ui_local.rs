//! The terminal on this computer, in the window.

mod harness;

use std::time::Duration;

use egui::Key;
use egui_kittest::kittest::Queryable;
use harness::{CTRL, Desktop, Options, Scene, draw};
use runedesk::model::{Protocol, SessionDraft};
use runedesk::platform::files::Pick;
use runedesk::runtime::Progress;
use runedesk::store::Store;

#[cfg(windows)]
const PROGRAM: &str = "cmd /d";
#[cfg(not(windows))]
const PROGRAM: &str = "/bin/sh";

/// Saves a session that opens a terminal on this computer.
fn saves(name: &'static str) -> Box<dyn FnOnce(&mut Store)> {
    Box::new(move |store| {
        let mut fields = SessionDraft::new().fields;
        fields.name = name.to_owned();
        fields.protocol = Protocol::Local;
        fields.program = Some(PROGRAM.to_owned());
        store.create_session(fields, harness::NOW).unwrap();
    })
}

/// Waits until the shell has printed something, which arrives from a thread of its own.
fn wait_for_paint(desktop: &mut Desktop, text: &str) {
    for _ in 0..100 {
        if desktop.paints(text) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
        desktop.window.run_ok();
    }
    panic!("“{text}” is not on the screen");
}

#[test]
fn a_terminal_on_this_computer_opens_in_a_new_tab_without_being_saved() {
    let mut desktop = Desktop::new(Options::default());
    let sessions = desktop.listed();
    desktop.click("New tab");
    desktop.press(Key::Enter);
    let connect = desktop.connects().remove(0);
    assert_eq!(connect.target.session.fields.protocol, Protocol::Local);
    assert_eq!(connect.target.session.fields.program, None, "the usual shell");
    assert_eq!(connect.target.session.fields.working_directory, None);
    assert!(desktop.shows("Starting Local terminal…"));

    desktop.report(&connect, Progress::Failed("synthetic".to_owned()));
    assert!(desktop.shows("Could not start"));
    assert!(!desktop.shows("Edit session"), "there is nothing to edit");
    desktop.click("Start again");
    let again = desktop.connects().remove(1);
    desktop.report(&again, Progress::Opened);

    // Each one is another terminal, also from the search.
    desktop.click("Sessions");
    desktop.fill("Search sessions or commands", "local term");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 3);
    assert!(desktop.shows("Close Local terminal (2)"));
    desktop.click("Sessions");
    desktop.clear("Search sessions or commands");
    desktop.settle();
    assert_eq!(desktop.listed(), sessions);
    assert_eq!(desktop.saved().sessions.len(), sessions.len());
    assert!(!desktop.shows("went wrong"), "nobody minds that it is not in the library");
}

#[test]
fn a_shell_runs_in_the_window() {
    let prepare = saves("here");
    let options = Options { fixture: None, prepare, real: true, ..Options::default() };
    let mut desktop = Desktop::new(options);
    desktop.press(Key::Enter);
    wait_for_paint(&mut desktop, "Open");
    assert!(desktop.shows("Split"));
    // There is nothing to search before the shell has said something.
    desktop.wait_for("Search the output");
    // Only what a server has.
    for absent in ["Files", "Forwarding", "CPU"] {
        assert!(!desktop.shows(absent), "{absent}");
    }
    desktop.type_text(if cfg!(windows) { "set /a 40000+2" } else { "echo $((40000+2))" });
    desktop.press(Key::Enter);
    wait_for_paint(&mut desktop, "40002");
    desktop.type_text("exit");
    desktop.press(Key::Enter);
    desktop.wait_for("Session ended");
}

#[test]
fn the_form_asks_only_for_what_it_needs() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("tools");
    desktop.fill("Host", "kept.example");
    desktop.click("Local");
    for absent in ["Host", "Port", "Username", "Sign in with", "Test"] {
        assert!(desktop.window.query_by_label(absent).is_none(), "{absent}");
    }
    desktop.press_with(CTRL, Key::T);
    assert!(!desktop.shows("Enter a host"), "there is nothing to test");
    desktop.click("SSH");
    assert_eq!(desktop.value("Host").as_deref(), Some("kept.example"), "someone looked around");
    assert_eq!(desktop.value("Port").as_deref(), Some("22"));

    desktop.click("Local");
    desktop.fill("Program", " synthetic --flag ");
    desktop.click("Save & open");
    desktop.wait_for("Close tools");
    let connect = desktop.connects().remove(0);
    assert_eq!(connect.target.session.fields.program.as_deref(), Some("synthetic --flag"));
    let sessions = desktop.saved().sessions;
    let fields = &sessions.iter().find(|it| it.fields.name == "tools").unwrap().fields;
    assert_eq!((fields.protocol, fields.host.as_str()), (Protocol::Local, ""));
}

#[test]
fn a_local_folder_can_be_chosen_before_it_is_there() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("tools");
    desktop.fill("Start in folder", "~/server");
    desktop.click("Local");
    assert_eq!(desktop.value("Start in folder").as_deref(), Some(""));
    desktop.fill("Start in folder", "relative");
    desktop.click("Save & open");
    assert!(desktop.shows("Enter a full path"));
    assert!(desktop.connects().is_empty());
    let folder = desktop.home().join("work here");
    desktop.click("Browse…");
    assert_eq!(desktop.choose_own(Some(&folder)), Pick::WorkingDirectory);
    assert!(!desktop.shows("Enter a full path"));
    assert_eq!(desktop.value("Start in folder").as_deref(), folder.to_str());
    desktop.click("Save & open");
    desktop.wait_for("Close tools");
    let connect = desktop.connects().remove(0);
    assert_eq!(connect.target.session.fields.working_directory.as_deref(), folder.to_str());
}

#[test]
fn one_that_is_saved_is_found_and_has_no_address() {
    let mut desktop = Desktop::new(Options { prepare: saves("tools"), ..Options::default() });
    desktop.fill("Search sessions or commands", PROGRAM);
    assert_eq!(desktop.listed(), ["tools"]);
    desktop.right_click("tools");
    assert!(desktop.shows("Open") && !desktop.shows("Copy address"));
    desktop.click("Delete…");
    assert!(!desktop.shows("password"), "it never had one");
}

/// Pictures for people to look at: `cargo test --test ui_local -- --ignored`.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    let scenes: Vec<Scene> = vec![
        ("local-form", Options::default, |desktop| {
            desktop.press_with(CTRL, Key::N);
            desktop.type_text("Debian");
            desktop.click("Local");
        }),
        ("local-open", Options::default, |desktop| {
            desktop.click("New tab");
            desktop.press(Key::Enter);
            let connect = desktop.connects().remove(0);
            desktop.report(&connect, Progress::Opened);
            connect.terminal.lock().feed(
                b"PowerShell 7.5.4\r\n\x1b[32mPS\x1b[0m C:\\Users\\dev> Get-Date\r\n\r\n\
                  Wednesday, December 23, 2026 10:00:00\r\n\r\n\x1b[32mPS\x1b[0m C:\\Users\\dev> ",
            );
            desktop.report(&connect, Progress::Output);
        }),
    ];
    draw(scenes);
}
