//! The clipboard of the computer with the remote desktop.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_core::impl_as_any;
use ironrdp_server::{CliprdrServerFactory, ServerEvent, ServerEventSender};
use tokio::sync::mpsc::UnboundedSender;

pub const TEXT: ClipboardFormatId = ClipboardFormatId::CF_UNICODETEXT;
pub const PICTURE: ClipboardFormatId = ClipboardFormatId::CF_DIB;

#[derive(Clone, Debug, Default)]
pub struct Clipboard(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    server: Option<UnboundedSender<ServerEvent>>,
    text: String,
    picture: Vec<u8>,
    /// The last thing the client was asked for.
    asked: Option<ClipboardFormatId>,
    log: Vec<Said>,
    hesitation: Duration,
}

/// What a client had to say about its clipboard or this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// What it can do.
    Capable,
    /// Somebody copied something there, in these formats.
    Offered(Vec<ClipboardFormatId>),
    /// Somebody wants to paste this kind of thing there.
    Wanted(ClipboardFormatId),
    /// The answer to [`Clipboard::paste`].
    Pasted(Option<String>),
    /// The same, for a picture. These are the bytes that Windows would get.
    PastedPicture(Vec<u8>),
}

impl Clipboard {
    /// Everything since the client connected for the first time.
    pub fn log(&self) -> Vec<Said> {
        self.0.lock().unwrap().log.clone()
    }

    /// Has the server take this long to say that it knows what somebody copied.
    pub fn hesitate(&self, time: Duration) {
        self.0.lock().unwrap().hesitation = time;
    }

    /// Somebody copies a picture at this computer. These are the bytes that Windows has.
    pub fn copy_picture(&self, picture: Vec<u8>) {
        self.0.lock().unwrap().picture = picture;
        self.copy("", &[PICTURE]);
    }

    /// Somebody copies something at this computer.
    pub fn copy(&self, text: &str, formats: &[ClipboardFormatId]) {
        self.0.lock().unwrap().text = text.to_owned();
        let formats = formats.iter().map(|format| ClipboardFormat::new(*format)).collect();
        self.send(ClipboardMessage::SendInitiateCopy(formats));
    }

    /// Asks the client for what somebody copied there.
    pub fn paste(&self, format: ClipboardFormatId) {
        self.0.lock().unwrap().asked = Some(format);
        self.send(ClipboardMessage::SendInitiatePaste(format));
    }

    fn send(&self, message: ClipboardMessage) {
        let state = self.0.lock().unwrap();
        let server = state.server.as_ref().expect("the server is there");
        assert!(server.send(ServerEvent::Clipboard(message)).is_ok());
    }

    fn note(&self, said: Said) {
        self.0.lock().unwrap().log.push(said);
    }
}

impl CliprdrServerFactory for Clipboard {}

impl ServerEventSender for Clipboard {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.0.lock().unwrap().server = Some(sender);
    }
}

impl CliprdrBackendFactory for Clipboard {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(self.clone())
    }
}

impl_as_any!(Clipboard);

impl CliprdrBackend for Clipboard {
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        self.note(Said::Offered(formats.iter().map(ClipboardFormat::id).collect()));
        let hesitation = self.0.lock().unwrap().hesitation;
        std::thread::sleep(hesitation);
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        self.note(Said::Wanted(request.format));
        let state = self.0.lock().unwrap();
        let response = if request.format == PICTURE {
            OwnedFormatDataResponse::new_data(state.picture.clone())
        } else {
            OwnedFormatDataResponse::new_unicode_string(&state.text)
        };
        drop(state);
        self.send(ClipboardMessage::SendFormatData(response));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let asked = self.0.lock().unwrap().asked;
        self.note(if response.is_error() {
            Said::Pasted(None)
        } else if asked == Some(PICTURE) {
            Said::PastedPicture(response.data().to_vec())
        } else {
            Said::Pasted(Some(response.to_unicode_string().unwrap()))
        });
    }

    fn on_request_format_list(&mut self) {}

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {
        self.note(Said::Capable);
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}
