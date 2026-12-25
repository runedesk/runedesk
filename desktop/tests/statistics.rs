//! How busy a server is, asked beside its shell.

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::time::{Duration, Instant};

use client::{Attempt, Client, ready, until};
use runedesk::metrics::{Report, Sample, Usage};
use runedesk::runtime::{Input, Progress};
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
