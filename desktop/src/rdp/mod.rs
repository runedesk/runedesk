//! One remote desktop session, from finding the server to the goodbye.

mod clipboard;
mod config;
mod devices;
mod engine;
mod failure;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod folder;
// Phones share no folder, which half of this is for.
#[cfg_attr(any(target_os = "android", target_os = "ios"), expect(dead_code))]
mod limited;
mod picture;
#[cfg_attr(any(target_os = "android", target_os = "ios"), expect(dead_code))]
mod pieces;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use egui::ColorImage;
use ironrdp_client::rdp::{DesktopUpdate, RdpInputEvent, RdpOutputEvent};
use ironrdp_graphics::pointer::DecodedPointer;
use ironrdp_input::{Database, synchronize_event};
pub use ironrdp_input::{MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
use smallvec::SmallVec;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::attempt::{Asking, Attempt, Candidate, Outcome, Stop};
use crate::dial;
use crate::librarian::Desk;
use crate::model::TrustedKey;
use crate::platform::keyboard::{LockKeys, PAUSE};
use crate::platform::security_key::Sign;
use crate::runtime::{Connect, Input, Progress, SignIn};
use crate::screen::{Clip, DoesNotFit, Layout, Pointer, Region, ScreenSize, SharedScreen};
use crate::ssh::{Relay, Route};
use crate::store::HostTrust;
use crate::trust::{self, CERTIFICATE};
use crate::workspace::{Question, SecretKind};
use config::{Account, Gate, Place, config};
use engine::Engine;
use failure::Failure;

/// How long the server may take until its desktop is there. Time spent waiting
/// for a person does not count.
const READY_WITHIN: Duration = Duration::from_secs(25);
/// How long the client may take to hang up.
const GOODBYE: Duration = Duration::from_secs(2);
/// How long the window may take to say how large the pane is. One that is minimized
/// never does.
const MEASURED: Duration = Duration::from_millis(500);
/// A window that is being resized has many sizes. The last one counts.
const SETTLED: Duration = Duration::from_millis(250);
/// Movements of the mouse are left out while more input than this waits for the
/// server.
const INPUT_WAITING: usize = 256;

/// What people do on a remote desktop.
#[derive(Debug)]
pub enum Signal {
    /// Which keys that stay on are on here. Sent whenever the desktop gets the
    /// keyboard, so that both computers agree.
    Locks(LockKeys),
    /// What somebody here can paste over there from now on, if there is anything.
    Copied(Option<Clip>),
    /// Keys, buttons and the wheel, in order. A click comes with its place.
    Do(Vec<Operation>),
    /// The keyboard and the mouse belong to something else now. Nothing may stay
    /// pressed over there.
    Release,
}

/// Runs one session until it ends or its input closes. `keyboard` is the layout of
/// the keyboard here, as Windows numbers them.
pub async fn run(
    connect: Connect,
    inbox: UnboundedReceiver<Input>,
    desk: Desk,
    sign: Sign,
    keyboard: u32,
    report: impl Fn(Progress) + Send + Sync + 'static,
) {
    let mut attempt = Attempt::new(connect, inbox, desk, Arc::new(report), READY_WITHIN);
    let mut route = Route::default();
    if let Err(stop) = attempt.travel(&mut route, &sign).await {
        route.stopped(&attempt, stop).await;
    } else {
        serve(&mut attempt, &mut route, keyboard).await;
    }
    route.goodbye().await;
}

/// Shows the desktop at the end of the route, and says how the session ended.
async fn serve(attempt: &mut Attempt, route: &mut Route, keyboard: u32) {
    let over = match route.last() {
        None => show(attempt, None, keyboard).await,
        Some(jump_host) => {
            let fields = &attempt.connect.target.session.fields;
            match Relay::open(jump_host, fields.host.clone(), fields.port).await {
                Ok(relay) => tokio::select! {
                    over = show(attempt, Some(&relay), keyboard) => over,
                    never = relay.run() => match never {},
                },
                Err(error) => {
                    let reason = dial::reason(&error);
                    Err(Stop::Failed(format!("RuneDesk could not open a port for it: {reason}")))
                }
            }
        }
    };
    match over {
        Ok(Over { reason, engine }) => {
            let reason = match reason {
                Some(reason) => Some(route.broken(attempt).await.unwrap_or(reason)),
                None => None,
            };
            (attempt.report)(Progress::Ended(reason));
            let _ = timeout(GOODBYE, engine.finished()).await;
        }
        Err(stop) => route.stopped(attempt, stop).await,
    }
}

/// A session that was open and is over.
struct Over {
    /// Absent if somebody wanted it.
    reason: Option<String>,
    engine: Engine,
}

/// Shows the desktop until the session is over. If the tab closed first, the goodbye is
/// said as well.
async fn show(attempt: &mut Attempt, relay: Option<&Relay<'_>>, keyboard: u32) -> Outcome<Over> {
    let Desktop { mut engine, password, layout } = reach(attempt, relay, keyboard).await?;
    (attempt.report)(Progress::Opened);
    let end = stay(attempt, &mut engine, password, layout).await;
    // Nobody should take the last picture for a desktop that still answers.
    attempt.connect.screen.lock().clear();
    let reason = match end {
        End::Closed => {
            let _ = timeout(GOODBYE, engine.finished()).await;
            return Err(Stop::Closed);
        }
        End::Unreachable(reason) => Some(why_not(relay, reason)),
        End::Over(reason) => reason,
    };
    Ok(Over { reason, engine })
}

/// Why the client could not connect. It does not hear what the jump host said.
fn why_not(relay: Option<&Relay<'_>>, reason: String) -> String {
    relay.and_then(Relay::problem).unwrap_or(reason)
}

/// A session with a picture on the screen.
struct Desktop {
    engine: Engine,
    /// Absent once it is certain that the server has accepted it.
    password: Option<Candidate>,
    layout: Layout,
}

/// How a session that was open is over.
enum End {
    /// The tab closed first.
    Closed,
    /// The client had to connect again and could not.
    Unreachable(String),
    /// With the reason, if nobody wanted it.
    Over(Option<String>),
}

/// Connects until there is a picture, and asks for what is missing.
async fn reach(
    attempt: &mut Attempt,
    relay: Option<&Relay<'_>>,
    keyboard: u32,
) -> Outcome<Desktop> {
    let fields = attempt.connect.target.session.fields.clone();
    let account =
        Account::of(&fields).ok_or_else(|| Stop::because("Add a username before connecting."))?;
    let SignIn::Password { saved, credential } = attempt.connect.target.sign_in.clone() else {
        return Err(Stop::because("A remote desktop needs a password, not a key."));
    };
    let mut asking = Asking::new(saved, SecretKind::Password { credential });
    let mut gate = Gate::default();
    for record in &attempt.connect.target.known_hosts {
        if let HostTrust::Trusted { public_key } = &record.trust
            && record.algorithm == CERTIFICATE
            && let Ok(certificate) = STANDARD.decode(public_key)
        {
            gate.trust(certificate);
        }
    }
    // Before anything is sent, so nobody watches a connection wait for them.
    let mut password = attempt.next(&mut asking).await?;
    measured(attempt).await?;
    let mut was_garbled = false;
    loop {
        let layout = wanted(attempt);
        let secret = &password.value;
        let place = Place { address: &attempt.address, relay: relay.map(|relay| relay.address) };
        let config = config(place, &fields, &account, secret, layout, keyboard, &gate);
        let (report, screen) = (attempt.report.clone(), attempt.connect.screen.clone());
        let copied = move |clip| {
            if screen.lock().copy(clip) {
                report(Progress::Copied);
            }
        };
        let engine = Engine::start(config.map_err(Stop::Failed)?, copied);
        let mut engine = engine.map_err(|error| Stop::Failed(error.to_string()))?;
        let screen = attempt.connect.screen.clone();
        let address = attempt.address.clone();
        let failure = match attempt.server(ready(&mut engine, &screen, &address)).await? {
            Ok(signed_in) => {
                let mut password = Some(password);
                if signed_in {
                    attempt.save(password.take());
                }
                return Ok(Desktop { engine, password, layout });
            }
            Err(failure) => failure,
        };
        // The next one starts when this one has let go of the server.
        attempt.server(timeout(GOODBYE, engine.finished())).await?.ok();
        match (gate.held(), failure) {
            (Some(certificate), _) => {
                review(attempt, &certificate).await?;
                gate.trust(certificate);
            }
            (None, Failure::Password(problem)) => {
                asking.refused(problem);
                password = attempt.next(&mut asking).await?;
            }
            // About one time in a hundred, Windows Server 2025 mixes up the order of two
            // messages while it starts a session.
            (None, Failure::Garbled(_)) if !was_garbled => was_garbled = true,
            (None, Failure::Garbled(reason) | Failure::Other(reason)) => {
                return Err(Stop::Failed(why_not(relay, reason)));
            }
        }
    }
}

/// Waits until the window has drawn the pane for the first time, so the desktop
/// does not start with a size it has to change at once.
async fn measured(attempt: &mut Attempt) -> Outcome<()> {
    let deadline = Instant::now() + MEASURED;
    while attempt.connect.screen.lock().wanted().is_none() {
        // The window says so when it knows.
        match timeout_at(deadline, attempt.inbox.recv()).await {
            Ok(Some(_)) => {}
            Ok(None) => return Err(Stop::Closed),
            Err(_) => break,
        }
    }
    Ok(())
}

/// The size of the pane, or the one that the profile asks for.
fn wanted(attempt: &Attempt) -> Layout {
    let pane = attempt.connect.screen.lock().wanted().unwrap_or_default();
    let fields = &attempt.connect.target.session.fields;
    let fixed = fields.rdp.as_ref().and_then(|rdp| ScreenSize::parse(rdp.screen.as_deref()?));
    Layout { size: fixed.unwrap_or(pane.size), ..pane }
}

/// What an event of the client means for the session.
enum News {
    Nothing,
    Picture,
    Pointer,
    /// Only now it is certain that the password was right. Some servers show a
    /// picture first and ask later.
    SignedIn,
    /// Also when the client has connected again by itself.
    Connected,
    /// The server cannot change the size of its desktop. The client connects again
    /// instead.
    CannotResize,
    Failed(Failure),
    /// With the reason, if nobody wanted it.
    Over(Option<String>),
}

/// Waits for the next event, and shows what there is to show.
async fn news(engine: &mut Engine, screen: &SharedScreen, address: &str) -> News {
    let Some(event) = engine.events.recv().await else {
        return News::Over(Some(LOST.to_owned()));
    };
    let pointer = match event {
        RdpOutputEvent::DesktopUpdate(update) => {
            return match draw(screen, update) {
                Ok(()) => News::Picture,
                Err(error) => News::Over(Some(error.to_string())),
            };
        }
        RdpOutputEvent::PointerDefault => Pointer::Default,
        RdpOutputEvent::PointerHidden => Pointer::Hidden,
        RdpOutputEvent::PointerBitmap(pointer) => picture_of(&pointer),
        RdpOutputEvent::Connected => return News::Connected,
        RdpOutputEvent::LoginComplete => return News::SignedIn,
        RdpOutputEvent::DesktopSize(size) => {
            let size = ScreenSize { width: size.width, height: size.height };
            return if size.is_too_large() {
                News::Over(Some(failure::too_large(size)))
            } else {
                News::Nothing
            };
        }
        // The client is on its way there. Nobody has agreed to that computer.
        RdpOutputEvent::ServerRedirected { target } => {
            return News::Over(Some(failure::redirected(&target)));
        }
        RdpOutputEvent::DisplayResizeFallback(_) => return News::CannotResize,
        RdpOutputEvent::ConnectionFailure(error) => {
            return News::Failed(Failure::of(&error, address));
        }
        RdpOutputEvent::Terminated(result) => return News::Over(engine.over(result)),
        _ => return News::Nothing,
    };
    screen.lock().set_pointer(pointer);
    News::Pointer
}

/// Waits for the first picture. Returns whether somebody is signed in by then.
async fn ready(engine: &mut Engine, screen: &SharedScreen, address: &str) -> Result<bool, Failure> {
    let mut signed_in = false;
    loop {
        match news(engine, screen, address).await {
            News::Picture => return Ok(signed_in),
            News::SignedIn => signed_in = true,
            News::Nothing | News::Pointer | News::Connected | News::CannotResize => {}
            News::Failed(failure) => return Err(failure),
            News::Over(reason) => {
                let silent = "The server ended the session before it showed anything.";
                return Err(Failure::Other(reason.unwrap_or_else(|| silent.to_owned())));
            }
        }
    }
}

/// Has a person decide about a certificate that nobody vouches for.
async fn review(attempt: &mut Attempt, certificate: &[u8]) -> Outcome<()> {
    let fields = &attempt.connect.target.session.fields;
    let offered = TrustedKey {
        host: fields.host.to_ascii_lowercase(),
        port: fields.port,
        algorithm: CERTIFICATE.to_owned(),
        public_key: STANDARD.encode(certificate),
    };
    let Some(offer) = trust::question(&attempt.connect.target.known_hosts, offered) else {
        return Ok(());
    };
    let trusted = attempt.ask(Question::Trust(offer), |input| match input {
        Input::Trust(trusted) => Some(trusted),
        _ => None,
    });
    if trusted.await? {
        Ok(())
    } else {
        Err(Stop::because("You did not accept the server's certificate."))
    }
}

/// Shows what the server draws and passes input along until the session is over.
async fn stay(
    attempt: &mut Attempt,
    engine: &mut Engine,
    mut password: Option<Candidate>,
    mut layout: Layout,
) -> End {
    let (outgoing, mut queued) = unbounded_channel();
    let waiting = AtomicUsize::new(0);
    let input = engine.input.clone();
    let clipboard = engine.clipboard.clone();
    // Reading never waits for a write, or both sides could wait forever.
    let send = async {
        while let Some(event) = queued.recv().await {
            waiting.fetch_sub(1, Ordering::Relaxed);
            if !engine::send(&input, event).await {
                break;
            }
        }
        // The session is over. The other half finds out why.
        std::future::pending::<End>().await
    };
    let push = |event: RdpInputEvent| {
        if matches!(&event, RdpInputEvent::FastPath(events) if events.is_empty()) {
            return;
        }
        waiting.fetch_add(1, Ordering::Relaxed);
        // Both ends live as long as this function.
        let _ = outgoing.send(event);
    };
    let synchronize = |locks: LockKeys| {
        let event = synchronize_event(locks.scroll, locks.num, locks.caps, false);
        push(RdpInputEvent::FastPath(std::iter::once(event).collect()));
    };
    let receive = async {
        let mut pressed = Database::new();
        let mut locks = None;
        let scale = layout.scale;
        // The pane may have changed while the server was getting ready.
        let mut settled = Some(Instant::now());
        loop {
            let resize_at = settled.unwrap_or(attempt.deadline);
            tokio::select! {
                news = news(engine, &attempt.connect.screen, &attempt.address) => match news {
                    News::Picture | News::Pointer => announce(attempt),
                    News::SignedIn => attempt.save(password.take()),
                    // Once is fine, but not whenever someone moves the window. The
                    // desktop is drawn smaller if it has to be.
                    News::CannotResize => {
                        attempt.connect.screen.lock().fix_scale(scale);
                        announce(attempt);
                    }
                    // That server knows nothing of the last one's keyboard.
                    News::Connected => {
                        pressed = Database::new();
                        locks.into_iter().for_each(&synchronize);
                    }
                    // It connects again to change the size, if it has to.
                    News::Failed(Failure::Garbled(reason) | Failure::Other(reason)) => {
                        return End::Unreachable(reason);
                    }
                    News::Failed(Failure::Password(_)) => return End::Over(Some(LOST.to_owned())),
                    News::Over(reason) => return End::Over(reason),
                    News::Nothing => {}
                },
                input = attempt.inbox.recv() => match input {
                    Some(Input::Desktop(Signal::Do(operations))) => {
                        // The next click says where it is anyway.
                        let moves_only =
                            operations.iter().all(|it| matches!(it, Operation::MouseMove(_)));
                        if moves_only && waiting.load(Ordering::Relaxed) > INPUT_WAITING {
                            continue;
                        }
                        // Whoever types may have to sign in by hand, because the
                        // password was wrong.
                        if operations.iter().any(|it| matches!(it, Operation::KeyPressed(_))) {
                            password = None;
                        }
                        push(RdpInputEvent::FastPath(translate(&mut pressed, operations)));
                    }
                    Some(Input::Desktop(Signal::Copied(clip))) => clipboard.offer(clip),
                    Some(Input::Desktop(Signal::Locks(now))) => {
                        locks = Some(now);
                        synchronize(now);
                    }
                    Some(Input::Desktop(Signal::Release)) => {
                        push(RdpInputEvent::FastPath(release(&mut pressed)));
                    }
                    Some(Input::Resized) => settled = Some(Instant::now() + SETTLED),
                    Some(_) => {}
                    None => return End::Closed,
                },
                () = sleep_until(resize_at), if settled.is_some() => {
                    settled = None;
                    let now = wanted(attempt);
                    let is_fixed = attempt.connect.screen.lock().fixed_scale().is_some();
                    if !is_fixed && now != layout {
                        layout = now;
                        let ScreenSize { width, height } = now.size;
                        let scale_factor = now.scale;
                        push(RdpInputEvent::Resize {
                            width, height, scale_factor, physical_size: None,
                        });
                    }
                }
            }
        }
    };
    tokio::select! {
        end = receive => end,
        end = send => end,
    }
}

/// Both Alt keys and both Windows keys.
const OPEN_A_MENU: [u16; 4] = [0x38, 0xE038, 0xE05B, 0xE05C];
const LOST: &str = "The connection was closed.";

/// Turns what someone did into what the server expects.
fn translate(
    pressed: &mut Database,
    operations: Vec<Operation>,
) -> SmallVec<[FastPathInputEvent; 2]> {
    let pause = Scancode::from_u16(PAUSE);
    let mut events = SmallVec::new();
    for operation in operations {
        match operation {
            Operation::KeyPressed(key) if key == pause => events.extend(press_pause()),
            Operation::KeyReleased(key) if key == pause => {}
            // The library would let go of it each time. Nobody did.
            Operation::KeyPressed(key) if pressed.is_key_pressed(key) => {
                let (is_extended, code) = key.as_u8();
                let mut flags = KeyboardFlags::empty();
                flags.set(KeyboardFlags::EXTENDED, is_extended);
                events.push(FastPathInputEvent::KeyboardEvent(flags, code));
            }
            operation => events.extend(pressed.apply([operation])),
        }
    }
    events
}

/// Lets go of everything. Alt or the Windows key would open a menu over there if it went
/// up without another key in between, so Ctrl goes first.
fn release(pressed: &mut Database) -> SmallVec<[FastPathInputEvent; 2]> {
    let is_down = |key: &u16| pressed.is_key_pressed(Scancode::from_u16(*key));
    let mut events = SmallVec::new();
    if OPEN_A_MENU.iter().any(is_down) {
        let ctrl = Scancode::from_u16(0x1D);
        events = pressed.apply([Operation::KeyPressed(ctrl), Operation::KeyReleased(ctrl)]);
    }
    events.extend(pressed.release_all());
    events
}

/// Keyboards send Pause as two keys, and all at once, because it never repeats and
/// nobody hears when it goes up.
fn press_pause() -> [FastPathInputEvent; 4] {
    let (ctrl, num_lock) = (0x1D, 0x45);
    let (first, up) = (KeyboardFlags::EXTENDED1, KeyboardFlags::RELEASE);
    [
        FastPathInputEvent::KeyboardEvent(first, ctrl),
        FastPathInputEvent::KeyboardEvent(KeyboardFlags::empty(), num_lock),
        FastPathInputEvent::KeyboardEvent(first | up, ctrl),
        FastPathInputEvent::KeyboardEvent(up, num_lock),
    ]
}

fn draw(screen: &SharedScreen, update: DesktopUpdate) -> Result<(), DoesNotFit> {
    let (pixels, width, height, region) = update.into_parts();
    let InclusiveRectangle { left, top, right, bottom } = region;
    let size = ScreenSize { width: width.get(), height: height.get() };
    screen.lock().draw(size, Region { left, top, right, bottom }, &pixels)
}

fn picture_of(pointer: &DecodedPointer) -> Pointer {
    let size = [pointer.width.into(), pointer.height.into()];
    if size[0] * size[1] * 4 != pointer.bitmap_data.len() || pointer.bitmap_data.is_empty() {
        return Pointer::Default;
    }
    let image = ColorImage::from_rgba_unmultiplied(size, &pointer.bitmap_data);
    Pointer::Picture { image: Arc::new(image), tip: [pointer.hotspot_x, pointer.hotspot_y] }
}

fn announce(attempt: &Attempt) {
    if attempt.connect.screen.lock().announce() {
        (attempt.report)(Progress::Drawn);
    }
}
