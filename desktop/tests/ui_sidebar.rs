//! The sidebar with the saved sessions beside an open one.

mod harness;

use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers, Vec2, ViewportCommand, ViewportId, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use harness::{CTRL, Desktop, NOW, Options, Scene, draw, rows};
use runedesk::model::{SessionDraft, SessionId, Settings, TrustedKey};
use runedesk::rdp::Signal;
use runedesk::runtime::{Connect, Input, Progress};
use runedesk::screen::Region;
use runedesk::store::Store;
use runedesk::trust::{CERTIFICATE, question};
use runedesk::workspace::Question;
use winit::keyboard::KeyCode;

const SEARCH: &str = "Search sessions";
const TOGGLE: &str = "Show your sessions in a sidebar";

fn with_sidebar() -> Options {
    let prepare = Box::new(|store: &mut Store| {
        let before = Settings::default();
        let after = Settings { show_sidebar: true, ..before.clone() };
        store.change_settings(&before, &after).unwrap();
    });
    Options { prepare, ..Options::default() }
}

fn is_shown(desktop: &Desktop) -> bool {
    let mut fields = desktop.window.query_all_by_label(SEARCH);
    fields.any(|field| field.accesskit_node().is_text_input())
}

/// Clicks a session or folder once.
fn click_row(desktop: &mut Desktop, name: &str) {
    desktop.row(name).click();
    desktop.window.run_ok();
}

/// The tab in front.
fn front(desktop: &Desktop) -> Option<String> {
    let mut tabs = desktop.window.query_all_by_role(Role::Tab);
    let tab = tabs.find(|tab| tab.accesskit_node().toggled() == Some(Toggled::True))?;
    tab.accesskit_node().label()?.split(", ").next().map(str::to_owned)
}

fn names(connects: &[Connect]) -> Vec<&str> {
    connects.iter().map(|connect| connect.target.session.fields.name.as_str()).collect()
}

#[test]
fn the_settings_show_and_hide_it() {
    let mut desktop = Desktop::new(Options::default());
    desktop.open("build");
    assert!(!is_shown(&desktop), "it is off until someone wants it");
    desktop.open_settings();
    assert!(!desktop.is_checked(TOGGLE));
    desktop.click(TOGGLE);
    desktop.wait_until_saved("the choice", |library| library.settings.show_sidebar);
    assert!(!is_shown(&desktop), "it belongs to an open session");
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(front(&desktop).as_deref(), Some("build"));
    assert!(is_shown(&desktop));

    let mut desktop = desktop.restart();
    assert!(!is_shown(&desktop), "the list has everything already");
    desktop.open("build");
    assert!(is_shown(&desktop));
    desktop.open_settings();
    desktop.click(TOGGLE);
    desktop.wait_until_saved("the choice", |library| !library.settings.show_sidebar);
    desktop.open("build");
    assert!(!is_shown(&desktop));
}

#[test]
fn one_click_goes_to_an_open_session_or_opens_it() {
    let mut desktop = Desktop::new(with_sidebar());
    let build = desktop.open("build");
    click_row(&mut desktop, "nas");
    assert_eq!(names(&desktop.connects()), ["build", "nas"]);
    assert_eq!(front(&desktop).as_deref(), Some("nas"));
    assert_eq!(desktop.selected().as_deref(), Some("nas"));

    click_row(&mut desktop, "build");
    assert_eq!(desktop.connects().len(), 2, "it was open already");
    assert_eq!(front(&desktop).as_deref(), Some("build"));
    assert_eq!(desktop.selected().as_deref(), Some("build"));
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&build), "ls", "whoever goes there can type at once");
}

#[test]
fn a_double_click_means_the_same_as_one() {
    let mut desktop = Desktop::new(with_sidebar());
    desktop.open("build");
    let nas = desktop.row("nas").rect().center();
    desktop.click_at(nas, 2);
    desktop.window.run_ok();
    assert_eq!(names(&desktop.connects()), ["build", "nas"]);

    let lab = desktop.row("Lab").rect().center();
    for _ in 0..2 {
        desktop.click_at(lab, 1);
        desktop.window.step();
    }
    desktop.wait_for("Lab, folder, 1 session, closed");
    desktop.settle();
    assert!(desktop.shows("Lab, folder, 1 session, closed"));
}

#[test]
fn it_goes_between_a_remote_desktop_and_a_terminal() {
    let mut desktop = Desktop::new(with_sidebar());
    let build = desktop.open("build");
    click_row(&mut desktop, "lab");
    let lab = desktop.connects().pop().unwrap();
    let size = lab.screen.lock().wanted().expect("the pane was measured").size;
    let window = desktop.window.ctx.content_rect().width();
    assert!(f32::from(size.width) < window - 180.0, "it gets the room beside the sidebar");
    let all = Region { left: 0, top: 0, right: size.width - 1, bottom: size.height - 1 };
    let pixels = vec![0x33_3366; usize::from(size.width) * usize::from(size.height)];
    lab.screen.lock().draw(size, all, &pixels).unwrap();
    desktop.report(&lab, Progress::Opened);
    desktop.report(&lab, Progress::Drawn);
    assert!(desktop.raw_keys.key(KeyCode::KeyA, true, false), "the desktop has the keyboard");
    desktop.window.run_ok();

    click_row(&mut desktop, "build");
    let released = desktop
        .inputs(&lab)
        .into_iter()
        .any(|input| matches!(input, Input::Desktop(Signal::Release)));
    assert!(released, "nothing stays pressed over there");
    assert!(!desktop.raw_keys.key(KeyCode::KeyB, true, false));
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&build), "ls");
}

#[test]
fn each_row_says_how_its_session_is() {
    let mut desktop = Desktop::new(with_sidebar());
    let build = desktop.open("build");
    click_row(&mut desktop, "nas");
    let nas = desktop.connects().pop().unwrap();
    desktop.report(&nas, Progress::Failed("Nobody answered.".into()));
    assert_eq!(
        rows(&desktop.window),
        [
            "Lab, folder, 1 session, open",
            "lab, RDP, dev@lab.example:3389",
            "Servers, folder, 2 sessions, open",
            "build, SSH, dev@build.example:2222, Open",
            "nas, SFTP, dev@192.0.2.25:22, Failed",
            "búnker 東京, SSH, 运维@[2001:db8::25]:22",
        ]
    );
    desktop.report(&build, Progress::Ended(None));
    assert!(desktop.shows("build, SSH, dev@build.example:2222, Ended"));

    // As in the list, it connects again.
    click_row(&mut desktop, "build");
    assert_eq!(names(&desktop.connects()), ["build", "nas", "build"]);
}

#[test]
fn the_search_opens_a_session_and_no_key_gets_to_the_one_behind_it() {
    let mut desktop = Desktop::new(with_sidebar());
    let build = desktop.open("build");
    desktop.fill(SEARCH, "e");
    assert!(desktop.listed().len() > 1);
    let second = desktop.listed()[1].clone();
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Enter);
    assert_eq!(names(&desktop.connects()).last(), Some(&second.as_str()));
    assert_eq!(front(&desktop), Some(second));
    assert_eq!(desktop.value(SEARCH).as_deref(), Some(""), "the whole list is back");
    assert!(!desktop.is_focused(SEARCH));
    assert_eq!(desktop.typed(&build), "");
}

#[test]
fn enter_goes_back_to_the_session_in_front() {
    let mut desktop = Desktop::new(with_sidebar());
    let build = desktop.open("build");
    desktop.fill(SEARCH, "build");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 1);
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&build), "ls");
}

#[test]
fn typing_in_the_search_does_not_connect_the_session_behind_it_again() {
    for name in ["build", "lab"] {
        let mut desktop = Desktop::new(with_sidebar());
        let connect = desktop.open(name);
        desktop.report(&connect, Progress::Failed("Nobody answered.".into()));
        desktop.fill(SEARCH, "r");
        desktop.press(Key::R);
        assert_eq!(desktop.connects().len(), 1, "{name}");

        desktop.press(Key::Escape);
        desktop.press(Key::Escape);
        desktop.press(Key::R);
        assert_eq!(names(&desktop.connects()), [name, name], "now the key is for the session");
    }
}

#[test]
fn a_question_waits_until_the_search_is_over() {
    let mut desktop = Desktop::new(with_sidebar());
    let lab = desktop.open("lab");
    desktop.fill(SEARCH, "bu");
    let certificate = TrustedKey {
        host: "lab.example".to_owned(),
        port: 3389,
        algorithm: CERTIFICATE.to_owned(),
        public_key: "QUJD".to_owned(),
    };
    let offer = question(&[], certificate).unwrap();
    desktop.report(&lab, Progress::Asked(Question::Trust(offer)));
    assert!(desktop.shows("Trust and connect"));
    assert!(desktop.is_focused(SEARCH));
    desktop.type_text("ild");
    assert_eq!(desktop.value(SEARCH).as_deref(), Some("build"));

    desktop.press(Key::Escape);
    desktop.press(Key::Escape);
    assert!(desktop.shows("Trust and connect"), "Escape was for the search");
    assert!(desktop.is_focused("Cancel"));
}

#[test]
fn escape_empties_the_search_and_then_leaves_it() {
    let mut desktop = Desktop::new(with_sidebar());
    let build = desktop.open("build");
    desktop.fill(SEARCH, "nothing like it");
    assert!(desktop.shows("No sessions found"));
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 1);
    desktop.press(Key::Escape);
    assert_eq!(desktop.value(SEARCH).as_deref(), Some(""));
    assert!(desktop.is_focused(SEARCH));
    // Nothing is chosen, so these do nothing.
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 1);
    assert_eq!(desktop.typed(&build), "");

    desktop.press(Key::Escape);
    assert!(!desktop.is_focused(SEARCH));
    assert_eq!(desktop.typed(&build), "", "Escape was for the search");
    desktop.press(Key::Escape);
    assert_eq!(desktop.typed(&build), "\u{1b}", "and this one is for the terminal");
}

#[test]
fn it_has_the_folders_of_the_list() {
    let mut desktop = Desktop::new(with_sidebar());
    desktop.open("build");
    click_row(&mut desktop, "Servers");
    desktop.wait_for("Servers, folder, 2 sessions, closed");
    assert_eq!(desktop.listed(), ["lab", "búnker 東京"]);
    desktop.fill(SEARCH, "nas");
    assert_eq!(desktop.listed(), ["nas"], "a search looks into closed folders");
    desktop.press(Key::Escape);
    desktop.click("Sessions");
    desktop.clear("Search sessions or commands");
    assert!(desktop.shows("Servers, folder, 2 sessions, closed"));
    desktop.click("Show all sessions without folders");
    desktop.wait_until_saved("the choice", |library| !library.settings.show_folders);
    desktop.press_with(CTRL, Key::Tab);
    assert!(is_shown(&desktop) && !desktop.shows("folder,"));
    assert_eq!(desktop.listed().len(), 4);
}

#[test]
fn a_long_list_follows_the_session_in_front() {
    let session = |number| {
        let mut fields = SessionDraft::new().fields;
        fields.name = format!("server-{number:02}");
        fields.host = format!("server-{number:02}.example");
        fields.username = Some("dev".to_owned());
        (SessionId::generate(), fields)
    };
    let Options { prepare: turn_on, .. } = with_sidebar();
    let prepare = Box::new(move |store: &mut Store| {
        turn_on(store);
        store.create_sessions((0..40).map(session).collect(), NOW).unwrap();
    });
    let mut desktop = Desktop::new(Options { fixture: None, prepare, ..Options::default() });
    let is_listed = |desktop: &Desktop, name: &str| desktop.listed().iter().any(|it| it == name);
    desktop.open("server-00");
    assert!(is_listed(&desktop, "server-00") && !is_listed(&desktop, "server-39"));
    desktop.open("server-39");
    assert!(is_listed(&desktop, "server-39") && !is_listed(&desktop, "server-00"));

    // Whoever scrolls away from it stays there.
    desktop.window.hover_at(desktop.row("server-39").rect().center());
    desktop.window.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 5000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    desktop.window.run_ok();
    desktop.rest();
    assert!(is_listed(&desktop, "server-00") && !is_listed(&desktop, "server-39"));
}

#[test]
fn it_leaves_a_small_window_and_full_screen_to_the_session() {
    let mut desktop = Desktop::new(Options { size: Vec2::new(720.0, 480.0), ..with_sidebar() });
    desktop.open("build");
    assert!(!is_shown(&desktop));
    desktop.window.set_size(Vec2::new(1024.0, 640.0));
    desktop.window.run_ok();
    assert!(is_shown(&desktop));

    for is_full in [true, false] {
        let viewports = &mut desktop.window.input_mut().viewports;
        viewports.get_mut(&ViewportId::ROOT).unwrap().fullscreen = Some(is_full);
        desktop.window.run_ok();
        assert_eq!(is_shown(&desktop), !is_full);
    }
}

#[test]
fn a_terminal_keeps_some_room_between_a_wide_sidebar_and_a_wide_drawer() {
    let mut desktop = Desktop::new(Options { size: Vec2::new(1600.0, 640.0), ..with_sidebar() });
    let build = desktop.open("build");
    desktop.print(&build, "$ ");
    desktop.click("Forwarding");
    let terminal = |desktop: &Desktop| desktop.window.get_by_role(Role::Terminal).rect();
    let drag = |desktop: &mut Desktop, from: f32, to: f32| {
        desktop.drag(pos2(from, 300.0), pos2(to, 300.0));
        desktop.window.run_ok();
    };
    let left = terminal(&desktop).left();
    drag(&mut desktop, left - 2.0, 700.0);
    let right = terminal(&desktop).right();
    drag(&mut desktop, right + 2.0, 700.0);
    let between = terminal(&desktop);
    assert!((between.left() - 400.0).abs() < 6.0, "{between}");
    assert!((between.right() - 1040.0).abs() < 6.0, "{between}");

    desktop.window.set_size(Vec2::new(800.0, 480.0));
    desktop.window.run_ok();
    assert!(is_shown(&desktop));
    assert!(terminal(&desktop).width() > 230.0, "{}", terminal(&desktop));
}

#[test]
fn a_click_raises_the_window_of_a_detached_session() {
    let mut desktop = Desktop::new(with_sidebar());
    desktop.open("build");
    click_row(&mut desktop, "nas");
    let nas = desktop.connects().pop().unwrap();
    desktop.report(&nas, Progress::Opened);
    let mut child = desktop.detach("nas");
    child.step();
    assert!(!child.paints(SEARCH), "only the main window has it");
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    assert_eq!(front(&desktop).as_deref(), Some("build"));
    let at = desktop.row("nas").rect().center();
    desktop.click_at(at, 1);
    desktop.window.step();
    let commands = &desktop.window.output().viewport_output[&child.id].commands;
    assert!(commands.contains(&ViewportCommand::Focus), "{commands:?}");
    assert_eq!(desktop.connects().len(), 2);
}

/// Several sessions in front of each other, one in every state.
fn busy(desktop: &mut Desktop) {
    let build = desktop.open("build");
    desktop.print(&build, "dev@build:~$ ");
    click_row(desktop, "nas");
    let nas = desktop.connects().pop().unwrap();
    desktop.report(&nas, Progress::Failed("Nobody answered.".into()));
    click_row(desktop, "lab");
    click_row(desktop, "build");
}

#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    fn light() -> Options {
        let prepare = Box::new(|store: &mut Store| {
            let before = Settings::default();
            let theme = runedesk::model::Theme::Light;
            let after = Settings { show_sidebar: true, theme, ..before.clone() };
            store.change_settings(&before, &after).unwrap();
        });
        Options { prepare, ..Options::default() }
    }
    let scenes: Vec<Scene> = vec![
        ("sidebar", with_sidebar, busy),
        ("sidebar-light", light, busy),
        ("sidebar-search", with_sidebar, |desktop| {
            busy(desktop);
            desktop.fill(SEARCH, "e");
            desktop.press(Key::ArrowDown);
        }),
        ("sidebar-nothing-found", with_sidebar, |desktop| {
            busy(desktop);
            desktop.fill(SEARCH, "nothing like it");
        }),
        ("sidebar-and-files", with_sidebar, |desktop| {
            busy(desktop);
            desktop.click("Files");
        }),
        (
            "sidebar-smallest",
            || Options { size: Vec2::new(800.0, 480.0), ..with_sidebar() },
            |desktop| {
                busy(desktop);
                desktop.click("Files");
            },
        ),
        ("sidebar-setting", with_sidebar, |desktop| desktop.open_settings()),
    ];
    draw(scenes);
}
