//! Port forwards through a real SSH connection, with real sockets at both ends.

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use client::files::noise;
use client::forwards::{rule, run, running, said, start, stop, wait_for};
use client::{Attempt, Client, ready, until};
use runedesk::forward::State;
use runedesk::model::{ForwardDirection, ForwardRule};
use runedesk::runtime::{Connections, Progress};
use server::tunnels::{NO_HOST, SLOW_HOST, Service, free_port, talk};
use server::{Options, Server};

const BOTH: [ForwardDirection; 2] = [ForwardDirection::Local, ForwardDirection::Remote];

fn open(options: Options) -> (Server, Client, Attempt) {
    let (server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    (server, client, attempt)
}

fn failure(client: &Client, attempt: &Attempt, rule: &ForwardRule) -> String {
    until("the forward fails", || match said(client, attempt, rule).pop() {
        Some(State::Failed(reason)) => Some(reason),
        _ => None,
    })
}

/// Why the last connection through a forward failed.
fn problem(client: &Client, attempt: &Attempt, rule: &ForwardRule) -> String {
    until("a connection fails", || match said(client, attempt, rule).pop() {
        Some(State::Running { problem, .. }) => problem,
        _ => None,
    })
}

fn expect_shell(client: &Client, attempt: &Attempt, word: &str) {
    client.type_text(attempt, word);
    attempt.wait_for(word);
}

/// Waits until the other side has closed this.
fn expect_closed(mut stream: TcpStream) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    match stream.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() != std::io::ErrorKind::WouldBlock => {}
        other => panic!("it is still open: {other:?}"),
    }
}

fn is_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

#[test]
fn bytes_arrive_as_they_were_sent_in_both_directions() {
    let service = Service::echo("");
    let (server, client, attempt) = open(Options::default());
    for direction in BOTH {
        let rule = rule(direction, &service);
        assert!(talk(rule.bind_port, b"").is_err(), "nothing listens before someone starts it");
        run(&client, &attempt, &rule);
        for length in [0, 1, 5 * 1024 * 1024 + 7] {
            let bytes = noise(length);
            assert!(talk(rule.bind_port, &bytes).unwrap() == bytes, "{direction:?} {length}");
        }
        std::thread::scope(|scope| {
            for number in 0..30_u32 {
                scope.spawn(move || {
                    let bytes = number.to_be_bytes().repeat(1000);
                    assert!(talk(rule.bind_port, &bytes).unwrap() == bytes, "of someone else");
                });
            }
        });
        wait_for(&client, &attempt, &rule, &running(0));
        let most = said(&client, &attempt, &rule).into_iter().map(|state| match state {
            State::Running { connections, problem: None } => connections,
            other => panic!("{other:?}"),
        });
        assert!((1..=30).contains(&most.max().unwrap()));
        stop(&client, &attempt, &rule);
        wait_for(&client, &attempt, &rule, &State::Stopped);
    }
    expect_shell(&client, &attempt, "still here");
    until("no connection is left", || (server.tunnels.lock().unwrap().open() == 0).then_some(()));
}

#[test]
fn a_port_that_is_taken_is_explained_and_can_be_tried_again() {
    let service = Service::echo("");
    let (_server, client, attempt) = open(Options::default());
    for direction in BOTH {
        let rule = rule(direction, &service);
        let other = TcpListener::bind(("127.0.0.1", rule.bind_port)).unwrap();
        start(&client, &attempt, &rule);
        let (reason, port) = (failure(&client, &attempt, &rule), rule.bind_port);
        assert_eq!(
            reason,
            match direction {
                ForwardDirection::Local => format!(
                    "Something on this computer already listens at 127.0.0.1:{port}. Choose \
                     another port."
                ),
                ForwardDirection::Remote => format!(
                    "The server refused to listen at 127.0.0.1:{port}. Something may listen \
                     there already, or the server does not allow it."
                ),
            }
        );
        drop(other);
        run(&client, &attempt, &rule);
        assert_eq!(talk(rule.bind_port, b"now").unwrap(), b"now");
    }
}

#[test]
fn an_address_that_is_none_is_explained() {
    let service = Service::echo("");
    let (server, client, attempt) = open(Options::default());
    let reason = |direction, address: &str| {
        let rule = ForwardRule { bind_address: address.into(), ..rule(direction, &service) };
        start(&client, &attempt, &rule);
        failure(&client, &attempt, &rule)
    };
    for direction in BOTH {
        // A server may take the first one for all of its addresses.
        for address in ["*", "example"] {
            let expected = format!(
                "{address} is not an IP address. Change the forward to one, such as 127.0.0.1."
            );
            assert_eq!(reason(direction, address), expected);
        }
    }
    assert_eq!(server.tunnels.lock().unwrap().ports(), [0; 0]);
    let elsewhere = reason(ForwardDirection::Local, "192.0.2.7");
    assert_eq!(elsewhere, "192.0.2.7 is not an address of this computer.");
}

#[test]
fn a_port_that_another_program_has_at_other_addresses_too_is_taken() {
    let service = Service::echo("");
    let (_server, client, attempt) = open(Options::default());
    for (theirs, own) in [("0.0.0.0", "127.0.0.1"), ("127.0.0.1", "0.0.0.0")] {
        let own =
            ForwardRule { bind_address: own.to_owned(), ..rule(ForwardDirection::Local, &service) };
        // It has the port, but does not listen, so no firewall asks about it.
        let other = tokio::net::TcpSocket::new_v4().unwrap();
        other.bind(format!("{theirs}:{}", own.bind_port).parse().unwrap()).unwrap();
        start(&client, &attempt, &own);
        let reason = failure(&client, &attempt, &own);
        assert!(reason.starts_with("Something on this computer already listens at"), "{reason}");
    }
}

/// How Node, Go and Java listen unless they are told otherwise.
#[cfg(windows)]
#[test]
fn a_port_that_another_program_has_in_both_versions_is_taken() {
    use socket2::{Domain, Socket, Type};
    let service = Service::echo("");
    let (_server, client, attempt) = open(Options::default());
    for own in ["127.0.0.1", "0.0.0.0", "::1", "::"] {
        let own =
            ForwardRule { bind_address: own.to_owned(), ..rule(ForwardDirection::Local, &service) };
        let other = Socket::new(Domain::IPV6, Type::STREAM, None).unwrap();
        other.set_only_v6(false).unwrap();
        let everywhere =
            std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, own.bind_port));
        other.bind(&everywhere.into()).unwrap();
        start(&client, &attempt, &own);
        let reason = failure(&client, &attempt, &own);
        assert!(reason.starts_with("Something on this computer already listens at"), "{reason}");
    }
}

#[test]
fn a_connection_that_leads_nowhere_is_explained_and_the_next_one_can_work() {
    let service = Service::echo("");
    let (server, client, attempt) = open(Options::default());
    for direction in BOTH {
        let nowhere = free_port();
        let rule = ForwardRule { dest_port: nowhere, ..rule(direction, &service) };
        run(&client, &attempt, &rule);
        assert!(talk(rule.bind_port, b"").unwrap_or_default().is_empty());
        let reason = problem(&client, &attempt, &rule);
        let expected = match direction {
            ForwardDirection::Local => {
                format!("The server could not connect to 127.0.0.1:{nowhere}.")
            }
            ForwardDirection::Remote => {
                format!("This computer could not connect to 127.0.0.1:{nowhere}: ")
            }
        };
        assert!(reason.starts_with(&expected), "{reason}");
        // What was wrong is forgotten once it works.
        let late = TcpListener::bind(("127.0.0.1", nowhere)).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", rule.bind_port)).unwrap();
        late.accept().unwrap().0.write_all(b"here").unwrap();
        let mut greeting = [0; 4];
        stream.read_exact(&mut greeting).unwrap();
        assert_eq!(&greeting, b"here");
        until("it says that it works", || {
            let last = said(&client, &attempt, &rule).pop();
            matches!(last, Some(State::Running { problem: None, .. })).then_some(())
        });
    }

    let missing = ForwardRule {
        dest_host: NO_HOST.into(),
        dest_port: 80,
        ..rule(ForwardDirection::Local, &service)
    };
    run(&client, &attempt, &missing);
    let _ = talk(missing.bind_port, b"");
    let reason = problem(&client, &attempt, &missing);
    assert_eq!(reason, "The server could not connect to missing.example:80.");
    let asked = server.tunnels.lock().unwrap().asked.pop();
    assert_eq!(asked, Some((NO_HOST.into(), 80)), "only the server looks for it");
}

#[test]
fn a_server_that_allows_no_forwards_says_so() {
    let service = Service::echo("");
    let (server, client, attempt) = open(Options::default());
    server.tunnels.lock().unwrap().forbids = true;
    let [local, remote] = BOTH.map(|direction| rule(direction, &service));
    start(&client, &attempt, &remote);
    let reason = failure(&client, &attempt, &remote);
    assert!(reason.ends_with("or the server does not allow it."), "{reason}");
    run(&client, &attempt, &local);
    let _ = talk(local.bind_port, b"");
    let reason = problem(&client, &attempt, &local);
    let target = local.leads_to();
    assert_eq!(reason, format!("The server does not allow connections to {target}."));

    // It may also not let go of what it allowed before.
    server.tunnels.lock().unwrap().forbids = false;
    run(&client, &attempt, &remote);
    server.tunnels.lock().unwrap().forbids = true;
    stop(&client, &attempt, &remote);
    let place = remote.listens_at();
    assert_eq!(
        failure(&client, &attempt, &remote),
        format!("The server refused to stop. It listens at {place} until this session is closed.")
    );
    expect_shell(&client, &attempt, "still here");
}

#[test]
fn stopping_closes_what_goes_through_it_and_frees_the_port() {
    let (first, second) = (Service::echo("first"), Service::echo("second"));
    let (server, client, attempt) = open(Options::default());
    for direction in BOTH {
        let mut rule = rule(direction, &first);
        run(&client, &attempt, &rule);
        // Another start changes nothing.
        start(&client, &attempt, &rule);
        let mut stream = TcpStream::connect(("127.0.0.1", rule.bind_port)).unwrap();
        let mut greeting = [0; 5];
        stream.read_exact(&mut greeting).unwrap();
        wait_for(&client, &attempt, &rule, &running(1));

        for _ in 0..3 {
            stop(&client, &attempt, &rule);
        }
        wait_for(&client, &attempt, &rule, &State::Stopped);
        expect_closed(stream);
        assert!(is_free(rule.bind_port), "{direction:?}");
        until("the server has closed it too", || {
            (server.tunnels.lock().unwrap().open() == 0).then_some(())
        });

        // The same one again, with another end. No connection is taken twice.
        rule.dest_port = second.port();
        for _ in 0..2 {
            run(&client, &attempt, &rule);
            assert_eq!(talk(rule.bind_port, b"!").unwrap(), b"second!");
            stop(&client, &attempt, &rule);
            wait_for(&client, &attempt, &rule, &State::Stopped);
        }
        let ends = said(&client, &attempt, &rule);
        let ends = ends.iter().filter(|state| **state == State::Stopped).count();
        assert_eq!(ends, 3, "once for each that ran");
    }
    assert_eq!(server.tunnels.lock().unwrap().ports(), [0; 0]);
    expect_shell(&client, &attempt, "still here");
}

#[test]
fn a_forward_that_only_starts_can_be_stopped_and_opens_nothing_later() {
    let service = Service::echo("");
    let (server, client, attempt) = open(Options::default());
    let delay = Duration::from_millis(300);
    server.tunnels.lock().unwrap().delay = delay;
    let remote = rule(ForwardDirection::Remote, &service);
    start(&client, &attempt, &remote);
    stop(&client, &attempt, &remote);
    wait_for(&client, &attempt, &remote, &State::Stopped);
    // The server has done what it was asked for, and taken it back.
    std::thread::sleep(delay);
    assert!(server.tunnels.lock().unwrap().ports().is_empty() && is_free(remote.bind_port));

    let local =
        ForwardRule { dest_host: SLOW_HOST.into(), ..rule(ForwardDirection::Local, &service) };
    run(&client, &attempt, &local);
    let stream = TcpStream::connect(("127.0.0.1", local.bind_port)).unwrap();
    until("the server is asked", || {
        (!server.tunnels.lock().unwrap().asked.is_empty()).then_some(())
    });
    stop(&client, &attempt, &local);
    wait_for(&client, &attempt, &local, &State::Stopped);
    expect_closed(stream);
    std::thread::sleep(delay);
    until("the channel that came too late is closed", || {
        (server.tunnels.lock().unwrap().open() == 0).then_some(())
    });
    expect_shell(&client, &attempt, "still here");
}

#[test]
fn the_same_session_open_twice_has_forwards_that_know_nothing_of_each_other() {
    let service = Service::echo("");
    let (_server, mut client, session) = ready(Options::default());
    let mut open = || {
        let mut attempt = client.connect(&session);
        client.opened(&mut attempt);
        attempt
    };
    let (left, right) = (open(), open());
    for direction in BOTH {
        let rule = rule(direction, &service);
        run(&client, &left, &rule);
        start(&client, &right, &rule);
        failure(&client, &right, &rule);
        assert_eq!(said(&client, &left, &rule), [running(0)]);
        // There is nothing to stop here, least of all what runs over there.
        stop(&client, &right, &rule);
        assert_eq!(talk(rule.bind_port, b"left").unwrap(), b"left");
        stop(&client, &left, &rule);
        wait_for(&client, &left, &rule, &State::Stopped);
        run(&client, &right, &rule);
        assert_eq!(talk(rule.bind_port, b"right").unwrap(), b"right");
        assert_eq!(said(&client, &left, &rule).last(), Some(&State::Stopped));
    }
}

#[test]
fn two_forwards_with_one_place_do_not_mix() {
    let (first, second) = (Service::echo("first"), Service::echo("second"));
    let (_server, client, attempt) = open(Options::default());
    let one = rule(ForwardDirection::Remote, &first);
    let other = ForwardRule { bind_port: one.bind_port, ..rule(ForwardDirection::Remote, &second) };
    run(&client, &attempt, &one);
    start(&client, &attempt, &other);
    let place = other.listens_at();
    assert_eq!(
        failure(&client, &attempt, &other),
        format!("Another forward of this session already listens at {place}.")
    );
    stop(&client, &attempt, &other);
    assert_eq!(talk(one.bind_port, b"!").unwrap(), b"first!");
}

#[test]
fn forwards_at_two_addresses_with_one_port_do_not_mix() {
    let (first, second) = (Service::echo("first"), Service::echo("second"));
    let (server, client, attempt) = open(Options::default());
    let one = rule(ForwardDirection::Remote, &first);
    let other = ForwardRule {
        bind_address: "127.0.0.2".into(),
        bind_port: one.bind_port,
        ..rule(ForwardDirection::Remote, &second)
    };
    let greetings = || {
        ["127.0.0.1", "127.0.0.2"].map(|address| {
            let mut stream = TcpStream::connect((address, one.bind_port)).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
            let mut greeting = String::new();
            let _ = stream.read_to_string(&mut greeting);
            greeting
        })
    };
    for rule in [&one, &other] {
        run(&client, &attempt, rule);
    }
    assert_eq!(greetings(), ["first", "second"]);
    for rule in [&one, &other] {
        stop(&client, &attempt, rule);
        wait_for(&client, &attempt, rule, &State::Stopped);
    }
    // Nobody can tell any more which of them someone wants.
    server.tunnels.lock().unwrap().writes_address = Some("localhost");
    for rule in [&one, &other] {
        run(&client, &attempt, rule);
    }
    assert_eq!(greetings(), ["", ""]);
}

#[test]
fn a_server_may_write_the_address_in_another_way() {
    let service = Service::echo("");
    let (server, client, attempt) = open(Options::default());
    server.tunnels.lock().unwrap().writes_address = Some("localhost");
    let rule = rule(ForwardDirection::Remote, &service);
    run(&client, &attempt, &rule);
    assert_eq!(talk(rule.bind_port, b"found").unwrap(), b"found");
}

/// How a connection can end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// The network is gone.
    Cut,
    /// Someone closes the tab.
    Close,
    /// The shell exits.
    Exit,
    /// Someone closes the window.
    Quit,
}

#[test]
fn no_forward_outlives_its_connection() {
    let service = Service::echo("hello");
    for end in [End::Cut, End::Close, End::Exit, End::Quit] {
        let (server, mut client, attempt) = open(Options::default());
        let rules = BOTH.map(|direction| rule(direction, &service));
        let streams = rules.each_ref().map(|rule| {
            run(&client, &attempt, rule);
            let mut stream = TcpStream::connect(("127.0.0.1", rule.bind_port)).unwrap();
            stream.read_exact(&mut [0; 5]).unwrap();
            stream
        });
        match end {
            End::Cut => server.cut(),
            End::Close => client.connections.close(attempt.connection),
            End::Exit => client.type_text(&attempt, "exit\r"),
            End::Quit => {
                let runtime = client.runtime.handle().clone();
                let none = Connections::new(runtime, Box::new(|_, _| unreachable!()));
                drop(std::mem::replace(&mut client.connections, none));
            }
        }
        streams.into_iter().for_each(expect_closed);
        client.expect_no_tasks();
        assert!(is_free(rules[0].bind_port), "{end:?}");
        if matches!(end, End::Cut | End::Exit) {
            for rule in &rules {
                assert_eq!(said(&client, &attempt, rule).last(), Some(&State::Stopped));
            }
            let last = client.reports_of(attempt.connection).pop();
            assert!(matches!(last, Some(Progress::Ended(_))), "{end:?}: {last:?}");
        }
        // Whoever connects again starts them again.
        if end == End::Cut {
            let mut again = client.retry(attempt);
            client.opened(&mut again);
            expect_shell(&client, &again, "again");
            assert_eq!(said(&client, &again, &rules[0]), []);
            assert!(is_free(rules[0].bind_port));
        }
    }
}

#[test]
fn a_connection_ends_on_both_sides_once_one_of_them_is_gone() {
    let (_server, client, attempt) = open(Options::default());
    for direction in BOTH {
        // Whoever listens leaves while the other one still talks.
        let talkative = rule(direction, &Service::talkative());
        run(&client, &attempt, &talkative);
        let mut stream = TcpStream::connect(("127.0.0.1", talkative.bind_port)).unwrap();
        stream.read_exact(&mut [0; 100]).unwrap();
        wait_for(&client, &attempt, &talkative, &running(1));
        drop(stream);
        wait_for(&client, &attempt, &talkative, &running(0));

        let curt = rule(direction, &Service::curt());
        run(&client, &attempt, &curt);
        let mut stream = TcpStream::connect(("127.0.0.1", curt.bind_port)).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.write_all(b"Hello?").unwrap();
        wait_for(&client, &attempt, &curt, &running(0));
        // This end is at the test server for the other direction.
        if direction == ForwardDirection::Local {
            let error = until("it is told", || stream.write_all(&[b'x'; 1000]).err());
            let is_waiting = matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
            assert!(!is_waiting, "what it sends goes nowhere: {error:?}");
        }
    }
}

#[test]
fn keys_do_not_wait_behind_what_programs_send() {
    let sink = Service::sink();
    let window = 16 * 1024 * 1024;
    let options = Options { pace: Some(2_000_000), window, ..Options::default() };
    let (server, client, attempt) = open(options);
    let rule = rule(ForwardDirection::Local, &sink);
    run(&client, &attempt, &rule);
    for _ in 0..8 {
        let mut stream = TcpStream::connect(("127.0.0.1", rule.bind_port)).unwrap();
        std::thread::spawn(move || while stream.write_all(&[b'x'; 64 * 1024]).is_ok() {});
    }
    wait_for(&client, &attempt, &rule, &running(8));
    std::thread::sleep(Duration::from_secs(1));
    let (before, started) = (server.arrived(), Instant::now());
    expect_shell(&client, &attempt, "still here");
    // The server allows them to send 134 MB. The system holds some megabytes by itself.
    let ahead = server.arrived() - before;
    assert!(ahead < 20_000_000, "{ahead} bytes came first, in {:?}", started.elapsed());
}

#[test]
fn a_connection_nobody_reads_does_not_hold_up_the_terminal() {
    let service = Service::talkative();
    let (_server, mut client, attempt) = open(Options::default());
    let streams: Vec<_> = BOTH
        .into_iter()
        .map(|direction| {
            let rule = rule(direction, &service);
            run(&client, &attempt, &rule);
            let stream = TcpStream::connect(("127.0.0.1", rule.bind_port)).unwrap();
            wait_for(&client, &attempt, &rule, &running(1));
            stream
        })
        .collect();
    // Long enough to fill everything on the way.
    std::thread::sleep(Duration::from_millis(500));
    expect_shell(&client, &attempt, "still here");
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    drop(streams);
}

#[test]
fn a_server_opens_nothing_that_nobody_asked_for() {
    let service = Service::echo("");
    let (_server, client, attempt) = open(Options::default());
    client.type_text(&attempt, "knock\r");
    attempt.wait_for("opened []");
    // Not even while there is a forward, at another port.
    run(&client, &attempt, &rule(ForwardDirection::Remote, &service));
    client.type_text(&attempt, "knock\r");
    until("it has tried again", || {
        (attempt.text().matches("opened []").count() == 2).then_some(())
    });
}
