//! Remote desktops from the first packet to the last, against a real server on
//! loopback: whom they trust, what they show, and what is left behind afterwards.

mod client;
mod desktops;
mod device;
mod harness;
mod keys;
mod server;

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use client::{Attempt, Client, secret, until};
use desktops::clipboard::{Clipboard, PICTURE, Said, TEXT};
use desktops::devices::Heard;
use desktops::{Cable, Desktops, Options, PASSWORD, QUARTERS, Rectangle, USER, Visitor};
use egui::{Color32, ColorImage};
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use runedesk::librarian::{Request, SecretChange};
use runedesk::model::{
    AuthMethod, CredentialKind, Protocol, RdpOptions, SessionDraft, SessionFields, SessionId,
    TrustedKey,
};
use runedesk::platform::keyboard::{self, LockKeys, PAUSE};
use runedesk::rdp::{
    self, MouseButton, MousePosition, Operation, Scancode, Signal, WheelRotations,
};
use runedesk::runtime::{Input, Progress, SecretAnswer};
use runedesk::screen::{Change, Clip, Layout, Pointer, ScreenSize, SharedScreen};
use runedesk::terminal::Terminal;
use runedesk::trust::{CERTIFICATE, fingerprint};
use runedesk::workspace::{Opened, Question, SecretKind, Standing};
use server::tunnels::free_port;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

fn fields(address: std::net::SocketAddr) -> SessionFields {
    let mut draft = SessionDraft::new();
    draft.set_protocol(Protocol::Rdp);
    let mut fields = draft.fields;
    fields.name = "desk".to_owned();
    fields.host = address.ip().to_string();
    fields.port = address.port();
    fields.username = Some(USER.to_owned());
    fields
}

fn trusted(address: std::net::SocketAddr, certificate: &[u8]) -> Request {
    Request::TrustHost(TrustedKey {
        host: address.ip().to_string(),
        port: address.port(),
        algorithm: CERTIFICATE.to_owned(),
        public_key: STANDARD.encode(certificate),
    })
}

/// A saved password for a computer whose certificate is trusted.
fn ready(options: Options) -> (Desktops, Client, SessionId) {
    let server = Desktops::start(options);
    let mut client = Client::new();
    client.ask(trusted(server.address, &server.certificate));
    let password = SecretChange::Set(secret(PASSWORD));
    let session = client.save(fields(server.address), password);
    (server, client, session)
}

/// The same, with the desktop on the screen.
fn open(options: Options) -> (Desktops, Client, Attempt) {
    let (server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    (server, client, attempt)
}

/// What a window would show by now.
#[derive(Default)]
struct Window {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

impl Window {
    /// Takes in what is new. Returns the part that changed.
    fn look(&mut self, screen: &SharedScreen) -> Option<([usize; 2], [usize; 2])> {
        let (at, image) = match screen.lock().take_change()? {
            Change::All(image) => {
                self.size = image.resolution();
                self.pixels = image.pixels().to_vec();
                return Some(([0, 0], self.size));
            }
            Change::Part(at, image) => (at, image),
        };
        let [width, height] = image.resolution();
        for (row, drawn) in image.pixels().chunks(width).enumerate() {
            let start = (at[1] + row) * self.size[0] + at[0];
            self.pixels[start..start + width].copy_from_slice(drawn);
        }
        Some((at, [width, height]))
    }

    fn color(&self, x: usize, y: usize) -> u32 {
        let [red, green, blue, _] = self.pixels[y * self.size[0] + x].to_array();
        u32::from_be_bytes([0, red, green, blue])
    }

    /// Whether each corner has the color of its quarter.
    fn shows_quarters(&self) -> bool {
        let [right, bottom] = self.size.map(|length| length - 1);
        let corners = [(0, 0), (right, 0), (0, bottom), (right, bottom)];
        corners.iter().zip(QUARTERS).all(|((x, y), color)| is_about(self.color(*x, *y), color))
    }
}

/// Pictures lose a little on their way.
fn is_about(color: u32, expected: u32) -> bool {
    color.to_be_bytes().iter().zip(expected.to_be_bytes()).all(|(a, b)| a.abs_diff(b) <= 4)
}

fn layout(width: u16, height: u16, scale: u32) -> Layout {
    Layout { size: ScreenSize { width, height }, scale }
}

#[test]
fn the_first_picture_is_there_when_the_session_opens() {
    let (server, client, attempt) = open(Options::default());
    let mut window = Window::default();
    window.look(&attempt.screen).expect("a picture");
    assert_eq!(window.size, [1280, 800], "nobody has measured the pane");
    assert!(window.shows_quarters());

    server.paint(Rectangle { x: 100, y: 50, width: 10, height: 6, color: 0xFF_FFFF });
    let change = until("the square is there", || window.look(&attempt.screen));
    assert_eq!(change, ([100, 50], [10, 6]), "only what changed is new");
    assert!(is_about(window.color(100, 50), 0xFF_FFFF));
    assert!(is_about(window.color(109, 55), 0xFF_FFFF));
    assert!(is_about(window.color(110, 56), QUARTERS[0]));
    assert!(client.reports_of(attempt.connection).contains(&Progress::Drawn));
}

#[test]
fn sixteen_bits_are_enough_for_a_picture() {
    let (server, mut client, _) = ready(Options::default());
    let mut fields = fields(server.address);
    fields.rdp.get_or_insert_default().color_depth = Some(16);
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    let mut window = Window::default();
    window.look(&attempt.screen).expect("a picture");
    assert!(window.shows_quarters());
    assert_eq!(server.seen.lock().unwrap().visitors[0].depth, 16);
}

#[test]
fn a_certificate_that_nobody_vouches_for_needs_a_person() {
    let server = Desktops::start(Options::default());
    let mut client = Client::new();
    let session = client.save(fields(server.address), SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    let offer = client.offer(&mut attempt);
    assert_eq!(offer.standing, Standing::New);
    assert_eq!(offer.key.algorithm, CERTIFICATE);
    assert_eq!(offer.key.public_key, STANDARD.encode(&server.certificate));
    assert_eq!(offer.fingerprint, fingerprint(CERTIFICATE, &offer.key.public_key));
    assert_eq!(offer.fingerprint.len(), "SHA256:".len() + 32 * 3 - 1);

    client.send(&attempt, Input::Trust(false));
    assert_eq!(client.failed(&mut attempt), "You did not accept the server's certificate.");
    assert_eq!(server.seen.lock().unwrap().visitors, [], "nobody got as far as signing in");

    // Once is not forever.
    for _ in 0..2 {
        attempt = client.retry(attempt);
        client.offer(&mut attempt);
        client.send(&attempt, Input::Trust(true));
        client.opened(&mut attempt);
        client.connections.close(attempt.connection);
    }

    client.ask(Request::TrustHost(offer.key));
    attempt = client.retry(attempt);
    client.opened(&mut attempt);
}

#[test]
fn another_certificate_than_the_trusted_one_is_a_warning() {
    let server = Desktops::start(Options::default());
    let mut client = Client::new();
    client.ask(trusted(server.address, b"the one from before"));
    let session = client.save(fields(server.address), SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    let offer = client.offer(&mut attempt);
    let before = fingerprint(CERTIFICATE, &STANDARD.encode(b"the one from before"));
    assert_eq!(offer.standing, Standing::Changed(vec![before]));
}

#[test]
fn a_wrong_password_is_asked_for_again_and_never_saved() {
    let (_server, mut client, session) = ready(Options::default());
    client.edit(&session, fields(_server.address), "wrong");
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Password { credential: None });
    assert_eq!(
        request.problem.as_deref(),
        Some("The server did not accept that name and password.")
    );
    assert_eq!(request.remember, Some(true), "one was saved before");

    client.give(&attempt, &["also wrong"], true);
    assert!(client.request(&mut attempt).problem.is_some());
    assert_eq!(client.password_of(&session).as_deref(), Some("wrong"), "still the old one");

    client.give(&attempt, &[PASSWORD], true);
    client.opened(&mut attempt);
    client.hear();
    assert_eq!(client.password_of(&session).as_deref(), Some(PASSWORD));
}

#[test]
fn a_shared_login_signs_in() {
    let (server, mut client, _) = ready(Options::default());
    for kind in [CredentialKind::Password, CredentialKind::Windows] {
        let credential_id = Some(client.save_credential(kind, PASSWORD));
        let auth_method = AuthMethod::Credential;
        let fields = SessionFields { auth_method, credential_id, ..fields(server.address) };
        let session = client.save(fields, SecretChange::Keep);
        let mut attempt = client.connect(&session);
        client.opened(&mut attempt);
    }
}

#[test]
fn a_server_hears_of_nobody_who_does_not_give_a_password() {
    let (server, mut client, _) = ready(Options::default());
    let session = client.save(fields(server.address), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.send(&attempt, Input::Secret(SecretAnswer::Cancel));
    assert_eq!(client.failed(&mut attempt), "Signing in was canceled.");
    client.expect_no_tasks();
    assert_eq!(server.seen.lock().unwrap().visitors, []);
}

#[test]
fn a_password_is_only_saved_once_someone_is_signed_in() {
    let (server, mut client, _) = ready(Options { signs_in: false, ..Options::default() });
    let session = client.save(fields(server.address), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.give(&attempt, &[PASSWORD], true);
    // It may show a picture of its own sign-in first.
    client.opened(&mut attempt);
    assert_eq!(client.password_of(&session), None);
    server.sign_in();
    client.hear();
    assert_eq!(client.password_of(&session).as_deref(), Some(PASSWORD));
}

#[test]
fn a_password_is_not_saved_when_someone_had_to_type_over_there() {
    let (server, mut client, _) = ready(Options { signs_in: false, ..Options::default() });
    let session = client.save(fields(server.address), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.give(&attempt, &[PASSWORD], true);
    client.opened(&mut attempt);
    did(&attempt, &client, [Operation::KeyPressed(Scancode::from_u16(0x1C))]);
    until("the key is there", || (server.seen.lock().unwrap().input == ["1C down"]).then_some(()));
    server.sign_in();
    // Anything the session does after it has heard of that.
    server.say_goodbye(ErrorInfo::ProtocolIndependentCode(
        ProtocolIndependentCode::RpcInitiatedDisconnect,
    ));
    ended(&client, &mut attempt);
    assert_eq!(client.password_of(&session), None);
}

#[test]
fn nobody_ends_up_on_another_computer_without_knowing() {
    for paints in [true, false] {
        let (server, mut client, session) = ready(Options { paints, ..Options::default() });
        let mut attempt = client.connect(&session);
        if paints {
            client.opened(&mut attempt);
        } else {
            until("it is there", || server.seen.lock().unwrap().visitors.pop());
        }
        server.send_on_to("127.0.0.2");
        let reports = until("it is over", || {
            let reports = client.reports_of(attempt.connection);
            matches!(reports.last(), Some(Progress::Failed(_) | Progress::Ended(_)))
                .then_some(reports)
        });
        let target = format!("127.0.0.2:{}", server.address.port());
        match reports.last() {
            Some(Progress::Ended(Some(reason))) if paints => assert!(reason.contains(&target)),
            Some(Progress::Failed(reason)) if !paints => assert!(reason.contains(&target)),
            other => panic!("{other:?}"),
        }
        assert!(!reports.iter().any(|report| matches!(report, Progress::Asked(_))));
    }
}

#[test]
fn the_mouse_can_be_half_transparent() {
    let (server, _client, attempt) = open(Options::default());
    server.point_with(4, 0x80FF_FFFF);
    let (image, tip) = until("the mouse has a shape", || match attempt.screen.lock().pointer() {
        Pointer::Picture { image, tip } => Some((image.clone(), *tip)),
        _ => None,
    });
    assert_eq!((image.resolution(), tip), ([4, 4], [1, 2]));
    let half = Color32::from_rgba_unmultiplied(255, 255, 255, 128);
    assert!(image.pixels().iter().all(|pixel| *pixel == half), "{:?}", image.pixels()[0]);
}

#[test]
fn a_desktop_starts_as_large_as_its_pane_and_follows_it() {
    let (server, mut client, session) = ready(Options::default());
    let connection = client.workspace.open(client.library.session(&session).unwrap().clone());
    let Opened::New(_, connection) = connection else { panic!() };
    let connect = client.request_to_connect(&session, connection, Terminal::shared());
    let screen = connect.screen.clone();
    screen.lock().want(layout(1000, 700, 150));
    client.connections.start(connect);
    let mut window = Window::default();
    until("the desktop has the size of the pane", || {
        window.look(&screen);
        (window.size == [1000, 700] && window.shows_quarters()).then_some(())
    });
    let visitor = Visitor {
        is_silent: true,
        name: "RuneDesk".to_owned(),
        keyboard: keyboard::layout(),
        size: (1000, 700),
        scales: (Some(150), Some(100)),
        depth: 32,
    };
    assert_eq!(server.seen.lock().unwrap().visitors, [visitor]);
    let layouts = || server.seen.lock().unwrap().layouts.clone();

    // Someone drags the edge of the window.
    for width in [900, 860, 820] {
        screen.lock().want(layout(width, 700, 150));
        client.connections.send(connection, Input::Resized);
    }
    until("the desktop follows", || {
        window.look(&screen);
        (window.size == [820, 700] && window.shows_quarters()).then_some(())
    });
    assert_eq!(layouts().last(), Some(&(820, 700, 150)));
    assert!(!layouts().contains(&(860, 700, 150)), "only the last size counts");

    // Nothing changed, or only for a moment.
    let before = layouts().len();
    client.connections.send(connection, Input::Resized);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(layouts().len(), before);
}

#[test]
fn a_server_that_cannot_resize_is_bothered_once() {
    let (server, client, attempt) = open(Options { resizes: false, ..Options::default() });
    let sizes = || {
        let seen = server.seen.lock().unwrap();
        seen.visitors.iter().map(|visitor| visitor.size).collect::<Vec<_>>()
    };
    let resize = |width| {
        attempt.screen.lock().want(layout(width, 700, 100));
        client.send(&attempt, Input::Resized);
    };
    let mut window = Window::default();
    let locks = LockKeys { num: true, ..LockKeys::default() };
    client.send(&attempt, Input::Desktop(Signal::Locks(locks)));
    let copy = |text| client.send(&attempt, Input::Desktop(Signal::Copied(Some(text_clip(text)))));
    let offered = |expected: &[Said]| {
        until("it is offered", || (server.shares.clipboard.log() == expected).then_some(()));
    };
    let text = Said::Offered(vec![TEXT]);
    let mut offers = vec![Said::Capable, Said::Offered(vec![])];
    offered(&offers);
    copy("for both");
    offers.push(text.clone());
    offered(&offers);
    server.shares.clipboard.hesitate(Duration::from_millis(300));
    assert_eq!(attempt.screen.lock().fixed_scale(), None);
    // Nor can it draw everything larger.
    attempt.screen.lock().want(layout(1000, 700, 150));
    client.send(&attempt, Input::Resized);
    // The client gives the server eight seconds to say that it can.
    offers.extend([Said::Capable, text.clone()]);
    offered(&offers);
    // The new connection is not ready for this yet.
    copy("for the second");
    offers.push(text);
    offered(&offers);
    until("it connected again with the new size", || {
        window.look(&attempt.screen);
        (window.size == [1000, 700] && window.shows_quarters()).then_some(())
    });
    assert_eq!(sizes(), [(1280, 800), (1000, 700)]);
    assert_eq!(attempt.screen.lock().fixed_scale(), Some(100));

    resize(900);
    std::thread::sleep(Duration::from_secs(9));
    assert_eq!(sizes().len(), 2);
    did(&attempt, &client, [Operation::KeyPressed(Scancode::from_u16(0x1E))]);
    until("the session is still there", || {
        let input = &server.seen.lock().unwrap().input;
        // Each server hears which keys are on.
        let locks = input.iter().filter(|it| it.contains("NUM_LOCK")).count();
        (locks == 2 && input.last()? == "1E down").then_some(())
    });
}

fn text_clip(text: &str) -> Clip {
    Clip::Text(secret(text))
}

/// Waits until this is the last thing the client has said about the clipboards.
fn says(clipboard: &Clipboard, expected: &Said) {
    until("the client says it", || (clipboard.log().last()? == expected).then_some(()));
}

#[test]
fn text_that_is_copied_on_one_side_can_be_pasted_on_the_other() {
    let (server, mut client, session) = ready(Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    let copy = |text| client.send(&attempt, Input::Desktop(Signal::Copied(Some(text_clip(text)))));
    let pasted = |text: &str| {
        server.shares.clipboard.paste(TEXT);
        says(&server.shares.clipboard, &Said::Pasted(Some(text.to_owned())));
    };
    let offers = || {
        let log = server.shares.clipboard.log().into_iter();
        log.filter(|said| *said == Said::Offered(vec![TEXT])).count()
    };
    copy("one\nbúnker 東京");
    until("it is offered", || (offers() == 1).then_some(()));
    pasted("one\r\nbúnker 東京");
    copy("two");
    until("it is offered", || (offers() == 2).then_some(()));
    pasted("two");
    // There is nothing else to get.
    server.shares.clipboard.paste(PICTURE);
    says(&server.shares.clipboard, &Said::Pasted(None));

    let reports = || {
        let reports = client.reports_of(attempt.connection).into_iter();
        reports.filter(|report| *report == Progress::Copied).count()
    };
    let copied = || until("it arrives", || attempt.screen.lock().take_copied());
    // Something that is a picture too can be pasted into a terminal.
    server.shares.clipboard.copy("three\r\n🔑", &[PICTURE, TEXT]);
    assert_eq!(copied(), text_clip("three\r\n🔑"));
    let wanted = |said: &Said| matches!(said, Said::Wanted(_));
    assert_eq!(server.shares.clipboard.log().iter().filter(|said| wanted(said)).count(), 1);
    assert_eq!(reports(), 1);

    // The window is slower than the server.
    for text in ["four", "five", "six"] {
        server.shares.clipboard.copy(text, &[TEXT]);
    }
    until("all have arrived", || {
        server.shares.clipboard.paste(TEXT);
        let last = Said::Pasted(Some("six".to_owned()));
        server.shares.clipboard.log().contains(&last).then_some(())
    });
    assert_eq!(copied(), text_clip("six"));
    assert_eq!(reports(), 2);
}

#[test]
fn pictures_get_across_in_both_directions() {
    let (server, client, attempt) = open_with(|rdp| rdp.clipboard = Some(true));
    let clipboard = &server.shares.clipboard;
    // As large as a screen. Three zeros fill each row up to a multiple of four bytes.
    let size = [1919, 1080];
    let color = |at: usize| Color32::from_rgb((at % 251) as u8, (at % 241) as u8, 7);
    let picture = ColorImage::new(size, (0..size[0] * size[1]).map(color).collect());
    let clip = Clip::Picture(Arc::new(picture));
    client.send(&attempt, Input::Desktop(Signal::Copied(Some(clip.clone()))));
    says(clipboard, &Said::Offered(vec![PICTURE]));
    clipboard.paste(TEXT);
    says(clipboard, &Said::Pasted(None));
    clipboard.paste(PICTURE);
    let bytes = until("it arrives", || match clipboard.log().pop()? {
        Said::PastedPicture(bytes) => Some(bytes),
        _ => None,
    });
    assert_eq!(bytes.len(), 40 + (1919 * 3 + 3) * 1080);

    clipboard.copy_picture(b"no picture at all".to_vec());
    clipboard.copy_picture(bytes);
    let copied = until("it arrives", || attempt.screen.lock().take_copied());
    assert_eq!(copied, clip);
}

#[test]
fn text_that_is_gone_on_one_side_cannot_be_pasted_on_the_other() {
    let (server, client, attempt) = open_with(|rdp| rdp.clipboard = Some(true));
    let clipboard = &server.shares.clipboard;
    let copy = |text: Option<&str>| {
        client.send(&attempt, Input::Desktop(Signal::Copied(text.map(text_clip))));
    };
    copy(Some("a password"));
    says(clipboard, &Said::Offered(vec![TEXT]));
    copy(None);
    says(clipboard, &Said::Offered(vec![]));
    clipboard.paste(TEXT);
    says(clipboard, &Said::Pasted(None));

    // What somebody copied over there since then stays.
    copy(Some("one"));
    says(clipboard, &Said::Offered(vec![TEXT]));
    clipboard.copy("two", &[TEXT]);
    until("it arrives", || attempt.screen.lock().take_copied());
    let before = clipboard.log().len();
    copy(None);
    copy(Some("three"));
    says(clipboard, &Said::Offered(vec![TEXT]));
    assert_eq!(clipboard.log().len(), before + 1);
}

#[test]
fn a_session_can_keep_the_clipboards_apart() {
    let (server, mut client, _) = ready(Options::default());
    let mut fields = fields(server.address);
    fields.rdp.get_or_insert_default().clipboard = Some(false);
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    client.send(&attempt, Input::Desktop(Signal::Copied(Some(text_clip("only for here")))));
    server.shares.clipboard.copy("only for there", &[TEXT]);
    did(&attempt, &client, [Operation::KeyPressed(Scancode::from_u16(0x1E))]);
    until("the session goes on", || (!server.seen.lock().unwrap().input.is_empty()).then_some(()));
    assert_eq!(server.shares.clipboard.log(), []);
    let reports = client.reports_of(attempt.connection);
    assert!(!reports.contains(&Progress::Copied));
}

/// Opens a session that differs from others in what it shares.
fn open_with(change: impl FnOnce(&mut RdpOptions)) -> (Desktops, Client, Attempt) {
    let (server, mut client, _) = ready(Options::default());
    let mut fields = fields(server.address);
    change(fields.rdp.get_or_insert_default());
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    (server, client, attempt)
}

#[test]
fn sound_comes_out_here_if_the_session_says_so() {
    let (server, _client, _attempt) = open_with(|rdp| rdp.audio = Some(true));
    until("somebody listens", || server.shares.sound.heard().listens.then_some(()));
    server.shares.sound.play_silence();
    until("it was played", || (server.shares.sound.heard().pieces == 1).then_some(()));
    assert!(!server.seen.lock().unwrap().visitors[0].is_silent);
    assert_eq!(server.shares.folders.names(), [""; 0]);
}

#[test]
fn a_server_gets_nothing_that_the_session_does_not_mention() {
    // RuneDesk 0.1 shared every drive together with the clipboard.
    let (server, client, attempt) = open_with(|rdp| rdp.clipboard = Some(true));
    client.send(&attempt, Input::Desktop(Signal::Copied(Some(text_clip("one")))));
    says(&server.shares.clipboard, &Said::Offered(vec![TEXT]));
    assert!(server.seen.lock().unwrap().visitors[0].is_silent);
    assert_eq!(server.shares.sound.heard(), Heard::default());
    assert!(!server.shares.folders.is_open());
}

#[test]
fn a_server_can_use_the_shared_folder_and_nothing_beside_it() {
    let home = tempfile::tempdir().unwrap();
    let shared = home.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(home.path().join("secret.txt"), "not shared").unwrap();
    std::fs::write(shared.join("hello.txt"), "hello").unwrap();
    // Someone may type the path like this.
    let folder = format!("{}/", shared.display()).replace('\\', "/");
    let (server, _client, _attempt) = open_with(|rdp| rdp.shared_folder = Some(folder));
    let folders = &server.shares.folders;
    until("it is there", || (folders.names() == ["Shared"]).then_some(()));
    assert_eq!(folders.read("\\hello.txt").as_deref(), Ok(&b"hello"[..]));
    folders.write("\\from there.txt", b"written").unwrap();
    assert_eq!(std::fs::read(shared.join("from there.txt")).unwrap(), b"written");

    // Something here that leads elsewhere is of no use over there.
    link(home.path(), &shared.join("link"));
    assert_eq!(std::fs::read(shared.join("link").join("secret.txt")).unwrap(), b"not shared");
    let outside = ["\\..\\secret.txt", "\\..\\shared\\hello.txt", "\\link\\secret.txt"];
    for path in outside.into_iter().chain(["\\missing.txt"]) {
        assert!(folders.read(path).is_err(), "{path}");
    }
    assert!(folders.write("\\..\\new.txt", b"").is_err());
    assert!(folders.write("\\link\\new.txt", b"").is_err());
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 2);
    // A folder brings no sound.
    assert!(server.seen.lock().unwrap().visitors[0].is_silent);
    assert_eq!(server.shares.sound.heard(), Heard::default());
}

#[test]
fn a_shared_folder_can_be_a_link() {
    let home = tempfile::tempdir().unwrap();
    let real = home.path().join("real");
    std::fs::create_dir_all(real.join("inside")).unwrap();
    std::fs::write(real.join("inside").join("hello.txt"), "hello").unwrap();
    link(&real, &home.path().join("link"));
    let folder = home.path().join("link").join("inside").display().to_string();
    let (server, _client, _attempt) = open_with(|rdp| rdp.shared_folder = Some(folder));
    let folders = &server.shares.folders;
    until("it is there", || (folders.names() == ["Shared"]).then_some(()));
    assert_eq!(folders.read("\\hello.txt").as_deref(), Ok(&b"hello"[..]));
    folders.write("\\from there.txt", b"written").unwrap();
    assert_eq!(std::fs::read(real.join("inside").join("from there.txt")).unwrap(), b"written");
}

#[test]
fn a_large_file_gets_into_the_shared_folder_and_back_in_one_go() {
    let shared = tempfile::tempdir().unwrap();
    let folder = shared.path().display().to_string();
    let (server, _client, _attempt) = open_with(|rdp| rdp.shared_folder = Some(folder));
    let folders = &server.shares.folders;
    until("it is there", || (folders.names() == ["Shared"]).then_some(()));
    let large = (0..5_000_000_u32).map(|at| (at % 251) as u8).collect::<Vec<_>>();
    folders.write("\\large.bin", &large).unwrap();
    assert!(std::fs::read(shared.path().join("large.bin")).unwrap() == large);
    assert!(folders.read("\\large.bin").unwrap() == large);
}

/// Makes one folder show up in another place too.
fn link(folder: &std::path::Path, place: &std::path::Path) {
    #[cfg(windows)]
    {
        // Unlike a symbolic link, everybody may make a junction.
        let mut command = std::process::Command::new("cmd");
        let output = command.args(["/C", "mklink", "/J"]).arg(place).arg(folder).output();
        assert!(output.unwrap().status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder, place).unwrap();
}

#[test]
fn a_session_with_a_folder_that_is_gone_says_so() {
    let (server, mut client, _) = ready(Options::default());
    let mut fields = fields(server.address);
    let gone = tempfile::tempdir().unwrap().path().display().to_string();
    fields.rdp.get_or_insert_default().shared_folder = Some(gone.clone());
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with(&format!("RuneDesk cannot share the folder {gone}.")), "{reason}");
    assert_eq!(server.seen.lock().unwrap().visitors, []);
}

/// Runs one attempt on a clock the test can move. `during` gets what it reports.
fn on_a_movable_clock(
    client: &mut Client,
    session: &SessionId,
    during: impl AsyncFnOnce(UnboundedReceiver<Progress>, UnboundedSender<Input>),
) {
    let desk = client.desk.clone();
    let run = |connect, inbox, reports: UnboundedSender<Progress>| {
        rdp::run(connect, inbox, desk, 0, move |progress| drop(reports.send(progress)))
    };
    client.on_a_movable_clock(session, run, during);
}

#[test]
fn a_server_that_says_nothing_is_given_up_after_twenty_five_seconds() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = Client::new();
    let fields = fields(silent.local_addr().unwrap());
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    on_a_movable_clock(&mut client, &session, async |mut reports, _input| {
        // The clock now jumps to the next deadline whenever nothing happens.
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let Some(Progress::Failed(reason)) = reports.recv().await else { panic!() };
        assert!(reason.contains("did not get ready within 25 seconds"), "{reason}");
        assert_eq!(started.elapsed().as_secs(), 25);
    });
}

#[test]
fn a_session_without_a_picture_is_a_failure() {
    let (server, mut client, session) = ready(Options { paints: false, ..Options::default() });
    on_a_movable_clock(&mut client, &session, async |mut reports, _input| {
        while server.seen.lock().unwrap().visitors.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::pause();
        let Some(Progress::Failed(reason)) = reports.recv().await else { panic!() };
        assert!(reason.contains("did not get ready within 25 seconds"), "{reason}");
    });
}

#[test]
fn time_to_think_does_not_count_against_the_server() {
    let server = Desktops::start(Options::default());
    let mut client = Client::new();
    let session = client.save(fields(server.address), SecretChange::Keep);
    on_a_movable_clock(&mut client, &session, async |mut reports, input| {
        let think = async || {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(60)).await;
            tokio::time::resume();
        };
        assert!(matches!(reports.recv().await, Some(Progress::Asked(Question::Secret(_)))));
        think().await;
        let values = vec![secret(PASSWORD)];
        input.send(Input::Secret(SecretAnswer::Given { values, remember: false })).unwrap();
        assert!(matches!(reports.recv().await, Some(Progress::Asked(Question::Trust(_)))));
        think().await;
        input.send(Input::Trust(true)).unwrap();
        assert_eq!(reports.recv().await, Some(Progress::Opened));
    });
}

fn did(attempt: &Attempt, client: &Client, operations: impl Into<Vec<Operation>>) {
    client.send(attempt, Input::Desktop(Signal::Do(operations.into())));
}

#[test]
fn keys_and_the_mouse_arrive_in_order() {
    let (server, client, attempt) = open(Options::default());
    let key = Scancode::from_u16;
    client.send(
        &attempt,
        Input::Desktop(Signal::Locks(LockKeys { num: true, caps: true, scroll: false })),
    );
    let turn = |is_vertical, rotation_units| {
        Operation::WheelRotations(WheelRotations { is_vertical, rotation_units })
    };
    did(
        &attempt,
        &client,
        [
            Operation::MouseMove(MousePosition { x: 12, y: 34 }),
            Operation::MouseButtonPressed(MouseButton::Left),
            Operation::MouseMove(MousePosition { x: 639, y: 479 }),
            Operation::MouseButtonReleased(MouseButton::Left),
            turn(true, -120),
            turn(false, 120),
            Operation::KeyPressed(key(0x1E)),
            // Held down.
            Operation::KeyPressed(key(0x1E)),
            Operation::KeyReleased(key(0x1E)),
            Operation::KeyPressed(key(PAUSE)),
            Operation::KeyReleased(key(PAUSE)),
            Operation::KeyPressed(key(0xE04B)),
        ],
    );
    client.send(&attempt, Input::Desktop(Signal::Release));
    let expected = [
        "Synchronize(SynchronizeFlags(NUM_LOCK | CAPS_LOCK))",
        "at 12,34",
        "Left down at 12,34",
        "at 639,479",
        "Left up at 639,479",
        "wheel -120",
        "tilt 120",
        "1E down",
        "1E down",
        "1E up",
        "E1 1D down",
        "45 down",
        "E1 1D up",
        "45 up",
        "E0 4B down",
        "E0 4B up",
    ];
    let input = || server.seen.lock().unwrap().input.clone();
    until("everything arrived", || (input().len() >= expected.len()).then_some(()));
    assert_eq!(input(), expected);
}

#[test]
fn leaving_with_alt_or_the_windows_key_down_opens_no_menu() {
    let (server, client, attempt) = open(Options::default());
    for scancode in [0x38, 0xE05B] {
        server.seen.lock().unwrap().input.clear();
        did(&attempt, &client, [Operation::KeyPressed(Scancode::from_u16(scancode))]);
        client.send(&attempt, Input::Desktop(Signal::Release));
        let key = if scancode == 0x38 { "38" } else { "E0 5B" };
        // The other key makes it look like a shortcut.
        let expected = [&format!("{key} down"), "1D down", "1D up", &format!("{key} up")];
        let input = || server.seen.lock().unwrap().input.clone();
        until("everything went up", || (input().len() >= expected.len()).then_some(()));
        assert_eq!(input(), expected);
    }
}

#[test]
fn a_lot_of_input_loses_nothing() {
    let (server, client, attempt) = open(Options::default());
    for _ in 0..500 {
        for operation in [Operation::KeyPressed, Operation::KeyReleased] {
            did(&attempt, &client, [operation(Scancode::from_u16(0x1E))]);
        }
    }
    let count = || server.seen.lock().unwrap().input.len();
    until("every key arrived", || (count() == 1000).then_some(()));
}

#[test]
fn a_server_says_why_a_session_is_over() {
    let (server, mut client, mut attempt) = open(Options::default());
    let goodbyes = [
        (ProtocolIndependentCode::LogoffByUser, "The account was signed out."),
        (
            ProtocolIndependentCode::DisconnectedByOtherconnection,
            "Someone connected to this session from elsewhere.",
        ),
    ];
    for (code, reason) in goodbyes {
        server.say_goodbye(ErrorInfo::ProtocolIndependentCode(code));
        assert_eq!(ended(&client, &mut attempt).as_deref(), Some(reason));
        assert_eq!(attempt.screen.lock().size(), None, "the old picture is gone");
        attempt = client.retry(attempt);
        client.opened(&mut attempt);
    }
}

/// Waits for the end and skips what was drawn before.
fn ended(client: &Client, attempt: &mut Attempt) -> Option<String> {
    loop {
        match client.next(attempt) {
            Progress::Drawn => {}
            Progress::Ended(reason) => return reason,
            other => panic!("expected the end, not {other:?}"),
        }
    }
}

#[test]
fn a_cut_cable_ends_the_session_and_another_try_works() {
    let (server, mut client, _) = ready(Options::default());
    let cable = Cable::to(server.address);
    client.ask(trusted(cable.address, &server.certificate));
    let session = client.save(fields(cable.address), SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    cable.cut();
    let reason = ended(&client, &mut attempt).expect("nobody wanted that");
    assert!(reason.contains("connection was"), "{reason}");
    assert_eq!(attempt.screen.lock().size(), None, "nobody should take it for alive");

    let old = attempt.connection;
    attempt = client.retry(attempt);
    client.opened(&mut attempt);
    assert!(Window::default().look(&attempt.screen).is_some());
    let last = client.reports_of(old).pop();
    assert!(matches!(last, Some(Progress::Ended(_))), "nothing comes after the end");
}

#[test]
fn a_garbled_start_gets_one_more_try() {
    let (server, mut client, _) = ready(Options::default());
    let mut connect = |garbled| {
        let cable = Cable::damaging(server.address, garbled);
        client.ask(trusted(cable.address, &server.certificate));
        let password = SecretChange::Set(secret(PASSWORD));
        let session = client.save(fields(cable.address), password);
        let mut attempt = client.connect(&session);
        match client.next(&mut attempt) {
            Progress::Opened => None,
            Progress::Failed(reason) => Some(reason),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(connect(1), None);
    let reason = connect(2).expect("both were garbled");
    assert!(reason.starts_with("Could not reach 127.0.0.1:"), "{reason}");
}

#[test]
fn closing_a_desktop_says_goodbye_and_nothing_else() {
    let (_server, mut client, attempt) = open(Options::default());
    let before = client.reports_of(attempt.connection).len();
    let started = Instant::now();
    client.connections.close(attempt.connection);
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    let after = client.reports_of(attempt.connection).split_off(before);
    assert!(after.iter().all(|report| *report == Progress::Drawn), "{after:?}");
}

#[test]
fn quitting_ends_a_desktop() {
    let (_server, client, _attempt) = open(Options::default());
    let Client { connections, runtime, desk, .. } = client;
    drop((connections, desk));
    let metrics = runtime.metrics();
    until("every task has ended", || (metrics.num_alive_tasks() == 0).then_some(()));
}

#[test]
fn a_desktop_can_be_closed_while_it_connects() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = Client::new();
    let address = silent.local_addr().unwrap();
    let session = client.save(fields(address), SecretChange::Set(secret(PASSWORD)));
    let attempt = client.connect(&session);
    let _connected = silent.accept().unwrap();
    let started = Instant::now();
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(client.reports_of(attempt.connection), []);
}

#[test]
fn an_address_without_a_server_is_named_in_the_reason() {
    let address = ([127, 0, 0, 1], free_port()).into();
    let mut client = Client::new();
    let session = client.save(fields(address), SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    assert!(reason.contains(&address.to_string()), "{reason}");
    assert!(reason.contains("nothing accepts connections there"), "{reason}");
}
