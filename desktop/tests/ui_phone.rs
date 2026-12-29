//! RuneDesk on the screen of a phone.

mod harness;

use egui::accesskit::Role;
use egui::epaint::MarginF32;
use egui::os::OperatingSystem;
use egui::{
    Event, Key, Modifiers, Pos2, SafeAreaInsets, TouchDeviceId, TouchId, TouchPhase, Vec2,
    ViewportCommand, ViewportId, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use harness::{CTRL, Desktop, Options, Scene, described, draw};
use runedesk::platform::files::Pick;
use runedesk::rdp::Signal;
use runedesk::runtime::{Connect, Input, Progress};
use runedesk::screen::{Region, ScreenSize};

const SIZE: Vec2 = vec2(393.0, 780.0);
/// Many phones have no more room than this.
const SMALL: Vec2 = vec2(360.0, 740.0);
/// What the phone covers at the top with the time, and at the bottom.
const TOP: f32 = 40.0;
const BOTTOM: f32 = 24.0;
/// With its keyboard.
const KEYBOARD: f32 = 300.0;

fn covered(bottom: f32) -> SafeAreaInsets {
    SafeAreaInsets(MarginF32 { left: 0.0, right: 0.0, top: TOP, bottom })
}

#[test]
fn even_a_tablet_keeps_every_tab_in_its_window() {
    for os in [OperatingSystem::Android, OperatingSystem::IOS] {
        let mut desktop = Desktop::new(Options { os, ..Options::default() });
        desktop.open("build");
        desktop.window.get_by_role(Role::Tab).click_secondary();
        desktop.window.run_ok();
        assert!(desktop.shows("Duplicate"));
        assert!(!desktop.shows("Detach"));
        desktop.press(Key::Escape);
        desktop.press_with(CTRL, Key::K);
        desktop.type_text("detach");
        assert!(!desktop.shows("Detach this tab"));
    }
}

/// A phone, held upright.
fn phone() -> Options {
    Options {
        os: OperatingSystem::Android,
        size: SIZE,
        scale: 2.0,
        covered: covered(BOTTOM),
        ..Options::default()
    }
}

fn small() -> Options {
    Options { size: SMALL, ..phone() }
}

fn small_and_empty() -> Options {
    Options { fixture: None, ..small() }
}

/// Imports an SSH config that has everything a preview can show.
fn preview(desktop: &mut Desktop) {
    let config = desktop.home().join("chosen").join("config");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    let text = "Host a-host-with-quite-a-long-name\n HostName its-name.production.example.com\n \
                User deploy\n ProxyJump gate\nHost gate\n HostName gate.example\n \
                ProxyCommand /usr/bin/something --with a --rather long line\n";
    std::fs::write(&config, text).unwrap();
    desktop.click("New folder or import");
    desktop.click("Import SSH config…");
    assert_eq!(desktop.choose_own(Some(&config)), Pick::SshConfig);
    desktop.wait_for("Import 2 hosts");
    desktop.click("1 line not imported");
}

/// What a finger does in the next pass, as the window system reports it: as a touch, and
/// as a mouse.
fn finger(desktop: &mut Desktop, phase: TouchPhase, pos: Pos2) {
    let events = &mut desktop.window.input_mut().events;
    events.push(Event::Touch {
        device_id: TouchDeviceId(0),
        id: TouchId(0),
        phase,
        pos,
        force: None,
    });
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    match phase {
        TouchPhase::Start => events.extend([Event::PointerMoved(pos), button(true)]),
        TouchPhase::Move => events.push(Event::PointerMoved(pos)),
        TouchPhase::End | TouchPhase::Cancel => events.extend([button(false), Event::PointerGone]),
    }
}

fn tap(desktop: &mut Desktop, pos: Pos2) {
    finger(desktop, TouchPhase::Start, pos);
    desktop.window.step();
    finger(desktop, TouchPhase::End, pos);
    desktop.window.run_ok();
}

fn swipe(desktop: &mut Desktop, from: Pos2, to: Pos2) {
    finger(desktop, TouchPhase::Start, from);
    for step in 1..=10_u8 {
        desktop.window.step();
        finger(desktop, TouchPhase::Move, from.lerp(to, f32::from(step) / 10.0));
    }
    desktop.window.step();
    finger(desktop, TouchPhase::End, to);
    desktop.window.run_ok();
}

/// Puts a finger down and keeps it there for as long as a menu takes to open.
fn hold(desktop: &mut Desktop, pos: Pos2) {
    finger(desktop, TouchPhase::Start, pos);
    (0..8).for_each(|_| desktop.window.step());
}

fn terminal(desktop: &mut Desktop) -> Connect {
    let connect = desktop.open("build");
    desktop.print(&connect, "ana@build:~$ uptime\r\n 12:04 up 41 days, load 0.12\r\nana@build:~$ ");
    connect
}

/// Covers what the keyboard of a phone does.
fn show_keyboard(desktop: &mut Desktop) {
    desktop.window.input_mut().safe_area_insets = Some(covered(KEYBOARD));
    desktop.window.run_ok();
}

/// Whether the phone shows its keyboard, if nobody hides it.
fn has_keyboard(desktop: &Desktop) -> bool {
    desktop.window.output().platform_output.ime.is_some()
}

/// Presses the Back button. Returns whether RuneDesk leaves the screen.
fn goes_away(desktop: &mut Desktop) -> bool {
    desktop.window.input_mut().events.push(Event::Key {
        key: Key::BrowserBack,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    desktop.window.step();
    let output = &desktop.window.output().viewport_output[&ViewportId::ROOT];
    let is_leaving = output.commands.contains(&ViewportCommand::Minimized(true));
    desktop.window.run_ok();
    is_leaving
}

fn remote_desktop(desktop: &mut Desktop) -> Connect {
    let connect = desktop.open("lab");
    let size = connect.screen.lock().wanted().expect("the pane was measured").size;
    let ScreenSize { width, height } = size;
    let region = Region { left: 0, top: 0, right: width - 1, bottom: height - 1 };
    let pixels = vec![0x40; usize::from(width) * usize::from(height)];
    connect.screen.lock().draw(size, region, &pixels).unwrap();
    if connect.screen.lock().announce() {
        desktop.report(&connect, Progress::Drawn);
    }
    desktop.inputs(&connect);
    connect
}

/// What the server hears of the mouse and the keyboard, since the last time.
fn heard(desktop: &Desktop, connect: &Connect) -> Vec<String> {
    let done = desktop.inputs(connect).into_iter().filter_map(|input| match input {
        Input::Desktop(Signal::Do(done)) => Some(done),
        _ => None,
    });
    done.flatten().map(described).collect()
}

#[test]
fn a_tap_opens_a_session_and_a_long_touch_opens_its_menu() {
    let mut desktop = Desktop::new(phone());
    let row = desktop.row("build").rect().center();
    hold(&mut desktop, row);
    finger(&mut desktop, TouchPhase::End, row);
    desktop.window.run_ok();
    assert!(desktop.shows("Copy address") && desktop.connects().is_empty());
    assert!(!goes_away(&mut desktop), "Back closes the menu");
    assert!(!desktop.shows("Copy address"));
    tap(&mut desktop, row);
    assert_eq!(desktop.connects().len(), 1);
}

#[test]
fn a_finger_scrolls_the_list_and_drags_no_session() {
    let mut desktop = Desktop::new(Options { size: vec2(SIZE.x, 264.0), ..phone() });
    let before = desktop.listed();
    let first = desktop.row("lab").rect().center();
    swipe(&mut desktop, first, first - vec2(0.0, 120.0));
    assert!(desktop.window.query_by_label_contains("lab, RDP").is_none(), "it is out of sight");
    swipe(&mut desktop, first, first + vec2(0.0, 120.0));
    assert_eq!(desktop.listed(), before);
}

#[test]
fn nothing_lies_below_what_a_phone_covers() {
    let check = |desktop: &Desktop, bottom: f32| {
        let buttons = desktop.window.query_all_by_role(Role::Button);
        let places: Vec<_> = buttons.map(|button| button.rect()).collect();
        assert!(places.len() > 3);
        for place in places {
            assert!(place.top() >= TOP && place.bottom() <= SIZE.y - bottom, "{place}");
        }
    };
    let mut desktop = Desktop::new(phone());
    check(&desktop, BOTTOM);
    terminal(&mut desktop);
    check(&desktop, BOTTOM);
    show_keyboard(&mut desktop);
    check(&desktop, KEYBOARD);
}

#[test]
fn the_keyboard_only_covers_what_someone_types_in() {
    let empty = Desktop::new(Options { fixture: None, ..phone() });
    assert!(!has_keyboard(&empty), "there is nothing to search for");
    let mut desktop = Desktop::new(phone());
    assert!(!has_keyboard(&desktop), "the list is there to look at");
    terminal(&mut desktop);
    assert!(has_keyboard(&desktop));
    desktop.click("Hide the keyboard");
    assert!(!has_keyboard(&desktop));
    desktop.click("Esc");
    assert!(!has_keyboard(&desktop), "the row works without it");
    tap(&mut desktop, pos2(200.0, 400.0));
    assert!(has_keyboard(&desktop));
}

#[test]
fn what_someone_types_in_stays_above_the_keyboard() {
    let mut desktop = Desktop::new(phone());
    desktop.click("New");
    let place = |desktop: &Desktop| {
        let field = desktop.window.get_by_role_and_label(Role::PasswordInput, "Password");
        field.rect()
    };
    let before = place(&desktop);
    assert!(before.bottom() > SIZE.y - KEYBOARD, "the keyboard would cover it");
    tap(&mut desktop, before.center());
    // The phone shows and hides it after every frame.
    let mut shown = Vec::new();
    for _ in 0..30 {
        let is_shown = has_keyboard(&desktop);
        shown.push(is_shown);
        let bottom = if is_shown { KEYBOARD } else { BOTTOM };
        desktop.window.input_mut().safe_area_insets = Some(covered(bottom));
        desktop.window.step();
    }
    assert!(shown.iter().all(|is_shown| *is_shown), "{shown:?}");
    assert!(place(&desktop).bottom() < SIZE.y - KEYBOARD, "{}", place(&desktop));
}

#[test]
fn the_row_has_the_keys_that_the_keyboard_lacks() {
    for os in [OperatingSystem::Android, OperatingSystem::IOS] {
        let mut desktop = Desktop::new(Options { os, ..phone() });
        let connect = terminal(&mut desktop);
        desktop.inputs(&connect);
        for key in ["Esc", "Tab", "Ctrl"] {
            desktop.click(key);
        }
        desktop.type_text("c");
        desktop.type_text("c");
        desktop.click("Alt");
        desktop.type_text("b");
        desktop.click("Ctrl");
        desktop.click("←");
        assert_eq!(desktop.typed(&connect), "\x1b\t\x03c\x1bb\x1b[1;5D", "{os:?}");
    }
}

#[test]
fn a_finger_scrolls_a_terminal_and_a_long_touch_copies_from_it() {
    let mut desktop = Desktop::new(phone());
    let connect = desktop.open("build");
    let lines: Vec<_> = (0..200).map(|line| format!("line-{line} ends")).collect();
    desktop.print(&connect, &lines.join("\r\n"));
    assert!(desktop.paints("line-199") && !desktop.paints("line-100 "));
    let cell = desktop.cell(&connect);
    let middle = pos2(30.0, 400.0);
    swipe(&mut desktop, middle, middle + vec2(0.0, 90.0 * cell.y));
    assert!(desktop.paints("line-100 ") && !desktop.paints("line-199"));

    hold(&mut desktop, middle);
    finger(&mut desktop, TouchPhase::Move, middle + vec2(8.0 * cell.x, 0.0));
    desktop.window.step();
    finger(&mut desktop, TouchPhase::End, middle + vec2(8.0 * cell.x, 0.0));
    let copied = desktop.copied().expect("the selection is on the clipboard");
    assert!(copied.starts_with("line-") && copied.ends_with(" ends"), "{copied}");
    assert_eq!(desktop.typed(&connect), "", "the server hears nothing of it");
}

#[test]
fn a_program_that_uses_the_mouse_hears_of_fingers() {
    let mut desktop = Desktop::new(phone());
    let connect = desktop.open("build");
    desktop.print(&connect, "\x1b[?1000h\x1b[?1006h");
    let cell = desktop.cell(&connect);
    // Below the tabs, the buttons and the edge.
    let first = pos2(12.0, TOP + 40.0 + 34.0 + 8.0) + cell / 2.0;
    tap(&mut desktop, first + cell);
    assert_eq!(desktop.typed(&connect), "\x1b[<0;2;2M\x1b[<0;2;2m");
    swipe(&mut desktop, first + 9.0 * cell, first + vec2(9.0, 3.0) * cell);
    let typed = desktop.typed(&connect);
    assert!(typed.starts_with("\x1b[<65;") && !typed.contains("<0;"), "{typed:?}");
}

#[test]
fn back_leads_out_of_what_is_in_front() {
    let mut desktop = Desktop::new(phone());
    terminal(&mut desktop);
    desktop.click("Files");
    assert!(desktop.shows("Close the drawer") && !desktop.shows("Session menu"));
    assert!(!goes_away(&mut desktop));
    assert!(desktop.shows("Session menu") && !desktop.shows("Close the drawer"));
    assert!(!goes_away(&mut desktop));
    assert!(desktop.shows("More actions"), "the list is in front");
    assert!(goes_away(&mut desktop));

    desktop.click("New");
    desktop.fill("Name", "attic");
    assert!(!goes_away(&mut desktop));
    assert!(desktop.shows("Discard your changes?"));
    assert!(!goes_away(&mut desktop));
    assert!(!desktop.shows("Discard your changes?"));
    assert_eq!(desktop.value("Name").as_deref(), Some("attic"));
}

#[test]
fn back_leaves_a_locked_app_locked() {
    let mut desktop = Desktop::new(Options { verify: harness::canceled, ..phone() }.locked());
    desktop.wait_for(harness::LOCKED);
    assert!(goes_away(&mut desktop));
    assert!(desktop.shows(harness::LOCKED));
}

#[test]
fn nothing_is_offered_that_a_phone_cannot_do() {
    let mut desktop = Desktop::new(phone());
    desktop.click("New tab");
    assert!(desktop.shows("New folder") && !desktop.shows("Local terminal"));
    desktop.press(Key::Escape);
    desktop.click("New");
    assert!(desktop.shows("SFTP") && !desktop.shows("Local"));
    desktop.click("RDP");
    desktop.click("More options");
    assert!(desktop.shows("Domain") && !desktop.shows("Folder to share"));
}

#[test]
fn fingers_and_the_keyboard_work_on_a_remote_desktop() {
    let mut desktop = Desktop::new(phone());
    let connect = remote_desktop(&mut desktop);
    assert!(!has_keyboard(&desktop), "it would cover half of the picture");
    let place = pos2(200.0, 300.0);
    tap(&mut desktop, place);
    let [at, down, up] = &heard(&desktop, &connect)[..] else { panic!("that is one click") };
    assert!(at.starts_with("at 399,") && down == "Left down" && up == "Left up", "{at}");
    hold(&mut desktop, place);
    finger(&mut desktop, TouchPhase::End, place);
    desktop.window.run_ok();
    assert_eq!(heard(&desktop, &connect)[1..], ["Right down", "Right up"]);
    swipe(&mut desktop, place, place + vec2(100.0, 0.0));
    let dragged = heard(&desktop, &connect);
    assert_eq!((&*dragged[0], &*dragged[1]), (&**at, "Left down"));
    assert_eq!(dragged.last().unwrap(), "Left up");
    assert!(dragged.iter().any(|it| it.starts_with("at 600,")), "{dragged:?}");

    desktop.click("Keyboard");
    assert!(has_keyboard(&desktop));
    desktop.type_text("ñ");
    assert_eq!(heard(&desktop, &connect), ["ñ down", "ñ up"]);
    desktop.click("Ctrl");
    desktop.type_text("c");
    assert_eq!(heard(&desktop, &connect), ["1D down", "2E down", "2E up", "1D up"]);
}

#[test]
fn a_desktop_keeps_its_size_below_the_keyboard() {
    let mut desktop = Desktop::new(phone());
    let connect = remote_desktop(&mut desktop);
    let before = connect.screen.lock().wanted();
    desktop.click("Keyboard");
    show_keyboard(&mut desktop);
    assert_eq!(connect.screen.lock().wanted(), before);
}

#[test]
fn an_ssh_config_comes_from_the_files_of_the_phone() {
    let mut desktop = Desktop::new(small_and_empty());
    desktop.click("Import SSH config");
    assert_eq!(desktop.choose_own(None), Pick::SshConfig);
    assert!(!desktop.shows("Choose another file…"), "nobody chose one");
    preview(&mut desktop);
    assert!(desktop.shows("config"), "without the folder, which nobody knows");
    desktop.click("Import 2 hosts");
    desktop.wait_until_saved("both", |library| library.sessions.len() == 2);
}

#[test]
fn both_tools_fit_beside_the_server_on_a_small_phone() {
    use runedesk::metrics::Report;
    use runedesk::metrics::limits::{Account, Claude, Limit, Limits, Reading};

    let mut desktop = Desktop::new(Options {
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.show_usage = true;
            store.save_settings(&settings).unwrap();
        }),
        ..small()
    });
    let connect = terminal(&mut desktop);
    let now = harness::NOW / 1000;
    let codex = Limits {
        measured: now,
        five_hours: Some(Limit { percent: 97.0, reset: now + 500 }),
        week: Some(Limit { percent: 12.0, reset: now + 1500 }),
    };
    let claude = Claude::Installed(Limits {
        measured: now - 1800,
        week: Some(Limit { percent: 100.0, reset: now + 1500 }),
        ..codex
    });
    let email = format!("{}@example.com", "w".repeat(242));
    let workspace = "W".repeat(100);
    let signed_in = format!("Signed in as {email} · {workspace}");
    let reading = Reading {
        claude,
        codex,
        codex_account: Some(Account { email, workspace: Some(workspace) }.into()),
        ..Reading::default()
    };
    desktop.report(&connect, Progress::Metrics(Report::Limits(reading)));
    assert!(desktop.paints("Claude") && desktop.paints("Codex"));
    assert!(desktop.paints("100% old") && desktop.paints("97%"));
    assert!(!desktop.paints("12%"));

    let bar = desktop.place("Show charts").center().y;
    let nodes = desktop.window.query_all_by(|node| node.raw_bounds().is_some());
    let mut count = 0;
    for node in nodes.filter(|node| node.rect().y_range().contains(bar)) {
        let area = node.rect();
        assert!(area.left() >= 0.0 && area.right() <= SMALL.x, "{area}");
        count += 1;
    }
    assert!(count >= 6, "five gauges and the button");

    let codex = desktop.place("Codex 97%").center();
    let fits = |desktop: &Desktop| {
        assert!(desktop.paints(&signed_in));
        let area = desktop.window.get_by_label_contains("Signed in as").rect();
        assert!(area.left() >= 0.0 && area.right() <= SMALL.x, "{area}");
        assert!(area.top() >= TOP && area.bottom() <= SMALL.y - BOTTOM, "{area}");
        assert!(area.height() > 100.0, "the long account wraps: {area}");
    };
    desktop.window.hover_at(codex);
    desktop.rest();
    fits(&desktop);
    tap(&mut desktop, codex);
    fits(&desktop);
    assert!(desktop.paints("Codex usage") && desktop.paints("Just now"));
    assert!(desktop.paints("97.0% used") && desktop.paints("12.0% used"));
    assert!(!desktop.paints("Remove setup"));
    desktop.click("Close");
    let claude = desktop.place("Claude 100% old").center();
    tap(&mut desktop, claude);
    assert!(desktop.paints("Claude usage") && desktop.paints("Old · 30 minutes ago"));
    assert!(desktop.paints("97.0% used") && desktop.paints("100.0% used"));
    desktop.click("Remove setup…");
    assert!(desktop.paints("Remove Claude Code usage?"));
    desktop.click("Cancel");
    let offer = Reading { claude: Claude::Available, ..Reading::default() };
    desktop.report(&connect, Progress::Metrics(Report::Limits(offer)));
    let setup = desktop.place("Claude Set up").center();
    tap(&mut desktop, setup);
    assert!(desktop.paints("Set up Claude Code usage?") && desktop.paints("Pro and Max"));
}

/// What takes the most room, each on a screen of its own.
fn wide_scenes() -> Vec<Scene> {
    fn logins() -> Options {
        Options { fixture: Some("shared-credentials.json"), ..small() }
    }
    vec![
        ("small-sessions", small, |_| {}),
        ("small-empty", small_and_empty, |_| {}),
        ("small-import", small, preview),
        ("small-import-failed", small, |desktop| {
            desktop.click("New folder or import");
            desktop.click("Import SSH config…");
            let missing = desktop.home().join("a-rather-long-name-of-a-folder").join("config");
            desktop.choose_own(Some(&missing));
            desktop.wait_until("it says why", |window| {
                window.query_by_label_contains("This file cannot be read").is_some()
            });
        }),
        ("small-profile", small_and_empty, |desktop| {
            desktop.click("New folder or import");
            desktop.click("Import RuneDesk data…");
            desktop.click("Choose file…");
            desktop.choose_own(Some(&harness::fixture_path("mixed-protocols.json")));
            desktop.wait_for("Ready to import");
        }),
        ("small-settings", logins, |desktop| {
            desktop.open_settings();
            desktop.click("Open deploy key");
        }),
        ("small-form", small, |desktop| {
            desktop.click("New");
            desktop.click("Key file");
            desktop.fill("Start in folder", "~/my work");
            desktop.click("More options");
        }),
    ]
}

#[test]
fn everything_fits_on_a_small_phone() {
    for (name, options, act) in wide_scenes() {
        let mut desktop = Desktop::new(options());
        act(&mut desktop);
        desktop.window.run_ok();
        let nodes = desktop.window.query_all_by(|node| node.raw_bounds().is_some());
        for node in nodes.filter(|node| node.rect().is_positive()) {
            let place = node.rect();
            let what = node.accesskit_node();
            let what = what.label().or_else(|| what.value()).unwrap_or_default();
            assert!(place.left() >= 0.0 && place.right() <= SMALL.x, "{name}: {what} at {place}");
        }
    }
}

#[test]
#[ignore = "draws pictures for people to look at"]
fn pictures() {
    draw(wide_scenes());
    draw(vec![
        ("phone-sessions", phone, |_| {}),
        ("phone-terminal", phone, |desktop| {
            terminal(desktop);
        }),
        ("phone-files", phone, |desktop| {
            terminal(desktop);
            desktop.click("Files");
        }),
        ("phone-menu", phone, |desktop| desktop.right_click("build")),
        ("phone-new-tab", phone, |desktop| desktop.click("New tab")),
        ("phone-settings", phone, |desktop| desktop.open_settings()),
        ("phone-form", phone, |desktop| {
            desktop.press_with(CTRL, Key::N);
            desktop.click("RDP");
            desktop.click("More options");
        }),
        ("phone-desktop", phone, |desktop| {
            remote_desktop(desktop);
        }),
        ("phone-welcome", || Options { fixture: None, ..phone() }, |_| {}),
    ]);
}
