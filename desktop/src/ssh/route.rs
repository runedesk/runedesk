//! The way to a server through others, the jump hosts. Each of them passes a
//! connection on to the next one and cannot see into it.

use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use parking_lot::Mutex;
use russh::client::Msg;
use russh::{Channel, ChannelOpenFailure};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;

use super::forward::BREATHER;
use super::tunnel::carry;
use super::{Link, describe};
use crate::attempt::{Attempt, Outcome, Stop};
use crate::model::host_port;
use crate::platform::security_key::Sign;
use crate::runtime::Progress;

/// Where the connection comes from that a jump host passes on. There is no such place, but
/// some servers want one. OpenSSH says the same.
const NO_SOCKET: (&str, u32) = ("127.0.0.1", 65535);

/// The jump hosts where somebody is signed in, the first one first. Each connection runs
/// through the one before it. Dropping this ends them all.
#[derive(Default)]
pub struct Route(Vec<JumpHost>);

/// A server that passes connections on.
pub struct JumpHost {
    name: String,
    pub(super) link: Link,
}

impl Attempt {
    /// Signs in at every jump host, and turns to the target then. `route` also gets the one
    /// where that did not work, so it can be left as usual.
    pub async fn travel(&mut self, route: &mut Route, sign: &Sign) -> Outcome<()> {
        for next in 0..self.connect.jump_hosts.len() {
            self.turn_to(Some(next));
            let link = self.reach(sign.clone(), route.last()).await?;
            let name = self.current().session.fields.name.clone();
            route.0.push(JumpHost { name, link });
            let JumpHost { link, .. } = &mut route.0[next];
            self.sign_in(link).await?;
        }
        if !route.0.is_empty() {
            self.turn_to(None);
        }
        Ok(())
    }
}

impl Route {
    /// The one that has to reach whatever comes next.
    pub fn last(&self) -> Option<&JumpHost> {
        self.0.last()
    }

    /// Why a connection broke, if it was one of the jump hosts before that server. All that
    /// is behind it goes as well, and says nothing of the reason.
    pub async fn broken(&mut self, attempt: &Attempt) -> Option<String> {
        let mut before = self.0.iter_mut().take(attempt.jump_hosts_before());
        let gone = before.find(|jump_host| jump_host.link.handle.is_closed())?;
        Some(format!("Jump host {}: {}", gone.name, gone.link.lost().await))
    }

    /// Says why an attempt is over.
    pub async fn stopped(&mut self, attempt: &Attempt, stop: Stop) {
        match self.broken(attempt).await {
            Some(reason) => (attempt.report)(Progress::Failed(reason)),
            None => attempt.stopped(stop),
        }
    }

    /// Leaves the last one first, because it is behind the others.
    pub async fn goodbye(self) {
        for jump_host in self.0.into_iter().rev() {
            jump_host.link.goodbye().await;
        }
    }
}

impl JumpHost {
    /// Has it connect to a server. It looks the name up itself.
    pub(super) async fn open(&self, host: &str, port: u16) -> Result<Channel<Msg>, String> {
        let handle = &self.link.handle;
        let (from, from_port) = NO_SOCKET;
        let opened = handle.channel_open_direct_tcpip(host, port.into(), from, from_port);
        opened.await.map_err(|error| {
            let (name, address) = (&self.name, host_port(host, port));
            match error {
                russh::Error::ChannelOpenFailure(
                    ChannelOpenFailure::AdministrativelyProhibited,
                ) => {
                    format!("The jump host {name} does not allow connections to {address}.")
                }
                russh::Error::ChannelOpenFailure(_) => {
                    format!("The jump host {name} could not connect to {address}.")
                }
                error => describe(&error),
            }
        })
    }
}

/// A port on this computer that leads to one server behind the jump hosts, for a client
/// that can only connect to an address.
pub struct Relay<'a> {
    pub address: SocketAddr,
    listener: TcpListener,
    jump_host: &'a JumpHost,
    host: String,
    port: u16,
    problem: Mutex<Option<String>>,
}

impl<'a> Relay<'a> {
    pub async fn open(jump_host: &'a JumpHost, host: String, port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        Ok(Self { address, listener, jump_host, host, port, problem: Mutex::default() })
    }

    /// Why the jump host did not connect to the server the last time.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().clone()
    }

    /// Passes on every connection for as long as this is polled. The client may well
    /// connect more than once.
    pub async fn run(&self) -> Infallible {
        let mut connections = FuturesUnordered::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    Ok((socket, _)) => connections.push(self.pass_on(socket)),
                    Err(_) => sleep(BREATHER).await,
                },
                Some(()) = connections.next() => {}
            }
        }
    }

    async fn pass_on(&self, socket: TcpStream) {
        let opened = self.jump_host.open(&self.host, self.port).await;
        // Before the socket closes, which is all that the client hears.
        *self.problem.lock() = opened.as_ref().err().cloned();
        if let Ok(channel) = opened {
            carry(socket, channel, self.jump_host.link.line.backlog()).await;
        }
    }
}
