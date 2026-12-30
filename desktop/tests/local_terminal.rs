//! Terminals on this computer, with a real shell. None of them reads the settings that the
//! person at this computer has for their own shell.

mod client;
mod device;
mod harness;
mod server;

use std::time::{Duration, Instant};

use client::{Attempt, Client, until};
use runedesk::files::{Answer, Contents, Order as FileOrder, Ticket, Work};
use runedesk::librarian::SecretChange;
use runedesk::metrics::Report;
use runedesk::metrics::limits::{Claude, Order};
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
    pub const KIND: &str = "echo it is %TERM% in %TERM_PROGRAM%\r";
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
    pub const KIND: &str = "echo it is $TERM in $TERM_PROGRAM\r";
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
fn samples_come_each_second_only_while_someone_looks_and_end_with_the_shell() {
    let mut client = Client::new();
    let mut attempt = shell(&mut client);
    let sample = |attempt: &mut Attempt| {
        let Progress::Metrics(Report::Sample(sample)) = client.next(attempt) else { panic!() };
        sample
    };
    // More samples can already be on their way when we ask to stop or exit.
    let next_change = |attempt: &mut Attempt| loop {
        match client.next(attempt) {
            Progress::Metrics(Report::Sample(_)) => continue,
            other => break other,
        }
    };
    let started = Instant::now();
    client.send(&attempt, Input::Metrics(true));
    assert!(matches!(client.next(&mut attempt), Progress::Metrics(Report::System(_))));
    let first = sample(&mut attempt);
    assert!(first.cpu.is_none() && first.network.is_none());
    client.type_text(&attempt, commands::SUM);
    let next = sample(&mut attempt);
    // Uptime can be rounded to whole seconds. The second sample takes a full interval.
    assert!(started.elapsed() >= Duration::from_millis(900), "{:?}", started.elapsed());
    assert!(next.cpu.is_some() && next.network.is_some());
    attempt.wait_for("40002");

    client.send(&attempt, Input::Metrics(false));
    // The answer means the worker has taken the stop order ahead of these keys.
    client.type_text(&attempt, commands::KIND);
    attempt.wait_for("it is xterm-256color in RuneDesk");
    let stopped = client.reports_of(attempt.connection);
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(client.reports_of(attempt.connection), stopped);

    client.send(&attempt, Input::Metrics(true));
    assert!(matches!(next_change(&mut attempt), Progress::Metrics(Report::System(_))));
    assert!(sample(&mut attempt).network.is_none());
    client.type_text(&attempt, "exit\r");
    assert_eq!(next_change(&mut attempt), Progress::Ended(None));
    client.expect_no_tasks();
    assert_eq!(client.reports_of(attempt.connection).last(), Some(&Progress::Ended(None)));
}

#[test]
fn counting_does_not_wait_for_a_break_in_the_output() {
    let mut client = Client::new();
    let mut attempt = shell(&mut client);
    client.type_text(&attempt, commands::FLOOD);
    attempt.wait_for("flood\nflood");
    client.send(&attempt, Input::Metrics(true));
    assert!(matches!(client.next(&mut attempt), Progress::Metrics(Report::System(_))));
    for _ in 0..2 {
        assert!(matches!(client.next(&mut attempt), Progress::Metrics(Report::Sample(_))));
    }
    client.connections.close(attempt.connection);
}

#[test]
fn local_terminals_share_one_look_even_after_they_all_went_out_of_sight() {
    use std::fs;

    let mut client = Client::new();
    let home = client.directory.path().to_owned();
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir(home.join(".codex")).unwrap();
    let reset = jiff::Timestamp::now().as_second() + 500;
    let limits = serde_json::json!({"id":1, "result":{"rateLimits":{"primary":{
        "windowDurationMins":300,"usedPercent":18,"resetsAt":reset
    }}}});
    #[cfg(windows)]
    {
        fs::write(bin.join("codex.cmd"), format!("@echo off\r\necho yes>>runs\r\nset /p init=\r\necho {{\"id\":0,\"result\":{{}}}}\r\nset /p ready=\r\necho {limits}\r\n")).unwrap();
        fs::write(bin.join("claude.cmd"), "echo yes>started").unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(bin.join("codex"), format!("#!/bin/sh\necho yes >>runs\nread -r init\necho '{{\"id\":0,\"result\":{{}}}}'\nread -r ready\necho '{limits}'\n")).unwrap();
        fs::write(bin.join("claude"), "#!/bin/sh\necho yes >started\n").unwrap();
        for name in ["codex", "claude"] {
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let mut shells: Vec<_> = (0..4).map(|_| shell(&mut client)).collect();
    assert!(!home.join("runs").exists());
    for shell in &shells {
        client.send(shell, Input::Usage(Order::Start));
    }
    let read = |shell: &mut Attempt| {
        let Progress::Metrics(Report::Limits(reading)) = client.next(shell) else { panic!() };
        assert_eq!(reading.claude, Claude::Available);
        assert_eq!(reading.codex.five_hours.unwrap().percent, 18.0);
        reading
    };
    let first = read(&mut shells[0]);
    for shell in &mut shells[1..] {
        assert_eq!(read(shell), first);
    }
    for shell in &shells {
        client.send(shell, Input::Usage(Order::Stop));
    }
    std::thread::sleep(Duration::from_millis(1100));
    client.send(&shells[0], Input::Usage(Order::Start));
    assert_eq!(read(&mut shells[0]), first);
    assert_eq!(fs::read_to_string(home.join("runs")).unwrap().lines().count(), 1);
    assert!(!home.join("started").exists());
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
    attempt.wait_for("it is xterm-256color in RuneDesk");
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

#[test]
fn a_picture_is_read_from_where_the_shell_went() {
    let mut client = Client::new();
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("out")).unwrap();
    std::fs::write(directory.path().join("out/plot.png"), "a plot").unwrap();
    let mut attempt = start_in(&mut client, commands::SHELL, Some(directory.path()));
    client.opened(&mut attempt);
    client.type_text(&attempt, "cd out\r");
    client.type_text(&attempt, commands::SUM);
    attempt.wait_for("40002");
    let mut look = |path: &str| {
        let work = Work::Look { path: path.to_owned(), or: vec![], folder: None };
        client.send(&attempt, Input::Files(FileOrder::Start(Ticket(1), work)));
        match client.next(&mut attempt) {
            Progress::Files(Ticket(1), answer) => answer,
            other => panic!("{other:?}"),
        }
    };
    let found = Answer::Picture(Contents(b"a plot".to_vec()));
    let whole = directory.path().join("out").join("plot.png");
    for path in ["plot.png", "out/plot.png", whole.to_str().unwrap()] {
        assert_eq!(look(path), found, "{path}");
    }
    assert!(matches!(look("other.png"), Answer::Failed(reason) if reason.contains("other.png")));
}

/// PowerShell does not tell the system where it goes, and its programs may have ended.
#[cfg(windows)]
#[test]
fn a_picture_is_read_from_where_powershell_went() {
    let mut client = Client::new();
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("out")).unwrap();
    std::fs::write(directory.path().join("out/plot.png"), "new").unwrap();
    std::fs::write(directory.path().join("plot.png"), "old").unwrap();
    let program = "powershell -NoLogo -NoProfile";
    let mut attempt = start_in(&mut client, program, Some(directory.path()));
    client.opened(&mut attempt);
    attempt.terminal.lock().resize(GridSize { columns: 200, lines: 30 }, (8, 16));
    client.send(&attempt, Input::Resized);
    attempt.wait_for("PS ");
    client.type_text(&attempt, "cd out\r");
    attempt.wait_for(r"\out>");
    let folder = attempt.terminal.lock().folder();
    let work = Work::Look { path: "plot.png".to_owned(), or: vec![], folder };
    client.send(&attempt, Input::Files(FileOrder::Start(Ticket(1), work)));
    let found = Answer::Picture(Contents(b"new".to_vec()));
    assert_eq!(client.next(&mut attempt), Progress::Files(Ticket(1), found));
}

/// The console that comes with Windows takes the picture out. Our packages have a newer one.
#[cfg_attr(windows, ignore = "needs conpty.dll and OpenConsole.exe beside this program")]
#[test]
fn a_picture_gets_here_from_a_program() {
    let mut client = Client::new();
    let directory = tempfile::tempdir().unwrap();
    // One red pixel, in two cells. It wants no answer, because nobody would read it.
    let picture = "before\r\n\x1b_Ga=T,f=24,s=1,v=1,c=2,r=1,i=1,q=2;/wAA\x1b\\ after\r\n";
    std::fs::write(directory.path().join("marker.txt"), picture).unwrap();
    let mut attempt = start_in(&mut client, commands::READ, Some(directory.path()));
    client.opened(&mut attempt);
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
    let screen = attempt.terminal.lock().screen();
    let places: Vec<_> =
        screen.pictures.iter().map(|it| (it.line, it.column, it.columns)).collect();
    assert_eq!((places, screen.text().as_str()), (vec![(1, 0, 2)], "before\n   after"));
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
