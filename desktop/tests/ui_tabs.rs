//! The strip of tabs along the top: opening another tab, copies, and what a click does.

mod harness;

use egui::accesskit::Role;
use egui::{CursorIcon, Key, Pos2, Rect, ViewportCommand, ViewportId, pos2, vec2};
use egui_kittest::Node;
use egui_kittest::kittest::{NodeT, Queryable};
use harness::{CTRL, Desktop, Options, Scene, draw};
use runedesk::metrics::Report;
use runedesk::model::Protocol;
use runedesk::runtime::{Input, Progress};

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
    desktop.split();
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
    let to = from + vec2(0.0, -110.0);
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

fn add(desktop: &mut Desktop, name: &str) {
    desktop.click("Split");
    assert!(desktop.shows("Same session again"), "choosing {name}");
    assert!(!desktop.shows("New session"));
    desktop.type_text(name);
    desktop.press(Key::Enter);
}

#[test]
fn both_terminals_in_a_grid_keep_counting_when_the_keyboard_moves() {
    let mut desktop = Desktop::new(Options::default());
    let ssh = desktop.open("build");
    add(&mut desktop, "Local terminal");
    let local = desktop.connects().pop().unwrap();
    desktop.report(&local, Progress::Opened);
    for (terminal, system) in [(&ssh, "Linux 6.8"), (&local, "Windows 11 (26300)")] {
        assert!(desktop.inputs(terminal).iter().any(|order| matches!(order, Input::Metrics(true))));
        desktop.report(terminal, Progress::Metrics(Report::System(system.into())));
    }
    let both = |desktop: &Desktop| {
        assert!(desktop.paints("Linux 6.8") && desktop.paints("Windows 11 (26300)"));
        assert_eq!(desktop.window.query_all_by_label("Hide charts").count(), 2);
        for name in ["Terminal, build", "Terminal, Local terminal"] {
            let terminal = desktop.place(name);
            let bars = desktop.window.query_all_by_label("Hide charts").map(|bar| bar.rect());
            let below = |bar: &Rect| {
                bar.top() >= terminal.bottom() && terminal.x_range().contains(bar.center().x)
            };
            assert_eq!(bars.filter(below).count(), 1, "{name} has a bar of its own");
        }
    };
    desktop.click("Show charts");
    both(&desktop);
    let here = desktop.place("Terminal, build").center();
    desktop.click_at(here, 1);
    desktop.window.run_ok();
    both(&desktop);
    for terminal in [&local, &ssh] {
        assert!(!desktop.inputs(terminal).iter().any(|order| matches!(order, Input::Metrics(_))));
    }
}

#[test]
fn the_picker_moves_a_lone_tab_and_can_mix_every_protocol() {
    let mut desktop = Desktop::new(Options::default());
    let files = desktop.open("nas");
    let shell = desktop.open("build");
    add(&mut desktop, "nas");
    assert_eq!(desktop.connects().len(), 2);
    assert_eq!(tabs(&desktop), ["build"]);
    add(&mut desktop, "lab");
    add(&mut desktop, "Local terminal");
    let connections = desktop.connects();
    let protocols =
        connections.iter().map(|c| c.target.session.fields.protocol).collect::<Vec<_>>();
    assert_eq!(protocols, [Protocol::Sftp, Protocol::Ssh, Protocol::Rdp, Protocol::Local]);
    assert_eq!(connections[0].connection, files.connection);
    assert!(desktop.ended().is_empty());
    desktop.report(&connections[3], Progress::Opened);
    desktop.type_text("local");
    assert_eq!(desktop.typed(&connections[3]), "local");
    assert_eq!(desktop.typed(&shell), "");
    assert!(desktop.paints("build ⏐ 4"));
}

#[test]
fn a_tab_can_join_a_grid_leave_it_and_close_together() {
    let mut desktop = Desktop::new(Options::default());
    let first = desktop.open("build");
    desktop.print(&first, "still here");
    desktop.open("nas");
    right_click_tab(&mut desktop, "build");
    desktop.click("Add to the tab in front");
    assert_eq!(tabs(&desktop), ["nas"]);
    desktop.type_text("a");
    assert_eq!(desktop.typed(&first), "a");
    let menu = desktop
        .window
        .query_all_by_label("Session menu")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap();
    menu.click();
    desktop.window.run_ok();
    desktop.click("Move to its own tab");
    assert_eq!(tabs(&desktop), ["nas", "build"]);
    assert_eq!(desktop.terminals("build"), ["still here"]);
    right_click_tab(&mut desktop, "nas");
    desktop.click("Add to the tab in front");
    right_click_tab(&mut desktop, "build");
    desktop.click("Close all 2");
    assert!(tabs(&desktop).is_empty());
    assert_eq!(desktop.ended().len(), 2);
}

#[test]
fn dropping_over_either_side_inserts_the_tab_there() {
    for (x, side, title) in [(120.0, "before", "build"), (900.0, "after", "nas")] {
        let mut desktop = Desktop::new(Options::default());
        let shell = desktop.open("build");
        desktop.open("nas");
        let to = pos2(x, 220.0);
        drag_to(&mut desktop, "build", to);
        assert!(desktop.paints(&format!("Release to add {side}")));
        desktop.window.drop_at(to);
        desktop.window.run_ok();
        assert_eq!(tabs(&desktop), [title]);
        desktop.type_text("x");
        assert_eq!(desktop.typed(&shell), "x");
        assert_eq!(desktop.connects().len(), 2);
    }
}

#[test]
fn the_picker_and_the_keyboard_stay_in_the_detached_window() {
    let mut desktop = Desktop::new(Options { size: vec2(960.0, 640.0), ..Options::default() });
    let first = desktop.open("build");
    let split = desktop.place("Split").center();
    let menu = desktop.place("Session menu").center();
    let mut child = desktop.detach("build");
    child.step();
    child.step();
    child.click_at(split);
    child.step();
    child.step();
    assert!(child.paints("Open beside build"));
    child.press(egui::Modifiers::NONE, Key::Enter);
    child.step();
    child.step();
    let second = desktop.connects().pop().unwrap();
    assert_ne!(second.connection, first.connection);
    desktop.report(&second, Progress::Opened);
    child.step();
    child.send(egui::Event::Text("here".into()));
    assert_eq!(desktop.typed(&second), "here");
    child.press(CTRL, Key::Tab);
    child.step();
    child.send(egui::Event::Text("next".into()));
    assert_eq!(desktop.typed(&first), "next");
    child.press(CTRL.plus(egui::Modifiers::SHIFT), Key::Tab);
    child.step();
    child.click_at(menu);
    child.step();
    child.click("Move to its own tab");
    child.step();
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    assert_eq!(tabs(&desktop), ["build (2)"]);
    desktop.type_text("main");
    assert_eq!(desktop.typed(&second), "main");
    assert!(child.paints("Back to main window"));
    child.click_at(split);
    child.step();
    child.step();
    assert!(child.paints("Same session again"));
    child.close();
    desktop.window.run_ok();
    assert!(!desktop.paints("Same session again"));
    assert_eq!(tabs(&desktop), ["build", "build (2)"]);
}

#[test]
fn a_drop_outside_the_panes_still_detaches() {
    for (where_to, at) in [
        ("Sessions", pos2(460.0, 250.0)),
        ("Settings", pos2(420.0, 180.0)),
        ("sidebar", pos2(100.0, 200.0)),
        ("statistics", pos2(580.0, 625.0)),
        ("drawer", pos2(960.0, 200.0)),
        ("own tab", pos2(720.0, 230.0)),
    ] {
        let prepare = Box::new(|store: &mut runedesk::store::Store| {
            let mut settings = store.load().unwrap().settings;
            settings.show_sidebar = true;
            store.save_settings(&settings).unwrap();
        });
        let mut desktop = Desktop::new(Options { prepare, ..Options::default() });
        desktop.open("nas");
        desktop.open("build");
        match where_to {
            "Settings" | "Sessions" => desktop.click(where_to),
            "drawer" => desktop.click("Forwarding"),
            _ => {}
        }
        let moving = if where_to == "own tab" { "build" } else { "nas" };
        drag_to(&mut desktop, moving, at);
        assert!(desktop.paints("Release to open a window"), "{where_to}");
        desktop.window.drop_at(at);
        desktop.window.run_ok();
        assert_eq!(desktop.window.output().viewport_output.len(), 2, "{where_to}");
    }
}

#[test]
fn choosing_a_session_in_another_grid_or_window_opens_a_new_connection() {
    for separate in [false, true] {
        let mut desktop = Desktop::new(Options::default());
        let build = desktop.open("build");
        if separate {
            desktop.detach("build");
            desktop.window.input_mut().focused = true;
            desktop.window.run_ok();
        } else {
            desktop.split();
        }
        desktop.open("nas");
        let before = desktop.connects().len();
        add(&mut desktop, "build");
        let connections = desktop.connects();
        assert_eq!(connections.len(), before + 1);
        assert_ne!(connections[before].connection, build.connection);
        assert_eq!(connections[before].target.session.id, build.target.session.id);
        assert_eq!(desktop.ended(), []);
    }
}

#[test]
fn a_tall_window_stacks_the_panes_and_a_narrow_one_keeps_them() {
    let mut desktop = Desktop::new(Options { size: vec2(850.0, 960.0), ..Options::default() });
    let first = desktop.open("build");
    desktop.split();
    let second = desktop.connects().pop().unwrap();
    desktop.report(&second, Progress::Opened);
    let terminals = |desktop: &Desktop| {
        desktop.window.query_all_by_role(Role::Terminal).map(|node| node.rect()).collect::<Vec<_>>()
    };
    let stacked = terminals(&desktop);
    assert_eq!(stacked[0].left(), stacked[1].left());
    desktop.window.set_size(vec2(960.0, 800.0));
    desktop.window.run_ok();
    desktop.click("Files");
    let side_by_side = terminals(&desktop);
    assert_eq!(side_by_side[0].top(), side_by_side[1].top());
    assert!(side_by_side[0].left() != side_by_side[1].left());
    desktop.click("Close the drawer");
    desktop.window.set_size(vec2(480.0, 320.0));
    desktop.window.run_ok();
    assert_eq!(terminals(&desktop).len(), 2);
    assert!(!desktop.shows("Split"));
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("split");
    assert!(!desktop.shows("Split this session"));
    desktop.press(Key::Escape);
    assert_ne!(first.connection, second.connection);
}
