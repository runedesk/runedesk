//! A file that only RuneDesk can read on Android, encrypted with a key that never leaves the
//! Keystore of the device.

use std::error::Error;
use std::sync::Arc;

use android_native_keyring_store::Store;
use keyring_core::CredentialStore;

use crate::vault::SecretError;

pub fn store() -> keyring_core::Result<Arc<CredentialStore>> {
    let store = Store::new()?;
    Ok(store)
}

pub fn no_access(source: &(dyn Error + 'static)) -> SecretError {
    SecretError::Unavailable(source.to_string())
}
