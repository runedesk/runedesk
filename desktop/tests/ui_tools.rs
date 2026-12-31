//! Forwards and statistics beside a terminal, as someone sees and uses them.

mod harness;
mod server;

use std::time::Duration;

use egui::{Key, Modifiers, Rect, Role, Vec2, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use harness::statistics::{sample, with_usage};
use harness::{CTRL, Desktop, Options, Scene};
use runedesk::forward::{Order, State};
use runedesk::metrics::limits::{Account, Claude, Limit, Limits, Order as UsageOrder, Reading};
use runedesk::metrics::{Report, Sample};
use runedesk::model::{ForwardDirection, ForwardId, ForwardRule, SessionId, Theme};
use runedesk::platform::paths::AppPaths;
use runedesk::runtime::{Connect, Input, Progress};
use runedesk::store::Store;
use server::tunnels::{Service, free_port, talk};
use server::{PASSWORD, Server, USER};

const CTRL_SHIFT: Modifiers = Modifiers::CTRL.plus(Modifiers::SHIFT);
const CHANGED: &str = "It was changed since. Stop it and start it again to use the change.";

/// What someone looks at, and what the connection hears of it.
struct Shell {
    connect: Connect,
}

/// What a connection was asked for since the last time, apart from its size.
#[derive(Default)]
struct Asked {
    keys: String,
    forwards: Vec<Order>,
    metrics: Vec<bool>,
    usage: Vec<UsageOrder>,
}

impl Shell {
    fn open(desktop: &mut Desktop) -> Self {
        Self { connect: desktop.open("build") }
    }

    /// The one that was started last, now that it is connected.
    fn latest(desktop: &mut Desktop) -> Self {
        let shell = Self { connect: desktop.connects().pop().unwrap() };
        desktop.report(&shell.connect, Progress::Opened);
        shell
    }

    fn asked(&self, desktop: &Desktop) -> Asked {
        let mut asked = Asked::default();
        for input in desktop.inputs(&self.connect) {
            match input {
                Input::Keys(keys) => asked.keys += &String::from_utf8(keys).unwrap(),
                Input::Forward(order) => asked.forwards.push(order),
                Input::Usage(order) => asked.usage.push(order),
                Input::Metrics(is_wanted) => asked.metrics.push(is_wanted),
                Input::Resized => {}
                other => panic!("{other:?}"),
            }
        }
        asked
    }

    /// Starts a forward and returns what the connection was asked for.
    fn start(&self, desktop: &mut Desktop, name: &str) -> ForwardRule {
        desktop.click(&format!("Start {name}"));
        match &self.asked(desktop).forwards[..] {
            [Order::Start(rule)] => rule.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn says(&self, desktop: &mut Desktop, rule: &ForwardRule, state: State) {
        desktop.report(&self.connect, Progress::Forward(rule.id.clone(), state));
    }

    fn runs(&self, desktop: &mut Desktop, rule: &ForwardRule, connections: usize) {
        self.says(desktop, rule, State::Running { connections, problem: None });
    }

    fn sends(&self, desktop: &mut Desktop, report: Report) {
        desktop.report(&self.connect, Progress::Metrics(report));
    }
}

/// Clicks the terminal, or the left one of two.
fn click_terminal(desktop: &mut Desktop) {
    let terminals = desktop.window.query_all_by_role(Role::Terminal).map(|it| it.rect());
    let left = terminals.min_by(|a, b| a.left().total_cmp(&b.left())).unwrap().center();
    desktop.drag(left, left);
    desktop.window.run_ok();
}

fn saved(desktop: &Desktop) -> Vec<ForwardRule> {
    let library = desktop.saved();
    let mut sessions = library.sessions.into_iter();
    sessions.find(|session| session.fields.name == "build").unwrap().forwards
}

fn wait_for_saved(desktop: &mut Desktop, count: usize) -> Vec<ForwardRule> {
    desktop.wait_until_saved("the forwards", |library| {
        library.sessions.iter().any(|session| session.forwards.len() == count)
    });
    saved(desktop)
}

#[test]
fn a_forward_runs_from_when_someone_starts_it_until_they_stop_it() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    assert!(desktop.paints("127.0.0.1:15432 → db.example:5432"));
    assert!(desktop.paints("Not running · listens on this computer"));
    assert_eq!(shell.asked(&desktop).forwards, [], "an imported one does not start by itself");

    let rule = shell.start(&mut desktop, DATABASE);
    assert_eq!(rule, saved(&desktop)[0]);
    assert!(desktop.paints("Starting on this computer…"));
    shell.runs(&mut desktop, &rule, 0);
    assert!(desktop.paints("Running on this computer · 0 connections"));
    shell.runs(&mut desktop, &rule, 1);
    assert!(desktop.paints("Running on this computer · 1 connection"));
    assert!(desktop.shows("Forwarding, 1 running"));
    let problem = "The server could not connect to db.example:5432.";
    let state = State::Running { connections: 0, problem: Some(problem.into()) };
    shell.says(&mut desktop, &rule, state);
    assert!(desktop.shows(problem) && desktop.paints("0 connections"));

    // It goes on while nobody looks.
    desktop.click("Close the drawer");
    assert!(!desktop.shows(problem) && desktop.shows("Forwarding, 1 running"));
    assert_eq!(shell.asked(&desktop).forwards, []);
    desktop.click("Forwarding, 1 running");

    let stop = format!("Stop {DATABASE}");
    desktop.click(&stop);
    // Saying so again does no harm.
    desktop.click(&stop);
    let id = rule.id.clone();
    assert_eq!(shell.asked(&desktop).forwards, [Order::Stop(id.clone()), Order::Stop(id)]);
    shell.runs(&mut desktop, &rule, 3);
    assert!(desktop.paints("Stopping…"), "this was still under way");
    shell.says(&mut desktop, &rule, State::Stopped);
    assert!(
        desktop.paints("Not running · listens on this computer")
            && !desktop.shows("Forwarding, 1 running")
    );
    assert_eq!(shell.start(&mut desktop, DATABASE), rule);
}

#[test]
fn a_forward_that_fails_says_why_and_can_be_tried_again() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = shell.start(&mut desktop, DATABASE);
    let reason = "Something on this computer already listens at 127.0.0.1:15432.";
    shell.says(&mut desktop, &rule, State::Failed(reason.into()));
    assert!(desktop.shows(reason) && !desktop.shows("Forwarding, 1 running"));
    assert_eq!(shell.start(&mut desktop, DATABASE), rule);
    assert!(!desktop.shows(reason));
    shell.says(&mut desktop, &rule, State::Failed(reason.into()));

    // With another port, the old reason says nothing any more.
    desktop.click(&format!("More actions for {DATABASE}"));
    desktop.click("Edit…");
    desktop.replace("Port", "15433");
    desktop.click("Save");
    desktop.wait_for("Start Port 15433");
    assert!(!desktop.shows(reason));
    assert_eq!(shell.start(&mut desktop, "Port 15433").bind_port, 15433);
}

#[test]
fn a_forward_is_written_down_with_the_keyboard_alone() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    assert!(desktop.is_focused("New forward"));
    desktop.press(Key::Enter);
    desktop.window.run_ok();
    assert!(desktop.is_focused("Port"));
    desktop.type_text("80800");
    desktop.press(Key::Enter);
    let problem = "Use a port from 1 to 65535.";
    assert_eq!(desktop.window.query_all_by_label(problem).count(), 2);
    desktop.press_with(CTRL, Key::A);
    desktop.type_text("8080");
    assert_eq!(desktop.window.query_all_by_label(problem).count(), 1, "that one is right now");
    desktop.press(Key::Tab);
    desktop.press(Key::Tab);
    assert!(desktop.is_focused("Its port"));
    desktop.type_text("80");
    desktop.press(Key::Tab);
    desktop.type_text("Web");
    desktop.press(Key::Enter);
    desktop.wait_for("Start Web");
    let rule = wait_for_saved(&mut desktop, 2).pop().unwrap();
    let expected = ForwardRule {
        id: rule.id.clone(),
        name: Some("Web".into()),
        direction: ForwardDirection::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: 8080,
        dest_host: "localhost".into(),
        dest_port: 80,
    };
    assert_eq!(rule, expected);
    let asked = shell.asked(&desktop);
    assert_eq!((asked.forwards, asked.keys.as_str()), (vec![], ""), "saving starts nothing");
    assert!(desktop.is_focused("New forward"));

    desktop.press(Key::Escape);
    assert!(!desktop.shows("Start Web"));
    desktop.type_text("ls");
    assert_eq!(shell.asked(&desktop).keys, "ls");
    let mut desktop = desktop.restart();
    Shell::open(&mut desktop);
    desktop.click("Forwarding");
    assert!(desktop.shows("Start Web"));
}

#[test]
fn an_address_for_others_is_never_a_surprise() {
    let mut desktop = Desktop::new(Options::default());
    Shell::open(&mut desktop);
    desktop.click("Forwarding");
    assert!(!desktop.shows("Other computers can use it too."));
    desktop.click("New forward");
    desktop.press_with(CTRL, Key::W);
    assert!(desktop.shows("Its port"), "the form has the keyboard, and not the tab behind it");
    assert!(desktop.paints("localhost is the server itself"));
    assert_eq!(desktop.value("Address").as_deref(), Some("127.0.0.1"));
    let here = "Other computers that can reach this one can use it too.";
    assert!(!desktop.shows(here));
    desktop.replace("Address", "0.0.0.0");
    assert!(desktop.shows(here));
    desktop.click("The server");
    assert!(desktop.paints("localhost is this computer"));
    assert!(!desktop.shows(here));
    let there = "Other computers that can reach the server can use it too, if the server allows \
                 that.";
    assert!(desktop.shows(there));
    desktop.replace("Address", "everywhere");
    desktop.click("Save");
    assert!(desktop.shows("Enter an IP address, such as 127.0.0.1.") && !desktop.shows(there));
    desktop.replace("Address", "::");
    desktop.fill("Port", "8080");
    desktop.fill("Its port", "3000");
    desktop.click("Save");
    desktop.wait_for("Other computers can use it too.");
    assert!(desktop.paints("[::]:8080 → localhost:3000"));
    assert!(desktop.paints("Not running · listens on the server"));
}

#[test]
fn a_forward_that_could_not_be_saved_stays_in_the_form() {
    let mut desktop = Desktop::new(Options::default());
    Shell::open(&mut desktop);
    desktop.click("Forwarding");
    desktop.click("New forward");
    desktop.fill("Port", "8080");
    desktop.fill("Its port", "80");
    // Anything else that is still to be saved would fail as well, and say so.
    desktop.catch_up();
    let database = AppPaths::at(desktop.home().to_owned()).database();
    let other = rusqlite::Connection::open(&database).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    desktop.click("Save");
    let reason = "The library could not be read or saved: database is locked";
    desktop.wait_for(reason);
    assert_eq!(desktop.value("Port").as_deref(), Some("8080"));
    other.execute_batch("ROLLBACK").unwrap();
    desktop.click("Save");
    desktop.wait_for("Start Port 8080");
    assert!(!desktop.shows("Leads to") && !desktop.shows(reason));
}

#[test]
fn undo_never_brings_back_what_was_typed_for_another_forward() {
    let mut desktop = Desktop::new(Options::default());
    Shell::open(&mut desktop);
    desktop.click("Forwarding");
    for (field, before) in [("Leads to", "localhost"), ("Name", "")] {
        desktop.click("New forward");
        desktop.replace(field, "other");
        desktop.rest();
        desktop.click("Cancel");
        desktop.click("New forward");
        desktop.focus(field);
        desktop.press_with(CTRL, Key::Z);
        assert_eq!(desktop.value(field).unwrap_or_default(), before);
        desktop.click("Cancel");
    }
}

#[test]
fn a_forward_is_deleted_only_after_a_question_and_never_while_it_runs() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let more = format!("More actions for {DATABASE}");
    let rule = shell.start(&mut desktop, DATABASE);
    desktop.click(&more);
    assert!(!desktop.is_enabled("Edit…") && !desktop.is_enabled("Delete…"));
    desktop.press(Key::Escape);
    assert!(desktop.shows(&more), "only the menu is gone");
    shell.says(&mut desktop, &rule, State::Stopped);

    desktop.click(&more);
    desktop.click("Delete…");
    desktop.click("Cancel");
    desktop.click(&more);
    desktop.click("Delete…");
    assert_eq!(saved(&desktop).len(), 1);
    desktop.click("Delete forward");
    desktop.wait_for("No forwards yet");
    assert_eq!(wait_for_saved(&mut desktop, 0), []);
    desktop.click("Add a forward");
    assert!(desktop.is_focused("Port"));
}

#[test]
fn a_button_in_the_other_half_brings_the_drawer_along() {
    let mut desktop = Desktop::new(with_two_forwards());
    let left = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = left.start(&mut desktop, DATABASE);
    left.runs(&mut desktop, &rule, 0);
    desktop.split();
    Shell::latest(&mut desktop);
    assert!(desktop.paints("Forwarding · build (2)"));

    // Only the left one has something running, so its button has another name.
    desktop.click("Forwarding, 1 running");
    assert!(desktop.paints("Forwarding · build"));
    desktop.click("Forwarding, 1 running");
    assert!(!desktop.paints("Forwarding · "), "a second click hides it");

    desktop.click("Forwarding");
    assert!(desktop.paints("Forwarding · build (2)"));
    desktop.click("Forwarding, 1 running");
    desktop.press_with(CTRL_SHIFT, Key::B);
    assert!(!desktop.paints("Forwarding · "), "the key hides it for either half");
}

#[test]
fn each_half_of_a_split_has_forwards_of_its_own() {
    let mut desktop = Desktop::new(with_two_forwards());
    let left = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = left.start(&mut desktop, DATABASE);
    left.runs(&mut desktop, &rule, 0);
    desktop.split();
    let right = Shell::latest(&mut desktop);
    assert!(desktop.paints("Forwarding · build (2)"));
    let other = right.start(&mut desktop, PREVIEW);
    let again = right.start(&mut desktop, DATABASE);
    assert_eq!(again, rule, "the same one, on another connection");
    right.says(&mut desktop, &again, State::Failed("It is taken.".into()));
    right.runs(&mut desktop, &other, 0);
    assert!(desktop.shows("It is taken."));
    assert_eq!(left.asked(&desktop).forwards, []);

    // Someone changes and deletes over here what still runs over there.
    desktop.click(&format!("More actions for {DATABASE}"));
    desktop.click("Edit…");
    desktop.replace("Its port", "5433");
    desktop.click("Save");
    desktop.wait_for("127.0.0.1:15432 → db.example:5433");
    assert!(!desktop.shows(CHANGED));
    click_terminal(&mut desktop);
    assert!(desktop.paints("Forwarding · build"));
    assert!(desktop.shows(CHANGED) && desktop.paints("db.example:5432"));
    assert!(desktop.shows(&format!("Start {PREVIEW}")), "it only runs over there");
    desktop.click(&format!("Stop {DATABASE}"));
    assert_eq!(left.asked(&desktop).forwards, [Order::Stop(rule.id.clone())]);
    left.says(&mut desktop, &rule, State::Stopped);
    assert!(!desktop.shows(CHANGED) && desktop.paints("db.example:5433"));
    let changed = left.start(&mut desktop, DATABASE);
    assert_eq!((changed.id, changed.dest_port), (rule.id, 5433));
    assert_eq!(right.asked(&desktop).forwards, []);
}

#[test]
fn an_old_reason_goes_with_the_old_rule_in_the_other_half_too() {
    let mut desktop = Desktop::new(Options::default());
    let left = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = left.start(&mut desktop, DATABASE);
    let reason = "Something on this computer already listens at 127.0.0.1:15432.";
    left.says(&mut desktop, &rule, State::Failed(reason.into()));
    desktop.split();
    Shell::latest(&mut desktop);
    desktop.click(&format!("More actions for {DATABASE}"));
    desktop.click("Edit…");
    desktop.replace("Port", "15433");
    desktop.click("Save");
    desktop.wait_for("127.0.0.1:15433");
    click_terminal(&mut desktop);
    assert!(desktop.paints("Forwarding · build") && desktop.paints("127.0.0.1:15433 → db.example"));
    assert!(!desktop.shows(reason), "this is about another port");
}

#[test]
fn a_report_reaches_the_half_it_is_about() {
    let mut desktop = Desktop::new(Options::default());
    let left = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = left.start(&mut desktop, DATABASE);
    desktop.split();
    let right = Shell::latest(&mut desktop);
    right.start(&mut desktop, DATABASE);
    left.runs(&mut desktop, &rule, 2);
    assert!(!desktop.paints("2 connections"), "that is the other half");
    click_terminal(&mut desktop);
    assert!(desktop.paints("Running on this computer · 2 connections"));
}

#[test]
fn a_forward_that_was_deleted_elsewhere_can_still_be_stopped() {
    let mut desktop = Desktop::new(Options::default());
    let left = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = left.start(&mut desktop, DATABASE);
    left.runs(&mut desktop, &rule, 0);
    desktop.split();
    Shell::latest(&mut desktop);
    desktop.click(&format!("More actions for {DATABASE}"));
    desktop.click("Delete…");
    desktop.click("Delete forward");
    desktop.wait_for("No forwards yet");
    click_terminal(&mut desktop);
    desktop.click(&format!("Stop {DATABASE}"));
    left.says(&mut desktop, &rule, State::Stopped);
    assert!(desktop.shows("No forwards yet"));
}

#[test]
fn a_connection_that_ends_takes_its_forwards_along_and_says_so_once() {
    let mut desktop = Desktop::new(with_two_forwards());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let first = shell.start(&mut desktop, DATABASE);
    let second = shell.start(&mut desktop, PREVIEW);
    shell.runs(&mut desktop, &first, 0);
    shell.runs(&mut desktop, &second, 0);
    // Some say so themselves, and others do not come to it.
    shell.says(&mut desktop, &first, State::Stopped);
    desktop.click("New forward");
    desktop.type_text("80");
    let reason = Some("The network is gone.".to_owned());
    desktop.report(&shell.connect, Progress::Ended(reason));
    let message = "build is no longer connected, so 2 forwards stopped.";
    assert_eq!(desktop.window.query_all_by_label(message).count(), 1);
    assert_eq!(desktop.value("Port").as_deref(), Some("80"), "nobody types this twice");
    desktop.click("Cancel");
    assert!(desktop.shows("Not connected") && !desktop.shows("New forward"));
    assert!(!desktop.shows("Forwarding, 1 running"));

    desktop.click("Connect again");
    let again = Shell::latest(&mut desktop);
    assert_eq!(again.asked(&desktop).forwards, [], "nothing starts by itself");
    assert!(desktop.shows(&format!("Start {PREVIEW}")));
    shell.runs(&mut desktop, &first, 7);
    assert!(!desktop.paints("7 connections"), "the last connection has no say any more");
    desktop.report(&again.connect, Progress::Ended(None));
    assert_eq!(desktop.window.query_all_by_label_contains("so ").count(), 1, "that was before");
}

#[test]
fn each_tab_has_a_drawer_of_its_own() {
    let options = Options { fixture: Some("shared-credentials.json"), ..Options::default() };
    let mut desktop = Desktop::new(options);
    desktop.open("web-a");
    desktop.click("Files");
    desktop.open("web-b");
    assert!(!desktop.shows("Close the drawer"));
    desktop.click("Forwarding");
    for (keys, title) in [(CTRL_SHIFT, "Opening the files…"), (CTRL, "New forward")] {
        desktop.press_with(keys, Key::Tab);
        assert!(desktop.shows("Close the drawer") && desktop.shows(title), "{title}");
    }
}

#[test]
fn the_drawer_shows_one_tool_at_a_time_and_its_key_brings_back_the_last() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    let start = format!("Start {DATABASE}");
    let is_open = |desktop: &Desktop, tool: &str| {
        let title = desktop.shows("Close the drawer");
        title
            && match tool {
                "Files" => desktop.shows("Opening the files…"),
                _ => desktop.shows(&start),
            }
    };
    desktop.click("Files");
    assert!(is_open(&desktop, "Files") && !is_open(&desktop, "Forwarding"));
    desktop.click("Forwarding");
    assert!(is_open(&desktop, "Forwarding") && !is_open(&desktop, "Files"));
    desktop.click("Forwarding");
    assert!(!desktop.shows("Close the drawer"));

    desktop.type_text("b");
    for key in [Key::Escape, Key::B] {
        desktop.press_with(CTRL_SHIFT, Key::B);
        assert!(is_open(&desktop, "Forwarding") && desktop.is_focused("New forward"));
        desktop.press_with(if key == Key::B { CTRL } else { Modifiers::NONE }, key);
        assert!(!desktop.shows("Close the drawer"));
    }
    desktop.type_text("c");
    desktop.press_with(CTRL_SHIFT, Key::B);
    desktop.press_with(CTRL_SHIFT, Key::B);
    assert!(!desktop.shows("Close the drawer"));
    desktop.type_text("d");
    assert_eq!(desktop.typed(&shell.connect), "bcd", "the shell sees none of these keys");
}

#[test]
fn the_edge_of_the_drawer_can_be_dragged_as_far_as_both_sides_stay_usable() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    click_terminal(&mut desktop);
    let terminal = |desktop: &Desktop| desktop.window.get_by_role(Role::Terminal).rect().right();
    let window = desktop.window.ctx.content_rect().right();
    for (to, width) in [(100.0, 560.0), (window - 10.0, 260.0), (window - 400.0, 400.0)] {
        let edge = pos2(terminal(&desktop) + 2.0, 300.0);
        desktop.window.drag_at(edge);
        desktop.window.run_ok();
        desktop.window.hover_at(pos2(to, 300.0));
        desktop.window.run_ok();
        desktop.window.drop_at(pos2(to, 300.0));
        desktop.window.run_ok();
        let drawer = window - terminal(&desktop);
        assert!((drawer - width).abs() < 6.0, "{drawer} instead of {width}");
    }
    desktop.type_text("a");
    assert_eq!(shell.asked(&desktop).keys, "a", "the terminal keeps the keyboard");
}

#[test]
fn the_key_for_the_drawer_works_after_the_files_went() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.print(&shell.connect, "$ ");
    desktop.click("Files");
    desktop.report(&shell.connect, Progress::Ended(None));
    desktop.click("Session menu");
    desktop.click("Edit session");
    desktop.click("More options");
    desktop.click("Offer the files on the server (SFTP)");
    desktop.click("Save");
    desktop.wait_for("New session");
    desktop.press_with(Modifiers::CTRL, Key::Tab);
    desktop.click("Connect again");
    Shell::latest(&mut desktop);
    assert!(!desktop.shows("Close the drawer"));
    desktop.press_with(CTRL_SHIFT, Key::B);
    assert!(desktop.shows("Close the drawer"));
}

#[test]
fn keys_in_the_session_menu_stay_there() {
    for tool in ["Forwarding", "Files"] {
        let mut desktop = Desktop::new(Options::default());
        let shell = Shell::open(&mut desktop);
        desktop.click(tool);
        desktop.click("Session menu");
        desktop.press(Key::ArrowDown);
        desktop.press(Key::Enter);
        let mut asked = desktop.inputs(&shell.connect).into_iter();
        assert!(!asked.any(|it| matches!(it, Input::Forward(_))), "nobody chose to start one");
        assert!(desktop.shows("Larger text"), "{tool}: it stays open for another step");
        desktop.press(Key::Escape);
        assert!(!desktop.shows("Larger text"), "{tool}");
        assert!(desktop.shows("Close the drawer"), "{tool}: Escape closes one thing at a time");
    }
}

#[test]
fn a_connection_that_opens_leaves_the_keyboard_in_the_terminal() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.print(&shell.connect, "$ ");
    desktop.report(&shell.connect, Progress::Ended(None));
    desktop.click("Forwarding");
    click_terminal(&mut desktop);
    desktop.press(Key::R);
    let again = Shell::latest(&mut desktop);
    desktop.type_text("ls");
    assert_eq!(again.asked(&desktop).keys, "ls");
}

#[test]
fn the_other_half_starts_in_its_terminal() {
    let mut desktop = Desktop::new(Options::default());
    let left = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    desktop.split();
    Shell::latest(&mut desktop);
    desktop.focus("New forward");
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    assert!(desktop.paints("Forwarding · build"));
    desktop.type_text("ls");
    assert_eq!(left.asked(&desktop).keys, "ls");
}

#[test]
fn tab_never_leads_out_of_sight() {
    let mut desktop = Desktop::new(Options {
        size: Vec2::new(1024.0, 640.0),
        prepare: Box::new(|store| {
            let build = build(store);
            for port in 0..7 {
                let name = Some(format!("Forward {port}"));
                let rule = ForwardRule { name, bind_port: 9000 + port, ..preview_server() };
                store.save_forward(&build, &rule).unwrap();
            }
        }),
        ..Options::default()
    });
    Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let last = "Start Forward 6";
    assert!(desktop.place(last).bottom() > 640.0);
    for _ in 0..16 {
        desktop.press(Key::Tab);
    }
    assert!(desktop.is_focused(last));
    let bottom = desktop.place(last).bottom();
    assert!(bottom <= 640.0, "it ends at {bottom}");
}

#[test]
fn the_buttons_leave_room_for_the_state_in_the_smallest_window() {
    let mut desktop = Desktop::new(Options { size: Vec2::new(720.0, 480.0), ..Options::default() });
    let shell = Shell::open(&mut desktop);
    desktop.print(&shell.connect, "$ ");
    desktop.click("Forwarding");
    let rule = shell.start(&mut desktop, DATABASE);
    shell.runs(&mut desktop, &rule, 0);
    desktop.split();
    let state = desktop.window.query_all_by_label("Open").next().unwrap().rect();
    for button in desktop.window.query_all_by_role(Role::Button) {
        let (name, place) = (button.accesskit_node().label(), button.rect());
        assert!(!state.intersects(place), "{name:?} is at {place}, and the state at {state}");
    }
}

#[test]
fn a_button_in_the_drawer_leaves_the_keyboard_where_it_was() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Forwarding");
    let rule = shell.start(&mut desktop, DATABASE);
    desktop.type_text("x");
    assert!(desktop.is_focused("New forward"), "someone was in the drawer");
    shell.runs(&mut desktop, &rule, 0);
    click_terminal(&mut desktop);
    desktop.click(&format!("Stop {DATABASE}"));
    desktop.type_text("y");
    assert_eq!(shell.asked(&desktop).keys, "y");
}

#[test]
fn a_bar_below_the_terminal_says_how_busy_the_server_is() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    assert_eq!(shell.asked(&desktop).metrics, [true], "without a click");
    assert_eq!(desktop.window.query_all_by_label("–").count(), 4, "there are no numbers yet");
    shell.sends(&mut desktop, Report::System("Linux 6.8.0".into()));
    shell.sends(&mut desktop, Report::Sample(sample(0)));
    assert_eq!(desktop.window.query_all_by_label("–").count(), 1, "there is no CPU load yet");
    for text in ["33%", "5.2 GB of 16 GB", "87%", "87 GB of 100 GB", "79 KB/s"] {
        assert!(desktop.paints(text), "{text}");
    }
    assert!(desktop.paints("Up 14d 6h  ·  Linux 6.8.0"));
    shell.sends(&mut desktop, Report::Sample(Sample { cpu: Some(0.42), ..sample(1) }));
    assert!(desktop.paints("42%") && !desktop.shows("–"));

    let bar = desktop.window.get_by_label("CPU").rect();
    let terminal = desktop.window.get_by_role(Role::Terminal).rect();
    assert!(bar.top() >= terminal.bottom(), "{bar} is not below {terminal}");
}

fn hover_gauge(desktop: &mut Desktop, name: &str) {
    let point = desktop.window.get_by_label(name).rect().center();
    desktop.window.hover_at(point);
    desktop.rest();
}

#[test]
fn the_account_follows_the_gauge_even_while_its_window_is_open() {
    let mut desktop = Desktop::new(with_usage());
    let shell = Shell::open(&mut desktop);
    let mut reading = Reading {
        claude_account: Some(
            Account { email: "jane@acme.example".into(), workspace: Some("Acme".into()) }.into(),
        ),
        codex_account: Some(Account { email: "dev@example.com".into(), workspace: None }.into()),
        ..Reading::default()
    };
    shell.sends(&mut desktop, Report::Limits(reading.clone()));
    assert!(!desktop.shows("Claude") && !desktop.shows("Codex"));
    reading.claude = Claude::Available;
    shell.sends(&mut desktop, Report::Limits(reading.clone()));
    assert!(!desktop.paints("Signed in as"));
    hover_gauge(&mut desktop, "Set up Claude");
    let jane = "Signed in as jane@acme.example · Acme";
    assert!(desktop.paints(&format!("{jane}\nSet up Claude Code usage")));
    desktop.click("Set up Claude");
    assert!(desktop.paints(jane));
    desktop.click("Cancel");

    reading.claude = Claude::Installed(Limits::default());
    shell.sends(&mut desktop, Report::Limits(reading.clone()));
    hover_gauge(&mut desktop, "Claude");
    assert!(desktop.paints(&format!("{jane}\nClaude Code reports limits only")));
    desktop.click("Claude");
    assert!(desktop.paints(jane) && desktop.paints("Pro and Max"));
    desktop.click("Close");

    let now = harness::NOW / 1000;
    reading.codex = Limits {
        measured: now,
        five_hours: Some(Limit { percent: 30.0, reset: now + 900 }),
        week: None,
    };
    reading.claude = Claude::Installed(reading.codex);
    shell.sends(&mut desktop, Report::Limits(reading.clone()));
    hover_gauge(&mut desktop, "Claude");
    assert!(desktop.paints(&format!("{jane}\n5 hours")));
    hover_gauge(&mut desktop, "Codex");
    let dev = "Signed in as dev@example.com\n5 hours";
    assert!(desktop.paints(dev) && !desktop.paints(jane));
    desktop.click("Codex");
    assert!(desktop.paints(dev));
    reading.codex_account = reading.claude_account.take();
    shell.sends(&mut desktop, Report::Limits(reading.clone()));
    assert!(desktop.paints(jane) && !desktop.paints("dev@example.com"));
    reading.codex_account = None;
    shell.sends(&mut desktop, Report::Limits(reading));
    assert!(!desktop.paints("Signed in as") && desktop.paints("30.0% used"));
    desktop.click("Close");
    hover_gauge(&mut desktop, "Codex");
    assert!(!desktop.paints("Signed in as") && desktop.paints("30.0% used"));
}

#[test]
fn usage_needs_both_switches_and_a_visible_terminal() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    assert!(shell.asked(&desktop).usage.is_empty());
    desktop.open_settings();
    desktop.click("Show Claude and Codex usage");
    desktop.wait_until_saved("usage", |library| library.settings.show_usage);
    assert!(shell.asked(&desktop).usage.is_empty());
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Start]);
    shell.sends(&mut desktop, Report::Limits(Reading::default()));
    assert!(!desktop.shows("Claude") && !desktop.shows("Codex"));
    desktop.click("Sessions");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Stop]);
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Start]);
    desktop.open_settings();
    desktop.click("Show how busy a server is");
    desktop.wait_until_saved("no bar", |library| !library.settings.show_statistics);
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Stop]);
}

#[test]
fn usage_ages_and_each_limit_goes_away_when_it_resets() {
    let mut desktop = Desktop::new(with_usage());
    let shell = Shell::open(&mut desktop);
    let measured = harness::NOW / 1000;
    let codex = Limits {
        measured,
        five_hours: Some(Limit { percent: 33.4, reset: measured + 900 }),
        week: Some(Limit { percent: 89.0, reset: measured + 1800 }),
    };
    let claude = Claude::Installed(Limits {
        measured,
        week: Some(Limit { percent: 76.0, reset: measured + 900 }),
        five_hours: None,
    });
    shell.sends(&mut desktop, Report::Limits(Reading { codex, claude, ..Reading::default() }));
    assert!(desktop.paints("33%") && desktop.paints("89%") && desktop.paints("76%"));
    hover_gauge(&mut desktop, "Codex");
    assert!(desktop.paints("5 hours · 33.4% used · resets 2026-07-12 10:08"));
    assert!(desktop.paints("Week · 89.0% used · resets 2026-07-12 10:23"));
    desktop.skip(Duration::from_secs(600));
    hover_gauge(&mut desktop, "Codex");
    assert!(desktop.paints("Old · 10 minutes ago"));
    desktop.window.hover_at(pos2(100.0, 300.0));
    desktop.skip(Duration::from_secs(300));
    assert!(!desktop.paints("33%") && !desktop.paints("76%"));
    assert!(desktop.paints("89%") && desktop.paints("old"));
    desktop.skip(Duration::from_secs(900));
    assert!(!desktop.shows("Codex"));
    assert!(desktop.shows("Claude"), "one can still undo the setup");
}

#[test]
fn either_gauge_opens_live_usage_and_claude_can_wait_half_an_hour() {
    let mut desktop = Desktop::new(with_usage());
    let shell = Shell::open(&mut desktop);
    let now = harness::NOW / 1000;
    let codex = Limits {
        measured: now - 600,
        five_hours: Some(Limit { percent: 18.0, reset: now + 900 }),
        week: Some(Limit { percent: 73.0, reset: now + 1800 }),
    };
    let claude = Claude::Installed(Limits {
        measured: now - 1799,
        five_hours: Some(Limit { percent: 20.0, reset: now + 300 }),
        ..codex
    });
    shell.sends(&mut desktop, Report::Limits(Reading { codex, claude, ..Reading::default() }));
    desktop.click("Codex");
    assert!(desktop.paints("Codex usage"));
    assert!(desktop.paints("5 hours · 18.0% used · resets 2026-07-12 10:08"));
    assert!(desktop.paints("Week · 73.0% used · resets 2026-07-12 10:23"));
    assert!(desktop.paints("Old · 10 minutes ago"));
    assert!(!desktop.paints("Remove setup"));
    desktop.click("Close");
    let percent = desktop.window.get_by_label("20%").rect().center();
    desktop.click_at(percent, 1);
    desktop.window.run_ok();
    assert!(desktop.paints("Claude usage") && desktop.paints("Remove setup…"));
    assert!(desktop.paints("29 minutes ago") && !desktop.paints("Old · 29 minutes ago"));
    desktop.skip(Duration::from_secs(1));
    assert!(desktop.paints("Old · 30 minutes ago"));
    desktop.skip(Duration::from_secs(299));
    assert!(!desktop.paints("20.0% used") && desktop.paints("73.0% used"));
    desktop.click("Close");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Start]);
}

fn offer(desktop: &mut Desktop) -> Shell {
    let shell = Shell::open(desktop);
    let reading = Reading { claude: Claude::Available, ..Default::default() };
    shell.sends(desktop, Report::Limits(reading));
    assert_eq!(shell.asked(desktop).usage, [UsageOrder::Start]);
    desktop.click("Set up Claude");
    assert!(desktop.shows("runedesk-usage.sh") && desktop.shows("settings.json"));
    assert!(desktop.shows("Pro and Max") && desktop.shows("after its first answer"));
    assert!(shell.asked(desktop).usage.is_empty());
    shell
}

#[test]
fn switching_usage_off_and_back_on_brings_the_claude_offer_back() {
    let mut desktop = Desktop::new(with_usage());
    let shell = offer(&mut desktop);
    desktop.click("Don't ask again for this session");
    desktop.wait_until_saved("the choice", |library| library.settings.declined_claude.len() == 1);
    desktop.wait_gone("Set up Claude");
    assert!(shell.asked(&desktop).usage.is_empty());
    desktop.open_settings();
    desktop.click("Show Claude and Codex usage");
    desktop.wait_until_saved("off", |library| !library.settings.show_usage);
    desktop.settle();
    desktop.click("Show Claude and Codex usage");
    desktop.wait_until_saved("the offers are back", |library| {
        library.settings.show_usage && library.settings.declined_claude.is_empty()
    });
    desktop.press_with(CTRL, Key::Tab);
    desktop.wait_for("Set up Claude");
}

#[test]
fn only_an_agreement_changes_the_status_line_in_either_direction() {
    let mut desktop = Desktop::new(with_usage());
    let shell = offer(&mut desktop);
    desktop.click("Cancel");
    assert!(shell.asked(&desktop).usage.is_empty());
    desktop.click("Set up Claude");
    desktop.click("Set up");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Install]);
    shell.sends(&mut desktop, Report::Claude(Err("No SFTP here.".into())));
    assert!(desktop.shows("No SFTP here."));
    desktop.click("Close");
    desktop.click("Set up Claude");
    desktop.click("Set up");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Install]);
    shell.sends(&mut desktop, Report::Claude(Ok(true)));
    desktop.click("Claude");
    assert!(desktop.shows("Pro and Max") && desktop.shows("after its first answer"));
    assert!(!desktop.shows("Remove Claude Code usage?"));
    desktop.click("Remove setup…");
    assert!(desktop.shows("Remove Claude Code usage?"));
    assert!(shell.asked(&desktop).usage.is_empty());
    desktop.click("Remove");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Remove]);
    shell.sends(&mut desktop, Report::Claude(Ok(false)));
    assert!(desktop.shows("Set up Claude"));
}

#[test]
fn the_local_bar_needs_no_file_channel_to_set_up_or_remove_claude() {
    let mut desktop = Desktop::new(with_usage());
    let shell = Shell { connect: desktop.open("Local terminal") };
    let asked = shell.asked(&desktop);
    assert_eq!(asked.metrics, [true]);
    assert_eq!(asked.usage, [UsageOrder::Start]);
    shell.sends(&mut desktop, Report::System("Windows 11 (26300)".into()));
    shell.sends(&mut desktop, Report::Sample(sample(1)));
    assert!(desktop.paints("Windows 11 (26300)"));
    shell.sends(&mut desktop, Report::Limits(harness::statistics::reading(false)));
    desktop.click("Set up Claude");
    assert!(desktop.shows("On this computer") && desktop.shows("dev@example.com"));
    assert!(!desktop.shows("SSH account") && !desktop.shows("SFTP"));
    desktop.click("Set up");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Install]);
    shell.sends(&mut desktop, Report::Claude(Ok(true)));
    desktop.click("Claude");
    desktop.click("Remove setup…");
    assert!(desktop.shows("On this computer") && !desktop.shows("SSH account"));
    desktop.click("Remove");
    assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Remove]);
    shell.sends(&mut desktop, Report::Claude(Ok(false)));
    desktop.click("Sessions");
    let asked = shell.asked(&desktop);
    assert_eq!(asked.metrics, [false]);
    assert_eq!(asked.usage, [UsageOrder::Stop]);
    desktop.open_settings();
    desktop.click("Show how busy a server is");
    desktop.wait_until_saved("no bar", |library| !library.settings.show_statistics);
    let another = Shell { connect: desktop.open("Local terminal") };
    assert!(!desktop.shows("Show charts") && !desktop.shows("CPU"));
    let asked = another.asked(&desktop);
    assert!(asked.usage.is_empty() && asked.metrics.is_empty());
}

#[test]
fn each_window_stops_only_its_own_statistics() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    let mut child = desktop.detach("build");
    child.step();
    assert_eq!(shell.asked(&desktop).metrics, [true]);
    desktop.runs_hidden(Duration::ZERO);
    assert!(shell.asked(&desktop).metrics.is_empty());

    // eframe does not call the child while it is covered.
    let windows = &mut desktop.window.input_mut().viewports;
    windows.entry(child.id).or_default().occluded = Some(true);
    desktop.window.run_ok();
    assert_eq!(shell.asked(&desktop).metrics, [false]);
    child.step();
    assert_eq!(shell.asked(&desktop).metrics, [true]);
}

#[test]
fn statistics_are_collected_only_while_someone_looks() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    shell.sends(&mut desktop, Report::Sample(Sample { cpu: Some(0.42), ..sample(1) }));
    assert_eq!(shell.asked(&desktop).metrics, [true]);
    desktop.click("Sessions");
    assert_eq!(shell.asked(&desktop).metrics, [false]);
    desktop.press_with(Modifiers::CTRL, Key::Tab);
    assert_eq!(shell.asked(&desktop).metrics, [true]);
    assert!(desktop.paints("42%"), "the last minutes are still there");

    desktop.split();
    let right = Shell::latest(&mut desktop);
    assert_eq!(right.asked(&desktop).metrics, [true]);
    assert!(shell.asked(&desktop).metrics.is_empty(), "someone still sees that half");
    right.sends(&mut desktop, Report::Sample(Sample { cpu: Some(0.21), ..sample(1) }));
    shell.sends(&mut desktop, Report::Sample(Sample { cpu: Some(0.43), ..sample(2) }));
    assert!(desktop.paints("21%") && desktop.paints("43%"), "each half has its own bar");
    click_terminal(&mut desktop);
    assert!(desktop.paints("21%") && desktop.paints("43%"));

    desktop.click("Sessions");
    desktop.press_with(Modifiers::CTRL, Key::Tab);
    for half in [&shell, &right] {
        assert_eq!(half.asked(&desktop).metrics, [false, true], "both are back");
    }
}

#[test]
fn each_session_in_a_grid_has_its_own_limits_and_opens_their_window() {
    let mut desktop = Desktop::new(with_usage());
    let left = Shell::open(&mut desktop);
    desktop.split();
    let right = Shell::latest(&mut desktop);
    let now = harness::NOW / 1000;
    for (shell, percent) in [(&left, 18.0), (&right, 73.0)] {
        assert_eq!(shell.asked(&desktop).usage, [UsageOrder::Start]);
        let codex = Limits {
            measured: now,
            five_hours: Some(Limit { percent, reset: now + 900 }),
            week: None,
        };
        let claude = Claude::Installed(Limits::default());
        let reading = Reading { codex, claude, ..Reading::default() };
        shell.sends(&mut desktop, Report::Sample(sample(1)));
        shell.sends(&mut desktop, Report::Limits(reading));
    }
    let place = |desktop: &Desktop, text| desktop.window.get_by_label_contains(text).rect();
    let [first, second] = ["18%", "73%"].map(|text| place(&desktop, text));
    assert!(first.right() < 720.0 && second.left() > 720.0, "{first} {second}");

    // The right one is in front. A screen reader clicks without pressing first.
    let codex = desktop.window.query_all_by_label("Codex");
    codex.min_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).unwrap().click_accesskit();
    desktop.window.run_ok();
    assert!(desktop.paints("Codex usage") && desktop.paints("18.0% used"));
    desktop.click("Close");
    desktop.type_text("l");
    assert_eq!(left.asked(&desktop).keys, "l", "that session is in front now");
    desktop.click_at(second.center(), 1);
    desktop.window.run_ok();
    assert!(desktop.paints("Codex usage") && desktop.paints("73.0% used"));
    desktop.click("Close");
    desktop.type_text("r");
    assert_eq!(right.asked(&desktop).keys, "r");
}

#[test]
fn nobody_asks_a_server_how_busy_it_is_once_that_is_turned_off() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    let bottom = |desktop: &Desktop| desktop.window.get_by_role(Role::Terminal).rect().bottom();
    let with_bar = bottom(&desktop);
    desktop.click("Settings");
    desktop.click("Show how busy a server is");
    desktop.wait_until_saved("the choice", |library| !library.settings.show_statistics);
    assert_eq!(shell.asked(&desktop).metrics, [true, false]);
    desktop.press_with(Modifiers::CTRL, Key::Tab);
    assert!(shell.asked(&desktop).metrics.is_empty());
    assert!(!desktop.shows("CPU") && !desktop.shows("Show charts"));
    assert!(bottom(&desktop) > with_bar, "the terminal has its place");
}

#[test]
fn a_click_on_the_bar_shows_charts_in_every_tab() {
    let options = Options { fixture: Some("shared-credentials.json"), ..Options::default() };
    let mut desktop = Desktop::new(options);
    let first = Shell { connect: desktop.open("web-a") };
    first.sends(&mut desktop, Report::Sample(Sample { cpu: Some(0.42), ..sample(1) }));
    let bottom = |desktop: &Desktop| desktop.window.get_by_role(Role::Terminal).rect().bottom();
    let without = bottom(&desktop);
    let place = desktop.window.get_by_label("Memory").rect().center();
    desktop.click_at(place, 1);
    desktop.window.run_ok();
    assert!(desktop.shows("Hide charts") && desktop.paints("at most"));
    assert!(bottom(&desktop) < without - 50.0, "they are above the bar and cover nothing");
    desktop.type_text("a");
    assert_eq!(first.asked(&desktop).keys, "a", "the terminal keeps the keyboard");

    desktop.open("web-b");
    assert!(desktop.shows("Hide charts"));
    desktop.click("Hide charts");
    assert!(desktop.shows("Show charts") && !desktop.paints("at most"));
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    assert!(desktop.shows("Show charts"));
    desktop.type_text("b");
    assert_eq!(first.asked(&desktop).keys, "b");
}

#[test]
fn a_peak_that_is_not_in_the_chart_does_not_flatten_it() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Show charts");
    let network = |rate| Report::Sample(Sample { network: Some(rate), ..sample(1) });
    shell.sends(&mut desktop, network(500_000_000.0));
    desktop.skip(Duration::from_secs(1));
    shell.sends(&mut desktop, network(20_000.0));
    assert!(desktop.paints("20 KB/s · at most 477 MB/s"));
    desktop.click("Sessions");
    desktop.skip(Duration::from_secs(3600));
    desktop.press_with(Modifiers::CTRL, Key::Tab);
    shell.sends(&mut desktop, network(20_000.0));
    assert!(desktop.paints("20 KB/s · at most 20 KB/s"));
}

#[test]
fn a_small_window_has_room_for_all_numbers() {
    let mut desktop = Desktop::new(Options { size: Vec2::new(720.0, 480.0), ..Options::default() });
    let fill = |desktop: &mut Desktop, shell: &Shell| {
        let name = "Linux 5.15.167.4-microsoft-standard-WSL2-with-a-custom-name";
        shell.sends(desktop, Report::System(name.into()));
        let longest = Sample { cpu: Some(1.0), network: Some(1023.0 * 1024.0), ..sample(1) };
        shell.sends(desktop, Report::Sample(longest));
    };
    let fits = |desktop: &Desktop, texts: &[&str], pane: Rect| {
        let inside = |text: &&str| {
            let nodes = desktop.window.query_all_by_label(text).map(|node| node.rect());
            let mut nodes = nodes.filter(|rect| pane.contains(rect.center()));
            nodes.next().unwrap_or_else(|| panic!("no {text} in {pane}"))
        };
        let numbers: Vec<_> = texts.iter().map(inside).collect();
        for pair in numbers.windows(2) {
            assert!(pair[0].right() < pair[1].left(), "{} runs into {}", pair[0], pair[1]);
        }
        assert!(numbers.iter().all(|number| pane.contains_rect(*number)), "{numbers:?} {pane}");
    };
    let shell = Shell::open(&mut desktop);
    fill(&mut desktop, &shell);
    let window = desktop.window.ctx.content_rect();
    fits(&desktop, &["100%", "33%", "87%", "1023 KB/s", "Show charts"], window);

    // Half of it has no room for the network, which the charts have too.
    desktop.split();
    let right = Shell::latest(&mut desktop);
    fill(&mut desktop, &right);
    let middle = window.center().x;
    for half in [window.with_max_x(middle), window.with_min_x(middle)] {
        fits(&desktop, &["100%", "33%", "87%", "Show charts"], half);
    }
    assert!(!desktop.shows("1023 KB/s"));
}

#[test]
fn a_server_without_statistics_says_why_and_can_be_asked_again() {
    let mut desktop = Desktop::new(Options::default());
    let shell = Shell::open(&mut desktop);
    desktop.click("Show charts");
    let reason = "The server does not run commands for this account.";
    shell.sends(&mut desktop, Report::Unavailable(reason.into()));
    assert!(desktop.shows(&format!("No statistics. {reason}")));
    assert!(!desktop.shows("CPU") && !desktop.shows("Hide charts"), "nothing is empty for good");
    assert_eq!(shell.asked(&desktop).metrics, [true]);
    desktop.click("Try again");
    assert_eq!(shell.asked(&desktop).metrics, [true]);
    assert!(!desktop.shows(reason) && desktop.shows("CPU"));
    shell.sends(&mut desktop, Report::Sample(sample(1)));
    let stopped = "The server stopped sending statistics.";
    shell.sends(&mut desktop, Report::Unavailable(stopped.into()));
    assert!(desktop.shows(stopped) && desktop.paints("5.2 GB of 16 GB"), "what is known stays");
    desktop.click("Try again");
    assert_eq!(shell.asked(&desktop).metrics, [true]);
    assert!(!desktop.shows(stopped));

    desktop.report(&shell.connect, Progress::Ended(None));
    assert!(!desktop.paints("5.2 GB of 16 GB"), "that is over");
    desktop.click("Connect again");
    let again = Shell::latest(&mut desktop);
    assert_eq!(again.asked(&desktop).metrics, [true]);
    assert!(shell.asked(&desktop).metrics.is_empty());
}

#[test]
fn a_bar_of_any_width_says_why_nothing_comes() {
    let reason = "They need a Linux server. This one is Darwin.";
    for width in (360..=1500).step_by(60) {
        for usage in [false, true] {
            let options = if usage { with_usage() } else { Options::default() };
            let size = Vec2::new(width as f32, 700.0);
            let mut desktop = Desktop::new(Options { size, ..options });
            let shell = Shell::open(&mut desktop);
            let says = |desktop: &Desktop, text: &str| {
                let label = desktop.window.query_by_label(text);
                let place = label.unwrap_or_else(|| panic!("{width} {usage}: no {text}")).rect();
                let window = desktop.window.ctx.content_rect();
                assert!(window.contains_rect(place), "{width} {usage}: {place}");
                assert!(place.width() >= 90.0, "{width} {usage}: {place} is too short to read");
            };
            if usage {
                shell.sends(&mut desktop, Report::Limits(harness::statistics::reading(true)));
            }
            shell.sends(&mut desktop, Report::Unavailable(reason.into()));
            says(&desktop, &format!("No statistics. {reason}"));
            assert!(!desktop.shows("CPU"), "{width} {usage}: there never was a number");
            assert_eq!(desktop.paints("Codex"), usage, "{width}: the limits do not depend on it");
            assert!(!usage || width < 720 || desktop.paints("5h"), "{width} has room for both");

            shell.sends(&mut desktop, Report::Sample(sample(1)));
            assert!(!desktop.shows(reason));
            shell.sends(&mut desktop, Report::Unavailable(reason.into()));
            says(&desktop, reason);
            assert_eq!(desktop.paints("Codex"), usage);
        }
    }
}

#[test]
fn charts_in_a_grid_have_numbers_that_can_be_read() {
    let mut desktop = Desktop::new(with_usage());
    let mut shells = vec![Shell::open(&mut desktop)];
    desktop.click("Show charts");
    for count in 1..=9 {
        if count > 1 {
            desktop.split();
            shells.push(Shell::latest(&mut desktop));
        }
        for shell in &shells {
            let longest = Sample { cpu: Some(1.0), network: Some(1023.0 * 1024.0), ..sample(1) };
            shell.sends(&mut desktop, Report::Sample(longest));
        }
        let charts = desktop.window.query_all_by_label("Network").count();
        assert!(charts >= count, "{charts} of {count} panes have charts");
        for text in ["CPU", "Memory", "Disk", "Network", "%", " of ", "KB/s"] {
            assert!(!desktop.cuts_off(text), "{text} with {count} panes");
        }
    }
}

#[test]
fn a_real_forward_runs_from_its_button_until_the_tab_is_closed() {
    let service = Service::echo("");
    let server = Server::start(server::Options::default());
    let mut desktop = Desktop::new(harness::at_server("build", server.address, USER));
    desktop.sign_in("build", PASSWORD);
    desktop.click("Forwarding");
    desktop.wait_for("New forward");
    let port = free_port();
    desktop.click("New forward");
    desktop.fill("Port", &port.to_string());
    desktop.fill("Its port", &service.port().to_string());
    desktop.click("Save");
    let name = format!("Port {port}");
    desktop.wait_for(&format!("Start {name}"));
    desktop.click(&format!("Start {name}"));
    desktop.wait_for("Running on this computer · 0 connections");
    assert_eq!(talk(port, b"through the server").unwrap(), b"through the server");
    desktop.press_with(CTRL, Key::W);
    desktop.wait_until_idle();
    assert!(talk(port, b"").is_err());
}

/// Pictures for people to look at: `cargo test --test ui_tools -- --ignored`.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    harness::draw(scenes());
}

/// The forward that the session called build comes with.
const DATABASE: &str = "Port 15432";
const PREVIEW: &str = "Preview for colleagues";

fn build(store: &Store) -> SessionId {
    let library = store.load().unwrap();
    let build = library.sessions.iter().find(|session| session.fields.name == "build");
    build.unwrap().id.clone()
}

fn preview_server() -> ForwardRule {
    ForwardRule {
        id: ForwardId::generate(),
        name: Some(PREVIEW.into()),
        direction: ForwardDirection::Remote,
        bind_address: "0.0.0.0".into(),
        bind_port: 8080,
        dest_host: "localhost".into(),
        dest_port: 3000,
    }
}

fn with_two_forwards() -> Options {
    Options {
        prepare: Box::new(|store| {
            let build = build(store);
            store.save_forward(&build, &preview_server()).unwrap();
        }),
        ..Options::default()
    }
}

fn without_forwards() -> Options {
    Options {
        prepare: Box::new(|store| {
            let library = store.load().unwrap();
            for session in library.sessions {
                for rule in session.forwards {
                    store.delete_forward(&session.id, &rule.id).unwrap();
                }
            }
        }),
        ..Options::default()
    }
}

fn scenes() -> Vec<Scene> {
    let light: fn() -> Options = || Options {
        size: Vec2::new(1440.0, 900.0),
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.theme = Theme::Light;
            store.save_settings(&settings).unwrap();
            let build = build(store);
            store.save_forward(&build, &preview_server()).unwrap();
        }),
        ..Options::default()
    };
    let small: fn() -> Options =
        || Options { size: Vec2::new(1024.0, 640.0), ..with_two_forwards() };
    fn forwards(desktop: &mut Desktop) -> Connect {
        let connect = desktop.open("build");
        desktop.print(&connect, "\x1b[1;32mdev@build\x1b[0m:\x1b[1;34m~\x1b[0m$ ");
        desktop.click("Forwarding");
        connect
    }
    fn running(desktop: &mut Desktop) -> Connect {
        let connect = forwards(desktop);
        desktop.click(&format!("Start {DATABASE}"));
        desktop.click(&format!("Start {PREVIEW}"));
        let orders = Shell { connect: connect.clone() }.asked(desktop).forwards;
        let [Order::Start(first), Order::Start(second)] = &orders[..] else { panic!() };
        let state = State::Running { connections: 2, problem: None };
        desktop.report(&connect, Progress::Forward(first.id.clone(), state));
        let reason = "The server refused to listen at 0.0.0.0:8080. Something may listen there \
                      already, or the server does not allow it.";
        desktop
            .report(&connect, Progress::Forward(second.id.clone(), State::Failed(reason.into())));
        connect
    }
    fn statistics(desktop: &mut Desktop) {
        let connect = desktop.open("build");
        desktop.print(&connect, "\x1b[1;32mdev@build\x1b[0m:\x1b[1;34m~\x1b[0m$ ");
        let system = Report::System("Linux 6.8.0-45-generic".into());
        desktop.report(&connect, Progress::Metrics(system));
        for second in 0..240 {
            desktop.skip(Duration::from_secs(if second == 100 { 30 } else { 1 }));
            desktop.report(&connect, Progress::Metrics(Report::Sample(sample(second))));
        }
    }
    fn usage(desktop: &mut Desktop, is_set_up: bool) {
        statistics(desktop);
        let reading = harness::statistics::reading(is_set_up);
        let connect = desktop.connects().pop().unwrap();
        desktop.report(&connect, Progress::Metrics(Report::Limits(reading)));
    }
    /// Several sessions in one tab, each with its own numbers.
    fn grid(desktop: &mut Desktop, count: usize) {
        usage(desktop, true);
        for _ in 1..count {
            desktop.split();
            let connect = Shell::latest(desktop).connect;
            desktop.print(&connect, "\x1b[1;32mdev@build\x1b[0m:\x1b[1;34m~\x1b[0m$ ");
            for second in 0..60 {
                desktop.skip(Duration::from_secs(1));
                desktop.report(&connect, Progress::Metrics(Report::Sample(sample(second))));
            }
            let reading = harness::statistics::reading(true);
            desktop.report(&connect, Progress::Metrics(Report::Limits(reading)));
        }
    }
    vec![
        ("usage-grid-2", with_usage, |desktop| grid(desktop, 2)),
        ("usage-grid-4", with_usage, |desktop| grid(desktop, 4)),
        ("usage-grid-4-charts", with_usage, |desktop| {
            grid(desktop, 4);
            desktop.click("Show charts");
        }),
        ("usage-grid-4-unavailable", with_usage, |desktop| {
            grid(desktop, 4);
            let reason = "They need a Linux server. This one is Darwin.";
            let connect = Shell::latest(desktop).connect;
            desktop.report(&connect, Progress::Metrics(Report::Unavailable(reason.into())));
        }),
        ("usage-grid-9", with_usage, |desktop| grid(desktop, 9)),
        ("usage-grid-9-charts", with_usage, |desktop| {
            grid(desktop, 9);
            desktop.click("Show charts");
        }),
        ("usage-grid-16", with_usage, |desktop| grid(desktop, 16)),
        ("statistics-grid-9", light, |desktop| {
            statistics(desktop);
            for _ in 1..9 {
                desktop.split();
                let connect = Shell::latest(desktop).connect;
                desktop.report(&connect, Progress::Metrics(Report::Sample(sample(30))));
            }
        }),
        ("usage", with_usage, |desktop| usage(desktop, true)),
        ("usage-tooltip", with_usage, |desktop| {
            usage(desktop, true);
            hover_gauge(desktop, "Codex");
        }),
        (
            "usage-small",
            || Options { size: Vec2::new(1024.0, 640.0), ..with_usage() },
            |desktop| {
                usage(desktop, true);
            },
        ),
        ("usage-details", with_usage, |desktop| {
            usage(desktop, true);
            desktop.click("Claude");
        }),
        ("usage-offer", with_usage, |desktop| {
            usage(desktop, false);
            desktop.click("Set up Claude");
        }),
        ("forwards", with_two_forwards, |desktop| drop(running(desktop))),
        ("forwards-light", light, |desktop| {
            running(desktop);
            desktop.split();
            desktop.report(&desktop.connects().pop().unwrap(), Progress::Opened);
        }),
        ("forwards-small", small, |desktop| {
            running(desktop);
            desktop.split();
            desktop.report(&desktop.connects().pop().unwrap(), Progress::Opened);
        }),
        ("statistics-small", small, |desktop| {
            statistics(desktop);
            desktop.click("Show charts");
            desktop.split();
            desktop.report(&desktop.connects().pop().unwrap(), Progress::Opened);
        }),
        ("forwards-none", without_forwards, |desktop| drop(forwards(desktop))),
        ("forwards-form", Options::default, |desktop| {
            forwards(desktop);
            desktop.click("New forward");
            desktop.click("The server");
            desktop.replace("Address", "0.0.0.0");
            desktop.click("Save");
        }),
        ("statistics", Options::default, statistics),
        ("statistics-charts", Options::default, |desktop| {
            statistics(desktop);
            desktop.click("Show charts");
        }),
        ("statistics-charts-light", light, |desktop| {
            statistics(desktop);
            desktop.click("Show charts");
            desktop.click("Files");
        }),
        ("statistics-waiting", Options::default, |desktop| drop(desktop.open("build"))),
        ("statistics-unavailable", Options::default, |desktop| {
            let connect = desktop.open("build");
            let reason = "They need a Linux server. This one is FreeBSD.";
            desktop.report(&connect, Progress::Metrics(Report::Unavailable(reason.into())));
        }),
    ]
}
