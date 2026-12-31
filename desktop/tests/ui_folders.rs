//! Folders in the list of sessions: making them, and dragging sessions into them.

mod harness;

use egui::{Key, Modifiers, Pos2, vec2};
use harness::{CTRL, Desktop, NOW, Options, Scene, draw, listed, rows};
use runedesk::model::{SessionDraft, SessionId};
use runedesk::runtime::Progress;
use runedesk::store::Library;

const LAB: &str = "Lab, folder, 1 session, open";
const SERVERS: &str = "Servers, folder, 2 sessions, open";

/// The folders “Lab” with lab in it, “Servers” with build and nas, and one session beside
/// them.
fn desktop() -> Desktop {
    Desktop::new(Options::default())
}

/// Sessions with these names, each in the folder beside it.
fn with(sessions: &[(String, Option<&str>)]) -> Desktop {
    let fields = |(name, folder): &(String, Option<&str>)| {
        let mut fields = SessionDraft::new().fields;
        fields.name.clone_from(name);
        fields.host = format!("{name}.example");
        fields.username = Some("dev".to_owned());
        fields.folder = folder.map(str::to_owned);
        fields
    };
    let sessions = sessions.iter().map(|it| (SessionId::generate(), fields(it))).collect();
    let prepare = Box::new(|store: &mut runedesk::store::Store| {
        store.create_sessions(sessions, NOW).unwrap();
    });
    Desktop::new(Options { fixture: None, prepare, ..Options::default() })
}

fn middle(desktop: &Desktop, row: &str) -> Pos2 {
    desktop.row(row).rect().center()
}

/// Presses the button on a row and moves to a place, without letting go.
fn hold(desktop: &mut Desktop, row: &str, to: Pos2) {
    let from = middle(desktop, row);
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at(from.lerp(to, 0.5));
    desktop.window.run_ok();
    desktop.window.hover_at(to);
    desktop.window.step();
    desktop.window.step();
}

fn drag(desktop: &mut Desktop, row: &str, to: Pos2) {
    hold(desktop, row, to);
    desktop.window.drop_at(to);
    desktop.window.step();
}

/// Which sessions are in which folder, as they are saved.
fn saved(desktop: &Desktop) -> Vec<(String, Option<String>)> {
    let library: Library = desktop.saved();
    library.sessions.into_iter().map(|it| (it.fields.name, it.fields.folder)).collect()
}

fn folder_of(desktop: &Desktop, session: &str) -> Option<String> {
    saved(desktop).into_iter().find(|(name, _)| name == session).unwrap().1
}

fn wait_for_rows(desktop: &mut Desktop, wanted: &[&str]) {
    let is_like = |(row, wanted): (&String, &&str)| row.starts_with(wanted);
    for _ in 0..50 {
        desktop.settle();
        let rows = rows(&desktop.window);
        if rows.len() == wanted.len() && rows.iter().zip(wanted).all(is_like) {
            return;
        }
    }
    panic!("{:?} instead of {wanted:?}", rows(&desktop.window));
}

#[test]
fn folders_come_first_and_open_and_close() {
    let mut desktop = desktop();
    wait_for_rows(&mut desktop, &[LAB, "lab", SERVERS, "build", "nas", "búnker"]);
    assert_eq!(desktop.selected().as_deref(), Some("lab"), "Enter connects");
    desktop.row("Servers").click();
    wait_for_rows(&mut desktop, &[LAB, "lab", "Servers, folder, 2 sessions, closed", "búnker"]);
    assert_eq!(desktop.selected().as_deref(), Some("Servers"));

    let mut desktop = desktop.restart();
    wait_for_rows(&mut desktop, &[LAB, "lab", "Servers, folder, 2 sessions, closed", "búnker"]);
    // The second click is not a wish to close it again.
    let at = middle(&desktop, "Servers");
    for _ in 0..2 {
        desktop.click_at(at, 1);
        desktop.window.step();
    }
    desktop.settle();
    wait_for_rows(&mut desktop, &[LAB, "lab", SERVERS, "build", "nas", "búnker"]);
}

#[test]
fn folders_open_and_close_from_the_keyboard() {
    let mut desktop = desktop();
    desktop.focus_list();
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("Servers"));
    desktop.press(Key::ArrowRight);
    desktop.settle();
    assert_eq!(desktop.listed().len(), 4, "it is open already");
    desktop.press(Key::ArrowLeft);
    wait_for_rows(&mut desktop, &[LAB, "lab", "Servers", "búnker"]);
    desktop.press(Key::ArrowLeft);
    desktop.settle();
    assert_eq!(desktop.listed(), ["lab", "búnker 東京"], "it is closed already");
    desktop.press(Key::Enter);
    wait_for_rows(&mut desktop, &[LAB, "lab", SERVERS, "build", "nas", "búnker"]);
    desktop.press(Key::ArrowDown);
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("nas"));
    desktop.press(Key::ArrowLeft);
    assert_eq!(desktop.selected().as_deref(), Some("Servers"), "from a session to its folder");
    assert!(desktop.connects().is_empty());
}

#[test]
fn a_folder_is_made_and_sessions_are_dragged_into_it() {
    let mut desktop = desktop();
    desktop.click("New folder or import");
    desktop.click("New folder…");
    assert!(desktop.is_focused("Folder name"));
    desktop.type_text(" Home ");
    desktop.press(Key::Enter);
    desktop.wait_for("Home, folder, 0 sessions, open");
    desktop.catch_up();
    assert_eq!(desktop.selected().as_deref(), Some("Home"));

    let home = middle(&desktop, "Home");
    drag(&mut desktop, "nas", home);
    desktop.wait_for("Home, folder, 1 session, open");
    let home = middle(&desktop, "Home");
    drag(&mut desktop, "búnker 東京", home);
    let rows = [LAB, "lab", "Servers, folder, 1", "build", "Home, folder, 2", "nas", "búnker"];
    wait_for_rows(&mut desktop, &rows);
    assert_eq!(folder_of(&desktop, "nas").as_deref(), Some("Home"));
    assert!(desktop.connects().is_empty());
    wait_for_rows(&mut desktop.restart(), &rows);
}

#[test]
fn a_closed_folder_takes_a_session_and_stays_closed() {
    let mut desktop = desktop();
    desktop.row("Servers").click();
    wait_for_rows(&mut desktop, &[LAB, "lab", "Servers", "búnker"]);
    let servers = middle(&desktop, "Servers");
    drag(&mut desktop, "búnker 東京", servers);
    wait_for_rows(&mut desktop, &[LAB, "lab", "Servers, folder, 3 sessions, closed"]);
    assert_eq!(folder_of(&desktop, "búnker 東京").as_deref(), Some("Servers"));
}

#[test]
fn a_session_can_be_dragged_between_the_ones_of_another_folder() {
    let mut desktop = desktop();
    let above_nas = middle(&desktop, "nas") - vec2(0.0, 12.0);
    drag(&mut desktop, "lab", above_nas);
    let rows = ["Lab, folder, 0", "Servers, folder, 3", "build", "lab", "nas", "búnker"];
    wait_for_rows(&mut desktop, &rows);
    assert_eq!(folder_of(&desktop, "lab").as_deref(), Some("Servers"));

    // Beside a session without a folder it leaves its own.
    let below = middle(&desktop, "búnker 東京") + vec2(0.0, 12.0);
    drag(&mut desktop, "build", below);
    let rows = ["Lab, folder, 0", "Servers, folder, 2", "lab", "nas", "búnker", "build"];
    wait_for_rows(&mut desktop, &rows);
    assert_eq!(folder_of(&desktop, "build"), None);
}

#[test]
fn a_session_can_leave_its_folder_when_nothing_else_is_outside() {
    let sessions = ["a", "b"].map(|name| (name.to_owned(), Some("Only")));
    let mut desktop = with(&sessions);
    let hint = "Drop it here to take it out of its folder";
    assert!(!desktop.paints(hint));
    let below = middle(&desktop, "b") + vec2(0.0, 44.0);
    hold(&mut desktop, "a", below);
    assert!(desktop.paints(hint));
    desktop.window.drop_at(below);
    wait_for_rows(&mut desktop, &["Only, folder, 1", "b", "a"]);
    assert!(!desktop.paints(hint));
    assert_eq!(folder_of(&desktop, "a"), None);
}

#[test]
fn a_drop_where_it_was_changes_nothing() {
    let mut desktop = desktop();
    let before = saved(&desktop);
    let own_folder = middle(&desktop, "Servers");
    let beside = middle(&desktop, "build") + vec2(0.0, 12.0);
    let itself = middle(&desktop, "build") + vec2(20.0, -4.0);
    for place in [own_folder, beside, itself] {
        drag(&mut desktop, "build", place);
        // The library answers in order, so a move would be saved before this.
        desktop.focus_list();
        desktop.press(Key::F);
        desktop.settle();
        assert_eq!(saved(&desktop), before);
    }
}

#[test]
fn a_folder_out_of_sight_comes_closer_while_someone_drags() {
    let mut sessions = vec![("inside".to_owned(), Some("Far up"))];
    sessions.extend((0..40).map(|number| (format!("host-{number:02}"), None)));
    let mut desktop = with(&sessions);
    desktop.focus_list();
    for _ in 0..45 {
        desktop.press(Key::ArrowDown);
    }
    assert!(!desktop.shows("Far up, folder"));
    let list = middle(&desktop, "host-39");
    let top = egui::pos2(list.x, 110.0);
    hold(&mut desktop, "host-39", top);
    desktop.wait_for("Far up, folder");
    for _ in 0..30 {
        desktop.window.step();
    }
    let folder = middle(&desktop, "Far up");
    desktop.window.hover_at(folder);
    desktop.window.step();
    desktop.window.drop_at(folder);
    desktop.wait_for("Far up, folder, 2 sessions");
    assert_eq!(folder_of(&desktop, "host-39").as_deref(), Some("Far up"));

    // And the other way.
    assert!(!desktop.shows("host-38"));
    hold(&mut desktop, "host-39", egui::pos2(list.x, 635.0));
    desktop.wait_for("host-38");
}

#[test]
fn alt_and_the_arrows_stay_in_the_folder() {
    let mut desktop = desktop();
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    desktop.settle();
    assert_eq!(desktop.listed(), ["lab", "build", "nas", "búnker 東京"], "it is alone there");
    desktop.row("build").click();
    desktop.window.run_ok();
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    desktop.wait_until("it moves", |window| listed(window)[1] == "nas");
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    desktop.settle();
    assert_eq!(desktop.listed(), ["lab", "nas", "build", "búnker 東京"], "it was the last one");
    desktop.press_with(Modifiers::ALT, Key::ArrowUp);
    desktop.wait_until("it moves back", |window| listed(window)[1] == "build");
    assert_eq!(folder_of(&desktop, "build").as_deref(), Some("Servers"));
}

/// Three folders of which the middle one is closed, and a session below them.
fn three_folders() -> Desktop {
    let sessions =
        [("a", Some("One")), ("b", Some("One")), ("c", Some("Two")), ("d", Some("Three"))];
    let mut sessions = sessions.map(|(name, folder)| (name.to_owned(), folder)).to_vec();
    sessions.push(("alone".to_owned(), None));
    let mut desktop = with(&sessions);
    desktop.row("Two").click();
    wait_for_rows(
        &mut desktop,
        &["One", "a", "b", "Two, folder, 1 session, closed", "Three", "d", "alone"],
    );
    desktop
}

#[test]
fn a_folder_can_be_dragged_between_the_others_with_what_is_in_it() {
    let mut desktop = three_folders();
    // Above the middle of the first folder and its sessions, so in front of it.
    let above = middle(&desktop, "a") - vec2(0.0, 6.0);
    drag(&mut desktop, "Three", above);
    let rows = ["Three", "d", "One", "a", "b", "Two", "alone"];
    wait_for_rows(&mut desktop, &rows);
    // Below that middle it lands behind the last session, and not between two.
    let below = middle(&desktop, "b");
    drag(&mut desktop, "Three", below);
    wait_for_rows(&mut desktop, &["One", "a", "b", "Three", "d", "Two", "alone"]);
    // The sessions without a folder stay below all folders.
    let alone = middle(&desktop, "alone");
    drag(&mut desktop, "One", alone);
    let rows = ["Three", "d", "Two", "One", "a", "b", "alone"];
    wait_for_rows(&mut desktop, &rows);
    assert_eq!(folder_of(&desktop, "a").as_deref(), Some("One"));

    // A drop where it was, or outside of the list, moves nothing.
    let itself = middle(&desktop, "Two") + vec2(20.0, 10.0);
    for place in [itself, egui::pos2(300.0, 20.0)] {
        drag(&mut desktop, "Two", place);
        desktop.settle();
        wait_for_rows(&mut desktop, &rows);
    }
    let mut desktop = desktop.restart();
    wait_for_rows(&mut desktop, &rows);
}

#[test]
fn a_folder_that_is_dropped_on_the_sessions_below_becomes_the_last_one() {
    let mut sessions = vec![("a".to_owned(), Some("One")), ("b".to_owned(), Some("Two"))];
    sessions.extend((0..8).map(|number| (format!("host-{number}"), None)));
    let mut desktop = with(&sessions);
    let host = middle(&desktop, "host-0");
    drag(&mut desktop, "One", host);
    desktop.wait_until("it moves", |window| rows(window)[2].starts_with("One"));
    assert_eq!(desktop.listed()[..3], ["b", "a", "host-0"]);
}

#[test]
fn a_folder_moves_from_the_keyboard_too() {
    let mut desktop = three_folders();
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    wait_for_rows(&mut desktop, &["One", "a", "b", "Three", "d", "Two", "alone"]);
    assert_eq!(desktop.selected().as_deref(), Some("Two"));
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    desktop.settle();
    wait_for_rows(&mut desktop, &["One", "a", "b", "Three", "d", "Two", "alone"]);
    desktop.press_with(Modifiers::ALT, Key::ArrowUp);
    wait_for_rows(&mut desktop, &["One", "a", "b", "Two", "Three", "d", "alone"]);
    desktop.press_with(Modifiers::ALT, Key::ArrowUp);
    wait_for_rows(&mut desktop, &["Two", "One", "a", "b", "Three", "d", "alone"]);
}

const ALL_AT_ONCE: &str = "Show all sessions without folders";

#[test]
fn all_sessions_show_without_folders_until_someone_wants_them_back() {
    let mut desktop = desktop();
    desktop.row("Servers").click();
    desktop.wait_for("Servers, folder, 2 sessions, closed");
    desktop.click(ALL_AT_ONCE);
    wait_for_rows(&mut desktop, &["lab", "build", "nas", "búnker"]);
    assert!(desktop.paints("Servers"), "each one still says where it is");

    // The order can change here as well, and nobody changes folders by that.
    let above_lab = middle(&desktop, "lab") - vec2(0.0, 12.0);
    drag(&mut desktop, "nas", above_lab);
    wait_for_rows(&mut desktop, &["nas", "lab", "build", "búnker"]);
    desktop.row("lab").click();
    desktop.window.run_ok();
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    wait_for_rows(&mut desktop, &["nas", "build", "lab", "búnker"]);
    assert_eq!(folder_of(&desktop, "nas").as_deref(), Some("Servers"));
    assert_eq!(folder_of(&desktop, "lab").as_deref(), Some("Lab"));

    let mut desktop = desktop.restart();
    wait_for_rows(&mut desktop, &["nas", "build", "lab", "búnker"]);
    desktop.click("Show folders");
    let closed = "Servers, folder, 2 sessions, closed";
    wait_for_rows(&mut desktop, &[LAB, "lab", closed, "búnker"]);
}

#[test]
fn a_new_folder_brings_the_folders_back() {
    let mut desktop = desktop();
    desktop.click(ALL_AT_ONCE);
    wait_for_rows(&mut desktop, &["lab", "build", "nas", "búnker"]);
    desktop.click("New folder or import");
    desktop.click("New folder…");
    desktop.type_text("Home");
    desktop.press(Key::Enter);
    wait_for_rows(&mut desktop, &[LAB, "lab", SERVERS, "build", "nas", "Home", "búnker"]);
    assert_eq!(desktop.selected().as_deref(), Some("Home"));
}

#[test]
fn a_session_moves_from_its_menu_too() {
    let mut desktop = desktop();
    desktop.right_click("lab");
    desktop.click("Move to folder");
    desktop.click("Servers");
    desktop.wait_for("Servers, folder, 3 sessions");
    desktop.right_click("lab");
    desktop.click("Move to folder");
    desktop.click("No folder");
    desktop.wait_for("Servers, folder, 2 sessions");
    assert_eq!(folder_of(&desktop, "lab"), None);

    desktop.right_click("lab");
    desktop.click("Move to folder");
    desktop.click("New folder…");
    desktop.type_text("Fresh");
    desktop.click("Create folder");
    desktop.wait_for("Fresh, folder, 1 session, open");
    assert_eq!(folder_of(&desktop, "lab").as_deref(), Some("Fresh"));
}

#[test]
fn a_name_is_checked_and_can_change() {
    let mut desktop = desktop();
    desktop.type_text("new folder");
    desktop.press(Key::Enter);
    desktop.press(Key::Enter);
    assert!(desktop.shows("Enter a name."));
    desktop.type_text("Lab");
    assert!(!desktop.shows("Enter a name."));
    desktop.press(Key::Enter);
    assert!(desktop.shows("There is already a folder with this name."));
    desktop.press(Key::Escape);

    desktop.clear("Search sessions or commands");
    desktop.row("Servers").click_secondary();
    desktop.window.run_ok();
    desktop.click("Rename…");
    assert_eq!(desktop.value("Folder name").as_deref(), Some("Servers"));
    // The old one is selected, so typing replaces it. It can also stay.
    desktop.press(Key::Enter);
    desktop.settle();
    assert!(desktop.shows(SERVERS) && !desktop.shows("Folder name"));
    desktop.focus_list();
    desktop.press(Key::E);
    desktop.type_text("Attic");
    desktop.press(Key::Enter);
    wait_for_rows(&mut desktop, &[LAB, "lab", "Attic, folder, 2", "build", "nas", "búnker"]);
    assert_eq!(desktop.selected().as_deref(), Some("Attic"));
    assert_eq!(folder_of(&desktop, "nas").as_deref(), Some("Attic"));
}

#[test]
fn a_folder_can_go_and_its_sessions_stay() {
    let mut desktop = desktop();
    desktop.row("Servers").click_secondary();
    desktop.window.run_ok();
    desktop.click("Delete");
    assert!(desktop.shows("The 2 sessions in it will stay in the list, without a folder."));
    desktop.click("Cancel");
    desktop.settle();
    assert!(desktop.shows(SERVERS));

    desktop.focus_list();
    desktop.press(Key::Delete);
    desktop.click("Delete folder");
    wait_for_rows(&mut desktop, &[LAB, "lab", "build", "nas", "búnker"]);
    assert_eq!(folder_of(&desktop, "nas"), None);
    // An empty one takes nothing with it, so nobody is asked.
    desktop.right_click("lab");
    desktop.click("Move to folder");
    desktop.click("No folder");
    desktop.wait_for("Lab, folder, 0 sessions");
    desktop.row("Lab").click();
    desktop.window.run_ok();
    desktop.press(Key::Delete);
    wait_for_rows(&mut desktop, &["build", "nas", "búnker", "lab"]);
}

#[test]
fn a_new_session_starts_in_the_folder_it_was_asked_for() {
    let mut desktop = desktop();
    desktop.row("Servers").click();
    desktop.wait_for("Servers, folder, 2 sessions, closed");
    desktop.right_click("Servers");
    desktop.click("New session here");
    desktop.type_text("fresh");
    desktop.fill("Host", "fresh.example");
    desktop.fill("Username", "dev");
    desktop.press_with(CTRL, Key::S);
    // Otherwise nobody would see what they saved.
    desktop.wait_for("Servers, folder, 3 sessions, open");
    assert_eq!(desktop.selected().as_deref(), Some("fresh"));
}

#[test]
fn the_form_of_a_session_offers_the_folders() {
    let mut desktop = desktop();
    desktop.right_click("búnker 東京");
    desktop.click("Edit");
    desktop.click("More options");
    desktop.click("Choose a folder");
    desktop.click("Lab");
    assert_eq!(desktop.value("Folder").as_deref(), Some("Lab"));
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("Lab, folder, 2 sessions");
}

#[test]
fn a_search_looks_into_every_folder() {
    let mut desktop = desktop();
    desktop.row("Servers").click();
    desktop.wait_for("Servers, folder, 2 sessions, closed");
    desktop.fill("Search sessions or commands", "nas");
    wait_for_rows(&mut desktop, &["nas"]);
    desktop.replace("Search sessions or commands", "servers");
    wait_for_rows(&mut desktop, &["build", "nas"]);
    // What it finds has an order of its own, so there is no place to drag anything to.
    let before = saved(&desktop);
    let below = middle(&desktop, "nas") + vec2(0.0, 12.0);
    drag(&mut desktop, "build", below);
    desktop.settle();
    assert_eq!(saved(&desktop), before);
    desktop.clear("Search sessions or commands");
    desktop.click("Filters");
    desktop.click("Folder");
    desktop.click("Servers");
    wait_for_rows(&mut desktop, &["build", "nas"]);
}

#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    let mixed: fn() -> Options = Options::default;
    let scenes: Vec<Scene> = vec![
        ("folders", mixed, |_| {}),
        ("folders-menu", mixed, |desktop| desktop.right_click("Servers")),
        ("folders-drag", mixed, |desktop| {
            let lab = middle(desktop, "Lab");
            hold(desktop, "nas", lab);
        }),
        ("folders-between", mixed, |desktop| {
            let between = middle(desktop, "build") + vec2(0.0, 12.0);
            hold(desktop, "lab", between);
        }),
        ("folders-order", mixed, |desktop| {
            let above = middle(desktop, "Lab") - vec2(0.0, 6.0);
            hold(desktop, "Servers", above);
        }),
        ("folders-off", mixed, |desktop| {
            desktop.click(ALL_AT_ONCE);
            desktop.settle();
        }),
        ("folders-move", mixed, |desktop| {
            desktop.right_click("nas");
            desktop.click("Move to folder");
        }),
        ("folders-name", mixed, |desktop| {
            desktop.click("New folder or import");
            desktop.click("New folder…");
            desktop.type_text("Lab");
            desktop.press(Key::Enter);
        }),
        ("folders-form", mixed, |desktop| {
            desktop.right_click("nas");
            desktop.click("Edit");
            desktop.click("More options");
            desktop.click("Choose a folder");
        }),
    ];
    draw(scenes);
}

#[test]
fn opening_a_folder_gathers_lone_tabs_and_leaves_grids_alone() {
    let mut desktop = desktop();
    desktop.right_click("Lab");
    assert!(!desktop.shows("Open in a grid"));
    desktop.press(Key::Escape);
    let build = desktop.open("build");
    desktop.click("Sessions");
    desktop.clear("Search sessions or commands");
    for count in [2, 4] {
        desktop.right_click("Servers");
        desktop.click("Open in a grid");
        let connections = desktop.connects();
        assert_eq!(connections.len(), count);
        assert_eq!(connections[count - 2].target.session.fields.name, "build");
        assert_eq!(connections[count - 1].target.session.fields.name, "nas");
        assert_eq!(connections[0].connection, build.connection);
        assert!(desktop.paints("Servers ⏐ 2"));
        let first = &connections[count - 2];
        if count > 2 {
            desktop.report(first, Progress::Opened);
        }
        desktop.type_text("first");
        assert_eq!(desktop.typed(first), "first");
        desktop.click("Sessions");
    }
    assert!(desktop.ended().is_empty());
}

#[test]
fn a_missing_username_does_not_keep_the_rest_of_the_folder_waiting() {
    let prepare = Box::new(|store: &mut runedesk::store::Store| {
        let mut fields = SessionDraft::new().fields;
        fields.name = "unfinished".into();
        fields.host = "unknown.example".into();
        fields.folder = Some("Servers".into());
        fields.username = None;
        store.create_sessions(vec![(SessionId::generate(), fields)], NOW).unwrap();
    });
    let mut desktop = Desktop::new(Options { prepare, ..Options::default() });
    desktop.right_click("Servers");
    desktop.click("Open in a grid");
    assert_eq!(desktop.connects().len(), 2);
    assert!(desktop.paints("Servers ⏐ 3"));
    assert!(desktop.shows("Enter a username."));
}
