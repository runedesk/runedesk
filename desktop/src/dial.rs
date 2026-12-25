//! Reaching a server that has several addresses.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// How long an address may stay silent before the next one is tried as well.
const HEAD_START: Duration = Duration::from_millis(250);

/// Connects to whichever address answers first. One that never answers does not
/// hold up the others. Dropping the future stops every attempt.
pub async fn dial(addresses: impl IntoIterator<Item = SocketAddr>) -> io::Result<TcpStream> {
    let mut addresses = addresses.into_iter().fuse();
    let mut attempts = JoinSet::new();
    let mut failure = io::Error::new(io::ErrorKind::NotFound, "it has no address");
    loop {
        if let Some(address) = addresses.next() {
            attempts.spawn(TcpStream::connect(address));
        } else if attempts.is_empty() {
            return Err(failure);
        }
        match timeout(HEAD_START, attempts.join_next()).await {
            Ok(Some(Ok(Ok(stream)))) => return Ok(stream),
            Ok(Some(Ok(Err(error)))) => failure = error,
            Ok(Some(Err(stopped))) => failure = stopped.into(),
            Ok(None) | Err(_) => {}
        }
    }
}

/// What went wrong with the network, for the end of a sentence.
pub fn reason(error: &io::Error) -> String {
    use io::ErrorKind;
    match error.kind() {
        ErrorKind::ConnectionRefused => "nothing accepts connections there.".to_owned(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
            "the other side closed it.".to_owned()
        }
        ErrorKind::UnexpectedEof => "it ended too early.".to_owned(),
        _ => error.to_string(),
    }
}
