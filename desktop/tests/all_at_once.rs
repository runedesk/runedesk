//! Everything that RuneDesk can do at the same time, in one window and with real
//! connections.

mod desktops;
mod harness;
mod server;

use std::io::Read;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use desktops::{Desktops, Rectangle};
use egui::{Key, Role};
use egui_kittest::kittest::Queryable;
use harness::{CTRL, Desktop, at_servers};
use server::Server;
use server::tunnels::{Service, free_port, talk};
use winit::keyboard::KeyCode;

/// How long one pass of the window may take. A finished program is many times faster
/// than this test, which nobody optimized.
const PASS: Duration = Duration::from_millis(300);
/// How long somebody may wait for the answer to a key.
const ANSWER: Duration = Duration::from_secs(1);

/// Uses the window for a while and returns how long its slowest pass took.
fn work(desktop: &mut Desktop, time: Duration, mut also: impl FnMut(&mut Desktop)) -> Duration {
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    while started.elapsed() < time {
        also(desktop);
        let pass = Instant::now();
        desktop.window.step();
        slowest = slowest.max(pass.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    slowest
}

fn go_to(desktop: &mut Desktop, session: &str) {
    desktop.press_with(CTRL, Key::K);
    desktop.type_text(session);
    desktop.press(Key::Enter);
}

/// While other sessions keep the window busy, it takes a pass until the question has the
/// keyboard.
fn answer(desktop: &mut Desktop, password: &str) {
    desktop.wait_until("someone can answer", |window| {
        window.query_all_by_label("Password").any(|field| field.is_focused())
    });
    desktop.type_text(password);
    desktop.click("Continue");
}

#[test]
fn a_window_full_of_work_stays_quick_and_leaves_nothing_behind() {
    let host = Server::start(server::Options::default());
    let office = Desktops::start(desktops::Options::default());
    let mut desktop = Desktop::new(at_servers(&[
        ("build", host.address, server::USER),
        ("nas", host.address, server::USER),
        ("lab", office.address, desktops::USER),
    ]));

    // A forward that never has enough.
    desktop.sign_in("build", server::PASSWORD);
    desktop.click("Forwarding");
    desktop.wait_for("New forward");
    let port = free_port();
    desktop.click("New forward");
    desktop.fill("Port", &port.to_string());
    desktop.fill("Its port", &Service::talkative().port().to_string());
    desktop.click("Save");
    desktop.wait_for(&format!("Start Port {port}"));
    desktop.click(&format!("Start Port {port}"));
    desktop.wait_for("Running on this computer");
    let forwarded = Arc::new(AtomicUsize::new(0));
    let reader = std::thread::spawn({
        let forwarded = forwarded.clone();
        move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let mut part = vec![0; 64 * 1024];
            while let Ok(count @ 1..) = stream.read(&mut part) {
                assert!(part[..count].iter().all(|byte| *byte == b'x'));
                forwarded.fetch_add(count, Ordering::Relaxed);
            }
        }
    });

    // A terminal that never stops, on the same connection.
    desktop.click("Close the drawer");
    desktop.type_text("flood\r");
    desktop.wait_until("the flood is on", |window| window.query_by_role(Role::Terminal).is_some());

    // A large file.
    let bytes: Vec<u8> = (0..24_000_000_u32).map(|at| (at.wrapping_mul(at) >> 7) as u8).collect();
    let local = desktop.home().join("large.bin");
    std::fs::write(&local, &bytes).unwrap();
    go_to(&mut desktop, "nas");
    answer(&mut desktop, server::PASSWORD);
    desktop.wait_for("Documents, folder");
    desktop.click("Upload a file");
    desktop.choose(Some(&local));

    // A desktop on which something moves.
    go_to(&mut desktop, "lab");
    answer(&mut desktop, desktops::PASSWORD);
    desktop.wait_for("Is this really");
    desktop.click("Trust and connect");
    desktop.wait_for("Remote desktop, lab");

    let before = forwarded.load(Ordering::Relaxed);
    let (mut frame, mut answers) = (0_u32, Vec::new());
    let slowest = work(&mut desktop, Duration::from_secs(3), |desktop| {
        frame += 1;
        let (x, y) = ((frame * 7 % 600) as u16, (frame * 5 % 400) as u16);
        office.paint(Rectangle { x, y, width: 200, height: 150, color: frame * 997 % 0xFF_FFFF });
        if frame.is_multiple_of(40) {
            let heard = office.seen.lock().unwrap().input.len();
            let pressed = Instant::now();
            for down in [true, false] {
                assert!(desktop.raw_keys.key(KeyCode::KeyA, down, false));
            }
            while office.seen.lock().unwrap().input.len() < heard + 2 {
                assert!(pressed.elapsed() < ANSWER, "nobody hears the keyboard any more");
                desktop.window.step();
            }
            answers.push(pressed.elapsed());
        }
    });
    let answer = answers.iter().max().unwrap();
    println!("With a desktop in front: {slowest:?} for a pass, {answer:?} for a key.");
    assert!(slowest < PASS, "{slowest:?}");
    assert!(forwarded.load(Ordering::Relaxed) > before, "the forward goes on");

    go_to(&mut desktop, "build");
    let text = desktop.terminals("build").remove(0);
    let slowest = work(&mut desktop, Duration::from_secs(2), |_| {});
    println!("With a terminal in front: {slowest:?} for a pass.");
    assert!(slowest < PASS, "{slowest:?}");
    assert_ne!(desktop.terminals("build").remove(0), text, "the terminal goes on");
    desktop.type_text("q");
    desktop.wait_until("the flood is over", |window| {
        let terminal = window.get_by_role(Role::Terminal);
        terminal.value().is_some_and(|text| text.contains("lines in all"))
    });

    go_to(&mut desktop, "nas");
    desktop.wait_for("large.bin, file, 23 MB");
    assert!(host.disk.lock().unwrap().file("/home/dev/large.bin") == Some(&*bytes));

    for _ in 0..3 {
        desktop.press_with(CTRL, Key::W);
        // A desktop keeps this key for itself.
        if desktop.shows("Remote desktop, lab") {
            desktop.click("Session menu");
            desktop.click("Close");
        }
    }
    desktop.wait_until_idle();
    reader.join().unwrap();
    assert!(talk(port, b"").is_err(), "nothing listens any more");
}
