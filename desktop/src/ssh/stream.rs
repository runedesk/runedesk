//! The TCP connection under an SSH session.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// With this much waiting to be sent, whoever has a lot more should pause.
const ENOUGH: usize = 64 * 1024;

/// Writes never wait for the server. russh does not read, or notice a dead
/// connection, while a write waits, so a task of its own does the writing. What
/// it holds is bounded by how much the server allows to be on its way, and
/// mostly by those who ask [`Backlog`] first.
pub struct QueuedStream {
    read: OwnedReadHalf,
    /// `None` once russh is done. The task then sends what is left and ends.
    queue: Option<mpsc::UnboundedSender<Vec<u8>>>,
    load: watch::Sender<Load>,
    cut: oneshot::Receiver<()>,
}

/// Holds the connection open. Dropping it ends everything that uses it.
pub struct Line {
    writer: JoinHandle<()>,
    load: watch::Receiver<Load>,
    _cut: oneshot::Sender<()>,
}

#[derive(Clone, Copy, Default)]
struct Load {
    /// How many bytes are in the queue.
    waiting: usize,
    /// How often russh has written.
    writes: u64,
}

/// How much waits to be sent to the server, for one of those who send a lot.
#[derive(Clone)]
pub struct Backlog {
    load: watch::Receiver<Load>,
    /// How often russh had written before it last got something from here.
    writes_before: Option<u64>,
}

impl Backlog {
    /// To call before russh gets something to send.
    pub fn adding(&mut self) {
        self.writes_before = Some(self.load.borrow().writes);
    }

    /// Waits until little is left. Everything on a connection leaves in the
    /// order it came, so a key waits behind all that is there already.
    ///
    /// It also waits until russh has written since [`Self::adding`]. russh takes
    /// all that it can get before it writes any of it, so whoever goes on without
    /// a pause could keep it from that until it holds many megabytes.
    pub async fn cleared(&mut self) {
        let before = self.writes_before;
        let is_clear =
            |load: &Load| load.waiting < ENOUGH && before.is_none_or(|before| load.writes > before);
        // It fails once the connection is over, and so does what comes next.
        let _ = self.load.wait_for(is_clear).await;
    }
}

pub fn open(socket: TcpStream) -> (QueuedStream, Line) {
    let (read, mut write) = socket.into_split();
    let (queue, mut queued) = mpsc::unbounded_channel::<Vec<u8>>();
    let (load, backlog) = watch::channel(Load::default());
    let (hold, cut) = oneshot::channel();
    let sent = load.clone();
    let writer = tokio::spawn(async move {
        while let Some(bytes) = queued.recv().await {
            if write.write_all(&bytes).await.is_err() {
                return; // The next write finds the queue closed.
            }
            sent.send_modify(|load| load.waiting -= bytes.len());
        }
    });
    let stream = QueuedStream { read, queue: Some(queue), load, cut };
    (stream, Line { writer, load: backlog, _cut: hold })
}

impl Line {
    /// Waits until the last message is out.
    pub async fn finished(&mut self) {
        // It only stops early when the connection breaks, which ends it as well.
        let _ = (&mut self.writer).await;
    }

    pub fn backlog(&self) -> Backlog {
        Backlog { load: self.load.clone(), writes_before: None }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.writer.abort();
    }
}

impl AsyncRead for QueuedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.cut.is_terminated() || Pin::new(&mut self.cut).poll(context).is_ready() {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        Pin::new(&mut self.read).poll_read(context, buffer)
    }
}

impl AsyncWrite for QueuedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        // Before the task can have sent them.
        self.load.send_modify(|load| {
            load.waiting += bytes.len();
            load.writes += 1;
        });
        let sent = self.queue.as_ref().is_some_and(|queue| queue.send(bytes.to_vec()).is_ok());
        Poll::Ready(if sent { Ok(bytes.len()) } else { Err(io::ErrorKind::BrokenPipe.into()) })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.queue = None;
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn whoever_sends_a_lot_waits_until_it_is_written() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (mut stream, line) = open(socket);
        let mut backlog = line.backlog();
        assert!(backlog.cleared().now_or_never().is_some(), "nothing was sent yet");
        backlog.adding();
        assert!(backlog.cleared().now_or_never().is_none(), "russh still holds it");
        stream.write_all(b"a part").await.unwrap();
        assert!(backlog.cleared().now_or_never().is_some());
        backlog.adding();
        drop((stream, line));
        backlog.cleared().await;
    }
}
