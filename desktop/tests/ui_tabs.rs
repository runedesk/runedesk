//! The strip of tabs along the top: opening another tab, copies, and what a click does.

mod harness;

use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Node;
use egui_kittest::kittest::{NodeT, Queryable};
use harness::{CTRL, Desktop, Options, Scene, draw};
use runedesk::model::Protocol;
use runedesk::runtime::Progress;

/// The tabs from left to right, by what they are called.
fn tabs(desktop: &Desktop) -> Vec<String> {
    let tabs = desktop.window.query_all_by_role(Role::Tab);
    let mut tabs: Vec<_> =
        tabs.map(|tab| (tab.rect().left(), tab.accesskit_node().label().unwrap())).collect();
    tabs.sort_by(|a, b| a.0.total_cmp(&b.0));
    tabs.into_iter().map(|(_, tab)| tab.split(", ").next().unwrap().to_owned()).collect()
}

fn tab<'a>(desktop: &'a Desktop, name: &str) -> Node<'a> {
    let name = format!("{name}, ");
    let mut tabs = desktop.window.query_all_by_role(Role::Tab);
    tabs.find(|tab| tab.accesskit_node().label().unwrap().starts_with(&name)).unwrap()
}

fn right_click_tab(desktop: &mut Desktop, name: &str) {
    tab(desktop, name).click_secondary();
    desktop.window.run_ok();
}

fn double_click_tab(desktop: &mut Desktop, name: &str) {
    let middle = tab(desktop, name).rect().center();
    desktop.click_at(middle, 2);
    desktop.window.run_ok();
}

#[test]
fn a_new_tab_offers_this_computer_and_every_session() {
    let mut desktop = Desktop::new(Options::default());
    desktop.click("New tab");
    assert!(desktop.is_focused("Search sessions or commands"));
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects()[0].target.session.fields.name, "nas");
    assert_eq!(tabs(&desktop), ["nas"]);

    // From a tab as well, and a way back.
    desktop.click("New tab");
    desktop.press(Key::Escape);
    assert_eq!(tabs(&desktop), ["nas"]);
    desktop.click("New tab");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects()[1].target.session.fields.protocol, Protocol::Local);
    assert_eq!(tabs(&desktop), ["nas", "Local terminal"]);
}

#[test]
fn a_copy_of_a_tab_has_a_connection_of_its_own() {
    let mut desktop = Desktop::new(Options::default());
    let first = desktop.open("build");
    desktop.report(&first, Progress::Opened);
    desktop.click("Sessions");
    desktop.open("nas");
    right_click_tab(&mut desktop, "build");
    desktop.click("Duplicate");
    assert_eq!(tabs(&desktop), ["build", "build (2)", "nas"]);
    let copy = desktop.connects().pop().unwrap();
    assert_eq!(copy.target.session, first.target.session);
    assert_ne!(copy.connection, first.connection);

    // What is typed goes to the copy, which is in front.
    desktop.report(&copy, Progress::Opened);
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&copy), "ls");
    assert_eq!(desktop.typed(&first), "");

    right_click_tab(&mut desktop, "build");
    desktop.click("Close");
    assert_eq!(tabs(&desktop), ["build (2)", "nas"]);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("duplicate");
    desktop.press(Key::Enter);
    assert_eq!(tabs(&desktop), ["build (2)", "build", "nas"]);
}

#[test]
fn a_tab_can_have_another_name_while_it_is_open() {
    let mut desktop = Desktop::new(Options::default());
    let build = desktop.open("build");
    right_click_tab(&mut desktop, "build");
    desktop.click("Rename…");
    desktop.type_text("Release logs");
    desktop.press(Key::Enter);
    assert_eq!(tabs(&desktop), ["Release logs"]);
    assert_eq!(desktop.typed(&build), "", "the name does not go to the server");
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&build), "ls");
    assert!(desktop.saved().sessions.iter().all(|session| session.fields.name != "Release logs"));

    // A double click asks too. Cancel changes nothing.
    double_click_tab(&mut desktop, "Release logs");
    desktop.type_text("Something else");
    assert_eq!(desktop.value("Tab name").as_deref(), Some("Something else"));
    desktop.press(Key::Escape);
    assert_eq!(tabs(&desktop), ["Release logs"]);

    // Without a name, it has its usual one again.
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("rename");
    desktop.press(Key::Enter);
    assert_eq!(desktop.value("Tab name").as_deref(), Some("Release logs"));
    desktop.press(Key::Backspace);
    desktop.click("Rename");
    assert_eq!(tabs(&desktop), ["build"]);
}

#[test]
fn the_button_for_a_new_tab_stays_in_reach_of_many_tabs() {
    let mut desktop = Desktop::new(Options::default());
    for _ in 0..12 {
        desktop.click("New tab");
        desktop.press(Key::Enter);
    }
    let (button, settings) = (desktop.place("New tab"), desktop.place("Settings"));
    assert!(button.right() <= settings.left(), "{button:?} {settings:?}");
    desktop.click("New tab");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 13);
}

#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    let scenes: Vec<Scene> = vec![
        ("tabs-new", Options::default, |desktop| desktop.click("New tab")),
        ("tabs-menu", Options::default, |desktop| {
            let build = desktop.open("build");
            desktop.report(&build, Progress::Opened);
            right_click_tab(desktop, "build");
        }),
        ("tabs-rename", Options::default, |desktop| {
            desktop.click("New tab");
            desktop.press(Key::Enter);
            double_click_tab(desktop, "Local terminal");
            desktop.type_text("Release logs");
            desktop.press(Key::Enter);
            desktop.click("New tab");
            desktop.press(Key::Enter);
            double_click_tab(desktop, "Local terminal (2)");
            desktop.type_text("Database");
        }),
        ("tabs-copy", Options::default, |desktop| {
            let build = desktop.open("build");
            desktop.report(&build, Progress::Opened);
            right_click_tab(desktop, "build");
            desktop.click("Duplicate");
        }),
        ("tabs-many", Options::default, |desktop| {
            for _ in 0..12 {
                desktop.click("New tab");
                desktop.press(Key::Enter);
            }
        }),
    ];
    draw(scenes);
}
