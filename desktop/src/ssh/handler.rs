//! What the SSH library asks and reports while a connection is up.

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use russh::client::{self, ChannelOpenHandle, DisconnectReason, Msg};
use russh::keys::{PublicKey, PublicKeyOrCertificate};
use russh::{Channel, Preferred, cipher, kex, mac};
use tokio::sync::{mpsc, oneshot};

use super::forward::{Arrival, Routes};
use super::host_key::preferred_algorithms;
use super::{describe, say};
use crate::attempt::Report;
use crate::store::KnownHost;
use crate::terminal::SharedTerminal;

/// A key to verify. Dropping `accept` refuses it.
pub struct HostKeyCheck {
    pub key: PublicKey,
    pub accept: oneshot::Sender<()>,
}

/// Why a connection is over, in words. Empty while it is up.
pub type Ended = Arc<Mutex<Option<String>>>;

pub struct Handler {
    checks: mpsc::Sender<HostKeyCheck>,
    terminal: SharedTerminal,
    report: Report,
    routes: Routes,
    ended: Ended,
    /// Goes away together with the connection, which tells the other side.
    _alive: oneshot::Sender<()>,
}

impl Handler {
    /// Also returns something that resolves once the connection is over.
    pub fn new(
        checks: mpsc::Sender<HostKeyCheck>,
        terminal: SharedTerminal,
        report: Report,
        routes: Routes,
    ) -> (Self, oneshot::Receiver<()>) {
        let (alive, over) = oneshot::channel();
        let ended = Ended::default();
        (Self { checks, terminal, report, routes, ended, _alive: alive }, over)
    }

    pub fn ended(&self) -> Ended {
        self.ended.clone()
    }
}

/// `known` holds the keys on record for the address.
pub fn config(known: &[KnownHost], keepalive: Duration) -> client::Config {
    let defaults = Preferred::DEFAULT;
    // The last ones are for older servers. RuneDesk 0.1 reached those too.
    let mut kex = defaults.kex.to_vec();
    kex.extend([kex::ECDH_SHA2_NISTP256, kex::ECDH_SHA2_NISTP384, kex::ECDH_SHA2_NISTP521]);
    let mut cipher = defaults.cipher.to_vec();
    cipher.push(cipher::AES_128_GCM);
    let mut mac = defaults.mac.to_vec();
    mac.extend([mac::HMAC_SHA1_ETM, mac::HMAC_SHA1]);
    let mut config = client::Config::default();
    config.preferred = Preferred {
        kex: kex.into(),
        key: preferred_algorithms(known).into(),
        cipher: cipher.into(),
        mac: mac.into(),
        ..defaults
    };
    config.keepalive_interval = Some(keepalive);
    config.keepalive_max = 3;
    config
}

/// A key that changes in an open session is refused, and so is a channel that
/// the server opens without being asked. The library does both.
impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        offered: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let (accept, accepted) = oneshot::channel();
        let check = HostKeyCheck { key: offered.public_key(), accept };
        Ok(self.checks.send(check).await.is_ok() && accepted.await.is_ok())
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        say(&self.terminal, &self.report, banner);
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        address: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.routes.deliver(address, port, Arrival { channel, reply });
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        match reason {
            DisconnectReason::ReceivedDisconnect(info) => {
                let said: String = info.message.chars().filter(|it| !it.is_control()).collect();
                let said = said.trim();
                *self.ended.lock() = Some(if said.is_empty() {
                    "The server closed the connection.".to_owned()
                } else {
                    format!("The server closed the connection: {said}")
                });
                Ok(())
            }
            DisconnectReason::Error(error) => {
                *self.ended.lock() = Some(describe(&error));
                Err(error)
            }
        }
    }
}
