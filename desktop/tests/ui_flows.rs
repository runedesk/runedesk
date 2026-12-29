//! What people do in the window, from the keyboard and the pointer.

mod harness;

use egui::os::OperatingSystem;
use egui::{Key, Modifiers, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use harness::{CTRL, Desktop, LOCKED, NOW, Options, Scene, listed};
use runedesk::model::{
    Accent, AuthMethod, Protocol, SessionDraft, SessionFields, SessionId, Theme,
};
use runedesk::platform::files::Pick;
use runedesk::runtime::{Progress, Target};
use runedesk::store::{Library, SecretLink, SecretOwner, Store};
use runedesk::ui::Event;

#[test]
fn typing_a_name_and_pressing_enter_connects_once() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    let connects = desktop.connects();
    assert_eq!(connects.len(), 1);
    assert_eq!(connects[0].target.session.fields.name, "nas");

    // From an open tab the same search is one shortcut away, and a session
    // that is already open comes to the front instead of opening twice.
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("build");
    desktop.press(Key::Enter);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("na");
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Search sessions or commands"), "Escape closes it at once");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    let names: Vec<_> =
        desktop.connects().iter().map(|it| it.target.session.fields.name.clone()).collect();
    assert_eq!(names, ["nas", "build"]);
}

#[test]
fn enter_opens_what_was_typed_even_within_one_frame() {
    let mut desktop = Desktop::new(Options::default());
    desktop.window.event(egui::Event::Text("nas".into()));
    desktop.window.key_press(Key::Enter);
    desktop.window.step();
    desktop.window.run_ok();
    assert_eq!(desktop.connects()[0].target.session.fields.name, "nas");
}

#[test]
fn arrows_choose_and_the_search_survives_a_visit_to_a_tab() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("servers");
    assert_eq!(desktop.listed(), ["build", "nas"]);
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects()[0].target.session.fields.name, "nas");
    desktop.click("Sessions");
    assert_eq!(desktop.listed(), ["build", "nas"]);
    assert_eq!(desktop.selected().as_deref(), Some("nas"));
}

#[test]
fn a_new_session_is_saved_and_survives_a_restart() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    desktop.fill("Host", "2001:db8::7");
    desktop.fill("Username", "ünï");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("dev@build.example");
    assert_eq!(desktop.selected().as_deref(), Some("fresh"), "the list points at the new one");
    assert!(desktop.connects().is_empty(), "saving is not connecting");

    let desktop = desktop.restart();
    assert_eq!(desktop.listed(), ["lab", "build", "nas", "búnker 東京", "fresh"]);
    assert!(desktop.shows("ünï@[2001:db8::7]:22"));
}

#[test]
fn saving_twice_in_a_row_makes_one_session() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    desktop.fill("Host", "fresh.example");
    desktop.fill("Username", "dev");
    for _ in 0..2 {
        desktop.window.key_press_modifiers(CTRL, Key::S);
    }
    desktop.wait_for("dev@fresh.example");
    // The library answers in order, so a second one would be saved before this star.
    desktop.press(Key::F);
    desktop.wait_until_saved("the star", |library| {
        library.sessions.iter().any(|it| it.fields.name == "fresh" && it.fields.favorite)
    });
    assert_eq!(desktop.saved().sessions.len(), 5);
}

#[test]
fn an_edit_is_about_the_same_session_and_the_next_form_is_empty() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    let connect = desktop.connects().remove(0);
    desktop.report(&connect, Progress::Opened);
    desktop.press_with(CTRL, Key::W);
    desktop.wait_for("Just now");
    let id = connect.target.session.id;
    let before = desktop.saved().session(&id).unwrap().clone();

    desktop.focus_list();
    desktop.press(Key::E);
    desktop.replace("Host", "192.0.2.77");
    desktop.replace("Port", "0");
    desktop.press_with(CTRL, Key::S);
    assert!(desktop.shows("Use a port from 1 to 65535."));
    desktop.replace("Port", "2200");
    desktop.press_with(CTRL, Key::S);
    let library = desktop.wait_until_saved("the new address", |library| {
        library.sessions.iter().any(|it| it.fields.host == "192.0.2.77")
    });
    let after = library.session(&id).unwrap();
    assert_eq!((after.fields.port, library.sessions.len()), (2200, 4));
    assert_eq!((after.created_at, after.last_used_at), (before.created_at, Some(NOW)));

    desktop.press_with(CTRL, Key::N);
    for (field, value) in [("Name", ""), ("Host", ""), ("Port", "22"), ("Username", "")] {
        assert_eq!(desktop.value(field).as_deref(), Some(value), "{field}");
    }
}

#[test]
fn a_session_can_be_edited_from_its_details_with_the_keyboard() {
    let mut desktop = Desktop::new(Options::default());
    desktop.focus_list();
    desktop.press(Key::Space);
    desktop.focus("Edit");
    desktop.press(Key::Enter);
    assert_eq!(desktop.value("Name").as_deref(), Some("lab"));
    assert!(desktop.connects().is_empty(), "Enter was for the button");
}

#[test]
fn a_session_for_files_is_saved_as_its_form_says() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("archive");
    desktop.fill("Host", "archive.example");
    desktop.fill("Username", "dev");
    for (protocol, port) in [("RDP", "3389"), ("SFTP", "22")] {
        desktop.click(protocol);
        assert_eq!(desktop.value("Port").as_deref(), Some(port));
    }
    desktop.click("Key file");
    desktop.press_with(CTRL, Key::S);
    assert!(desktop.shows("Choose a private key file."));
    desktop.deliver(Event::Picked(Pick::KeyFile, Some("/home/dev/.ssh/synthetic".into())));
    desktop.click("More options");
    desktop.fill("Folder", "Storage");
    desktop.fill("Tags", "prod, , web");
    desktop.press_with(CTRL, Key::S);

    let library = desktop.wait_until_saved("the session", |library| library.sessions.len() == 5);
    let fields = library.sessions.into_iter().map(|it| it.fields);
    let fields = fields.into_iter().find(|fields| fields.name == "archive").unwrap();
    assert_eq!((fields.protocol, fields.port), (Protocol::Sftp, 22));
    assert_eq!(fields.auth_method, AuthMethod::Key);
    let key = fields.ssh.and_then(|ssh| ssh.key_path);
    assert_eq!(key.as_deref(), Some("/home/dev/.ssh/synthetic"));
    assert_eq!(fields.folder.as_deref(), Some("Storage"));
    assert_eq!(fields.tags, ["prod", "web"]);
}

#[test]
fn a_terminal_can_start_in_a_folder_on_the_server() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("tools");
    desktop.fill("Host", "tools.example");
    desktop.fill("Username", "dev");
    desktop.click("Local");
    desktop.fill("Start in folder", "~/local");
    desktop.click("SSH");
    assert_eq!(desktop.value("Start in folder").as_deref(), Some(""));
    assert!(!desktop.shows("Browse…"));
    desktop.fill("Start in folder", "relative");
    desktop.click("Save");
    assert!(desktop.shows("Start the path with /"));
    desktop.replace("Start in folder", r"/srv\app");
    desktop.click("Save");
    assert!(desktop.shows("without backslashes or control characters"));
    let folder = "~/Joe's $work";
    desktop.replace("Start in folder", folder);
    desktop.click("More options");
    desktop.fill("Folder", "Builds");
    desktop.fill("Command to run after connecting", "pwd");
    desktop.press_with(CTRL, Key::Enter);
    desktop.wait_for("Close tools");
    let first = desktop.connects().remove(0);
    let fields = &first.target.session.fields;
    assert_eq!(fields.folder.as_deref(), Some("Builds"));
    assert_eq!(fields.working_directory.as_deref(), Some(folder));
    assert_eq!(fields.ssh.as_ref().unwrap().startup_command.as_deref(), Some("pwd"));

    desktop.report(&first, Progress::Opened);
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("duplicate");
    desktop.press(Key::Enter);
    let copy = desktop.connects().remove(1);
    assert_eq!(copy.target.session.fields.working_directory.as_deref(), Some(folder));
    desktop.click("Sessions");
    desktop.fill("Search sessions or commands", "$work");
    assert_eq!(desktop.listed(), ["tools"]);
    desktop.focus_list();
    desktop.press(Key::E);
    assert_eq!(desktop.value("Start in folder").as_deref(), Some(folder));
    for protocol in ["SFTP", "RDP"] {
        desktop.click(protocol);
        assert!(!desktop.shows("Start in folder"));
    }
    desktop.click("Save");
    desktop.wait_until_saved("only the folder in the list", |library| {
        let fields = &library.session(&first.target.session.id).unwrap().fields;
        fields.protocol == Protocol::Rdp
            && fields.working_directory.is_none()
            && fields.folder.as_deref() == Some("Builds")
    });
}

#[test]
fn save_and_connect_waits_until_the_profile_is_saved() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    desktop.fill("Host", "fresh.example");
    desktop.fill("Username", "dev");
    desktop.press_with(CTRL, Key::Enter);
    desktop.wait_for("Close fresh");
    let connects = desktop.connects();
    assert_eq!(connects.len(), 1);
    assert!(desktop.saved().session(&connects[0].target.session.id).is_some());
}

#[test]
fn mistakes_are_named_and_nothing_is_saved() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.press_with(CTRL, Key::Enter);
    for problem in ["Enter a name.", "Enter a host name or address.", "Enter a username."] {
        assert!(desktop.shows(problem), "{problem}");
    }
    assert_eq!((desktop.saved().sessions.len(), desktop.connects().len()), (4, 0));
}

#[test]
fn leaving_a_changed_form_asks_first() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.press(Key::Escape);
    assert!(!desktop.shows("New session, "), "an untouched form just closes");
    assert_eq!(desktop.listed().len(), 4);

    desktop.press_with(CTRL, Key::N);
    desktop.type_text("half");
    desktop.press(Key::Escape);
    assert!(desktop.shows("Discard your changes?"));
    desktop.press(Key::Enter);
    desktop.click("Keep editing");
    assert_eq!(desktop.value("Name").as_deref(), Some("half"), "Enter did not agree to it");
    desktop.press(Key::Escape);
    desktop.click("Discard");
    assert_eq!(desktop.listed().len(), 4);
}

#[test]
fn an_edit_keeps_the_saved_password_until_it_is_replaced_or_forgotten() {
    let mut desktop = Desktop::new(Options::default());
    let password = |desktop: &Desktop| {
        let library = desktop.saved();
        let id = library
            .sessions
            .iter()
            .find(|it| it.fields.host == "fresh.example")
            .unwrap()
            .id
            .clone();
        library.secrets.get(&SecretOwner::SessionPassword(id)).cloned()
    };
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    desktop.fill("Host", "fresh.example");
    desktop.fill("Username", "dev");
    desktop.fill("Password", "synthetic-1");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("dev@fresh.example");
    let first = password(&desktop);
    assert!(matches!(first, Some(SecretLink::Stored(_))));

    desktop.focus_list();
    desktop.press(Key::E);
    desktop.type_text("er");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("dev@fresh.example");
    assert_eq!(desktop.selected().as_deref(), Some("fresher"));
    assert_eq!(password(&desktop), first, "an empty field changes nothing");

    desktop.focus_list();
    desktop.press(Key::E);
    desktop.click("Forget the saved value");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("dev@fresh.example");
    assert_eq!(password(&desktop), None);
}

#[test]
fn filters_narrow_the_list_and_keep_a_valid_selection() {
    let mut desktop = Desktop::new(Options::default());
    assert_eq!(desktop.selected().as_deref(), Some("lab"));
    desktop.click("Filters");
    desktop.click("Favorites");
    assert_eq!(desktop.listed(), ["build"]);
    assert_eq!(desktop.selected().as_deref(), Some("build"));
    assert!(desktop.shows("Filters (1)"));

    desktop.fill("Search sessions or commands", "nothing is called this");
    assert!(desktop.shows("No sessions found"));
    assert_eq!(desktop.selected(), None);
}

#[test]
fn the_order_changes_from_the_keyboard_and_is_kept() {
    let mut desktop = Desktop::new(many(4));
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    desktop.wait_until("the order changes", |window| listed(window)[0] == "host-0001");
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    desktop.wait_until("the order changes", |window| listed(window)[1] == "host-0002");
    let changed = ["host-0001", "host-0002", "host-0000", "host-0003"];
    assert_eq!(desktop.listed(), changed);

    // A search shows its own order, so there is nothing to move.
    desktop.type_text("host");
    let found = desktop.listed();
    desktop.press_with(Modifiers::ALT, Key::ArrowDown);
    assert_eq!(desktop.listed(), found);
    assert_eq!(desktop.restart().listed(), changed);
}

#[test]
fn a_row_can_be_dragged_to_a_new_place() {
    let mut desktop = Desktop::new(Options::default());
    let place = |name| desktop.row(name).rect().center();
    let (from, to) = (place("lab"), place("nas") + egui::vec2(0.0, 12.0));
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at((from + to.to_vec2()) / 2.0);
    desktop.window.run_ok();
    desktop.window.hover_at(to);
    desktop.window.run_ok();
    desktop.window.drop_at(to);
    desktop.wait_until("the row lands", |window| listed(window)[0] == "build");
    assert_eq!(desktop.listed(), ["build", "nas", "lab", "búnker 東京"]);
    assert!(desktop.connects().is_empty());
}

#[test]
fn deleting_asks_first_and_moves_on_to_a_neighbor() {
    let mut desktop = Desktop::new(many(3));
    desktop.focus_list();
    desktop.press(Key::Delete);
    assert!(desktop.shows("Delete host-0000?"));
    desktop.press(Key::Escape);
    assert_eq!(desktop.listed().len(), 3);

    desktop.press(Key::Delete);
    desktop.click("Delete session");
    desktop.wait_until("the row goes away", |window| listed(window).len() == 2);
    assert_eq!(desktop.selected().as_deref(), Some("host-0001"));
    assert_eq!(desktop.restart().listed(), ["host-0001", "host-0002"]);
}

#[test]
fn deleting_a_connected_session_says_so_and_leaves_its_tab() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press(Key::Enter);
    desktop.click("Sessions");
    desktop.focus_list();
    desktop.press(Key::Delete);
    assert!(desktop.shows("It is connected right now."));
    desktop.click("Delete session");
    desktop.wait_until("the row goes away", |window| listed(window).len() == 3);
    assert!(desktop.shows("Close lab"));

    let connect = desktop.connects().remove(0);
    desktop.report(&connect, Progress::Opened);
    // Anything the library has to say about it comes before this answer.
    desktop.row("build").click();
    desktop.window.run_ok();
    desktop.press(Key::F);
    desktop.wait_until("the star is saved", |window| {
        window.query_all_by_label("Add to favorites").count() == 3
    });
    assert!(!desktop.shows("no longer exists"), "using a deleted profile is not a mistake");
}

#[test]
fn starring_and_details_work_from_the_list() {
    let mut desktop = Desktop::new(Options::default());
    desktop.focus_list();
    desktop.press(Key::F);
    desktop.wait_until("the star is saved", |window| {
        window.query_all_by_label("Remove from favorites").count() == 2
    });
    desktop.press(Key::Space);
    assert!(desktop.shows("Close details"));
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Close details"));
    desktop.press_with(CTRL, Key::B);
    assert!(desktop.shows("Close details"));
}

#[test]
fn only_a_connection_that_opened_counts_as_used() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    let first = desktop.connects().remove(0);
    let last_used =
        |desktop: &Desktop| desktop.saved().session(&first.target.session.id).unwrap().last_used_at;
    desktop.report(&first, Progress::Failed("no route to host".into()));
    assert!(desktop.shows("no route to host"));
    assert_eq!(last_used(&desktop), None);

    desktop.press(Key::R);
    let second = desktop.connects().remove(1);
    desktop.report(&first, Progress::Opened);
    assert_eq!(last_used(&desktop), None, "the first attempt no longer has a say");
    desktop.report(&second, Progress::Opened);
    desktop.press_with(CTRL, Key::W);
    desktop.wait_for("Just now");
    assert_eq!(last_used(&desktop), Some(NOW));
}

#[test]
fn testing_an_address_changes_nothing_that_is_saved() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let (answer, wait) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        use std::io::Write;
        for stream in server.incoming() {
            wait.recv().ok();
            stream.unwrap().write_all(b"SSH-2.0-synthetic\r\n").ok();
        }
    });
    let mut desktop = Desktop::new(Options::default());
    let before = desktop.saved();
    desktop.press_with(CTRL, Key::N);
    desktop.fill("Host", "127.0.0.1");
    desktop.replace("Port", &port.to_string());
    desktop.press_with(CTRL, Key::T);
    answer.send(()).unwrap();
    desktop.wait_for("SSH-2.0-synthetic");
    desktop.replace("Port", "22");
    assert!(!desktop.shows("SSH-2.0-synthetic"), "it was about another address");
    desktop.replace("Port", &port.to_string());

    // An answer to an address that has changed since is not shown.
    desktop.press_with(CTRL, Key::T);
    desktop.fill("Host", ".invalid");
    answer.send(()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    desktop.window.run_ok();
    assert!(!desktop.shows("SSH-2.0-synthetic"));
    assert_eq!(desktop.saved(), before);
}

#[test]
fn an_unknown_address_can_become_a_session() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("root@203.0.113.9:2222");
    desktop.click("New session for root@203.0.113.9:2222");
    let value = |label| desktop.value(label);
    assert_eq!(value("Host").as_deref(), Some("203.0.113.9"));
    assert_eq!(value("Port").as_deref(), Some("2222"));
    assert_eq!(value("Username").as_deref(), Some("root"));
}

#[test]
fn an_incomplete_import_has_to_be_finished_before_connecting() {
    let mut desktop =
        Desktop::new(Options { fixture: Some("incomplete-import.json"), ..Options::default() });
    desktop.press(Key::Enter);
    assert!(desktop.connects().is_empty());
    assert!(desktop.shows("bastion cannot connect yet. Enter a username."));
}

#[test]
fn ssh_config_hosts_are_previewed_before_they_are_imported() {
    let mut desktop = Desktop::new(Options::default());
    // “nas” is saved with this address, but only for SFTP.
    let config = "Host edge\r\n  HostName edge.example\r\n  User ops\r\n\r\n\
                  Host nas-shell\r\n  HostName 192.0.2.25\r\n  User dev\r\n\r\n\
                  Host *\r\n  ProxyCommand calc\r\n";
    preview(&mut desktop, config, "Import 2 hosts");
    assert_eq!(desktop.saved().sessions.len(), 4, "a preview saves nothing");
    desktop.click("Import 2 hosts");
    desktop.wait_until("the hosts are listed", |window| listed(window).len() == 6);
    assert!(desktop.shows("ops@edge.example:22"));

    // The message about it does not lie on the menu.
    desktop.wait_for("Imported 2 hosts.");
    preview(&mut desktop, config, "Import 0 hosts");
    assert!(desktop.shows("ops@edge.example:22 · already saved"));
}

/// Reads `config` as the SSH config of this account, until its preview says `button`.
fn preview(desktop: &mut Desktop, config: &str, button: &str) {
    std::fs::create_dir_all(desktop.home().join(".ssh")).unwrap();
    std::fs::write(desktop.home().join(".ssh/config"), config).unwrap();
    desktop.click("New folder or import");
    desktop.click("Import SSH config…");
    desktop.wait_for(button);
}

#[test]
fn jump_hosts_in_an_ssh_config_come_along() {
    let mut desktop = Desktop::new(Options { fixture: None, ..Options::default() });
    desktop.click("Start empty");
    let config = "Host build\n  HostName build.internal\n  User dev\n  ProxyJump gate\n\
                  Host gate\n  HostName gate.example\n  User ops\n";
    preview(&mut desktop, config, "Import 2 hosts");
    assert!(desktop.shows("dev@build.internal:22 · through gate"));
    desktop.click("gate");
    assert!(desktop.is_checked("gate"), "the other one would not connect without it");
    desktop.click("build");
    desktop.click("gate");
    desktop.wait_for("Import 0 hosts");
    desktop.click("build");
    desktop.click("Import 2 hosts");
    let named = |library: &Library, name: &str| {
        library.sessions.iter().find(|session| session.fields.name == name).unwrap().clone()
    };
    let library = desktop.wait_until_saved("both", |library| library.sessions.len() == 2);
    let gate = named(&library, "gate");
    assert_eq!(named(&library, "build").fields.through, Some(gate.id.clone()));

    // A jump host that is saved already is not saved once more.
    let config = format!("{config}Host later\n  User dev\n  ProxyJump gate\n");
    desktop.wait_until("the hosts are listed", |window| listed(window).len() == 2);
    preview(&mut desktop, &config, "Import 1 host");
    desktop.click("Import 1 host");
    let library = desktop.wait_until_saved("the new one", |library| library.sessions.len() == 3);
    assert_eq!(named(&library, "later").fields.through, Some(gate.id));

    // Behind another jump host, the same address is another computer.
    let config = "Host inner\n  HostName build.internal\n  User dev\n  ProxyJump west\n\
                  Host west\n  HostName west.example\n  User ops\n\
                  Host deep\n  User dev\n  ProxyJump inner\n";
    desktop.wait_until("the hosts are listed", |window| listed(window).len() == 3);
    preview(&mut desktop, config, "Import 3 hosts");
    desktop.click("Import 3 hosts");
    let library = desktop.wait_until_saved("the others", |library| library.sessions.len() == 6);
    let inner = named(&library, "inner");
    assert_eq!(inner.fields.through, Some(named(&library, "west").id));
    assert_eq!(named(&library, "deep").fields.through, Some(inner.id), "and not build");
}

/// Shows the form of a listed session.
fn edit(desktop: &mut Desktop, name: &str) {
    desktop.row(name).click();
    desktop.window.run_ok();
    desktop.focus_list();
    desktop.press(Key::E);
}

#[test]
fn a_session_connects_through_the_jump_host_that_its_form_names() {
    let mut desktop = Desktop::new(sessions(vec![synthetic("gate"), synthetic("build")]));
    edit(&mut desktop, "build");
    assert!(desktop.shows("Test"));
    desktop.click("Connect through");
    desktop.click("gate");
    assert!(desktop.shows("RuneDesk signs in there first"));
    assert!(!desktop.shows("Test"), "this computer may not reach it, or reach another one");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_until_saved("the jump host", |library| {
        library.sessions.iter().any(|session| session.fields.through.is_some())
    });
    desktop.wait_until("the list is back", |window| listed(window).len() == 2);
    desktop.press(Key::Space);
    assert!(desktop.shows("Connects through gate"));

    desktop.row("build").click();
    desktop.window.run_ok();
    desktop.focus_list();
    desktop.press(Key::Enter);
    let connect = desktop.connects().pop().unwrap();
    let name = |target: &Target| target.session.fields.name.clone();
    assert_eq!(name(&connect.target), "build");
    assert_eq!(connect.jump_hosts.iter().map(name).collect::<Vec<_>>(), ["gate"]);
}

#[test]
fn jump_hosts_never_lead_in_a_circle() {
    let mut desktop = Desktop::new(behind_a_gate());
    edit(&mut desktop, "gate");
    assert!(!desktop.shows("Connect through"), "the only other session is behind it");
    desktop.press(Key::Escape);
    edit(&mut desktop, "build");
    desktop.click("Connect through");
    desktop.click("No jump host");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_until_saved("the direct way", |library| {
        library.sessions.iter().all(|session| session.fields.through.is_none())
    });
}

#[test]
fn a_jump_host_in_use_is_not_deleted() {
    let mut desktop = Desktop::new(behind_a_gate());
    desktop.row("gate").click();
    desktop.window.run_ok();
    desktop.focus_list();
    desktop.press(Key::Delete);
    assert!(desktop.shows("This session is a jump host"));
    assert!(desktop.shows("Choose another way to connect for build first."));
    assert!(!desktop.shows("Delete session"));
    desktop.press(Key::Escape);
    assert!(!desktop.shows("This session is a jump host"));
    assert_eq!(desktop.saved().sessions.len(), 2);
}

#[test]
fn a_session_does_not_start_while_its_jump_host_needs_something() {
    let gate = SessionFields { username: None, ..synthetic("gate") };
    let mut desktop = Desktop::new(behind(gate));
    desktop.type_text("build");
    desktop.press(Key::Enter);
    assert!(desktop.connects().is_empty());
    assert!(desktop.shows("Its jump host gate needs details: Enter a username."));
}

#[test]
fn connecting_again_says_that_the_jump_host_misses_something() {
    let gate = SessionFields { username: None, ..synthetic("gate") };
    let mut desktop = Desktop::new(sessions(vec![gate, synthetic("build")]));
    let connect = desktop.open("build");
    desktop.report(&connect, Progress::Ended(None));
    desktop.click("Edit session");
    desktop.click("Connect through");
    desktop.click("gate");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_until("the list is back", |window| !listed(window).is_empty());
    desktop.press_with(CTRL, Key::Tab);
    desktop.click("Connect again");
    assert_eq!(desktop.connects().len(), 1, "only the one from before");
    assert!(desktop.shows("Its jump host gate needs details: Enter a username."));
}

#[test]
fn the_first_run_imports_an_old_profile_after_a_preview() {
    let mut desktop = Desktop::new(Options {
        fixture: None,
        found: Some("mixed-protocols.json"),
        ..Options::default()
    });
    let source = std::fs::read(harness::fixture_path("mixed-protocols.json")).unwrap();
    desktop.click("Import existing RuneDesk data");
    desktop.wait_for("Ready to import");
    assert!(desktop.saved().is_empty());
    desktop.click("Import");
    desktop.wait_until("the sessions are listed", |window| listed(window).len() == 4);
    let after = std::fs::read(harness::fixture_path("mixed-protocols.json")).unwrap();
    assert_eq!(after, source, "the old profile is only read");
}

#[test]
fn help_and_the_picker_give_the_keyboard_back() {
    let mut desktop = Desktop::new(Options::default());
    desktop.focus_list();
    desktop.press(Key::F1);
    assert!(desktop.shows("Everywhere except on a remote desktop"));
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Keyboard shortcuts"));
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("Servers"), "the list has the keyboard again");

    desktop.press_with(CTRL, Key::N);
    desktop.press_with(CTRL, Key::K);
    assert!(desktop.shows("Search sessions or commands"));
    desktop.press(Key::Escape);
    assert!(desktop.is_focused("Name"));
}

#[test]
fn arrows_choose_in_the_picker_too() {
    let mut desktop = Desktop::new(Options::default());
    desktop.click("Settings");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("servers");
    assert_eq!(desktop.listed(), ["build", "nas"]);
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Enter);
    let names: Vec<_> =
        desktop.connects().into_iter().map(|it| it.target.session.fields.name).collect();
    assert_eq!(names, ["nas"]);
}

#[test]
fn a_drop_outside_the_rows_moves_nothing_later() {
    let mut desktop = Desktop::new(many(50));
    desktop.focus_list();
    for _ in 0..30 {
        desktop.press(Key::ArrowDown);
    }
    let from = desktop.row("host-0025").rect().center();
    desktop.window.drag_at(from);
    desktop.window.run_ok();
    desktop.window.hover_at(egui::pos2(from.x, 60.0));
    desktop.window.run_ok();
    desktop.window.drop_at(egui::pos2(from.x, 60.0));
    desktop.window.run_ok();
    let before = order(&desktop);
    // The list went along while the pointer was above it.
    let another = desktop.listed()[3].clone();
    desktop.row(&another).click();
    desktop.window.run_ok();
    // The library answers in order, so a move would be saved before this star.
    desktop.press(Key::F);
    desktop.wait_for("Remove from favorites");
    assert_eq!(order(&desktop), before);
}

#[test]
fn a_thousand_sessions_draw_only_the_rows_in_view() {
    let mut desktop = Desktop::new(many(1000));
    assert!(desktop.listed().len() < 30, "{} rows in the list", desktop.listed().len());
    desktop.type_text("host-0777");
    assert_eq!(desktop.listed()[0], "host-0777");
    desktop.press(Key::Enter);
    desktop.press_with(CTRL, Key::K);
    assert!(desktop.listed().len() < 30, "{} rows in the picker", desktop.listed().len());
    for _ in 0..30 {
        desktop.press(Key::PageDown);
    }
    assert!(desktop.listed().contains(&desktop.selected().unwrap()), "it scrolls along");
}

#[test]
fn shift_that_is_still_down_does_not_stop_enter_from_connecting() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("build");
    desktop.press_with(Modifiers::SHIFT, Key::Enter);
    assert_eq!(desktop.connects().len(), 1);
}

#[test]
fn one_known_host_is_forgotten_and_the_others_stay() {
    let options = Options { fixture: Some("known-hosts.json"), ..Options::default() };
    let mut desktop = Desktop::new(options);
    let before = desktop.saved().known_hosts;
    let gone = before.last().unwrap().clone();
    desktop.click("Settings");
    let button = format!("Forget {}", runedesk::model::host_port(&gone.host, gone.port));
    desktop.click(&button);
    desktop.wait_gone(&button);
    let left: Vec<_> =
        before.into_iter().filter(|host| !host.is_at(&gone.host, gone.port)).collect();
    assert_eq!(left.len(), 2);
    assert_eq!(desktop.saved().known_hosts, left);
}

#[test]
fn deleting_far_down_the_list_stays_there() {
    let mut desktop = Desktop::new(many(50));
    desktop.focus_list();
    for _ in 0..30 {
        desktop.press(Key::ArrowDown);
    }
    desktop.press(Key::Delete);
    desktop.click("Delete session");
    desktop.wait_until("the row goes away", |window| {
        !listed(window).contains(&"host-0030".to_owned())
    });
    assert_eq!(desktop.selected().as_deref(), Some("host-0031"));
    assert!(desktop.listed().contains(&"host-0031".to_owned()), "and it is in view");
}

#[test]
fn another_new_session_does_not_replace_an_unsaved_one() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("half");
    desktop.press_with(CTRL, Key::N);
    assert!(desktop.shows("Discard your changes?"));
    desktop.press_with(CTRL, Key::N);
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Discard your changes?"), "Escape keeps the form");
    assert_eq!(desktop.value("Name").as_deref(), Some("half"));

    desktop.press_with(CTRL, Key::K);
    desktop.type_text("new session");
    desktop.press(Key::Enter);
    assert!(desktop.shows("Discard your changes?"));
    desktop.click("Discard");
    assert_eq!(desktop.listed().len(), 4);
}

#[test]
fn keys_reach_only_the_dialog_in_front() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::N);
    desktop.press(Key::F1);
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Keyboard shortcuts"));
    assert_eq!(desktop.value("Name").as_deref(), Some(""), "the form is still there");

    desktop.fill("Name", "kept");
    desktop.fill("Host", "kept.example");
    desktop.fill("Username", "dev");
    desktop.press(Key::Escape);
    desktop.press_with(CTRL, Key::S);
    assert!(desktop.shows("Discard your changes?"));
    assert_eq!(desktop.saved().sessions.len(), 4);
    desktop.click("Discard");

    desktop.type_text("");
    desktop.press(Key::Enter);
    let connect = desktop.connects().remove(0);
    desktop.report(&connect, Progress::Failed("no route to host".into()));
    desktop.press_with(CTRL, Key::K);
    desktop.window.key_press(Key::B);
    desktop.type_text("b");
    desktop.window.key_press(Key::R);
    desktop.type_text("r");
    assert_eq!(desktop.connects().len(), 1, "typing R in the picker is not a retry");
}

#[test]
fn a_row_menu_has_the_keyboard_while_it_is_open() {
    let mut desktop = Desktop::new(Options::default());
    desktop.right_click("nas");
    assert!(desktop.shows("Copy address"));
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("nas"), "the list does not move");
    desktop.press(Key::Delete);
    assert!(!desktop.shows("Delete nas?"), "and nothing else happens to it");
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Copy address"));
    desktop.press(Key::ArrowUp);
    assert_eq!(desktop.selected().as_deref(), Some("build"), "the list has the keyboard again");

    desktop.press_with(Modifiers::SHIFT, Key::F10);
    assert!(desktop.shows("Copy address"));
    desktop.press(Key::Enter);
    let names: Vec<_> =
        desktop.connects().iter().map(|it| it.target.session.fields.name.clone()).collect();
    assert_eq!(names, ["build"], "the first item of its menu is Connect");
}

#[test]
fn opening_a_failed_session_tries_it_again_as_it_is_now() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    let first = desktop.connects().remove(0);
    desktop.report(&first, Progress::Failed("no route to host".into()));
    desktop.click("Sessions");
    desktop.press(Key::E);
    desktop.replace("Host", "fixed.example");
    desktop.press_with(CTRL, Key::Enter);
    desktop.wait_for("Close nas");
    desktop.wait_for("Connecting…");
    assert!(!desktop.shows("no route to host"));
    let connects = desktop.connects();
    assert_eq!(connects.len(), 2);
    assert_eq!(connects[1].target.session.fields.host, "fixed.example");
}

#[test]
fn a_test_from_an_earlier_form_is_not_shown_in_the_next() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let mut desktop = Desktop::new(Options::default());
    let start_test = |desktop: &mut Desktop, host: &str| {
        desktop.press_with(CTRL, Key::N);
        desktop.fill("Host", host);
        desktop.replace("Port", &port.to_string());
        desktop.press_with(CTRL, Key::T);
    };
    start_test(&mut desktop, "127.0.0.1");
    desktop.press(Key::Escape);
    desktop.click("Discard");
    // Reserved for documentation, so it never answers.
    start_test(&mut desktop, "192.0.2.1");
    // Long enough for the silent server's answer to arrive.
    std::thread::sleep(std::time::Duration::from_millis(900));
    desktop.window.run_ok();
    assert!(!desktop.shows("127.0.0.1:"));
}

#[test]
fn leaving_a_session_gives_the_list_the_keyboard() {
    let leave: [fn(&mut Desktop); 3] = [
        |desktop| desktop.click("Sessions"),
        |desktop| desktop.press_with(CTRL, Key::W),
        |desktop| desktop.press_with(CTRL, Key::Tab),
    ];
    for leave in leave {
        let mut desktop = Desktop::new(Options::default());
        desktop.press(Key::Enter);
        assert!(desktop.listed().is_empty(), "a session is in front");
        leave(&mut desktop);
        desktop.press(Key::ArrowDown);
        assert_eq!(desktop.selected().as_deref(), Some("Servers"));
    }
    let mut desktop = Desktop::new(Options::default());
    // Searching again starts over instead of adding to the last search.
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    desktop.click("Sessions");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("build");
    assert_eq!(desktop.listed(), ["build"]);
}

#[test]
fn keys_for_tabs_and_new_sessions_work_from_the_other_screens() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press(Key::Enter);
    desktop.click("Settings");
    desktop.press_with(CTRL, Key::W);
    assert!(desktop.shows("Close lab"), "there is no tab in front to close");
    assert!(desktop.ended().is_empty());
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    assert_eq!(desktop.value("Name").as_deref(), Some("fresh"));
}

#[test]
fn closing_the_last_tab_returns_to_the_list_and_stops_its_connection() {
    let mut desktop = Desktop::new(Options::default());
    desktop.click("Settings");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    let connection = desktop.connects()[0].connection;
    assert!(desktop.ended().is_empty());
    desktop.press_with(CTRL, Key::W);
    assert_eq!(desktop.listed().len(), 4, "not back to the settings");
    assert_eq!(desktop.ended(), [connection]);
}

#[test]
fn a_saved_address_is_found_and_an_unknown_one_is_offered_everywhere() {
    let mut desktop = Desktop::new(Options::default());
    desktop.type_text("dev@build.example:2222");
    assert_eq!(desktop.listed(), ["build"]);

    desktop.click("Settings");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("root@203.0.113.9:2222");
    desktop.press(Key::Enter);
    assert_eq!(desktop.value("Host").as_deref(), Some("203.0.113.9"));

    let mut empty = Desktop::new(Options { fixture: None, ..Options::default() }.locked());
    empty.wait_for("Start empty");
    empty.click("Start empty");
    empty.type_text("lock");
    assert_eq!(empty.listed(), ["Lock RuneDesk"], "what Enter does is on screen");
    empty.press(Key::Enter);
    assert!(empty.shows(LOCKED));
}

#[test]
fn what_matters_stays_inside_a_small_window() {
    const LONG: &str = "a-session-name-that-is-much-longer-than-the-drawer-is-wide";
    let tabs: Vec<_> = (0..12).map(|number| format!("tab-{number:02}")).collect();
    let names = tabs.iter().map(String::as_str).chain([LONG]);
    let mut desktop = Desktop::new(sessions(names.map(synthetic).collect()));
    for tab in &tabs {
        desktop.press_with(CTRL, Key::K);
        desktop.type_text(tab);
        desktop.press(Key::Enter);
        desktop.window.run_ok();
    }
    let settings = desktop.place("Settings");
    assert!(desktop.place("Close tab-11").right() <= settings.left(), "the front tab is in view");

    desktop.click("Sessions");
    desktop.press_with(CTRL, Key::K);
    desktop.type_text(LONG);
    desktop.press_with(CTRL, Key::B);
    assert!(desktop.place("Close details").right() <= 1024.0);
}

#[test]
fn settings_say_where_everything_is_and_who_hears_of_it() {
    let mut desktop = Desktop::new(Options::default());
    desktop.click("Settings");
    assert!(desktop.shows("/home/dev/.local/share/runedesk/native"));
    assert!(desktop.shows("RuneDesk asks GitHub once a day, which sees your IP address"));
}

#[test]
fn colors_change_as_soon_as_someone_chooses_them() {
    let mut desktop = Desktop::new(Options::default());
    let colors = |desktop: &Desktop| {
        let theme = fastframe_ui::tokens(&desktop.window.ctx);
        (theme.background, theme.primary.background)
    };
    desktop.click("Settings");
    let (dark, purple) = colors(&desktop);
    for (choice, other) in [("Accent color", "Cyan"), ("Theme", "Light")] {
        desktop.click(choice);
        desktop.click(other);
    }
    let library = desktop.wait_until_saved("the choices", |library| {
        library.settings.theme == Theme::Light && library.settings.accent == Accent::Cyan
    });
    desktop.settle();
    let (light, cyan) = colors(&desktop);
    assert!(light.r() > 200 && dark.r() < 50, "{light:?} instead of {dark:?}");
    assert_ne!(purple, cyan);

    let desktop = desktop.restart();
    assert_eq!(colors(&desktop), (light, cyan));
    assert_eq!(desktop.saved().settings, library.settings);
}

#[test]
fn preferences_apply_at_once_and_defaults_leave_sessions_alone() {
    let mut desktop =
        Desktop::new(Options { fixture: Some("shared-credentials.json"), ..Options::default() });
    desktop.click("Settings");
    desktop.click("Verify it is you before each reveal");
    desktop.wait_until("the setting is saved", |window| {
        let label = "Verify it is you before each reveal";
        let node = window.get_by_role_and_label(egui::Role::Switch, label);
        node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::False)
    });
    assert!(!desktop.saved().settings.require_os_auth);

    let mut desktop = desktop.restart();
    desktop.click("Settings");
    desktop.click("Restore default settings");
    assert!(!desktop.saved().settings.require_os_auth, "asks first");
    desktop.click("Restore defaults");
    desktop.wait_until("the setting is back", |window| {
        let label = "Verify it is you before each reveal";
        let node = window.get_by_role_and_label(egui::Role::Switch, label);
        node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    });
    desktop.click("Sessions");
    assert_eq!(desktop.listed().len(), 4);
    assert_eq!(desktop.saved().settings, runedesk::model::Settings::default());
}

/// The names of all sessions in the saved order.
fn order(desktop: &Desktop) -> Vec<String> {
    desktop.saved().sessions.into_iter().map(|session| session.fields.name).collect()
}

fn synthetic(name: &str) -> SessionFields {
    let mut fields = SessionDraft::new().fields;
    fields.name = name.into();
    fields.host = format!("{name}.example");
    fields.username = Some("dev".into());
    fields
}

/// A library with only these sessions.
fn sessions(sessions: Vec<SessionFields>) -> Options {
    let sessions = sessions.into_iter().map(|fields| (SessionId::generate(), fields)).collect();
    let prepare = |store: &mut Store| store.create_sessions(sessions, NOW).unwrap();
    Options { fixture: None, prepare: Box::new(prepare), ..Options::default() }
}

/// A jump host, and a session that connects through it.
fn behind(gate: SessionFields) -> Options {
    let prepare = |store: &mut Store| {
        let through = Some(store.create_session(gate, NOW).unwrap());
        store.create_session(SessionFields { through, ..synthetic("build") }, NOW).unwrap();
    };
    Options { fixture: None, prepare: Box::new(prepare), ..Options::default() }
}

fn behind_a_gate() -> Options {
    behind(synthetic("gate"))
}

fn many(count: usize) -> Options {
    sessions((0..count).map(|number| synthetic(&format!("host-{number:04}"))).collect())
}

/// Pictures for people to look at: `cargo test --test ui_flows -- --ignored`.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    harness::draw(scenes());
}

fn scenes() -> Vec<Scene> {
    const LARGE: Vec2 = Vec2::new(1440.0, 900.0);
    let small: fn() -> Options = Options::default;
    let light: fn() -> Options = || Options {
        size: LARGE,
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.theme = runedesk::model::Theme::Light;
            settings.accent = runedesk::model::Accent::Purple;
            store.save_settings(&settings).unwrap();
        }),
        ..Options::default()
    };
    vec![
        ("sessions", small, |_| {}),
        ("sessions-light", light, |_| {}),
        ("sessions-details", small, |desktop| {
            desktop.press(Key::ArrowDown);
            desktop.focus_list();
            desktop.press(Key::Space);
        }),
        ("search", small, |desktop| desktop.type_text("se")),
        ("search-address", small, |desktop| desktop.type_text("root@203.0.113.9:2222")),
        ("filters", small, |desktop| desktop.click("Filters")),
        ("row-menu", small, |desktop| {
            desktop.window.get_all_by_label("More actions").nth(1).unwrap().click();
            desktop.window.run_ok();
        }),
        ("delete", small, |desktop| {
            desktop.focus_list();
            desktop.press(Key::Delete);
        }),
        (
            "welcome",
            || Options { fixture: None, found: Some("mixed-protocols.json"), ..Options::default() },
            |_| {},
        ),
        (
            "empty",
            || Options { fixture: None, ..Options::default() },
            |desktop| {
                desktop.click("Start empty");
            },
        ),
        ("editor-new", small, |desktop| desktop.press_with(CTRL, Key::N)),
        ("editor-errors", small, |desktop| {
            desktop.press_with(CTRL, Key::N);
            desktop.press_with(CTRL, Key::S);
        }),
        ("editor-more-light", light, |desktop| {
            desktop.press_with(CTRL, Key::N);
            desktop.click("Key file");
            desktop.click("More options");
        }),
        ("palette-over-tab", small, |desktop| {
            desktop.press(Key::Enter);
            desktop.press_with(CTRL, Key::K);
        }),
        ("editor-jump-host", behind_a_gate, |desktop| edit(desktop, "build")),
        ("jump-host-in-use", behind_a_gate, |desktop| {
            desktop.focus_list();
            desktop.press(Key::Delete);
        }),
        ("import-jump-host", small, |desktop| {
            let config = "Host inner\n  HostName inner.internal\n  User dev\n  ProxyJump gate\n\
                          Host gate\n  HostName gate.example\n  User ops\n";
            preview(desktop, config, "Import 2 hosts");
        }),
        ("connecting", small, |desktop| desktop.press(Key::Enter)),
        (
            "welcome-preview",
            || Options {
                fixture: None,
                found: Some("shared-credentials.json"),
                ..Options::default()
            },
            |desktop| {
                desktop.click("Import existing RuneDesk data");
                desktop.wait_for("Ready to import");
            },
        ),
        ("settings", small, |desktop| desktop.click("Settings")),
        ("settings-light", light, |desktop| desktop.click("Settings")),
        ("shortcuts", small, |desktop| desktop.press(Key::F1)),
        (
            "shortcuts-mac",
            || Options { os: OperatingSystem::Mac, ..Options::default() },
            |desktop| {
                desktop.press(Key::F1);
                desktop.window.get_by_label_contains("copies the selection").scroll_to_me();
            },
        ),
        ("sessions-200-percent", || Options { scale: 2.0, ..Options::default() }, |_| {}),
    ]
}
