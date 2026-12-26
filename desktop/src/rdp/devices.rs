//! What a server may use of this computer: its loudspeakers, and one folder.

use ironrdp_client::config::ConfigBuilder;
use ironrdp_propertyset::PropertySet;
use ironrdp_rdpsnd::client::{NoopRdpsndBackend, Rdpsnd};
use ironrdp_rdpsnd_native::cpal::RdpsndBackend;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use super::folder::with_folder;
use super::limited::Sound;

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
    with_folder(builder, folder)
}

/// Programs on a phone do not get to see the folders of a person.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn with_folder(_builder: ConfigBuilder, _folder: &str) -> Result<ConfigBuilder, String> {
    Err("RuneDesk cannot share a folder of this device. Remove it from the session.".to_owned())
}
