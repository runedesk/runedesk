//! The editor's Test action: does the name resolve, and does the port answer?
//!
//! It never signs in and never touches trust, recent use or saved secrets.
//! Dropping the future cancels it.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpStream, lookup_host};
use tokio::time::{Instant, timeout};

use crate::dial::dial;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
/// SSH servers speak first. Anything else stays silent, which is fine.
const BANNER_WAIT: Duration = Duration::from_millis(500);
/// The longest identification line RFC 4253 allows.
const BANNER_LIMIT: usize = 255;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reachable {
    pub address: SocketAddr,
    pub resolve_time: Duration,
    pub connect_time: Duration,
    /// The first line the server sent, with control characters removed.
    pub banner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unreachable {
    #[error("Could not find {host}: {reason}")]
    Name { host: String, reason: String },
    #[error("{host} was found, but connecting to port {port} failed: {reason}")]
    Port { host: String, port: u16, reason: String },
}

pub async fn probe(host: &str, port: u16) -> Result<Reachable, Unreachable> {
    let name_error = |reason: String| Unreachable::Name { host: host.to_owned(), reason };
    let started = Instant::now();
    let addresses: Vec<SocketAddr> = timeout(CONNECT_TIMEOUT, lookup_host((host, port)))
        .await
        .map_err(|_| name_error("the lookup timed out".to_owned()))?
        .map_err(|error| name_error(error.to_string()))?
        .collect();
    let resolve_time = started.elapsed();
    if addresses.is_empty() {
        return Err(name_error("it has no address".to_owned()));
    }

    let started = Instant::now();
    let port_error = |reason: String| Unreachable::Port { host: host.to_owned(), port, reason };
    let mut stream = timeout(CONNECT_TIMEOUT, dial(addresses))
        .await
        .map_err(|_| port_error("the connection timed out".to_owned()))?
        .map_err(|error| port_error(error.to_string()))?;
    let address = stream.peer_addr().map_err(|error| port_error(error.to_string()))?;
    let connect_time = started.elapsed();
    let banner = read_banner(&mut stream).await;
    Ok(Reachable { address, resolve_time, connect_time, banner })
}

async fn read_banner(stream: &mut TcpStream) -> Option<String> {
    let mut line = Vec::new();
    let read_line = async {
        let mut chunk = [0_u8; BANNER_LIMIT];
        while line.len() < BANNER_LIMIT && !line.contains(&b'\n') {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(count) => line.extend_from_slice(&chunk[..count]),
            }
        }
    };
    // Running out of time keeps whatever has already arrived.
    let _ = timeout(BANNER_WAIT, read_line).await;
    line.truncate(BANNER_LIMIT);
    let first = line.split(|byte| *byte == b'\n').next().unwrap_or_default();
    let text: String = String::from_utf8_lossy(first)
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    async fn listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    #[tokio::test]
    async fn reads_a_bounded_banner_without_control_characters() {
        let (listener, port) = listener().await;
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"SSH-2.0-\x1b[31mFixture\r\nmore").await.unwrap();
            std::future::pending::<()>().await;
        });
        let result = probe("127.0.0.1", port).await.unwrap();
        assert_eq!(result.banner.as_deref(), Some("SSH-2.0-[31mFixture"));
        assert_eq!(result.address.port(), port);
    }

    #[tokio::test]
    async fn a_silent_or_flooding_server_is_still_reachable() {
        let (listener, port) = listener().await;
        tokio::spawn(async move {
            let (silent, _) = listener.accept().await.unwrap();
            let (mut flooding, _) = listener.accept().await.unwrap();
            let _ = flooding.write_all(&[b'x'; 10_000]).await;
            std::future::pending::<()>().await;
            drop(silent);
        });
        assert_eq!(probe("127.0.0.1", port).await.unwrap().banner, None);
        assert_eq!(probe("127.0.0.1", port).await.unwrap().banner.unwrap().len(), BANNER_LIMIT);
    }

    #[tokio::test]
    async fn a_server_that_hangs_up_without_a_word_is_still_reachable() {
        let (listener, port) = listener().await;
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            stream.set_zero_linger().unwrap();
            // Linux says that connecting failed if this comes before anyone looks.
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        assert_eq!(probe("127.0.0.1", port).await.unwrap().banner, None);
    }

    #[tokio::test]
    async fn says_which_step_failed() {
        let (listener, port) = listener().await;
        drop(listener);
        let error = probe("127.0.0.1", port).await.unwrap_err();
        assert!(matches!(error, Unreachable::Port { .. }), "{error}");
        let error = probe("name with spaces", 22).await.unwrap_err();
        assert!(matches!(error, Unreachable::Name { .. }), "{error}");
    }
}
