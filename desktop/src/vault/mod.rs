//! Saved secrets: where their values live, how they are replaced safely, and
//! when they may be read.
//!
//! The library stores only opaque references. Values stay in the operating
//! system's protected store, behind [`SecretStore`].

mod lock;
mod os;
pub mod passkey;

use std::fmt;

use zeroize::Zeroizing;

pub use lock::{Lock, Verified};
pub use os::open as open_os_store;

use crate::store::{SecretLink, SecretOwner, SecretRef, Store, StoreError};

/// A password, passphrase or private key. Never printed, wiped when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    #[error("The saved secret is missing. Enter it again.")]
    Missing,
    #[error("The system keyring is locked. Unlock it and try again.")]
    StoreLocked,
    #[error("The system refused access to the saved secret.")]
    Denied,
    #[error("Secure storage is not available: {0}")]
    Unavailable(String),
    #[error("RuneDesk is locked. Unlock it first.")]
    Locked,
}

/// The operating system's protected storage, or a fake in tests.
pub trait SecretStore: Send {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError>;
    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError>;
    /// Removing a value that is already gone is not an error.
    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError>;
}

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error(transparent)]
    Secret(#[from] SecretError),
    #[error(transparent)]
    Library(#[from] StoreError),
    /// Secrets are saved for one server, and must never reach another.
    #[error(
        "The saved session changed after this connection started, so its secrets do not apply."
    )]
    SessionChanged,
}

/// Stores a value under a new reference and returns it, not yet linked.
///
/// The reference is queued for removal before the value is written. Linking it
/// takes it off that queue, so a crash at any point leaves nothing behind that
/// the next [`clean_up`] does not remove.
pub fn stage(
    store: &mut Store,
    secrets: &dyn SecretStore,
    secret: &Secret,
) -> Result<SecretRef, VaultError> {
    let reference = SecretRef::generate();
    store.stage_secret(&reference)?;
    secrets.put(&reference, secret)?;
    if secrets.read(&reference)? != *secret {
        let reason = "the saved value did not read back correctly".to_owned();
        return Err(SecretError::Unavailable(reason).into());
    }
    Ok(reference)
}

/// Saves or replaces an owner's secret. On failure the previous one still works.
pub fn save(
    store: &mut Store,
    secrets: &dyn SecretStore,
    owner: &SecretOwner,
    secret: &Secret,
) -> Result<(), VaultError> {
    let result = stage(store, secrets, secret)
        .and_then(|reference| Ok(store.link_secret(owner, &reference)?));
    clean_up(store, secrets)?;
    result
}

/// Reads an owner's secret. The librarian checks the lock first.
pub fn read(
    store: &Store,
    secrets: &dyn SecretStore,
    owner: &SecretOwner,
) -> Result<Secret, VaultError> {
    match store.secret(owner)? {
        Some(SecretLink::Stored(reference)) => Ok(secrets.read(&reference)?),
        Some(SecretLink::NeedsInput) | None => Err(SecretError::Missing.into()),
    }
}

/// Removes values nothing refers to any more. A value the system will not
/// delete now stays queued for the next call.
pub fn clean_up(store: &mut Store, secrets: &dyn SecretStore) -> Result<(), VaultError> {
    for reference in store.retired_secrets()? {
        if secrets.delete(&reference).is_ok() {
            store.forget_retired(&reference)?;
        }
    }
    Ok(())
}
