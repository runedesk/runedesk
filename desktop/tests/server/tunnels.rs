//! What the test server does with forwarded ports. Everything is on the loopback
//! address of this computer.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::server::{ChannelOpenHandle, Handle, Msg};
use russh::{Channel, ChannelOpenFailure};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

/// A host that the server takes a while to answer about.
pub const SLOW_HOST: &str = "slow.example";
/// A host that it does not know.
pub const NO_HOST: &str = "missing.example";

/// How the server treats forwards, and what goes through them. Tests can change
/// it while it runs.
#[derive(Default)]
pub struct Tunnels {
    pub forbids: bool,
    /// How long it takes to start listening, and to look for [`SLOW_HOST`].
    pub delay: Duration,
    /// How it writes the address it listens at, if not as it was asked to.
    pub writes_address: Option<&'static str>,
    /// Where it was asked to connect.
    pub asked: Vec<(String, u32)>,
    listening: HashMap<(String, u32), AbortHandle>,
    /// How many connections go through it right now.
    open: usize,
}

pub type SharedTunnels = Arc<Mutex<Tunnels>>;

impl Tunnels {
    /// Where it listens for a client.
    pub fn ports(&self) -> Vec<u32> {
        let listening = self.listening.iter().filter(|(_, task)| !task.is_finished());
        listening.map(|((_, port), _)| *port).collect()
    }

    pub fn open(&self) -> usize {
        self.open
    }
}

/// Counts a connection for as long as it exists.
struct Counted(SharedTunnels);

impl Counted {
    fn new(tunnels: &SharedTunnels) -> Self {
        tunnels.lock().unwrap().open += 1;
        Self(tunnels.clone())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.lock().unwrap().open -= 1;
    }
}

/// Connects to something for the client.
pub async fn connect(
    tunnels: SharedTunnels,
    channel: Channel<Msg>,
    (host, port): (String, u32),
    reply: ChannelOpenHandle,
) {
    let (forbids, delay) = {
        let mut tunnels = tunnels.lock().unwrap();
        tunnels.asked.push((host.clone(), port));
        (tunnels.forbids, tunnels.delay)
    };
    if forbids {
        return reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
    }
    if host == SLOW_HOST {
        tokio::time::sleep(delay).await;
    }
    let port = u16::try_from(port).unwrap();
    let there = match host.as_str() {
        NO_HOST => None,
        _ => TcpStream::connect(("127.0.0.1", port)).await.ok(),
    };
    let Some(mut there) = there else {
        return reply.reject(ChannelOpenFailure::ConnectFailed).await;
    };
    let _counted = Counted::new(&tunnels);
    reply.accept().await;
    let _ = copy_bidirectional(&mut there, &mut channel.into_stream()).await;
}

/// Listens for the client. Returns whether that works.
pub async fn listen(
    tunnels: &SharedTunnels,
    handle: Handle,
    (address, port): (String, u32),
) -> bool {
    let (forbids, delay) = {
        let tunnels = tunnels.lock().unwrap();
        (tunnels.forbids, tunnels.delay)
    };
    tokio::time::sleep(delay).await;
    let ip = address.parse().ok().filter(IpAddr::is_loopback);
    let ip = ip.unwrap_or(Ipv4Addr::LOCALHOST.into());
    let bound = TcpListener::bind((ip, u16::try_from(port).unwrap())).await;
    let Some(listener) = bound.ok().filter(|_| !forbids) else { return false };
    let shared = tunnels.clone();
    let named = tunnels.lock().unwrap().writes_address.unwrap_or(&address).to_owned();
    let listening = tokio::spawn(async move {
        while let Ok((mut client, from)) = listener.accept().await {
            let (handle, tunnels, named) = (handle.clone(), shared.clone(), named.clone());
            tokio::spawn(async move {
                let from = (from.ip().to_string(), from.port().into());
                let opened = handle.channel_open_forwarded_tcpip(named, port, from.0, from.1);
                let Ok(channel) = opened.await else { return };
                let _counted = Counted::new(&tunnels);
                let _ = copy_bidirectional(&mut client, &mut channel.into_stream()).await;
            });
        }
    });
    let mut tunnels = tunnels.lock().unwrap();
    tunnels.listening.insert((address, port), listening.abort_handle());
    true
}

/// Like OpenSSH, it leaves the connections alone that are there already.
pub fn stop_listening(tunnels: &SharedTunnels, address: &str, port: u32) -> bool {
    let mut tunnels = tunnels.lock().unwrap();
    if tunnels.forbids {
        return false;
    }
    let task = tunnels.listening.remove(&(address.to_owned(), port));
    task.inspect(AbortHandle::abort).is_some()
}

/// Tries every channel a server can open on its own. Returns the ones it got.
pub async fn knock(handle: Handle) -> Vec<&'static str> {
    let mut opened = Vec::new();
    if handle.channel_open_forwarded_tcpip("127.0.0.1", 9, "127.0.0.1", 9).await.is_ok() {
        opened.push("forward");
    }
    if handle.channel_open_x11("127.0.0.1", 9).await.is_ok() {
        opened.push("x11");
    }
    if handle.channel_open_agent().await.is_ok() {
        opened.push("agent");
    }
    opened
}

/// Something on this computer that people can connect to.
pub struct Service {
    pub address: SocketAddr,
}

impl Service {
    /// Says `greeting`, and then everything back.
    pub fn echo(greeting: &'static str) -> Self {
        Self::start(move |mut stream| {
            let _ = stream.write_all(greeting.as_bytes());
            let mut reader = stream.try_clone().unwrap();
            let _ = std::io::copy(&mut reader, &mut stream);
            let _ = stream.shutdown(Shutdown::Write);
        })
    }

    /// Talks without an end.
    pub fn talkative() -> Self {
        Self::start(|mut stream| while stream.write_all(&[b'x'; 64 * 1024]).is_ok() {})
    }

    /// Takes in everything and says nothing.
    pub fn sink() -> Self {
        Self::start(|mut stream| drop(std::io::copy(&mut stream, &mut std::io::sink())))
    }

    /// Hangs up as soon as someone has said something.
    pub fn curt() -> Self {
        Self::start(|mut stream| drop(stream.read(&mut [0])))
    }

    fn start(serve: impl Fn(std::net::TcpStream) + Send + Sync + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let serve = Arc::new(serve);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let serve = serve.clone();
                std::thread::spawn(move || serve(stream));
            }
        });
        Self { address }
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }
}

/// A port that nothing listens at. The system would name one that it gives to the
/// next program that connects somewhere, so this one is from below its range.
pub fn free_port() -> u16 {
    static TAKEN: AtomicU32 = AtomicU32::new(0);
    // Several test programs run at the same time.
    let first = std::process::id().wrapping_mul(97);
    loop {
        let offset = first.wrapping_add(TAKEN.fetch_add(1, Ordering::Relaxed)) % 10_000;
        let port = 20_000 + u16::try_from(offset).unwrap();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Sends all of `bytes`, and returns everything that came back until the other
/// side was done.
pub fn talk(port: u16, bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut writer = stream.try_clone()?;
    let mut back = Vec::new();
    std::thread::scope(|scope| {
        let sent = scope.spawn(move || {
            writer.write_all(bytes)?;
            writer.shutdown(Shutdown::Write)
        });
        stream.read_to_end(&mut back)?;
        sent.join().unwrap()
    })?;
    Ok(back)
}
