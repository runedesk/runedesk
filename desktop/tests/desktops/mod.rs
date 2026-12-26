//! A computer with a remote desktop, on loopback. Its screen shows one color in
//! each quarter.

#![allow(dead_code)]

pub mod clipboard;
pub mod devices;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::num::{NonZeroU16, NonZeroUsize};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use clipboard::Clipboard;
use devices::{Folders, Sound};
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp_pdu::rdp::client_info::ClientInfoFlags;
use ironrdp_pdu::rdp::server_error_info::ErrorInfo;
use ironrdp_pdu::rdp::server_redirection::{CbU32StringNullIncluded, ServerRedirectionPdu};
use ironrdp_server::{
    BitmapUpdate, ConnectionHandler, ConnectionInfo, Credentials, DesktopSize, DisplayContext,
    DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RGBAPointer, RdpServer,
    RdpServerDisplay, RdpServerDisplayUpdates, RdpServerHandle, RdpServerInputHandler, ServerEvent,
    ServerResult, TlsIdentityCtx,
};
use rcgen::{CertificateParams, KeyPair};
use runedesk::librarian::Request;
use runedesk::model::{Protocol, SessionDraft, SessionFields, TrustedKey};
use runedesk::trust::CERTIFICATE;
use tokio::sync::{mpsc as queue, watch};

pub const USER: &str = "tester";
pub const PASSWORD: &str = "correct horse";

/// The colors of the quarters as `0xRRGGBB`: the upper two, then the lower two.
pub const QUARTERS: [u32; 4] = [0xFF_0000, 0x00_FF00, 0x00_00FF, 0xFF_FFFF];

pub struct Options {
    /// Whether it changes the size of its desktop when it is asked to.
    pub resizes: bool,
    /// Whether it paints anything.
    pub paints: bool,
    /// Whether it says that someone is signed in as soon as it paints.
    pub signs_in: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { resizes: true, paints: true, signs_in: true }
    }
}

/// What a client says about itself when it connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visitor {
    pub name: String,
    pub keyboard: u32,
    pub size: (u16, u16),
    /// In percent. Without the second one, Windows ignores the first.
    pub scales: (Option<u32>, Option<u32>),
    /// How many bits each pixel has.
    pub depth: u16,
    /// Whether it wants to hear nothing.
    pub is_silent: bool,
}

/// What the server was asked for.
#[derive(Default)]
pub struct Seen {
    pub visitors: Vec<Visitor>,
    /// The width, the height and the scale in percent.
    pub layouts: Vec<(u32, u32, u32)>,
    pub input: Vec<String>,
}

pub struct Desktops {
    pub address: SocketAddr,
    /// What it shows as its certificate.
    pub certificate: Vec<u8>,
    pub seen: Arc<Mutex<Seen>>,
    pub shares: Shares,
    painter: queue::UnboundedSender<DisplayUpdate>,
    events: queue::UnboundedSender<ServerEvent>,
    handle: RdpServerHandle,
    thread: Option<JoinHandle<()>>,
}

/// What the server and the client can share besides the desktop.
#[derive(Clone, Default)]
pub struct Shares {
    pub clipboard: Clipboard,
    pub sound: Sound,
    pub folders: Folders,
}

/// A part of the screen that gets one color.
#[derive(Clone, Copy, Debug)]
pub struct Rectangle {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub color: u32,
}

/// A session on such a computer.
pub fn fields(address: SocketAddr) -> SessionFields {
    let mut draft = SessionDraft::new();
    draft.set_protocol(Protocol::Rdp);
    let mut fields = draft.fields;
    fields.name = "desk".to_owned();
    fields.host = address.ip().to_string();
    fields.port = address.port();
    fields.username = Some(USER.to_owned());
    fields
}

/// Trusts its certificate, as if someone had done so before.
pub fn trusted(address: SocketAddr, certificate: &[u8]) -> Request {
    trusted_at(&address.ip().to_string(), address.port(), certificate)
}

pub fn trusted_at(host: &str, port: u16, certificate: &[u8]) -> Request {
    Request::TrustHost(TrustedKey {
        host: host.to_owned(),
        port,
        algorithm: CERTIFICATE.to_owned(),
        public_key: STANDARD.encode(certificate),
    })
}

impl Desktops {
    pub fn start(options: Options) -> Self {
        let seen = Arc::<Mutex<Seen>>::default();
        let (painter, orders) = queue::unbounded_channel();
        let (identity, certificate) = identity();
        let (started, starts) = mpsc::channel();
        let shares = Shares::default();
        let (log, shared) = (seen.clone(), shares.clone());
        // What the server does cannot move between threads.
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let local = tokio::task::LocalSet::new();
            local.block_on(&runtime.unwrap(), async move {
                let mut server = server(&options, &identity, log, shared, orders);
                let (handle, events) = (server.handle().clone(), server.event_sender().clone());
                let running = tokio::task::spawn_local(async move { server.run().await });
                let address = handle.local_addr().await.unwrap().unwrap();
                started.send((address, handle, events)).unwrap();
                let _ = running.await;
            });
        });
        let (address, handle, events) = starts.recv().unwrap();
        Self { address, certificate, seen, shares, painter, events, handle, thread: Some(thread) }
    }

    pub fn paint(&self, rectangle: Rectangle) {
        let Rectangle { x, y, width, height, color } = rectangle;
        self.painter.send(bitmap((x, y), (width, height), |_, _| color)).unwrap();
    }

    /// Gives the mouse the shape of a square of one color, as `0xAARRGGBB`. The
    /// color does not contain the transparency.
    pub fn point_with(&self, size: u16, color: u32) {
        let pointer = RGBAPointer {
            cache_index: 0,
            width: size,
            height: size,
            hot_x: 1,
            hot_y: 2,
            // Blue first.
            data: color.to_le_bytes().repeat(usize::from(size) * usize::from(size)),
        };
        self.painter.send(DisplayUpdate::RGBAPointer(pointer)).unwrap();
    }

    /// Sends the client on to another computer, as farms do.
    pub fn send_on_to(&self, address: &str) {
        let redirection = ServerRedirectionPdu {
            target_net_address: Some(CbU32StringNullIncluded::new(address)),
            ..ServerRedirectionPdu::default()
        };
        assert!(self.events.send(ServerEvent::Redirect(Box::new(redirection))).is_ok());
    }

    /// Says that someone is signed in now.
    pub fn sign_in(&self) {
        self.handle.logon_completed().unwrap();
    }

    /// Ends the session and says why.
    pub fn say_goodbye(&self, reason: ErrorInfo) {
        assert!(self.events.send(ServerEvent::Disconnect(reason)).is_ok());
    }
}

impl Drop for Desktops {
    fn drop(&mut self) {
        let thread = self.thread.take().unwrap();
        while !thread.is_finished() {
            // It forgets this if a connection ends at the same time.
            let _ = self.handle.quit("the test is over");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn identity() -> (TlsIdentityCtx, Vec<u8>) {
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(vec!["desk.example".to_owned()]).unwrap();
    let certificate = certificate.self_signed(&key).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let paths = [folder.path().join("certificate.pem"), folder.path().join("key.pem")];
    std::fs::write(&paths[0], certificate.pem()).unwrap();
    std::fs::write(&paths[1], key.serialize_pem()).unwrap();
    let identity = TlsIdentityCtx::init_from_paths(&paths[0], &paths[1]).unwrap();
    (identity, certificate.der().to_vec())
}

fn server(
    options: &Options,
    identity: &TlsIdentityCtx,
    seen: Arc<Mutex<Seen>>,
    shares: Shares,
    orders: queue::UnboundedReceiver<DisplayUpdate>,
) -> RdpServer {
    let (size, _) = watch::channel(DesktopSize { width: 640, height: 480 });
    let mut server = RdpServer::builder()
        .with_addr(([127, 0, 0, 1], 0))
        .with_hybrid(identity.make_acceptor().unwrap(), identity.pub_key.clone())
        .with_input_handler(Log(seen.clone()))
        .with_display_handler(Quarters {
            size,
            seen: seen.clone(),
            resizes: options.resizes,
            paints: options.paints,
            orders: Arc::new(tokio::sync::Mutex::new(orders)),
        })
        .with_honor_client_desktop_size(Some(DesktopSize { width: 8192, height: 8192 }))
        .with_connection_handler(Some(Box::new(Log(seen))))
        .with_cliprdr_factory(Some(Box::new(shares.clipboard)))
        .with_sound_factory(Some(Box::new(shares.sound)))
        .with_rdpdr_factory(Some(Box::new(shares.folders)))
        .build();
    server.set_logon_notification_on_request(!options.signs_in);
    server.set_credentials(Some(Credentials {
        username: USER.to_owned(),
        password: PASSWORD.to_owned(),
        domain: None,
    }));
    server
}

struct Log(Arc<Mutex<Seen>>);

#[async_trait::async_trait]
impl ConnectionHandler for Log {
    fn on_connection_info(&mut self, info: &ConnectionInfo) {
        let DesktopSize { width, height } = info.client_desktop_size;
        let bitmaps = info.client_bitmap_capabilities.as_ref();
        self.0.lock().unwrap().visitors.push(Visitor {
            name: info.client_name.clone(),
            keyboard: info.keyboard_layout,
            size: (width, height),
            scales: (info.desktop_scale_factor, info.device_scale_factor),
            is_silent: info.client_info_flags.contains(ClientInfoFlags::NO_AUDIO_PLAYBACK),
            depth: bitmaps.map_or(0, |bitmaps| bitmaps.pref_bits_per_pix),
        });
    }
}

impl RdpServerInputHandler for Log {
    fn keyboard(&mut self, event: KeyboardEvent) {
        let event = match event {
            KeyboardEvent::Pressed { code, extended, extended1 } => {
                format!("{} down", key(code, extended, extended1))
            }
            KeyboardEvent::Released { code, extended, extended1 } => {
                format!("{} up", key(code, extended, extended1))
            }
            other => format!("{other:?}"),
        };
        self.0.lock().unwrap().input.push(event);
    }

    fn mouse(&mut self, event: MouseEvent) {
        let event = match event {
            MouseEvent::Move { x, y } => format!("at {x},{y}"),
            MouseEvent::Button { x, y, button, pressed } => {
                let change = if pressed { "down" } else { "up" };
                format!("{button:?} {change} at {x},{y}")
            }
            MouseEvent::VerticalScroll { value } => format!("wheel {value}"),
            MouseEvent::HorizontalScroll { value } => format!("tilt {value}"),
            other => format!("{other:?}"),
        };
        self.0.lock().unwrap().input.push(event);
    }
}

fn key(code: u8, extended: bool, extended1: bool) -> String {
    let prefix = match (extended, extended1) {
        (true, _) => "E0 ",
        (_, true) => "E1 ",
        _ => "",
    };
    format!("{prefix}{code:02X}")
}

type Orders = Arc<tokio::sync::Mutex<queue::UnboundedReceiver<DisplayUpdate>>>;

struct Quarters {
    size: watch::Sender<DesktopSize>,
    seen: Arc<Mutex<Seen>>,
    resizes: bool,
    paints: bool,
    orders: Orders,
}

#[async_trait::async_trait]
impl RdpServerDisplay for Quarters {
    async fn size(&mut self) -> DesktopSize {
        *self.size.borrow()
    }

    async fn request_initial_size(&mut self, wanted: DesktopSize) -> DesktopSize {
        self.size.send_replace(wanted);
        wanted
    }

    async fn updates(
        &mut self,
        _: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let mut size = self.size.subscribe();
        let first = self.paints.then(|| quarters(*size.borrow_and_update()));
        Ok(Box::new(Updates { size, first, orders: self.orders.clone() }))
    }

    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let monitor = &layout.monitors()[0];
        let (width, height) = monitor.dimensions();
        let scale = monitor.desktop_scale_factor().unwrap_or(0);
        self.seen.lock().unwrap().layouts.push((width, height, scale));
        self.size.send_replace(DesktopSize { width: width as u16, height: height as u16 });
    }

    async fn offers_display_control(&mut self) -> bool {
        self.resizes
    }
}

struct Updates {
    size: watch::Receiver<DesktopSize>,
    first: Option<DisplayUpdate>,
    orders: Orders,
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    // The server gives up on this whenever something else happens. Nothing gets
    // lost, because each wait takes something out only when it is done.
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        if let Some(first) = self.first.take() {
            return Ok(Some(first));
        }
        let mut orders = self.orders.lock().await;
        tokio::select! {
            changed = self.size.changed() => {
                Ok(changed.ok().map(|()| DisplayUpdate::Resize(*self.size.borrow_and_update())))
            }
            order = orders.recv() => Ok(order),
        }
    }
}

fn quarters(size: DesktopSize) -> DisplayUpdate {
    let DesktopSize { width, height } = size;
    bitmap((0, 0), (width, height), |x, y| {
        QUARTERS[usize::from(x >= width / 2) + 2 * usize::from(y >= height / 2)]
    })
}

fn bitmap(at: (u16, u16), size: (u16, u16), color: impl Fn(u16, u16) -> u32) -> DisplayUpdate {
    let places = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
    // Blue first, and the last byte does not matter.
    let data: Vec<u8> = places.flat_map(|(x, y)| color(x, y).to_le_bytes()).collect();
    DisplayUpdate::Bitmap(BitmapUpdate {
        x: at.0,
        y: at.1,
        width: NonZeroU16::new(size.0).unwrap(),
        height: NonZeroU16::new(size.1).unwrap(),
        format: PixelFormat::BgrX32,
        data: data.into(),
        stride: NonZeroUsize::new(usize::from(size.0) * 4).unwrap(),
    })
}

/// A cable between a client and a server that can be cut.
pub struct Cable {
    pub address: SocketAddr,
    ends: Arc<Mutex<Vec<TcpStream>>>,
}

impl Cable {
    pub fn to(server: SocketAddr) -> Self {
        Self::damaging(server, 0)
    }

    /// The first connections get something else than the server sent, while they are
    /// being made.
    pub fn damaging(server: SocketAddr, mut connections: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let ends = Arc::<Mutex<Vec<TcpStream>>>::default();
        let kept = ends.clone();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let (client, server) = (client.unwrap(), TcpStream::connect(server).unwrap());
                let copies = [&client, &server].map(|end| end.try_clone().unwrap());
                kept.lock().unwrap().extend(copies);
                let (from, to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                let damaged = (connections > 0).then_some(AFTER_THE_HANDSHAKE);
                connections = connections.saturating_sub(1);
                std::thread::spawn(move || pass(client, server, None));
                std::thread::spawn(move || pass(to, from, damaged));
            }
        });
        Self { address, ends }
    }

    pub fn cut(&self) {
        for end in self.ends.lock().unwrap().drain(..) {
            let _ = end.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// The server has agreed to encrypt, and has done so.
const AFTER_THE_HANDSHAKE: usize = 2;

/// One bit is wrong at the end of the `damaged` block.
fn pass(mut from: TcpStream, mut to: TcpStream, damaged: Option<usize>) {
    let mut block = [0; 16 * 1024];
    let mut blocks = 0;
    while let Ok(length @ 1..) = from.read(&mut block) {
        if Some(blocks) == damaged {
            block[length - 1] ^= 1;
        }
        blocks += 1;
        if to.write_all(&block[..length]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}
