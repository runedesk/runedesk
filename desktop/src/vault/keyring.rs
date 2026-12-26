//! Secrets kept in a keyring that belongs to the system and protects them itself.

use std::path::Path;
use std::sync::Arc;

use keyring_core::{CredentialStore, Entry, Error};
use zeroize::Zeroize;

use crate::store::SecretRef;
use crate::vault::{Secret, SecretError, SecretStore};

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[path = "keychain.rs"]
mod system;
#[cfg(target_os = "android")]
#[path = "keystore.rs"]
mod system;
#[cfg(target_os = "linux")]
#[path = "secret_service.rs"]
mod system;

const SERVICE: &str = "app.runedesk.desktop";

struct Keyring(Arc<CredentialStore>);

pub fn open(_directory: &Path) -> Result<Box<dyn SecretStore>, SecretError> {
    Ok(Box::new(Keyring(system::store().map_err(describe)?)))
}

impl Keyring {
    fn entry(&self, reference: &SecretRef) -> Result<Entry, SecretError> {
        Entry::new_in_store(&self.0, SERVICE, reference.as_str()).map_err(describe)
    }
}

impl SecretStore for Keyring {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.entry(reference)?.set_password(secret.expose()).map_err(describe)
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        self.entry(reference)?.get_password().map(Secret::new).map_err(describe)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        match self.entry(reference)?.delete_credential().map_err(describe) {
            Err(SecretError::Missing) => Ok(()),
            result => result,
        }
    }
}

/// Some errors carry the stored bytes, so those are wiped and never printed.
fn describe(error: Error) -> SecretError {
    match error {
        Error::NoEntry => SecretError::Missing,
        Error::NoStorageAccess(source) => system::no_access(&*source),
        Error::PlatformFailure(source) => SecretError::Unavailable(source.to_string()),
        Error::BadEncoding(mut bytes) | Error::BadDataFormat(mut bytes, _) => {
            bytes.zeroize();
            SecretError::Unavailable("the saved value is damaged".to_owned())
        }
        Error::Ambiguous(_) => {
            SecretError::Unavailable("the keyring holds more than one matching value".to_owned())
        }
        other => SecretError::Unavailable(other.to_string()),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use dbus_secret_service::Error as ServiceError;

    use super::*;

    #[test]
    fn a_missing_default_keyring_is_not_called_locked() {
        let problem = |error| describe(Error::NoStorageAccess(Box::new(error)));
        let missing = SecretError::Unavailable(system::NO_DEFAULT_KEYRING.to_owned());
        assert_eq!(problem(ServiceError::NoResult), missing);
        assert_eq!(problem(ServiceError::Locked), SecretError::StoreLocked);
        assert_eq!(problem(ServiceError::Prompt), SecretError::StoreLocked);
    }
}
