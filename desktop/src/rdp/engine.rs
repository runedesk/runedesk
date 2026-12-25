//! The RDP client behind one attempt, on a thread of its own.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use ironrdp_client::config::Config;
use ironrdp_client::output_channel::{OutputEventReceiver, output_channel};
use ironrdp_client::rdp::{RdpClient, RdpInputEvent, RdpInputSender};
use ironrdp_pdu::rdp::server_error_info::ErrorInfo;
use ironrdp_session::{GracefulDisconnectReason, SessionResult};
use parking_lot::Mutex;
use tokio::sync::mpsc::error::TrySendError;
use tokio::time::sleep;

use super::clipboard::Clipboard;
use super::failure;
use crate::screen::Clip;

/// How many events may wait. Pictures are among them, so a slow window slows the
/// server down instead of filling the memory.
const EVENTS: usize = 16;
/// How long input waits before it asks a busy client again.
const FULL: Duration = Duration::from_millis(5);

/// Runs until it says so, or until this is dropped.
pub struct Engine {
    pub input: RdpInputSender,
    pub clipboard: Clipboard,
    /// Ends once the client is gone.
    pub events: OutputEventReceiver,
    /// Why the server ended the session, if it said so.
    farewell: Arc<Mutex<Option<ErrorInfo>>>,
}

impl Engine {
    /// `copied` takes what somebody copies over there.
    pub fn start(
        config: Config,
        copied: impl Fn(Clip) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (sender, events) = output_channel(EVENTS);
        let farewell = Arc::<Mutex<_>>::default();
        let note = farewell.clone();
        let client = RdpClient::new(config, sender)
            .with_desktop_updates()
            .with_server_error_info_handler(Box::new(move |info| *note.lock() = Some(info)));
        let input = client.input_sender();
        let clipboard = Clipboard::new(input.clone(), copied);
        let client = client.with_cliprdr_backend_factory(Box::new(clipboard.clone()));
        // What the client does cannot move between threads.
        std::thread::Builder::new().name("rdp".to_owned()).spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            // Without a runtime nothing is sent, and that ends the events too.
            if let Ok(runtime) = runtime {
                runtime.block_on(client.run());
            }
        })?;
        Ok(Self { input, clipboard, events, farewell })
    }

    /// Why the session is over, unless somebody here wanted that.
    pub fn over(&self, result: SessionResult<GracefulDisconnectReason>) -> Option<String> {
        match (result, *self.farewell.lock()) {
            (Ok(_), Some(info)) => Some(failure::farewell(info)),
            (Ok(GracefulDisconnectReason::Other(reason)), None) => Some(reason),
            (Ok(_), None) => None,
            (Err(error), _) => Some(match failure::io_reason(&error) {
                Some(reason) => format!("The connection was lost: {reason}"),
                None => format!("The remote desktop failed: {}", error.report()),
            }),
        }
    }

    /// Hangs up and waits until the client is gone.
    pub async fn finished(mut self) {
        self.input.request_close();
        while self.events.recv().await.is_some() {}
    }
}

/// Waits until the client takes this. Returns whether it is still there.
pub async fn send(input: &RdpInputSender, mut event: RdpInputEvent) -> bool {
    loop {
        event = match input.try_send(event) {
            Ok(()) => return true,
            Err(TrySendError::Closed(_)) => return false,
            Err(TrySendError::Full(event)) => event,
        };
        // It does not say when there is room again.
        sleep(FULL).await;
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.input.request_close();
    }
}
