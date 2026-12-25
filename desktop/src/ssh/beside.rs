//! Runs scripts on the server beside its shell, on channels of their own.

use russh::client::{Handle, Msg};
use russh::{Channel, Error};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

use super::handler::Handler;
use super::{READY_WITHIN, describe};

/// Has `talk` use a channel whenever `wanted` last said so, until it cannot say
/// so any more. `talk` returns why it cannot go on, and `gave_up` hears of that.
pub async fn serve<Talk: Future<Output = String>>(
    connection: &Handle<Handler>,
    mut wanted: UnboundedReceiver<bool>,
    talk: impl Fn(Channel<Msg>) -> Talk,
    gave_up: impl Fn(String),
) {
    // A channel that comes too late for one try is there for the next one.
    let mut opening = None;
    while let Some(is_wanted) = wanted.recv().await {
        if !is_wanted {
            continue;
        }
        let open = opening.get_or_insert_with(|| Box::pin(connection.channel_open_session()));
        let opened = tokio::select! {
            opened = timeout(READY_WITHIN, open) => opened,
            () = until_unwanted(&mut wanted) => continue,
        };
        if opened.is_ok() {
            opening = None;
        }
        let ended = match opened {
            Ok(Ok(channel)) => tokio::select! {
                reason = talk(channel) => Some(reason),
                () = until_unwanted(&mut wanted) => None,
            },
            Ok(Err(Error::ChannelOpenFailure(_))) => {
                Some("The server does not open another channel for this session.".to_owned())
            }
            Ok(Err(error)) => Some(describe(&error)),
            Err(_) => {
                let seconds = READY_WITHIN.as_secs();
                Some(format!("The server did not open another channel within {seconds} seconds."))
            }
        };
        if let Some(reason) = ended {
            gave_up(reason);
        }
    }
}

async fn until_unwanted(wanted: &mut UnboundedReceiver<bool>) {
    while wanted.recv().await == Some(true) {}
}
