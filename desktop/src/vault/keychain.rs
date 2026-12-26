//! The login keychain of a Mac. It opens together with the account.
//!
//! A program that asks for what another one saved needs the consent of the person. While
//! nobody signs RuneDesk with a certificate of Apple, each version counts as another.
//!
//! On iOS every program has a keychain of its own, which opens together with the device.

use std::error::Error;
use std::sync::Arc;

#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
#[cfg(target_os = "ios")]
use apple_native_keyring_store::protected::Store;
use keyring_core::CredentialStore;

use crate::vault::SecretError;

pub fn store() -> keyring_core::Result<Arc<CredentialStore>> {
    let store = Store::new()?;
    Ok(store)
}

pub fn no_access(source: &(dyn Error + 'static)) -> SecretError {
    SecretError::Unavailable(source.to_string())
}
