//! The files of a server in the window: which folder is on the screen, what is
//! asked before something changes, and what stays when connections come and go.

mod harness;
mod server;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Role, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use harness::{CTRL, Desktop, Options, Scene};
use runedesk::files::{
    Answer, Contents, Entry, FileName, Kind, Listing, Order, Preview, RemotePath, Ticket, Transfer,
    Work,
};
use runedesk::model::{Protocol, SessionDraft, SessionFields};
use runedesk::platform::files::Local;
use runedesk::runtime::{Connect, Input, Progress};
use runedesk::store::Store;
use runedesk::terminal::Lookup;
use server::{PASSWORD, Server, USER};

const CTRL_SHIFT: Modifiers = CTRL.plus(Modifiers::SHIFT);
const HOME: &str = "/home/dev";
/// 2 March 2026, 04:05:06 UTC.
const CHANGED: i64 = 1_772_424_306_000;

fn path(text: &str) -> RemotePath {
    RemotePath::new(text)
}

fn list(folder: &str) -> Work {
    Work::List(Some(path(folder)))
}

/// An entry by what it is called: `docs/` is a folder and `www@` a link.
fn entry(name: &str) -> Entry {
    let (name, kind) = match (name.strip_suffix('/'), name.strip_suffix('@')) {
        (Some(name), _) => (name, Kind::Folder),
        (_, Some(name)) => (name, Kind::Link),
        _ => (name, Kind::File),
    };
    let mode = if kind == Kind::Folder { 0o755 } else { 0o644 };
    Entry {
        name: FileName::typed(name).unwrap(),
        kind,
        size: Some(2_300),
        modified: Some(CHANGED),
        mode: Some(mode),
    }
}

fn listing(folder: &str, names: &[&str]) -> Listing {
    let entries = names.iter().map(|name| entry(name)).collect();
    Listing::new(path(folder), path(HOME), entries, 0)
}

const AT_HOME: [&str; 6] = ["docs/", "site@", ".profile", "big.iso", "notes.txt", "src/"];

/// One connection, and what the window wants from it.
struct Host {
    connect: Connect,
}

impl Host {
    /// The orders since the last time.
    fn orders(&self, desktop: &Desktop) -> Vec<Order> {
        let inputs = desktop.inputs(&self.connect).into_iter();
        let orders = inputs.filter_map(|input| match input {
            Input::Files(order) => Some(order),
            _ => None,
        });
        orders.collect()
    }

    /// The only new work since the last time. It may take the place of older one.
    fn order(&self, desktop: &Desktop) -> (Ticket, Work) {
        match self.orders(desktop).as_slice() {
            [Order::Start(ticket, work)] | [Order::Stop(_), Order::Start(ticket, work)] => {
                (*ticket, work.clone())
            }
            other => panic!("expected one order, not {other:?}"),
        }
    }

    fn answer(&self, desktop: &mut Desktop, ticket: Ticket, answer: Answer) {
        desktop.report(&self.connect, Progress::Files(ticket, answer));
    }

    /// Lets the window go to a folder, which it has to have asked for.
    fn arrive(&self, desktop: &mut Desktop, folder: &str, names: &[&str]) {
        let (ticket, work) = self.order(desktop);
        assert!(matches!(work, Work::List(_) | Work::Open(_)), "{work:?}");
        self.answer(desktop, ticket, Answer::Listed(listing(folder, names)));
    }
}

/// A session that only has files, in the folder where people start.
fn nas(options: Options) -> (Desktop, Host) {
    let mut desktop = Desktop::new(options);
    let remote = Host { connect: desktop.open("nas") };
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    (desktop, remote)
}

/// A session with a shell and its files beside it.
fn build(options: Options) -> (Desktop, Host) {
    let mut desktop = Desktop::new(options);
    let remote = Host { connect: desktop.open("build") };
    desktop.click("Files");
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    (desktop, remote)
}

/// What the terminal got. Its size and what is asked beside it do not count.
fn typed(desktop: &Desktop, remote: &Host) -> String {
    let inputs = desktop.inputs(&remote.connect);
    let is_known = |input: &Input| {
        matches!(input, Input::Keys(_) | Input::Resized | Input::Metrics(_) | Input::Follow(_))
    };
    assert!(inputs.iter().all(is_known), "{inputs:?}");
    let keys = inputs.into_iter().filter_map(|input| match input {
        Input::Keys(bytes) => Some(String::from_utf8(bytes).unwrap()),
        _ => None,
    });
    keys.collect()
}

fn download(from: &str, to: &str) -> Work {
    Work::Transfer(Transfer::Download { from: path(from), to: PathBuf::from(to) })
}

fn upload(from: &str, to: &str, replace: bool) -> Work {
    Work::Transfer(Transfer::Upload { from: PathBuf::from(from), to: path(to), replace })
}

/// Chooses something in the menu of a row.
fn in_menu(desktop: &mut Desktop, row: &str, item: &str) {
    desktop.right_click(row);
    desktop.click(item);
}

/// Asks for a file from the menu of its row and says where it goes.
fn start_download(desktop: &mut Desktop, name: &str, to: &str) {
    in_menu(desktop, name, "Download…");
    assert_eq!(desktop.choose(Some(Path::new(to))), Local::New(name.to_owned()));
}

fn click_terminal(desktop: &mut Desktop) {
    let terminal = desktop.window.get_by_role(Role::Terminal).rect().center();
    desktop.drag(terminal, terminal);
    desktop.window.run_ok();
}

fn connect_again(desktop: &mut Desktop) -> Host {
    desktop.click("Connect again");
    let again = Host { connect: desktop.connects().pop().unwrap() };
    desktop.report(&again.connect, Progress::Opened);
    again
}

fn start_upload(desktop: &mut Desktop, from: &str) {
    desktop.click("Upload a file");
    assert_eq!(desktop.choose(Some(Path::new(from))), Local::Existing);
}

#[test]
fn a_shell_shows_its_files_when_someone_asks_and_never_notices() {
    let mut desktop = Desktop::new(Options::default());
    let remote = Host { connect: desktop.open("build") };
    assert_eq!(remote.orders(&desktop), [], "nothing is asked before anyone wants to see it");
    desktop.click("Files");
    assert!(desktop.shows("Opening the files…"));
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    assert_eq!(desktop.listed(), ["docs", "src", "big.iso", "notes.txt", "site"]);

    for _ in 0..2 {
        desktop.click("Files");
        assert_eq!(desktop.listed(), [""; 0]);
        desktop.click("Files");
        assert_eq!(desktop.listed().len(), 5, "it is where it was");
        assert_eq!(typed(&desktop, &remote), "", "and asks for nothing again");
    }
    assert_eq!(desktop.connects().len(), 1);
    assert_eq!(desktop.ended(), []);
}

#[test]
fn a_session_for_files_shows_them_at_once_and_has_no_terminal() {
    let (mut desktop, remote) = nas(Options::default());
    assert!(desktop.shows("Split"));
    for shell_only in ["Search the output", "Files"] {
        assert!(desktop.window.query_by_role_and_label(Role::Button, shell_only).is_none());
    }
    assert!(desktop.window.query_by_role(Role::Terminal).is_none());
    desktop.click("Session menu");
    assert!(desktop.shows("Full screen"));
    assert!(!desktop.shows("Larger text"));
    desktop.press(Key::Escape);

    assert_eq!(desktop.selected().as_deref(), Some("docs"));
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("src"), "the list has the keyboard");
    assert_eq!(typed(&desktop, &remote), "");
}

#[test]
fn the_files_come_and_go_from_the_keyboard_and_give_it_back() {
    let mut desktop = Desktop::new(Options::default());
    let remote = Host { connect: desktop.open("build") };
    desktop.press_with(CTRL_SHIFT, Key::B);
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    let ways = [(Modifiers::NONE, Key::Escape), (CTRL, Key::B), (CTRL_SHIFT, Key::B)];
    for (place, (modifiers, key)) in ways.into_iter().enumerate() {
        desktop.press(Key::ArrowDown);
        assert_eq!(desktop.selected().as_deref(), Some(["src", "big.iso", "notes.txt"][place]));
        assert_eq!(typed(&desktop, &remote), "", "the arrows are for the files");
        desktop.press_with(modifiers, key);
        assert_eq!(desktop.listed(), [""; 0], "{key:?}");
        desktop.type_text("ls");
        assert_eq!(typed(&desktop, &remote), "ls", "the shell has the keyboard again");
        desktop.press_with(CTRL_SHIFT, Key::B);
    }
    // Without the shift it is what tmux and others wait for.
    desktop.click("Files");
    desktop.press_with(CTRL, Key::B);
    assert_eq!(typed(&desktop, &remote), "\u{2}");
    assert_eq!(desktop.listed(), [""; 0]);
}

#[test]
fn a_click_in_the_terminal_takes_the_keyboard_back_and_leaves_the_files_open() {
    let (mut desktop, remote) = build(Options::default());
    let terminal = desktop.window.get_by_role(Role::Terminal).rect().center();
    desktop.drag(terminal, terminal);
    desktop.window.run_ok();
    desktop.press(Key::Enter);
    assert_eq!(typed(&desktop, &remote), "\r");
    assert_eq!(desktop.listed().len(), 5);
    desktop.right_click("src");
    desktop.press(Key::Escape);
    desktop.press(Key::Enter);
    assert_eq!(remote.order(&desktop).1, Work::Open(path("/home/dev/src")));
}

#[test]
fn a_tap_that_is_over_at_once_counts_like_any_other_click_in_the_terminal() {
    let (mut desktop, remote) = build(Options::default());
    let terminal = desktop.window.get_by_role(Role::Terminal).rect().center();
    desktop.click_at(terminal, 1);
    desktop.window.run_ok();
    desktop.type_text("ls");
    desktop.press(Key::Enter);
    assert_eq!(typed(&desktop, &remote), "ls\r");
}

#[test]
fn files_that_come_late_do_not_take_the_keyboard_from_the_shell() {
    let mut desktop = Desktop::new(Options::default());
    let remote = Host { connect: desktop.open("build") };
    desktop.click("Files");
    let (ticket, _) = remote.order(&desktop);
    assert!(desktop.is_focused("Files"), "they have it from the start");
    click_terminal(&mut desktop);
    desktop.type_text("rm ");
    remote.answer(&mut desktop, ticket, Answer::Listed(listing(HOME, &AT_HOME)));
    desktop.type_text("old");
    assert_eq!(typed(&desktop, &remote), "rm old");

    desktop.report(&remote.connect, Progress::Ended(None));
    desktop.click("Files");
    desktop.click("Files");
    let again = connect_again(&mut desktop);
    let (ticket, _) = again.order(&desktop);
    desktop.type_text("ls");
    again.answer(&mut desktop, ticket, Answer::Listed(listing(HOME, &AT_HOME)));
    desktop.type_text(" -l");
    assert_eq!(typed(&desktop, &again), "ls -l");
}

#[test]
fn an_open_menu_has_the_keyboard() {
    let deep = "/a/b/c/d/e/f/g/h";
    for (menu, item) in [("More file actions", "New folder…"), ("Folders above", "a")] {
        for open in [build, nas] {
            let (mut desktop, remote) = open(Options::default());
            desktop.press(Key::Enter);
            remote.arrive(&mut desktop, deep, &["one", "two"]);
            desktop.click(menu);
            desktop.press(Key::ArrowDown);
            let is_open = |desktop: &Desktop| {
                desktop.window.query_by_role_and_label(Role::MenuItem, item).is_some()
            };
            assert!(is_open(&desktop), "{menu}");
            desktop.press(Key::Escape);
            assert!(!is_open(&desktop), "{menu}");
            assert_eq!(typed(&desktop, &remote), "", "{menu}");
        }
    }
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, deep, &["one", "two"]);
    desktop.click("Folders above");
    desktop.click("b");
    assert_eq!(remote.order(&desktop).1, list("/a/b"));
}

#[test]
fn the_list_has_the_keyboard_after_its_menu() {
    let (mut desktop, remote) = build(Options::default());
    desktop.click("More file actions");
    desktop.click("New folder…");
    desktop.click("Cancel");
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("src"));
    desktop.click("More file actions");
    desktop.click("Show hidden files");
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some(".profile"));
    assert_eq!(typed(&desktop, &remote), "");
}

#[test]
fn a_button_of_the_files_leaves_the_keyboard_where_it_was() {
    let (mut desktop, remote) = build(Options::default());
    desktop.click("Refresh");
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("src"));
    desktop.press_with(CTRL, Key::K);
    desktop.press(Key::Escape);
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("big.iso"), "also after something else");
    // The menu of a row can reach out of the drawer.
    desktop.click("More actions for src");
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Escape);
    desktop.press(Key::ArrowUp);
    assert_eq!(desktop.selected().as_deref(), Some("docs"), "after its menu");
    assert_eq!(typed(&desktop, &remote), "");

    click_terminal(&mut desktop);
    desktop.click("Refresh");
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    desktop.type_text("l");
    desktop.press_with(CTRL, Key::K);
    desktop.press(Key::Escape);
    desktop.type_text("s");
    assert_eq!(typed(&desktop, &remote), "ls");
}

#[test]
fn a_menu_opens_from_the_keyboard_and_from_its_button() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press_with(Modifiers::SHIFT, Key::F10);
    assert!(desktop.shows("Copy path"), "from the keyboard");
    assert!(!desktop.shows("Download…"), "a folder is not one file");
    desktop.press(Key::Escape);
    desktop.press(Key::Escape);
    desktop.click("More actions for notes.txt");
    desktop.click("Download…");
    assert_eq!(desktop.choose(None), Local::New("notes.txt".to_owned()));
    assert_eq!(remote.orders(&desktop), []);

    // Nothing is there to have one, and the wish for it does not wait.
    desktop.right_click("docs");
    desktop.press(Key::Escape);
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, "/home/dev/docs", &[]);
    desktop.press_with(Modifiers::SHIFT, Key::F10);
    desktop.press(Key::Backspace);
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    assert!(!desktop.shows("Copy path"));
}

#[test]
fn a_menu_is_only_ever_about_the_file_it_was_opened_on() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::F5);
    let (ticket, _) = remote.order(&desktop);
    desktop.right_click("big.iso");
    let same = Answer::Listed(listing(HOME, &AT_HOME));
    remote.answer(&mut desktop, ticket, same);
    assert!(desktop.shows("Copy path"), "it is still there");
    desktop.press(Key::Escape);
    desktop.press(Key::F5);
    let (ticket, _) = remote.order(&desktop);
    desktop.right_click("big.iso");
    remote.answer(&mut desktop, ticket, Answer::Listed(listing(HOME, &["notes.txt"])));
    assert!(!desktop.shows("Copy path"), "the file is gone");

    // Another folder can have something with the same name.
    desktop.click("Parent folder");
    let (ticket, _) = remote.order(&desktop);
    desktop.right_click("notes.txt");
    remote.answer(&mut desktop, ticket, Answer::Listed(listing("/home", &["notes.txt", "dev/"])));
    assert!(!desktop.shows("Copy path"));
}

#[test]
fn a_menu_does_not_go_on_to_a_folder_with_the_same_name() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::F5);
    remote.arrive(&mut desktop, HOME, &["dev/"]);
    desktop.click("Parent folder");
    let (ticket, _) = remote.order(&desktop);
    desktop.right_click("dev");
    assert!(desktop.shows("Copy path"));
    remote.answer(&mut desktop, ticket, Answer::Listed(listing("/home", &["dev/"])));
    assert_eq!(desktop.selected().as_deref(), Some("dev"), "the one that contains the other");
    assert!(!desktop.shows("Copy path"));
}

#[test]
fn a_question_is_never_below_the_transfers_that_run() {
    let (mut desktop, remote) = nas(Options::default());
    for name in ["big.iso", "notes.txt", "site"] {
        start_download(&mut desktop, name, name);
    }
    remote.orders(&desktop);
    start_upload(&mut desktop, "new.txt");
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Exists);
    let place = |name| desktop.place(name).top();
    assert!(place("Replace new.txt") < place("Stop big.iso"), "only the first ones are seen");
    desktop.click("Replace new.txt");
    let (_, work) = remote.order(&desktop);
    let Work::Transfer(Transfer::Upload { replace, .. }) = work else { panic!("{work:?}") };
    assert!(replace);
}

#[test]
fn a_menu_for_nothing_does_not_open_later() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, "/home/dev/docs", &[]);
    desktop.press_with(Modifiers::SHIFT, Key::F10);
    desktop.press(Key::F5);
    remote.arrive(&mut desktop, "/home/dev/docs", &["a.txt"]);
    assert_eq!(desktop.selected().as_deref(), Some("a.txt"));
    assert!(!desktop.shows("Copy path"));
}

#[test]
fn a_click_beside_the_rows_is_about_the_list_and_not_about_a_file() {
    let (mut desktop, remote) = build(Options::default());
    click_terminal(&mut desktop);
    let list = desktop.window.get_by_role_and_label(Role::ListBox, "Files").rect();
    let below = list.center_bottom() - Vec2::new(0.0, 20.0);
    click_at(&mut desktop, below, PointerButton::Primary);
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("src"));
    assert_eq!(typed(&desktop, &remote), "");
    click_at(&mut desktop, below, PointerButton::Secondary);
    assert!(!desktop.shows("Copy path"));
}

fn click_at(desktop: &mut Desktop, place: Pos2, button: PointerButton) {
    for pressed in [true, false] {
        let modifiers = Modifiers::NONE;
        desktop.window.event(Event::PointerButton { pos: place, button, pressed, modifiers });
    }
    desktop.window.run_ok();
}

#[test]
fn a_page_is_a_page_and_the_selection_stays_in_sight() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    let names: Vec<_> = (0..200).map(|number| format!("{number:03}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    remote.arrive(&mut desktop, "/many", &names);
    let page = desktop.listed().len();
    desktop.press(Key::PageDown);
    let place: usize = desktop.selected().unwrap().parse().unwrap();
    assert!(place + 3 > page && place <= page, "{place} of {page}");
    // `selected` only finds rows that are drawn.
    desktop.press(Key::PageDown);
    assert_eq!(desktop.selected().unwrap().parse(), Ok(2 * place));
}

#[test]
fn everything_has_its_place_even_in_a_small_window() {
    let size = Vec2::new(720.0, 480.0);
    let (mut desktop, remote) = build(Options { size, ..Options::default() });
    for name in ["big.iso", "notes.txt", "site"] {
        start_download(&mut desktop, name, "D:/x");
    }
    for order in remote.orders(&desktop) {
        let Order::Start(ticket, _) = order else { panic!() };
        remote.answer(&mut desktop, ticket, Answer::Moved { done: 1 << 20, total: 4 << 20 });
    }
    let bars: Vec<_> =
        desktop.window.query_all_by_role(Role::ProgressIndicator).map(|bar| bar.rect()).collect();
    let status = desktop.window.get_by_label_contains("5 items · 1 hidden").rect().top();
    assert_eq!(bars.len(), 3);
    assert!(bars.iter().all(|bar| bar.bottom() <= status), "{bars:?} above {status}");

    // A long reason, and a click on the buttons above it while a message is there.
    desktop.press(Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    let reason = format!("Could not open “/{}”. It is not there.", "long/".repeat(150));
    remote.answer(&mut desktop, ticket, Answer::Failed(reason));
    let list = desktop.window.get_by_role_and_label(Role::ListBox, "Files").rect();
    assert!(list.height() > 40.0, "{list:?}");
}

#[test]
fn a_message_leaves_the_buttons_of_the_files_free() {
    let (mut desktop, remote) = build(Options::default());
    start_download(&mut desktop, "notes.txt", "D:/notes.txt");
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert!(desktop.shows("Downloaded notes.txt."));
    desktop.click("Upload a file");
    desktop.choose(None);
    desktop.click("Close the drawer");
    assert_eq!(desktop.listed(), [""; 0]);
}

#[test]
fn a_profile_can_go_without_files() {
    let mut desktop = Desktop::new(Options::default());
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("build");
    desktop.focus_list();
    desktop.press(Key::E);
    desktop.click("More options");
    desktop.click("Offer the files on the server (SFTP)");
    desktop.press_with(CTRL, Key::S);
    let saved = desktop.wait_until_saved("the profile", |library| {
        let build = library.sessions.iter().find(|session| session.fields.name == "build");
        build.is_some_and(|build| !build.fields.offers_files())
    });
    let build = saved.sessions.iter().find(|session| session.fields.name == "build").unwrap();
    assert_eq!(build.fields.ssh.as_ref().unwrap().sftp_enabled, Some(false));

    let remote = Host { connect: desktop.open("build") };
    assert!(desktop.window.query_by_role_and_label(Role::Button, "Files").is_none());
    desktop.press_with(CTRL_SHIFT, Key::B);
    assert!(desktop.shows("No forwards yet") || desktop.shows("db.example"), "the drawer is there");
    assert_eq!(remote.orders(&desktop), [], "but nothing of the files");
}

#[test]
fn folders_open_and_lead_back_to_where_someone_was() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Enter);
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, Work::Open(path("/home/dev/src")));
    assert_eq!(desktop.listed().len(), 5, "nothing blinks meanwhile");
    assert!(desktop.shows("Opening src…"));
    let inside = listing("/home/dev/src", &["main.rs", "deep/"]);
    remote.answer(&mut desktop, ticket, Answer::Listed(inside));
    assert_eq!(desktop.listed(), ["deep", "main.rs"]);
    assert_eq!(desktop.selected().as_deref(), Some("deep"));

    desktop.press(Key::Backspace);
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, list(HOME));
    remote.answer(&mut desktop, ticket, Answer::Listed(listing(HOME, &AT_HOME)));
    assert_eq!(desktop.selected().as_deref(), Some("src"), "where someone came from");

    desktop.click("Parent folder");
    remote.arrive(&mut desktop, "/home", &["dev/", "guest/"]);
    desktop.window.get_by_role_and_label(Role::Link, "/").click();
    desktop.window.run_ok();
    assert_eq!(remote.order(&desktop).1, list("/"));
}

#[test]
fn the_top_folder_has_nothing_above_it() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.window.get_by_role_and_label(Role::Link, "/").click();
    desktop.window.run_ok();
    remote.arrive(&mut desktop, "/", &["home/"]);
    assert!(!desktop.is_enabled("Parent folder"));
    desktop.press(Key::Backspace);
    assert_eq!(remote.orders(&desktop), []);
}

#[test]
fn a_double_click_opens_and_one_click_selects() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.row("big.iso").click();
    desktop.window.run_ok();
    assert_eq!(desktop.selected().as_deref(), Some("big.iso"));
    assert_eq!(remote.orders(&desktop), []);
    let pos = desktop.row("big.iso").rect().center();
    desktop.click_at(pos, 2);
    desktop.window.run_ok();
    assert_eq!(remote.order(&desktop).1, Work::Open(path("/home/dev/big.iso")));
}

#[test]
fn only_the_last_place_someone_wanted_counts() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    let (docs, _) = remote.order(&desktop);
    desktop.press(Key::ArrowDown);
    desktop.press(Key::Enter);
    let (src, _) = remote.order(&desktop);
    let late = |name| Answer::Listed(listing("/home/dev/docs", &[name]));
    remote.answer(&mut desktop, docs, late("before.txt"));
    assert_eq!(desktop.listed().len(), 5, "someone changed their mind about it");
    remote.answer(&mut desktop, src, Answer::Listed(listing("/home/dev/src", &["main.rs"])));
    remote.answer(&mut desktop, docs, late("after.txt"));
    remote.answer(&mut desktop, docs, Answer::Failed("Too late to matter.".to_owned()));
    assert_eq!(desktop.listed(), ["main.rs"]);
    assert!(!desktop.shows("Too late"));
}

#[test]
fn a_refresh_keeps_the_selection_and_a_missing_file_gives_it_to_its_neighbor() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::ArrowDown);
    desktop.press(Key::ArrowDown);
    desktop.press(Key::F5);
    remote.arrive(&mut desktop, HOME, &["a-new-one/", "docs/", "src/", "big.iso", "notes.txt"]);
    assert_eq!(desktop.selected().as_deref(), Some("big.iso"));
    desktop.click("Refresh");
    remote.arrive(&mut desktop, HOME, &["a-new-one/", "docs/", "src/", "notes.txt", "zoo"]);
    assert_eq!(desktop.selected().as_deref(), Some("notes.txt"));
}

#[test]
fn a_typed_path_leads_there_from_here_or_from_the_start() {
    for (typed, goes_to) in [
        ("/srv/www", "/srv/www"),
        ("docs/old", "/home/dev/docs/old"),
        ("~", HOME),
        ("~/docs", "/home/dev/docs"),
    ] {
        let (mut desktop, remote) = nas(Options::default());
        desktop.press_with(CTRL, Key::L);
        assert_eq!(desktop.value("Folder to go to").as_deref(), Some(HOME));
        desktop.type_text(typed);
        desktop.press(Key::Enter);
        assert_eq!(remote.order(&desktop).1, list(goes_to), "{typed}");
        desktop.press(Key::ArrowDown);
        assert_eq!(desktop.selected().as_deref(), Some("src"), "the list has the keyboard again");
    }
}

#[test]
fn a_path_that_nobody_changed_is_still_the_same_folder() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    let folder = RemotePath::new(b"/srv/caf\xe9".to_vec());
    let there = Listing::new(folder.clone(), path(HOME), vec![entry("a")], 0);
    remote.answer(&mut desktop, ticket, Answer::Listed(there));
    desktop.press_with(CTRL, Key::L);
    desktop.press(Key::Enter);
    assert_eq!(remote.order(&desktop).1, Work::List(Some(folder)));
}

#[test]
fn escape_only_gives_up_the_path_that_was_typed() {
    let (mut desktop, remote) = build(Options::default());
    desktop.click("More file actions");
    desktop.click("Go to folder…");
    desktop.type_text("/etc");
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Folder to go to"));
    assert_eq!(desktop.listed().len(), 5, "the files stay");
    assert_eq!(remote.orders(&desktop), []);
    desktop.press(Key::Escape);
    assert_eq!(desktop.listed(), [""; 0], "and a second one closes them");
}

#[test]
fn hidden_files_are_counted_until_someone_wants_to_see_them() {
    let (mut desktop, remote) = nas(Options::default());
    assert!(desktop.shows("5 items · 1 hidden"));
    desktop.click("More file actions");
    desktop.click("Show hidden files");
    assert_eq!(desktop.listed()[2..4], [".profile", "big.iso"]);
    assert!(desktop.shows("6 items") && !desktop.shows("hidden ·"));

    let (mut desktop, other) = nas(Options::default());
    desktop.press(Key::Enter);
    other.arrive(&mut desktop, "/home/dev/docs", &[".git/"]);
    assert!(desktop.shows("Only 1 hidden file here"));
    desktop.click("Show hidden files");
    assert_eq!(desktop.listed(), [".git"]);
    drop(remote);
}

#[test]
fn a_folder_without_anything_says_so() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, "/home/dev/docs", &[]);
    assert!(desktop.shows("This folder is empty"));
    desktop.press(Key::Delete);
    desktop.press(Key::F2);
    desktop.press(Key::Enter);
    assert_eq!(remote.orders(&desktop), [], "there is nothing to do anything with");
    desktop.press(Key::Backspace);
    assert_eq!(remote.order(&desktop).1, list(HOME), "and the keyboard still works");
}

#[test]
fn rows_say_as_much_as_there_is_room_for() {
    let (desktop, _remote) = nas(Options::default());
    for part in ["Permissions", "rwxr-xr-x", "2026-03-02 04:05", "2.2 KB"] {
        assert!(desktop.paints(part), "{part}");
    }
    let (desktop, _remote) = build(Options::default());
    assert!(!desktop.paints("Permissions"));
    assert!(desktop.shows("5 items · 1 hidden · rwxr-xr-x · 2026-03-02 04:05"));
    let docs = desktop.row("docs");
    let about = docs.accesskit_node().label().unwrap();
    assert_eq!(about, "docs, folder, 2026-03-02 04:05", "a screen reader gets it too");
}

#[test]
fn what_a_server_leaves_out_or_calls_strangely_is_still_shown() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    let bare = |name: &[u8]| Entry {
        name: FileName::new(name).unwrap(),
        kind: Kind::Other,
        size: None,
        modified: None,
        mode: None,
    };
    let entries = vec![bare(b"r\xe9sum\xe9"), bare("invoice\u{202e}fdp.exe".as_bytes())];
    let mut folder = Listing::new(path("/home/dev/docs"), path(HOME), entries, 3);
    folder.is_cut = true;
    remote.answer(&mut desktop, ticket, Answer::Listed(folder));
    assert_eq!(desktop.listed(), ["invoice\\u{202e}fdp.exe", "r\\xe9sum\\xe9"]);
    assert!(desktop.shows("2 items · 3 left out · more than can be shown"));

    // Nobody should take what stands for a byte for a part of the name.
    desktop.press(Key::ArrowDown);
    desktop.press(Key::F2);
    assert_eq!(desktop.value("Name").as_deref(), Some(""));
    assert!(desktop.shows("Parts of the old name cannot be shown as they are."));
    desktop.press(Key::Enter);
    assert!(desktop.shows("Enter a name."));
    desktop.click("Cancel");
    assert_eq!(remote.orders(&desktop), []);
    in_menu(&mut desktop, "r\\xe9sum\\xe9", "Delete…");
    desktop.click("Delete special file");
    let path = path("/home/dev/docs").join(&FileName::new(b"r\xe9sum\xe9").unwrap());
    let work = Work::Remove { path, kind: Kind::Other };
    assert_eq!(remote.order(&desktop).1, work, "every byte as the server sent it");
}

#[test]
fn a_folder_that_does_not_open_leaves_the_last_one_on_the_screen() {
    let (mut desktop, remote) = build(Options::default());
    desktop.press(Key::Enter);
    let (ticket, work) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Failed("The server does not allow it.".into()));
    assert!(desktop.shows("The server does not allow it."));
    assert_eq!(desktop.listed().len(), 5);
    desktop.click("Try again");
    let (ticket, again) = remote.order(&desktop);
    assert_eq!(again, work);
    remote.answer(&mut desktop, ticket, Answer::Failed("The server does not allow it.".into()));
    desktop.click("Dismiss");
    assert!(!desktop.shows("The server does not allow it."));
    assert_eq!(remote.orders(&desktop), []);

    // It no longer matters to someone who goes on.
    desktop.window.get_by_role_and_label(Role::ListBox, "Files").focus();
    desktop.press(Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Failed("The server does not allow it.".into()));
    assert!(desktop.shows("The server does not allow it."));
    desktop.press(Key::F5);
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    assert!(!desktop.shows("The server does not allow it."));
}

#[test]
fn files_that_do_not_open_at_all_say_why_and_can_be_tried_again() {
    let mut desktop = Desktop::new(Options::default());
    let remote = Host { connect: desktop.open("nas") };
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Failed("The server offers no files.".into()));
    assert!(desktop.shows("The files could not be opened"));
    assert!(desktop.shows("The server offers no files."));
    assert_eq!(remote.orders(&desktop), [], "nobody asked for another try");
    desktop.click("Try again");
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, Work::List(None));
    remote.answer(&mut desktop, ticket, Answer::Listed(listing(HOME, &AT_HOME)));
    assert_eq!(desktop.listed().len(), 5);
}

#[test]
fn a_picture_opens_as_one() {
    let mut desktop = Desktop::new(Options::default());
    let remote = Host { connect: desktop.open("nas") };
    remote.arrive(&mut desktop, HOME, &["photo.JPG"]);
    in_menu(&mut desktop, "photo.JPG", "Open");
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, Work::Open(path("/home/dev/photo.JPG")));
    // What is in a file counts, and not its name. It is as large as there is room for.
    let picture = Answer::Picture(Contents(harness::png(6_000, 3_000)));
    remote.answer(&mut desktop, ticket, picture);
    desktop.wait_gone("Opening the picture…");
    let shown = desktop.window.get_by_role_and_label(Role::Image, "photo.JPG").rect();
    assert!((shown.width() / shown.height() - 2.0).abs() < 0.02, "{shown:?}");
    assert!(desktop.window.ctx.content_rect().contains_rect(shown), "{shown:?}");
    desktop.click("Close");
    assert!(!desktop.shows("photo.JPG, picture"));
    assert_eq!(remote.orders(&desktop), []);
}

const NOTES: &str = "/home/dev/notes.txt";

fn long_text() -> String {
    let line = "The quick brown fox jumps over the lazy dog.\n";
    (1..80).map(|number| format!("{number:3}  {line}")).collect()
}

/// Opens the notes, which have this in them.
fn open_notes(desktop: &mut Desktop, remote: &Host, contents: &[u8], is_cut: bool) {
    in_menu(desktop, "notes.txt", "Open");
    let (ticket, work) = remote.order(desktop);
    assert_eq!(work, Work::Open(path(NOTES)));
    let contents = Contents(contents.to_vec());
    let preview = Preview { file: path(NOTES), contents, is_cut };
    remote.answer(desktop, ticket, Answer::Read(preview));
}

fn notes(desktop: &Desktop) -> String {
    desktop.value("Text of the file").unwrap()
}

/// How the notes are saved.
fn save(contents: &str, before: Option<&str>) -> Work {
    let bytes = |text: &str| Contents(text.as_bytes().to_vec());
    Work::Save { file: path(NOTES), contents: bytes(contents), before: before.map(bytes) }
}

#[test]
fn what_cannot_be_saved_whole_is_only_shown() {
    let (mut desktop, remote) = nas(Options::default());
    for (contents, is_cut, text, reason) in [
        (&b"first\nsecond\n"[..], true, "first\nsecond\n", "This is only the start of the file."),
        (&b"caf\xe9\n"[..], false, "caf\u{fffd}\n", "This file is not in UTF-8"),
    ] {
        open_notes(&mut desktop, &remote, contents, is_cut);
        assert_eq!(notes(&desktop), text);
        assert!(desktop.shows(reason));
        assert!(!desktop.shows("Save"));
        desktop.fill("Text of the file", "changed");
        desktop.press_with(CTRL, Key::S);
        assert_eq!(notes(&desktop), text);
        assert_eq!(remote.orders(&desktop), []);
        // Tab leads out of the text.
        desktop.press(Key::Tab);
        desktop.press(Key::Tab);
        assert!(desktop.is_focused("Close"));
        desktop.press(Key::Escape);
        assert!(!desktop.shows("Text of the file"));
    }
    desktop.press(Key::ArrowUp);
    assert_eq!(desktop.selected().as_deref(), Some("big.iso"), "the list has the keyboard again");
}

#[test]
fn a_text_file_is_changed_and_saved_where_it_is() {
    let (mut desktop, remote) = build(Options::default());
    open_notes(&mut desktop, &remote, b"one\ntwo\n", false);
    assert!(desktop.is_focused("Text of the file"));
    desktop.press_with(CTRL, Key::S);
    assert_eq!(remote.orders(&desktop), [], "there is nothing to save");
    desktop.type_text("zero");
    desktop.press(Key::Enter);
    desktop.press(Key::Tab);
    assert_eq!(notes(&desktop), "zero\n\tone\ntwo\n");
    assert!(desktop.shows("Not saved"));

    desktop.press_with(CTRL, Key::S);
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, save("zero\n\tone\ntwo\n", Some("one\ntwo\n")));
    desktop.type_text("half ");
    desktop.press_with(CTRL, Key::S);
    assert_eq!(remote.orders(&desktop), [], "one at a time");
    remote.answer(&mut desktop, ticket, Answer::Done);
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    assert!(desktop.shows("Not saved"), "someone went on typing");
    desktop.click("Save");
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, save("zero\n\thalf one\ntwo\n", Some("zero\n\tone\ntwo\n")));
    remote.answer(&mut desktop, ticket, Answer::Done);
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    assert!(desktop.shows("Saved") && !desktop.shows("Not saved"));
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Text of the file"), "nothing is left to ask");
    assert_eq!(typed(&desktop, &remote), "", "none of it reached the shell");
}

#[test]
fn an_empty_file_can_be_filled_and_line_ends_stay_as_they_were() {
    let (mut desktop, remote) = nas(Options::default());
    open_notes(&mut desktop, &remote, b"", false);
    desktop.type_text("a");
    desktop.press_with(CTRL, Key::S);
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, save("a", Some("")));
    remote.answer(&mut desktop, ticket, Answer::Done);
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    desktop.click("Close");

    open_notes(&mut desktop, &remote, b"one\r\ntwo\r\n", false);
    assert_eq!(notes(&desktop), "one\ntwo\n");
    desktop.press(Key::Enter);
    desktop.press_with(CTRL, Key::S);
    let (_, work) = remote.order(&desktop);
    assert_eq!(work, save("\r\none\r\ntwo\r\n", Some("one\r\ntwo\r\n")));
}

const README: &str = "/home/dev/README.md";

/// Opens a Markdown file, which has this in it.
fn open_readme(desktop: &mut Desktop, remote: &Host, contents: &str, is_cut: bool) {
    desktop.press(Key::F5);
    remote.arrive(desktop, HOME, &["README.md", "notes.txt"]);
    in_menu(desktop, "README.md", "Open");
    let (ticket, work) = remote.order(desktop);
    assert_eq!(work, Work::Open(path(README)));
    let contents = Contents(contents.as_bytes().to_vec());
    let preview = Preview { file: path(README), contents, is_cut };
    remote.answer(desktop, ticket, Answer::Read(preview));
}

#[test]
fn a_markdown_file_shows_how_it_looks_and_its_text() {
    let (mut desktop, remote) = nas(Options::default());
    open_readme(&mut desktop, &remote, "# Hello\n\nSome **bold** text.\n", false);
    assert!(desktop.shows("Hello") && desktop.shows("Some bold text."));
    assert!(!desktop.shows("Text of the file"));
    desktop.type_text("nothing");
    assert!(!desktop.shows("Not saved"), "nobody types into a preview");

    desktop.click("Text");
    assert_eq!(notes(&desktop), "# Hello\n\nSome **bold** text.\n");
    assert!(desktop.is_focused("Text of the file"));
    desktop.type_text("# New\n\n");
    desktop.press_with(CTRL, Key::E);
    assert!(desktop.shows("New") && desktop.shows("Hello"), "it shows what is not saved yet");
    assert!(desktop.shows("Not saved") && !desktop.shows("Text of the file"));
    desktop.press_with(CTRL, Key::S);
    let (ticket, work) = remote.order(&desktop);
    let contents = |text: &str| Contents(text.as_bytes().to_vec());
    let before = Some(contents("# Hello\n\nSome **bold** text.\n"));
    let after = contents("# New\n\n# Hello\n\nSome **bold** text.\n");
    assert_eq!(work, Work::Save { file: path(README), contents: after, before });
    remote.answer(&mut desktop, ticket, Answer::Done);
    remote.arrive(&mut desktop, HOME, &["README.md", "notes.txt"]);
    assert!(desktop.shows("Saved") && !desktop.shows("Not saved"));

    desktop.press_with(CTRL, Key::E);
    desktop.type_text("More ");
    assert!(notes(&desktop).starts_with("# New\n\nMore # Hello"), "it goes on where it was");
    desktop.click("Preview");
    desktop.press(Key::Escape);
    assert!(desktop.shows("Discard your changes?"));
    desktop.click("Keep editing");
    assert!(!desktop.shows("Text of the file"), "the preview is still there");
    desktop.press(Key::Escape);
    desktop.click("Discard");
    assert!(!desktop.shows("Preview"));
}

#[test]
fn only_markdown_has_a_preview_and_only_with_something_in_it() {
    let (mut desktop, remote) = nas(Options::default());
    open_notes(&mut desktop, &remote, b"# Hello\n", false);
    assert!(!desktop.shows("Preview"));
    desktop.press_with(CTRL, Key::E);
    assert_eq!(notes(&desktop), "# Hello\n");
    desktop.press(Key::Escape);

    open_readme(&mut desktop, &remote, "", false);
    assert!(desktop.is_focused("Text of the file"));
    desktop.press(Key::Escape);

    open_readme(&mut desktop, &remote, "# Start\n", true);
    assert!(desktop.shows("Start") && desktop.shows("This is only the start of the file."));
    desktop.click("Text");
    assert_eq!(notes(&desktop), "# Start\n");
    desktop.press(Key::Escape);

    open_readme(&mut desktop, &remote, &">".repeat(50_000), false);
    assert_eq!(notes(&desktop).len(), 50_000, "drawing it would end RuneDesk");
    desktop.click("Preview");
    assert!(desktop.shows("There is too much in this file to preview it."));
}

#[test]
fn a_link_in_a_preview_only_opens_a_web_address() {
    let (mut desktop, remote) = nas(Options::default());
    let mut open = |link: &str| {
        open_readme(&mut desktop, &remote, link, false);
        let label = desktop.window.get_by_label("a long enough link").rect();
        desktop.click_at(label.left_center() + Vec2::new(10.0, 0.0), 1);
        let opened = desktop.opened();
        desktop.window.run_ok();
        let is_explained = desktop.shows("Only web addresses open from here.");
        desktop.press(Key::Escape);
        (opened, is_explained)
    };
    let web = "https://example.com/a";
    assert_eq!(open(&format!("[a long enough link]({web})")), (Some(web.to_owned()), false));
    for other in ["file:///C:/Windows/System32/calc.exe", "docs/setup.md", "a.md#top", "ssh://a"] {
        assert_eq!(open(&format!("[a long enough link]({other})")), (None, true), "{other}");
    }
}

#[test]
fn every_table_in_a_preview_is_one_of_its_own() {
    let size = Vec2::new(1024.0, 1000.0);
    let (mut desktop, remote) = nas(Options { size, ..Options::default() });
    let table = |name: &str| {
        format!("| {name} | More |\n|---|---|\n| [{name} link](https://{name}.example) | b |\n")
    };
    let text = format!(
        "# Tables\n\n{}\nBetween.\n\n{}\n## Next\n\n{}\n- In a list\n\n{}",
        table("one"),
        table("two"),
        table("three"),
        table("four").lines().map(|line| format!("  {line}\n")).collect::<String>(),
    );
    open_readme(&mut desktop, &remote, &text, false);
    // egui says so on the screen when two things have the same name for it.
    assert!(!desktop.paints("use of"));
    for name in ["one", "two", "three", "four"] {
        let link = desktop.window.get_by_label(&format!("{name} link")).rect();
        desktop.click_at(link.left_center() + Vec2::new(10.0, 0.0), 1);
        assert_eq!(desktop.opened(), Some(format!("https://{name}.example")));
    }
}

#[test]
fn a_preview_works_in_a_window_of_its_own() {
    let (mut desktop, remote) = nas(Options::default());
    let mut child = desktop.detach("nas");
    child.step();
    child.step();
    for _ in 0..3 {
        child.press(Modifiers::NONE, Key::ArrowDown);
    }
    child.press(Modifiers::NONE, Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    let contents = Contents(b"# Hello".to_vec());
    let preview = Preview { file: path(README), contents, is_cut: false };
    remote.answer(&mut desktop, ticket, Answer::Read(preview));
    let settle = |child: &mut harness::Child| (0..4).for_each(|_| child.step());
    settle(&mut child);
    assert!(child.paints("Hello") && !child.paints("# Hello"));
    child.click("Text");
    settle(&mut child);
    assert!(child.paints("# Hello"));
    child.send(Event::Text("# New\n\n".into()));
    child.press(CTRL, Key::E);
    settle(&mut child);
    assert!(child.paints("New") && !child.paints("# New") && child.paints("Not saved"));
}

#[test]
fn a_link_to_a_heading_goes_there() {
    let (mut desktop, remote) = nas(Options::default());
    let space = "Some text.\n\n".repeat(60);
    let text = format!(
        "[to the second one](#the-end-1)\n\n[to nothing](#nowhere)\n\n{space}## The end\n\n\
         {space}## The end\n\nLast words.\n\n[back up](#top)\n\n{space}"
    );
    open_readme(&mut desktop, &remote, &text, false);
    let click = |desktop: &mut Desktop, label: &str| {
        let at = desktop.window.get_by_label(label).rect().left_center() + Vec2::new(10.0, 0.0);
        desktop.click_at(at, 1);
        assert_eq!(desktop.opened(), None);
        desktop.rest();
    };
    let page = desktop.place("Preview").bottom()..desktop.place("Close").top();
    let top = |desktop: &Desktop, label: &str| desktop.window.get_by_label(label).rect().top();
    let start = top(&desktop, "to nothing");
    click(&mut desktop, "to nothing");
    assert!(desktop.shows("This file has no heading “#nowhere”."));
    click(&mut desktop, "to the second one");
    assert!(!desktop.shows("This file has no heading"));
    let words = top(&desktop, "Last words.");
    assert!(page.contains(&words) && words < page.start + 120.0, "{words} in {page:?}");
    click(&mut desktop, "back up");
    assert_eq!(top(&desktop, "to nothing"), start);
}

/// The smallest phone.
fn phone() -> Options {
    let os = egui::os::OperatingSystem::Android;
    Options { os, size: Vec2::new(360.0, 640.0), scale: 2.0, ..Options::default() }
}

#[test]
fn a_preview_fits_on_a_phone() {
    let (mut desktop, remote) = nas(phone());
    open_readme(&mut desktop, &remote, include_str!("../../README.md"), false);
    let window = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 640.0));
    for button in ["Preview", "Text", "Close", "Save"] {
        assert!(window.contains_rect(desktop.place(button)), "{button}");
    }
    desktop.click("Text");
    assert_eq!(notes(&desktop), include_str!("../../README.md").replace("\r\n", "\n"));
}

#[test]
fn a_long_preview_goes_on_by_pages_and_the_next_one_starts_at_its_top() {
    let (mut desktop, remote) = nas(Options::default());
    let long = format!("# Top\n\n{}", "Some text.\n\n".repeat(200));
    let top = |desktop: &Desktop| desktop.window.get_by_label("Top").rect().top();
    open_readme(&mut desktop, &remote, &long, false);
    let start = top(&desktop);
    desktop.press(Key::PageDown);
    desktop.rest();
    assert!(top(&desktop) < start - 200.0);
    desktop.press(Key::PageUp);
    desktop.rest();
    assert_eq!(top(&desktop), start);
    desktop.press(Key::PageDown);
    desktop.rest();
    desktop.press(Key::Escape);
    open_readme(&mut desktop, &remote, &long, false);
    assert_eq!(top(&desktop), start);
}

#[test]
fn a_text_is_not_thrown_away_without_a_question() {
    let (mut desktop, remote) = nas(Options::default());
    open_notes(&mut desktop, &remote, b"one\n", false);
    desktop.type_text("zero ");
    desktop.press(Key::Escape);
    assert!(desktop.shows("Discard your changes?"));
    desktop.press(Key::Enter);
    assert!(desktop.shows("Discard your changes?"), "Enter does not agree to it");
    desktop.press(Key::Escape);
    assert_eq!(notes(&desktop), "zero one\n");
    desktop.type_text("and ");
    assert_eq!(notes(&desktop), "zero and one\n", "it goes on where it was");
    desktop.click("Close");
    desktop.click("Discard");
    assert!(!desktop.shows("Text of the file"));
    assert_eq!(remote.orders(&desktop), []);

    // Nothing of it is left for another file.
    open_notes(&mut desktop, &remote, b"other\n", false);
    desktop.press_with(CTRL, Key::Z);
    assert_eq!(notes(&desktop), "other\n");
    desktop.type_text("an");
    desktop.press_with(CTRL, Key::Z);
    assert_eq!(notes(&desktop), "other\n");
    desktop.press(Key::Escape);
    assert!(!desktop.shows("Discard your changes?"), "it is what it was");
}

#[test]
fn closing_the_main_window_asks_in_the_window_with_the_text() {
    let (mut desktop, remote) = nas(Options::default());
    let mut child = desktop.detach("nas");
    child.step();
    child.step();
    for _ in 0..3 {
        child.press(Modifiers::NONE, Key::ArrowDown);
    }
    child.press(egui::Modifiers::NONE, Key::Enter);
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, Work::Open(path(NOTES)));
    let preview = Preview { file: path(NOTES), contents: Contents(b"one".to_vec()), is_cut: false };
    remote.answer(&mut desktop, ticket, Answer::Read(preview));
    for _ in 0..4 {
        child.step();
    }
    child.send(Event::Text("zero ".into()));
    assert!(!desktop.close_window());
    child.step();
    child.step();
    assert!(child.paints("Discard your changes?"));
    assert!(!desktop.shows("Discard your changes?"));
    child.close();
    desktop.window.input_mut().focused = true;
    desktop.window.run_ok();
    desktop.click("Keep editing");
    assert_eq!(notes(&desktop), "zero one");
}

#[test]
fn closing_the_window_does_not_throw_a_text_away() {
    let (mut desktop, remote) = build(Options::default());
    open_notes(&mut desktop, &remote, b"one\n", false);
    assert!(desktop.close_window(), "there is nothing to lose");
    desktop.type_text("zero ");
    desktop.report(&remote.connect, Progress::Ended(None));
    assert!(desktop.close_window(), "nobody can save it now, and RuneDesk has said so");
    desktop.click("Close the drawer");
    desktop.click("Connect again");
    let again = Host { connect: desktop.connects().pop().unwrap() };
    desktop.open("nas");
    desktop.report(&again.connect, Progress::Opened);
    assert!(!desktop.shows("Text of the file"), "someone is elsewhere");

    assert!(!desktop.close_window());
    again.arrive(&mut desktop, HOME, &AT_HOME);
    assert!(desktop.shows("Discard your changes?"));
    desktop.click("Keep editing");
    assert_eq!(notes(&desktop), "zero one\n");
    assert!(!desktop.close_window());
    desktop.click("Discard");
    assert!(desktop.close_window());
}

#[test]
fn what_someone_else_wrote_is_not_replaced_without_a_question() {
    let (mut desktop, remote) = nas(Options::default());
    open_notes(&mut desktop, &remote, b"one\n", false);
    desktop.type_text("zero ");
    for answer in ["Keep editing", "Save anyway"] {
        desktop.click("Save");
        let (ticket, work) = remote.order(&desktop);
        assert_eq!(work, save("zero one\n", Some("one\n")));
        remote.answer(&mut desktop, ticket, Answer::Changed);
        assert!(desktop.shows("notes.txt has changed on the server"));
        desktop.press(Key::Enter);
        assert_eq!(remote.orders(&desktop), [], "Enter does not agree to it");
        desktop.click(answer);
        assert_eq!(notes(&desktop), "zero one\n");
    }
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, save("zero one\n", None));
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert!(desktop.shows("Saved"));
}

#[test]
fn a_text_that_was_not_saved_stays_with_the_reason() {
    let (mut desktop, remote) = nas(Options::default());
    open_notes(&mut desktop, &remote, b"one\n", false);
    desktop.type_text("zero ");
    desktop.press_with(CTRL, Key::S);
    let (ticket, _) = remote.order(&desktop);
    let reason = "Could not save “/home/dev/notes.txt”. The server does not allow it.";
    remote.answer(&mut desktop, ticket, Answer::Failed(reason.to_owned()));
    assert!(desktop.shows(reason) && desktop.shows("Not saved"));
    assert_eq!(notes(&desktop), "zero one\n");
    desktop.press_with(CTRL, Key::S);
    assert!(!desktop.shows(reason));
    assert_eq!(remote.order(&desktop).1, save("zero one\n", Some("one\n")));
}

#[test]
fn a_text_with_changes_outlives_its_connection() {
    let (mut desktop, remote) = nas(Options::default());
    open_notes(&mut desktop, &remote, b"one\n", false);
    desktop.type_text("zero ");
    desktop.press_with(CTRL, Key::S);
    remote.order(&desktop);
    desktop.report(&remote.connect, Progress::Ended(Some("The line broke.".to_owned())));
    assert!(!desktop.shows("Text of the file"));
    assert!(desktop.shows("What you changed in notes.txt is not saved."));

    let again = connect_again(&mut desktop);
    again.arrive(&mut desktop, HOME, &AT_HOME);
    assert_eq!(notes(&desktop), "zero one\n");
    assert!(!desktop.shows("What you changed in notes.txt is not saved."), "it is back");
    desktop.press_with(CTRL, Key::S);
    let (ticket, work) = again.order(&desktop);
    assert_eq!(work, save("zero one\n", Some("one\n")));
    again.answer(&mut desktop, ticket, Answer::Done);
    assert!(desktop.shows("Saved"));
}

#[test]
fn a_text_from_another_server_is_only_saved_after_a_question() {
    let prepare = |store: &mut Store| {
        let mut create = |name: &str, protocol, through| {
            let mut draft = SessionDraft::new();
            draft.set_protocol(protocol);
            let (name, host) = (name.to_owned(), format!("{name}.example"));
            let username = Some(USER.to_owned());
            let fields = SessionFields { name, host, username, through, ..draft.fields };
            store.create_session(fields, 0).unwrap()
        };
        let gate = create("gate", Protocol::Ssh, None);
        create("nas", Protocol::Sftp, Some(gate));
    };
    let options = Options { fixture: None, prepare: Box::new(prepare), ..Options::default() };
    let (mut desktop, remote) = nas(options);
    open_notes(&mut desktop, &remote, b"one\n", false);
    desktop.type_text("zero ");
    desktop.press_with(CTRL, Key::S);
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Changed);
    assert!(desktop.shows("Save anyway"));
    desktop.report(&remote.connect, Progress::Ended(None));

    // The address of the server is the same, but in another network.
    desktop.click("Sessions");
    desktop.clear("Search sessions or commands");
    desktop.row("gate").click();
    desktop.window.run_ok();
    desktop.focus_list();
    desktop.press(Key::E);
    desktop.replace("Host", "elsewhere.example");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_until_saved("the other gate", |library| {
        library.sessions.iter().any(|session| session.fields.host == "elsewhere.example")
    });
    desktop.press_with(CTRL, Key::Tab);
    let again = connect_again(&mut desktop);
    let (ticket, work) = again.order(&desktop);
    assert_eq!(work, Work::List(None), "nobody has been there yet");
    again.answer(&mut desktop, ticket, Answer::Listed(listing("/root", &[])));
    assert!(!desktop.shows("Save anyway"), "that was about the other server");
    assert_eq!(notes(&desktop), "zero one\n", "nothing is lost");

    desktop.press_with(CTRL, Key::S);
    assert!(desktop.shows("Save notes.txt on this server?"));
    desktop.click("Keep editing");
    assert_eq!(again.orders(&desktop), []);
    desktop.press_with(CTRL, Key::S);
    desktop.click("Save here");
    let (ticket, work) = again.order(&desktop);
    assert_eq!(work, save("zero one\n", None));
    again.answer(&mut desktop, ticket, Answer::Done);
    again.arrive(&mut desktop, "/root", &[]);

    // From now on it is a text like any other.
    desktop.type_text("less than ");
    desktop.press_with(CTRL, Key::S);
    let (_, work) = again.order(&desktop);
    assert!(matches!(work, Work::Save { before: Some(_), .. }), "{work:?}");
}

#[test]
fn a_new_folder_is_selected_once_it_is_there() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.click("More file actions");
    desktop.click("New folder…");
    assert!(desktop.shows("New folder in /home/dev"));
    assert!(desktop.is_focused("Name"));
    for (name, problem) in
        [("", "Enter a name."), ("a/b", "cannot contain a slash"), ("..", "already there")]
    {
        desktop.replace("Name", name);
        desktop.press(Key::Enter);
        assert!(desktop.shows(problem), "{name}");
    }
    assert_eq!(remote.orders(&desktop), []);

    desktop.replace("Name", "docs");
    desktop.press(Key::Enter);
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, Work::CreateFolder(path("/home/dev/docs")));
    desktop.press(Key::Enter);
    assert_eq!(remote.orders(&desktop), [], "one at a time");
    remote.answer(&mut desktop, ticket, Answer::Failed("“docs” is already there.".to_owned()));
    assert!(desktop.shows("“docs” is already there."));
    assert_eq!(desktop.value("Name").as_deref(), Some("docs"), "someone can correct it");

    desktop.replace("Name", "reports");
    desktop.press(Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert!(!desktop.shows("New folder in"));
    remote.arrive(&mut desktop, HOME, &["docs/", "reports/", "src/"]);
    assert_eq!(desktop.selected().as_deref(), Some("reports"));
}

#[test]
fn a_new_name_is_typed_over_the_old_one() {
    let (mut desktop, remote) = build(Options::default());
    in_menu(&mut desktop, "notes.txt", "Rename…");
    assert_eq!(desktop.value("Name").as_deref(), Some("notes.txt"));
    desktop.type_text("ideas.txt");
    desktop.press(Key::Enter);
    let (ticket, work) = remote.order(&desktop);
    let (from, to) = (path("/home/dev/notes.txt"), path("/home/dev/ideas.txt"));
    assert_eq!(work, Work::Rename { from, to });
    remote.answer(&mut desktop, ticket, Answer::Done);
    remote.arrive(&mut desktop, HOME, &["docs/", "ideas.txt", "src/"]);
    assert_eq!(desktop.selected().as_deref(), Some("ideas.txt"));
    assert_eq!(typed(&desktop, &remote), "", "none of it reached the shell");
}

#[test]
fn a_name_can_be_corrected_at_once_and_enter_on_cancel_cancels() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::F2);
    desktop.type_text("src");
    desktop.press(Key::Enter);
    let (ticket, _) = remote.order(&desktop);
    let reason = "There already is something with this name.";
    remote.answer(&mut desktop, ticket, Answer::Failed(reason.to_owned()));
    assert!(desktop.shows(reason) && desktop.is_focused("Name"));
    desktop.type_text("2");
    assert_eq!(desktop.value("Name").as_deref(), Some("src2"));
    desktop.press(Key::Tab);
    desktop.press(Key::Tab);
    assert!(desktop.is_focused("Cancel"));
    desktop.press(Key::Enter);
    assert!(!desktop.shows("Rename docs"));
    assert_eq!(remote.orders(&desktop), []);
}

#[test]
fn nothing_is_deleted_before_someone_agrees_to_exactly_that() {
    let kinds = [
        ("docs", "Delete folder", "only if it is empty", Kind::Folder),
        ("notes.txt", "Delete file", "removed from the server", Kind::File),
        ("site", "Delete link", "What the link leads to stays", Kind::Link),
    ];
    for (name, button, warning, kind) in kinds {
        let (mut desktop, remote) = nas(Options::default());
        desktop.right_click(name);
        desktop.press(Key::Escape);
        desktop.press(Key::Delete);
        assert!(desktop.shows(&format!("Delete {name}?")));
        assert!(desktop.shows(&format!("/home/dev/{name}")));
        assert!(desktop.shows(warning), "{name}");
        desktop.press(Key::Enter);
        assert!(!desktop.shows(&format!("Delete {name}?")));
        assert_eq!(remote.orders(&desktop), [], "Enter is on Cancel");

        desktop.press(Key::Delete);
        desktop.click(button);
        let (ticket, work) = remote.order(&desktop);
        let path = path(HOME).join(&FileName::typed(name).unwrap());
        assert_eq!(work, Work::Remove { path, kind });
        let reason = format!("“{name}” is still in use.");
        remote.answer(&mut desktop, ticket, Answer::Failed(reason.clone()));
        assert!(desktop.shows(&reason));
        assert_eq!(remote.orders(&desktop), []);
    }
}

#[test]
fn a_deleted_file_is_gone_from_the_list() {
    let (mut desktop, remote) = nas(Options::default());
    in_menu(&mut desktop, "big.iso", "Delete…");
    desktop.click("Delete file");
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Done);
    remote.arrive(&mut desktop, HOME, &["docs/", "src/", "notes.txt", "site@"]);
    assert_eq!(desktop.selected().as_deref(), Some("notes.txt"), "what moved up");
}

#[test]
fn what_failed_stays_on_the_screen_until_someone_has_read_it() {
    let (mut desktop, remote) = nas(Options::default());
    in_menu(&mut desktop, "docs", "Delete…");
    desktop.click("Delete folder");
    let (docs, _) = remote.order(&desktop);
    in_menu(&mut desktop, "big.iso", "Delete…");
    desktop.click("Delete file");
    let (big, _) = remote.order(&desktop);
    let reason = "“docs” was not deleted.";
    remote.answer(&mut desktop, docs, Answer::Failed(reason.to_owned()));
    remote.answer(&mut desktop, big, Answer::Done);
    remote.arrive(&mut desktop, HOME, &["docs/", "notes.txt"]);
    assert!(desktop.shows(reason), "the list was only read again");
    in_menu(&mut desktop, "docs", "Open");
    remote.arrive(&mut desktop, "/home/dev/docs", &["a.txt"]);
    assert!(desktop.shows(reason));
    desktop.click("Dismiss");
    assert!(!desktop.shows(reason));
}

#[test]
fn a_change_shows_even_if_a_file_was_opened_meanwhile() {
    let (mut desktop, remote) = nas(Options::default());
    in_menu(&mut desktop, "big.iso", "Delete…");
    desktop.click("Delete file");
    let (deleted, _) = remote.order(&desktop);
    in_menu(&mut desktop, "notes.txt", "Open");
    let (opened, _) = remote.order(&desktop);
    remote.answer(&mut desktop, deleted, Answer::Done);
    assert_eq!(remote.orders(&desktop), [], "the file comes first");
    remote.answer(&mut desktop, opened, read("/home/dev/notes.txt"));
    assert_eq!(remote.order(&desktop).1, list(HOME));
    assert!(desktop.shows("Text of the file"));
}

fn read(file: &str) -> Answer {
    let contents = Contents(b"text\n".to_vec());
    Answer::Read(Preview { file: path(file), contents, is_cut: false })
}

#[test]
fn a_file_that_opens_late_does_not_take_the_place_of_a_form() {
    let (mut desktop, remote) = nas(Options::default());
    in_menu(&mut desktop, "notes.txt", "Open");
    let (ticket, _) = remote.order(&desktop);
    in_menu(&mut desktop, "big.iso", "Rename…");
    desktop.type_text("ideas");
    remote.answer(&mut desktop, ticket, read("/home/dev/notes.txt"));
    assert!(!desktop.shows("Text of the file"));
    desktop.type_text(".txt");
    assert_eq!(desktop.value("Name").as_deref(), Some("ideas.txt"));
}

#[test]
fn a_change_does_not_pull_anyone_back_from_another_folder() {
    let (mut desktop, remote) = nas(Options::default());
    in_menu(&mut desktop, "big.iso", "Delete…");
    desktop.click("Delete file");
    let (deleted, _) = remote.order(&desktop);
    in_menu(&mut desktop, "docs", "Open");
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, deleted, Answer::Done);
    assert_eq!(remote.orders(&desktop), []);
    remote.answer(&mut desktop, ticket, Answer::Listed(listing("/home/dev/docs", &["a.txt"])));
    assert_eq!(desktop.listed(), ["a.txt"]);
    assert_eq!(remote.orders(&desktop), []);
}

#[test]
fn paths_are_copied_as_the_server_knows_them() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.right_click("notes.txt");
    desktop.window.get_by_label("Copy path").click();
    assert_eq!(desktop.copied().as_deref(), Some("/home/dev/notes.txt"));

    // What is spelled out on the screen would not lead there.
    desktop.press(Key::F5);
    remote.arrive(&mut desktop, HOME, &["a\u{200b}b.txt"]);
    let shown = desktop.selected().unwrap();
    assert_ne!(shown, "a\u{200b}b.txt");
    desktop.right_click(&shown);
    desktop.window.get_by_label("Copy path").click();
    assert_eq!(desktop.copied().as_deref(), Some("/home/dev/a\u{200b}b.txt"));
}

#[test]
fn a_session_that_ends_takes_its_files_and_its_questions_along() {
    let (mut desktop, remote) = build(Options::default());
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, "/home/dev/docs", &["a.txt"]);
    desktop.press(Key::F5);
    let (late, _) = remote.order(&desktop);
    desktop.press(Key::Delete);
    assert!(desktop.shows("Delete a.txt?"));
    desktop.report(&remote.connect, Progress::Ended(Some("The line broke.".to_owned())));
    assert!(!desktop.shows("Delete a.txt?"), "nobody can agree to that any more");
    assert!(desktop.shows("No files right now"));
    assert_eq!(desktop.listed(), [""; 0]);

    desktop.click("Connect again");
    let again = Host { connect: desktop.connects().pop().unwrap() };
    assert_eq!(again.orders(&desktop), []);
    desktop.report(&again.connect, Progress::Opened);
    let (ticket, work) = again.order(&desktop);
    assert_eq!(work, list("/home/dev/docs"), "it goes back to where someone was");
    let old = Answer::Listed(listing("/home/dev/docs", &["old.txt"]));
    remote.answer(&mut desktop, late, old.clone());
    remote.answer(&mut desktop, ticket, old);
    assert_eq!(desktop.listed(), ["a.txt"], "the last connection has no say in this one");
    let new = Answer::Listed(listing("/home/dev/docs", &["new.txt"]));
    again.answer(&mut desktop, ticket, new);
    assert_eq!(desktop.listed(), ["new.txt"]);
}

#[test]
fn files_of_another_server_are_not_taken_for_the_ones_of_this() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.click("More file actions");
    desktop.click("Show hidden files");
    desktop.report(&remote.connect, Progress::Ended(None));
    desktop.click("Edit session");
    desktop.replace("Host", "other.example");
    desktop.press_with(CTRL, Key::S);
    desktop.wait_for("other.example");
    let is_nas = |tab: &egui_kittest::Node| {
        tab.accesskit_node().label().is_some_and(|label| label.starts_with("nas"))
    };
    desktop.window.query_all_by_role(Role::Tab).find(is_nas).unwrap().click();
    desktop.window.run_ok();
    let again = connect_again(&mut desktop);
    assert_eq!(again.connect.target.session.fields.host, "other.example");
    let (ticket, work) = again.order(&desktop);
    assert_eq!(work, Work::List(None), "nobody has been there yet");
    assert_eq!(desktop.listed(), [""; 0]);
    again.answer(&mut desktop, ticket, Answer::Listed(listing("/root", &[".profile"])));
    assert_eq!(desktop.listed(), [".profile"], "what someone chose to see stays");
}

#[test]
fn each_half_of_a_split_has_files_of_its_own() {
    let (mut desktop, left) = build(Options::default());
    desktop.split();
    let right = Host { connect: desktop.connects().pop().unwrap() };
    assert_ne!(left.connect.connection, right.connect.connection);
    desktop.report(&right.connect, Progress::Opened);
    right.arrive(&mut desktop, "/srv", &["www/"]);
    assert_eq!(desktop.listed(), ["www"]);
    assert_eq!(left.orders(&desktop), []);

    let terminal = |desktop: &Desktop, place: usize| {
        let mut terminals: Vec<_> =
            desktop.window.query_all_by_role(Role::Terminal).map(|it| it.rect()).collect();
        terminals.sort_by(|a, b| a.left().total_cmp(&b.left()));
        terminals[place].center()
    };
    let at = terminal(&desktop, 0);
    desktop.drag(at, at);
    desktop.window.run_ok();
    assert_eq!(desktop.listed().len(), 5, "the half in front shows its own");
    in_menu(&mut desktop, "docs", "Open");
    left.arrive(&mut desktop, "/home/dev/docs", &["left.txt"]);
    assert_eq!(right.orders(&desktop), []);

    let at = terminal(&desktop, 1);
    desktop.drag(at, at);
    desktop.window.run_ok();
    assert_eq!(desktop.listed(), ["www"]);
    desktop.report(&right.connect, Progress::Ended(None));
    let at = terminal(&desktop, 0);
    desktop.drag(at, at);
    desktop.window.run_ok();
    assert_eq!(desktop.listed(), ["left.txt"], "the other half is still connected");
    assert_eq!(typed(&desktop, &left), "");
}

#[test]
fn closing_the_files_of_a_split_closes_them_for_both_halves() {
    // The first click on Files is in the left half, which gets the drawer by it.
    for buttons in [&["Files", "Files"][..], &["Close the drawer"]] {
        let (mut desktop, _left) = build(Options::default());
        desktop.split();
        let right = Host { connect: desktop.connects().pop().unwrap() };
        desktop.report(&right.connect, Progress::Opened);
        right.arrive(&mut desktop, "/srv", &["www/"]);
        for button in buttons {
            assert_ne!(desktop.listed(), [""; 0]);
            desktop.click(button);
        }
        assert_eq!(desktop.listed(), [""; 0], "{buttons:?}");
    }
}

#[test]
fn two_tabs_of_files_never_mix() {
    let mut desktop = Desktop::new(Options::default());
    let nas = Host { connect: desktop.open("nas") };
    let (home, _) = nas.order(&desktop);
    let build = Host { connect: desktop.open("build") };
    desktop.click("Files");
    build.arrive(&mut desktop, "/srv", &["www/"]);
    // Both count their requests from one, so only the connection tells them apart.
    nas.answer(&mut desktop, home, Answer::Listed(listing(HOME, &["mine.txt"])));
    assert_eq!(desktop.listed(), ["www"]);
    desktop.press_with(CTRL_SHIFT, Key::Tab);
    assert_eq!(desktop.listed(), ["mine.txt"], "it arrived while nobody was looking");
    assert_eq!(nas.orders(&desktop), []);
}

#[test]
fn a_download_shows_how_far_it_is_and_what_became_of_it() {
    let (mut desktop, remote) = build(Options::default());
    start_download(&mut desktop, "big.iso", "D:/images/copy.iso");
    let (big, work) = remote.order(&desktop);
    assert_eq!(work, download("/home/dev/big.iso", "D:/images/copy.iso"));
    assert!(desktop.paints("Downloading big.iso") && desktop.paints("Starting…"));
    start_download(&mut desktop, "notes.txt", "D:/notes.txt");
    let (notes, _) = remote.order(&desktop);
    // Not every server says how large a file is.
    remote.answer(&mut desktop, big, Answer::Moved { done: 200 << 20, total: 0 });
    assert!(desktop.paints("200 MB") && !desktop.paints("200 MB of"));
    remote.answer(&mut desktop, big, Answer::Moved { done: 512 << 20, total: 3 << 30 });
    assert!(desktop.paints("512 MB of 3.0 GB"));

    remote.answer(&mut desktop, notes, Answer::Done);
    assert!(desktop.shows("Downloaded notes.txt."));
    assert!(!desktop.paints("Downloading notes.txt"));
    desktop.click("Stop big.iso");
    assert_eq!(remote.orders(&desktop), [Order::Stop(big)]);
    assert!(desktop.paints("Stopping big.iso…"));
    remote.answer(&mut desktop, big, Answer::Moved { done: 600 << 20, total: 3 << 30 });
    assert!(desktop.paints("Stopping big.iso…"), "what was still under way changes nothing");
    remote.answer(&mut desktop, big, Answer::Stopped);
    assert!(!desktop.paints("big.iso…") && !desktop.shows("Downloaded big.iso."));
    assert_eq!(desktop.listed().len(), 5);
}

#[test]
fn a_transfer_goes_on_while_someone_looks_at_something_else() {
    let (mut desktop, remote) = build(Options::default());
    start_download(&mut desktop, "big.iso", "D:/big.iso");
    let (ticket, _) = remote.order(&desktop);
    desktop.click("Files");
    desktop.click("Settings");
    assert_eq!(typed(&desktop, &remote), "");
    remote.answer(&mut desktop, ticket, Answer::Failed("The disk is full.".to_owned()));
    assert!(desktop.shows("The disk is full."));
    desktop.skip(Duration::from_secs(60));
    desktop.rest();
    assert!(desktop.shows("The disk is full."), "it stays until someone has seen it");
}

#[test]
fn odd_names_reach_the_picker_as_harmless_ones() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, "/x", &["a\\..\\evil:x.exe"]);
    in_menu(&mut desktop, "a\\..\\evil:x.exe", "Download…");
    assert_eq!(desktop.choose(None), Local::New("a_.._evil_x.exe".to_owned()));
}

#[test]
fn nothing_happens_without_a_choice_on_this_computer() {
    let (mut desktop, remote) = nas(Options::default());
    in_menu(&mut desktop, "big.iso", "Download…");
    desktop.choose(None);
    desktop.click("Upload a file");
    desktop.choose(None);
    assert_eq!(remote.orders(&desktop), []);
    assert!(!desktop.paints("Downloading") && !desktop.paints("Uploading"));
}

#[test]
fn an_upload_never_replaces_a_file_unless_someone_says_so() {
    let (mut desktop, remote) = nas(Options::default());
    start_upload(&mut desktop, "D:/work/notes.txt");
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, upload("D:/work/notes.txt", "/home/dev/notes.txt", false));
    remote.answer(&mut desktop, ticket, Answer::Exists);
    assert!(desktop.shows("Already on the server"));
    desktop.click("Keep notes.txt");
    assert!(!desktop.shows("Already on the server"));
    assert_eq!(remote.orders(&desktop), []);
    assert!(!desktop.paints("Uploading notes.txt"));

    start_upload(&mut desktop, "D:/work/notes.txt");
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Exists);
    desktop.click("Replace notes.txt");
    let (again, work) = remote.order(&desktop);
    assert_eq!((again, work), (ticket, upload("D:/work/notes.txt", "/home/dev/notes.txt", true)));
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert!(desktop.shows("Uploaded notes.txt."));
    assert_eq!(remote.order(&desktop).1, list(HOME), "the list shows what is there now");
}

#[test]
fn a_question_never_takes_the_keys_of_someone_who_types() {
    // The answer comes whenever the server likes.
    let (mut desktop, remote) = build(Options::default());
    start_upload(&mut desktop, "D:/work/notes.txt");
    let (ticket, _) = remote.order(&desktop);
    click_terminal(&mut desktop);
    desktop.type_text("mak");
    remote.answer(&mut desktop, ticket, Answer::Exists);
    assert!(desktop.shows("Already on the server"));
    desktop.type_text("e");
    desktop.press(Key::Enter);
    assert_eq!(typed(&desktop, &remote), "make\r");
    assert!(desktop.shows("Already on the server"), "it can still be answered");

    // With the files closed it is not in sight, so something else has to say it.
    desktop.click("Files");
    assert_eq!(remote.orders(&desktop), []);
    let message = "notes.txt is already on the server.";
    assert!(!desktop.shows(message));
    desktop.click("Files");
    desktop.click("Replace notes.txt");
    let (ticket, _) = remote.order(&desktop);
    desktop.click("Files");
    remote.answer(&mut desktop, ticket, Answer::Exists);
    assert!(desktop.shows(message));
}

#[test]
fn an_upload_that_someone_stopped_asks_nothing_and_a_damaged_file_is_listed_again() {
    let (mut desktop, remote) = nas(Options::default());
    start_upload(&mut desktop, "D:/work/notes.txt");
    let (ticket, _) = remote.order(&desktop);
    desktop.click("Stop notes.txt");
    assert_eq!(remote.orders(&desktop), [Order::Stop(ticket)]);
    remote.answer(&mut desktop, ticket, Answer::Exists);
    assert!(!desktop.shows("Already on the server") && !desktop.paints("Stopping"));

    start_upload(&mut desktop, "D:/work/notes.txt");
    let (ticket, _) = remote.order(&desktop);
    let reason = "The file on the server is incomplete now.";
    remote.answer(&mut desktop, ticket, Answer::Failed(reason.to_owned()));
    assert!(desktop.shows(reason));
    assert_eq!(remote.order(&desktop).1, list(HOME));
}

#[test]
fn an_upload_ends_up_where_it_was_sent_and_not_where_someone_went_since() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.click("Upload a file");
    desktop.press(Key::Enter);
    remote.arrive(&mut desktop, "/home/dev/docs", &["a.txt"]);
    desktop.choose(Some(Path::new("D:/report.pdf")));
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, upload("D:/report.pdf", "/home/dev/report.pdf", false));
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert_eq!(remote.orders(&desktop), [], "this folder is the same as before");
}

#[test]
fn a_file_chosen_too_late_goes_nowhere() {
    let (mut desktop, remote) = nas(Options::default());
    desktop.click("Upload a file");
    desktop.report(&remote.connect, Progress::Ended(None));
    desktop.click("Connect again");
    let again = Host { connect: desktop.connects().pop().unwrap() };
    desktop.report(&again.connect, Progress::Opened);
    again.arrive(&mut desktop, HOME, &AT_HOME);
    desktop.choose(Some(Path::new("D:/report.pdf")));
    assert!(desktop.shows("The connection is gone, so nothing was transferred."));
    assert_eq!(again.orders(&desktop), []);
    assert_eq!(remote.orders(&desktop), []);
}

#[test]
fn transfers_that_a_lost_connection_cut_off_are_not_forgotten_silently() {
    let (mut desktop, remote) = build(Options::default());
    start_download(&mut desktop, "big.iso", "D:/big.iso");
    start_download(&mut desktop, "notes.txt", "D:/notes.txt");
    assert_eq!(remote.orders(&desktop).len(), 2);
    desktop.report(&remote.connect, Progress::Ended(Some("The line broke.".to_owned())));
    assert!(desktop.shows("build disconnected before 2 transfers finished."));
    desktop.click("Connect again");
    let again = Host { connect: desktop.connects().pop().unwrap() };
    desktop.report(&again.connect, Progress::Opened);
    again.arrive(&mut desktop, HOME, &AT_HOME);
    assert!(!desktop.paints("Downloading"));
}

/// The server says where its shell is, or that it cannot.
fn look_up(desktop: &mut Desktop, remote: &Host, lookup: Lookup) {
    remote.connect.terminal.lock().set_lookup(lookup);
    desktop.report(&remote.connect, Progress::Output);
}

fn found(folder: &str) -> Lookup {
    Lookup::Found(path(folder))
}

/// Where the shell was sent since the last time, and nothing may have been typed.
fn brought(desktop: &Desktop, remote: &Host) -> Vec<(Ticket, RemotePath)> {
    let inputs = desktop.inputs(&remote.connect);
    assert!(!inputs.iter().any(|input| matches!(input, Input::Keys(_))), "{inputs:?}");
    let brought = inputs.into_iter().filter_map(|input| match input {
        Input::BringShell(ticket, folder) => Some((ticket, folder)),
        _ => None,
    });
    brought.collect()
}

/// Goes to a folder in this one, while the files and the shell stay together. Returns what
/// the shell has to answer.
fn go_into(desktop: &mut Desktop, remote: &Host, folder: &str) -> Ticket {
    let to = path(folder);
    in_menu(desktop, &to.name().unwrap().to_string(), "Open");
    remote.arrive(desktop, folder, &["more/"]);
    match brought(desktop, remote).as_slice() {
        [(ticket, folder)] if *folder == to => *ticket,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_shell_comes_along_when_someone_goes_somewhere_in_the_files() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, found(HOME));
    assert_eq!(remote.orders(&desktop), [], "they are together already");

    let ticket = go_into(&mut desktop, &remote, "/home/dev/docs");
    // It was still there when the server looked, or on its way through another folder.
    look_up(&mut desktop, &remote, found("/tmp"));
    assert_eq!(remote.orders(&desktop), []);
    look_up(&mut desktop, &remote, found("/home/dev/docs"));
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert_eq!(remote.orders(&desktop), []);

    // Whoever goes on before it is there only waits for the last folder.
    let first = go_into(&mut desktop, &remote, "/home/dev/docs/more");
    let second = go_into(&mut desktop, &remote, "/home/dev/docs/more/more");
    look_up(&mut desktop, &remote, found("/home/dev/docs/more"));
    remote.answer(&mut desktop, first, Answer::Done);
    assert_eq!(remote.orders(&desktop), []);
    look_up(&mut desktop, &remote, found("/home/dev/docs/more/more"));
    remote.answer(&mut desktop, second, Answer::Done);
    assert_eq!(remote.orders(&desktop), []);

    // The other way round, it is not sent where it already is.
    look_up(&mut desktop, &remote, found("/srv"));
    remote.arrive(&mut desktop, "/srv", &["www/"]);
    desktop.click("Refresh");
    remote.arrive(&mut desktop, "/srv", &["www/", "new.txt"]);
    assert_eq!(brought(&desktop, &remote), []);

    // Someone who does not want that can say so.
    desktop.click("Follow the terminal");
    in_menu(&mut desktop, "www", "Open");
    remote.arrive(&mut desktop, "/srv/www", &["index.html"]);
    assert_eq!(brought(&desktop, &remote), []);
    look_up(&mut desktop, &remote, found("/tmp"));
    assert_eq!(remote.orders(&desktop), []);
    desktop.click("Follow the terminal");
    remote.arrive(&mut desktop, "/tmp", &["a.txt"]);
    assert_eq!(brought(&desktop, &remote), []);
}

#[test]
fn a_shell_that_cannot_come_along_says_why_and_is_left_alone() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, found(HOME));
    let ticket = go_into(&mut desktop, &remote, "/home/dev/docs");
    let reason = "The terminal stayed in its folder, because something runs in it.";
    remote.answer(&mut desktop, ticket, Answer::Failed(reason.to_owned()));
    assert!(desktop.shows(reason));
    assert_eq!(desktop.listed(), ["more"], "the files stay where someone went");
    desktop.click("Refresh");
    remote.arrive(&mut desktop, "/home/dev/docs", &["more/"]);
    assert_eq!(brought(&desktop, &remote), [], "only someone who goes somewhere sends it");
    assert!(desktop.shows(reason));

    let ticket = go_into(&mut desktop, &remote, "/home/dev/docs/more");
    assert!(!desktop.shows(reason));
    // The server stops telling before it has answered.
    look_up(&mut desktop, &remote, Lookup::Impossible);
    desktop.print(&remote.connect, "\x1b]7;file://build/srv\x1b\\$ ");
    remote.arrive(&mut desktop, "/srv", &["www/"]);
    remote.answer(&mut desktop, ticket, Answer::Done);
    assert_eq!(desktop.listed(), ["www"]);
}

#[test]
fn a_file_or_a_folder_that_does_not_open_sends_the_shell_nowhere() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, found(HOME));
    in_menu(&mut desktop, "docs", "Open");
    let (ticket, _) = remote.order(&desktop);
    remote.answer(&mut desktop, ticket, Answer::Failed("The server does not allow it.".to_owned()));
    open_notes(&mut desktop, &remote, b"PORT=8080\n", false);
    assert_eq!(brought(&desktop, &remote), []);
}

#[test]
fn the_files_follow_a_shell_that_says_nothing() {
    let mut desktop = Desktop::new(Options::default());
    let remote = Host { connect: desktop.open("build") };
    let asked = |desktop: &Desktop| {
        let inputs = desktop.inputs(&remote.connect).into_iter();
        let asked = inputs.filter_map(|input| match input {
            Input::Follow(is_wanted) => Some(is_wanted),
            _ => None,
        });
        asked.collect::<Vec<_>>()
    };
    assert!(asked(&desktop).is_empty(), "nobody sees the files yet");
    desktop.click("Files");
    remote.arrive(&mut desktop, HOME, &AT_HOME);
    look_up(&mut desktop, &remote, found("/srv"));
    remote.arrive(&mut desktop, "/srv", &["www/"]);
    look_up(&mut desktop, &remote, found("/srv/www"));
    remote.arrive(&mut desktop, "/srv/www", &["index.html"]);

    // Nobody has to look while nobody sees it.
    desktop.click("Close the drawer");
    assert_eq!(asked(&desktop), [false]);
    look_up(&mut desktop, &remote, Lookup::Pending);
    desktop.click("Files");
    assert_eq!(asked(&desktop), [true]);
    look_up(&mut desktop, &remote, found("/etc"));
    remote.arrive(&mut desktop, "/etc", &["hosts"]);

    // Without a word, because nobody asked for it.
    look_up(&mut desktop, &remote, Lookup::Impossible);
    assert!(!desktop.is_checked("Follow the terminal"));
    assert!(!desktop.shows("This server does not tell"));
    assert_eq!(desktop.listed(), ["hosts"]);
    look_up(&mut desktop, &remote, found("/etc"));
    assert!(desktop.is_checked("Follow the terminal"));
    desktop.click("Follow the terminal");
    assert_eq!(asked(&desktop), [false]);

    // The next connection has to be asked too.
    desktop.click("Follow the terminal");
    desktop.report(&remote.connect, Progress::Ended(None));
    let again = connect_again(&mut desktop);
    let inputs = desktop.inputs(&again.connect);
    assert!(inputs.iter().any(|input| matches!(input, Input::Follow(true))), "{inputs:?}");
}

#[test]
fn the_files_follow_what_a_shell_says_but_never_type_into_it() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, Lookup::Impossible);
    desktop.print(&remote.connect, "\x1b]7;file://build/srv\x1b\\");
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, list("/srv"));
    remote.answer(&mut desktop, ticket, Answer::Listed(listing("/srv", &["www/"])));

    // Someone can still go elsewhere, and stays there until the shell moves. It cannot come
    // along, because nobody knows whether it waits for a command.
    in_menu(&mut desktop, "www", "Open");
    remote.arrive(&mut desktop, "/srv/www", &["index.html"]);
    assert!(desktop.shows("this server does not tell whether something is running in it"));
    desktop.print(&remote.connect, "\x1b]7;file://build/srv\x1b\\$ ");
    assert_eq!(remote.orders(&desktop), []);
    desktop.print(&remote.connect, "\x1b]7;file://build/var/log\x1b\\$ ");
    let (ticket, work) = remote.order(&desktop);
    assert_eq!(work, list("/var/log"));
    remote.answer(&mut desktop, ticket, Answer::Listed(listing("/var/log", &["syslog"])));
    // A shell on another computer, reached from this one.
    desktop.print(&remote.connect, "\x1b]7;file://elsewhere/root\x1b\\$ ");
    assert_eq!(remote.orders(&desktop), []);

    desktop.click("Follow the terminal");
    desktop.print(&remote.connect, "\x1b]7;file://build/tmp\x1b\\$ ");
    assert_eq!(typed(&desktop, &remote), "");
    assert_eq!(desktop.listed(), ["syslog"]);
}

#[test]
fn a_shell_is_only_followed_on_the_computer_that_the_files_are_on() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, Lookup::Impossible);
    // The shell here says nothing, but the one on the next computer does.
    remote.connect.terminal.lock().note_input(b"ssh db\r");
    desktop.print(&remote.connect, "$ ssh db\r\n\x1b]7;file://db/var/www\x1b\\");
    assert_eq!(remote.orders(&desktop), []);
    assert!(!desktop.shows("The shell is on a computer"));
    desktop.click("Follow the terminal");
    assert_eq!(remote.orders(&desktop), []);
    assert!(desktop.shows("The shell is on a computer called db."));
    desktop.click("Follow it");
    remote.arrive(&mut desktop, "/var/www", &["index.html"]);
    assert!(!desktop.shows("Follow it"));
    desktop.print(&remote.connect, "\x1b]7;file://db/srv\x1b\\");
    assert_eq!(remote.order(&desktop).1, list("/srv"));
}

#[test]
fn folders_that_nobody_waits_for_any_more_are_given_up() {
    let (mut desktop, remote) = build(Options::default());
    let (mut started, mut stopped) = (Vec::new(), Vec::new());
    for number in 0..20 {
        look_up(&mut desktop, &remote, found(&format!("/srv/{number}")));
        for order in remote.orders(&desktop) {
            match order {
                Order::Start(ticket, _) => started.push(ticket),
                Order::Stop(ticket) => stopped.push(ticket),
            }
        }
    }
    assert_eq!(started.len(), 20);
    assert_eq!(stopped, started[..19]);
}

#[test]
fn a_new_shell_starts_over_with_following() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, found("/srv"));
    remote.arrive(&mut desktop, "/srv", &["www/"]);
    in_menu(&mut desktop, "www", "Open");
    remote.arrive(&mut desktop, "/srv/www", &["index.html"]);
    desktop.report(&remote.connect, Progress::Ended(None));
    let again = connect_again(&mut desktop);
    again.arrive(&mut desktop, "/srv/www", &["index.html"]);
    look_up(&mut desktop, &again, found("/srv"));
    assert_eq!(again.order(&desktop).1, list("/srv"));
}

#[test]
fn only_a_session_with_a_shell_can_follow_it() {
    let (desktop, _remote) = nas(Options::default());
    assert!(!desktop.shows("Follow the terminal"));
}

#[test]
fn a_shell_that_never_says_where_it_is_leaves_the_files_usable() {
    let (mut desktop, remote) = build(Options::default());
    look_up(&mut desktop, &remote, Lookup::Impossible);
    desktop.click("Follow the terminal");
    assert!(desktop.shows("This server does not tell which folder the shell is in"));
    desktop.window.get_by_label("Copy the line for bash").click();
    let line = desktop.copied().unwrap();
    assert!(line.contains("PROMPT_COMMAND=") && !line.contains('\n'), "{line}");
    in_menu(&mut desktop, "docs", "Open");
    remote.arrive(&mut desktop, "/home/dev/docs", &["a.txt"]);
    assert_eq!(desktop.listed(), ["a.txt"]);
    assert_eq!(typed(&desktop, &remote), "");
}

/// Signs in to a server that nobody has been at before.
#[test]
fn files_go_to_a_server_and_back_the_way_they_were() {
    let server = Server::start(server::Options::default());
    let mut desktop = Desktop::new(harness::at_server("nas", server.address, USER));
    desktop.sign_in("nas", PASSWORD);
    desktop.wait_for("Documents, folder");
    assert!(server.shells().is_empty(), "no shell for a session that is only about files");

    let bytes: Vec<u8> = (0..200_000_u32).map(|at| (at.wrapping_mul(at) >> 5) as u8).collect();
    let local = desktop.home().join("Ünïcode 東京.bin");
    std::fs::write(&local, &bytes).unwrap();
    desktop.click("Upload a file");
    desktop.choose(Some(&local));
    desktop.wait_for("Uploaded Ünïcode 東京.bin.");
    let remote = "/home/dev/Ünïcode 東京.bin";
    assert_eq!(server.disk.lock().unwrap().file(remote), Some(&*bytes));
    desktop.wait_for("Ünïcode 東京.bin, file, 195 KB");

    let back = desktop.home().join("back.bin");
    in_menu(&mut desktop, "Ünïcode 東京.bin", "Download…");
    desktop.choose(Some(&back));
    desktop.wait_for("Downloaded Ünïcode 東京.bin.");
    assert_eq!(std::fs::read(&back).unwrap(), bytes);

    in_menu(&mut desktop, "Ünïcode 東京.bin", "Delete…");
    desktop.click("Delete file");
    desktop.wait_gone("Ünïcode 東京.bin, file");
    assert_eq!(server.disk.lock().unwrap().file(remote), None);
    desktop.press_with(CTRL, Key::W);
    desktop.wait_until_idle();
}

#[test]
fn files_beside_a_shell_use_its_connection() {
    let server = Server::start(server::Options::default());
    let mut desktop = Desktop::new(harness::at_server("build", server.address, USER));
    desktop.sign_in("build", PASSWORD);
    desktop
        .wait_until("there is a prompt", |window| window.query_by_role(Role::Terminal).is_some());
    assert_eq!(server.disk.lock().unwrap().channels, 0);
    desktop.click("Files");
    desktop.wait_for("Documents, folder");
    in_menu(&mut desktop, "site", "Open");
    desktop.wait_for("index.html, file");
    desktop.press(Key::Enter);
    desktop.wait_for("Text of the file");
    assert_eq!(desktop.value("Text of the file").as_deref(), Some("<h1>It works</h1>\n"));
    desktop.press(Key::Escape);
    for _ in 0..3 {
        desktop.click("Files");
    }
    desktop.type_text("still here");
    let started = Instant::now();
    while !server.shells().iter().any(|shell| shell.ends_with("still here")) {
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", server.shells());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.shells().len(), 1);
    assert_eq!(server.disk.lock().unwrap().channels, 1, "one channel for all of it");
}

/// Pictures for people to look at: `cargo test --test ui_files -- --ignored`.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    harness::draw(scenes());
}

fn shell(desktop: &mut Desktop, remote: &Host) {
    let text = "\x1b[1;32mdev@build\x1b[0m:\x1b[1;34m~\x1b[0m$ ls\r\nbig.iso  docs  notes.txt  \
                site  src\r\n\x1b[1;32mdev@build\x1b[0m:\x1b[1;34m~\x1b[0m$ ";
    desktop.print(&remote.connect, text);
}

fn scenes() -> Vec<Scene> {
    let light: fn() -> Options = || Options {
        size: Vec2::new(1440.0, 900.0),
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.theme = runedesk::model::Theme::Light;
            store.save_settings(&settings).unwrap();
        }),
        ..Options::default()
    };
    fn in_drawer(desktop: &mut Desktop) -> Host {
        let remote = Host { connect: desktop.open("build") };
        shell(desktop, &remote);
        desktop.click("Files");
        remote.arrive(desktop, HOME, &AT_HOME);
        remote
    }
    fn in_pane(desktop: &mut Desktop) -> Host {
        let remote = Host { connect: desktop.open("nas") };
        remote.arrive(desktop, HOME, &AT_HOME);
        remote
    }
    vec![
        ("files-drawer", Options::default, |desktop| drop(in_drawer(desktop))),
        ("files-drawer-light", light, |desktop| {
            let remote = in_drawer(desktop);
            desktop.split();
            desktop.report(&desktop.connects().pop().unwrap(), Progress::Opened);
            drop(remote);
        }),
        ("files-pane", Options::default, |desktop| drop(in_pane(desktop))),
        ("files-pane-light", light, |desktop| {
            in_pane(desktop);
            desktop.right_click("notes.txt");
        }),
        ("files-transfers", Options::default, |desktop| {
            let remote = in_drawer(desktop);
            start_download(desktop, "big.iso", "big.iso");
            start_download(desktop, "notes.txt", "notes.txt");
            let orders = remote.orders(desktop);
            let Order::Start(ticket, _) = orders[0] else { panic!() };
            let moved = Answer::Moved { done: 734_003_200, total: 1_610_612_736 };
            remote.answer(desktop, ticket, moved);
            start_upload(desktop, "D:/work/notes.txt");
            let (ticket, _) = remote.order(desktop);
            remote.answer(desktop, ticket, Answer::Exists);
        }),
        ("files-preview", Options::default, |desktop| {
            let remote = in_pane(desktop);
            open_readme(desktop, &remote, include_str!("../../README.md"), false);
        }),
        ("files-preview-light", light, |desktop| {
            let remote = in_pane(desktop);
            let text = "# Read models\n\nA *small* guide with `code`, **bold** and [a link](a.md).\n\n\
                        - [x] Done\n- [ ] Open\n\n1. One\n   - Two\n\n> A quote.\n\n\
                        ```rust\nfn main() {}\n```\n\n| Name | Size |\n|---|--:|\n| a | 25 |\n";
            open_readme(desktop, &remote, text, false);
        }),
        ("files-preview-tables", Options::default, |desktop| {
            let remote = in_pane(desktop);
            let table = "| In the model | In the graph |\n|---|---|\n| Groups | `Groups` |\n\n";
            let text = format!("Text.\n\n{table}Text.\n\n{table}## Next\n\n{table}- One\n- Two\n");
            open_readme(desktop, &remote, &text, false);
        }),
        ("files-preview-phone", phone, |desktop| {
            let remote = in_pane(desktop);
            open_readme(desktop, &remote, include_str!("../../README.md"), false);
        }),
        ("files-preview-text", Options::default, |desktop| {
            let remote = in_pane(desktop);
            open_readme(desktop, &remote, include_str!("../../README.md"), false);
            desktop.click("Text");
        }),
        ("files-delete", Options::default, |desktop| {
            in_pane(desktop);
            desktop.press(Key::Delete);
        }),
        ("files-rename", Options::default, |desktop| {
            in_drawer(desktop);
            desktop.press(Key::ArrowDown);
            desktop.press(Key::F2);
        }),
        ("files-text", Options::default, |desktop| {
            let remote = in_pane(desktop);
            open_notes(desktop, &remote, long_text().as_bytes(), true);
        }),
        ("files-text-edit", Options::default, |desktop| {
            let remote = in_drawer(desktop);
            open_notes(desktop, &remote, long_text().as_bytes(), false);
            desktop.type_text("Something new. ");
        }),
        ("files-text-small", Options::default, |desktop| {
            let remote = in_pane(desktop);
            open_notes(desktop, &remote, b"PORT=8080\n", false);
            desktop.type_text("# ");
            desktop.press_with(CTRL, Key::S);
            let (ticket, _) = remote.order(desktop);
            let reason = "Could not save “/home/dev/notes.txt”. The server does not allow it.";
            remote.answer(desktop, ticket, Answer::Failed(reason.to_owned()));
        }),
        ("files-text-changed", Options::default, |desktop| {
            let remote = in_pane(desktop);
            open_notes(desktop, &remote, b"PORT=8080\n", false);
            desktop.type_text("# ");
            desktop.press_with(CTRL, Key::S);
            let (ticket, _) = remote.order(desktop);
            remote.answer(desktop, ticket, Answer::Changed);
        }),
        ("files-problem", Options::default, |desktop| {
            let remote = in_drawer(desktop);
            desktop.press(Key::Enter);
            let (ticket, _) = remote.order(desktop);
            let reason = "Could not open “/home/dev/docs”. The server does not allow it.";
            remote.answer(desktop, ticket, Answer::Failed(reason.to_owned()));
        }),
        ("files-follow", Options::default, |desktop| {
            let remote = in_drawer(desktop);
            look_up(desktop, &remote, Lookup::Impossible);
            desktop.click("Follow the terminal");
        }),
        ("files-follow-stayed", Options::default, |desktop| {
            let remote = in_drawer(desktop);
            look_up(desktop, &remote, found(HOME));
            let ticket = go_into(desktop, &remote, "/home/dev/docs");
            let reason = "The terminal stayed in its folder, because something else may be \
                          running in it.";
            remote.answer(desktop, ticket, Answer::Failed(reason.to_owned()));
        }),
        ("files-follow-other", Options::default, |desktop| {
            let remote = in_drawer(desktop);
            look_up(desktop, &remote, Lookup::Impossible);
            remote.connect.terminal.lock().note_input(b"ssh db\r");
            desktop.click("Follow the terminal");
            desktop.print(&remote.connect, "\x1b]7;file://db.example/srv\x07");
        }),
    ]
}

#[test]
fn a_file_list_moves_from_its_tab_and_back_without_starting_over() {
    let (mut desktop, files) = nas(Options::default());
    desktop.press(Key::ArrowDown);
    assert_eq!(desktop.selected().as_deref(), Some("src"));
    desktop.open("build");
    desktop.click("Split");
    desktop.type_text("nas");
    desktop.press(Key::Enter);
    assert_eq!(desktop.selected().as_deref(), Some("src"));
    let menu = desktop
        .window
        .query_all_by_label("Session menu")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap();
    menu.click();
    desktop.window.run_ok();
    desktop.click("Move to its own tab");
    assert_eq!(desktop.selected().as_deref(), Some("src"));
    desktop.press(Key::Enter);
    let (_, work) = files.order(&desktop);
    assert!(matches!(work, Work::Open(_) | Work::List(Some(_))));
    assert_eq!(desktop.connects().len(), 2);
}
