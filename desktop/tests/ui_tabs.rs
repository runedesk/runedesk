//! The strip of tabs along the top: opening another tab, copies, and what a click does.

mod harness;

use egui::accesskit::Role;
use egui::{CursorIcon, Key, Pos2, Rect, ViewportCommand, ViewportId, pos2, vec2};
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

fn place_main_window(desktop: &mut Desktop) -> Pos2 {
    let origin = pos2(100.0, 50.0);
    let main = desktop.window.input_mut().viewports.get_mut(&ViewportId::ROOT).unwrap();
    main.inner_rect = Some(Rect::from_min_size(origin, vec2(1200.0, 800.0)));
    origin
}

fn drag_to(desktop: &mut Desktop, name: &str, to: Pos2) {
    let from = tab(desktop, name).rect().center();
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at(to);
    desktop.window.run_ok();
}

#[test]
fn a_tab_comes_back_when_its_window_closes() {
    let mut desktop = Desktop::new(Options::default());
    let build = desktop.open("build");
    desktop.click("Split");
    let right = desktop.connects().pop().unwrap();
    desktop.report(&right, Progress::Opened);
    place_main_window(&mut desktop);
    right_click_tab(&mut desktop, "build");
    desktop.click("Detach");
    assert!(tabs(&desktop).is_empty());
    let mut child = desktop.child("build");
    assert_eq!(desktop.window.output().viewport_output[&child.id].builder.position, None);
    child.step();
    child.step();
    assert!(child.paints("Back to main window"));
    child.send(egui::Event::Text("ls".into()));
    assert_eq!(desktop.typed(&right), "ls");
    assert_eq!(desktop.typed(&build), "");
    child.close();
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    assert_eq!(tabs(&desktop), ["build"]);
    assert_eq!(desktop.window.output().viewport_output.len(), 1);
    assert!(desktop.ended().is_empty());
    desktop.type_text("again");
    assert_eq!(desktop.typed(&right), "again");
}

#[test]
fn keys_left_in_the_main_window_do_not_follow_a_tab() {
    let mut desktop = Desktop::new(Options::default());
    let build = desktop.open("build");
    let mut child = desktop.detach("build");
    child.step();

    // After a logic-only pass eframe keeps the input and appends the
    // next window's input to it, even when that window is a child.
    let mut saved = egui::RawInput::default();
    saved.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
    saved.events.push(egui::Event::Text("main".into()));
    let ctx = desktop.window.ctx.clone();
    let app = desktop.window.state_mut();
    eframe::App::raw_input_hook(app, &ctx, &mut saved);
    let _ = ctx.run_logic(&saved, |ctx| {
        eframe::App::logic(app, ctx, &mut eframe::Frame::_new_kittest());
    });
    child.input.events.push(egui::Event::Text("child".into()));
    saved.append(child.input.take());
    eframe::App::raw_input_hook(app, &ctx, &mut saved);
    child.input = saved;
    child.step();
    assert_eq!(desktop.typed(&build), "child");
}

#[test]
fn a_drag_shows_what_will_happen_and_escape_calls_it_off() {
    let mut desktop = Desktop::new(Options::default());
    let build = desktop.open("build");
    let from = tab(&desktop, "build").rect().center();
    drag_to(&mut desktop, "build", from + vec2(20.0, 0.0));
    assert_eq!(desktop.window.output().platform_output.cursor_icon, CursorIcon::Grabbing);
    assert!(!desktop.paints("Release to open a window"));

    let outside = from + vec2(0.0, 120.0);
    desktop.window.hover_at(outside);
    desktop.window.run_ok();
    assert!(desktop.paints("Release to open a window"));
    desktop.press(Key::Escape);
    assert!(!desktop.paints("Release to open a window"));
    desktop.window.drop_at(outside);
    desktop.window.run_ok();
    assert_eq!(tabs(&desktop), ["build"]);
    assert_eq!(desktop.typed(&build), "", "Escape was for the drag");
}

#[test]
fn a_tab_opens_where_it_was_released_even_on_another_screen() {
    let mut desktop = Desktop::new(Options::default());
    desktop.open("build");
    let origin = place_main_window(&mut desktop);
    let main = desktop.window.input_mut().viewports.get_mut(&ViewportId::ROOT).unwrap();
    main.native_pixels_per_point = Some(1.5);
    desktop.window.run_ok();

    let over = pos2(-600.0, 320.0);
    drag_to(&mut desktop, "build", over);
    let release = over + vec2(32.0, 20.0);
    desktop.window.drop_at(release);
    desktop.window.hover_at(pos2(12.0, 20.0));
    desktop.window.run_ok();
    let mut child = desktop.child("build");
    let start = desktop.window.output().viewport_output[&child.id].builder.position.unwrap();
    let here = origin + release.to_vec2();
    assert!((start.x - here.x).abs() < 100.0 && (start.y - here.y).abs() < 32.0);

    child.input.viewports.get_mut(&child.id).unwrap().native_pixels_per_point = Some(1.0);
    child.step();
    let moved = |child: &harness::Child| {
        child.output.viewport_output[&child.id].commands.iter().find_map(|cmd| match cmd {
            ViewportCommand::OuterPosition(at) => Some(*at),
            _ => None,
        })
    };
    let there = if cfg!(target_os = "macos") { here } else { here * 1.5 };
    let at = moved(&child).unwrap_or(start);
    assert!((at.x - there.x).abs() < 100.0 && (at.y - there.y).abs() < 32.0, "{at:?}");
    // Someone moves the window. Neither its own pass nor the main one puts it back.
    child.input.viewports.get_mut(&child.id).unwrap().native_pixels_per_point = Some(2.0);
    child.step();
    assert_eq!(moved(&child), None);
    desktop.window.run_ok();
    assert_eq!(desktop.window.output().viewport_output[&child.id].builder.position, Some(start));
}

#[test]
fn a_drag_outside_the_strip_and_the_search_open_two_windows() {
    let mut desktop = Desktop::new(Options::default());
    let build = desktop.open("build");
    desktop.click("Sessions");
    let nas = desktop.open("nas");
    let from = tab(&desktop, "build").rect().center();
    let to = from + vec2(0.0, 110.0);
    drag_to(&mut desktop, "build", to);
    desktop.window.drop_at(to);
    desktop.window.run_ok();
    assert_eq!(tabs(&desktop), ["nas"]);
    place_main_window(&mut desktop);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("detach");
    desktop.press(Key::Enter);
    assert!(tabs(&desktop).is_empty());
    assert_eq!(desktop.window.output().viewport_output.len(), 3);
    let mut first = desktop.child("build");
    let mut second = desktop.child("nas");
    // Without screen coordinates the system chooses. It does too for the search.
    for id in [first.id, second.id] {
        assert_eq!(desktop.window.output().viewport_output[&id].builder.position, None);
    }
    first.step();
    second.step();
    first.press(CTRL, Key::W);
    desktop.window.run_ok();
    assert_eq!(desktop.ended(), [build.connection]);
    assert_eq!(desktop.window.output().viewport_output.len(), 2);
    second.step();
    second.click("Back to main window");
    desktop.window.run_ok();
    assert_eq!(tabs(&desktop), ["nas"]);
    assert!(!desktop.ended().contains(&nas.connection));
}

#[test]
fn opening_the_same_session_again_calls_its_window_forward() {
    let mut desktop = Desktop::new(Options::default());
    desktop.open("build");
    let child = desktop.detach("build");
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    desktop.type_text("build");
    desktop.strike(egui::Modifiers::NONE, Key::Enter);
    desktop.window.step();
    let commands = &desktop.window.output().viewport_output[&child.id].commands;
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)), "{commands:?}");
    assert!(commands.contains(&egui::ViewportCommand::Focus));
    assert!(tabs(&desktop).is_empty());
    assert_eq!(desktop.connects().len(), 1);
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
