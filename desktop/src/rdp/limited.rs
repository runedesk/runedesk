//! Channels that end the session when a server sends too much at once. The library
//! would keep up to 4 GB for one message otherwise.

use ironrdp_core::impl_as_any;
use ironrdp_pdu::PduResult;
use ironrdp_pdu::gcc::ChannelName;
use ironrdp_rdpdr::Rdpdr;
use ironrdp_rdpdr::backend::RdpdrBackend;
use ironrdp_rdpdr::pdu::efs::{
    AnyIoCtlCode, DecodedDeviceControlRequest, DeviceControlRequest, ServerDeviceAnnounceResponse,
    ServerDriveIoRequest,
};
use ironrdp_rdpdr::pdu::esc::{ScardCall, ScardIoCtlCode};
use ironrdp_rdpsnd::client::Rdpsnd;
use ironrdp_svc::{CompressionCondition, SvcClientProcessor, SvcMessage, SvcProcessor};

use super::pieces;

/// Far more than a server plays in one piece.
const LARGEST_SOUND: usize = 16 * 1024 * 1024;
/// What a program over there saves with one call arrives in one piece too, and a real
/// Windows does that with files of any size. Those that copy take a megabyte at a time.
const LARGEST_FILE: usize = 512 * 1024 * 1024;

/// The channel for sound.
#[derive(Debug)]
pub struct Sound(pub Rdpsnd);

impl_as_any!(Sound);

impl SvcProcessor for Sound {
    fn channel_name(&self) -> ChannelName {
        self.0.channel_name()
    }

    fn compression_condition(&self) -> CompressionCondition {
        self.0.compression_condition()
    }

    fn max_message_size(&self) -> Option<usize> {
        Some(LARGEST_SOUND)
    }

    fn start(&mut self) -> PduResult<Vec<SvcMessage>> {
        self.0.start()
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        self.0.process(payload)
    }
}

impl SvcClientProcessor for Sound {}

/// What answers for a shared folder.
#[derive(Debug)]
pub struct Folder(pub Box<dyn RdpdrBackend>);

impl_as_any!(Folder);

/// Everything goes to the backend, except for what is too large.
impl RdpdrBackend for Folder {
    fn max_filesystem_message_size(&self) -> Option<usize> {
        Some(LARGEST_FILE)
    }

    fn supports_drive_security(&self) -> bool {
        self.0.supports_drive_security()
    }

    fn reset(&mut self) -> PduResult<()> {
        self.0.reset()
    }

    fn restore_drive(&mut self, device: u32) -> PduResult<()> {
        self.0.restore_drive(device)
    }

    fn handle_server_device_announce_response(
        &mut self,
        response: ServerDeviceAnnounceResponse,
    ) -> PduResult<()> {
        self.0.handle_server_device_announce_response(response)
    }

    fn handle_scard_call(
        &mut self,
        request: DeviceControlRequest<ScardIoCtlCode>,
        call: ScardCall,
    ) -> PduResult<Vec<SvcMessage>> {
        self.0.handle_scard_call(request, call)
    }

    fn handle_drive_io_request(
        &mut self,
        request: ServerDriveIoRequest,
    ) -> PduResult<Vec<SvcMessage>> {
        pieces::handle(self.0.as_mut(), request, LARGEST_FILE)
    }

    fn handle_drive_device_control(
        &mut self,
        request: DecodedDeviceControlRequest<AnyIoCtlCode>,
    ) -> PduResult<Vec<SvcMessage>> {
        self.0.handle_drive_device_control(request)
    }

    fn poll_deferred_messages(&mut self) -> PduResult<Vec<SvcMessage>> {
        self.0.poll_deferred_messages()
    }

    fn handle_user_logged_on(&mut self, channel: &mut Rdpdr) -> PduResult<Vec<SvcMessage>> {
        self.0.handle_user_logged_on(channel)
    }
}

#[cfg(test)]
mod tests {
    use ironrdp_rdpdr::NoopRdpdrBackend;
    use ironrdp_rdpsnd::client::NoopRdpsndBackend;
    use ironrdp_svc::StaticVirtualChannel;

    use super::*;

    #[test]
    fn a_message_is_refused_before_it_has_arrived() {
        let sound = Sound(Rdpsnd::new(Box::new(NoopRdpsndBackend)));
        let folder = Rdpdr::new(Box::new(Folder(Box::new(NoopRdpdrBackend))), String::new());
        let begins = |channel: &mut StaticVirtualChannel, length: usize| {
            let length = u32::try_from(length).unwrap();
            // The first four bytes of it.
            let part = [length.to_le_bytes(), 1_u32.to_le_bytes(), [0; 4]].concat();
            channel.process(&part).is_ok()
        };
        for (mut channel, largest) in [
            (StaticVirtualChannel::new(sound), LARGEST_SOUND),
            (StaticVirtualChannel::new(folder), LARGEST_FILE),
        ] {
            assert!(!begins(&mut channel, largest + 1));
            assert!(begins(&mut channel, largest));
        }
    }
}
