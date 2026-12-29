//! Remote desktops in the window: who has the keyboard, where the mouse is over
//! there, and what people see while there is no picture.

mod desktops;
mod harness;

use std::sync::{Arc, mpsc};
use std::time::Duration;

use desktops::{Desktops, PASSWORD, QUARTERS, Rectangle, USER};
use egui::{
    Color32, ColorImage, Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, Vec2,
    pos2, vec2,
};
use harness::{CTRL, Desktop, LOCKED, NOW, Options, at_server, described};
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use runedesk::model::{SessionFields, TrustedKey};
use runedesk::platform::files::Pick;
use runedesk::platform::keyboard::EarlyKey;
use runedesk::platform::viewer;
use runedesk::rdp::Signal;
use runedesk::runtime::{Connect, Input, Progress};
use runedesk::screen::{Clip, Layout, Region, ScreenSize};
use runedesk::store::{Library, SecretLink, Store};
use runedesk::trust::{CERTIFICATE, question};
use runedesk::ui;
use runedesk::vault::Secret;
use runedesk::workspace::Question;
use winit::keyboard::KeyCode;

/// Shows a desktop of this size, with a color in each quarter.
fn show(desktop: &mut Desktop, connect: &Connect, width: u16, height: u16) {
    let size = ScreenSize { width, height };
    let color = |x, y| QUARTERS[usize::from(x >= width / 2) + 2 * usize::from(y >= height / 2)];
    let pixels = (0..height).flat_map(|y| (0..width).map(move |x| color(x, y)));
    let region = Region { left: 0, top: 0, right: width - 1, bottom: height - 1 };
    connect.screen.lock().draw(size, region, &pixels.collect::<Vec<_>>()).unwrap();
    // Like the connection, which does not wake a window that knows already.
    if connect.screen.lock().announce() {
        desktop.report(connect, Progress::Drawn);
    }
}

/// Opens the remote desktop of the fixture, as large as its pane.
fn open(desktop: &mut Desktop) -> Connect {
    let connect = desktop.open("lab");
    let ScreenSize { width, height } = wanted(&connect).size;
    show(desktop, &connect, width, height);
    connect
}

/// Adds a session after the first pane.
fn beside(desktop: &mut Desktop, name: &str) -> Connect {
    desktop.click("Split");
    desktop.type_text(name);
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    assert_eq!(connect.target.session.fields.name, name);
    desktop.report(&connect, Progress::Opened);
    connect
}

fn wanted(connect: &Connect) -> Layout {
    connect.screen.lock().wanted().expect("the pane was measured")
}

/// What the server hears, since the last time.
fn heard(desktop: &Desktop, connect: &Connect) -> Vec<String> {
    let mut heard = Vec::new();
    for input in desktop.inputs(connect) {
        match input {
            Input::Resized => heard.push("resized".to_owned()),
            Input::Desktop(Signal::Locks(locks)) => {
                assert!(locks.num && !locks.caps, "what the harness says");
                heard.push("locks".to_owned());
            }
            Input::Desktop(Signal::Copied(clip)) => {
                heard.push(match clip {
                    Some(Clip::Text(text)) => format!("copied {}", text.expose()),
                    Some(Clip::Picture(picture)) => format!("copied {:?}", picture.resolution()),
                    None => "copied nothing".to_owned(),
                });
            }
            Input::Desktop(Signal::Release) => heard.push("release".to_owned()),
            Input::Desktop(Signal::Do(operations)) => {
                heard.extend(operations.into_iter().map(described));
            }
            other => panic!("nothing for a desktop: {other:?}"),
        }
    }
    heard
}

/// Presses these keys one after the other and lets go of them again. Returns
/// whether a desktop got them.
fn tap(desktop: &mut Desktop, keys: &[KeyCode]) -> bool {
    let down = keys.iter().map(|key| (*key, true));
    let up = keys.iter().rev().map(|key| (*key, false));
    let mut taken = true;
    for (key, pressed) in down.chain(up) {
        taken &= desktop.raw_keys.key(key, pressed, false);
        desktop.window.run_ok();
    }
    taken
}

/// Where the picture is in the window.
fn picture(desktop: &Desktop) -> Option<Rect> {
    let shapes = desktop.window.output().shapes.iter();
    let mut pictures = shapes.filter_map(|clipped| match &clipped.shape {
        egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
            Some(mesh.calc_bounds())
        }
        _ => None,
    });
    // Icons are pictures too.
    pictures.find(|rect| rect.height() > 100.0)
}

fn button(at: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE }
}

#[test]
fn whoever_opens_a_desktop_can_type_on_it_at_once() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    assert_eq!(heard(&desktop, &connect), ["resized", "locks"]);
    assert!(tap(&mut desktop, &[KeyCode::ShiftLeft, KeyCode::KeyA]));
    // These work everywhere else.
    assert!(tap(&mut desktop, &[KeyCode::ControlLeft, KeyCode::KeyW]));
    assert!(tap(&mut desktop, &[KeyCode::F11]));
    assert_eq!(
        heard(&desktop, &connect),
        [
            "2A down", "1E down", "1E up", "2A up", "1D down", "11 down", "11 up", "1D up",
            "57 down", "57 up"
        ]
    );
    assert!(desktop.shows("Remote desktop, lab"));
}

#[test]
fn nothing_stays_pressed_when_the_keyboard_goes_elsewhere() {
    type Step = fn(&mut Desktop);
    let ways: [(&str, Step, Step); 4] = [
        ("a menu", |it| it.click("Session menu"), |it| it.press(Key::Escape)),
        ("another tab", |it| it.click("Sessions"), |it| it.press_with(CTRL, Key::Tab)),
        (
            "another window",
            |it| {
                it.window.input_mut().focused = false;
                it.window.run_ok();
            },
            |it| {
                it.window.input_mut().focused = true;
                it.window.run_ok();
            },
        ),
        (
            "the lock",
            |it| it.click("Lock"),
            |it| {
                it.click("Unlock");
                it.wait_gone(LOCKED);
            },
        ),
    ];
    for (what, leave, come_back) in ways {
        let mut desktop = Desktop::new(Options::default().locked());
        desktop.wait_gone(LOCKED);
        let connect = open(&mut desktop);
        desktop.raw_keys.key(KeyCode::ControlLeft, true, false);
        desktop.window.run_ok();
        assert_eq!(heard(&desktop, &connect), ["resized", "locks", "1D down"], "{what}");
        leave(&mut desktop);
        assert_eq!(heard(&desktop, &connect), ["release"], "{what}");
        // The release of a key that went down over there is for nobody.
        desktop.raw_keys.key(KeyCode::ControlLeft, false, false);
        assert!(!tap(&mut desktop, &[KeyCode::KeyA]), "{what}");
        assert_eq!(heard(&desktop, &connect), [""; 0], "{what}");
        assert_eq!(desktop.ended(), [], "{what}: the session goes on");
        come_back(&mut desktop);
        assert_eq!(heard(&desktop, &connect), ["locks"], "{what}");
        assert!(tap(&mut desktop, &[KeyCode::KeyA]), "{what}");
        assert_eq!(heard(&desktop, &connect), ["1E down", "1E up"], "{what}");
    }
}

/// Goes to another program, copies this and comes back. Returns whether the window
/// had a look at it.
fn copy_elsewhere(desktop: &mut Desktop, text: &str) -> bool {
    come_back_with(desktop, &Event::Paste(text.to_owned()))
}

fn come_back_with(desktop: &mut Desktop, clip: &Event) -> bool {
    desktop.window.input_mut().focused = false;
    desktop.window.run_ok();
    desktop.window.input_mut().focused = true;
    desktop.reads(clip)
}

/// Somebody copies this on the remote desktop. Returns what is on the clipboard
/// here then, if that is new.
fn copy_there(desktop: &mut Desktop, connect: &Connect, text: &str) -> Option<String> {
    arrives(desktop, connect, text_clip(text));
    desktop.copied()
}

fn text_clip(text: &str) -> Clip {
    Clip::Text(Secret::new(text.to_owned()))
}

/// Like the connection, which does not wake a window that knows already.
fn arrives(desktop: &Desktop, connect: &Connect, clip: Clip) {
    if connect.screen.lock().copy(clip) {
        let copied = ui::Event::Connection(connect.connection, Progress::Copied);
        desktop.mailbox.send(copied);
    }
}

#[test]
fn text_can_be_pasted_on_both_sides() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    assert!(copy_elsewhere(&mut desktop, "one\ntwo"));
    assert_eq!(heard(&desktop, &connect), ["release", "locks", "copied one\ntwo"]);
    // The server knows that one.
    assert!(copy_elsewhere(&mut desktop, "one\ntwo"));
    assert_eq!(heard(&desktop, &connect), ["release", "locks"]);

    let here = if cfg!(windows) { "three\r\nfour" } else { "three\nfour" };
    assert_eq!(copy_there(&mut desktop, &connect, "three\r\nfour").as_deref(), Some(here));
    assert!(copy_elsewhere(&mut desktop, "three\nfour"));
    assert_eq!(heard(&desktop, &connect), ["release", "locks"], "it comes from there");
    assert!(copy_elsewhere(&mut desktop, "one\ntwo"));
    assert_eq!(heard(&desktop, &connect), ["release", "locks", "copied one\ntwo"]);

    // The next connection knows nothing of all that.
    connect.screen.lock().clear();
    desktop.report(&connect, Progress::Ended(None));
    desktop.click("Connect again");
    let second = desktop.connects().pop().unwrap();
    desktop.report(&second, Progress::Opened);
    show(&mut desktop, &second, 800, 600);
    heard(&desktop, &second);
    assert!(copy_elsewhere(&mut desktop, "one\ntwo"));
    assert_eq!(heard(&desktop, &second), ["release", "locks", "copied one\ntwo"]);
}

#[test]
fn pictures_can_be_pasted_on_both_sides() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    let picture = |size| Arc::new(ColorImage::filled(size, Color32::RED));
    assert!(come_back_with(&mut desktop, &Event::PasteImage(picture([3, 2]))));
    assert_eq!(heard(&desktop, &connect), ["release", "locks", "copied [3, 2]"]);
    assert!(come_back_with(&mut desktop, &Event::PasteImage(picture([3, 2]))));
    assert_eq!(heard(&desktop, &connect), ["release", "locks"], "the server knows that one");

    arrives(&desktop, &connect, Clip::Picture(picture([5, 4])));
    assert_eq!(desktop.copied_picture(), Some(ColorImage::clone(&picture([5, 4]))));
    assert!(come_back_with(&mut desktop, &Event::PasteImage(picture([5, 4]))));
    assert_eq!(heard(&desktop, &connect), ["release", "locks"], "it comes from there");
    assert!(copy_elsewhere(&mut desktop, "one"));
    assert_eq!(heard(&desktop, &connect), ["release", "locks", "copied one"]);
}

#[test]
fn a_desktop_that_nobody_uses_leaves_the_clipboard_alone() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    desktop.click("Sessions");
    // It takes a moment to arrive.
    assert_eq!(copy_there(&mut desktop, &connect, "one").as_deref(), Some("one"));
    desktop.skip(Duration::from_secs(3));
    assert_eq!(copy_there(&mut desktop, &connect, "two"), None);
    assert!(!copy_elsewhere(&mut desktop, "three"));
    heard(&desktop, &connect);
    desktop.press_with(CTRL, Key::Tab);
    // The clipboard of the tests is empty.
    assert_eq!(heard(&desktop, &connect), ["locks", "copied nothing"]);
    assert_eq!(copy_there(&mut desktop, &connect, "four").as_deref(), Some("four"));
}

#[test]
fn text_that_is_gone_here_is_gone_there_too() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    assert!(copy_elsewhere(&mut desktop, "a password"));
    heard(&desktop, &connect);
    // A password manager has emptied the clipboard, so nothing comes of the look.
    desktop.look_elsewhere();
    assert_eq!(heard(&desktop, &connect), ["release", "locks", "copied nothing"]);
    desktop.look_elsewhere();
    assert_eq!(heard(&desktop, &connect), ["release", "locks"]);
}

#[test]
fn escape_during_a_drag_is_for_the_tab_and_never_for_the_desktop() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    let from = desktop.place("lab, Open").center();
    let to = from + vec2(0.0, 160.0);
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at(to);
    desktop.window.run_ok();
    assert!(!tap(&mut desktop, &[KeyCode::Escape]));
    desktop.strike(Modifiers::NONE, Key::Escape);
    desktop.window.drop_at(to);
    desktop.window.run_ok();
    assert!(desktop.shows("Remote desktop, lab"));
    assert!(tap(&mut desktop, &[KeyCode::KeyA]));
    assert!(!heard(&desktop, &connect).contains(&"01 down".to_owned()));
}

#[test]
fn a_desktop_in_another_window_has_its_own_scale_keys_and_clipboard() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    let mut child = desktop.detach("lab");
    child.input.viewports.get_mut(&child.id).unwrap().native_pixels_per_point = Some(1.5);
    child.step();
    assert_eq!(wanted(&connect).scale, 150);
    assert!(
        child.output.viewport_output[&child.id]
            .commands
            .contains(&egui::ViewportCommand::RequestPaste)
    );
    child.step();
    child.send(Event::Paste("there".to_owned()));
    assert!(heard(&desktop, &connect).contains(&"copied there".to_owned()));
    arrives(&desktop, &connect, text_clip("from there"));
    assert!(desktop.copied().is_none());
    child.step();
    assert!(
        child
            .output
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText("from there".to_owned()))
    );
    assert!(desktop.raw_keys.key(KeyCode::KeyA, true, false));
    desktop.runs_hidden(Duration::ZERO);
    assert!(heard(&desktop, &connect).is_empty());
    child.step();
    assert_eq!(heard(&desktop, &connect), ["1E down"]);
    child.close();
    assert_eq!(heard(&desktop, &connect), ["release"]);
    assert!(!desktop.raw_keys.key(KeyCode::KeyB, true, false));
    assert!(desktop.ended().is_empty());
}

#[test]
fn a_hidden_window_has_left_the_desktop() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    // The window is gone before it could pass this on.
    assert!(desktop.raw_keys.key(KeyCode::KeyA, true, false));
    assert_eq!(desktop.runs_hidden(Duration::ZERO), None);
    assert_eq!(heard(&desktop, &connect), ["release"]);
    assert!(!desktop.raw_keys.key(KeyCode::KeyA, true, false));
    // It takes a moment to arrive.
    arrives(&desktop, &connect, text_clip("one"));
    assert_eq!(desktop.runs_hidden(Duration::from_secs(1)).as_deref(), Some("one"));
    arrives(&desktop, &connect, text_clip("two"));
    assert_eq!(desktop.runs_hidden(Duration::from_secs(3)), None);
    assert_eq!(heard(&desktop, &connect), [""; 0]);

    // Somebody has copied something else before the window came back.
    assert!(desktop.reads_clipboard("three"));
    assert_eq!(heard(&desktop, &connect), ["locks", "copied three"]);
}

#[test]
fn a_server_that_copies_all_the_time_gets_one_text_per_frame() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    for text in ["one", "two", "three"] {
        arrives(&desktop, &connect, text_clip(text));
    }
    desktop.window.step();
    let commands = &desktop.window.output().platform_output.commands;
    let copied = |command: &egui::OutputCommand| match command {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    };
    assert_eq!(commands.iter().filter_map(copied).collect::<Vec<_>>(), ["three"]);
    assert_eq!(desktop.copied(), None);
}

#[test]
fn a_session_says_what_it_shares() {
    let mut desktop = Desktop::new(Options::default());
    let shared = |library: &Library| {
        let session = library.sessions.iter().find(|it| it.fields.name == "lab").unwrap();
        let folder = session.fields.shared_folder().map(str::to_owned);
        (session.fields.shares_clipboard(), session.fields.plays_sound(), folder)
    };
    assert_eq!(shared(&desktop.saved()), (true, false, None));
    desktop.type_text("lab");
    desktop.focus_list();
    desktop.press(Key::E);
    desktop.click("More options");
    desktop.click(
        "Share the clipboard, so text and pictures copied on one side can be pasted on the other",
    );
    desktop.click("Play the sound of the desktop on this computer");
    desktop.deliver(ui::Event::Picked(Pick::SharedFolder, Some("exchange".into())));
    desktop.press_with(CTRL, Key::S);
    let choices = (false, true, Some("exchange".to_owned()));
    desktop.wait_until_saved("the choices", |library| shared(library) == choices);

    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    assert!(!copy_elsewhere(&mut desktop, "one"));
    assert_eq!(heard(&desktop, &connect), ["release", "locks"]);
}

#[test]
fn some_keys_are_for_this_window() {
    use KeyCode::{AltLeft, ControlLeft, End, Enter, Home};
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);

    assert!(tap(&mut desktop, &[ControlLeft, AltLeft, End]));
    let sent = ["1D down", "38 down", "E0 53 down", "E0 53 up", "38 up", "1D up"];
    assert_eq!(heard(&desktop, &connect), sent);

    for key in [ControlLeft, AltLeft, Enter] {
        desktop.raw_keys.key(key, true, false);
    }
    desktop.window.step();
    let output = &desktop.window.output().viewport_output[&egui::ViewportId::ROOT];
    let is_fullscreen = |it: &_| matches!(it, egui::ViewportCommand::Fullscreen(_));
    assert!(output.commands.iter().any(is_fullscreen));
    for key in [Enter, AltLeft, ControlLeft] {
        desktop.raw_keys.key(key, false, false);
    }
    desktop.window.run_ok();
    assert_eq!(heard(&desktop, &connect), ["1D down", "38 down", "38 up", "1D up"]);

    tap(&mut desktop, &[ControlLeft, AltLeft, Home]);
    assert!(desktop.is_focused("Session menu"));
    assert_eq!(heard(&desktop, &connect), ["1D down", "38 down", "release"]);
    // From there, everything works as usual.
    assert!(!tap(&mut desktop, &[KeyCode::Space]));
    desktop.press(Key::Space);
    assert!(desktop.shows("Edit session"));
}

#[test]
fn a_tap_that_is_over_at_once_brings_the_keyboard_back_and_arrives() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    tap(&mut desktop, &[KeyCode::ControlLeft, KeyCode::AltLeft, KeyCode::Home]);
    assert!(desktop.is_focused("Session menu"));
    heard(&desktop, &connect);
    let middle = picture(&desktop).expect("a picture").center();
    desktop.click_at(middle, 1);
    desktop.window.run_ok();
    let clicks = |it: &String| it.starts_with("Left");
    let clicks: Vec<_> = heard(&desktop, &connect).into_iter().filter(clicks).collect();
    assert_eq!(clicks, ["Left down", "Left up"]);
    assert!(tap(&mut desktop, &[KeyCode::KeyA]));
}

#[test]
fn keys_that_this_computer_keeps_can_be_sent_with_a_click() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    for (name, sent) in [
        (
            "Ctrl+Alt+Del",
            ["1D down", "38 down", "E0 53 down", "E0 53 up", "38 up", "1D up"].as_slice(),
        ),
        ("Windows key", &["E0 5B down", "E0 5B up"]),
        ("Alt+Tab", &["38 down", "0F down", "0F up", "38 up"]),
        ("Alt+F4", &["38 down", "3E down", "3E up", "38 up"]),
    ] {
        desktop.click("Send keys");
        assert_eq!(heard(&desktop, &connect), ["release"], "{name}: the menu has the keyboard");
        assert!(!tap(&mut desktop, &[KeyCode::KeyA]), "{name}");
        desktop.click(name);
        // The desktop has the keyboard again.
        let expected = [sent, &["locks"]].concat();
        assert_eq!(heard(&desktop, &connect), expected, "{name}");
        assert!(tap(&mut desktop, &[KeyCode::KeyA]), "{name}");
        assert_eq!(heard(&desktop, &connect), ["1E down", "1E up"], "{name}");
    }
}

#[test]
fn a_desktop_gets_alt_tab_only_in_full_screen() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    let press = |desktop: &mut Desktop, key, pressed| {
        let (key, held) = (Some(key), Modifiers::ALT);
        let early = EarlyKey { key, pressed, repeated: false, held, at: 0 };
        let is_taken = desktop.raw_keys.early_key(early);
        desktop.window.run_ok();
        is_taken
    };
    press(&mut desktop, KeyCode::AltLeft, true);
    assert!(!press(&mut desktop, KeyCode::Tab, true), "it leads to another window here");
    // It would close the window, with every session in it.
    assert!(press(&mut desktop, KeyCode::F4, true) && press(&mut desktop, KeyCode::F4, false));
    assert_eq!(heard(&desktop, &connect), ["38 down", "3E down", "3E up"]);

    let viewports = &mut desktop.window.input_mut().viewports;
    viewports.get_mut(&egui::ViewportId::ROOT).unwrap().fullscreen = Some(true);
    desktop.window.run_ok();
    assert!(press(&mut desktop, KeyCode::Tab, true) && press(&mut desktop, KeyCode::Tab, false));
    assert!(heard(&desktop, &connect).ends_with(&["0F down".to_owned(), "0F up".to_owned()]));

    desktop.click("Sessions");
    assert!(!press(&mut desktop, KeyCode::Tab, true), "nobody uses the desktop any more");
    assert!(!press(&mut desktop, KeyCode::SuperLeft, true));
}

#[test]
fn another_program_can_open_a_desktop_when_this_one_cannot() {
    let (opened, seen) = mpsc::channel();
    let viewer = move |host: &str, port| {
        opened.send((host.to_owned(), port)).unwrap();
        Err("The other program is not on this computer.".to_owned())
    };
    let mut desktop = Desktop::new(Options { viewer: Box::new(viewer), ..Options::default() });
    let name = format!("Open in {}", viewer::NAME);
    let lab = || Ok(("lab.example".to_owned(), 3389));

    let connect = connecting(&mut desktop);
    assert!(!desktop.shows(&name), "it may still work here");
    desktop.report(&connect, Progress::Failed("lab.example:3389 did not answer.".to_owned()));
    assert_eq!(seen.try_recv(), Err(mpsc::TryRecvError::Empty), "nobody asked for it");
    desktop.click(&name);
    assert_eq!(seen.try_recv(), lab());
    assert!(desktop.shows("The other program is not on this computer."));

    desktop.click("Sessions");
    desktop.right_click("lab");
    desktop.click(&name);
    assert_eq!(seen.try_recv(), lab());
    desktop.press_with(CTRL, Key::K);
    desktop.press_with(CTRL, Key::A);
    desktop.type_text("build");
    desktop.right_click("build");
    assert!(desktop.shows("Connect") && !desktop.shows(&name), "it only knows remote desktops");
}

#[test]
fn another_program_is_not_offered_for_a_desktop_behind_a_jump_host() {
    let prepare = |store: &mut Store| {
        let sessions = store.load().unwrap().sessions;
        let named = |name| sessions.iter().find(|session| session.fields.name == name).unwrap();
        let through = Some(named("build").id.clone());
        let fields = SessionFields { through, ..named("lab").fields.clone() };
        store.update_session(&named("lab").id, &fields, NOW).unwrap();
    };
    let mut desktop = Desktop::new(Options { prepare: Box::new(prepare), ..Options::default() });
    let name = format!("Open in {}", viewer::NAME);
    let connect = connecting(&mut desktop);
    desktop.report(&connect, Progress::Failed("lab.example:3389 did not answer.".to_owned()));
    assert!(!desktop.shows(&name), "it knows no way around");
    desktop.click("Sessions");
    desktop.right_click("lab");
    assert!(desktop.shows("Connect") && !desktop.shows(&name));
}

#[test]
fn a_desktop_is_drawn_whole_and_the_mouse_is_where_it_seems_to_be() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let mut desktop = Desktop::new(Options { scale, ..Options::default() });
        desktop.window.input_mut().max_texture_side = Some(4096);
        let connect = desktop.open("lab");
        // Twice as wide as high, and larger than the pane.
        show(&mut desktop, &connect, 4000, 2000);
        heard(&desktop, &connect);
        let pane = desktop.place("Remote desktop, lab");
        let picture = picture(&desktop).expect("a picture");
        assert!((picture.width() - pane.width()).abs() < 1.0, "{scale}: {picture} in {pane}");
        assert!((picture.height() * 2.0 - picture.width()).abs() < 1.0, "{scale}");
        let above = picture.top() - pane.top();
        assert!(above > 10.0 && (above - (pane.bottom() - picture.bottom())).abs() < 1.5);

        let [left, top, right, bottom] = [
            picture.left() + 0.1,
            picture.top() + 0.1,
            picture.right() - 0.1,
            picture.bottom() - 0.1,
        ];
        let corners = [
            (pos2(left, top), (0, 0)),
            (pos2(right, top), (3999, 0)),
            (pos2(left, bottom), (0, 1999)),
            (pos2(right, bottom), (3999, 1999)),
            (picture.center(), (2000, 1000)),
        ];
        for (at, (x, y)) in corners {
            desktop.window.event(Event::PointerMoved(at));
            desktop.window.run_ok();
            let place = heard(&desktop, &connect).pop().expect("a movement");
            let place = place.strip_prefix("at ").unwrap().split_once(',').unwrap();
            let place = (place.0.parse::<i32>().unwrap(), place.1.parse::<i32>().unwrap());
            let off = (place.0 - x).abs().max((place.1 - y).abs());
            assert!(off <= 2, "{scale}: {place:?} instead of {:?}", (x, y));
        }
        // There is nothing beside it.
        for event in [
            Event::PointerMoved(pos2(picture.center().x, pane.top() + 3.0)),
            button(pos2(picture.center().x, pane.top() + 3.0), PointerButton::Primary, true),
            button(pos2(picture.center().x, pane.top() + 3.0), PointerButton::Primary, false),
        ] {
            desktop.window.event(event);
            desktop.window.run_ok();
        }
        assert_eq!(heard(&desktop, &connect), [""; 0], "{scale}");
    }
}

#[test]
fn a_desktop_that_the_graphics_card_cannot_draw_says_so() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    show(&mut desktop, &connect, 4000, 2000);
    assert!(desktop.shows("too large to show") && desktop.shows("4000 × 2000"));
    assert_eq!(heard(&desktop, &connect), ["release"]);
    assert!(!tap(&mut desktop, &[KeyCode::KeyA]));
    show(&mut desktop, &connect, 4000, 2100);
    assert!(desktop.shows("4000 × 2100"));
    show(&mut desktop, &connect, 800, 600);
    assert!(picture(&desktop).is_some());
    assert_eq!(heard(&desktop, &connect), ["locks"]);
}

#[test]
fn a_drag_that_leaves_the_desktop_ends_at_its_edge() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    let size = wanted(&connect).size;
    let pane = desktop.place("Remote desktop, lab");
    let start = pane.min + vec2(100.0, 50.0);
    desktop.window.event(Event::PointerMoved(start));
    desktop.window.event(button(start, PointerButton::Primary, true));
    desktop.window.run_ok();
    assert_eq!(heard(&desktop, &connect), ["at 100,50", "at 100,50", "Left down"]);
    let above = pos2(pane.center().x, 5.0);
    desktop.window.event(Event::PointerMoved(above));
    desktop.window.event(button(above, PointerButton::Primary, false));
    desktop.window.run_ok();
    let edge = format!("at {},0", size.width / 2);
    assert_eq!(heard(&desktop, &connect), [edge.as_str(), edge.as_str(), "Left up"]);
    // The release was not a click on what is up there.
    assert!(desktop.shows("Remote desktop, lab"));
}

#[test]
fn buttons_and_the_wheel_arrive_in_order_with_the_keys() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    let at = desktop.place("Remote desktop, lab").min + vec2(10.0, 20.0);
    desktop.window.event(Event::PointerMoved(at));
    desktop.window.run_ok();
    heard(&desktop, &connect);

    // All of this within one frame.
    let wheel = |unit, x, y| Event::MouseWheel {
        unit,
        delta: vec2(x, y),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    };
    desktop.raw_keys.key(KeyCode::ControlLeft, true, false);
    for event in [
        button(at, PointerButton::Secondary, true),
        button(at, PointerButton::Secondary, false),
        wheel(MouseWheelUnit::Line, 0.0, -1.0),
    ] {
        desktop.window.input_mut().events.push(event);
        desktop.raw_keys.click();
    }
    desktop.raw_keys.key(KeyCode::ControlLeft, false, false);
    desktop.window.step();
    let expected =
        ["1D down", "at 10,20", "Right down", "at 10,20", "Right up", "wheel -120", "1D up"];
    assert_eq!(heard(&desktop, &connect), expected);

    // A touchpad moves less at once, and nothing of it gets lost.
    for _ in 0..4 {
        desktop.window.event(wheel(MouseWheelUnit::Point, 10.0, 10.0));
        desktop.window.run_ok();
    }
    let turns = ["wheel 30", "tilt -30"].repeat(4);
    assert_eq!(heard(&desktop, &connect), turns);
}

#[test]
fn everything_on_a_desktop_can_be_larger() {
    let mut desktop = Desktop::new(Options { scale: 1.5, ..Options::default() });
    let connect = open(&mut desktop);
    assert_eq!(wanted(&connect).scale, 150, "as large as in this window");
    assert!(desktop.paints("150%"));
    heard(&desktop, &connect);
    let at = desktop.place("Larger text").center();
    for event in [
        Event::PointerMoved(at),
        button(at, PointerButton::Primary, true),
        button(at, PointerButton::Primary, false),
    ] {
        // Only one frame each, because a long press is no click.
        desktop.window.event(event);
        desktop.window.step();
    }
    desktop.window.run_ok();
    assert_eq!(wanted(&connect).scale, 175);
    assert!(heard(&desktop, &connect).contains(&"resized".to_owned()));
    assert!(tap(&mut desktop, &[KeyCode::KeyA]), "whoever clicks there types on");
    assert_eq!(heard(&desktop, &connect), ["1E down", "1E up"]);
    let before = wanted(&connect).size;
    desktop.window.set_size(vec2(900.0, 600.0));
    desktop.window.run_ok();
    assert!(wanted(&connect).size.width < before.width);
    assert_eq!(wanted(&connect).scale, 175, "another size changes nothing about that");

    for expected in [150, 125, 100] {
        desktop.click("Smaller text");
        assert_eq!(wanted(&connect).scale, expected);
    }
    assert!(!desktop.is_enabled("Smaller text") && desktop.is_enabled("Larger text"));
    desktop.click("Session menu");
    desktop.click("Normal text size");
    assert_eq!(wanted(&connect).scale, 150);
    desktop.press(Key::Escape);

    // Old servers cannot change it.
    desktop.click("Larger text");
    connect.screen.lock().fix_scale(150);
    desktop.report(&connect, Progress::Drawn);
    assert!(desktop.paints("150%") && !desktop.paints("175%"));
    assert!(!desktop.is_enabled("Smaller text") && !desktop.is_enabled("Larger text"));
    desktop.click("Session menu");
    assert!(!desktop.is_enabled("Normal text size"));
}

#[test]
fn a_desktop_is_as_large_as_before_when_it_connects_again() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    desktop.click("Larger text");
    assert_eq!(wanted(&connect).scale, 125);
    desktop.report(&connect, Progress::Ended(Some("The server stopped answering.".to_owned())));
    desktop.press(Key::R);
    let again = desktop.connects().pop().unwrap();
    assert_ne!(again.connection, connect.connection);
    assert_eq!(wanted(&again).scale, 125);
}

#[test]
fn a_hidden_desktop_hears_of_another_size_once_it_is_back() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    let before = wanted(&connect);
    desktop.click("Sessions");
    heard(&desktop, &connect);
    for width in [1200.0, 1300.0, 1400.0] {
        desktop.window.set_size(vec2(width, 900.0));
        desktop.window.run_ok();
    }
    assert_eq!((wanted(&connect), heard(&desktop, &connect)), (before, Vec::new()));
    desktop.press_with(CTRL, Key::Tab);
    assert!(wanted(&connect).size.width > before.size.width);
    let resized = heard(&desktop, &connect).into_iter().filter(|it| it == "resized").count();
    assert_eq!(resized, 1);
}

#[test]
fn a_minimized_window_changes_nothing() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    heard(&desktop, &connect);
    let before = wanted(&connect);
    desktop.window.set_size(Vec2::ZERO);
    desktop.window.run_ok();
    assert_eq!(wanted(&connect), before);
    desktop.window.set_size(vec2(1024.0, 640.0));
    desktop.window.run_ok();
    assert_eq!(wanted(&connect), before);
    assert!(!heard(&desktop, &connect).contains(&"resized".to_owned()));
    assert!(picture(&desktop).is_some());
}

#[test]
fn a_hidden_desktop_comes_back_with_what_happened_meanwhile() {
    let mut desktop = Desktop::new(Options::default());
    let connect = open(&mut desktop);
    desktop.click("Sessions");
    assert_eq!(picture(&desktop), None);
    // The server goes on.
    show(&mut desktop, &connect, 800, 600);
    assert_eq!(picture(&desktop), None);
    desktop.press_with(CTRL, Key::Tab);
    let shown = picture(&desktop).expect("a picture");
    assert_eq!(shown.size(), vec2(800.0, 600.0).min(shown.size()));
    assert!((shown.width() / shown.height() - 800.0 / 600.0).abs() < 0.01);
}

#[test]
fn a_desktop_that_opens_behind_another_tab_stays_there() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("lab");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.click("Sessions");
    desktop.report(&connect, Progress::Opened);
    show(&mut desktop, &connect, 800, 600);
    assert_eq!(picture(&desktop), None);
    assert!(!tap(&mut desktop, &[KeyCode::KeyA]), "the list has the keyboard");
    assert!(desktop.listed().iter().any(|name| name == "lab"));
    desktop.press_with(CTRL, Key::Tab);
    assert!(picture(&desktop).is_some());
}

#[test]
fn there_is_no_black_window_before_and_after_a_session() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("lab");
    desktop.press(Key::Enter);
    let first = desktop.connects().pop().unwrap();
    assert!(desktop.shows("Connecting to lab"));
    assert!(wanted(&first).size.width > 900, "measured before the server has to know");
    assert!(!tap(&mut desktop, &[KeyCode::KeyA]), "nobody would get it");

    desktop.report(&first, Progress::Failed("Nobody answered.".to_owned()));
    assert!(desktop.shows("Could not connect") && desktop.shows("Nobody answered."));
    desktop.press(Key::R);
    let second = desktop.connects().pop().unwrap();
    assert_ne!(second.connection, first.connection);
    // The first one still has something to say.
    desktop.report(&first, Progress::Failed("Too late.".to_owned()));
    desktop.report(&first, Progress::Ended(None));
    assert!(desktop.shows("Connecting to lab"));

    desktop.report(&second, Progress::Opened);
    show(&mut desktop, &second, 800, 600);
    assert!(picture(&desktop).is_some());
    desktop.report(&first, Progress::Ended(Some("Much too late.".to_owned())));
    assert!(picture(&desktop).is_some());

    second.screen.lock().clear();
    desktop.report(&second, Progress::Ended(Some("The account was signed out.".to_owned())));
    assert_eq!(picture(&desktop), None);
    assert!(desktop.shows("Session ended") && desktop.shows("The account was signed out."));
    assert!(!tap(&mut desktop, &[KeyCode::KeyA]));
    desktop.click("Close tab");
    assert!(!desktop.shows("Session ended"));
    assert!(!desktop.listed().is_empty());
}

#[test]
fn a_desktop_has_only_what_works_on_it() {
    let mut desktop = Desktop::new(Options::default());
    open(&mut desktop);
    assert!(desktop.shows("Split"));
    for name in ["Files", "Forwarding", "Show charts", "Search the output"] {
        assert!(!desktop.shows(name), "{name}");
    }
    assert!(!desktop.is_enabled("Smaller text"), "servers draw nothing smaller than normal");
    for name in ["Full screen", "Larger text", "Send keys", "Session menu"] {
        assert!(desktop.is_enabled(name), "{name}");
    }
}

#[test]
fn a_desktop_can_keep_one_size() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("lab");
    desktop.focus_list();
    desktop.press(Key::E);
    desktop.click("More options");
    desktop.replace("Domain", "CORP");
    desktop.click("Desktop size");
    desktop.click("2560 × 1440");
    desktop.press_with(CTRL, Key::S);
    let saved = desktop.wait_until_saved("the size", |library| {
        let session = library.sessions.iter().find(|it| it.fields.name == "lab").unwrap();
        session.fields.rdp.as_ref().is_some_and(|rdp| rdp.screen.as_deref() == Some("2560x1440"))
    });
    let session = saved.sessions.iter().find(|it| it.fields.name == "lab").unwrap();
    assert_eq!(session.fields.domain(), Some("CORP"));
}

#[test]
fn a_real_desktop_from_the_first_question_to_the_last_word() {
    let server = Desktops::start(desktops::Options::default());
    let mut desktop = Desktop::new(at_server("lab", server.address, USER));
    desktop.type_text("lab");
    desktop.press(Key::Enter);
    desktop.wait_for("Password for");
    desktop.type_text(PASSWORD);
    desktop.click("Continue");
    desktop.wait_for("Is this really");
    assert!(desktop.shows("certificate"));
    assert!(!desktop.shows("The server's key"));
    desktop.click("Trust and connect");
    desktop.wait_for("Remote desktop, lab");
    desktop.wait_until("the picture shows", |_| true);
    assert!(picture(&desktop).is_some());

    assert!(tap(&mut desktop, &[KeyCode::KeyA]));
    desktop.wait_until("the key arrived", |_| {
        server.seen.lock().unwrap().input.ends_with(&["1E down".to_owned(), "1E up".to_owned()])
    });
    let size = server.seen.lock().unwrap().visitors.last().unwrap().size;
    assert_eq!(size, (1920, 1080), "the one in the profile");
    desktop.window.set_size(vec2(1300.0, 800.0));
    desktop.window.run_ok();
    // The profile had a password before, so this one takes its place.
    desktop.wait_until_saved("the password", |library| {
        library.secrets.values().any(|link| matches!(link, SecretLink::Stored(_)))
    });

    server.paint(Rectangle { x: 0, y: 0, width: 8, height: 8, color: 0 });
    let logoff = ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::LogoffByUser);
    server.say_goodbye(logoff);
    desktop.wait_for("Session ended");
    assert!(desktop.shows("The account was signed out."));
    desktop.click("Connect again");
    // The certificate and the password are known now.
    desktop.wait_for("Remote desktop, lab");
    let seen = server.seen.lock().unwrap();
    let sizes: Vec<_> = seen.visitors.iter().map(|visitor| visitor.size).collect();
    assert_eq!(sizes, [(1920, 1080), (1920, 1080)]);
    assert_eq!(seen.layouts, [], "it keeps that size in every window");
    drop(seen);
    desktop.click("Session menu");
    desktop.click("Close");
    desktop.wait_until_idle();
}

/// Pictures for people to look at: `cargo test --test ui_desktop -- --ignored`.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    harness::draw(vec![
        ("desktop", Options::default, |desktop| {
            open_office(desktop);
        }),
        ("desktop-light", light, |desktop| {
            open_office(desktop);
        }),
        ("desktop-large", large, |desktop| {
            open_office(desktop);
        }),
        (
            "desktop-scaled",
            || Options { scale: 1.5, ..Options::default() },
            |desktop| {
                open_office(desktop);
            },
        ),
        ("desktop-menu", Options::default, |desktop| {
            open_office(desktop);
            desktop.click("Session menu");
        }),
        ("desktop-keys", Options::default, |desktop| {
            open_office(desktop);
            desktop.click("Send keys");
        }),
        ("desktop-row", Options::default, |desktop| {
            desktop.right_click("lab");
        }),
        ("desktop-fixed-size", Options::default, |desktop| {
            let connect = desktop.open("lab");
            show_office(desktop, &connect, 1920, 1080);
        }),
        ("desktop-too-large", Options::default, |desktop| {
            let connect = desktop.open("lab");
            desktop.window.input_mut().max_texture_side = Some(2048);
            show(desktop, &connect, 2560, 1440);
        }),
        ("desktop-connecting", Options::default, |desktop| {
            connecting(desktop);
        }),
        ("desktop-failed", Options::default, |desktop| {
            let connect = connecting(desktop);
            let reason = "Cannot reach lab.example:3389: nothing accepts connections there. \
                          Check the address, and that remote desktops are allowed on that computer.";
            desktop.report(&connect, Progress::Failed(reason.to_owned()));
        }),
        ("desktop-ended", Options::default, |desktop| {
            let connect = open_office(desktop);
            let reason = "Someone connected to this session from elsewhere.";
            desktop.report(&connect, Progress::Ended(Some(reason.to_owned())));
        }),
        ("desktop-certificate", Options::default, |desktop| {
            certificate(desktop);
        }),
        ("desktop-certificate-changed", reinstalled, |desktop| {
            certificate(desktop);
        }),
        ("desktop-editor", Options::default, |desktop| {
            desktop.type_text("lab");
            desktop.focus_list();
            desktop.press(Key::E);
            desktop.click("More options");
            desktop.click("Desktop size");
        }),
        ("desktop-shares", Options::default, |desktop| {
            desktop.type_text("lab");
            desktop.focus_list();
            desktop.press(Key::E);
            desktop.click("More options");
            let folder = r"D:\Exchange".into();
            desktop.deliver(ui::Event::Picked(Pick::SharedFolder, Some(folder)));
            desktop.click("Play the sound of the desktop on this computer");
        }),
        ("desktop-help", large, |desktop| {
            desktop.press(Key::F1);
        }),
    ]);
}

fn light() -> Options {
    Options {
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.theme = runedesk::model::Theme::Light;
            store.save_settings(&settings).unwrap();
        }),
        ..Options::default()
    }
}

fn large() -> Options {
    Options { size: vec2(1440.0, 900.0), ..Options::default() }
}

fn connecting(desktop: &mut Desktop) -> Connect {
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("lab");
    desktop.press(Key::Enter);
    desktop.connects().pop().unwrap()
}

/// Made up, as everything here is.
fn certificate_of_lab(content: &str) -> TrustedKey {
    TrustedKey {
        host: "lab.example".to_owned(),
        port: 3389,
        algorithm: CERTIFICATE.to_owned(),
        public_key: content.to_owned(),
    }
}

/// Another certificate was trusted before.
fn reinstalled() -> Options {
    let prepare = |store: &mut Store| store.trust_host(&certificate_of_lab("QUFB"), NOW).unwrap();
    Options { prepare: Box::new(prepare), ..Options::default() }
}

fn certificate(desktop: &mut Desktop) {
    let connect = connecting(desktop);
    let offer = question(&[], certificate_of_lab("QUJD")).unwrap();
    desktop.report(&connect, Progress::Asked(Question::Trust(offer)));
}

fn open_office(desktop: &mut Desktop) -> Connect {
    let connect = desktop.open("lab");
    let ScreenSize { width, height } = wanted(&connect).size;
    show_office(desktop, &connect, width, height);
    connect
}

/// A made-up desktop with a window and a bar at the bottom.
fn show_office(desktop: &mut Desktop, connect: &Connect, width: u16, height: u16) {
    let [bar, title] = [height - height / 16, height / 20];
    let window = [width / 6, height / 7, width * 5 / 6, height * 5 / 7];
    let color = |x: u16, y: u16| match (x, y) {
        _ if y >= bar => 0x1F_2430,
        _ if x < window[0] || x >= window[2] || y < window[1] || y >= window[3] => {
            0x1B_4F_72 + (u32::from(y) * 60 / u32::from(height))
        }
        _ if y < window[1] + title => 0x33_3A_48,
        _ if (y - window[1]) % 24 < 3 && x > window[0] + 20 && x < window[2] - 90 => 0xB9_C0_CC,
        _ => 0xF4_F6_F8,
    };
    let pixels = (0..height).flat_map(|y| (0..width).map(move |x| color(x, y)));
    let region = Region { left: 0, top: 0, right: width - 1, bottom: height - 1 };
    let size = ScreenSize { width, height };
    connect.screen.lock().draw(size, region, &pixels.collect::<Vec<_>>()).unwrap();
    desktop.report(connect, Progress::Drawn);
}

#[test]
fn changing_panes_never_resizes_the_grid() {
    let mut desktop = Desktop::new(Options::default());
    let shell = desktop.open("build");
    let lab = beside(&mut desktop, "lab");
    let files = beside(&mut desktop, "nas");
    let local = beside(&mut desktop, "Local terminal");
    desktop.click("Files");
    desktop.click("Show charts");
    let layout = wanted(&lab);
    show(&mut desktop, &lab, layout.size.width, layout.size.height);
    let shell_size = shell.terminal.lock().size();
    let local_size = local.terminal.lock().size();
    let areas = |desktop: &Desktop| {
        ["Terminal, build", "Terminal, Local terminal", "Remote desktop, lab"]
            .map(|label| desktop.place(label))
    };
    let initial = areas(&desktop);
    let sessions = [&shell, &local, &files, &lab];
    for connect in sessions {
        desktop.inputs(connect);
    }
    let check = |desktop: &Desktop, name: &str| {
        assert!(desktop.paints(&format!("Files · {name}")), "{name}");
        assert!(desktop.shows("Hide charts"));
        assert_eq!(
            desktop.shows("No statistics for this session."),
            !matches!(name, "build" | "Local terminal")
        );
        assert_eq!(desktop.shows("This session has no files."), name != "build");
        assert_eq!(areas(desktop), initial);
        assert_eq!(shell.terminal.lock().size(), shell_size);
        assert_eq!(local.terminal.lock().size(), local_size);
        assert_eq!(wanted(&lab), layout);
        for connect in sessions {
            let resized =
                desktop.inputs(connect).iter().any(|input| matches!(input, Input::Resized));
            assert!(
                !resized,
                "{} resized on the way to {name}",
                connect.target.session.fields.name
            );
        }
    };

    let [ssh, here, remote] = initial.map(|rect| rect.center());
    for (at, name) in
        [(here, "Local terminal"), (pos2(ssh.x, remote.y), "nas"), (remote, "lab"), (ssh, "build")]
    {
        desktop.click_at(at, 1);
        desktop.window.run_ok();
        check(&desktop, name);
    }
    for name in ["Local terminal", "nas", "lab"] {
        desktop.press_with(CTRL, Key::Tab);
        check(&desktop, name);
    }
    desktop.click_at(here, 1);
    desktop.window.run_ok();
    desktop.type_text("here");
    assert_eq!(desktop.typed(&local), "here");
    desktop.press_with(CTRL.plus(Modifiers::SHIFT), Key::B);
    assert!(!desktop.shows("Close the drawer"));
    desktop.press_with(CTRL.plus(Modifiers::SHIFT), Key::B);
    assert!(desktop.paints("Files · Local terminal"));
    desktop.click("Forwarding");
    desktop.press_with(CTRL, Key::Tab);
    assert!(desktop.shows("This session has no forwarding."));
    desktop.click("Close the drawer");
    assert!(!desktop.shows("Close the drawer"));
    desktop.type_text("again");
    assert_eq!(desktop.typed(&local), "again");
}

#[test]
fn a_copy_can_follow_someone_to_a_terminal_in_this_tab_or_another() {
    for same_tab in [true, false] {
        let mut desktop = Desktop::new(Options::default());
        let shell = desktop.open("build");
        let lab = if same_tab {
            let lab = beside(&mut desktop, "lab");
            show(&mut desktop, &lab, 400, 300);
            desktop.click("Terminal, build");
            lab
        } else {
            let lab = open(&mut desktop);
            desktop.click("build, Open");
            lab
        };
        desktop.type_text("here");
        assert_eq!(desktop.typed(&shell), "here");
        assert_eq!(copy_there(&mut desktop, &lab, "one").as_deref(), Some("one"));
        desktop.skip(Duration::from_secs(3));
        assert_eq!(copy_there(&mut desktop, &lab, "two"), None);
    }
}

#[test]
fn a_copy_on_its_way_to_a_separate_window_stays_in_that_window() {
    let mut desktop = Desktop::new(Options::default());
    let shell = desktop.open("build");
    let lab = beside(&mut desktop, "lab");
    show(&mut desktop, &lab, 400, 300);
    let mut child = desktop.detach("build");
    heard(&desktop, &lab);
    child.step();
    child.step();
    assert!(heard(&desktop, &lab).contains(&"locks".to_owned()));
    child.click_at(pos2(240.0, 300.0));
    child.send(Event::Text("here".into()));
    assert_eq!(desktop.typed(&shell), "here");
    assert_eq!(heard(&desktop, &lab), ["release"]);
    for (text, expected) in [("one", true), ("two", false)] {
        arrives(&desktop, &lab, text_clip(text));
        assert_eq!(desktop.copied(), None);
        child.step();
        let commands = &child.output.platform_output.commands;
        assert_eq!(commands.contains(&egui::OutputCommand::CopyText(text.into())), expected);
        desktop.skip(Duration::from_secs(3));
    }
}

#[test]
fn two_desktops_and_a_shell_share_only_the_room() {
    let mut desktop = Desktop::new(Options::default());
    let first = open(&mut desktop);
    let wide = wanted(&first).size;
    desktop.split();
    let second = desktop.connects().pop().unwrap();
    desktop.report(&second, Progress::Opened);
    let size = wanted(&second).size;
    assert!(size.width <= wide.width / 2);
    show(&mut desktop, &second, size.width, size.height);
    let shell = beside(&mut desktop, "build");
    let size = wanted(&first).size;
    assert!(size.height <= wide.height / 2);
    show(&mut desktop, &first, size.width, size.height);
    let size = wanted(&second).size;
    show(&mut desktop, &second, size.width, size.height);
    desktop.type_text("shell");
    assert_eq!(desktop.typed(&shell), "shell");
    desktop.skip(Duration::from_secs(3));
    assert_eq!(copy_there(&mut desktop, &second, "old"), None);
    heard(&desktop, &first);
    heard(&desktop, &second);
    // The picker was opened at the first desktop, so the shell comes second.
    for (here, there, at) in
        [(&first, &second, pos2(230.0, 160.0)), (&second, &first, pos2(510.0, 480.0))]
    {
        desktop.click_at(at, 1);
        desktop.window.run_ok();
        let got = heard(&desktop, here);
        assert!(
            got.contains(&"Left down".to_owned()) && got.contains(&"Left up".to_owned()),
            "{got:?}"
        );
        let mut old = heard(&desktop, there);
        old.retain(|signal| signal != "resized");
        assert!(old.is_empty() || old == ["release"], "{old:?}");
        assert!(tap(&mut desktop, &[KeyCode::KeyA]));
        assert_eq!(heard(&desktop, here), ["1E down", "1E up"]);
        assert_eq!(copy_there(&mut desktop, here, "mine").as_deref(), Some("mine"));
        desktop.skip(Duration::from_secs(3));
        assert_eq!(copy_there(&mut desktop, there, "ignored"), None);
        assert!(copy_elsewhere(&mut desktop, "local"));
        assert!(heard(&desktop, here).contains(&"copied local".to_owned()));
        assert!(heard(&desktop, there).is_empty());
        desktop.raw_keys.key(KeyCode::ControlLeft, true, false);
        desktop.window.run_ok();
        assert_eq!(heard(&desktop, here), ["1D down"]);
    }
    desktop.click_at(pos2(790.0, 170.0), 1);
    desktop.window.run_ok();
    assert!(heard(&desktop, &second).contains(&"release".to_owned()));
    desktop.raw_keys.key(KeyCode::ControlLeft, false, false);
    desktop.type_text("back");
    assert_eq!(desktop.typed(&shell), "back");
}

#[test]
fn dragging_another_tab_over_a_desktop_sends_no_mouse_input() {
    let mut desktop = Desktop::new(Options::default());
    desktop.open("build");
    let connect = open(&mut desktop);
    let from = desktop.place("build, Open").center();
    let to = pos2(800.0, 360.0);
    heard(&desktop, &connect);
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at(to);
    desktop.window.run_ok();
    assert!(desktop.paints("Release to add after"));
    desktop.window.drop_at(to);
    desktop.window.run_ok();
    for event in heard(&desktop, &connect) {
        assert!(matches!(event.as_str(), "release" | "resized"), "{event}");
    }
}
