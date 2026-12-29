//! A remote desktop on a real Windows. It types commands there, so that has to be a disposable
//! machine with an account for tests, and an English keyboard:
//!
//! ```sh
//! RUNEDESK_WINDOWS=127.0.0.1:3389 RUNEDESK_WINDOWS_USER=remote \
//!     RUNEDESK_WINDOWS_PASSWORD_FILE=<file> \
//!     cargo test --test real_windows -- --ignored --test-threads 1
//! ```
//!
//! With `RUNEDESK_JUMP_HOST=user@host:port` and `RUNEDESK_JUMP_HOST_KEY=<file>`, all of it goes
//! through an SSH server. `RUNEDESK_WINDOWS` is then the address that this server knows.

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::{Attempt, Client, secret, until};
use egui::{Color32, ColorImage};
use runedesk::librarian::{Request, SecretChange};
use runedesk::model::{AuthMethod, Protocol, RdpOptions, SessionDraft, SessionFields, SshOptions};
use runedesk::rdp::{MousePosition, Operation, Scancode, Signal};
use runedesk::runtime::{Input, Progress};
use runedesk::screen::{Change, Clip, Layout, ScreenSize};
use runedesk::workspace::HostKeyOffer;

/// Windows prepares an account at its first sign-in, which can take minutes.
const SIGN_IN: Duration = Duration::from_secs(240);
const ENTER: u16 = 0x1C;

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn password() -> String {
    let file = variable("RUNEDESK_WINDOWS_PASSWORD_FILE");
    std::fs::read_to_string(file).unwrap().trim().to_owned()
}

fn fields(change: impl FnOnce(&mut RdpOptions)) -> SessionFields {
    let address = variable("RUNEDESK_WINDOWS");
    let (host, port) = address.rsplit_once(':').unwrap();
    let mut draft = SessionDraft::new();
    draft.set_protocol(Protocol::Rdp);
    let mut fields = draft.fields;
    fields.name = "windows".to_owned();
    fields.host = host.to_owned();
    fields.port = port.parse().unwrap();
    fields.username = Some(variable("RUNEDESK_WINDOWS_USER"));
    change(fields.rdp.get_or_insert_default());
    fields
}

/// The SSH server to go through, if there is one.
fn jump_host() -> Option<SessionFields> {
    let address = std::env::var("RUNEDESK_JUMP_HOST").ok()?;
    let mut fields = SessionFields::from_address(&address).unwrap();
    fields.auth_method = AuthMethod::Key;
    let key_path = Some(variable("RUNEDESK_JUMP_HOST_KEY"));
    fields.ssh = Some(SshOptions { key_path, ..SshOptions::default() });
    Some(fields)
}

/// Trusts every computer on the way. Returns what it said about the last one.
fn connect(mut fields: SessionFields, password: &str) -> (Client, Attempt, HostKeyOffer) {
    let mut client = Client::new();
    fields.through = jump_host().map(|fields| client.save(fields, SecretChange::Keep));
    let is_behind = fields.through.is_some();
    let session = client.save(fields, SecretChange::Set(secret(password)));
    let mut attempt = client.connect(&session);
    if is_behind {
        client.offer(&mut attempt);
        client.send(&attempt, Input::Trust(true));
    }
    let offer = client.offer(&mut attempt);
    client.send(&attempt, Input::Trust(true));
    (client, attempt, offer)
}

/// A desktop that somebody is signed in to.
struct Desktop {
    client: Client,
    attempt: Attempt,
    questions: Cell<u32>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.shot(std::thread::current().name().unwrap_or("test"));
    }
}

impl Desktop {
    /// Trusts the computer on the way, and waits until it does what it is told.
    fn open(change: impl FnOnce(&mut RdpOptions)) -> Self {
        let (mut client, mut attempt, offer) = connect(fields(change), &password());
        client.ask(Request::TrustHost(offer.key));
        client.opened(&mut attempt);
        let desktop = Self { client, attempt, questions: Cell::default() };
        desktop.wait_for_sign_in();
        desktop
    }

    fn wait_for_sign_in(&self) {
        let started = Instant::now();
        loop {
            self.run("cmd /c echo here|clip");
            std::thread::sleep(Duration::from_secs(4));
            let copied = self.attempt.screen.lock().take_copied();
            if matches!(copied, Some(Clip::Text(text)) if text.expose().trim() == "here") {
                break;
            }
            assert!(started.elapsed() < SIGN_IN, "Windows never did what it was told");
        }
        self.run("powershell -nop -sta");
        std::thread::sleep(Duration::from_secs(4));
        self.types_line("Add-Type -A System.Windows.Forms,System.Drawing");
        assert_eq!(self.answers("'ready'"), "ready");
    }

    fn does(&self, operations: impl Into<Vec<Operation>>) {
        self.client.send(&self.attempt, Input::Desktop(Signal::Do(operations.into())));
    }

    fn presses(&self, codes: &[u16]) {
        let keys = || codes.iter().copied().map(Scancode::from_u16);
        self.does(keys().map(Operation::KeyPressed).collect::<Vec<_>>());
        self.does(keys().rev().map(Operation::KeyReleased).collect::<Vec<_>>());
    }

    /// Characters, whatever the keyboard over there is. Windows remembers 50 of them until a
    /// program takes them. RuneDesk itself sends keys, which have no such limit.
    fn types(&self, text: &str) {
        for character in text.chars() {
            self.does([
                Operation::UnicodeKeyPressed(character),
                Operation::UnicodeKeyReleased(character),
            ]);
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Opens a program with the Windows key and R, as a person would.
    fn run(&self, command: &str) {
        const ESCAPE: u16 = 0x01;
        const WINDOWS: u16 = 0xE05B;
        const R: u16 = 0x13;
        self.presses(&[ESCAPE]);
        self.presses(&[WINDOWS, R]);
        std::thread::sleep(Duration::from_millis(1500));
        self.types(command);
        self.presses(&[ENTER]);
    }

    /// Types a line into the PowerShell that is open over there.
    fn types_line(&self, line: &str) {
        self.types(line);
        self.presses(&[ENTER]);
    }

    /// What a line of PowerShell says over there.
    fn answers(&self, line: &str) -> String {
        // Windows sometimes sends the same text twice, so each one says what it answers.
        let start = format!("{}: ", self.questions.replace(self.questions.get() + 1));
        self.types_line(&format!("Set-Clipboard \"{start}$({line})\""));
        until("Windows answers", || match self.attempt.screen.lock().take_copied()? {
            Clip::Text(text) => text.expose().strip_prefix(&start).map(str::to_owned),
            Clip::Picture(_) => None,
        })
    }

    fn copied_picture(&self) -> Arc<ColorImage> {
        until("a picture is copied", || match self.attempt.screen.lock().take_copied()? {
            Clip::Picture(picture) => Some(picture),
            Clip::Text(_) => None,
        })
    }

    fn copies(&self, clip: Clip) {
        self.client.send(&self.attempt, Input::Desktop(Signal::Copied(Some(clip))));
    }

    /// The size of the last picture and how many colors it has.
    fn picture(&self) -> ([usize; 2], usize) {
        until("there is a picture", || {
            let mut screen = self.attempt.screen.lock();
            screen.show_again();
            let Some(Change::All(image)) = screen.take_change() else { return None };
            let mut colors = image.pixels().to_vec();
            colors.sort_unstable_by_key(Color32::to_array);
            colors.dedup();
            Some((image.resolution(), colors.len()))
        })
    }

    /// For somebody who wonders why a test fails.
    fn shot(&self, name: &str) {
        let Ok(folder) = std::env::var("SHOTS") else { return };
        let mut screen = self.attempt.screen.lock();
        screen.show_again();
        let Some(Change::All(image)) = screen.take_change() else { return };
        let [width, height] = image.resolution();
        let mut bytes = format!("P6 {width} {height} 255\n").into_bytes();
        bytes.extend(image.pixels().iter().flat_map(|pixel| pixel.to_array()[..3].to_vec()));
        std::fs::write(format!("{folder}/{name}.ppm"), bytes).unwrap();
    }

    fn ended(mut self) -> Option<String> {
        loop {
            if let Progress::Ended(reason) = self.client.next(&mut self.attempt) {
                return reason;
            }
        }
    }
}

#[test]
#[ignore = "needs a Windows for tests"]
fn windows_shows_its_desktop_and_takes_keys_and_the_mouse() {
    let desktop = Desktop::open(|_| {});
    let (size, colors) = desktop.picture();
    assert_eq!(size, [1280, 800]);
    assert!(colors > 50, "only {colors} colors");
    assert_eq!(desktop.answers("'b\u{fa}nker '+[int][char]'\u{6771}'"), "b\u{fa}nker 26481");
    // Not onto the window that takes the keys.
    let position = MousePosition { x: 1271, y: 23 };
    desktop.does([Operation::MouseMove(position)]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(desktop.answers("[Windows.Forms.Cursor]::Position"), "{X=1271,Y=23}");
}

#[test]
#[ignore = "needs a Windows for tests"]
fn windows_shares_the_clipboard_in_both_directions() {
    let desktop = Desktop::open(|_| {});
    desktop.copies(Clip::Text(secret("one\nb\u{fa}nker \u{6771}\u{4eac} \u{1f511}")));
    std::thread::sleep(Duration::from_secs(1));
    let answer = desktop.answers("(Get-Clipboard -Raw).Replace([string][char]10,'|')+'!'");
    assert_eq!(answer, "one\r|b\u{fa}nker \u{6771}\u{4eac} \u{1f511}!");

    let size = [301, 200];
    let color = |at: usize| Color32::from_rgb((at % 251) as u8, (at % 241) as u8, 7);
    let picture = Arc::new(ColorImage::new(size, (0..size[0] * size[1]).map(color).collect()));
    desktop.copies(Clip::Picture(picture.clone()));
    std::thread::sleep(Duration::from_secs(1));
    desktop.types_line("$c=[Windows.Forms.Clipboard];$i=$c::GetImage()");
    assert_eq!(desktop.answers("$i.Size"), "{Width=301, Height=200}");
    desktop.types_line("$c::SetImage($i)");
    let back = desktop.copied_picture();
    assert_eq!(back.resolution(), size);
    assert_eq!(back.pixels(), picture.pixels());
}

#[test]
#[ignore = "needs a Windows for tests"]
fn windows_uses_the_shared_folder() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("hello.txt"), "hello").unwrap();
    let path = folder.path().to_str().unwrap().to_owned();
    let desktop = Desktop::open(|rdp| rdp.shared_folder = Some(path));
    desktop.types_line("cd \\\\tsclient\\Shared");
    assert_eq!(
        desktop.answers("ls -n; cat hello.txt; Test-Path \\\\tsclient\\C"),
        "hello.txt hello False"
    );
    // Windows sends all of it as one message.
    desktop.types_line("$f='\\\\tsclient\\Shared\\new file.bin'");
    desktop.types_line("$b=New-Object byte[] 20000000;(New-Object Random 7).NextBytes($b)");
    desktop.types_line("[IO.File]::WriteAllBytes($f,$b)");
    desktop.types_line("$h=[Security.Cryptography.SHA256]::Create()");
    desktop.types_line("function sum($b){[BitConverter]::ToString($h.ComputeHash($b))}");
    let sums = desktop.answers("sum $b;sum ([IO.File]::ReadAllBytes($f))");
    let here = std::fs::read(folder.path().join("new file.bin")).unwrap();
    assert_eq!(here.len(), 20_000_000);
    let sum = ring::digest::digest(&ring::digest::SHA256, &here);
    let sum = sum.as_ref().iter().map(|it| format!("{it:02X}")).collect::<Vec<_>>().join("-");
    assert_eq!(sums, format!("{sum} {sum}"));
    desktop.types_line("ren 'new file.bin' old.bin;del hello.txt;mkdir more");
    assert_eq!(desktop.answers("ls -n"), "more old.bin");
}

#[test]
#[ignore = "needs a Windows for tests"]
fn windows_follows_the_size_of_the_pane() {
    let desktop = Desktop::open(|_| {});
    for (width, height, scale) in [(1000, 700, 100), (1600, 900, 150), (1280, 800, 100)] {
        let layout = Layout { size: ScreenSize { width, height }, scale };
        desktop.attempt.screen.lock().want(layout);
        desktop.client.send(&desktop.attempt, Input::Resized);
        let size = [usize::from(width), usize::from(height)];
        until("the desktop has the new size", || (desktop.picture().0 == size).then_some(()));
        // It takes a moment until Windows says so itself.
        until("Windows knows the new size", || {
            let widths =
                desktop.answers("(gwmi Win32_VideoController).CurrentHorizontalResolution");
            widths.contains(&width.to_string()).then_some(())
        });
    }
    assert_eq!(desktop.attempt.screen.lock().fixed_scale(), None, "it can change the scale");
}

#[test]
#[ignore = "needs a Windows for tests"]
fn windows_asks_again_after_a_wrong_password_and_says_when_it_is_over() {
    let (client, mut attempt, _) = connect(fields(|_| {}), "not this one");
    let request = client.request(&mut attempt);
    let refused = "The server did not accept that name and password.";
    assert_eq!(request.problem.as_deref(), Some(refused));
    client.give(&attempt, &[&password()], true);
    client.opened(&mut attempt);
    let desktop = Desktop { client, attempt, questions: Cell::default() };
    desktop.wait_for_sign_in();
    desktop.types_line("logoff");
    assert_eq!(desktop.ended().as_deref(), Some("The account was signed out."));
}

#[test]
#[ignore = "needs a Windows for tests"]
fn windows_gets_every_key_in_order() {
    let desktop = Desktop::open(|_| {});
    // From A to L on the keyboard, a space after each round.
    let codes = [0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x39];
    let keys = codes.map(Scancode::from_u16);
    desktop.types("$t=read-host");
    desktop.presses(&[ENTER]);
    std::thread::sleep(Duration::from_secs(1));
    for _ in 0..90 {
        desktop.does(
            keys.map(|key| [Operation::KeyPressed(key), Operation::KeyReleased(key)]).concat(),
        );
        // Windows drops keys that wait for too long.
        std::thread::sleep(Duration::from_millis(50));
    }
    desktop.presses(&[ENTER]);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(desktop.answers("$t").trim_end(), "asdfghjkl ".repeat(90).trim_end());
}
