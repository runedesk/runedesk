//! One connection through a port forward: a socket on this computer and a
//! channel to the server.

use std::io;
use std::ops::Deref;
use std::sync::Arc;

use bytes::BytesMut;
use russh::client::Msg;
use russh::{Channel, ChannelMsg, ChannelWriteHalf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use super::stream::Backlog;

/// How much is read from the socket at once.
const PART: usize = 16 * 1024;

/// What this computer sends on a channel. Dropping it closes the channel, which
/// russh does not do for one that is split.
pub struct Sending(Arc<ChannelWriteHalf<Msg>>);

impl Sending {
    pub fn new(half: ChannelWriteHalf<Msg>) -> Self {
        Self(Arc::new(half))
    }
}

impl Deref for Sending {
    type Target = ChannelWriteHalf<Msg>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        let half = self.0.clone();
        // It fails only if the connection is over, and the channel too.
        tokio::spawn(async move { half.close().await });
    }
}

/// Carries bytes both ways until both sides are done, or one is gone. The socket
/// and the channel close with it, also if it is dropped before.
pub async fn carry(mut socket: TcpStream, channel: Channel<Msg>, mut backlog: Backlog) {
    // Whoever waits for single bytes should not wait for more of them.
    let _ = socket.set_nodelay(true);
    let (mut from_socket, mut to_socket) = socket.split();
    let (mut from_server, to_server) = channel.split();
    let to_server = Sending::new(to_server);
    let all_sent = Notify::new();

    let send = async {
        loop {
            // The program waits instead of the keys that someone types.
            backlog.cleared().await;
            let mut part = BytesMut::with_capacity(PART);
            if from_socket.read_buf(&mut part).await? == 0 {
                break;
            }
            backlog.adding();
            to_server.data_bytes(part.freeze()).await.map_err(io::Error::other)?;
        }
        to_server.eof().await.map_err(io::Error::other)?;
        all_sent.notify_one();
        Ok(())
    };
    let receive = async {
        loop {
            match from_server.wait().await {
                Some(ChannelMsg::Data { data }) => to_socket.write_all(&data).await?,
                Some(ChannelMsg::Eof) => break,
                Some(ChannelMsg::Close) | None => return Err(io::ErrorKind::ConnectionReset.into()),
                Some(_) => {}
            }
        }
        to_socket.shutdown().await?;
        // The server may still listen. Once it closes the channel, it does not,
        // and what is sent would vanish.
        let closed =
            async { while !matches!(from_server.wait().await, Some(ChannelMsg::Close) | None) {} };
        tokio::select! {
            () = all_sent.notified() => Ok(()),
            () = closed => Err(io::ErrorKind::ConnectionReset.into()),
        }
    };
    // The side that broke knows, and the other one finds out now.
    let _: io::Result<_> = tokio::try_join!(send, receive);
}
