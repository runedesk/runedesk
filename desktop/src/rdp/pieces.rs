//! Large files in the shared folder. A program on Windows reads or writes any amount at
//! once, and all of it arrives as one request. The library refuses more than a megabyte.

use ironrdp_core::{DecodeResult, ReadCursor};
use ironrdp_pdu::{PduResult, decode_err, encode_err, pdu_other_err};
use ironrdp_rdpdr::backend::RdpdrBackend;
use ironrdp_rdpdr::pdu::efs::{
    DeviceIoResponse, DeviceReadRequest, DeviceReadResponse, DeviceWriteRequest,
    DeviceWriteResponse, NtStatus, ServerDriveIoRequest,
};
use ironrdp_rdpdr::pdu::{RdpdrPdu, SharedHeader};
use ironrdp_svc::SvcMessage;

/// The most that the library reads or writes at once.
const PIECE: usize = 1024 * 1024;
/// Stands for the end of the file, wherever that is.
const AT_THE_END: u64 = u64::MAX;

/// Has the backend answer, with several requests if this one is too large for it. No
/// more than `most` bytes are read.
pub fn handle(
    backend: &mut dyn RdpdrBackend,
    request: ServerDriveIoRequest,
    most: usize,
) -> PduResult<Vec<SvcMessage>> {
    let answer = match request {
        ServerDriveIoRequest::DeviceReadRequest(request) if request.length as usize > PIECE => {
            RdpdrPdu::DeviceReadResponse(read(backend, &request, most)?)
        }
        ServerDriveIoRequest::DeviceWriteRequest(request) if request.write_data.len() > PIECE => {
            RdpdrPdu::DeviceWriteResponse(write(backend, &request)?)
        }
        request => return backend.handle_drive_io_request(request),
    };
    Ok(vec![answer.into()])
}

fn read(
    backend: &mut dyn RdpdrBackend,
    request: &DeviceReadRequest,
    most: usize,
) -> PduResult<DeviceReadResponse> {
    let wanted = most.min(request.length as usize);
    let mut read_data = Vec::new();
    let mut status = NtStatus::SUCCESS;
    while read_data.len() < wanted {
        let length = PIECE.min(wanted - read_data.len());
        let piece = ServerDriveIoRequest::DeviceReadRequest(DeviceReadRequest {
            device_io_request: request.device_io_request.clone(),
            length: length as u32,
            offset: request.offset.saturating_add(read_data.len() as u64),
        });
        let answer = ask(backend, piece, DeviceReadResponse::decode)?;
        status = answer.device_io_reply.io_status;
        read_data.extend_from_slice(&answer.read_data);
        if status != NtStatus::SUCCESS || answer.read_data.len() < length {
            break;
        }
    }
    // The file was over right after a piece.
    if status == NtStatus::END_OF_FILE && !read_data.is_empty() {
        status = NtStatus::SUCCESS;
    }
    if status != NtStatus::SUCCESS {
        read_data.clear();
    }
    let device_io_reply = DeviceIoResponse::new(request.device_io_request.clone(), status);
    Ok(DeviceReadResponse { device_io_reply, read_data })
}

fn write(
    backend: &mut dyn RdpdrBackend,
    request: &DeviceWriteRequest,
) -> PduResult<DeviceWriteResponse> {
    let mut length = 0;
    let mut status = NtStatus::SUCCESS;
    for data in request.write_data.chunks(PIECE) {
        let offset = match request.offset {
            AT_THE_END => AT_THE_END,
            offset => offset.saturating_add(u64::from(length)),
        };
        let piece = ServerDriveIoRequest::DeviceWriteRequest(DeviceWriteRequest {
            device_io_request: request.device_io_request.clone(),
            offset,
            write_data: data.to_vec(),
        });
        let answer = ask(backend, piece, DeviceWriteResponse::decode)?;
        status = answer.device_io_reply.io_status;
        if status != NtStatus::SUCCESS {
            length = 0;
            break;
        }
        length += answer.length;
        if (answer.length as usize) < data.len() {
            break;
        }
    }
    let device_io_reply = DeviceIoResponse::new(request.device_io_request.clone(), status);
    Ok(DeviceWriteResponse { device_io_reply, length })
}

/// The backend only gives its answer in the form that goes to the server.
fn ask<T>(
    backend: &mut dyn RdpdrBackend,
    request: ServerDriveIoRequest,
    decode: impl FnOnce(DeviceIoResponse, &mut ReadCursor<'_>) -> DecodeResult<T>,
) -> PduResult<T> {
    let answers = backend.handle_drive_io_request(request)?;
    let [answer] = answers.as_slice() else {
        return Err(pdu_other_err!("shared folder", "not one answer to one request"));
    };
    let bytes = answer.encode_unframed_pdu().map_err(|error| encode_err!(error))?;
    let mut source = ReadCursor::new(&bytes);
    SharedHeader::decode(&mut source)
        .and_then(|_| DeviceIoResponse::decode(&mut source))
        .and_then(|reply| decode(reply, &mut source))
        .map_err(|error| decode_err!(error))
}

#[cfg(test)]
mod tests {
    use ironrdp_core::impl_as_any;
    use ironrdp_rdpdr::pdu::efs::{
        AnyIoCtlCode, DecodedDeviceControlRequest, DeviceControlRequest, DeviceIoRequest,
        MajorFunction, MinorFunction, ServerDeviceAnnounceResponse,
    };
    use ironrdp_rdpdr::pdu::esc::{ScardCall, ScardIoCtlCode};

    use super::*;

    /// One file on a disk with little room.
    #[derive(Debug, Default)]
    struct Disk {
        file: Vec<u8>,
        room: usize,
        requests: usize,
    }

    impl_as_any!(Disk);

    impl RdpdrBackend for Disk {
        fn handle_drive_io_request(
            &mut self,
            request: ServerDriveIoRequest,
        ) -> PduResult<Vec<SvcMessage>> {
            self.requests += 1;
            let answer = match request {
                ServerDriveIoRequest::DeviceReadRequest(request) => {
                    assert!(request.length as usize <= PIECE);
                    let rest = self.file.get(request.offset as usize..).unwrap_or_default();
                    let read_data = rest[..rest.len().min(request.length as usize)].to_vec();
                    let is_over = read_data.is_empty();
                    let status = if is_over { NtStatus::END_OF_FILE } else { NtStatus::SUCCESS };
                    let device_io_reply = DeviceIoResponse::new(request.device_io_request, status);
                    RdpdrPdu::DeviceReadResponse(DeviceReadResponse { device_io_reply, read_data })
                }
                ServerDriveIoRequest::DeviceWriteRequest(request) => {
                    assert!(request.write_data.len() <= PIECE);
                    let at = match request.offset {
                        AT_THE_END => self.file.len(),
                        offset => offset as usize,
                    };
                    assert_eq!(at, self.file.len(), "one after the other");
                    let fits = at + request.write_data.len() <= self.room;
                    let status = if fits { NtStatus::SUCCESS } else { NtStatus::DISK_FULL };
                    let length = if fits { request.write_data.len() as u32 } else { 0 };
                    if fits {
                        self.file.extend(request.write_data);
                    }
                    let device_io_reply = DeviceIoResponse::new(request.device_io_request, status);
                    RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse { device_io_reply, length })
                }
                _ => unreachable!(),
            };
            Ok(vec![answer.into()])
        }

        fn handle_server_device_announce_response(
            &mut self,
            _: ServerDeviceAnnounceResponse,
        ) -> PduResult<()> {
            unreachable!()
        }

        fn handle_scard_call(
            &mut self,
            _: DeviceControlRequest<ScardIoCtlCode>,
            _: ScardCall,
        ) -> PduResult<Vec<SvcMessage>> {
            unreachable!()
        }

        fn handle_drive_device_control(
            &mut self,
            _: DecodedDeviceControlRequest<AnyIoCtlCode>,
        ) -> PduResult<Vec<SvcMessage>> {
            unreachable!()
        }
    }

    /// Different everywhere, so nothing can change places unnoticed.
    fn bytes(count: usize) -> Vec<u8> {
        (0..count).map(|at| (at % 251) as u8 ^ (at >> 16) as u8).collect()
    }

    fn device_io_request() -> DeviceIoRequest {
        DeviceIoRequest {
            device_id: 1,
            file_id: 2,
            completion_id: 3,
            major_function: MajorFunction::Read,
            minor_function: MinorFunction::from(0),
        }
    }

    fn reads(disk: &mut Disk, offset: u64, length: u32, most: usize) -> (NtStatus, Vec<u8>) {
        let request = DeviceReadRequest { device_io_request: device_io_request(), length, offset };
        let answer = read(disk, &request, most).unwrap();
        (answer.device_io_reply.io_status, answer.read_data)
    }

    fn writes(disk: &mut Disk, offset: u64, write_data: Vec<u8>) -> (NtStatus, u32) {
        let device_io_request = device_io_request();
        let request = DeviceWriteRequest { device_io_request, offset, write_data };
        let answer = write(disk, &request).unwrap();
        (answer.device_io_reply.io_status, answer.length)
    }

    #[test]
    fn a_large_read_ends_with_the_file_or_at_the_limit() {
        let file = bytes(3 * PIECE + 5);
        let mut disk = Disk { file: file.clone(), ..Disk::default() };
        let all = u32::MAX as usize;
        assert_eq!(reads(&mut disk, 0, u32::MAX, all), (NtStatus::SUCCESS, file.clone()));
        let from_there = (NtStatus::SUCCESS, file[7..].to_vec());
        assert_eq!(reads(&mut disk, 7, u32::MAX, all), from_there);
        // The file ends together with a piece.
        let end = (NtStatus::SUCCESS, file[5..].to_vec());
        assert_eq!(reads(&mut disk, 5, u32::MAX, all), end);
        let part = (NtStatus::SUCCESS, file[..2 * PIECE + 1].to_vec());
        assert_eq!(reads(&mut disk, 0, u32::MAX, 2 * PIECE + 1), part);
        let nothing = (NtStatus::END_OF_FILE, Vec::new());
        assert_eq!(reads(&mut disk, file.len() as u64, u32::MAX, all), nothing);
    }

    #[test]
    fn a_large_write_is_complete_or_fails() {
        for offset in [0, AT_THE_END] {
            let mut disk = Disk { room: 3 * PIECE, ..Disk::default() };
            let data = bytes(2 * PIECE + 5);
            let length = data.len() as u32;
            assert_eq!(writes(&mut disk, offset, data.clone()), (NtStatus::SUCCESS, length));
            assert!(disk.file == data);
        }
        let mut disk = Disk { room: 3 * PIECE, ..Disk::default() };
        assert_eq!(writes(&mut disk, 0, bytes(4 * PIECE)), (NtStatus::DISK_FULL, 0));
        assert_eq!(disk.requests, 4);
    }
}
