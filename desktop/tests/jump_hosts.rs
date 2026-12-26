//! Sessions behind jump hosts, against real servers on loopback: each server on the way
//! is signed in to like any other, and nothing ever goes around them. The names of the
//! servers behind them mean something to the jump hosts only.

mod client;
mod desktops;
mod device;
mod harness;
mod keys;
mod server;

use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use client::files::{Screen, local, noise};
use client::forwards::{rule, run, running, wait_for};
use client::{Attempt, Client, secret, until};
use desktops::{Cable, Desktops};
use runedesk::files::Answer;
use runedesk::librarian::{Request, SecretChange};
use runedesk::model::{ForwardDirection, Protocol, SessionFields, SessionId};
use runedesk::runtime::{Input, Progress, SecretAnswer};
use runedesk::ssh;
use runedesk::workspace::{Question, SecretKind, Standing};
use server::tunnels::{Service, free_port};
use server::{Options, PASSWORD, Server, Step, key};
use tokio::sync::mpsc::UnboundedSender;

/// What the jump hosts call the server behind them.
const BUILD: &str = "build.internal";
const INNER: &str = "inner.internal";
const DESK: &str = "desk.internal";

/// The jump host that everything here starts with.
fn gate(server: &Server) -> SessionFields {
    SessionFields { name: "gate".to_owned(), ..Client::fields(server) }
}

/// A session on a server that only a jump host can find.
fn behind(jump_host: &SessionId, host: &str, server: &Server) -> SessionFields {
    SessionFields {
        host: host.to_owned(),
        through: Some(jump_host.clone()),
        ..Client::fields(server)
    }
}

fn desk_behind(jump_host: &SessionId, port: u16) -> SessionFields {
    let any = ([127, 0, 0, 1], port).into();
    SessionFields {
        host: DESK.to_owned(),
        through: Some(jump_host.clone()),
        ..desktops::fields(any)
    }
}

fn known() -> SecretChange {
    SecretChange::Set(secret(PASSWORD))
}

/// A jump host that is trusted and has its password saved.
fn through(options: Options) -> (Server, Client, SessionId) {
    let host_key = options.host_key.clone();
    let server = Server::start(options);
    let mut client = Client::new();
    client.trust(&server, &host_key);
    let jump_host = client.save(gate(&server), known());
    (server, client, jump_host)
}

/// The same with a server behind it.
fn ready(gate: Options, build: Options) -> (Server, Server, Client, SessionId) {
    let host_key = build.host_key.clone();
    let (gate, mut client, jump_host) = through(gate);
    let build = Server::start(build);
    client.trust_as(BUILD, &build, &host_key);
    let session = client.save(behind(&jump_host, BUILD, &build), known());
    (gate, build, client, session)
}

/// The same with a desktop.
fn desk_ready(options: desktops::Options) -> (Server, Desktops, Client, SessionId) {
    let (gate, mut client, jump_host) = through(Options::default());
    let desk = Desktops::start(options);
    let port = desk.address.port();
    client.ask(desktops::trusted_at(DESK, port, &desk.certificate));
    let password = SecretChange::Set(secret(desktops::PASSWORD));
    let session = client.save(desk_behind(&jump_host, port), password);
    (gate, desk, client, session)
}

/// Where a jump host was asked to connect.
fn asked(server: &Server) -> Vec<(String, u32)> {
    server.tunnels.lock().unwrap().asked.clone()
}

fn expect_nothing_open(client: &Client, jump_hosts: &[&Server]) {
    client.expect_no_tasks();
    for server in jump_hosts {
        until("the jump host has closed it", || {
            (server.tunnels.lock().unwrap().open() == 0).then_some(())
        });
    }
}

fn close(client: &mut Client, attempt: &Attempt, jump_hosts: &[&Server]) {
    client.connections.close(attempt.connection);
    expect_nothing_open(client, jump_hosts);
}

/// How a session ended that was open. A desktop may have drawn something before.
fn ended(client: &Client, attempt: &mut Attempt) -> String {
    loop {
        match client.next(attempt) {
            Progress::Drawn => {}
            Progress::Ended(Some(reason)) => return reason,
            other => panic!("expected the end, not {other:?}"),
        }
    }
}

#[test]
fn a_shell_opens_through_a_jump_host() {
    let (gate, build, mut client, session) = ready(Options::default(), Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    client.type_text(&attempt, "hello from here");
    attempt.wait_for("hello from here");
    assert_eq!(asked(&gate), [(BUILD.to_owned(), build.address.port().into())]);
    let seen = gate.seen.lock().unwrap();
    assert!(seen.shells.is_empty() && seen.terminals.is_empty(), "it only passes things on");
    drop(seen);
    close(&mut client, &attempt, &[&gate]);
}

#[test]
fn each_server_shows_its_own_key_and_gets_its_own_password() {
    let gate_server = Server::start(Options::default());
    let build = Server::start(Options { host_key: key(9), ..Options::default() });
    let mut client = Client::new();
    let jump_host = client.save(gate(&gate_server), SecretChange::Keep);
    let session = client.save(behind(&jump_host, BUILD, &build), SecretChange::Keep);

    let mut attempt = client.connect(&session);
    let offer = client.offer(&mut attempt);
    assert_eq!((offer.key.host.as_str(), offer.standing), ("127.0.0.1", Standing::New));
    assert_eq!(offer.key.port, gate_server.address.port());
    client.send(&attempt, Input::Trust(false));
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with("Jump host gate: "), "{reason}");
    assert!(gate_server.passwords().is_empty() && asked(&gate_server).is_empty());

    let mut attempt = client.retry(attempt);
    client.offer(&mut attempt);
    client.send(&attempt, Input::Trust(true));
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Password { credential: None });
    assert_eq!(request.jump_host.map(|jump_host| jump_host.id), Some(jump_host.clone()));
    assert!(asked(&gate_server).is_empty(), "nobody is signed in there yet");
    client.give(&attempt, &[PASSWORD], true);

    let offer = client.offer(&mut attempt);
    assert_eq!((offer.key.host.as_str(), offer.key.port), (BUILD, build.address.port()));
    client.hear();
    assert_eq!(client.password_of(&jump_host).as_deref(), Some(PASSWORD));
    client.send(&attempt, Input::Trust(true));
    let request = client.request(&mut attempt);
    assert!(request.jump_host.is_none() && request.problem.is_none(), "{request:?}");
    client.give(&attempt, &["only for build"], false);
    let request = client.request(&mut attempt);
    assert!(request.jump_host.is_none() && request.problem.is_some(), "{request:?}");
    client.give(&attempt, &[PASSWORD], false);
    client.opened(&mut attempt);
    assert_eq!(gate_server.passwords(), [PASSWORD]);
    assert_eq!(build.passwords(), ["only for build", PASSWORD]);
    assert_eq!(client.password_of(&session), None);
}

#[test]
fn a_jump_host_can_be_behind_another_one() {
    let (gate, mut client, outer) = through(Options::default());
    let inner = Server::start(Options { host_key: key(8), ..Options::default() });
    let build = Server::start(Options { host_key: key(9), ..Options::default() });
    client.trust_as(INNER, &inner, &key(8));
    client.trust_as(BUILD, &build, &key(9));
    let fields = SessionFields { name: "inner".to_owned(), ..behind(&outer, INNER, &inner) };
    let inner_session = client.save(fields, known());
    let fields = behind(&inner_session, BUILD, &build);
    let session = client.save(SessionFields { protocol: Protocol::Sftp, ..fields }, known());

    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    assert_eq!(asked(&gate), [(INNER.to_owned(), inner.address.port().into())]);
    assert_eq!(asked(&inner), [(BUILD.to_owned(), build.address.port().into())]);

    // Large enough to fill every buffer on the way, in both directions.
    let folder = tempfile::tempdir().unwrap();
    let bytes = noise(12 * 1024 * 1024 + 7);
    let (out, back) = (local(folder.path(), "out", &bytes), folder.path().join("back"));
    let mut screen = Screen::of(&client, &attempt);
    assert_eq!(screen.upload(&out, "/srv/big", false), Answer::Done);
    assert_eq!(screen.download("/srv/big", &back), Answer::Done);
    assert!(std::fs::read(&back).unwrap() == bytes);
    close(&mut client, &attempt, &[&gate, &inner]);

    // Whichever of them breaks is the one that is named.
    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    inner.cut();
    let reason = ended(&client, &mut attempt);
    assert!(reason.starts_with("Jump host inner: "), "{reason}");
    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    gate.cut();
    let reason = ended(&client, &mut attempt);
    assert!(reason.starts_with("Jump host gate: "), "{reason}");
    expect_nothing_open(&client, &[&gate, &inner]);
}

#[test]
fn a_session_does_not_outlive_its_jump_host() {
    let (gate, build, mut client, session) = ready(Options::default(), Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    gate.cut();
    let reason = ended(&client, &mut attempt);
    assert!(reason.starts_with("Jump host gate: "), "{reason}");
    expect_nothing_open(&client, &[&gate]);

    // The server itself is not mistaken for its jump host.
    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    build.cut();
    let reason = ended(&client, &mut attempt);
    assert!(!reason.contains("gate"), "{reason}");
    expect_nothing_open(&client, &[&gate]);
}

#[test]
fn what_a_jump_host_cannot_do_is_explained() {
    let (gate_server, build, mut client, session) = ready(Options::default(), Options::default());
    let place = format!("{BUILD}:{}", build.address.port());
    gate_server.tunnels.lock().unwrap().forbids = true;
    let mut attempt = client.connect(&session);
    assert_eq!(
        client.failed(&mut attempt),
        format!("The jump host gate does not allow connections to {place}."),
    );
    gate_server.tunnels.lock().unwrap().forbids = false;
    let port = u32::from(build.address.port());
    drop(build);
    let mut attempt = client.retry(attempt);
    assert_eq!(
        client.failed(&mut attempt),
        format!("The jump host gate could not connect to {BUILD}:{port}."),
    );

    // Nobody goes around a jump host that is not there.
    let jump_host = client.library.session(&session).unwrap().fields.through.clone().unwrap();
    let elsewhere = SessionFields { port: free_port(), ..gate(&gate_server) };
    client.edit(&jump_host, elsewhere, PASSWORD);
    let mut attempt = client.retry(attempt);
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with("Jump host gate: Could not reach 127.0.0.1:"), "{reason}");
    expect_nothing_open(&client, &[&gate_server]);
}

#[test]
fn a_jump_host_that_breaks_while_the_session_opens_is_named() {
    let slow = Some((Step::Password, Duration::from_secs(60)));
    let build = Options { slow, ..Options::default() };
    let (gate, build, mut client, session) = ready(Options::default(), build);
    let mut attempt = client.connect(&session);
    until("it signs in at the server", || {
        build.seen.lock().unwrap().steps.contains(&Step::Password).then_some(())
    });
    gate.cut();
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with("Jump host gate: "), "{reason}");
    client.expect_no_tasks();
}

#[test]
fn a_tab_that_closes_on_the_way_leaves_nothing_behind() {
    for step in [Step::Password, Step::Visit] {
        let slow = Options { slow: Some((step, Duration::from_secs(60))), ..Options::default() };
        for (gate, build) in [(slow.clone(), Options::default()), (Options::default(), slow)] {
            let gate_is_slow = gate.slow.is_some();
            let (gate, build, mut client, session) = ready(gate, build);
            let attempt = client.connect(&session);
            let waits_for = if gate_is_slow { &gate } else { &build };
            until("it waits for the slow one", || {
                waits_for.seen.lock().unwrap().steps.contains(&step).then_some(())
            });
            let started = Instant::now();
            client.connections.close(attempt.connection);
            client.expect_no_tasks();
            assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        }
    }
}

#[test]
fn every_server_on_the_way_gets_the_whole_time() {
    // Time for the password would not count anyway.
    let silent_for = Duration::from_millis(1_500);
    let slow = Options { silent_for, ..Options::default() };
    let (gate_server, mut client, jump_host) = through(slow);
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let fields = SessionFields { port, ..behind(&jump_host, BUILD, &gate_server) };
    let session = client.save(fields, known());
    let (desk, sign) = (client.desk.clone(), client.device.sign());
    let run = |connect, inbox, reports: UnboundedSender<Progress>| {
        let report = move |progress| drop(reports.send(progress));
        ssh::run(ssh::Service::Shell, connect, inbox, desk, sign, report)
    };
    client.on_a_movable_clock(&session, run, async |mut reports, _input| {
        while asked(&gate_server).is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The clock now jumps to the next deadline whenever nothing happens.
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let Some(Progress::Failed(reason)) = reports.recv().await else { panic!() };
        assert_eq!(reason, format!("{BUILD}:{port} did not get ready within 12 seconds."));
        assert!(started.elapsed() > Duration::from_secs(11), "{:?}", started.elapsed());
    });
}

#[test]
fn keys_do_not_wait_behind_what_programs_send_through_a_jump_host() {
    let sink = Service::sink();
    let window = 16 * 1024 * 1024;
    let gate = Options { pace: Some(2_000_000), window, ..Options::default() };
    let build = Options { window, ..Options::default() };
    let (gate, _build, mut client, session) = ready(gate, build);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    let rule = rule(ForwardDirection::Local, &sink);
    run(&client, &attempt, &rule);
    for _ in 0..8 {
        let mut stream = TcpStream::connect(("127.0.0.1", rule.bind_port)).unwrap();
        std::thread::spawn(move || while stream.write_all(&[b'x'; 64 * 1024]).is_ok() {});
    }
    wait_for(&client, &attempt, &rule, &running(8));
    std::thread::sleep(Duration::from_secs(1));
    let (before, started) = (gate.arrived(), Instant::now());
    assert!(before > 500_000, "the programs send something, not only {before} bytes");
    client.type_text(&attempt, "still here");
    attempt.wait_for("still here");
    let ahead = gate.arrived() - before;
    assert!(ahead < 5_000_000, "{ahead} bytes came first, in {:?}", started.elapsed());
    until("the programs go on", || (gate.arrived() > before + ahead + 500_000).then_some(()));
}

#[test]
fn a_desktop_opens_through_a_jump_host() {
    let (gate, desk, mut client, session) = desk_ready(desktops::Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    assert!(attempt.screen.lock().size().is_some());
    assert_eq!(asked(&gate), [(DESK.to_owned(), desk.address.port().into())]);
    assert_eq!(desk.seen.lock().unwrap().visitors.len(), 1);
    let started = Instant::now();
    close(&mut client, &attempt, &[&gate]);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn the_certificate_of_a_desktop_is_the_one_of_its_own_address() {
    let (gate, mut client, jump_host) = through(Options::default());
    let desk = Desktops::start(desktops::Options::default());
    let port = desk.address.port();
    let password = SecretChange::Set(secret(desktops::PASSWORD));
    let session = client.save(desk_behind(&jump_host, port), password);
    let mut attempt = client.connect(&session);
    let offer = client.offer(&mut attempt);
    assert_eq!((offer.key.host.as_str(), offer.key.port), (DESK, port));
    assert_eq!(offer.standing, Standing::New);
    client.ask(Request::TrustHost(offer.key));
    client.send(&attempt, Input::Trust(true));
    client.opened(&mut attempt);
    // It is on record for that address, and not for the port on this computer.
    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    close(&mut client, &attempt, &[&gate]);
}

#[test]
fn a_jump_host_asks_before_its_desktop_does() {
    let (gate_server, desk) =
        (Server::start(Options::default()), Desktops::start(desktops::Options::default()));
    let mut client = Client::new();
    let jump_host = client.save(gate(&gate_server), SecretChange::Keep);
    let session = client.save(desk_behind(&jump_host, desk.address.port()), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let mut questions = Vec::new();
    loop {
        match client.next(&mut attempt) {
            Progress::Asked(Question::Trust(offer)) => {
                questions.push(format!("trust {}", offer.key.host));
                client.send(&attempt, Input::Trust(true));
            }
            Progress::Asked(Question::Secret(request)) => {
                let (name, password) = match &request.jump_host {
                    Some(jump_host) => (jump_host.fields.name.clone(), PASSWORD),
                    None => ("desk".to_owned(), desktops::PASSWORD),
                };
                questions.push(format!("password for {name}"));
                let values = vec![secret(password)];
                let answer = SecretAnswer::Given { values, remember: false };
                client.send(&attempt, Input::Secret(answer));
            }
            Progress::Opened => break,
            other => panic!("{other:?}"),
        }
    }
    let expected =
        ["trust 127.0.0.1", "password for gate", "password for desk", "trust desk.internal"];
    assert_eq!(questions, expected);
    assert_eq!(gate_server.passwords(), [PASSWORD], "it never sees the one of the desktop");
}

#[test]
fn a_desktop_says_what_went_wrong_at_its_jump_host() {
    let (gate, desk, mut client, session) = desk_ready(desktops::Options::default());
    let place = format!("{DESK}:{}", desk.address.port());
    gate.tunnels.lock().unwrap().forbids = true;
    let mut attempt = client.connect(&session);
    assert_eq!(
        client.failed(&mut attempt),
        format!("The jump host gate does not allow connections to {place}."),
    );
    gate.tunnels.lock().unwrap().forbids = false;
    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    gate.cut();
    let reason = ended(&client, &mut attempt);
    assert!(reason.starts_with("Jump host gate: "), "{reason}");
    expect_nothing_open(&client, &[&gate]);

    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    drop(desk);
    let reason = ended(&client, &mut attempt);
    assert!(!reason.contains("gate"), "{reason}");
    let mut attempt = client.retry(attempt);
    assert_eq!(
        client.failed(&mut attempt),
        format!("The jump host gate could not connect to {place}."),
    );
    expect_nothing_open(&client, &[&gate]);
}

#[test]
fn a_desktop_can_connect_twice_through_the_same_jump_host() {
    let (gate, mut client, jump_host) = through(Options::default());
    let desk = Desktops::start(desktops::Options::default());
    // The first connection gets garbled, and it tries again by itself.
    let cable = Cable::damaging(desk.address, 1);
    let port = cable.address.port();
    client.ask(desktops::trusted_at(DESK, port, &desk.certificate));
    let password = SecretChange::Set(secret(desktops::PASSWORD));
    let session = client.save(desk_behind(&jump_host, port), password);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    assert_eq!(asked(&gate).len(), 2);
    assert_eq!(gate.passwords(), [PASSWORD], "the jump host stays signed in");
    // On a Mac, the servers of this test can keep a connection among themselves.
    close(&mut client, &attempt, &[]);
}
