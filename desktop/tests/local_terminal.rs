//! Terminals on this computer, with a real shell. None of them reads the settings that the
//! person at this computer has for their own shell.

mod client;
mod device;
mod harness;
mod server;

use std::time::Duration;

use client::{Attempt, Client, until};
use runedesk::librarian::SecretChange;
use runedesk::model::{Protocol, SessionDraft};
use runedesk::runtime::{Input, Progress};
use runedesk::terminal::GridSize;

#[cfg(windows)]
mod commands {
    pub const SHELL: &str = "cmd /d";
    pub const READ: &str = "cmd /d /c type marker.txt";
    /// Goes before a command that is to run without anybody typing it.
    pub const RUN: &str = "cmd /d /c ";
    /// Prints 40002, which is not in the command itself.
    pub const SUM: &str = "set /a 40000+2\r";
    pub const SIZE: &str = "mode con\r";
    pub const KIND: &str = "echo it is %TERM%\r";
    pub const LINES: &str = "for /l %i in (1,1,20000) do @echo line %i";
    pub const FLOOD: &str = "for /l %i in (1,0,2) do @echo flood\r";
}

#[cfg(not(windows))]
mod commands {
    pub const SHELL: &str = "/bin/sh";
    pub const READ: &str = "cat marker.txt";
    pub const RUN: &str = "";
    pub const SUM: &str = "echo $((40000+2))\r";
    pub const SIZE: &str = "stty size\r";
    pub const KIND: &str = "echo it is $TERM\r";
    pub const LINES: &str = "i=0; while [ $i -lt 20000 ]; do i=$((i+1)); echo line $i; done";
    pub const FLOOD: &str = "while true; do echo flood; done\r";
}

fn start(client: &mut Client, program: &str) -> Attempt {
    start_in(client, program, None)
}

fn start_in(client: &mut Client, program: &str, folder: Option<&std::path::Path>) -> Attempt {
    let mut fields = SessionDraft::new().fields;
    fields.name = "here".to_owned();
    fields.protocol = Protocol::Local;
    fields.program = Some(program.to_owned());
    fields.working_directory = folder.map(|path| path.to_str().unwrap().to_owned());
    let session = client.save(fields, SecretChange::Keep);
    client.connect(&session)
}

fn shell(client: &mut Client) -> Attempt {
    let mut attempt = start(client, commands::SHELL);
    client.opened(&mut attempt);
    attempt
}

#[test]
fn a_program_starts_in_the_chosen_folder() {
    let mut client = Client::new();
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("work here");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("marker.txt"), "right place\n").unwrap();
    let mut attempt = start_in(&mut client, commands::READ, Some(&folder));
    client.opened(&mut attempt);
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
    assert!(attempt.text().contains("right place"), "{}", attempt.text());
}

#[test]
fn a_missing_folder_is_named_and_the_shell_does_not_start_elsewhere() {
    let mut client = Client::new();
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("not here");
    let mut attempt = start_in(&mut client, commands::SHELL, Some(&folder));
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with("Could not start "), "{reason}");
    assert!(reason.contains(folder.to_str().unwrap()), "{reason}");
    assert!(reason.contains("does not exist"), "{reason}");
}

#[test]
fn a_shell_does_what_is_typed_until_it_exits() {
    let mut client = Client::new();
    let mut attempt = shell(&mut client);
    client.type_text(&attempt, commands::SUM);
    attempt.wait_for("40002");
    client.type_text(&attempt, commands::KIND);
    attempt.wait_for("it is xterm-256color");
    client.type_text(&attempt, "exit\r");
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
}

#[test]
fn a_program_that_ends_at_once_leaves_what_it_said() {
    let mut client = Client::new();
    let mut attempt = start(&mut client, &format!("{}echo last words", commands::RUN));
    client.opened(&mut attempt);
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
    assert!(attempt.text().contains("last words"), "{}", attempt.text());
}

#[test]
fn output_that_is_still_waiting_when_a_program_ends_is_not_lost() {
    let mut client = Client::new();
    let mut attempt = start(&mut client, &format!("{}{}", commands::RUN, commands::LINES));
    client.opened(&mut attempt);
    // Nothing can be shown meanwhile, as if the window were busy.
    let busy = attempt.terminal.clone();
    let busy = busy.lock();
    std::thread::sleep(Duration::from_secs(1));
    drop(busy);
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
    assert!(attempt.text().contains("line 20000"), "{}", attempt.text());
}

/// Elsewhere a shell starts and says so itself.
#[cfg(windows)]
#[test]
fn a_program_that_is_not_there_is_named() {
    let mut client = Client::new();
    let mut attempt = start(&mut client, "no-such-program");
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with("Could not start no-such-program: "), "{reason}");
}

#[test]
fn programs_know_the_size_of_the_terminal() {
    let mut client = Client::new();
    let attempt = shell(&mut client);
    attempt.terminal.lock().resize(GridSize { columns: 93, lines: 31 }, (8, 16));
    client.send(&attempt, Input::Resized);
    client.type_text(&attempt, commands::SIZE);
    attempt.wait_for("93");
}

#[test]
fn a_lot_of_output_arrives_to_its_end() {
    let mut client = Client::new();
    let attempt = shell(&mut client);
    client.type_text(&attempt, &format!("{}\r", commands::LINES));
    attempt.wait_for("line 20000");
    client.type_text(&attempt, commands::SUM);
    attempt.wait_for("40002");
}

/// Far more than fits on the way to the shell. It ignores lines that start with a colon.
#[test]
fn a_long_paste_arrives_to_its_end() {
    let mut client = Client::new();
    let attempt = shell(&mut client);
    let lines = format!(": {}\r", "x".repeat(1000)).repeat(1500);
    client.type_text(&attempt, &(lines + commands::SUM));
    attempt.wait_for("40002");
}

/// Whether the shell runs shows in a folder that it is in: Windows does not delete it,
/// Linux names it for the process, and a Mac has a program that looks for that.
#[test]
fn a_closed_tab_ends_its_shell_even_in_a_flood() {
    let mut client = Client::new();
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().canonicalize().unwrap();
    let enter = place.to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
    let enter = if cfg!(windows) { format!("cd /d {enter}\r") } else { format!("cd {enter}\r") };
    let attempt = shell(&mut client);
    client.type_text(&attempt, &enter);
    client.type_text(&attempt, commands::FLOOD);
    attempt.wait_for("flood\nflood");
    assert!(is_used(&place));
    client.connections.close(attempt.connection);
    until("the shell is gone", || (!is_used(&place)).then_some(()));
    std::thread::sleep(Duration::from_millis(50));
    let reports = client.reports_of(attempt.connection);
    assert_eq!(reports, [Progress::Opened], "nobody is there to hear about it");
}

#[cfg(windows)]
fn is_used(folder: &std::path::Path) -> bool {
    folder.exists() && std::fs::remove_dir(folder).is_err()
}

#[cfg(target_os = "linux")]
fn is_used(folder: &std::path::Path) -> bool {
    let processes = std::fs::read_dir("/proc").unwrap().flatten();
    let mut places = processes.filter_map(|it| std::fs::read_link(it.path().join("cwd")).ok());
    places.any(|place| place == folder)
}

#[cfg(target_os = "macos")]
fn is_used(folder: &std::path::Path) -> bool {
    let search = std::process::Command::new("lsof").arg("-t").arg(folder).output().unwrap();
    !search.stdout.is_empty()
}
