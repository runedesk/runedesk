//! The desktop's Secret Service: GNOME Keyring, KWallet, …

use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;

use dbus_secret_service::Error as ServiceError;
use dbus_secret_service_keyring_store::Store;
use keyring_core::CredentialStore;

use crate::vault::SecretError;

/// A session bus that accepts connections but never answers must not hang us.
const CONNECT_TIMEOUT_SECONDS: &str = "5";
pub const NO_DEFAULT_KEYRING: &str = "this desktop has no default keyring. Create one in its \
     keyring app, such as Passwords and Keys or KWalletManager, and make it the default.";

pub fn store() -> keyring_core::Result<Arc<CredentialStore>> {
    let configuration = HashMap::from([("connect-timeout", CONNECT_TIMEOUT_SECONDS)]);
    let store = Store::new_with_configuration(&configuration)?;
    Ok(store)
}

pub fn no_access(source: &(dyn Error + 'static)) -> SecretError {
    match source.downcast_ref() {
        // Only looking for the default keyring ends this way.
        Some(ServiceError::NoResult) => SecretError::Unavailable(NO_DEFAULT_KEYRING.to_owned()),
        _ => SecretError::StoreLocked,
    }
}
