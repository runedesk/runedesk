//! What the computer with the remote desktop gets of the client's: its
//! loudspeakers and its folders.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ironrdp_core::impl_as_any;
use ironrdp_pdu::PduResult;
use ironrdp_rdpdr::pdu::efs::{
    ClientDriveLockControlResponse, ClientDriveNotifyChangeDirectoryResponse,
    ClientDriveQueryDirectoryResponse, ClientDriveQueryInformationResponse,
    ClientDriveQuerySecurityResponse, ClientDriveQueryVolumeInformationResponse,
    ClientDriveSetInformationResponse, ClientDriveSetSecurityResponse, CreateDisposition,
    CreateOptions, DesiredAccess, DeviceAnnounceHeader, DeviceCloseResponse, DeviceControlResponse,
    DeviceCreateResponse, DeviceFlushBuffersResponse, DeviceIoResponse, DeviceReadResponse,
    DeviceWriteResponse, NtStatus,
};
use ironrdp_rdpdr::server::{RdpdrServerBackend, RdpdrServerMessage};
use ironrdp_rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp_rdpsnd::server::{
    NegotiatedFormat, RdpsndError, RdpsndServerHandler, RdpsndServerMessage,
};
use ironrdp_server::{RdpdrServerFactory, ServerEvent, ServerEventSender, SoundServerFactory};
use tokio::sync::mpsc::UnboundedSender;

type Sender = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;

fn send(to: &Sender, event: ServerEvent) {
    let to = to.lock().unwrap();
    assert!(to.as_ref().expect("the server is there").send(event).is_ok());
}

/// The sound of the desktop.
#[derive(Clone, Debug, Default)]
pub struct Sound {
    server: Sender,
    heard: Arc<Mutex<Heard>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    /// Whether the client plays what comes.
    pub listens: bool,
    /// How many pieces it has played.
    pub pieces: usize,
}

impl Sound {
    pub fn heard(&self) -> Heard {
        *self.heard.lock().unwrap()
    }

    /// Plays a twentieth of a second of nothing, so that nobody hears the tests.
    pub fn play_silence(&self) {
        let piece = RdpsndServerMessage::Wave(vec![0; 44_100 / 20 * 4], 0);
        send(&self.server, ServerEvent::Rdpsnd(piece));
    }
}

impl ServerEventSender for Sound {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        *self.server.lock().unwrap() = Some(sender);
    }
}

impl SoundServerFactory for Sound {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        let format = AudioFormat {
            format: WaveFormat::PCM,
            n_channels: 2,
            n_samples_per_sec: 44_100,
            n_avg_bytes_per_sec: 44_100 * 4,
            n_block_align: 4,
            bits_per_sample: 16,
            data: None,
        };
        Box::new(Speaker { heard: self.heard.clone(), formats: [format] })
    }
}

#[derive(Debug)]
struct Speaker {
    heard: Arc<Mutex<Heard>>,
    formats: [AudioFormat; 1],
}

impl RdpsndServerHandler for Speaker {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formats
    }

    fn choose_format<'a>(&mut self, all: &'a [NegotiatedFormat]) -> Option<&'a NegotiatedFormat> {
        all.first()
    }

    fn start(&mut self, _: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        self.heard.lock().unwrap().listens = true;
        Ok(())
    }

    fn wave_confirm(&mut self, _: u8, _: u16) {
        self.heard.lock().unwrap().pieces += 1;
    }

    fn stop(&mut self) {}
}

/// The folders of the client.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    server: Sender,
    state: Arc<(Mutex<State>, Condvar)>,
}

#[derive(Debug, Default)]
struct State {
    /// Whether the client uses the channel for them.
    is_open: bool,
    names: Vec<String>,
    /// What the client said to the last request: how it went, the file, and what it
    /// read.
    answer: Option<(NtStatus, u32, Vec<u8>)>,
}

/// How the client numbers the first one.
const DEVICE: u32 = 1;

impl Folders {
    pub fn is_open(&self) -> bool {
        self.state.0.lock().unwrap().is_open
    }

    pub fn names(&self) -> Vec<String> {
        self.state.0.lock().unwrap().names.clone()
    }

    /// Everything in a file.
    pub fn read(&self, path: &str) -> Result<Vec<u8>, NtStatus> {
        let access = DesiredAccess::FILE_READ_DATA_OR_FILE_LIST_DIRECTORY;
        let file_id = self.open(path, access, CreateDisposition::FILE_OPEN)?;
        // Like a program that wants all of it, however much that is.
        let (device_id, length, offset) = (DEVICE, u32::MAX, 0);
        let read = self.ask(RdpdrServerMessage::Read { device_id, file_id, length, offset });
        self.close(file_id);
        read.map(|(_, bytes)| bytes)
    }

    /// Makes a new file.
    pub fn write(&self, path: &str, data: &[u8]) -> Result<(), NtStatus> {
        let access = DesiredAccess::FILE_WRITE_DATA_OR_FILE_ADD_FILE;
        let file_id = self.open(path, access, CreateDisposition::FILE_CREATE)?;
        let (device_id, data, offset) = (DEVICE, data.to_vec(), 0);
        let written = self.ask(RdpdrServerMessage::Write { device_id, file_id, data, offset });
        self.close(file_id);
        written.map(|_| ())
    }

    fn open(
        &self,
        path: &str,
        desired_access: DesiredAccess,
        create_disposition: CreateDisposition,
    ) -> Result<u32, NtStatus> {
        let request = RdpdrServerMessage::Create {
            device_id: DEVICE,
            path: path.to_owned(),
            desired_access,
            create_disposition,
            create_options: CreateOptions::FILE_NON_DIRECTORY_FILE,
        };
        self.ask(request).map(|(file_id, _)| file_id)
    }

    fn close(&self, file_id: u32) {
        self.ask(RdpdrServerMessage::Close { device_id: DEVICE, file_id }).unwrap();
    }

    fn ask(&self, request: RdpdrServerMessage) -> Result<(u32, Vec<u8>), NtStatus> {
        send(&self.server, ServerEvent::Rdpdr(request));
        let (state, answered) = &*self.state;
        let state = state.lock().unwrap();
        let patience = Duration::from_secs(10);
        let is_waiting = |state: &mut State| state.answer.is_none();
        let (mut state, _) = answered.wait_timeout_while(state, patience, is_waiting).unwrap();
        let (status, file, bytes) = state.answer.take().expect("an answer in time");
        if status == NtStatus::SUCCESS { Ok((file, bytes)) } else { Err(status) }
    }

    fn answer(&self, reply: &DeviceIoResponse, file: u32, bytes: Vec<u8>) {
        self.state.0.lock().unwrap().answer = Some((reply.io_status, file, bytes));
        self.state.1.notify_all();
    }
}

impl ServerEventSender for Folders {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        *self.server.lock().unwrap() = Some(sender);
    }
}

impl RdpdrServerFactory for Folders {
    fn build_backend(&self) -> Box<dyn RdpdrServerBackend> {
        Box::new(self.clone())
    }
}

impl_as_any!(Folders);

/// Nobody here asks for these.
macro_rules! never {
    ($($name:ident: $response:ty,)*) => {
        $(fn $name(&mut self, _: &$response) -> PduResult<()> {
            Ok(())
        })*
    };
}

impl RdpdrServerBackend for Folders {
    fn on_device_announce(&mut self, devices: &[DeviceAnnounceHeader]) -> Vec<(u32, bool)> {
        let names = devices.iter().map(|it| it.preferred_dos_name().to_owned());
        self.state.0.lock().unwrap().names.extend(names);
        devices.iter().map(|device| (device.device_id(), true)).collect()
    }

    fn on_create_complete(&mut self, response: &DeviceCreateResponse) -> PduResult<()> {
        self.answer(&response.device_io_reply, response.file_id, Vec::new());
        Ok(())
    }

    fn on_read_complete(&mut self, response: &DeviceReadResponse) -> PduResult<()> {
        self.answer(&response.device_io_reply, 0, response.read_data.clone());
        Ok(())
    }

    fn on_write_complete(&mut self, response: &DeviceWriteResponse) -> PduResult<()> {
        self.answer(&response.device_io_reply, 0, Vec::new());
        Ok(())
    }

    fn on_close_complete(&mut self, response: &DeviceCloseResponse) -> PduResult<()> {
        self.answer(&response.device_io_response, 0, Vec::new());
        Ok(())
    }

    fn on_device_remove(&mut self, _: &[u32]) {}

    fn on_client_name(&mut self, _: &str) {
        self.state.0.lock().unwrap().is_open = true;
    }

    never! {
        on_flush_buffers_complete: DeviceFlushBuffersResponse,
        on_device_control_complete: DeviceControlResponse,
        on_query_information_complete: ClientDriveQueryInformationResponse,
        on_set_information_complete: ClientDriveSetInformationResponse,
        on_query_directory_complete: ClientDriveQueryDirectoryResponse,
        on_notify_change_directory_complete: ClientDriveNotifyChangeDirectoryResponse,
        on_query_volume_information_complete: ClientDriveQueryVolumeInformationResponse,
        on_lock_control_complete: ClientDriveLockControlResponse,
        on_query_security_complete: ClientDriveQuerySecurityResponse,
        on_set_security_complete: ClientDriveSetSecurityResponse,
    }
}
