//! What a server may use of this computer: its loudspeakers, and one folder.

use std::path::{Path, PathBuf};

use ironrdp_client::config::ConfigBuilder;
use ironrdp_propertyset::PropertySet;
use ironrdp_rdpdr::Rdpdr;
use ironrdp_rdpdr::backend::{RdpdrBackendFactory, RdpdrDrive};
use ironrdp_rdpsnd::client::{NoopRdpsndBackend, Rdpsnd};
use ironrdp_rdpsnd_native::cpal::RdpsndBackend;

use super::limited::{Folder, Sound};

/// What the folder is called over there, as in `\\tsclient\Shared`.
const NAME: &str = "Shared";
const DEVICE: u32 = 1;

/// Adds what the server may use. Nothing is there unless the session says so.
pub fn with_devices(
    builder: ConfigBuilder,
    plays_sound: bool,
    folder: Option<&str>,
) -> Result<ConfigBuilder, String> {
    let builder = if plays_sound {
        builder.with_static_channel(|_| Some(Sound(Rdpsnd::new(Box::new(RdpsndBackend::new())))))
    } else if folder.is_some() {
        // Windows looks for folders only where it finds the channel for sound.
        let mut silent = PropertySet::new();
        silent.insert("audiomode", 2_i64);
        let builder = builder.with_property_set(&silent).map_err(|error| error.to_string())?;
        builder.with_static_channel(|_| Some(Sound(Rdpsnd::new(Box::new(NoopRdpsndBackend)))))
    } else {
        builder
    };
    let Some(folder) = folder else { return Ok(builder) };
    let factory = share(folder).ok_or_else(|| {
        format!(
            "RuneDesk cannot share the folder {folder}. It has to be on a disk of this computer. \
             Choose another one in the session, or none."
        )
    })?;
    // Asked once for each connection. Only devices that contradict each other fail,
    // and there is one.
    Ok(builder.with_static_channel(move |_| {
        let (backend, drives) = factory.build_rdpdr_backend().ok()?.into_parts();
        let drives = drives.into_iter().map(RdpdrDrive::into_parts).collect();
        let backend = Box::new(Folder(backend));
        Some(Rdpdr::new(backend, "RuneDesk".to_owned()).with_drives(Some(drives)))
    }))
}

/// The server cannot get out of the folder, not through links either.
fn share(folder: &str) -> Option<impl RdpdrBackendFactory + Send + Sync + 'static> {
    let folder = resolved(Path::new(folder))?;
    #[cfg(windows)]
    {
        use ironrdp_rdpdr_native::{RedirectedDrive, WindowsRdpdrBackendFactory};
        let drive = RedirectedDrive::new(DEVICE, NAME, folder, false).ok()?;
        Some(WindowsRdpdrBackendFactory::new(drive))
    }
    #[cfg(not(windows))]
    {
        use ironrdp_rdpdr_native::backend::NixRdpdrBackendFactory;
        let folder = folder.into_os_string().into_string().ok()?;
        Some(NixRdpdrBackendFactory::new(folder).with_drive(DEVICE, NAME.to_owned()))
    }
}

/// Where the folder really is. The library follows no links, also not to the folder
/// itself, and everything in it would fail.
fn resolved(folder: &Path) -> Option<PathBuf> {
    if !folder.is_absolute() {
        return None;
    }
    let path = folder.canonicalize().ok().filter(|path| path.is_dir())?;
    // Windows answers with `\\?\C:\…`, which the library does not take. What is left of
    // a folder on another computer is no path at all, and it refuses that as well.
    let short = path.to_str().and_then(|path| path.strip_prefix(r"\\?\")).map(PathBuf::from);
    Some(short.unwrap_or(path))
}
