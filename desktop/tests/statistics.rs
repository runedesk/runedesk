//! How busy a server is, asked beside its shell.

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::time::{Duration, Instant};

use client::{Attempt, Client, ready, until};
use runedesk::metrics::limits::{Claude, Order};
use runedesk::metrics::{Report, Sample, Usage};
use runedesk::runtime::{Input, Progress};
use server::files::Node;
use server::{Commands, Options, Server};

fn open(options: Options) -> (Server, Client, Attempt) {
    let (server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    (server, client, attempt)
}

fn want(client: &Client, attempt: &Attempt, is_wanted: bool) {
    client.send(attempt, Input::Metrics(is_wanted));
}

fn reports(client: &Client, attempt: &Attempt) -> Vec<Report> {
    let reports = client.reports_of(attempt.connection).into_iter();
    let own = reports.filter_map(|report| match report {
        Progress::Metrics(report) => Some(report),
        _ => None,
    });
    own.collect()
}

fn samples(client: &Client, attempt: &Attempt) -> Vec<Sample> {
    let reports = reports(client, attempt).into_iter();
    let samples = reports.filter_map(|report| match report {
        Report::Sample(sample) => Some(sample),
        _ => None,
    });
    samples.collect()
}

/// Waits for that many explanations why there is nothing, and returns the last.
fn reason(client: &Client, attempt: &Attempt, count: usize) -> String {
    until("it says why there is nothing", || {
        let reports = reports(client, attempt).into_iter();
        let mut reasons = reports.filter_map(|report| match report {
            Report::Unavailable(reason) => Some(reason),
            _ => None,
        });
        reasons.nth(count - 1)
    })
}

fn expect_shell(client: &Client, attempt: &Attempt, word: &str) {
    client.type_text(attempt, word);
    attempt.wait_for(word);
}

#[test]
fn numbers_come_once_a_second_while_someone_looks() {
    let (server, client, attempt) =
        open(Options { commands: Commands::Answer, ..Options::default() });
    expect_shell(&client, &attempt, "nobody looks");
    assert!(server.seen.lock().unwrap().commands.is_empty());
    let started = Instant::now();
    want(&client, &attempt, true);
    // Someone may say so twice.
    want(&client, &attempt, true);
    until("there are three", || (samples(&client, &attempt).len() == 3).then_some(()));
    assert!(started.elapsed() >= Duration::from_secs(2), "{:?}", started.elapsed());
    want(&client, &attempt, false);
    let seen = || {
        let seen = server.seen.lock().unwrap();
        (seen.commands.len(), seen.asked.clone())
    };
    let (commands, asked) = seen();
    assert_eq!(commands, 1);
    assert!((3..=4).contains(&asked[0]), "{asked:?}");

    let samples = samples(&client, &attempt);
    let first = Sample {
        cpu: None,
        memory: Some(Usage { used: 2000 * 1024, total: 8000 * 1024 }),
        disk: Some(Usage { used: 250 * 1024, total: 1000 * 1024 }),
        network: None,
        uptime: Some(1.0),
    };
    assert_eq!(samples[0], first, "nothing is known about the time before");
    let later = |uptime| Sample { cpu: Some(0.5), network: Some(1000.0), uptime, ..first };
    assert_eq!(samples[1..], [later(Some(2.0)), later(Some(3.0))]);
    let reports = reports(&client, &attempt);
    assert_eq!(reports[0], Report::System("Linux 6.1.0-test".into()));

    // It has stopped, and starts from the beginning when someone looks again.
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(seen().1.len(), 1);
    assert!(seen().1[0] <= 4, "{:?}", seen());
    want(&client, &attempt, true);
    until("it goes on", || (seen().0 == 2 && seen().1[1] > 0).then_some(()));
    expect_shell(&client, &attempt, "still here");
}

#[test]
fn a_server_without_statistics_says_why_and_keeps_its_shell() {
    let nothing = "The server sent nothing. They need Linux and a shell that runs commands.";
    for (commands, expected) in [
        (Commands::Refuse, "The server does not run commands for this account."),
        (Commands::OtherSystem, "They need a Linux server. This one is FreeBSD."),
        (Commands::EndAtOnce, nothing),
        (Commands::AnswerTimes(1), "The server stopped sending statistics."),
    ] {
        let (server, client, attempt) = open(Options { commands, ..Options::default() });
        // Often enough to notice channels that stay open.
        for count in 1..=if commands == Commands::AnswerTimes(1) { 1 } else { 12 } {
            want(&client, &attempt, true);
            assert_eq!(reason(&client, &attempt, count), expected);
        }
        expect_shell(&client, &attempt, "still here");
        assert_eq!(server.shells().len(), 1);
    }
}

#[test]
fn a_server_that_opens_no_other_channel_keeps_its_shell() {
    let (_server, client, attempt) =
        open(Options { channels: 1, commands: Commands::Answer, ..Options::default() });
    want(&client, &attempt, true);
    let expected = "The server does not open another channel for this session.";
    assert_eq!(reason(&client, &attempt, 1), expected);
    expect_shell(&client, &attempt, "still here");
}

#[test]
fn a_server_that_never_answers_is_not_waited_for() {
    let silent = open(Options { commands: Commands::KeepSilent, ..Options::default() });
    // It takes longer than anyone waits, and then does what it was asked for.
    let slow = open(Options {
        commands: Commands::Answer,
        channel_delay: Duration::from_secs(13),
        ..Options::default()
    });
    for (_, client, attempt) in [&silent, &slow] {
        want(client, attempt, true);
        expect_shell(client, attempt, "meanwhile");
        // It also stops while it waits.
        want(client, attempt, false);
        want(client, attempt, true);
    }
    std::thread::sleep(Duration::from_secs(5));
    let (_, client, attempt) = &silent;
    let expected = "The server sent no statistics for 10 seconds.";
    assert_eq!(reason(client, attempt, 1), expected);
    let (server, client, attempt) = &slow;
    let expected = "The server did not open another channel within 12 seconds.";
    assert_eq!(reason(client, attempt, 1), expected);
    want(client, attempt, true);
    until("the channel is there", || (!samples(client, attempt).is_empty()).then_some(()));
    assert_eq!(server.seen.lock().unwrap().commands.len(), 1);
}

#[test]
fn a_server_that_takes_no_question_can_still_say_no() {
    let (_server, client, attempt) =
        open(Options { window: 0, commands: Commands::Refuse, ..Options::default() });
    want(&client, &attempt, true);
    let expected = "The server does not run commands for this account.";
    assert_eq!(reason(&client, &attempt, 1), expected);
}

#[test]
fn a_server_that_sends_more_than_it_was_asked_for_has_to_wait() {
    for (line, expected) in [("M|1 0 0 1|2 1|1 2|1|1\n", 1..=3), ("What?\n", 0..=0)] {
        let commands = Commands::Babble(line);
        let (_server, mut client, attempt) = open(Options { commands, ..Options::default() });
        want(&client, &attempt, true);
        std::thread::sleep(Duration::from_millis(1500));
        let started = Instant::now();
        expect_shell(&client, &attempt, "still here");
        let count = samples(&client, &attempt).len();
        client.connections.close(attempt.connection);
        client.expect_no_tasks();
        assert!(expected.contains(&count), "{count} for {line}");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    }
}

#[test]
fn statistics_end_with_the_connection() {
    let (_server, mut client, attempt) =
        open(Options { commands: Commands::Answer, ..Options::default() });
    want(&client, &attempt, true);
    until("there is something", || (!samples(&client, &attempt).is_empty()).then_some(()));
    client.connections.close(attempt.connection);
    client.expect_no_tasks();

    // Also while the server still owes a channel for them.
    let (_server, mut client, attempt) =
        open(Options { channel_delay: Duration::from_secs(60), ..Options::default() });
    want(&client, &attempt, true);
    expect_shell(&client, &attempt, "meanwhile");
    let started = Instant::now();
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn usage_has_its_own_short_channel_and_only_while_wanted() {
    let replies = &[
        "C\nClaude [\"jane\\u0040acme.example\",\"Acme\"]\nR\n",
        "I\n",
        "D - - - - - -\nCodex [\"dev@example.com\",null]\n",
    ];
    let (server, client, attempt) =
        open(Options { commands: Commands::Say(replies), ..Options::default() });
    let usage = |order| client.send(&attempt, Input::Usage(order));
    expect_shell(&client, &attempt, "off by default");
    assert!(server.seen.lock().unwrap().commands.is_empty());
    for count in 1..=2 {
        usage(Order::Start);
        usage(Order::Start);
        let reading = until("the account limits", || {
            reports(&client, &attempt)
                .into_iter()
                .filter_map(|r| match r {
                    Report::Limits(reading) => Some(reading),
                    _ => None,
                })
                .nth(count - 1)
        });
        assert_eq!(reading.claude, Claude::Available);
        let claude = reading.claude_account.unwrap();
        assert_eq!(claude.email, "jane@acme.example");
        assert_eq!(claude.workspace.as_deref(), Some("Acme"));
        assert_eq!(reading.codex.fullest(), None);
        let codex = reading.codex_account.unwrap();
        assert_eq!(codex.email, "dev@example.com");
        assert_eq!(codex.workspace, None);
        usage(Order::Stop);
        assert_eq!(server.seen.lock().unwrap().asked, vec![3; count]);
    }
    assert_eq!(server.disk.lock().unwrap().channels, 0);
}

#[test]
fn an_early_bad_or_missing_account_cannot_hold_up_the_limits() {
    const START: &str = "A\nClaude [\"me@example.com\",\"\\u202e\"]\nR\n";
    for (replies, expected) in [
        (
            &[START, "I\n", "Codex [\"dev@example.com\",\"Lab\"]\nD - - - - - -\n"],
            Some("dev@example.com"),
        ),
        (&[START, "I\n", "Codex [\"bad\\n@example.com\",null]\nD - - - - - -\n"], None),
        (&[START, "I\n", "D - - - - - -\nCodex null\n"], None),
        (&[START, "I\n", "D - - - - - -\n"], None),
    ] {
        let (_server, client, attempt) =
            open(Options { commands: Commands::Say(replies), ..Options::default() });
        let start = Instant::now();
        client.send(&attempt, Input::Usage(Order::Start));
        let reading = until("both readings", || {
            reports(&client, &attempt).into_iter().find_map(|report| match report {
                Report::Limits(reading) => Some(reading),
                _ => None,
            })
        });
        assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
        assert_eq!(reading.claude, Claude::Installed(Default::default()));
        let claude = reading.claude_account.unwrap();
        assert_eq!(claude.email, "me@example.com");
        assert_eq!(claude.workspace, None);
        assert!(reading.codex.measured > 0);
        assert_eq!(reading.codex_account.as_ref().map(|a| a.email.as_str()), expected);
    }
}

#[test]
fn waiting_for_usage_does_not_hold_up_the_shell_or_the_statistics() {
    let (server, client, attempt) =
        open(Options { commands: Commands::Answer, ..Options::default() });
    client.send(&attempt, Input::Usage(Order::Start));
    until("a check has started", || {
        (!server.seen.lock().unwrap().commands.is_empty()).then_some(())
    });
    want(&client, &attempt, true);
    until("a sample", || samples(&client, &attempt).pop());
    expect_shell(&client, &attempt, "still typing");
    client.send(&attempt, Input::Usage(Order::Stop));
    assert_eq!(server.seen.lock().unwrap().commands.len(), 2);
}

fn change(client: &Client, attempt: &Attempt, order: Order) -> Result<bool, String> {
    let changes = || {
        reports(client, attempt).into_iter().filter_map(|r| match r {
            Report::Claude(result) => Some(result),
            _ => None,
        })
    };
    let before = changes().count();
    client.send(attempt, Input::Usage(order));
    until("the answer about the status line", || changes().nth(before))
}

const SETTINGS: &str = "/home/dev/.claude/settings.json";
const SCRIPT: &str = "/home/dev/.claude/runedesk-usage.sh";
const CACHE: &str = "/home/dev/.claude/runedesk-usage";

#[test]
fn the_claude_status_line_can_be_put_back_through_a_link() {
    let (server, client, attempt) = open(Options::default());
    let path = b"/home/dev/kept.json".as_slice();
    let before =
        br#"{ "statusLine": {"type":"command","command":"echo hello","padding":3}, "other":42 }"#;
    let link = Node::Link(path.to_vec());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/home/dev/.claude", Node::Folder);
        disk.put(SETTINGS, link.clone());
        disk.nodes.insert(path.to_vec(), (Node::File(before.to_vec()), 0o100_640));
    }
    client.send(&attempt, Input::Usage(Order::Start));
    assert_eq!(change(&client, &attempt, Order::Install), Ok(true));
    {
        let mut disk = server.disk.lock().unwrap();
        assert!(disk.file(SCRIPT).is_some());
        let json: serde_json::Value = serde_json::from_slice(disk.file(path).unwrap()).unwrap();
        assert_eq!(json["statusLine"]["padding"], 3);
        assert!(json["statusLine"]["command"].as_str().unwrap().contains("echo hello"));
        disk.put(CACHE, Node::File(Vec::new()));
    }
    assert_eq!(change(&client, &attempt, Order::Remove), Ok(false));
    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.file(path).unwrap(), before);
    assert_eq!(disk.nodes[path].1, 0o100_640);
    assert_eq!(disk.nodes[SETTINGS.as_bytes()].0, link);
    assert_eq!(disk.file(SCRIPT), None);
    assert_eq!(disk.file(CACHE), None);
}

#[test]
fn removing_claude_setup_leaves_a_new_status_line_alone() {
    let (server, client, attempt) = open(Options::default());
    client.send(&attempt, Input::Usage(Order::Start));
    server.disk.lock().unwrap().offers_files = false;
    let install = || change(&client, &attempt, Order::Install);
    assert!(install().unwrap_err().contains("SFTP"));
    server.disk.lock().unwrap().offers_files = true;
    assert_eq!(install(), Ok(true));
    let other = br#"{"statusLine":{"type":"command","command":"new"}}"#;
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put(SETTINGS, Node::File(other.to_vec()));
        disk.put(CACHE, Node::File(Vec::new()));
        disk.requests.clear();
    }
    assert_eq!(change(&client, &attempt, Order::Remove), Ok(false));
    let disk = server.disk.lock().unwrap();
    assert!(!disk.requests.iter().any(|request| request.starts_with("write")));
    assert_eq!(disk.file(SETTINGS).unwrap(), other);
    assert!(disk.file(SCRIPT).is_none() && disk.file(CACHE).is_none());
}

#[test]
fn claude_setup_can_start_over_after_a_last_answer_or_a_lost_connection() {
    let (server, client, attempt) = open(Options::default());
    client.send(&attempt, Input::Usage(Order::Start));
    let install = || change(&client, &attempt, Order::Install);
    let remove = || change(&client, &attempt, Order::Remove);
    assert_eq!(install(), Ok(true));
    assert!(install().is_err(), "the script is still in use");
    assert_eq!(remove(), Ok(false));
    server.disk.lock().unwrap().put(CACHE, Node::File(b"100 15 200 - -".to_vec()));
    assert_eq!(install(), Ok(true));
    let other = br#"{"statusLine":{"type":"command","command":"echo mine"}}"#;
    server.disk.lock().unwrap().put(SETTINGS, Node::File(other.to_vec()));
    assert_eq!(install(), Ok(true));
    assert_eq!(remove(), Ok(false));
    assert_eq!(server.disk.lock().unwrap().file(SETTINGS).unwrap(), other);
    assert_eq!(install(), Ok(true));
    server.disk.lock().unwrap().nodes.remove(SETTINGS.as_bytes());
    assert_eq!(remove(), Ok(false));
    let disk = server.disk.lock().unwrap();
    assert!(disk.file(SETTINGS).is_none() && disk.file(SCRIPT).is_none());
}

#[test]
fn nothing_replaces_or_deletes_a_foreign_script_or_a_link() {
    let (server, client, attempt) = open(Options::default());
    client.send(&attempt, Input::Usage(Order::Start));
    assert_eq!(change(&client, &attempt, Order::Install), Ok(true));
    let mut changed = server.disk.lock().unwrap().file(SCRIPT).unwrap().to_vec();
    changed.extend_from_slice(b"echo changed\n");
    for (path, node) in [
        (SCRIPT, Node::File(changed)),
        (SCRIPT, Node::Link(SETTINGS.as_bytes().to_owned())),
        (CACHE, Node::Link(SETTINGS.as_bytes().to_owned())),
        (CACHE, Node::Folder),
    ] {
        {
            let mut disk = server.disk.lock().unwrap();
            disk.nodes.remove(SCRIPT.as_bytes());
            disk.put(SETTINGS, Node::File(b"{}".to_vec()));
            disk.put(path, node.clone());
        }
        for order in [Order::Install, Order::Remove] {
            assert!(change(&client, &attempt, order).is_err());
            let disk = server.disk.lock().unwrap();
            assert_eq!(disk.nodes[path.as_bytes()].0, node);
            assert_eq!(disk.file(SETTINGS).unwrap(), b"{}");
        }
    }
}

#[test]
fn the_time_limit_cannot_leave_the_claude_settings_empty() {
    let (server, client, attempt) = open(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/home/dev/.claude", Node::Folder);
        disk.put(SETTINGS, Node::File(br#"{"theme":"light"}"#.to_vec()));
        // The check times out after 15 seconds. Writing must be allowed to finish.
        disk.after_truncate = Duration::from_secs(16);
    }
    client.send(&attempt, Input::Usage(Order::Start));
    assert_eq!(change(&client, &attempt, Order::Install), Ok(true));
    let disk = server.disk.lock().unwrap();
    let json: serde_json::Value = serde_json::from_slice(disk.file(SETTINGS).unwrap()).unwrap();
    assert_eq!(json["theme"], "light");
    assert!(json["statusLine"]["command"].as_str().unwrap().contains("runedesk-usage.sh"));
}

#[test]
fn claude_setup_never_replaces_unreadable_settings() {
    let (server, client, attempt) = open(Options::default());
    client.send(&attempt, Input::Usage(Order::Start));
    server.disk.lock().unwrap().put("/home/dev/.claude", Node::Folder);
    for bad in [b"{/*comment*/}".to_vec(), vec![b' '; 256 * 1024 + 1]] {
        server.disk.lock().unwrap().put(SETTINGS, Node::File(bad.clone()));
        assert!(change(&client, &attempt, Order::Install).is_err());
        let disk = server.disk.lock().unwrap();
        assert_eq!(disk.file(SETTINGS), Some(bad.as_slice()));
        assert_eq!(disk.file(SCRIPT), None);
    }
}

#[test]
fn claude_setup_notices_an_edit_between_reading_and_saving() {
    let (server, client, attempt) = open(Options::default());
    {
        let mut disk = server.disk.lock().unwrap();
        disk.put("/home/dev/.claude", Node::Folder);
        disk.put(SETTINGS, Node::File(b"{}".to_vec()));
        disk.pace = Duration::from_millis(40);
    }
    client.send(&attempt, Input::Usage(Order::Start));
    client.send(&attempt, Input::Usage(Order::Install));
    let later = br#"{"theme":"light"}"#;
    until("the first read is over", || {
        let mut disk = server.disk.lock().unwrap();
        if !disk.requests.contains(&format!("lstat {SCRIPT}")) {
            return None;
        }
        disk.put(SETTINGS, Node::File(later.to_vec()));
        Some(())
    });
    until("the change is noticed", || {
        reports(&client, &attempt).iter().any(|report| {
            matches!(report, Report::Claude(Err(reason)) if reason.contains("changed"))
        }).then_some(())
    });
    let disk = server.disk.lock().unwrap();
    assert_eq!(disk.file(SETTINGS).unwrap(), later);
    assert!(!disk.requests.iter().any(|request| request.starts_with("write")));
}
