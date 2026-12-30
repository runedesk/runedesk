//! Files over SSH, against a real server on loopback: what is asked of it, what
//! comes back, and what is left behind on both sides.

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::path::Path;
use std::time::{Duration, Instant};

use client::files::{Screen, local, names, names_in, noise, path, text, upload};
use client::{Attempt, Client, ready, secret, until};
use runedesk::files::{
    Answer, Contents, Kind, PICTURE, PREVIEW, RemotePath, Ticket, Transfer, Work,
};
use runedesk::librarian::SecretChange;
use runedesk::model::{Protocol, SessionFields, SshOptions};
use runedesk::runtime::{Input, Progress};
use runedesk::terminal::Place;
use server::files::{CHANGED, HOME, Node};
use server::{Commands, Options, PASSWORD, Server};

/// A session that only shows files, and is open.
fn files_only(options: Options) -> (Server, Client, Attempt) {
    let (server, mut client, _) = ready(options);
    let fields = SessionFields { protocol: Protocol::Sftp, ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    (server, client, attempt)
}

fn with_shell(options: Options) -> (Server, Client, Attempt) {
    let (server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    (server, client, attempt)
}

#[test]
fn a_session_for_files_starts_nothing_on_the_server() {
    let (server, mut client, _) = ready(Options::default());
    let ssh = SshOptions { startup_command: Some("rm -rf /".to_owned()), ..Default::default() };
    let fields =
        SessionFields { protocol: Protocol::Sftp, ssh: Some(ssh), ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);

    let mut screen = Screen::of(&client, &attempt);
    let Answer::Listed(listing) = screen.do_it(Work::List(None)) else { panic!() };
    assert_eq!((listing.folder.clone(), listing.home.clone()), (path(HOME), path(HOME)));
    assert_eq!(names(&listing), ["Documents", ".profile", "notes.txt", "site"]);
    let notes = &listing.entries()[2];
    assert_eq!((notes.kind, notes.size), (Kind::File, Some(23)));
    assert_eq!(notes.modified, Some(i64::from(CHANGED) * 1000));
    assert_eq!(notes.mode.map(|mode| mode & 0o777), Some(0o644));
    assert_eq!(listing.entries()[3].kind, Kind::Link);

    // Keys have nowhere to go.
    client.type_text(&attempt, "reboot\n");
    screen.list("/srv");
    let seen = server.seen.lock().unwrap();
    assert!(seen.terminals.is_empty(), "it opened a terminal");
    assert!(seen.shells.is_empty(), "it started a shell");
    assert_eq!(server.disk.lock().unwrap().channels, 1);
    drop(seen);
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
}

#[test]
fn files_open_beside_a_shell_only_once_someone_asks() {
    let (server, client, attempt) = with_shell(Options::default());
    attempt.wait_for("shell 1");
    assert_eq!(server.disk.lock().unwrap().channels, 0, "nobody has asked for files");

    let mut screen = Screen::of(&client, &attempt);
    let work = ["/srv", "/home", "/"].map(|folder| screen.start(Work::List(Some(path(folder)))));
    for ticket in work {
        assert!(matches!(screen.end(ticket), Answer::Listed(_)));
    }
    assert_eq!(server.disk.lock().unwrap().channels, 1, "they share one channel");
    assert_eq!(server.seen.lock().unwrap().terminals.len(), 1, "the shell is the same");
    client.type_text(&attempt, "still here");
    attempt.wait_for("still here");
}

#[test]
fn a_session_without_files_never_opens_them() {
    let (server, mut client, _) = ready(Options::default());
    let ssh = SshOptions { sftp_enabled: Some(false), ..Default::default() };
    let fields = SessionFields { ssh: Some(ssh), ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    let mut screen = Screen::of(&client, &attempt);
    let ticket = screen.start(Work::List(None));
    client.type_text(&attempt, "after that");
    attempt.wait_for("after that");
    assert_eq!(screen.said(ticket), []);
    assert_eq!(server.disk.lock().unwrap().channels, 0);
}

#[test]
fn a_remote_desktop_never_becomes_a_shell_or_files() {
    let (server, mut client, _) = ready(Options::default());
    let fields = SessionFields { protocol: Protocol::Rdp, ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let attempt = client.connect(&session);
    until("the attempt is over", || {
        let reports = client.reports_of(attempt.connection);
        reports.iter().any(|report| matches!(report, Progress::Failed(_))).then_some(())
    });
    let seen = server.seen.lock().unwrap();
    assert_eq!((seen.steps.len(), seen.terminals.len()), (0, 0), "it even signed in");
}

#[test]
fn a_shell_can_be_anywhere_once_something_was_typed() {
    let (server, mut client, _) =
        ready(Options { commands: Commands::Refuse, ..Options::default() });
    for (startup, typed) in [(Some("leave"), ""), (None, "leave\r")] {
        let startup_command = startup.map(str::to_owned);
        let ssh = SshOptions { startup_command, ..Default::default() };
        let fields = SessionFields { ssh: Some(ssh), ..Client::fields(&server) };
        let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
        let mut attempt = client.connect(&session);
        client.opened(&mut attempt);
        client.type_text(&attempt, typed);
        attempt.wait_for("I am there");
        client.send(&attempt, Input::Follow(true));
        wait_for_place(&attempt, &Place::Somewhere("other".to_owned()));
    }
}

fn wait_for_place(attempt: &Attempt, place: &Place) {
    until(&format!("the shell is at {place:?}"), || {
        (attempt.terminal.lock().place() == *place).then_some(())
    });
}

#[test]
fn the_first_folder_report_counts_after_an_automatic_change_of_folder() {
    let (server, mut client, _) =
        ready(Options { commands: Commands::Refuse, ..Options::default() });
    let mut fields = Client::fields(&server);
    fields.working_directory = Some("/srv/www".into());
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("cd '/srv/www'");
    assert!(!attempt.terminal.lock().has_unfinished_command());
    // As on a server without /proc, the shell reports its folder with the prompt.
    attempt.terminal.lock().feed(b"\x1b]7;file://build/srv/www\x07$ ");
    client.send(&attempt, Input::Follow(true));
    wait_for_place(&attempt, &Place::Here(path("/srv/www")));
    assert_eq!(server.shells(), [" cd '/srv/www'\r"]);
}

#[test]
fn the_folder_of_the_shell_is_looked_up_without_typing_into_it() {
    let answers = &["\x01/srv/www\n\0", "\x01\0", "\x01/tmp/a b;c\n\0", "\x01/etc\n\0"];
    let (server, client, attempt) =
        with_shell(Options { commands: Commands::Say(answers), ..Options::default() });
    let asked = || server.seen.lock().unwrap().asked.clone();
    let quiet = || std::thread::sleep(Duration::from_millis(900));
    client.type_text(&attempt, "a");
    attempt.wait_for("$ a");
    assert_eq!((asked(), attempt.terminal.lock().place()), (vec![], Place::Pending));

    client.send(&attempt, Input::Follow(true));
    wait_for_place(&attempt, &Place::Here(path("/srv/www")));
    // Another program runs after this, and may be anywhere.
    client.type_text(&attempt, "b");
    until("it is asked again", || (asked() == [2]).then_some(()));
    quiet();
    assert_eq!(attempt.terminal.lock().place(), Place::Here(path("/srv/www")));
    assert_eq!(asked(), [2], "nothing was printed since");
    client.type_text(&attempt, "c");
    wait_for_place(&attempt, &Place::Here(path("/tmp/a b;c")));

    client.send(&attempt, Input::Follow(false));
    wait_for_place(&attempt, &Place::Pending);
    client.type_text(&attempt, "d");
    quiet();
    assert_eq!(asked(), [3]);
    client.send(&attempt, Input::Follow(true));
    wait_for_place(&attempt, &Place::Here(path("/srv/www")));
    assert_eq!(asked(), [3, 1]);
    assert_eq!(server.shells(), ["abcd"]);
}

#[test]
fn the_shell_only_goes_to_a_folder_while_it_waits_for_a_command() {
    let answers = &[
        "\x01/home\n\0",     // It is asked where it is,
        "\x01/home\n\0",     // whether it waits,
        "\x01/srv/it's\n\0", // and where it is then.
        "\x01/srv/it's\n\0", // There is something in its line.
        "\x01/srv/it's\n\0", // It is there already.
        "\x01\0",            // Something runs in it.
        "\x01/srv/it's\n\0", // Something was sent since then,
        "\x01/etc\n\0",      // and it goes on.
    ];
    let (server, client, attempt) =
        with_shell(Options { commands: Commands::Say(answers), ..Options::default() });
    let screen = Screen::of(&client, &attempt);
    let mut tickets = 0;
    let mut bring = |folder: &str| {
        tickets += 1;
        client.send(&attempt, Input::BringShell(Ticket(tickets), path(folder)));
        until("the shell has answered", || screen.said(Ticket(tickets)).pop())
    };
    client.send(&attempt, Input::Follow(true));
    wait_for_place(&attempt, &Place::Here(path("/home")));
    assert_eq!(bring("/srv/it's"), Answer::Done);
    assert_eq!(attempt.terminal.lock().place(), Place::Here(path("/srv/it's")));
    let typed = " cd '/srv/it'\\''s'\r";
    assert_eq!(server.shells(), [typed]);

    let refusal = |answer| match answer {
        Answer::Failed(reason) => reason,
        other => panic!("{other:?}"),
    };
    // The server may not have shown it yet.
    attempt.terminal.lock().note_input(b"rm");
    assert!(refusal(bring("/etc")).contains("there may be an unfinished command in it"));
    assert_eq!(bring("/srv/it's"), Answer::Done);
    assert!(refusal(bring("/etc")).contains("something else may be running in it"));
    assert_eq!(server.shells(), [typed], "nothing else was typed");
    attempt.terminal.lock().note_input(b" old\r");
    attempt.terminal.lock().feed(b"\r\n$ ");
    assert_eq!(bring("/etc"), Answer::Done);
    assert_eq!(server.shells(), [format!("{typed} cd '/etc'\r")]);
}

#[test]
fn what_someone_wanted_while_nobody_looked_is_not_done_later() {
    let answers = &["\x01/home\n\0"];
    let (server, client, attempt) =
        with_shell(Options { commands: Commands::Say(answers), ..Options::default() });
    client.send(&attempt, Input::BringShell(Ticket(1), path("/etc")));
    client.send(&attempt, Input::Follow(true));
    wait_for_place(&attempt, &Place::Here(path("/home")));
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(server.shells(), [""]);
}

#[test]
fn a_server_that_cannot_look_up_the_folder_leaves_it_to_the_shell() {
    let say = |commands| Options { commands, ..Options::default() };
    for options in [
        say(Commands::Refuse),
        say(Commands::EndAtOnce),
        say(Commands::OtherSystem),
        say(Commands::Babble("What?\n")),
        // It hides the shell, or there is none.
        say(Commands::Say(&["\x01?\0"])),
        Options { channels: 1, ..Options::default() },
    ] {
        let (_server, mut client, attempt) = with_shell(options);
        client.send(&attempt, Input::Follow(true));
        wait_for_place(&attempt, &Place::Unknown);
        client.type_text(&attempt, "leave\r");
        wait_for_place(&attempt, &Place::Somewhere("other".to_owned()));
        client.connections.close(attempt.connection);
        client.expect_no_tasks();
    }
}

#[test]
fn names_keep_every_byte_the_server_gave_them() {
    let (server, client, attempt) = files_only(Options::default());
    let odd = b"/srv/caf\xe9 \xe2\x80\xae.txt".to_vec();
    server.disk.lock().unwrap().put(&odd, Node::File(b"latin".to_vec()));
    let mut screen = Screen::of(&client, &attempt);

    for folder in ["/srv/Ünïcode ☂", "/srv/Ünïcode ☂/more 'quotes' $(ls)"] {
        assert_eq!(screen.do_it(Work::CreateFolder(path(folder))), Answer::Done);
    }
    let listing = screen.list("/srv/Ünïcode ☂/../Ünïcode ☂/./");
    assert_eq!(listing.folder, path("/srv/Ünïcode ☂"));
    assert_eq!(names(&listing), ["more 'quotes' $(ls)"]);

    // It looks harmless on the screen, and is still found.
    let listing = screen.list("/srv");
    assert_eq!(names(&listing)[2], "caf\\xe9 \\u{202e}.txt");
    let from = listing.folder.join(&listing.entries()[2].name);
    assert_eq!(from.as_bytes(), odd);
    assert_eq!(text(screen.do_it(Work::Open(from.clone()))), ("latin".to_owned(), false));
    let to = RemotePath::new(b"/srv/caf\xe8".to_vec());
    assert_eq!(screen.do_it(Work::Rename { from, to: to.clone() }), Answer::Done);
    assert_eq!(server.disk.lock().unwrap().file(b"/srv/caf\xe8"), Some(&b"latin"[..]));
    assert_eq!(screen.do_it(Work::Remove { path: to, kind: Kind::File }), Answer::Done);
    assert_eq!(names(&screen.list("/srv")), ["www", "Ünïcode ☂"]);
}

#[test]
fn a_link_is_followed_to_open_it_but_never_to_delete_it() {
    let (server, client, attempt) = files_only(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/home/dev/page", Node::Link(b"../../srv/www/index.html".to_vec()));
        disk.put("/home/dev/gone", Node::Link(b"/nowhere".to_vec()));
        disk.put("/home/dev/loop", Node::Link(b"loop".to_vec()));
        disk.put("/home/dev/disk", Node::Device);
    }
    let mut screen = Screen::of(&client, &attempt);
    let mut open = |name: &str| screen.do_it(Work::Open(path(HOME).join_text(name)));
    let Answer::Listed(listing) = open("site") else { panic!() };
    assert_eq!(
        (listing.folder.clone(), names(&listing)),
        (path("/srv/www"), vec!["index.html".into()])
    );
    assert_eq!(text(open("page")), ("<h1>It works</h1>\n".to_owned(), false));
    let reason = "Could not open “/home/dev/gone”. It is not there.";
    assert_eq!(open("gone"), Answer::Failed(reason.to_owned()));
    let reason = "Could not open “/home/dev/loop”. The server did not say why.";
    assert_eq!(open("loop"), Answer::Failed(reason.to_owned()));
    let reason = "Could not open “/home/dev/disk”. It is neither a file nor a folder.";
    assert_eq!(open("disk"), Answer::Failed(reason.to_owned()));

    for name in ["site", "page", "gone", "loop"] {
        let link = path(HOME).join_text(name);
        assert_eq!(screen.do_it(Work::Remove { path: link, kind: Kind::Link }), Answer::Done);
    }
    let disk = server.disk.lock().unwrap();
    assert!(disk.file("/srv/www/index.html").is_some(), "only the links are gone");
    assert_eq!(disk.inside(HOME).len(), 4);
}

/// Shorter paths for tests.
trait JoinText {
    fn join_text(&self, name: &str) -> RemotePath;
}

impl JoinText for RemotePath {
    fn join_text(&self, name: &str) -> RemotePath {
        self.join(&runedesk::files::FileName::typed(name).unwrap())
    }
}

#[test]
fn nothing_is_deleted_but_what_was_agreed_to() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let remove = |path: &str, kind| Work::Remove { path: RemotePath::new(path), kind };

    // Someone else was faster and put a link or a folder there.
    let changed = "It has changed. Refresh the folder and look again.";
    for (target, kind) in [
        ("/home/dev/site", Kind::Folder),
        ("/home/dev/site", Kind::File),
        ("/home/dev/Documents", Kind::File),
        ("/home/dev/notes.txt", Kind::Folder),
        ("/home/dev/missing", Kind::File),
    ] {
        let reason = screen.refusal(remove(target, kind));
        assert_eq!(reason, format!("“{target}” was not deleted. {changed}"));
    }
    let reason = screen.refusal(remove("/srv", Kind::Folder));
    assert!(reason.ends_with("It may not be empty."), "{reason}");
    let disk = || server.disk.lock().unwrap();
    assert!(!disk().requests.iter().any(|request| request.starts_with("remove")));
    assert_eq!(disk().nodes.len(), 10, "everything is still there");

    assert_eq!(screen.do_it(remove("/home/dev/Documents", Kind::Folder)), Answer::Done);
    assert_eq!(screen.do_it(remove("/home/dev/notes.txt", Kind::File)), Answer::Done);
    assert_eq!(names(&screen.list(HOME)), [".profile", "site"]);
}

#[test]
fn a_new_name_never_replaces_something() {
    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().replaces = true;
    let mut screen = Screen::of(&client, &attempt);
    let taken = "There already is something with this name.";
    for to in ["/home/dev/.profile", "/home/dev/site", "/srv/www"] {
        let work = Work::Rename { from: path("/home/dev/notes.txt"), to: path(to) };
        assert_eq!(screen.refusal(work), format!("It was not renamed. {taken}"));
        let reason = screen.refusal(Work::CreateFolder(path(to)));
        assert_eq!(reason, format!("The folder was not created. {taken}"));
    }
    let to = path("/srv/www/moved.txt");
    let work = Work::Rename { from: path("/home/dev/notes.txt"), to };
    assert_eq!(screen.do_it(work), Answer::Done);
    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.file("/srv/www/moved.txt"), Some(&b"first line\nsecond line\n"[..]));
    assert_eq!(disk.file("/home/dev/.profile"), Some(&b"export EDITOR=vi\n"[..]));
}

#[test]
fn what_the_server_does_not_allow_is_explained_and_leaves_nothing_behind() {
    let (server, client, attempt) = files_only(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.denied.insert(b"/srv/www".to_vec());
        disk.denied.insert(b"/home/dev/notes.txt".to_vec());
    }
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "new.txt", b"new");
    let from = path("/srv/www/index.html");
    let to = folder.path().join("index.html");
    let denied = "The server does not allow it.";
    let reason = screen.refusal(Work::Open(path("/srv/www")));
    assert_eq!(reason, format!("Could not open “/srv/www”. {denied}"));
    for work in [
        Work::List(Some(path("/srv/www"))),
        Work::Open(path("/home/dev/notes.txt")),
        Work::CreateFolder(path("/srv/www/new")),
        Work::Rename { from: from.clone(), to: path("/srv/old.html") },
        Work::Remove { path: from.clone(), kind: Kind::File },
        Work::Transfer(Transfer::Download { from, to }),
        upload(&file, "/srv/www/new.txt", false),
        upload(&file, "/srv/www/index.html", true),
    ] {
        let reason = screen.refusal(work.clone());
        assert!(reason.contains(denied), "{work:?}: {reason}");
    }
    assert_eq!(names_in(folder.path()), ["new.txt"]);
    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.nodes.len(), 10);
    assert_eq!(disk.file("/srv/www/index.html"), Some(&b"<h1>It works</h1>\n"[..]));
}

#[test]
fn what_is_not_a_name_is_left_out_and_counted() {
    let (server, client, attempt) = files_only(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/many", Node::Folder);
        for number in 0..250 {
            disk.put(format!("/srv/many/{number:03}"), Node::File(Vec::new()));
        }
        disk.put(b"/srv/many/nul\0", Node::File(Vec::new()));
        disk.put("/srv/many/..", Node::Folder);
        disk.put("/srv/many/", Node::Folder);
    }
    let mut screen = Screen::of(&client, &attempt);
    let listing = screen.list("/srv/many");
    assert_eq!((listing.entries().len(), listing.left_out), (250, 2));
    assert_eq!(listing.entries()[249].name.to_string(), "249");
}

#[test]
fn a_folder_without_an_end_is_cut_off_or_given_up() {
    let (server, client, attempt) = files_only(Options::default());
    let disk = || server.disk.lock().unwrap();
    disk().invents = Some(8);
    let mut screen = Screen::of(&client, &attempt);
    let listing = screen.list("/srv");
    assert!(listing.is_cut);
    // One more than the limit, because answers of a hundred names came after `www`.
    assert_eq!((listing.entries().len(), listing.left_out), (100_001, 0));

    // Names that nobody could read count too.
    disk().invents = Some(1_024);
    let listing = screen.list("/srv");
    assert!(listing.is_cut);
    assert_eq!((names(&listing), listing.left_out), (vec!["www".to_owned()], 100_000));

    disk().pace = Duration::from_millis(5);
    for work in [Work::List(Some(path("/srv"))), Work::Open(path("/srv"))] {
        disk().reads = 0;
        let ticket = screen.start(work);
        until("it is on its way", || (disk().reads > 3).then_some(()));
        screen.stop(ticket);
        assert_eq!(screen.end(ticket), Answer::Stopped);
        assert!(disk().reads < 900, "it was not over by itself");
    }
    disk().invents = None;
    assert_eq!(names(&screen.list("/srv")), ["www"]);
}

fn look(path: &str, folder: Option<&str>) -> Work {
    Work::Look { path: path.to_owned(), or: vec![], folder: folder.map(RemotePath::new) }
}

#[test]
fn a_picture_is_read_from_where_a_program_wrote_about_it() {
    let answers = &["\x01/srv/www\n\0"];
    let (server, client, attempt) =
        with_shell(Options { commands: Commands::Say(answers), ..Options::default() });
    let bytes = noise(100_000);
    let disk = || server.disk.lock().unwrap();
    disk().put("/srv/www/a.png", Node::File(bytes.clone()));
    disk().put("/home/dev/b.png", Node::File(b"b".to_vec()));
    let mut screen = Screen::of(&client, &attempt);
    let found = |bytes: &[u8]| Answer::Picture(Contents(bytes.to_vec()));
    for place in ["/srv/www/a.png", "a.png", "./a.png", "../www/a.png"] {
        // The folder of the program counts more than the one of the shell.
        assert_eq!(screen.do_it(look(place, Some("/home/dev"))), found(&bytes), "{place}");
    }
    assert_eq!(screen.do_it(look("~/b.png", None)), found(b"b"));
    assert_eq!(screen.do_it(Work::Open(path("/srv/www/a.png"))), found(&bytes));
    assert_eq!(server.seen.lock().unwrap().asked, [1, 1, 1], "it only asks if it has to");
    let reason = "Could not open “/srv/www/b.png”. It is not there.";
    assert_eq!(screen.refusal(look("b.png", None)), reason);
    let or = ["no.png", "~/b.png", "a.png"].map(str::to_owned).to_vec();
    let mut look_for = |path: &str| {
        screen.do_it(Work::Look { path: path.to_owned(), or: or.clone(), folder: None })
    };
    assert_eq!(look_for("/srv/www as b.png"), found(b"b"), "the first that is there");
    assert_eq!(look_for("/srv/www/a.png"), found(&bytes));
    assert_eq!(server.shells(), [""], "nothing was typed to find out");
}

#[test]
fn nothing_waits_for_the_folder_of_a_program() {
    let late = Duration::from_secs(3);
    for options in [
        Options { commands: Commands::KeepSilent, ..Options::default() },
        Options { channel_delay: late, ..Options::default() },
    ] {
        let (_server, mut client, attempt) = with_shell(options);
        let mut screen = Screen::of(&client, &attempt);
        screen.list("/srv");
        let started = Instant::now();
        let ticket = screen.start(look("a.png", None));
        screen.list("/srv");
        assert_eq!(screen.said(ticket), []);
        screen.stop(ticket);
        assert_eq!(screen.end(ticket), Answer::Stopped);
        assert!(started.elapsed() < late, "it took {:?}", started.elapsed());
        client.connections.close(attempt.connection);
        client.expect_no_tasks();
    }
}

#[test]
fn without_the_folder_of_the_program_the_one_of_the_shell_or_the_home_counts() {
    let (server, client, attempt) = with_shell(Options::default());
    server.disk.lock().unwrap().put("/srv/www/a.png", Node::File(b"a".to_vec()));
    server.disk.lock().unwrap().put("/home/dev/a.png", Node::File(b"home".to_vec()));
    let mut screen = Screen::of(&client, &attempt);
    let found = |bytes: &[u8]| Answer::Picture(Contents(bytes.to_vec()));
    assert_eq!(screen.do_it(look("a.png", Some("/srv/www"))), found(b"a"));
    assert_eq!(screen.do_it(look("a.png", None)), found(b"home"));
}

#[test]
fn a_whole_path_of_a_windows_server_is_read_the_way_its_sftp_wants_it() {
    let (server, client, attempt) = with_shell(Options::default());
    for (path, node) in [
        ("/C:", Node::Folder),
        ("/C:/My out", Node::Folder),
        ("/C:/My out/a.png", Node::File(b"a".to_vec())),
    ] {
        server.disk.lock().unwrap().put(path, node);
    }
    let mut screen = Screen::of(&client, &attempt);
    for path in [r"C:\My out\a.png", "C:/My out/a.png"] {
        let found = Answer::Picture(Contents(b"a".to_vec()));
        assert_eq!(screen.do_it(look(path, Some("/srv/www"))), found, "{path}");
    }
    assert_eq!(server.seen.lock().unwrap().asked, [0; 0], "no folder matters");
}

#[test]
fn only_a_file_of_a_sensible_size_is_a_picture() {
    let (server, client, attempt) = files_only(Options::default());
    let disk = || server.disk.lock().unwrap();
    disk().put("/srv/huge.png", Node::File(vec![0; PICTURE + 1]));
    disk().put("/srv/disk.png", Node::Device);
    disk().put("/srv/slow.png", Node::File(noise(20 * 1024 * 1024)));
    let mut screen = Screen::of(&client, &attempt);
    let reason = |what: &str, why: &str| format!("Could not open “/srv/{what}”. {why}");
    let large = reason("huge.png", "It is too large to show it here.");
    assert_eq!(screen.refusal(look("/srv/huge.png", None)), large);
    assert_eq!(screen.refusal(Work::Open(path("/srv/huge.png"))), large);
    let device = reason("disk.png", "It is not a file.");
    assert_eq!(screen.refusal(look("/srv/disk.png", None)), device);

    disk().pace = Duration::from_millis(5);
    let ticket = screen.start(look("/srv/slow.png", None));
    let is_read = || disk().requests.iter().any(|it| it.starts_with("read /srv/slow.png"));
    until("it is on its way", || is_read().then_some(()));
    screen.stop(ticket);
    assert_eq!(screen.end(ticket), Answer::Stopped);
    until("the server closes it", || (disk().open == 0).then_some(()));
}

#[test]
fn half_of_something_is_not_taken_for_all_of_it() {
    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().put("/srv/www/long", Node::File(noise(100_000)));
    server.disk.lock().unwrap().is_worn = true;
    let mut screen = Screen::of(&client, &attempt);
    screen.refusal(Work::List(Some(path("/srv/www"))));
    screen.refusal(Work::Open(path("/srv/www")));
    screen.refusal(Work::Open(path("/srv/www/long")));
    let folder = tempfile::tempdir().unwrap();
    let Answer::Failed(_) = screen.download("/srv/www/long", &folder.path().join("long")) else {
        panic!("it was not noticed")
    };
    assert_eq!(names_in(folder.path()), [""; 0]);
}

#[test]
fn nothing_stays_open_on_the_server() {
    let (server, client, attempt) = files_only(Options::default());
    let disk = || server.disk.lock().unwrap();
    disk().put("/srv/big", Node::File(noise(4 * 1024 * 1024)));
    disk().put("/srv/program", Node::File(b"\x7fELF\0".to_vec()));
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "file", &noise(4 * 1024 * 1024));
    let mut screen = Screen::of(&client, &attempt);
    let there = || path("/srv/big");
    for work in [Work::List(None), Work::Open(there()), Work::Open(path("/srv/program"))] {
        screen.do_it(work);
    }
    for to in ["/srv/new", "/home/dev/notes.txt"] {
        assert_eq!(screen.upload(&file, to, true), Answer::Done);
    }
    let back = folder.path().join("back");
    assert_eq!(screen.download("/srv/big", &back), Answer::Done);
    disk().pace = SLOW;
    let download = Transfer::Download { from: there(), to: back };
    for work in [Work::Transfer(download), upload(&file, "/srv/other", false)] {
        let ticket = screen.start(work);
        wait_until_moving(&screen, ticket);
        screen.stop(ticket);
        screen.end(ticket);
    }
    until("everything is closed", || (disk().open == 0).then_some(()));
}

#[test]
fn a_list_may_end_with_an_empty_answer() {
    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().ends_with_nothing = true;
    let listing = Screen::of(&client, &attempt).list("/srv");
    assert_eq!((names(&listing), listing.is_cut), (vec!["www".to_owned()], false));
}

#[test]
fn a_path_from_the_server_is_only_taken_if_it_can_be_one() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let says = |real: &[u8]| server.disk.lock().unwrap().real = Some(real.to_vec());
    for (real, folder) in [("/srv/", "/srv"), ("/srv//", "/srv"), ("/", "/"), ("//", "/")] {
        says(real.as_bytes());
        assert_eq!(screen.list("/srv").folder, path(folder), "{real}");
    }
    says(b"srv");
    let reason = screen.refusal(Work::List(Some(path("/srv"))));
    assert!(reason.ends_with("The server did not say where that is."), "{reason}");
    // Each part of it would be a step on the way that the window shows.
    says(&b"/a".repeat(100_000));
    let reason = screen.refusal(Work::List(Some(path("/srv"))));
    assert!(reason.ends_with("The server says that its path is longer than any can be."));
}

#[test]
fn a_preview_is_the_start_of_a_text() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let mut read = |bytes: Vec<u8>| {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/text", Node::File(bytes));
        disk.requests.clear();
        drop(disk);
        screen.do_it(Work::Open(path("/srv/text")))
    };
    assert_eq!(text(read(Vec::new())), (String::new(), false));
    let full = "x".repeat(PREVIEW);
    assert_eq!(text(read(full.clone().into_bytes())), (full.clone(), false));
    assert_eq!(text(read((full.clone() + "y").into_bytes())), (full.clone(), true));
    // The limit is in the middle of a character.
    let long = "x".repeat(PREVIEW - 1) + &"ä".repeat(100_000);
    assert_eq!(text(read(long.into_bytes())), ("x".repeat(PREVIEW - 1), true));
    let Answer::Read(preview) = read(b"caf\xe9\n".to_vec()) else { panic!() };
    assert_eq!((preview.contents.0, preview.is_cut), (b"caf\xe9\n".to_vec(), false));
    let reason = "Could not open “/srv/text”. It is not a text file.";
    assert_eq!(read(b"\x7fELF\x02\0\0".to_vec()), Answer::Failed(reason.to_owned()));

    // A window can show only so many lines.
    let lines = "\n".repeat(10_000);
    assert_eq!(text(read(lines.clone().into_bytes())), (lines.clone(), false));
    assert_eq!(text(read((lines.clone() + "more").into_bytes())), (lines, true));

    // Servers may send less than they are asked for.
    server.disk.lock().unwrap().most = 1000;
    assert_eq!(text(read((full.clone() + "y").into_bytes())), (full, true));
}

fn save(file: &str, contents: &[u8], before: Option<&[u8]>) -> Work {
    let contents = Contents(contents.to_vec());
    Work::Save { file: path(file), contents, before: before.map(|bytes| Contents(bytes.to_vec())) }
}

#[test]
fn a_text_is_saved_in_the_file_it_came_from() {
    let (server, client, attempt) = files_only(Options::default());
    let page = b"/srv/www/index.html".to_vec();
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/home/dev/page", Node::Link(b"../../srv/www/index.html".to_vec()));
        disk.nodes.get_mut(&page).unwrap().1 = 0o100_600;
    }
    let mut screen = Screen::of(&client, &attempt);
    let mut before = b"<h1>It works</h1>\n".to_vec();
    // It gets longer and shorter, also by more than one message can have.
    for length in [100_000, 5, 0, 32 * 1024 + 1] {
        let contents = noise(length);
        let answer = screen.do_it(save("/home/dev/page", &contents, Some(&before)));
        assert_eq!(answer, Answer::Done, "{length}");
        let disk = server.disk.lock().unwrap();
        assert!(disk.nodes[&page] == (Node::File(contents.clone()), 0o100_600), "{length}");
        before = contents;
    }
    let disk = server.disk.lock().unwrap();
    assert!(matches!(disk.nodes[&b"/home/dev/page"[..]].0, Node::Link(_)));
    assert_eq!(disk.inside("/srv/www").len(), 1, "nothing else is left there");
}

#[test]
fn a_file_that_changed_meanwhile_is_left_as_it_is() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    for now in [Some(&b"other"[..]), Some(b"text\n and more"), Some(b"tex"), Some(b""), None] {
        {
            let mut disk = server.disk.lock().unwrap();
            disk.nodes.remove(&b"/srv/text"[..]);
            if let Some(now) = now {
                disk.put("/srv/text", Node::File(now.to_vec()));
            }
        }
        let answer = screen.do_it(save("/srv/text", b"mine", Some(b"text\n")));
        assert_eq!(answer, Answer::Changed, "{now:?}");
        assert_eq!(server.disk.lock().unwrap().file("/srv/text"), now);
        // Someone was asked, and wants it that way.
        assert_eq!(screen.do_it(save("/srv/text", b"mine", None)), Answer::Done);
        assert_eq!(server.disk.lock().unwrap().file("/srv/text"), Some(&b"mine"[..]));
    }
}

#[test]
fn a_text_that_cannot_be_saved_says_what_became_of_the_file() {
    let (server, client, attempt) = files_only(Options::default());
    let disk = || server.disk.lock().unwrap();
    let mut screen = Screen::of(&client, &attempt);
    let notes = b"first line\nsecond line\n";
    let mut refused = || screen.refusal(save("/home/dev/notes.txt", b"mine", Some(notes)));

    disk().denied.insert(b"/home/dev/notes.txt".to_vec());
    let reason = "Could not save “/home/dev/notes.txt”. The server does not allow it.";
    assert_eq!(refused(), reason);
    assert_eq!(disk().file("/home/dev/notes.txt"), Some(&notes[..]));

    disk().denied.clear();
    let incomplete = "The file on the server is incomplete now. Your text is still here.";
    disk().room = 3;
    let reason = refused();
    assert!(reason.ends_with(incomplete), "{reason}");
    disk().put("/home/dev/notes.txt", Node::File(notes.to_vec()));
    disk().room = usize::MAX;
    disk().full_at_the_end = true;
    let reason = refused();
    assert!(reason.ends_with(incomplete), "{reason}");
    disk().full_at_the_end = false;
    until("nothing stays open", || (disk().open == 0).then_some(()));
    assert_eq!(disk().channels, 1, "the others can go on");
}

#[test]
fn files_arrive_as_they_were_sent() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let part = 32 * 1024;
    for (length, most) in [
        (0, usize::MAX),
        (1, usize::MAX),
        (part - 1, usize::MAX),
        (part, usize::MAX),
        (part + 1, 10_000),
        (5 * 1024 * 1024 + 7, usize::MAX),
    ] {
        server.disk.lock().unwrap().most = most;
        let bytes = noise(length);
        let file = local(folder.path(), "out", &bytes);
        let to = format!("/srv/{length} ä");
        assert_eq!(screen.upload(&file, &to, false), Answer::Done);
        let requests = std::mem::take(&mut server.disk.lock().unwrap().requests);
        let writes: Vec<_> = requests.iter().filter(|it| it.starts_with("write")).collect();
        let is_new = |it: &&String| it.starts_with("write new /srv/");
        assert!(writes.len() == 1 && writes.iter().all(is_new), "never into another file");
        assert_eq!(server.disk.lock().unwrap().file(&to), Some(&bytes[..]), "{length} up");
        let back = folder.path().join("back");
        assert_eq!(screen.download(&to, &back), Answer::Done);
        assert!(std::fs::read(&back).unwrap() == bytes, "{length} down");
        assert_eq!(names_in(folder.path()), ["back", "out"], "no unfinished files");
        assert_eq!(server.disk.lock().unwrap().inside("/srv").len(), 2);

        let moved = |answer: &Answer| match answer {
            Answer::Moved { done, total } => Some((*done, *total)),
            _ => None,
        };
        let progress: Vec<_> =
            screen.said(Ticket(screen.ticket)).iter().filter_map(moved).collect();
        assert!(progress.is_sorted(), "{progress:?}");
        assert!(progress.iter().all(|(done, total)| done <= total && *total == length as u64));
        assert!(length == 0 || !progress.is_empty());
        server.disk.lock().unwrap().nodes.remove(to.as_bytes());
    }
}

/// Waits until some of a transfer has arrived.
fn wait_until_moving(screen: &Screen, ticket: Ticket) {
    until("the transfer moves", || (!screen.said(ticket).is_empty()).then_some(()));
}

const SLOW: Duration = Duration::from_millis(20);

#[test]
fn a_download_is_not_there_before_it_is_complete() {
    let (server, client, attempt) = with_shell(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/big", Node::File(noise(8 * 1024 * 1024)));
        disk.pace = SLOW;
    }
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let old = local(folder.path(), "old", b"before");
    let work = |to: &Path| {
        let (from, to) = (path("/srv/big"), to.to_owned());
        Work::Transfer(Transfer::Download { from, to })
    };
    let (new, over) = (folder.path().join("new"), old.clone());
    let tickets = [screen.start(work(&new)), screen.start(work(&over))];
    tickets.iter().for_each(|ticket| wait_until_moving(&screen, *ticket));
    assert!(!new.exists(), "half of it already has the name");
    assert_eq!(std::fs::read(&old).unwrap(), b"before");
    assert_eq!(names_in(folder.path()).len(), 3);

    // The shell does not have to wait for it.
    client.type_text(&attempt, "meanwhile");
    attempt.wait_for("meanwhile");
    assert_eq!(screen.said(tickets[0]).iter().filter(|it| **it == Answer::Done).count(), 0);

    tickets.iter().for_each(|ticket| screen.stop(*ticket));
    for ticket in tickets {
        assert_eq!(screen.end(ticket), Answer::Stopped);
    }
    until("the unfinished files are gone", || (names_in(folder.path()) == ["old"]).then_some(()));
    assert_eq!(std::fs::read(&old).unwrap(), b"before");

    // Whatever was stopped does not get in the way of the next one.
    {
        let mut disk = server.disk.lock().unwrap();
        disk.pace = Duration::ZERO;
        disk.put("/srv/small", Node::File(b"small".to_vec()));
    }
    assert_eq!(screen.download("/srv/small", &old), Answer::Done);
    assert_eq!(std::fs::read(&old).unwrap(), b"small");
}

#[test]
fn folders_open_while_large_files_are_on_their_way() {
    let (server, client, attempt) = files_only(Options::default());
    let folder = tempfile::tempdir().unwrap();
    let bytes = noise(16 * 1024 * 1024);
    let file = local(folder.path(), "big", &bytes);
    server.disk.lock().unwrap().put("/srv/big", Node::File(bytes));
    let mut screen = Screen::of(&client, &attempt);
    let download = Transfer::Download { from: path("/srv/big"), to: folder.path().join("back") };
    for work in [Work::Transfer(download), upload(&file, "/srv/new", false)] {
        // It is on a fast line at first, and then on a slow one.
        let ticket = screen.start(work);
        wait_until_moving(&screen, ticket);
        server.disk.lock().unwrap().pace = Duration::from_millis(60);
        screen.list("/srv");
        screen.list("/srv/www");
        assert!(matches!(screen.said(ticket).last(), Some(Answer::Moved { .. })));
        screen.stop(ticket);
        assert_eq!(screen.end(ticket), Answer::Stopped);
        server.disk.lock().unwrap().pace = Duration::ZERO;
    }
}

#[test]
fn a_connection_that_breaks_leaves_no_half_of_a_download() {
    let (server, client, attempt) = files_only(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/big", Node::File(noise(8 * 1024 * 1024)));
        disk.pace = SLOW;
    }
    let folder = tempfile::tempdir().unwrap();
    let mut screen = Screen::of(&client, &attempt);
    let (from, to) = (path("/srv/big"), folder.path().join("big"));
    let ticket = screen.start(Work::Transfer(Transfer::Download { from, to }));
    wait_until_moving(&screen, ticket);
    server.cut();
    until("the end is reported", || {
        let last = client.reports_of(attempt.connection).pop();
        matches!(last, Some(Progress::Ended(Some(_)))).then_some(())
    });
    assert!(!screen.said(ticket).contains(&Answer::Done));
    until("nothing is left", || names_in(folder.path()).is_empty().then_some(()));
    client.expect_no_tasks();
}

#[test]
fn an_upload_that_is_cut_off_does_not_look_complete() {
    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().pace = SLOW;
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "big", &noise(8 * 1024 * 1024));
    let mut screen = Screen::of(&client, &attempt);
    let ticket = screen.start(upload(&file, "/srv/big", false));
    wait_until_moving(&screen, ticket);
    server.cut();
    until("the end is reported", || {
        let last = client.reports_of(attempt.connection).pop();
        matches!(last, Some(Progress::Ended(Some(_)))).then_some(())
    });
    assert!(!screen.said(ticket).contains(&Answer::Done));
    client.expect_no_tasks();
    // Nobody is left who could remove what the server has got.
    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.file("/srv/big"), None);
    assert!(disk.nodes.keys().any(|path| path.ends_with(b".part")), "{:?}", disk.nodes.keys());
}

#[test]
fn a_file_that_got_shorter_is_not_taken_for_the_whole() {
    let (server, client, attempt) = files_only(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/log", Node::File(noise(8 * 1024 * 1024)));
        disk.pace = SLOW;
    }
    let folder = tempfile::tempdir().unwrap();
    let mut screen = Screen::of(&client, &attempt);
    let (from, to) = (path("/srv/log"), folder.path().join("log"));
    let ticket = screen.start(Work::Transfer(Transfer::Download { from, to }));
    wait_until_moving(&screen, ticket);
    server.disk.lock().unwrap().put("/srv/log", Node::File(noise(100)));
    let Answer::Failed(reason) = screen.end(ticket) else { panic!() };
    assert!(reason.contains("got shorter"), "{reason}");
    assert!(names_in(folder.path()).is_empty());
}

#[test]
fn a_file_that_is_shorter_than_the_server_says_can_be_downloaded() {
    let (server, client, attempt) = files_only(Options::default());
    // Everything in /sys is like that.
    server.disk.lock().unwrap().claims = Some(4096);
    let folder = tempfile::tempdir().unwrap();
    let to = folder.path().join("notes");
    let mut screen = Screen::of(&client, &attempt);
    assert_eq!(screen.download("/home/dev/notes.txt", &to), Answer::Done);
    assert_eq!(std::fs::read(&to).unwrap(), b"first line\nsecond line\n");
}

/// The unfinished file of a download into `folder`.
fn unfinished(folder: &Path) -> std::path::PathBuf {
    let name = until("the download starts", || {
        names_in(folder).into_iter().find(|name| name.starts_with(".runedesk-"))
    });
    folder.join(name)
}

/// Who may use a file, in the words of this system.
fn rights(file: &Path) -> String {
    let file = file.to_str().unwrap();
    if cfg!(windows) {
        // How far it is indented depends on the length of the path.
        run("icacls", &[file]).replace(file, "").split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        run("ls", &["-l", file]).split(' ').next().unwrap().to_owned()
    }
}

fn run(command: &str, arguments: &[&str]) -> String {
    let output = std::process::Command::new(command).args(arguments).output().unwrap();
    assert!(output.status.success(), "{command} {arguments:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_download_over_a_private_file_is_as_private() {
    let (server, client, attempt) = files_only(Options::default());
    let bytes = noise(4 * 1024 * 1024);
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/big", Node::File(bytes.clone()));
        disk.pace = Duration::from_millis(300);
    }
    let folder = tempfile::tempdir().unwrap();
    if cfg!(windows) {
        // A new file is for everyone here. On other systems it always is.
        run("icacls", &[folder.path().to_str().unwrap(), "/grant", "*S-1-1-0:(OI)(CI)R"]);
    }
    let to = local(folder.path(), "key", b"old");
    let open = rights(&to);
    if cfg!(windows) {
        run("icacls", &[to.to_str().unwrap(), "/inheritance:d"]);
        run("icacls", &[to.to_str().unwrap(), "/remove", "*S-1-1-0"]);
    } else {
        run("chmod", &["600", to.to_str().unwrap()]);
    }
    let private = rights(&to);
    assert_ne!(private, open);

    let mut screen = Screen::of(&client, &attempt);
    let (from, over) = (path("/srv/big"), to.clone());
    let ticket = screen.start(Work::Transfer(Transfer::Download { from, to: over }));
    let part = unfinished(folder.path());
    wait_until_moving(&screen, ticket);
    assert_eq!(rights(&part), private, "while it is on its way");
    server.disk.lock().unwrap().pace = Duration::ZERO;
    assert_eq!(screen.end(ticket), Answer::Done);
    assert_eq!(std::fs::read(&to).unwrap(), bytes);
    assert_eq!(rights(&to), private);
}

// Only Windows lets a test get in the way of a file like this.
#[cfg(windows)]
#[test]
fn a_download_that_cannot_be_written_leaves_the_old_file_alone() {
    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().pace = Duration::from_millis(300);
    let folder = tempfile::tempdir().unwrap();
    let old = local(folder.path(), "old", b"before");
    let mut screen = Screen::of(&client, &attempt);
    let (from, to) = (path("/home/dev/notes.txt"), old.clone());
    let ticket = screen.start(Work::Transfer(Transfer::Download { from, to }));
    let part = std::fs::File::options().write(true).open(unfinished(folder.path())).unwrap();
    // From here on every write fails, as it does on a full disk.
    part.lock().unwrap();
    let Answer::Failed(reason) = screen.end(ticket) else { panic!("it was not noticed") };
    assert!(reason.contains("could not be saved"), "{reason}");
    assert_eq!(std::fs::read(&old).unwrap(), b"before");
}

#[cfg(windows)]
#[test]
fn a_download_waits_for_a_program_that_looks_at_it() {
    use std::os::windows::fs::OpenOptionsExt;

    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().pace = Duration::from_millis(100);
    let folder = tempfile::tempdir().unwrap();
    let mut screen = Screen::of(&client, &attempt);
    let (from, to) = (path("/home/dev/notes.txt"), folder.path().join("notes"));
    let ticket = screen.start(Work::Transfer(Transfer::Download { from, to }));
    // As a virus scanner does: others may read and write it, but not rename it.
    let part = unfinished(folder.path());
    let scanner = std::fs::File::options().read(true).share_mode(3).open(part).unwrap();
    std::thread::sleep(Duration::from_millis(700));
    drop(scanner);
    assert_eq!(screen.end(ticket), Answer::Done);
    assert_eq!(names_in(folder.path()), ["notes"]);
}

#[test]
fn an_upload_replaces_a_file_only_when_told_to() {
    let (server, client, attempt) = files_only(Options::default());
    let disk = || server.disk.lock().unwrap();
    disk().put("/srv/shared", Node::Link(b"/home/dev/notes.txt".to_vec()));
    disk().nodes.get_mut(&b"/home/dev/notes.txt"[..]).unwrap().1 = 0o100_600;
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "notes.txt", b"new");
    assert_eq!(screen.upload(&file, "/home/dev/notes.txt", false), Answer::Exists);
    assert_eq!(disk().file("/home/dev/notes.txt"), Some(&b"first line\nsecond line\n"[..]));
    let reason = screen.refusal(upload(&file, "/home/dev/Documents", true));
    assert!(reason.ends_with("There already is a folder with this name."), "{reason}");
    let reason = screen.refusal(upload(&file, "/home/dev/site", true));
    assert!(reason.ends_with("What is there now is not a file."), "{reason}");

    // The link still leads to the file, and the file still belongs to the same
    // people.
    assert_eq!(screen.upload(&file, "/srv/shared", true), Answer::Done);
    let (node, mode) = disk().nodes[&b"/home/dev/notes.txt"[..]].clone();
    assert_eq!((node, mode), (Node::File(b"new".to_vec()), 0o100_600));
    assert!(matches!(disk().nodes[&b"/srv/shared"[..]].0, Node::Link(_)));
}

#[test]
fn an_upload_changes_nothing_if_it_is_stopped_before_it_sends_anything() {
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "notes.txt", b"new");
    let start = |screen: &mut Screen, server: &Server, to: &str| {
        // Long enough to be stopped while it looks at what is there.
        server.disk.lock().unwrap().pace = Duration::from_millis(300);
        let ticket = screen.start(upload(&file, to, true));
        let asked = format!("lstat {to}");
        let is_asked = || server.disk.lock().unwrap().requests.contains(&asked).then_some(());
        until("the server is asked", is_asked);
        ticket
    };
    let is_unchanged = |server: &Server| {
        let disk = server.disk.lock().unwrap();
        assert!(!disk.requests.iter().any(|it| it.starts_with("write")), "{:?}", disk.requests);
        assert_eq!(disk.file("/home/dev/notes.txt"), Some(&b"first line\nsecond line\n"[..]));
    };
    let (server, mut client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    for to in ["/home/dev/notes.txt", "/home/dev/new.txt"] {
        let ticket = start(&mut screen, &server, to);
        screen.stop(ticket);
        assert_eq!(screen.end(ticket), Answer::Stopped);
        // Whatever was sent before this has arrived.
        screen.list("/srv");
        is_unchanged(&server);
    }
    start(&mut screen, &server, "/home/dev/notes.txt");
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    is_unchanged(&server);
}

#[test]
fn replacing_goes_on_with_the_ticket_that_asked_for_it() {
    let (_server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "notes.txt", b"new");
    // Now and then the answer comes before the end of the first try is noted.
    for _ in 0..200 {
        let ticket = screen.start(upload(&file, "/home/dev/notes.txt", false));
        assert_eq!(screen.end(ticket), Answer::Exists);
        screen.ticket -= 1;
        assert_eq!(screen.start(upload(&file, "/home/dev/notes.txt", true)), ticket);
        let end = until("it is replaced", || {
            let said = screen.said(ticket);
            let is_over = |it: &&Answer| !matches!(it, Answer::Moved { .. } | Answer::Exists);
            said.iter().find(is_over).cloned()
        });
        assert_eq!(end, Answer::Done);
    }
}

#[test]
fn a_local_file_that_gets_shorter_is_not_taken_for_the_whole() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    server.disk.lock().unwrap().pace = SLOW;
    for (to, replace) in [("/srv/new", false), ("/home/dev/notes.txt", true)] {
        let file = local(folder.path(), "log", &noise(4 * 1024 * 1024));
        let ticket = screen.start(upload(&file, to, replace));
        wait_until_moving(&screen, ticket);
        // Another program starts it again.
        std::fs::File::create(&file).unwrap();
        let Answer::Failed(reason) = screen.end(ticket) else { panic!("it was not noticed") };
        assert!(reason.contains("got shorter"), "{reason}");
        assert_eq!(reason.ends_with("The file on the server is incomplete now."), replace);
    }
    assert_eq!(server.disk.lock().unwrap().inside("/srv").len(), 1, "only www");
}

#[cfg(windows)]
#[test]
fn a_file_that_cannot_be_read_replaces_nothing() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "mail", b"new");
    let other = std::fs::File::options().write(true).open(&file).unwrap();
    other.lock().unwrap();
    let reason = screen.refusal(upload(&file, "/home/dev/notes.txt", true));
    assert!(reason.contains("It could not be read"), "{reason}");
    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.file("/home/dev/notes.txt"), Some(&b"first line\nsecond line\n"[..]));
}

#[test]
fn a_file_that_appears_during_an_upload_is_kept() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "mine", &noise(4 * 1024 * 1024));
    let theirs = || Node::File(b"theirs".to_vec());
    server.disk.lock().unwrap().pace = SLOW;
    let ticket = screen.start(upload(&file, "/srv/new", false));
    wait_until_moving(&screen, ticket);
    server.disk.lock().unwrap().put("/srv/new", theirs());
    assert_eq!(screen.end(ticket), Answer::Exists);

    // Even at the very last moment.
    let mut disk = server.disk.lock().unwrap();
    disk.pace = Duration::ZERO;
    disk.surprise = Some((b"/srv/newer".to_vec(), theirs()));
    drop(disk);
    let reason = screen.refusal(upload(&file, "/srv/newer", false));
    assert!(reason.starts_with("Could not upload"), "{reason}");

    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.file("/srv/new"), Some(&b"theirs"[..]));
    assert_eq!(disk.file("/srv/newer"), Some(&b"theirs"[..]));
    assert_eq!(disk.inside("/srv").len(), 3, "no unfinished files");
}

#[test]
fn an_upload_that_does_not_finish_leaves_nothing_or_says_so() {
    let (server, client, attempt) = files_only(Options::default());
    let mut screen = Screen::of(&client, &attempt);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "big", &noise(4 * 1024 * 1024));
    let disk = || server.disk.lock().unwrap();

    // Stopped by a person.
    disk().pace = SLOW;
    let ticket = screen.start(upload(&file, "/srv/new", false));
    wait_until_moving(&screen, ticket);
    assert_eq!(disk().file("/srv/new"), None, "half of it already has the name");
    screen.stop(ticket);
    assert_eq!(screen.end(ticket), Answer::Stopped);
    assert_eq!(disk().inside("/srv").len(), 1);
    let ticket = screen.start(upload(&file, "/home/dev/notes.txt", true));
    wait_until_moving(&screen, ticket);
    screen.stop(ticket);
    let Answer::Failed(reason) = screen.end(ticket) else { panic!() };
    assert!(reason.ends_with("You stopped it. The file on the server is incomplete now."));

    // Stopped by the server, on the way or once it has everything.
    disk().pace = Duration::ZERO;
    disk().room = 1024 * 1024;
    screen.refusal(upload(&file, "/srv/new", false));
    assert_eq!(disk().inside("/srv").len(), 1);
    disk().room = usize::MAX;
    disk().full_at_the_end = true;
    screen.refusal(upload(&file, "/srv/new", false));
    assert_eq!(disk().inside("/srv").len(), 1);
    let reason = screen.refusal(upload(&file, "/home/dev/notes.txt", true));
    assert!(reason.ends_with("The file on the server is incomplete now."), "{reason}");

    // One that nobody may delete is named, and does not end anything else.
    disk().full_at_the_end = false;
    disk().keeps_files = true;
    disk().pace = SLOW;
    let ticket = screen.start(upload(&file, "/srv/new", false));
    wait_until_moving(&screen, ticket);
    screen.stop(ticket);
    let Answer::Failed(reason) = screen.end(ticket) else { panic!() };
    let left = names(&screen.list("/srv")).pop().unwrap();
    assert!(left.starts_with(".runedesk-"), "{left}");
    assert!(reason.contains("You stopped it.") && reason.contains(&left), "{reason}");
    assert_eq!(disk().channels, 1);

    // What cannot be sent does not even get there.
    disk().requests.clear();
    screen.refusal(upload(&folder.path().join("missing"), "/srv/new", false));
    screen.refusal(upload(folder.path(), "/srv/new", false));
    assert_eq!(disk().requests, [""; 0]);
}

#[test]
fn closing_a_tab_stops_its_transfers_and_cleans_up() {
    let (server, mut client, attempt) = with_shell(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/srv/big", Node::File(noise(4 * 1024 * 1024)));
        disk.pace = SLOW;
    }
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "big", &noise(4 * 1024 * 1024));
    let mut screen = Screen::of(&client, &attempt);
    let up = screen.start(upload(&file, "/srv/new", false));
    let (from, to) = (path("/srv/big"), folder.path().join("back"));
    let down = screen.start(Work::Transfer(Transfer::Download { from, to }));
    wait_until_moving(&screen, up);
    wait_until_moving(&screen, down);
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    assert_eq!(names_in(folder.path()), ["big"]);
    assert_eq!(server.disk.lock().unwrap().inside("/srv").len(), 2, "www and big");
}

#[test]
fn a_slow_server_has_time_to_clean_up_after_a_closed_tab() {
    let (server, mut client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().pace = Duration::from_millis(400);
    let folder = tempfile::tempdir().unwrap();
    let file = local(folder.path(), "big", &noise(4 * 1024 * 1024));
    let mut screen = Screen::of(&client, &attempt);
    let up = screen.start(upload(&file, "/srv/new", false));
    wait_until_moving(&screen, up);
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    assert_eq!(server.disk.lock().unwrap().inside("/srv").len(), 1, "only www");
}

#[test]
fn a_server_that_does_not_say_what_is_a_folder_can_still_be_used() {
    let (server, client, attempt) = files_only(Options::default());
    server.disk.lock().unwrap().tells_kinds = false;
    let mut screen = Screen::of(&client, &attempt);
    let mut kinds = |writes_lines| {
        server.disk.lock().unwrap().writes_lines = writes_lines;
        screen.list(HOME).entries().iter().map(|entry| entry.kind).collect::<Vec<_>>()
    };
    assert_eq!(kinds(false), [Kind::Other; 4]);
    assert_eq!(kinds(true), [Kind::Folder, Kind::File, Kind::File, Kind::Link]);
    let Answer::Listed(listing) = screen.do_it(Work::Open(path("/srv/www"))) else { panic!() };
    assert_eq!(names(&listing), ["index.html"]);
    let Answer::Read(preview) = screen.do_it(Work::Open(path("/home/dev/notes.txt"))) else {
        panic!()
    };
    assert_eq!(preview.contents.0, b"first line\nsecond line\n");
    let folder = tempfile::tempdir().unwrap();
    let to = folder.path().join("notes");
    assert_eq!(screen.download("/home/dev/notes.txt", &to), Answer::Done);
    assert_eq!(screen.upload(&to, "/srv/www/index.html", true), Answer::Done);
    {
        let disk = server.disk.lock().unwrap();
        assert_eq!(disk.file("/srv/www/index.html"), disk.file("/home/dev/notes.txt"));
    }
    let remove = Work::Remove { path: path("/home/dev/notes.txt"), kind: Kind::Other };
    assert_eq!(screen.do_it(remove), Answer::Done);
}

#[test]
fn a_server_without_files_still_has_a_shell() {
    let (server, client, attempt) = with_shell(Options::default());
    server.disk.lock().unwrap().offers_files = false;
    let mut screen = Screen::of(&client, &attempt);
    let reason = "The server does not give access to files (SFTP).";
    // More often than there can be channels.
    for _ in 0..12 {
        assert_eq!(screen.refusal(Work::List(None)), reason);
    }
    client.type_text(&attempt, "still here");
    attempt.wait_for("still here");
    // It may have been fixed in the meantime.
    server.disk.lock().unwrap().offers_files = true;
    assert!(matches!(screen.do_it(Work::List(None)), Answer::Listed(_)));

    let (_server, client, attempt) = with_shell(Options { channels: 1, ..Options::default() });
    let reason = "The server does not allow another channel for files.";
    assert_eq!(Screen::of(&client, &attempt).refusal(Work::List(None)), reason);
    client.type_text(&attempt, "still here");
    attempt.wait_for("still here");

    // Without a shell there is nothing left to show.
    let (server, mut client, _) = ready(Options::default());
    server.disk.lock().unwrap().offers_files = false;
    let fields = SessionFields { protocol: Protocol::Sftp, ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    let reason = "The server does not give access to files (SFTP).";
    assert_eq!(client.failed(&mut attempt), reason);
    client.expect_no_tasks();
}

#[test]
fn a_channel_that_breaks_is_replaced_by_the_next_order() {
    for open in [files_only, with_shell] {
        let (server, client, attempt) = open(Options::default());
        let mut screen = Screen::of(&client, &attempt);
        screen.list("/srv");
        server.disk.lock().unwrap().hangs_up = true;
        let reason = screen.refusal(Work::List(Some(path("/srv"))));
        assert_eq!(reason, "Could not open “/srv”. The connection for files broke.");
        assert_eq!(names(&screen.list("/srv")), ["www"]);
        assert_eq!(server.disk.lock().unwrap().channels, 2);
    }
}
