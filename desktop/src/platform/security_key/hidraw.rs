//! Finds security keys on Linux and talks to them over USB.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use tokio::io::unix::AsyncFd;

use super::SecurityKeyError;
use super::ctap::{REPORT, Reports, is_security_key};

const CLASS: &str = "/sys/class/hidraw";

pub struct Hidraw(AsyncFd<File>);

/// Opens every security key, or says why one cannot be used. systemd gives the
/// person at the screen access.
pub fn plugged_in() -> Result<Vec<Result<Hidraw, SecurityKeyError>>, SecurityKeyError> {
    let failed = |error: io::Error| {
        SecurityKeyError::Failed(if error.kind() == ErrorKind::PermissionDenied {
            "this account has no access to it. That takes a session at the computer itself, or a \
             udev rule for security keys"
                .to_owned()
        } else {
            error.to_string()
        })
    };
    let entries = match fs::read_dir(CLASS) {
        Ok(entries) => entries,
        // There is not a single input device of this kind.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut keys = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        // A device that was unplugged a moment ago has no description any more.
        let Ok(description) = fs::read(entry.path().join("device/report_descriptor")) else {
            continue;
        };
        if !is_security_key(&description) {
            continue;
        }
        keys.push(open(&Path::new("/dev").join(entry.file_name())).map_err(failed));
    }
    Ok(keys)
}

fn open(path: &Path) -> io::Result<Hidraw> {
    let mut options = OpenOptions::new();
    let file = options.read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    // SAFETY: the file is open, and stays so because nothing takes it out again.
    let file = unsafe { AsyncFd::register(file) }?;
    Ok(Hidraw(file))
}

impl Reports for Hidraw {
    fn send(&mut self, report: &[u8; REPORT]) -> io::Result<()> {
        // The first byte is the number of the report. These keys have only one.
        let mut numbered = [0; REPORT + 1];
        numbered[1..].copy_from_slice(report);
        self.0.get_mut().write_all(&numbered)
    }

    async fn receive(&mut self) -> io::Result<[u8; REPORT]> {
        let mut report = [0; REPORT];
        loop {
            let mut ready = self.0.readable_mut().await?;
            match ready.try_io(|file| file.get_mut().read(&mut report)) {
                Ok(Ok(REPORT)) => return Ok(report),
                Ok(Ok(_)) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(Err(error)) => return Err(error),
                Err(_not_yet) => {}
            }
        }
    }
}
