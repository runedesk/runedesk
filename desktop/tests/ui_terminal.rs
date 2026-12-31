//! Open sessions in the window: what they ask, where keys and pastes go, and
//! what stays while someone looks at something else.

mod harness;
mod server;

use std::collections::HashSet;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use egui::os::OperatingSystem;
use egui::{Event as Input_, Key, Modifiers, Rect, Vec2, vec2};
use egui_kittest::kittest::{By, NodeT, Queryable};
use harness::{CTRL, Desktop, LOCKED, NOW, Options, Scene, listed};
use runedesk::files::{Answer, Contents, Order, RemotePath, Work};
use runedesk::model::TrustedKey;
use runedesk::platform::files::Pick;
use runedesk::platform::fonts::Found;
use runedesk::runtime::{Connect, Input, Progress, SecretAnswer};
use runedesk::store::{HostTrust, Library, SecretLink, SecretOwner, Store};
use runedesk::terminal::{GridSize, Lookup};
use runedesk::trust::fingerprint;
use runedesk::ui::Event;
use runedesk::workspace::{HostKeyOffer, Question, SecretKind, SecretRequest, Standing};
use russh::keys::HashAlg;
use server::{PASSWORD, Server, USER, key};

const CTRL_SHIFT: Modifiers = CTRL.plus(Modifiers::SHIFT);

fn shared() -> Options {
    Options { fixture: Some("shared-credentials.json"), ..Options::default() }
}

fn offer(standing: Standing) -> Question {
    let line = key(1).public_key().to_openssh().unwrap();
    let key = TrustedKey {
        host: "web-a.example".to_owned(),
        port: 22,
        algorithm: "ssh-ed25519".to_owned(),
        public_key: line.split(' ').nth(1).unwrap().to_owned(),
    };
    Question::Trust(HostKeyOffer { key, fingerprint: "SHA256:synthetic-new".to_owned(), standing })
}

fn password(problem: Option<&str>) -> Question {
    Question::Secret(SecretRequest {
        problem: problem.map(str::to_owned),
        remember: Some(false),
        ..SecretRequest::new(SecretKind::Password { credential: None })
    })
}

/// Questions in a server's own words. Each says whether the answer may be seen.
fn prompts(prompts: &[(&str, bool)]) -> Question {
    let prompts = prompts.iter().map(|(text, visible)| ((*text).to_owned(), *visible)).collect();
    let kind = SecretKind::Prompts { instructions: "Look at your phone.".to_owned(), prompts };
    Question::Secret(SecretRequest::new(kind))
}

/// `web-a`, just before it can sign in.
fn asked(options: Options, question: Question) -> (Desktop, Connect) {
    let mut desktop = Desktop::new(options);
    desktop.wait_gone(LOCKED);
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(question));
    // The size of its pane is not an answer.
    desktop.inputs(&connect);
    (desktop, connect)
}

#[test]
fn the_question_moves_with_its_session_and_still_has_the_keyboard() {
    let (mut desktop, connect) = asked(shared(), password(None));
    desktop.type_text("one");
    let mut child = desktop.detach("web-a");
    child.step();
    child.step();
    assert!(child.paints("Password for"));
    assert!(!desktop.shows("Password for"));
    child.send(Input_::Text("two".into()));
    child.press(Modifiers::NONE, Key::Enter);
    assert_eq!(given(&desktop, &connect), [["onetwo"]]);
}

/// Nobody is here for an hour, and then someone is.
fn lock_and_unlock(desktop: &mut Desktop) {
    desktop.skip(Duration::from_secs(60 * 60));
    assert!(desktop.shows(LOCKED));
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
}

/// How often a connection heard of a new size since the last time.
fn resizes(desktop: &Desktop, connect: &Connect) -> usize {
    let inputs = desktop.inputs(connect).into_iter();
    inputs.filter(|input| matches!(input, Input::Resized)).count()
}

/// The answers a connection got since the last time.
fn given(desktop: &Desktop, connect: &Connect) -> Vec<Vec<String>> {
    let inputs = desktop.inputs(connect).into_iter();
    let given = inputs.filter_map(|input| match input {
        Input::Secret(SecretAnswer::Given { values, .. }) => {
            Some(values.iter().map(|value| value.expose().to_owned()).collect())
        }
        _ => None,
    });
    given.collect()
}

/// A key for `web-a` that someone trusted before.
fn with_trusted_key(number: u8) -> Options {
    let prepare = move |store: &mut Store| {
        let Question::Trust(HostKeyOffer { key: known, .. }) = offer(Standing::New) else {
            unreachable!()
        };
        let line = key(number).public_key().to_openssh().unwrap();
        let public_key = line.split(' ').nth(1).unwrap().to_owned();
        store.trust_host(&TrustedKey { public_key, ..known }, NOW).unwrap();
    };
    Options { prepare: Box::new(prepare), ..shared() }
}

fn fingerprint_of(number: u8) -> String {
    key(number).fingerprint(HashAlg::Sha256).to_string()
}

fn profile_for(server: &Server) -> Options {
    harness::at_server("build", server.address, USER)
}

/// Whose secrets are saved. What the old app had is only noted as missing.
fn stored_secrets(library: &Library) -> Vec<SecretOwner> {
    let stored = library.secrets.iter().filter(|(_, link)| matches!(link, SecretLink::Stored(_)));
    stored.map(|(owner, _)| owner.clone()).collect()
}

#[test]
fn the_first_useful_build() {
    let server = Server::start(server::Options::default());
    let mut desktop = Desktop::new(profile_for(&server));
    desktop.type_text("bui");
    desktop.press(Key::Enter);

    // The imported host key was never trusted, so the server is a new one.
    desktop.wait_for("Is this really 127.0.0.1");
    assert!(desktop.shows("SHA256:"));
    assert!(server.passwords().is_empty());
    desktop.click("Trust and connect");
    desktop.wait_for("Password for dev@127.0.0.1");
    desktop.type_text(PASSWORD);
    desktop.press(Key::Enter);
    desktop.wait_until("the shell answers", |window| {
        let terminals = window.query_all_by_role(egui::Role::Terminal);
        terminals.last().and_then(|node| node.value()).is_some_and(|it| it.contains("tmux"))
    });
    assert_eq!(server.shells(), ["tmux new -As main\r"], "its startup command, once");
    desktop.type_text("echo hi");
    desktop.wait_until("the shell repeats it", |window| {
        let terminal = window.get_by_role(egui::Role::Terminal);
        terminal.value().unwrap_or_default().contains("echo hi")
    });

    // Away and back again. The session goes on.
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(desktop.listed(), ["build"], "what was searched for is still there");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("bui");
    desktop.press(Key::Enter);
    assert!(desktop.terminals("build")[0].contains("echo hi"));
    assert_eq!(server.shells().len(), 1, "opening it again only goes to its tab");

    desktop.click("Session menu");
    desktop.click("Edit session");
    desktop.replace("Name", "build-2");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("build-2");
    let saved = desktop.saved();
    let trusted = |it: &runedesk::store::KnownHost| matches!(it.trust, HostTrust::Trusted { .. });
    assert_eq!(saved.known_hosts.iter().filter(|it| trusted(it)).count(), 1);
    assert_eq!(stored_secrets(&saved), [], "nobody asked to remember the password");

    let desktop = desktop.restart();
    let names = desktop.listed();
    assert!(names.contains(&"build-2".to_owned()), "{names:?}");
}

#[test]
fn a_changed_key_needs_a_review_and_enter_never_trusts() {
    let mut desktop = Desktop::new(with_trusted_key(9));
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    let changed = || offer(Standing::Changed(vec![fingerprint_of(9)]));
    desktop.report(&connect, Progress::Asked(changed()));
    assert!(desktop.shows("The key of web-a.example:22 has changed"));
    assert!(desktop.shows(&fingerprint_of(9)) && desktop.shows("SHA256:synthetic-new"));
    assert!(!desktop.shows("Connect once"));
    assert!(!desktop.is_enabled("Replace the key and connect"));
    desktop.press(Key::Enter);
    let answers = desktop.inputs(&connect);
    assert!(matches!(answers[..], [Input::Resized, Input::Trust(false)]), "{answers:?}");

    desktop.report(&connect, Progress::Failed("You did not accept the server's key.".to_owned()));
    desktop.press(Key::R);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(changed()));
    assert!(!desktop.is_enabled("Replace the key and connect"), "each time anew");
    desktop.click("I know why the key changed, and the new fingerprint is right");
    desktop.click("Replace the key and connect");
    let answers = desktop.inputs(&connect);
    assert!(matches!(answers[..], [Input::Trust(true)]), "{answers:?}");
    let trusted = |library: &Library| {
        let [host] = &library.known_hosts[..] else { return false };
        matches!(&host.trust, HostTrust::Trusted { public_key }
            if fingerprint(&host.algorithm, public_key) == fingerprint_of(1))
    };
    desktop.wait_until_saved("the new key", trusted);
}

#[test]
fn a_key_is_judged_by_what_is_trusted_when_someone_looks_at_it() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    desktop.split();
    let connects = desktop.connects();
    let [left, right] = &connects[..] else { panic!("{} connections", connects.len()) };
    // Both halves meet a server that nobody knows, and one gets another key.
    let Question::Trust(other) = offer(Standing::New) else { unreachable!() };
    let line = key(5).public_key().to_openssh().unwrap();
    let public_key = line.split(' ').nth(1).unwrap().to_owned();
    let other = HostKeyOffer { key: TrustedKey { public_key, ..other.key.clone() }, ..other };
    desktop.report(left, Progress::Asked(Question::Trust(other)));
    desktop.report(right, Progress::Asked(offer(Standing::New)));
    desktop.click("Trust and connect");
    let trusts = |inputs: Vec<Input>| inputs.iter().any(|it| matches!(it, Input::Trust(true)));
    let (first, second) = (trusts(desktop.inputs(left)), trusts(desktop.inputs(right)));
    assert!(first != second, "one click trusts one key");
    desktop.wait_for("The key of web-a.example:22 has changed");
    assert!(!desktop.is_enabled("Replace the key and connect"));

    // With the same key, nobody is asked twice.
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    desktop.split();
    let connects = desktop.connects();
    for connect in &connects {
        desktop.report(connect, Progress::Asked(offer(Standing::New)));
    }
    desktop.click("Trust and connect");
    desktop.wait_gone("Is this really");
    for connect in &connects {
        assert!(trusts(desktop.inputs(connect)));
    }
    // Nor one that started before that, and only gets to it now.
    desktop.report(&connects[1], Progress::Asked(offer(Standing::New)));
    assert!(!desktop.shows("Is this really"));
    assert!(trusts(desktop.inputs(&connects[1])));
}

#[test]
fn connecting_once_puts_nothing_on_record() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(offer(Standing::New)));
    desktop.click("Connect once");
    let answers = desktop.inputs(&connect);
    assert!(matches!(answers[..], [Input::Resized, Input::Trust(true)]), "{answers:?}");
    assert!(desktop.shows("Connecting to web-a"));
    // An answer to a question that is gone changes nothing.
    desktop.press(Key::Escape);
    assert!(desktop.inputs(&connect).is_empty());

    // The library works in order, so a key would be saved before this.
    desktop.report(&connect, Progress::Opened);
    let session = connect.target.session.id.clone();
    let used = |library: &Library| library.session(&session).unwrap().last_used_at.is_some();
    let saved = desktop.wait_until_saved("the time of the last use", used);
    assert!(saved.known_hosts.is_empty());
}

#[test]
fn a_refused_password_is_asked_for_again_in_an_empty_field() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(password(None)));
    assert!(!desktop.is_enabled("Continue"), "nothing was typed yet");
    desktop.type_text("wrong");
    desktop.press(Key::Enter);
    let given = desktop.inputs(&connect).pop();
    let Some(Input::Secret(SecretAnswer::Given { values, remember: false })) = given else {
        panic!("{given:?}")
    };
    assert_eq!(values[0].expose(), "wrong");

    let problem = "The server did not accept that password.";
    desktop.report(&connect, Progress::Asked(password(Some(problem))));
    assert!(desktop.shows(problem));
    assert_eq!(desktop.value("Password").as_deref(), Some(""));
    desktop.type_text("right");
    desktop.click("Remember it on this computer");
    desktop.click("Continue");
    let given = desktop.inputs(&connect).pop();
    assert!(
        matches!(given, Some(Input::Secret(SecretAnswer::Given { remember: true, .. }))),
        "{given:?}"
    );
}

#[test]
fn a_typed_password_does_not_wait_behind_another_screen_or_a_lock() {
    let mut desktop = Desktop::unlocked(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(password(None)));
    desktop.type_text("half-typed");
    desktop.rest();
    desktop.click("Settings");
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(desktop.value("Password").as_deref(), Some(""));

    desktop.fill("Password", "half-typed");
    desktop.rest();
    lock_and_unlock(&mut desktop);
    assert_eq!(desktop.value("Password").as_deref(), Some(""));
    desktop.press_with(CTRL, Key::Z);
    assert_eq!(desktop.value("Password").as_deref(), Some(""));
    desktop.press(Key::Escape);
    let answers = desktop.inputs(&connect);
    let last = answers.last();
    assert!(matches!(last, Some(Input::Secret(SecretAnswer::Cancel))), "{answers:?}");
}

#[test]
fn every_question_of_a_server_gets_its_own_field() {
    let questions = prompts(&[("Password:", false), ("Code:", true)]);
    let (mut desktop, connect) = asked(shared(), questions);
    assert!(desktop.shows("Look at your phone.") && !desktop.shows("Remember it"));
    desktop.type_text("first");
    desktop.press(Key::Enter);
    desktop.type_text("second");
    assert_eq!(desktop.value("Code:").as_deref(), Some("second"));
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &connect), [["first", "second"]]);

    // Also when it uses the same words twice, or none.
    for words in ["Password:", ""] {
        let questions = prompts(&[(words, false), (words, false)]);
        let (mut desktop, connect) = asked(shared(), questions);
        for answer in ["first", "second"] {
            desktop.type_text(answer);
            desktop.press(Key::Enter);
        }
        assert_eq!(given(&desktop, &connect), [["first", "second"]], "{words}");
    }
}

#[test]
fn answers_that_were_wiped_are_typed_again_from_the_first() {
    let away: [fn(&mut Desktop); 2] = [
        |desktop| {
            desktop.click("Settings");
            desktop.press_with(CTRL, Key::Tab);
        },
        lock_and_unlock,
    ];
    for leave in away {
        let (mut desktop, connect) =
            asked(shared().locked(), prompts(&[("One", false), ("Two", false)]));
        desktop.type_text("first");
        desktop.press(Key::Enter);
        assert!(desktop.is_focused("Two"));
        leave(&mut desktop);
        assert!(desktop.is_focused("One"));
        desktop.type_text("again");
        desktop.press(Key::Enter);
        desktop.type_text("second");
        desktop.press(Key::Enter);
        assert_eq!(given(&desktop, &connect), [["again", "second"]]);
    }
    // Nothing is wiped on the way to the other half of a split and back.
    let (mut desktop, connect) = asked(shared(), prompts(&[("One", false), ("Two", false)]));
    desktop.split();
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("first");
    desktop.press(Key::Enter);
    desktop.type_text("sec");
    desktop.press_with(CTRL, Key::Tab);
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("ond");
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &connect), [["first", "second"]]);
}

#[test]
fn the_half_in_front_is_the_one_with_the_keyboard() {
    let (mut desktop, left) = asked(shared(), prompts(&[("Left", false)]));
    desktop.split();
    let right = desktop.connects().pop().unwrap();
    // This one has nothing yet that could take the keyboard.
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("a");
    desktop.press_with(CTRL, Key::Tab);
    desktop.type_text("b");
    desktop.press(Key::Enter);
    let typed = desktop.value("Left").map(|it| it.chars().count());
    assert_eq!(typed, Some(1), "typed into the wrong half");

    // Tab leads through both halves, and to each of their fields.
    desktop.report(&right, Progress::Asked(prompts(&[("Right", false)])));
    assert!(desktop.is_focused("Right"));
    for (field, connect) in [("Left", &left), ("Right", &right)] {
        let mut steps = 0;
        while !desktop.is_focused(field) {
            desktop.press(Key::Tab);
            steps += 1;
            assert!(steps < 40, "Tab never gets to {field}");
        }
        desktop.press(Key::Enter);
        assert_eq!(given(&desktop, connect).len(), 1, "{field}");
        desktop.report(connect, Progress::Asked(prompts(&[(field, false)])));
    }
}

#[test]
fn a_field_that_is_scrolled_away_loses_the_keyboard_with_its_half() {
    let small = Options { size: vec2(720.0, 420.0), ..shared() };
    let questions = ["Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7", "Q8"].map(|it| (it, true));
    let (mut desktop, _) = asked(small, prompts(&questions));
    desktop.split();
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("a");
    desktop.window.hover_at(egui::pos2(150.0, 300.0));
    desktop.window.event(Input_::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    desktop.window.run_ok();
    let pane_top = desktop.window.get_all_by_label("Session menu").next().unwrap().rect().bottom();
    let field = desktop.window.get_by_role_and_label(egui::Role::TextInput, "Q1");
    assert!(field.rect().bottom() < pane_top, "it is out of sight");
    desktop.press_with(CTRL, Key::Tab);
    desktop.type_text("b");
    assert_eq!(desktop.value("Q1").as_deref(), Some("a"));
}

#[test]
fn a_menu_over_a_question_takes_escape_for_itself() {
    let (mut desktop, connect) = asked(shared(), password(None));
    desktop.type_text("typed");
    desktop.click("Session menu");
    assert!(desktop.shows("Larger text"));
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Larger text"));
    assert!(desktop.inputs(&connect).is_empty(), "the question is still there");
    assert!(desktop.is_focused("Password"));
}

#[test]
fn a_password_is_remembered_again_only_for_a_session_that_is_still_there() {
    let Question::Secret(request) = password(None) else { unreachable!() };
    let saved_before = Question::Secret(SecretRequest { remember: Some(true), ..request });
    let (mut desktop, connect) = asked(shared(), saved_before.clone());
    desktop.type_text("new");
    desktop.press(Key::Enter);
    let answer = desktop.inputs(&connect).pop();
    let Some(Input::Secret(SecretAnswer::Given { remember, .. })) = answer else {
        panic!("{answer:?}")
    };
    assert!(remember, "it was saved before");

    desktop.click("Sessions");
    desktop.focus_list();
    desktop.press(Key::Delete);
    desktop.click("Delete session");
    desktop.wait_until_saved("the end of web-a", |library| {
        library.sessions.iter().all(|session| session.fields.name != "web-a")
    });
    desktop.wait_until("it leaves the list", |window| {
        listed(window).iter().all(|name| name != "web-a")
    });
    desktop.press_with(CTRL, Key::Tab);
    desktop.report(&connect, Progress::Asked(saved_before));
    assert!(desktop.shows("Password for deploy@web-a.example"));
    assert!(!desktop.shows("Remember it"), "there is nothing to save it for");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("this session");
    assert!(desktop.shows("Split this session") && !desktop.shows("Edit this session"));
}

#[test]
fn a_question_says_when_it_is_about_a_jump_host() {
    let mut desktop = Desktop::new(shared());
    let library = desktop.saved();
    let gate = library.sessions.iter().find(|session| session.fields.name == "web-b").unwrap();
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    let Question::Trust(own) = offer(Standing::New) else { unreachable!() };
    let key = TrustedKey { host: gate.fields.host.clone(), ..own.key.clone() };
    let note = "This server is a jump host on the way to web-a.";
    desktop.report(&connect, Progress::Asked(Question::Trust(HostKeyOffer { key, ..own.clone() })));
    assert!(desktop.shows(note));
    desktop.report(&connect, Progress::Asked(Question::Trust(own)));
    assert!(!desktop.shows(note));

    let Question::Secret(own) = password(None) else { unreachable!() };
    let jump_host = Some(Box::new(gate.clone()));
    let about_gate = SecretRequest { jump_host, ..own.clone() };
    desktop.report(&connect, Progress::Asked(Question::Secret(about_gate)));
    assert!(desktop.shows(&format!("Password for {}", gate.fields.target())));
    assert!(desktop.shows("web-b is a jump host on the way to web-a."));
    assert!(desktop.shows("Remember it"));
    desktop.report(&connect, Progress::Asked(Question::Secret(own)));
    assert!(desktop.shows("Password for deploy@web-a.example"));
    assert!(!desktop.shows("is a jump host on the way"));

    // One security key can be for both, and then the same question comes twice.
    let jump_host = Some(gate.fields.name.clone());
    let touch = Question::Touch { key: "id_sk".to_owned(), jump_host };
    desktop.report(&connect, Progress::Asked(touch));
    assert!(desktop.shows("Touch your security key"));
    assert!(desktop.shows("web-b is a jump host on the way to web-a."));
}

#[test]
fn a_security_key_is_touched_or_given_up() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    let touch = || Question::Touch { key: "id_ed25519_sk".to_owned(), jump_host: None };
    let pin = |problem: Option<&str>| {
        let kind = SecretKind::Pin { key: "id_ed25519_sk".to_owned() };
        let problem = problem.map(str::to_owned);
        Question::Secret(SecretRequest { problem, ..SecretRequest::new(kind) })
    };
    // Both come at once from a device that has a PIN.
    let connection = connect.connection;
    desktop.mailbox.send(Event::Connection(connection, Progress::Asked(touch())));
    desktop.mailbox.send(Event::Connection(connection, Progress::Asked(pin(None))));
    desktop.window.run_ok();
    assert!(desktop.shows("PIN of the security key for id_ed25519_sk"));
    assert!(!desktop.shows("Remember it"));
    desktop.type_text("0000");
    desktop.press(Key::Enter);
    let given = desktop.inputs(&connect).pop();
    let Some(Input::Secret(SecretAnswer::Given { values, remember: false })) = given else {
        panic!("{given:?}")
    };
    assert_eq!(values[0].expose(), "0000");

    desktop.report(&connect, Progress::Asked(touch()));
    assert!(desktop.shows("Touch your security key"));
    desktop.report(&connect, Progress::Asked(pin(Some("That PIN is wrong."))));
    assert!(desktop.shows("That PIN is wrong."));
    assert_eq!(desktop.value("PIN").as_deref(), Some(""));
    desktop.type_text("1234");
    desktop.press(Key::Enter);
    desktop.report(&connect, Progress::Asked(touch()));
    desktop.report(&connect, Progress::Answered);
    assert!(desktop.shows("Connecting to web-a…"));

    // Giving up stops the connection, and with it the device.
    desktop.report(&connect, Progress::Asked(touch()));
    desktop.press(Key::Escape);
    assert!(desktop.shows("You canceled this connection."));
    desktop.inputs(&connect);
    assert_eq!(desktop.ended(), [connection]);
}

#[test]
fn keys_go_to_the_program_and_only_a_few_stay_with_the_window() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.inputs(&connect);
    desktop.type_text("ls é");
    desktop.press(Key::Enter);
    desktop.press(Key::Tab);
    desktop.press(Key::Escape);
    desktop.press(Key::ArrowUp);
    desktop.press(Key::F1);
    desktop.press_with(CTRL, Key::N);
    desktop.press_with(CTRL, Key::R);
    desktop.window.event(Input_::Copy);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "ls é\r\t\x1b\x1b[A\x1bOP\x0e\x12\x03");

    // AltGr types a character. Alt alone puts an escape in front of it.
    desktop.type_text("@");
    desktop.window.event_modifiers(Input_::Text("b".to_owned()), Modifiers::ALT);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "@\x1bb");

    // The picker takes the keyboard, and gives it back.
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web");
    desktop.press(Key::Escape);
    assert_eq!(desktop.typed(&connect), "");
    assert!(!desktop.shows("Search sessions"), "one Escape closes it, whatever was typed");
    desktop.type_text("x");
    assert_eq!(desktop.typed(&connect), "x");

    // Nothing is sent while there is nobody to read it.
    desktop.report(&connect, Progress::Ended(None));
    desktop.type_text("late");
    assert_eq!(desktop.typed(&connect), "");
}

#[test]
fn r_connects_again_only_after_the_end() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "$ make\r\ndone\r\n");
    desktop.press(Key::R);
    desktop.type_text("r");
    assert_eq!((desktop.connects().len(), desktop.typed(&connect).as_str()), (1, "r"));

    desktop.report(&connect, Progress::Ended(Some("The server stopped answering.".to_owned())));
    assert!(desktop.shows("The server stopped answering."));
    assert!(desktop.terminals("web-a")[0].contains("done"), "the output stays readable");
    desktop.press(Key::R);
    assert_eq!(desktop.connects().len(), 2);
    let again = desktop.connects().pop().unwrap();
    assert!(again.connection != connect.connection);

    // The first attempt has nothing to say any more.
    desktop.report(&connect, Progress::Opened);
    desktop.report(&connect, Progress::Failed("too late".to_owned()));
    assert!(desktop.shows("Connecting to web-a") && !desktop.shows("too late"));
    desktop.report(&again, Progress::Opened);
    desktop.print(&again, "second shell");
    let text = &desktop.terminals("web-a")[0];
    assert!(text.contains("$ make\ndone\n") && text.ends_with("second shell"), "{text}");
}

#[test]
fn what_to_do_after_the_end_is_not_cut_off() {
    let small = Vec2::new(720.0, 480.0);
    for (size, reason) in [
        (Options::default().size, "The server stopped answering.".to_owned()),
        (small, "The server closed the connection and gave a long reason. ".repeat(4)),
    ] {
        let mut desktop = Desktop::new(Options { size, ..shared() });
        let connect = desktop.open("web-a");
        desktop.print(&connect, "$ make\r\ndone\r\n");
        desktop.report(&connect, Progress::Ended(Some(reason)));
        for button in ["Connect again", "Edit session"] {
            let place = desktop.place(button);
            assert!(place.bottom() <= size.y, "{button} is at {place} in a window of {size}");
        }
        desktop.click("Connect again");
        assert_eq!(desktop.connects().len(), 2);
    }
}

#[test]
fn keys_for_the_session_menu_do_not_reach_the_program() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    assert!(!desktop.shows("Search the output"), "there is nothing to search yet");
    desktop.print(&connect, "$ ");
    assert!(desktop.shows("Search the output"));

    desktop.click("Session menu");
    for key in [Key::ArrowDown, Key::ArrowDown, Key::ArrowUp, Key::Escape] {
        desktop.press(key);
    }
    assert!(!desktop.shows("Larger text"), "Escape closes the menu");
    assert_eq!(desktop.typed(&connect), "");
    desktop.type_text("ls");
    assert_eq!(desktop.typed(&connect), "ls", "the terminal has the keyboard again");
}

#[test]
fn canceling_a_connection_stops_it_and_keeps_its_tab() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.click("Cancel");
    assert!(desktop.shows("You canceled this connection."));
    desktop.wait_until("it stops", |_| true);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(desktop.ended(), [connect.connection]);
    desktop.report(&connect, Progress::Opened);
    assert!(desktop.shows("You canceled this connection."), "it cannot open any more");
    desktop.click("Connect again");
    assert_eq!(desktop.connects().len(), 2);
}

#[test]
fn a_question_about_a_paste_stays_with_the_terminal() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let mut child = desktop.detach("web-a");
    child.step();
    child.send(Input_::Paste("first\nsecond".into()));
    for _ in 0..3 {
        child.step();
    }
    assert!(child.paints("Paste 2 lines"));
    desktop.window.run_ok();
    assert!(!desktop.shows("Paste 2 lines"));
    assert_eq!(desktop.typed(&connect), "");
    child.close();
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    desktop.click("Paste");
    assert_eq!(desktop.typed(&connect), "first\rsecond");
}

#[test]
fn several_lines_are_pasted_only_into_the_connection_they_were_meant_for() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.inputs(&connect);
    let paste = |desktop: &mut Desktop, text: &str| {
        desktop.window.event(Input_::Paste(text.to_owned()));
        desktop.window.run_ok();
    };
    paste(&mut desktop, "one line");
    assert_eq!(desktop.typed(&connect), "one line", "a single line does not ask");

    paste(&mut desktop, "first\nsecond\n");
    assert!(desktop.shows("Paste 2 lines into web-a?") && desktop.shows("second"));
    desktop.type_text("x");
    assert_eq!(desktop.typed(&connect), "", "nothing goes past the question");
    desktop.click("Paste");
    assert_eq!(desktop.typed(&connect), "first\rsecond\r");
    desktop.type_text("y");
    assert_eq!(desktop.typed(&connect), "y", "the terminal has the keyboard again");

    paste(&mut desktop, "first\nsecond\n");
    desktop.report(&connect, Progress::Ended(None));
    assert!(!desktop.shows("Paste 2 lines"), "that connection is gone");
    desktop.press(Key::R);
    let again = desktop.connects().pop().unwrap();
    desktop.report(&again, Progress::Opened);
    assert!(!desktop.shows("Paste 2 lines"));
    assert_eq!(desktop.typed(&again), "");

    // A program that knows about pastes is told where it starts and ends.
    desktop.print(&again, "\x1b[?2004h");
    paste(&mut desktop, "safe\x1b[201~text");
    assert_eq!(desktop.typed(&again), "\x1b[200~safe[201~text\x1b[201~");
}

#[test]
fn a_split_has_two_connections_and_one_keyboard() {
    let mut desktop = Desktop::new(shared());
    let left = desktop.open("web-a");
    let wide = left.terminal.lock().size();
    desktop.split();
    let right = desktop.connects().pop().unwrap();
    assert_eq!(right.target.session.id, left.target.session.id);
    assert!(right.connection != left.connection);
    desktop.report(&right, Progress::Opened);
    let half = left.terminal.lock().size();
    assert!(half.columns * 2 <= wide.columns && half.lines == wide.lines, "{half:?}");
    assert_eq!(right.terminal.lock().size().lines, wide.lines);
    desktop.print(&left, "on the left");
    desktop.print(&right, "on the right");
    assert_eq!(desktop.terminals("web-a"), ["on the left", "on the right"]);
    assert!(desktop.shows("Split"));

    desktop.inputs(&left);
    desktop.type_text("r");
    assert_eq!((desktop.typed(&left).as_str(), desktop.typed(&right).as_str()), ("", "r"));
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("l");
    assert_eq!((desktop.typed(&left).as_str(), desktop.typed(&right).as_str()), ("l", ""));

    // Only the half in front closes, and the other one takes its place.
    desktop.press_with(CTRL, Key::W);
    assert_eq!(desktop.terminals("web-a"), ["on the right"]);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(desktop.ended(), [left.connection]);
    desktop.type_text("still here");
    assert_eq!(desktop.typed(&right), "still here");
    assert_eq!(right.terminal.lock().size(), wide);
    desktop.split();
    let third = desktop.connects().pop().unwrap();
    desktop.report(&third, Progress::Opened);
    assert_eq!(desktop.terminals("web-a").len(), 2, "it can be split again");
    desktop.press_with(CTRL, Key::W);
    desktop.press_with(CTRL, Key::W);
    assert_eq!(desktop.selected().as_deref(), Some("web-a"), "back to the list");
}

#[test]
fn the_wheel_scrolls_the_terminal_under_it_without_taking_the_keyboard() {
    let mut desktop = Desktop::new(shared());
    let left = desktop.open("web-a");
    desktop.split();
    let right = desktop.connects().pop().unwrap();
    desktop.report(&right, Progress::Opened);
    for connect in [&left, &right] {
        desktop.print(connect, &"line\r\n".repeat(100));
    }
    let at = desktop.place("Terminal, web-a").center();
    desktop.window.hover_at(at);
    desktop.window.event(Input_::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    desktop.window.run_ok();
    assert!(left.terminal.lock().scroll_position().0 > 0);
    assert_eq!(right.terminal.lock().scroll_position().0, 0);
    desktop.type_text("right");
    assert_eq!(desktop.typed(&left), "");
    assert_eq!(desktop.typed(&right), "right");
}

#[test]
fn dragging_a_tab_over_a_program_that_tracks_the_mouse_stays_here() {
    let mut desktop = Desktop::new(shared());
    desktop.open("web-b");
    let shell = desktop.open("web-a");
    desktop.print(&shell, "\x1b[?1003h\x1b[?1006h");
    let from = desktop.place("web-b, Open").center();
    let to = desktop.place("Terminal, web-a").center();
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.inputs(&shell);
    desktop.window.hover_at(to);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&shell), "");
    desktop.window.drop_at(to);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&shell), "");
}

#[test]
fn output_out_of_sight_is_kept_and_counted() {
    let mut desktop = Desktop::new(shared());
    let a = desktop.open("web-a");
    let b = desktop.open("web-b");
    desktop.print(&b, "seen");
    desktop.print(&a, "unseen");
    let tab = |desktop: &Desktop, name: &str| {
        let mut tabs = desktop.window.query_all_by_role(egui::Role::Tab);
        let label = |tab: egui_kittest::Node| tab.accesskit_node().label().unwrap_or_default();
        tabs.find_map(|tab| Some(label(tab)).filter(|it| it.starts_with(name))).unwrap()
    };
    assert!(tab(&desktop, "web-a").ends_with("new output"));
    assert!(!tab(&desktop, "web-b").ends_with("new output"));
    for page in ["Sessions", "Settings"] {
        desktop.click(page);
        desktop.print(&b, page);
    }
    assert!(tab(&desktop, "web-b").ends_with("new output"));
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web-b");
    desktop.press(Key::Enter);
    assert_eq!(desktop.terminals("web-b"), ["seenSessionsSettings"]);
    assert!(!tab(&desktop, "web-b").ends_with("new output"));
    assert_eq!(desktop.connects().len(), 2, "going to a tab does not connect again");
}

#[test]
fn the_grid_follows_the_window_the_zoom_and_the_scale() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.inputs(&connect);
    let size = |desktop: &mut Desktop| {
        let resized = resizes(desktop, &connect);
        (connect.terminal.lock().size(), resized)
    };
    let (first, _) = size(&mut desktop);
    desktop.window.run_steps(3);
    assert_eq!(size(&mut desktop), (first, 0), "nothing changed, so nothing is sent");

    desktop.window.set_size(Vec2::new(1440.0, 900.0));
    desktop.window.run_ok();
    let (large, sent) = size(&mut desktop);
    assert!(large.columns > first.columns && large.lines > first.lines && sent == 1);

    for _ in 0..3 {
        desktop.press_with(CTRL, Key::Plus);
    }
    let (zoomed, sent) = size(&mut desktop);
    assert!(zoomed.columns < large.columns && zoomed.lines < large.lines && sent == 3);
    desktop.press_with(CTRL, Key::Num0);
    assert_eq!(size(&mut desktop), (large, 1));

    let terminal = desktop.window.get_by_role(egui::Role::Terminal).rect();
    desktop.window.hover_at(terminal.center());
    let wheel = |lines: f32, modifiers| Input_::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, lines),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers,
    };
    desktop.window.event_modifiers(wheel(-1.0, CTRL), CTRL);
    desktop.window.run_ok();
    let (smaller, _) = size(&mut desktop);
    assert!(smaller.columns > large.columns, "Ctrl and the wheel zoom");

    // Too small for a grid. The program keeps the last real one.
    desktop.window.set_size(Vec2::new(60.0, 60.0));
    desktop.window.run_ok();
    assert_eq!(size(&mut desktop).0, smaller);

    desktop.window.set_size(Vec2::new(1440.0, 900.0));
    desktop.click("Settings");
    desktop.inputs(&connect);
    desktop.click("Text size");
    desktop.click("18");
    desktop.wait_until_saved("the text size", |it| it.settings.terminal_font_size == 18.0);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let (larger, sent) = size(&mut desktop);
    assert!(larger.columns < large.columns && sent == 1, "{larger:?}, sent {sent} times");

    let mut desktop = Desktop::new(Options { scale: 1.5, ..shared() });
    let GridSize { columns, lines } = desktop.open("web-a").terminal.lock().size();
    let close = columns.abs_diff(first.columns) < 12 && lines.abs_diff(first.lines) < 4;
    assert!(close, "{columns}x{lines} is not close to {first:?}");
}

/// A computer with one more font for terminals. egui brings it along.
fn with_hack(wanted: &str) -> Found {
    let hack = (*egui::FontDefinitions::default().font_data["Hack"]).clone();
    let is_wanted = wanted == "Hack";
    Found {
        names: vec!["Hack".to_owned()],
        wanted: is_wanted.then(|| [hack.clone(), hack]),
        symbols: None,
    }
}

#[test]
fn another_font_reaches_a_terminal_that_is_open() {
    let mut desktop = Desktop::new(Options { find_fonts: with_hack, ..shared() });
    let connect = desktop.open("web-a");
    let before = connect.terminal.lock().size();
    desktop.inputs(&connect);
    desktop.click("Settings");
    desktop.click("Font");
    // The search for fonts may still be going on.
    desktop.wait_for("Hack");
    desktop.click("Hack");
    desktop.wait_until_saved("the font", |library| library.settings.terminal_font == "Hack");
    desktop.press_with(CTRL, Key::Tab);
    desktop
        .wait_until("its lines are lower", |_| connect.terminal.lock().size().lines > before.lines);
    assert_eq!(resizes(&desktop, &connect), 1, "the program hears of the new size once");

    // The search for a font that was chosen before that one took longer.
    let after = connect.terminal.lock().size();
    desktop.deliver(Event::Fonts("Consolas".to_owned(), Found::default()));
    assert_eq!(connect.terminal.lock().size(), after);
    desktop.click("Settings");
    assert!(!desktop.shows("is not installed"));
}

#[test]
fn a_font_that_is_not_here_stays_the_choice_until_someone_makes_another() {
    let wants_hack = |store: &mut Store| {
        let mut settings = store.load().unwrap().settings;
        settings.terminal_font = "Hack".to_owned();
        store.save_settings(&settings).unwrap();
    };
    let mut desktop = Desktop::new(Options { prepare: Box::new(wants_hack), ..shared() });
    desktop.click("Settings");
    desktop.wait_for("Hack is not installed");
    desktop.click("Font");
    desktop.click("Hack");
    assert!(desktop.shows("Hack is not installed"));

    let mut desktop = desktop.restart_with(Options { find_fonts: with_hack, ..shared() });
    desktop.click("Settings");
    desktop.wait_gone("Hack is not installed");
    assert_eq!(desktop.saved().settings.terminal_font, "Hack");

    let mut desktop = desktop.restart();
    desktop.click("Settings");
    desktop.wait_for("Hack is not installed");
    desktop.click("Font");
    desktop.click("Geist Mono");
    desktop.wait_gone("is not installed");
    desktop.wait_until_saved("the font", |library| library.settings.terminal_font == "Geist Mono");
}

#[test]
fn a_full_screen_program_fills_the_pane_after_a_resize() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.window.set_size(Vec2::new(1440.0, 900.0));
    desktop.window.run_ok();
    let GridSize { columns, lines } = connect.terminal.lock().size();
    // What an editor does when it hears about its new size.
    let mut screen = "\x1b[?1049h\x1b[2J".to_owned();
    for line in 1..=lines {
        screen += &format!("\x1b[{line};1H{line:03}{}", "~".repeat(usize::from(columns) - 3));
    }
    desktop.print(&connect, &screen);
    let text = desktop.terminals("web-a").remove(0);
    assert_eq!(text.lines().count(), usize::from(lines));
    assert!(text.lines().all(|line| line.chars().count() == usize::from(columns)));
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let bar = desktop.window.get_by_label("Show charts").rect();
    assert!(pane.width() >= 1430.0 && bar.top() - pane.bottom() <= 5.0, "{pane:?} {bar:?}");
}

#[test]
fn searching_the_output_moves_between_matches() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let lines: String = (0..200).map(|line| format!("entry {line}\r\n")).collect();
    desktop.print(&connect, &lines);
    desktop.inputs(&connect);
    desktop.press_with(CTRL_SHIFT, Key::F);
    desktop.type_text("Entry 1");
    assert!(desktop.terminals("web-a")[0].contains("entry 199"));
    for _ in 0..70 {
        desktop.press(Key::Enter);
    }
    assert!(desktop.terminals("web-a")[0].contains("entry 129"), "further up");
    desktop.press_with(Modifiers::SHIFT, Key::Enter);
    assert!(desktop.terminals("web-a")[0].contains("entry 130"));
    desktop.replace("Search the output", "nowhere");
    assert!(desktop.shows("No matches"));
    assert_eq!(desktop.typed(&connect), "", "the program hears nothing of it");
    desktop.replace("Search the output", "entry 12");
    desktop.strike(Modifiers::NONE, Key::Enter);
    assert_eq!(desktop.copied(), None, "a match is not a selection");

    desktop.press(Key::Escape);
    assert!(!desktop.shows("No matches"));
    desktop.type_text("q");
    assert_eq!(desktop.typed(&connect), "q");
    assert!(desktop.terminals("web-a")[0].contains("entry 199"), "typing shows the latest");
}

#[test]
fn selected_text_is_copied_once_and_the_right_button_pastes() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "alpha beta gamma\r\n");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    desktop.drag(at(6.1), at(9.9));
    assert_eq!(desktop.copied().as_deref(), Some("beta"));

    // Ctrl+C copies what is selected. Without a selection it interrupts.
    desktop.inputs(&connect);
    desktop.window.event(Input_::Copy);
    assert_eq!(desktop.copied().as_deref(), Some("beta"));
    assert_eq!(desktop.typed(&connect), "");
    desktop.window.event(Input_::Copy);
    assert_eq!(desktop.copied(), None);
    assert_eq!(desktop.typed(&connect), "\x03");

    for (clicks, expected) in [(1, None), (2, Some("beta")), (3, Some("alpha beta gamma\n"))] {
        desktop.click_at(at(7.5), clicks);
        assert_eq!(desktop.copied().as_deref(), expected, "{clicks} clicks");
    }

    // Output cannot reach the clipboard.
    desktop.print(&connect, "\x1b]52;c;c3ludGhldGlj\x07");
    assert_eq!(desktop.copied(), None);
}

#[test]
fn a_mac_copies_with_command_and_types_with_option() {
    let mut desktop = Desktop::new(Options { os: OperatingSystem::Mac, ..shared() });
    let connect = desktop.open("web-a");
    desktop.print(&connect, "alpha beta gamma\r\n");
    desktop.inputs(&connect);

    // Nothing is selected, and the program hears nothing of the Command key.
    for event in [Input_::Copy, Input_::Cut] {
        desktop.window.event(event);
    }
    desktop.window.run_ok();
    assert_eq!((desktop.copied(), desktop.typed(&connect)), (None, String::new()));
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    desktop.drag(at(6.1), at(9.9));
    desktop.window.event(Input_::Copy);
    assert_eq!(desktop.copied().as_deref(), Some("beta"));

    desktop.press_with(Modifiers::CTRL, Key::C);
    assert_eq!(desktop.typed(&connect), "\x03");
    // Many keyboards for a Mac have the @ there.
    desktop.window.event_modifiers(Input_::Text("@".to_owned()), Modifiers::ALT);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "@");
}

#[test]
fn every_usual_way_to_copy_and_paste_works() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "alpha beta gamma\r\n");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    desktop.inputs(&connect);

    for (modifiers, key) in [(CTRL_SHIFT, Key::C), (CTRL, Key::Insert)] {
        desktop.drag(at(6.1), at(9.9));
        assert_eq!(desktop.settled().as_deref(), Some("beta"), "for the middle button");
        desktop.strike(modifiers, key);
        assert_eq!(desktop.copied().as_deref(), Some("beta"), "{key:?}");
        desktop.click_at(at(1.0), 1);
        desktop.window.run_ok();
        desktop.strike(modifiers, key);
        assert_eq!(desktop.copied(), None, "{key:?} without a selection");
        assert_eq!(desktop.typed(&connect), "", "it interrupts nothing");
    }

    for (modifiers, key) in [(CTRL_SHIFT, Key::V), (Modifiers::SHIFT, Key::Insert)] {
        desktop.strike(modifiers, key);
        assert!(desktop.reads_clipboard("pasted"), "{key:?}");
        assert_eq!(desktop.typed(&connect), "pasted");
    }
    let click = |button, pressed| Input_::PointerButton {
        pos: at(1.0),
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for pressed in [true, false] {
        desktop.window.event(click(egui::PointerButton::Secondary, pressed));
    }
    assert!(desktop.reads_clipboard("pasted"));
    assert_eq!(desktop.typed(&connect), "pasted");

    // egui brings the text of the middle button along, and only on Linux.
    let middle = |desktop: &mut Desktop, text: &str| {
        desktop.window.event(click(egui::PointerButton::Middle, true));
        desktop.window.event(Input_::MiddleClickPaste { pos: at(1.0), text: text.to_owned() });
        desktop.window.event(click(egui::PointerButton::Middle, false));
        desktop.window.run_ok();
    };
    middle(&mut desktop, "selected");
    assert_eq!(desktop.typed(&connect), "selected");
    middle(&mut desktop, "one\ntwo\n");
    assert!(desktop.shows("Paste 2 lines into web-a?"));
    desktop.press(Key::Escape);
    assert_eq!(desktop.typed(&connect), "", "Escape pastes nothing");
    desktop.type_text("x");
    assert_eq!(desktop.typed(&connect), "x");

    // A program that uses the mouse gets the button instead.
    desktop.print(&connect, "\x1b[?1000h\x1b[?1006h");
    middle(&mut desktop, "selected");
    let typed = desktop.typed(&connect);
    assert!(typed.starts_with("\x1b[<1;") && !typed.contains("selected"), "{typed:?}");
}

#[test]
fn the_right_button_pastes_even_in_a_program_that_uses_the_mouse() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1002h\x1b[?1006h\x1b[?2004h");
    desktop.inputs(&connect);
    desktop.window.get_by_role(egui::Role::Terminal).click_secondary();
    let read = desktop.reads_clipboard("first\nsecond");
    assert_eq!(desktop.typed(&connect), "", "the program hears nothing of the click");
    assert!(read && desktop.shows("Paste 2 lines into web-a?"));
    desktop.click("Paste");
    assert_eq!(desktop.typed(&connect), "\x1b[200~first\rsecond\x1b[201~");
}

fn right_button(pos: egui::Pos2, pressed: bool, modifiers: Modifiers) -> Input_ {
    Input_::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers }
}

#[test]
fn the_right_button_stays_where_it_was_pressed() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let at = pane.left_top() + vec2(14.0, 16.0);
    desktop.inputs(&connect);

    // Change the mode between two frames, while this still counts as a click.
    desktop.window.event(right_button(at, true, CTRL));
    desktop.window.step();
    connect.terminal.lock().feed(b"\x1b[?1000h\x1b[?1006h");
    desktop.window.event(right_button(at, false, CTRL));
    assert!(desktop.reads_clipboard("local"));
    assert_eq!(desktop.typed(&connect), "local");

    // Letting go of Ctrl does not take the button back.
    desktop.window.event(right_button(at, true, CTRL));
    desktop.window.event(right_button(at, false, Modifiers::NONE));
    assert!(!desktop.reads_clipboard("local"));
    assert_eq!(desktop.typed(&connect), "\x1b[<2;1;1M\x1b[<2;1;1m");

    desktop.window.event(right_button(at, true, CTRL));
    desktop.window.step();
    assert_eq!(desktop.typed(&connect), "\x1b[<2;1;1M");
    connect.terminal.lock().feed(b"\x1b[?1000l\x1b[?1006l");
    desktop.window.event(right_button(at, false, Modifiers::NONE));
    assert!(!desktop.reads_clipboard("local"));
    assert_eq!(desktop.typed(&connect), "", "the shell would take the release for typed text");
}

#[test]
fn a_drag_with_the_right_button_stays_here_even_in_mouse_motion_mode() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1003h\x1b[?1006h");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let from = pane.left_top() + vec2(14.0, 16.0);
    desktop.window.hover_at(from);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[<35;1;1M");

    desktop.window.event(right_button(from, true, Modifiers::NONE));
    desktop.window.hover_at(pane.center());
    desktop.window.event(right_button(pane.center(), false, CTRL));
    assert!(!desktop.reads_clipboard("local"));
    assert_eq!(desktop.typed(&connect), "");
}

#[test]
fn on_a_mac_ctrl_with_the_left_button_is_still_a_left_click() {
    let mut desktop = Desktop::new(Options { os: OperatingSystem::Mac, ..shared() });
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1000h\x1b[?1006h");
    desktop.inputs(&connect);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let pos = pane.left_top() + vec2(14.0, 16.0);
    let modifiers = Modifiers::CTRL;
    for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
        for pressed in [true, false] {
            desktop.window.event(Input_::PointerButton { pos, button, pressed, modifiers });
        }
    }
    assert!(!desktop.reads_clipboard("local"));
    assert_eq!(desktop.typed(&connect), "\x1b[<16;1;1M\x1b[<16;1;1m\x1b[<2;1;1M\x1b[<2;1;1m");
}

#[test]
fn a_program_that_uses_the_mouse_gets_it_unless_shift_is_down() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1000h\x1b[?1006hmenu");
    desktop.inputs(&connect);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let at = pane.left_top() + vec2(14.0, 16.0);
    desktop.window.drag_at(at);
    desktop.window.drop_at(at);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[<0;1;1M\x1b[<0;1;1m");

    desktop.window.drag_at(at);
    desktop.window.step();
    assert_eq!(desktop.typed(&connect), "\x1b[<0;1;1M");
    connect.terminal.lock().feed(b"\x1b[?1000l");
    desktop.window.drop_at(at);
    assert!(!desktop.reads_clipboard("local"));
    assert_eq!(desktop.typed(&connect), "", "the program stopped asking for the mouse");
}

#[test]
fn a_program_hears_of_a_drag_until_the_button_is_up() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1002h\x1b[?1006h");
    desktop.inputs(&connect);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    let left = |pos, pressed, modifiers| Input_::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    };
    desktop.window.hover_at(at(1.5));
    desktop.window.event(left(at(1.5), true, Modifiers::NONE));
    desktop.window.hover_at(at(4.5));
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[<0;2;1M\x1b[<32;5;1M");
    // Outside of the pane it goes on at the edge.
    desktop.window.hover_at(pane.left_top() - vec2(5.0, 5.0));
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[<32;1;1M");
    // Shift comes too late to take the mouse back.
    desktop.hold(Modifiers::SHIFT);
    desktop.window.event(left(at(2.5), false, Modifiers::SHIFT));
    desktop.window.run_ok();
    let released = desktop.typed(&connect);
    assert!(released.ends_with("\x1b[<4;3;1m"), "{released:?}");

    // The other way round, it never heard of the button.
    desktop.window.event(left(at(2.5), true, Modifiers::SHIFT));
    desktop.window.run_ok();
    desktop.hold(Modifiers::NONE);
    desktop.window.event(left(at(2.5), false, Modifiers::NONE));
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "");
}

#[test]
fn tab_leads_to_the_buttons_once_no_program_uses_it() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "output");
    desktop.inputs(&connect);
    desktop.press(Key::Tab);
    assert_eq!(desktop.typed(&connect), "\t");
    desktop.report(&connect, Progress::Ended(None));
    let mut stops = HashSet::new();
    for _ in 0..12 {
        desktop.press(Key::Tab);
        let focused = desktop.window.query_all(By::new().predicate(|node| node.is_focused()));
        stops.extend(focused.filter_map(|node| node.accesskit_node().label()));
    }
    assert!(stops.contains("Connect again") && stops.contains("Edit session"), "{stops:?}");
}

#[test]
fn a_program_can_ask_whether_anyone_is_looking() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1004h");
    desktop.inputs(&connect);
    desktop.click("Sessions");
    assert_eq!(desktop.typed(&connect), "\x1b[O");
    desktop.press_with(CTRL, Key::Tab);
    assert_eq!(desktop.typed(&connect), "\x1b[I");
}

#[test]
fn editing_from_a_session_does_not_drop_another_unsaved_form() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.click("Sessions");
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("half-finished");
    desktop.press_with(CTRL, Key::Tab);
    desktop.click("Session menu");
    desktop.click("Edit session");
    assert_eq!(desktop.value("Name").as_deref(), Some("half-finished"));
    assert!(desktop.shows("Discard"));
    desktop.click("Discard");
    assert_eq!(desktop.connects().len(), 1);
    desktop.press_with(CTRL, Key::Tab);
    desktop.type_text("x");
    assert_eq!(desktop.typed(&connect).trim_start_matches('\r'), "x");
}

#[test]
fn known_hosts_are_imported_listed_and_forgotten() {
    let mut desktop = Desktop::new(shared());
    let line = key(1).public_key().to_openssh().unwrap();
    let other = key(2).public_key().to_openssh().unwrap();
    let revoked = key(3).public_key().to_openssh().unwrap();
    let file = desktop.home().join("known_hosts");
    let text = format!(
        "one.example {line}\n[two.example]:2222 {line}\n*.example {line}\n@revoked x {revoked}\n"
    );
    std::fs::write(&file, &text).unwrap();
    desktop.click("Settings");
    desktop.deliver(Event::Picked(Pick::KnownHosts, Some(file.clone())));
    // This comes first, and is gone again when a slow disk has saved the rest.
    desktop.wait_for("Skipped 2 lines. Line 3:");
    desktop.wait_for("Imported 2 known hosts.");
    assert!(desktop.shows("one.example") && desktop.shows("two.example:2222"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "the file is left alone");

    // Another key for an address that has one does not replace it.
    std::fs::write(&file, format!("one.example {other}\n")).unwrap();
    desktop.deliver(Event::Picked(Pick::KnownHosts, Some(file)));
    desktop.wait_for("1 address kept the key you already trust");
    desktop.click("Forget one.example:22");
    desktop.wait_until("it is gone", |window| {
        window.query_by_label("Forget one.example:22").is_none()
    });
    assert_eq!(desktop.saved().known_hosts.len(), 1);
}

#[test]
fn remembered_passwords_are_kept_for_the_next_time() {
    let server = Server::start(server::Options::default());
    let mut desktop = Desktop::new(profile_for(&server));
    desktop.type_text("build");
    desktop.press(Key::Enter);
    desktop.wait_for("Is this really");
    desktop.click("Trust and connect");
    desktop.wait_for("Password for");
    desktop.type_text(PASSWORD);
    desktop.click("Remember it on this computer");
    desktop.click("Continue");
    desktop.wait_until("it is connected", |window| {
        window.query_by_role(egui::Role::Terminal).is_some()
    });
    let saved =
        desktop.wait_until_saved("the password", |library| !stored_secrets(library).is_empty());
    let build = saved.sessions.iter().find(|it| it.fields.name == "build").unwrap();
    assert_eq!(stored_secrets(&saved), [SecretOwner::SessionPassword(build.id.clone())]);
    desktop.press_with(CTRL, Key::W);
    desktop.wait_until_idle();
}

/// Opens the profile of `web-a`, changes one field and goes back to its tab.
fn edit_in_front(desktop: &mut Desktop, label: &str, value: &str) {
    desktop.click("Session menu");
    desktop.click("Edit session");
    desktop.replace(label, value);
    desktop.press_with(CTRL, Key::S);
    desktop.wait_gone("Save & connect");
    desktop.press_with(CTRL, Key::Tab);
}

#[test]
fn an_edit_does_not_change_where_an_open_tab_leads() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    edit_in_front(&mut desktop, "Host", "elsewhere.example");
    // Beside it goes the same server, not the new one.
    desktop.split();
    let beside = desktop.connects().pop().unwrap();
    assert_eq!(beside.target.session.fields.host, "web-a.example");
    desktop.report(&beside, Progress::Asked(password(None)));
    assert!(desktop.shows("Password for deploy@web-a.example"));
    assert!(!desktop.shows("Remember it"), "it is not the password of the session any more");
    desktop.click("Cancel");

    // Connecting to the session means the new address, and the list says so.
    desktop.click("Sessions");
    desktop.right_click("web-a");
    assert!(desktop.shows("Connect") && !desktop.shows("Go to session"));
    desktop.press(Key::Escape);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let new = desktop.connects().pop().unwrap();
    assert_eq!(new.target.session.fields.host, "elsewhere.example");
    desktop.report(&new, Progress::Asked(password(None)));
    assert!(desktop.shows("Remember it"));
    assert!(!desktop.ended().contains(&connect.connection), "the open one goes on");
    desktop.click("Sessions");
    desktop.right_click("web-a");
    assert!(desktop.shows("Go to session"));
}

#[test]
fn a_question_gets_the_keyboard_whenever_it_is_in_front() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    // It comes up behind the picker, and later returns from another screen.
    desktop.press_with(CTRL, Key::K);
    desktop.report(&connect, Progress::Asked(password(None)));
    desktop.type_text("web");
    assert_eq!(desktop.value("Password").as_deref(), Some(""));
    desktop.press(Key::Escape);
    assert!(desktop.is_focused("Password"));
    desktop.click("Settings");
    desktop.press_with(CTRL, Key::Tab);
    desktop.type_text("typed");
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &connect), [["typed"]]);

    // Two at once: the half in front has it.
    desktop.report(&connect, Progress::Asked(password(None)));
    desktop.split();
    let right = desktop.connects().pop().unwrap();
    desktop.report(&right, Progress::Asked(password(None)));
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("left");
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &connect), [["left"]]);
    assert!(given(&desktop, &right).is_empty());
    desktop.press_with(CTRL, Key::Tab);
    desktop.type_text("right");
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &right), [["right"]]);

    // Searching the output of the last connection goes on.
    desktop.report(&right, Progress::Opened);
    desktop.print(&right, "error 1");
    desktop.report(&right, Progress::Ended(None));
    desktop.press(Key::R);
    let again = desktop.connects().pop().unwrap();
    desktop.click("Search the output");
    desktop.type_text("error");
    desktop.report(&again, Progress::Asked(password(None)));
    desktop.type_text(" 1");
    assert_eq!(desktop.value("Search the output").as_deref(), Some("error 1"));
    desktop.press(Key::Enter);
    assert!(given(&desktop, &again).is_empty());
    desktop.press(Key::Escape);
    assert!(desktop.is_focused("Password"));
}

#[test]
fn an_enter_that_is_held_down_does_not_answer_the_next_question() {
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(password(None)));
    desktop.type_text("typed");
    desktop.inputs(&connect);
    desktop.window.key_down(Key::Enter);
    desktop.window.run_ok();
    assert_eq!(desktop.inputs(&connect).len(), 1);

    let question = prompts(&[("Press Enter when you approved it", true)]);
    desktop.report(&connect, Progress::Asked(question));
    desktop.window.key_down(Key::Enter);
    desktop.window.run_ok();
    assert!(desktop.inputs(&connect).is_empty());
    desktop.window.key_up(Key::Enter);
    desktop.press(Key::Enter);
    assert_eq!(desktop.inputs(&connect).len(), 1, "it can stay empty");

    // It does not press a button either, such as the one that refuses a server.
    let mut desktop = Desktop::new(shared());
    desktop.type_text("web-a");
    desktop.window.key_down(Key::Enter);
    desktop.window.run_ok();
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(offer(Standing::New)));
    desktop.inputs(&connect);
    desktop.window.key_down(Key::Enter);
    desktop.window.run_ok();
    assert!(desktop.inputs(&connect).is_empty());
    desktop.window.key_up(Key::Enter);
    desktop.press(Key::Enter);
    let answer = desktop.inputs(&connect).pop();
    assert!(matches!(answer, Some(Input::Trust(false))), "{answer:?}");
}

#[test]
fn a_secret_someone_looked_at_is_masked_again() {
    let mut desktop = Desktop::unlocked(shared());
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(password(None)));
    let look = |desktop: &mut Desktop| {
        desktop.fill("Password", "typed");
        desktop.click("Show password");
        assert!(desktop.is_readable("Password"));
    };
    look(&mut desktop);
    desktop.look_elsewhere();
    assert!(!desktop.is_readable("Password"));
    assert_eq!(desktop.value("Password").map(|it| it.chars().count()), Some(5), "but it stays");

    look(&mut desktop);
    desktop.report(&connect, Progress::Asked(password(Some("Wrong."))));
    assert!(!desktop.is_readable("Password"), "another question");
    look(&mut desktop);
    desktop.click("Settings");
    desktop.press_with(CTRL, Key::Tab);
    assert!(!desktop.is_readable("Password"), "another screen");
    look(&mut desktop);
    lock_and_unlock(&mut desktop);
    assert!(!desktop.is_readable("Password"), "a lock");

    let kind = SecretKind::PrivateKey { credential: "deploy".to_owned() };
    let request = SecretRequest::new(kind);
    desktop.report(&connect, Progress::Asked(Question::Secret(request)));
    desktop.fill("Private key", "typed");
    desktop.click("Show the key");
    assert!(desktop.shows("Hide the key"));
    desktop.look_elsewhere();
    assert!(desktop.shows("Show the key") && !desktop.shows("Hide the key"));
}

#[test]
fn a_split_is_as_alive_as_its_livelier_half() {
    let mut desktop = Desktop::new(shared());
    let left = desktop.open("web-a");
    desktop.split();
    let right = desktop.connects().pop().unwrap();
    desktop.report(&right, Progress::Opened);
    desktop.print(&left, "left");
    desktop.print(&right, "right");
    desktop.report(&left, Progress::Ended(None));
    desktop.click("Sessions");
    assert!(desktop.row("web-a").accesskit_node().label().unwrap().ends_with("Open"));
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 2, "one of them is still connected");
    desktop.type_text("x");
    assert_eq!(desktop.typed(&right), "x");

    // The strip leads back to the half that was in front, and closes that one.
    desktop.click("Settings");
    let tab = "web-a, Ended, new output";
    let tab = if desktop.shows(tab) { tab } else { "web-a, Ended" };
    desktop.click(tab);
    desktop.type_text("y");
    assert_eq!(desktop.typed(&right), "y");
    desktop.click("Close web-a");
    assert_eq!(desktop.terminals("web-a"), ["left"]);
    desktop.click("Sessions");
    desktop.focus_list();
    desktop.press(Key::Delete);
    assert!(desktop.shows("This cannot be undone"), "nothing is connected any more");
}

#[test]
fn a_match_survives_no_other_size_of_the_pane() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let columns = usize::from(connect.terminal.lock().size().columns) - 5;
    desktop.print(&connect, &format!("{:>columns$}\r\n", "needle").repeat(80));
    let find = |desktop: &mut Desktop| {
        desktop.press_with(CTRL_SHIFT, Key::F);
        desktop.replace("Search the output", "needle");
        desktop.press(Key::Enter);
        assert!(!desktop.shows("No matches"));
    };
    find(&mut desktop);
    desktop.click("Session menu");
    desktop.click("Larger text");
    desktop.press(Key::Escape);
    find(&mut desktop);
    desktop.window.set_size(Vec2::new(720.0, 480.0));
    desktop.window.run_ok();
    find(&mut desktop);
    desktop.split();
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 2);
}

#[test]
fn keys_that_no_help_mentions_belong_to_the_program() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "alpha");
    desktop.inputs(&connect);
    let grid = connect.terminal.lock().size();
    let ctrl_alt = CTRL.plus(Modifiers::ALT);
    for (modifiers, key, expected) in [
        // The prefix of tmux.
        (CTRL, Key::B, "\x02"),
        // Undo in a shell, on a keyboard with the underscore above the minus.
        (CTRL_SHIFT, Key::Minus, "\x1f"),
        (ctrl_alt, Key::W, "\x1b\x17"),
        (ctrl_alt, Key::K, "\x1b\x0b"),
        (Modifiers::SHIFT, Key::F11, "\x1b[23;2~"),
        (Modifiers::ALT, Key::F11, "\x1b[23;3~"),
    ] {
        assert!(!desktop.switches_fullscreen(modifiers, key));
        assert_eq!(desktop.typed(&connect), expected, "{modifiers:?} {key:?}");
    }
    assert_eq!(connect.terminal.lock().size(), grid);
    (0..3).for_each(|_| desktop.press_with(CTRL_SHIFT, Key::Plus));
    assert!(connect.terminal.lock().size().columns < grid.columns, "it takes Shift to type a plus");
    desktop.press_with(CTRL, Key::Num0);

    // Windows calls Shift+Delete cutting. Only Ctrl+C copies.
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    desktop.drag(at(0.1), at(4.9));
    assert_eq!(desktop.copied().as_deref(), Some("alpha"));
    desktop.inputs(&connect);
    desktop.window.event_modifiers(Input_::Cut, Modifiers::SHIFT);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[3;2~");
    desktop.drag(at(0.1), at(4.9));
    desktop.copied();
    desktop.window.event_modifiers(Input_::Cut, CTRL);
    assert_eq!(desktop.copied(), None);
    assert_eq!(desktop.typed(&connect), "\x18");

    // Pressed and released within one slow frame.
    let key = |pressed| Input_::Key {
        key: Key::B,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::ALT,
    };
    let input = desktop.window.input_mut();
    input.events.extend([
        Input_::ModifiersChanged(Modifiers::ALT),
        key(true),
        Input_::Text("b".to_owned()),
        key(false),
        Input_::ModifiersChanged(Modifiers::NONE),
    ]);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1bb");
    desktop.hold(Modifiers::SHIFT);
    let input = desktop.window.input_mut();
    input.events.extend([Input_::Cut, Input_::ModifiersChanged(Modifiers::NONE)]);
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[3;2~");
}

#[test]
fn full_screen_can_be_left_from_everywhere() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    assert!(desktop.switches_fullscreen(Modifiers::NONE, Key::F11));
    assert_eq!(desktop.typed(&connect), "");
    desktop.report(&connect, Progress::Ended(None));
    assert!(desktop.switches_fullscreen(Modifiers::NONE, Key::F11));
    for page in ["Sessions", "Settings"] {
        desktop.click(page);
        assert!(desktop.switches_fullscreen(Modifiers::NONE, Key::F11), "in {page}");
    }
}

#[test]
fn zooming_back_changes_the_text_with_the_first_step() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let columns = |desktop: &mut Desktop, key, count| {
        (0..count).for_each(|_| desktop.press_with(CTRL, key));
        connect.terminal.lock().size().columns
    };
    for (out, back) in [(Key::Minus, Key::Plus), (Key::Plus, Key::Minus)] {
        let furthest = columns(&mut desktop, out, 30);
        assert_eq!(columns(&mut desktop, out, 1), furthest, "there is a limit");
        assert!((40..=400).contains(&furthest), "{furthest} columns");
        // Some sizes share a cell width, but never three of them.
        assert_ne!(columns(&mut desktop, back, 2), furthest);
        desktop.press_with(CTRL, Key::Num0);
    }
}

#[test]
fn a_program_hears_of_each_button_and_of_one_step_for_a_notch() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1000h\x1b[?1006halpha beta");
    desktop.inputs(&connect);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
    let button = |pos, button, pressed| Input_::PointerButton {
        pos,
        button,
        pressed,
        modifiers: if button == right { CTRL } else { Modifiers::NONE },
    };
    desktop.window.hover_at(at(0.5));
    for (which, pressed) in [(left, true), (right, true), (right, false), (left, false)] {
        desktop.window.event(button(at(0.5), which, pressed));
    }
    assert!(!desktop.reads_clipboard("local"));
    let expected = "\x1b[<0;1;1M\x1b[<2;1;1M\x1b[<2;1;1m\x1b[<0;1;1m";
    assert_eq!(desktop.typed(&connect), expected);

    // Ctrl comes too late. The left button still belongs to the program.
    desktop.window.event(button(at(0.5), left, true));
    desktop.window.event(right_button(at(0.5), true, Modifiers::NONE));
    desktop.window.event(right_button(at(0.5), false, CTRL));
    assert!(desktop.reads_clipboard("local"));
    desktop.window.event(button(at(0.5), left, false));
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[<0;1;1Mlocal\x1b[<0;1;1m");

    desktop.window.event(Input_::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    desktop.window.run_ok();
    assert_eq!(desktop.typed(&connect), "\x1b[<64;1;1M");

    // Shift takes the mouse back, also if it is let go a little too early.
    desktop.hold(Modifiers::SHIFT);
    desktop.window.event(button(at(0.1), left, true));
    desktop.window.hover_at(at(4.9));
    desktop.hold(Modifiers::NONE);
    desktop.window.event(button(at(4.9), left, false));
    assert_eq!(desktop.copied().as_deref(), Some("alpha"));
    desktop.hold(Modifiers::SHIFT);
    desktop.window.hover_at(at(9.0));
    desktop.window.run_ok();
    let selected = connect.terminal.lock().selected_text();
    assert_eq!(selected.as_deref(), Some("alpha"), "no button is down any more");
    desktop.hold(Modifiers::NONE);
    desktop.window.get_by_role(egui::Role::Terminal).click_secondary();
    assert_eq!(desktop.copied().as_deref(), Some("alpha"));
    assert_eq!(connect.terminal.lock().selected_text(), None);
    desktop.window.event(right_button(at(0.5), true, CTRL_SHIFT));
    desktop.window.event(right_button(at(0.5), false, CTRL));
    assert!(desktop.reads_clipboard("shift"));
    assert_eq!(desktop.typed(&connect), "shift");
}

#[test]
fn a_link_says_where_it_leads() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let link = "\x1b]8;;https://other.example/login\x1b\\https://bank.example/\x1b]8;;\x1b\\";
    desktop.print(&connect, link);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let at = pane.left_top() + vec2(30.0, 16.0);
    assert!(!desktop.shows("https://other.example/login"));
    desktop.window.hover_at(at);
    desktop.window.run_ok();
    assert!(desktop.shows("https://other.example/login"));
    desktop.click_at(at, 1);
    assert_eq!(desktop.opened().as_deref(), Some("https://other.example/login"));

    // An address in the text is a link too, and opens once. It says itself where it leads.
    desktop.print(&connect, "\r\x1b[Khttps://docs.example/start and more");
    assert!(!desktop.shows("https://docs.example/start"));
    desktop.click_at(at, 1);
    assert_eq!(desktop.opened().as_deref(), Some("https://docs.example/start"));
    assert_eq!(desktop.opened(), None);
    desktop.hold(CTRL);
    desktop.click_at(at, 1);
    assert_eq!(desktop.opened().as_deref(), Some("https://docs.example/start"));
    desktop.hold(Modifiers::NONE);
    // Windows would sign in to a server like this one.
    for place in ["file://evil.example/share", r"\\evil.example\share", "javascript:alert(1)"] {
        desktop.print(&connect, &format!("\r\x1b[K\x1b]8;;{place}\x1b\\click here\x1b]8;;\x1b\\"));
        desktop.click_at(at, 1);
        assert_eq!(desktop.opened(), None, "{place}");
    }

    // A long name in front of the server does not hide it.
    let name = format!("bank.example:{}", "x".repeat(400));
    let link = format!("\r\x1b]8;;https://{name}@evil.example/\x1b\\https://bank.example/");
    desktop.print(&connect, &link);
    assert!(desktop.shows("https://…@evil.example/") && !desktop.shows("bank.example:x"));
}

/// The program may run on a server, which has no browser.
#[test]
fn a_link_also_opens_in_a_program_that_uses_the_mouse() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "\x1b[?1002h\x1b[?1006hhttps://a.example/login next");
    desktop.inputs(&connect);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    let left = |pos, pressed| Input_::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    desktop.window.hover_at(at(2.5));
    desktop.window.event(left(at(2.5), true));
    desktop.window.run_ok();
    assert_eq!(desktop.opened(), None, "the button is still down");
    desktop.window.event(left(at(2.5), false));
    assert_eq!(desktop.opened().as_deref(), Some("https://a.example/login"));
    assert_eq!(desktop.typed(&connect), "", "the program would try to open it too");

    // Whoever drags does not mean the link, and the program hears of all of it.
    desktop.window.event(left(at(2.5), true));
    desktop.window.hover_at(at(5.5));
    desktop.window.event(left(at(5.5), false));
    assert_eq!(desktop.opened(), None);
    assert_eq!(desktop.typed(&connect), "\x1b[<0;3;1M\x1b[<32;6;1M\x1b[<0;6;1m");

    // Beside the link, everything is for the program.
    desktop.window.hover_at(at(25.5));
    desktop.click_at(at(25.5), 1);
    assert_eq!(desktop.opened(), None);
    assert_eq!(desktop.typed(&connect), "\x1b[<0;26;1M\x1b[<0;26;1m");
}

/// The only thing that was asked about files since the last time.
fn order(desktop: &Desktop, connect: &Connect) -> Option<Order> {
    let inputs = desktop.inputs(connect).into_iter();
    let mut orders = inputs.filter_map(|input| match input {
        Input::Files(order) => Some(order),
        _ => None,
    });
    let order = orders.next();
    assert_eq!(orders.next(), None);
    order
}

#[test]
fn a_click_on_the_path_of_a_picture_shows_it() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "Saved to out/plot.png now");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = pane.left_top() + vec2(12.0 + 12.5 * cell.x, 16.0);
    let look = |desktop: &mut Desktop, expected: Option<&str>| {
        desktop.click_at(at, 1);
        desktop.rest();
        let Some(Order::Start(ticket, Work::Look { path, folder, .. })) = order(desktop, &connect)
        else {
            panic!("it does not look for the picture");
        };
        assert_eq!((path.as_str(), folder), ("out/plot.png", expected.map(RemotePath::new)));
        assert!(desktop.shows("Opening the picture…"));
        ticket
    };
    let ticket = look(&mut desktop, None);
    assert_eq!(desktop.opened(), None, "a browser has nothing to do with it");
    let answer = Answer::Picture(Contents(harness::png(300, 200)));
    desktop.report(&connect, Progress::Files(ticket, answer.clone()));
    desktop.wait_gone("Opening the picture…");
    let is_picture = |window: &egui_kittest::Harness<'static, _>| {
        window.query_by_role_and_label(egui::Role::Image, "plot.png").map(|it| it.rect().size())
    };
    assert_eq!(is_picture(&desktop.window), Some(vec2(300.0, 200.0)));
    desktop.type_text("x");
    desktop.press(Key::Escape);
    assert_eq!(is_picture(&desktop.window), None);
    desktop.type_text("y");
    assert_eq!(desktop.typed(&connect), "y", "the terminal has the keyboard again");

    // The shell says where it is, and nobody has asked the server.
    desktop.print(&connect, "\x1b7\x1b]7;file://web-a/data\x07\x1b8");
    connect.terminal.lock().accept_place();
    look(&mut desktop, Some("/data"));
    desktop.click("Close");
    assert!(order(&desktop, &connect).is_some());

    // Whoever does not wait for it does not get it later. The server knows better.
    connect.terminal.lock().set_lookup(Lookup::Found(RemotePath::new("/srv")));
    let ticket = look(&mut desktop, Some("/srv"));
    desktop.click("Close");
    assert_eq!(order(&desktop, &connect), Some(Order::Stop(ticket)));
    desktop.report(&connect, Progress::Files(ticket, answer));
    assert_eq!(is_picture(&desktop.window), None);

    for (answer, reason) in [
        (Answer::Failed("It is not there.".to_owned()), "It is not there."),
        (
            Answer::Picture(Contents(b"no picture".to_vec())),
            "This is not a picture that RuneDesk can show.",
        ),
    ] {
        let ticket = look(&mut desktop, Some("/srv"));
        desktop.report(&connect, Progress::Files(ticket, answer));
        desktop.wait_for(reason);
        desktop.press(Key::Escape);
    }

    // Nothing can be read any more.
    desktop.click_at(at, 1);
    desktop.window.step();
    desktop.report(&connect, Progress::Ended(None));
    desktop.rest();
    desktop.click_at(at, 1);
    desktop.rest();
    assert_eq!(order(&desktop, &connect), None);
}

#[test]
fn a_double_click_on_the_path_of_a_picture_does_not_open_it() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "Saved to plot.png now");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let at = |column: f32| pane.left_top() + vec2(12.0 + column * cell.x, 16.0);
    desktop.window.hover_at(at(12.5));
    desktop.window.run_ok();
    desktop.click_at(at(12.5), 1);
    desktop.window.step();
    desktop.click_at(at(12.5), 1);
    assert_eq!(desktop.copied().as_deref(), Some("plot.png"));
    desktop.rest();
    assert_eq!(order(&desktop, &connect), None);
    assert!(!desktop.shows("Opening the picture…"));

    // Someone who starts to select right after a click does not want to see it either.
    desktop.click_at(at(12.5), 1);
    desktop.window.step();
    desktop.drag(at(12.1), at(16.9));
    assert_eq!(desktop.copied().as_deref(), Some("t.png"));
    desktop.rest();
    assert_eq!(order(&desktop, &connect), None);

    // The program has the mouse now, so there is nothing to select.
    desktop.print(&connect, "\x1b[?1002h\x1b[?1006h");
    desktop.click_at(at(12.5), 2);
    desktop.rest();
    assert!(matches!(order(&desktop, &connect), Some(Order::Start(_, Work::Look { .. }))));
}

#[test]
fn a_picture_that_a_program_sends_is_painted_on_its_cells() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let file = BASE64_STANDARD.encode(harness::png(40, 40));
    desktop.print(&connect, &format!("\x1b[2;3H\x1b_Ga=T,f=100,i=1,c=4,r=2,q=2;{file}\x1b\\"));
    let started = std::time::Instant::now();
    while desktop.painted_pictures().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(20), "it is not painted");
        std::thread::sleep(Duration::from_millis(5));
        desktop.window.run_ok();
    }
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let cell = desktop.cell(&connect);
    let origin = pane.left_top() + vec2(12.0, 8.0) + vec2(2.0, 1.0) * cell;
    let row = |row: f32| {
        let place =
            egui::Rect::from_min_size(origin + vec2(0.0, row * cell.y), vec2(4.0, 1.0) * cell);
        let part = egui::Rect::from_min_size(egui::pos2(0.0, row / 2.0), vec2(1.0, 0.5));
        (place, part)
    };
    let painted = desktop.painted_pictures();
    assert_eq!(painted.len(), 2);
    for ((place, part), (expected, expected_part)) in painted.into_iter().zip([row(0.0), row(1.0)])
    {
        let is_close = |a: egui::Rect, b: egui::Rect, by: f32| {
            (a.min - b.min).length() < by && (a.max - b.max).length() < by
        };
        assert!(is_close(place, expected, 1.0), "{place:?} instead of {expected:?}");
        assert!(is_close(part, expected_part, 0.01), "{part:?} instead of {expected_part:?}");
    }
    desktop.print(&connect, "\x1b[2J");
    assert!(desktop.painted_pictures().is_empty());
}

#[test]
fn a_picture_stays_until_the_one_that_replaces_it_is_ready() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    let mut show = |size: u32| {
        let file = BASE64_STANDARD.encode(harness::png(size, size));
        let text = format!("\x1b[H\x1b_Ga=T,f=100,i=1,c=4,r=2,q=2,C=1;{file}\x1b\\");
        desktop.print(&connect, &text);
        desktop.painted_pictures().len()
    };
    until_painted(|| show(40));
    // It takes a moment to read the next one.
    for size in [600, 601, 602, 603] {
        assert_eq!(show(size), 2, "{size}");
    }
}

/// Repeats something until it shows a picture.
fn until_painted(mut show: impl FnMut() -> usize) {
    let started = std::time::Instant::now();
    while show() == 0 {
        assert!(started.elapsed() < Duration::from_secs(20), "it is not painted");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn programs_hear_of_another_size_of_the_cells() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    resizes(&desktop, &connect);
    let size = connect.terminal.lock().size();
    // As if the window had been on a screen with a smaller scale.
    connect.terminal.lock().resize(size, (4, 8));
    desktop.window.run_ok();
    assert_eq!(resizes(&desktop, &connect), 1);
    desktop.window.run_ok();
    assert_eq!(resizes(&desktop, &connect), 0);
}

#[test]
fn a_double_click_on_a_link_opens_it_once() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "https://a.example/login");
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    let at = pane.left_top() + vec2(30.0, 16.0);
    desktop.window.hover_at(at);
    desktop.window.run_ok();
    desktop.click_at(at, 1);
    assert!(desktop.opened().is_some());
    desktop.click_at(at, 1);
    assert_eq!(desktop.opened(), None);
}

#[test]
fn a_dotted_line_is_drawn_as_dots() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    // Lines of one point would be smoothed until nobody can see them.
    let dots = |desktop: &Desktop| {
        let shapes = &desktop.window.output().shapes;
        let meshes = shapes.iter().filter_map(|clipped| match &clipped.shape {
            egui::Shape::Mesh(mesh) => Some(mesh.vertices.len() / 4),
            _ => None,
        });
        meshes.sum::<usize>()
    };
    desktop.print(&connect, "plain\r\n");
    let before = dots(&desktop);
    desktop.print(&connect, "\x1b[4:4mdotted\x1b[0m\r\n");
    assert!(dots(&desktop) >= before + 6, "{} after {before}", dots(&desktop));
}

#[test]
fn text_that_was_being_composed_does_not_stay_behind() {
    let mut desktop = Desktop::new(shared());
    desktop.open("web-a");
    let compose = |text: &str| {
        Input_::Ime(egui::ImeEvent::Preedit { text: text.to_owned(), active_range_chars: None })
    };
    desktop.window.event(compose("nihao"));
    desktop.window.run_ok();
    assert!(desktop.paints("nihao"));
    desktop.click("Settings");
    desktop.window.event(compose(""));
    desktop.press_with(CTRL, Key::Tab);
    assert!(!desktop.paints("nihao"));
}

#[test]
fn a_paste_counts_every_line_end_and_enter_confirms_it() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.inputs(&connect);
    desktop.window.event(Input_::Paste("echo hi\rrm -rf x\r".to_owned()));
    desktop.window.run_ok();
    assert!(desktop.shows("Paste 2 lines into web-a?") && desktop.shows("rm -rf x"));
    desktop.press(Key::Enter);
    assert_eq!(desktop.typed(&connect), "echo hi\rrm -rf x\r", "and nothing more");
    desktop.type_text("x");
    assert_eq!(desktop.typed(&connect), "x");

    // Text from Windows has two characters for each.
    desktop.window.event(Input_::Paste("one\r\ntwo\r\n".to_owned()));
    desktop.window.run_ok();
    assert!(desktop.shows("Paste 2 lines into web-a?"));
    desktop.press(Key::Enter);
    assert_eq!(desktop.typed(&connect), "one\rtwo\r");
}

#[test]
fn the_picker_splits_and_edits_the_session_in_front() {
    let mut desktop = Desktop::new(shared());
    desktop.open("web-a");
    let pick = |desktop: &mut Desktop, text: &str| {
        desktop.press_with(CTRL, Key::K);
        desktop.type_text(text);
        desktop.press(Key::Enter);
    };
    pick(&mut desktop, "split this");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 2);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("split this");
    assert!(desktop.shows("Split this session"));
    desktop.press(Key::Escape);
    pick(&mut desktop, "edit this");
    assert_eq!(desktop.value("Name").as_deref(), Some("web-a"));
}

#[test]
fn a_known_host_with_a_long_name_can_be_forgotten() {
    let host = "bastion-eu-west-1.internal.production.platform.example.com";
    let prepare = move |store: &mut Store| {
        let line = key(1).public_key().to_openssh().unwrap();
        let public_key = line.split(' ').nth(1).unwrap().to_owned();
        let algorithm = "ssh-ed25519".to_owned();
        let key = TrustedKey { host: host.to_owned(), port: 22_022, algorithm, public_key };
        store.trust_host(&key, NOW).unwrap();
    };
    let size = Vec2::new(720.0, 480.0);
    let mut desktop = Desktop::new(Options { size, prepare: Box::new(prepare), ..shared() });
    desktop.click("Settings");
    let forget = format!("Forget {host}:22022");
    assert!(desktop.place(&forget).right() <= size.x);
    desktop.click(&forget);
    desktop.wait_gone(&forget);
}

/// Pictures for people to look at: `cargo test --test ui_terminal -- --ignored`.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    harness::draw(scenes());
}

fn ask(desktop: &mut Desktop, question: Question) {
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(question));
}

/// What a shell session might look like.
fn work(desktop: &mut Desktop) -> Connect {
    let connect = desktop.open("web-a");
    let text = "\x1b[1;32mdev@web-a\x1b[0m:\x1b[1;34m~/shop\x1b[0m$ git status\r\n\
        On branch \x1b[36mmain\x1b[0m\r\nChanges not staged for commit:\r\n\
        \t\x1b[31mmodified:   src/cart.rs\x1b[0m\r\n\t\x1b[31mmodified:   src/main.rs\x1b[0m\r\n\r\n\
        \x1b[1;32mdev@web-a\x1b[0m:\x1b[1;34m~/shop\x1b[0m$ cargo test\r\n\
        \x1b[1;32m   Compiling\x1b[0m shop v0.1.0\r\n\
        test cart::adds_up ... \x1b[32mok\x1b[0m\r\ntest cart::empty ... \x1b[31mFAILED\x1b[0m\r\n\
        see https://build.example/run/17 for the log\r\n\
        \x1b[1;32mdev@web-a\x1b[0m:\x1b[1;34m~/shop\x1b[0m$ ";
    desktop.print(&connect, text);
    connect
}

/// What a program shows that knows about pictures.
fn chat(desktop: &mut Desktop) -> Connect {
    let connect = work(desktop);
    let file = BASE64_STANDARD.encode(harness::png(640, 360));
    let text = format!(
        "claude\r\n\r\n\x1b[1m●\x1b[0m Here is the plot, in out/plot.png:\r\n\r\n  \
         \x1b_Ga=T,f=100,i=1,r=12,q=2;{file}\x1b\\\r\n\r\n\x1b[1m●\x1b[0m Anything else?\r\n> "
    );
    desktop.print(&connect, &text);
    while desktop.painted_pictures().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
        desktop.window.run_ok();
    }
    connect
}

fn scenes() -> Vec<Scene> {
    let light: fn() -> Options = || Options {
        size: Vec2::new(1440.0, 900.0),
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.theme = runedesk::model::Theme::Light;
            store.save_settings(&settings).unwrap();
        }),
        ..shared()
    };
    let larger: fn() -> Options = || Options { scale: 1.5, ..shared() };
    vec![
        ("trust", shared, |desktop| ask(desktop, offer(Standing::New))),
        (
            "trust-changed",
            || with_trusted_key(9),
            |desktop| {
                ask(desktop, offer(Standing::Changed(vec![fingerprint_of(9)])));
            },
        ),
        ("trust-light", light, |desktop| ask(desktop, offer(Standing::New))),
        ("picture-in-text", shared, |desktop| drop(chat(desktop))),
        ("picture-dialog", shared, |desktop| {
            let connect = chat(desktop);
            let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
            let line = connect
                .terminal
                .lock()
                .screen()
                .text()
                .lines()
                .position(|line| line.contains("out/plot.png"));
            let cell = desktop.cell(&connect);
            let at = vec2(30.0, line.unwrap() as f32 + 0.5) * cell + vec2(12.0, 8.0);
            desktop.click_at(pane.left_top() + at, 1);
            desktop.rest();
            let Some(Order::Start(ticket, _)) = order(desktop, &connect) else { unreachable!() };
            let picture = Answer::Picture(Contents(harness::png(1600, 900)));
            desktop.report(&connect, Progress::Files(ticket, picture));
            desktop.wait_gone("Opening the picture…");
        }),
        ("password", shared, |desktop| {
            ask(desktop, password(Some("The server did not accept that password.")));
        }),
        ("password-jump-host", shared, |desktop| {
            let library = desktop.saved();
            let gate = library.sessions.into_iter().find(|it| it.fields.name == "web-b").unwrap();
            let Question::Secret(own) = password(None) else { unreachable!() };
            let request = SecretRequest { jump_host: Some(Box::new(gate)), ..own };
            ask(desktop, Question::Secret(request));
        }),
        ("touch", shared, |desktop| {
            ask(desktop, Question::Touch { key: "id_ed25519_sk".to_owned(), jump_host: None });
        }),
        ("failed", shared, |desktop| {
            desktop.type_text("web-a");
            desktop.press(Key::Enter);
            let connect = desktop.connects().pop().unwrap();
            let reason = "Could not reach web-a.example:22: nothing accepts connections there.";
            desktop.report(&connect, Progress::Failed(reason.to_owned()));
        }),
        ("terminal", shared, |desktop| drop(work(desktop))),
        ("terminal-light", light, |desktop| drop(work(desktop))),
        ("terminal-150-percent", larger, |desktop| drop(work(desktop))),
        ("terminal-ended", shared, |desktop| {
            let connect = work(desktop);
            let reason = "The server stopped answering.".to_owned();
            desktop.report(&connect, Progress::Ended(Some(reason)));
        }),
        ("terminal-link", shared, |desktop| {
            let connect = work(desktop);
            let text = "\r\n\x1b[4:4mdotted\x1b[0m \x1b[4:5mdashed\x1b[0m \x1b[4:3mcurly\x1b[0m\r\n\
                \x1b]8;;https://other.example/login\x1b\\https://bank.example/\x1b]8;;\x1b\\";
            desktop.print(&connect, text);
            let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
            let cell = desktop.cell(&connect);
            let line = connect.terminal.lock().lines_in_use() as f32 - 0.5;
            desktop.window.hover_at(pane.left_top() + vec2(40.0, 8.0 + line * cell.y));
            desktop.hold(CTRL);
        }),
        ("terminal-find", shared, |desktop| {
            work(desktop);
            desktop.press_with(CTRL_SHIFT, Key::F);
            desktop.type_text("test");
        }),
        ("terminal-paste", shared, |desktop| {
            work(desktop);
            desktop.window.event(Input_::Paste("cd /srv\nls -la\n".to_owned()));
            desktop.window.run_ok();
        }),
        ("terminal-menu", shared, |desktop| {
            work(desktop);
            desktop.click("Session menu");
        }),
        ("terminal-split", light, |desktop| {
            work(desktop);
            desktop.split();
            let connect = desktop.connects().pop().unwrap();
            desktop.report(&connect, Progress::Opened);
            desktop.print(&connect, "dev@web-a:~$ top\r\n");
        }),
        ("settings-end", shared, |desktop| {
            desktop.click("Settings");
            desktop.window.get_by_label("Import known_hosts…").scroll_to_me();
            desktop.window.run_ok();
        }),
    ]
}

#[test]
fn what_someone_picks_gets_the_keyboard_and_not_what_was_there_before() {
    let mut desktop = Desktop::new(shared());
    desktop.open("web-a");

    // The question can be there before the picker is gone.
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web-b");
    let before = desktop.connects().len();
    desktop.window.key_down(Key::Enter);
    while desktop.connects().len() == before {
        desktop.window.step();
    }
    let connect = desktop.connects().pop().unwrap();
    desktop.report(&connect, Progress::Asked(password(None)));
    desktop.type_text("synthetic");
    desktop.click("Continue");
    assert_eq!(given(&desktop, &connect), [["synthetic"]]);
    desktop.report(&connect, Progress::Opened);

    desktop.press_with(CTRL, Key::K);
    desktop.type_text("new session");
    desktop.press(Key::Enter);
    desktop.type_text("db-c");
    assert_eq!(desktop.value("Name").as_deref(), Some("db-c"));
}

#[test]
fn a_program_that_was_cut_off_does_not_keep_the_screen() {
    let mut desktop = Desktop::new(shared());
    let connect = desktop.open("web-a");
    desktop.print(&connect, "$ vim\r\n\x1b[?1049h\x1b[?1000h\x1b[2J\x1b[Ha text in an editor");
    assert!(!desktop.terminals("web-a")[0].contains("$ vim"));
    desktop.report(&connect, Progress::Ended(Some("The server stopped answering.".to_owned())));
    desktop.press(Key::R);
    let again = desktop.connects().pop().unwrap();
    desktop.report(&again, Progress::Opened);
    desktop.print(&again, "new shell");
    let text = &desktop.terminals("web-a")[0];
    assert!(text.contains("$ vim") && text.ends_with("new shell"), "{text}");
    desktop.inputs(&again);
    let pane = desktop.window.get_by_role(egui::Role::Terminal).rect();
    desktop.click_at(pane.center(), 1);
    assert_eq!(desktop.typed(&again), "", "nothing asks for the mouse any more");
}

#[test]
fn closing_a_tab_that_is_not_in_front_changes_nothing_else() {
    let mut desktop = Desktop::new(shared());
    let first = desktop.open("web-a");
    let second = desktop.open("web-b");
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.inputs(&first);
    desktop.click("Close web-b");
    desktop.type_text("x");
    assert_eq!(desktop.typed(&first), "x");
    assert_eq!(desktop.ended(), [second.connection]);
}

fn servers(count: usize, theme: runedesk::model::Theme) -> Options {
    use runedesk::model::{SessionDraft, SessionId};
    let prepare = move |store: &mut Store| {
        let mut settings = store.load().unwrap().settings;
        settings.theme = theme;
        settings.show_sidebar = true;
        store.save_settings(&settings).unwrap();
        let names = [
            "web", "api", "build", "db", "cache", "queue", "auth", "search", "logs", "images",
            "media", "mail", "jobs", "edge", "proxy", "backup",
        ];
        let sessions = names
            .into_iter()
            .take(count)
            .map(|name| {
                let mut fields = SessionDraft::new().fields;
                fields.name = name.to_owned();
                fields.host = format!("{name}.example");
                fields.username = Some("dev".into());
                fields.folder = Some("Production".into());
                (SessionId::generate(), fields)
            })
            .collect();
        store.create_sessions(sessions, NOW).unwrap();
    };
    Options {
        fixture: None,
        size: vec2(1280.0, 800.0),
        prepare: Box::new(prepare),
        ..Options::default()
    }
}

fn grid(desktop: &mut Desktop) {
    desktop.right_click("Production");
    desktop.click("Open in a grid");
    for (i, connect) in desktop.connects().iter().enumerate() {
        desktop.report(connect, Progress::Opened);
        let name = &connect.target.session.fields.name;
        let mut text = format!("\x1b[1;32mdev@{name}\x1b[0m:~$ tail -f app.log\r\n");
        for second in 0..12 {
            let ms = 12 + (i * 17 + second * 5) % 63;
            text.push_str(&format!("09:42:{second:02} GET / \x1b[32m200\x1b[0m {ms}ms\r\n"));
        }
        desktop.print(connect, &text);
    }
}

#[test]
#[ignore = "draws pictures and checks nothing"]
fn grid_pictures() {
    use runedesk::model::Theme::{Dark, Light};
    harness::draw(vec![
        ("terminal-grid-4-light", || servers(4, Light), grid),
        ("terminal-grid-4-dark", || servers(4, Dark), grid),
        ("terminal-grid-9-light", || servers(9, Light), grid),
        ("terminal-grid-9-dark", || servers(9, Dark), grid),
        ("terminal-grid-16-light", || servers(16, Light), grid),
        ("terminal-grid-16-dark", || servers(16, Dark), grid),
        (
            "terminal-grid-drag",
            || servers(4, Dark),
            |desktop| {
                grid(desktop);
                desktop.press_with(CTRL, Key::K);
                desktop.type_text("duplicate");
                desktop.press(Key::Enter);
                let copy = desktop.connects().pop().unwrap();
                desktop.report(&copy, Progress::Opened);
                desktop
                    .window
                    .query_all_by_role(egui::Role::Tab)
                    .find(|tab| tab.accesskit_node().label().unwrap().starts_with("Production"))
                    .unwrap()
                    .click();
                desktop.window.run_ok();
                let from = desktop
                    .window
                    .query_all_by_role(egui::Role::Tab)
                    .find(|tab| {
                        tab.accesskit_node()
                            .label()
                            .unwrap()
                            .starts_with(&copy.target.session.fields.name)
                    })
                    .unwrap()
                    .rect()
                    .center();
                desktop.window.drag_at(from);
                desktop.window.run_ok();
                desktop.window.hover_at(egui::pos2(920.0, 200.0));
            },
        ),
    ]);
}

#[test]
fn sixteen_terminals_still_have_their_own_buttons_and_cells() {
    let mut desktop = Desktop::new(servers(16, runedesk::model::Theme::Dark));
    grid(&mut desktop);
    assert_eq!(desktop.connects().len(), 16);
    for size in [vec2(1280.0, 800.0), vec2(480.0, 320.0)] {
        desktop.window.set_size(size);
        desktop.window.run_ok();
        assert!(!desktop.shows("Split"));
        let panes: Vec<_> = desktop
            .window
            .query_all_by_role(egui::Role::Terminal)
            .map(|node| node.rect())
            .collect();
        assert_eq!(panes.len(), 16);
        let bars: Vec<_> =
            desktop.window.query_all_by_label_contains("CPU").map(|bar| bar.rect()).collect();
        let has_bars = size.y > 400.0;
        assert_eq!(bars.len(), if has_bars { 16 } else { 0 }, "low terminals need the room");
        if has_bars {
            for pane in &panes {
                let below = |bar: &&Rect| {
                    (0.0..34.0).contains(&(bar.top() - pane.bottom()))
                        && pane.x_range().contains(bar.left())
                        && pane.x_range().contains(bar.right())
                };
                assert_eq!(bars.iter().filter(below).count(), 1, "{pane:?}");
            }
        }
        for pane in panes {
            let bar = pane.with_max_y(pane.top()).with_min_y(pane.top() - 34.0);
            let buttons: Vec<_> = desktop
                .window
                .query_all_by_role(egui::Role::Button)
                .filter(|button| bar.contains(button.rect().center()))
                .collect();
            assert!(
                buttons.iter().any(
                    |button| button.accesskit_node().label().as_deref() == Some("Session menu")
                )
            );
            for (i, button) in buttons.iter().enumerate() {
                let rect = button.rect();
                assert!(bar.contains_rect(rect), "{bar:?} {rect:?}");
                assert!(buttons[..i].iter().all(|other| !other.rect().intersects(rect)));
            }
        }
        for connect in desktop.connects() {
            let size = connect.terminal.lock().size();
            assert!(size.columns > 0 && size.lines > 0);
            let asked = desktop.inputs(&connect).into_iter().filter_map(|input| match input {
                Input::Metrics(wanted) => Some(wanted),
                _ => None,
            });
            assert_eq!(asked.collect::<Vec<_>>(), [has_bars], "only what someone can see");
        }
    }
}

#[test]
fn a_full_grid_refuses_a_drop_without_detaching_the_other_tab() {
    let mut desktop = Desktop::new(servers(16, runedesk::model::Theme::Light));
    grid(&mut desktop);
    desktop.click("New tab");
    desktop.press(Key::Enter);
    desktop
        .window
        .query_all_by_role(egui::Role::Tab)
        .find(|tab| tab.accesskit_node().label().unwrap().starts_with("Production"))
        .unwrap()
        .click();
    desktop.window.run_ok();
    let from = desktop
        .window
        .query_all_by_role(egui::Role::Tab)
        .find(|tab| tab.accesskit_node().label().unwrap().starts_with("Local terminal"))
        .unwrap()
        .rect()
        .center();
    let to = egui::pos2(600.0, 200.0);
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at(to);
    desktop.window.run_ok();
    assert!(desktop.paints("Not enough room in this grid"));
    desktop.window.drop_at(to);
    desktop.window.run_ok();
    assert_eq!(desktop.window.query_all_by_role(egui::Role::Tab).count(), 2);
    assert_eq!(desktop.window.output().viewport_output.len(), 1);
}

#[test]
fn a_password_goes_only_to_the_pane_in_front_of_three_questions() {
    let (mut desktop, first) = asked(shared(), password(None));
    desktop.split();
    let second = desktop.connects().pop().unwrap();
    desktop.report(&second, Progress::Asked(offer(Standing::New)));
    desktop.split();
    let third = desktop.connects().pop().unwrap();
    desktop.report(&third, Progress::Asked(password(None)));
    desktop.type_text("third");
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &third), [["third"]]);
    assert!(given(&desktop, &first).is_empty());
    assert!(!desktop.inputs(&second).iter().any(|input| matches!(input, Input::Trust(_))));
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    desktop.type_text("first");
    desktop.press(Key::Enter);
    assert_eq!(given(&desktop, &first), [["first"]]);
}
