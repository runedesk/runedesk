//! The clipboard that this computer and the server share. Text and pictures go across.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use ironrdp_client::rdp::{CliprdrBackendFactory, RdpInputSender};
use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_core::impl_as_any;
use parking_lot::Mutex;

use super::picture;
use crate::screen::Clip;
use crate::vault::Secret;

/// The most that a server may send at once, in bytes. More than that ends the
/// session, or a server could fill the memory.
const LARGEST: usize = 128 * 1024 * 1024;
/// The one kind of text that every server understands.
const TEXT: ClipboardFormatId = ClipboardFormatId::CF_UNICODETEXT;
/// The one kind of picture that every server understands.
const PICTURE: ClipboardFormatId = ClipboardFormatId::CF_DIB;

/// This computer's end. A clip can be a password, so nothing here prints it.
#[derive(Clone)]
pub struct Clipboard(Arc<End>);

struct End {
    server: RdpInputSender,
    /// Takes what somebody copied over there.
    copied: Box<dyn Fn(Clip) + Send + Sync>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// What somebody can paste over there.
    clip: Option<Clip>,
    /// Whether the server listens. Until then nothing may be announced.
    is_open: bool,
    /// Whether the server has yet to hear of the clip.
    is_new: bool,
    /// Whether the clipboard over there is the one from here. Otherwise somebody has
    /// copied something over there since.
    is_ours: bool,
    /// What the server was asked for and has not sent yet, in this order. `None` is no
    /// longer wanted, because something newer was copied here.
    owed: VecDeque<Option<ClipboardFormatId>>,
}

impl Clipboard {
    pub fn new(server: RdpInputSender, copied: impl Fn(Clip) + Send + Sync + 'static) -> Self {
        Self(Arc::new(End { server, copied: Box::new(copied), state: Mutex::default() }))
    }

    /// Lets people paste a clip from here, or not any more. Then what they copied over
    /// there stays.
    pub fn offer(&self, clip: Option<Clip>) {
        let mut state = self.0.state.lock();
        let concerns_server = clip.is_some() || state.is_ours;
        state.clip = clip;
        if !concerns_server {
            return;
        }
        state.owed.iter_mut().for_each(|owed| *owed = None);
        state.is_new = true;
        if state.is_open {
            self.announce(&mut state);
        }
    }

    /// The server hears whether there is a clip, and asks for it when it needs it.
    fn announce(&self, state: &mut State) {
        state.is_new = false;
        state.is_ours = state.clip.is_some();
        let format = state.clip.as_ref().map(|clip| match clip {
            Clip::Text(_) => TEXT,
            Clip::Picture(_) => PICTURE,
        });
        let formats = format.into_iter().map(ClipboardFormat::new).collect();
        self.send(ClipboardMessage::SendInitiateCopy(formats));
    }

    fn send(&self, message: ClipboardMessage) {
        // Once the session is over, nobody needs it.
        let _ = self.0.server.send_clipboard(message);
    }
}

impl fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Clipboard(hidden)")
    }
}

impl CliprdrBackendFactory for Clipboard {
    /// Called for each connection, also when the client connects again by itself.
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        let mut state = self.0.state.lock();
        (state.is_open, state.owed) = (false, VecDeque::new());
        drop(state);
        Box::new(self.clone())
    }
}

impl_as_any!(Clipboard);

impl CliprdrBackend for Clipboard {
    fn max_message_size(&self) -> Option<usize> {
        Some(LARGEST)
    }

    /// Only for files, which nobody offers.
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_request_format_list(&mut self) {
        self.announce(&mut self.0.state.lock());
    }

    fn on_ready(&mut self) {
        let mut state = self.0.state.lock();
        state.is_open = true;
        // Somebody copied something while the server was thinking.
        if state.is_new {
            self.announce(&mut state);
        }
    }

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let mut state = self.0.state.lock();
        state.is_ours = false;
        // Cells of a table are both. As text they can be pasted anywhere.
        let is_there = |wanted: &ClipboardFormatId| formats.iter().any(|it| it.id() == *wanted);
        if let Some(format) = [TEXT, PICTURE].into_iter().find(is_there) {
            state.owed.push_back(Some(format));
            self.send(ClipboardMessage::SendInitiatePaste(format));
        }
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let asked = self.0.state.lock().owed.front().copied().flatten();
        let clip = asked.filter(|_| !response.is_error()).and_then(|format| {
            if format == PICTURE {
                let picture = picture::decoded(response.data())?;
                return Some(Clip::Picture(Arc::new(picture)));
            }
            let text = decoded(response.data());
            (!text.is_empty()).then(|| Clip::Text(Secret::new(text)))
        });
        let mut state = self.0.state.lock();
        // Reading a large picture takes a while, so this may have changed.
        let is_wanted = state.owed.pop_front().flatten().is_some();
        if let Some(clip) = clip.filter(|_| is_wanted) {
            state.clip = Some(clip.clone());
            drop(state);
            (self.0.copied)(clip);
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let clip = self.0.state.lock().clip.clone();
        let response = match clip {
            Some(Clip::Text(text)) if request.format == TEXT => Some(encoded(text.expose())),
            Some(Clip::Picture(picture)) if request.format == PICTURE => {
                picture::encoded(&picture).map(OwnedFormatDataResponse::new_data)
            }
            _ => None,
        };
        let response = response.unwrap_or_else(OwnedFormatDataResponse::new_error);
        self.send(ClipboardMessage::SendFormatData(response));
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    // Nobody here asks for files, and the library refuses to hand out any.
    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}

/// Lines end as they do on Windows, also if they did not here.
fn encoded(text: &str) -> OwnedFormatDataResponse {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    OwnedFormatDataResponse::new_unicode_string(&text)
}

/// Whatever stands before the first zero.
fn decoded(data: &[u8]) -> String {
    let units = data.as_chunks().0.iter().map(|pair| u16::from_le_bytes(*pair));
    let characters = char::decode_utf16(units.take_while(|unit| *unit != 0));
    characters.map(|it| it.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

#[cfg(test)]
mod tests {
    use egui::{Color32, ColorImage};

    use super::*;

    #[test]
    fn only_clips_that_were_asked_for_count() {
        let (server, _events) = RdpInputSender::channel(1);
        let copied = Arc::<Mutex<Vec<Clip>>>::default();
        let log = copied.clone();
        let mut clipboard = Clipboard::new(server, move |clip| log.lock().push(clip));
        let send = |clipboard: &mut Clipboard, text| {
            let text = OwnedFormatDataResponse::new_unicode_string(text);
            clipboard.on_format_data_response(text);
        };
        send(&mut clipboard, "unasked");
        // The next copies come before the answer to the first.
        for format in [TEXT, TEXT, PICTURE] {
            clipboard.on_remote_copy(&[ClipboardFormat::new(format)]);
        }
        for text in ["one", "two"] {
            send(&mut clipboard, text);
        }
        let picture = ColorImage::filled([2, 2], Color32::RED);
        let data = picture::encoded(&picture).unwrap();
        clipboard.on_format_data_response(OwnedFormatDataResponse::new_data(data));
        send(&mut clipboard, "three");
        let text = |text: &str| Clip::Text(Secret::new(text.to_owned()));
        assert_eq!(*copied.lock(), [text("one"), text("two"), Clip::Picture(Arc::new(picture))]);
    }

    #[test]
    fn a_late_answer_does_not_replace_what_was_copied_here_since() {
        let (server, _events) = RdpInputSender::channel(1);
        let copied = Arc::<Mutex<Vec<Clip>>>::default();
        let log = copied.clone();
        let mut clipboard = Clipboard::new(server, move |clip| log.lock().push(clip));
        clipboard.on_ready();
        let answer = |clipboard: &mut Clipboard, text| {
            let text = OwnedFormatDataResponse::new_unicode_string(text);
            clipboard.on_format_data_response(text);
        };
        clipboard.on_remote_copy(&[ClipboardFormat::new(TEXT)]);
        let newer = Clip::Text(Secret::new("from here".to_owned()));
        clipboard.offer(Some(newer.clone()));
        answer(&mut clipboard, "older");
        assert_eq!(clipboard.0.state.lock().clip, Some(newer.clone()), "the server can ask for it");
        assert_eq!(*copied.lock(), [], "and the clipboard here keeps it");

        // Nor does it come back once the newer one is gone.
        clipboard.on_remote_copy(&[ClipboardFormat::new(TEXT)]);
        clipboard.offer(Some(newer));
        clipboard.offer(None);
        clipboard.on_remote_copy(&[ClipboardFormat::new(TEXT)]);
        answer(&mut clipboard, "older");
        assert_eq!(*copied.lock(), []);
        answer(&mut clipboard, "newest");
        assert_eq!(*copied.lock(), [Clip::Text(Secret::new("newest".to_owned()))]);
    }

    #[test]
    fn lines_end_with_two_characters_over_there() {
        for text in ["one\ntwo\n", "one\r\ntwo\r\n", "one\r\ntwo\n"] {
            let sent = encoded(text);
            assert_eq!(decoded(sent.data()), "one\r\ntwo\r\n");
        }
    }

    #[test]
    fn a_server_can_send_any_bytes() {
        let units = |units: &[u16]| units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        let cases: [(Vec<u8>, &str); 5] = [
            (vec![], ""),
            (units(&[0x62, 0x1F, 0]), "b\u{1F}"),
            (units(&[0x62, 0, 0x63]), "b"),
            // Half of a pair, and half of a character.
            (units(&[0x62, 0xD83D]), "b\u{FFFD}"),
            (vec![0x62, 0, 0x63], "b"),
        ];
        for (data, text) in cases {
            assert_eq!(decoded(&data), text);
        }
    }

    #[test]
    fn every_character_gets_across() {
        assert_eq!(decoded(encoded("búnker 東京 🔑").data()), "búnker 東京 🔑");
    }
}
