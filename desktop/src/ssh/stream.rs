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
    /// How many bytes are in the queue.
    waiting: watch::Sender<usize>,
    cut: oneshot::Receiver<()>,
}

/// Holds the connection open. Dropping it ends everything that uses it.
pub struct Line {
    writer: JoinHandle<()>,
    waiting: watch::Receiver<usize>,
    _cut: oneshot::Sender<()>,
}

/// How much waits to be sent to the server.
#[derive(Clone)]
pub struct Backlog(watch::Receiver<usize>);

impl Backlog {
    /// Waits until little is left. Everything on a connection leaves in the
    /// order it came, so a key waits behind all that is there already.
    pub async fn cleared(&mut self) {
        // It fails once the connection is over, and so does what comes next.
        let _ = self.0.wait_for(|waiting| *waiting < ENOUGH).await;
    }
}

pub fn open(socket: TcpStream) -> (QueuedStream, Line) {
    let (read, mut write) = socket.into_split();
    let (queue, mut queued) = mpsc::unbounded_channel::<Vec<u8>>();
    let (waiting, backlog) = watch::channel(0);
    let (hold, cut) = oneshot::channel();
    let sent = waiting.clone();
    let writer = tokio::spawn(async move {
        while let Some(bytes) = queued.recv().await {
            if write.write_all(&bytes).await.is_err() {
                return; // The next write finds the queue closed.
            }
            sent.send_modify(|waiting| *waiting -= bytes.len());
        }
    });
    let stream = QueuedStream { read, queue: Some(queue), waiting, cut };
    (stream, Line { writer, waiting: backlog, _cut: hold })
}

impl Line {
    /// Waits until the last message is out.
    pub async fn finished(&mut self) {
        // It only stops early when the connection breaks, which ends it as well.
        let _ = (&mut self.writer).await;
    }

    pub fn backlog(&self) -> Backlog {
        Backlog(self.waiting.clone())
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
        self.waiting.send_modify(|waiting| *waiting += bytes.len());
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
