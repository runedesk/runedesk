//! Saving, replacing and removing secrets, including every way it can fail.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use runedesk::model::{CredentialFields, CredentialKind};
use runedesk::store::{SecretLink, SecretOwner, SecretRef, Store};
use runedesk::vault::{self, Secret, SecretError, SecretStore, VaultError};

const NOW: i64 = 1_800_000_000_000;

#[derive(Default)]
struct FakeStore {
    values: Mutex<HashMap<String, String>>,
    fail_put: Cell<bool>,
    fail_read: Cell<bool>,
    fail_delete: Cell<bool>,
}

impl FakeStore {
    fn count(&self) -> usize {
        self.values.lock().unwrap().len()
    }

    fn holds(&self, value: &str) -> bool {
        self.values.lock().unwrap().values().any(|held| held == value)
    }
}

impl SecretStore for FakeStore {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        if self.fail_put.get() {
            return Err(SecretError::Denied);
        }
        let mut values = self.values.lock().unwrap();
        values.insert(reference.as_str().into(), secret.expose().into());
        Ok(())
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        if self.fail_read.get() {
            return Err(SecretError::StoreLocked);
        }
        let values = self.values.lock().unwrap();
        values.get(reference.as_str()).cloned().map(Secret::new).ok_or(SecretError::Missing)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        if self.fail_delete.get() {
            return Err(SecretError::StoreLocked);
        }
        self.values.lock().unwrap().remove(reference.as_str());
        Ok(())
    }
}

fn secret(value: &str) -> Secret {
    Secret::new(value.to_owned())
}

fn library() -> (tempfile::TempDir, Store, SecretOwner) {
    let directory = tempfile::tempdir().unwrap();
    let mut store = Store::open(&directory.path().join("runedesk.sqlite3"), NOW).unwrap();
    let fields = CredentialFields {
        name: "deploy".into(),
        kind: CredentialKind::Key,
        identifier: None,
        notes: None,
        favorite: false,
    };
    let id = store.create_credential(fields, None, NOW).unwrap();
    (directory, store, SecretOwner::Credential(id))
}

fn saved(store: &Store, secrets: &dyn SecretStore, owner: &SecretOwner) -> String {
    vault::read(store, secrets, owner).unwrap().expose().to_owned()
}

#[test]
fn replacing_a_secret_removes_the_old_value() {
    let (_directory, mut store, owner) = library();
    let secrets = FakeStore::default();
    vault::save(&mut store, &secrets, &owner, &secret("first")).unwrap();
    vault::save(&mut store, &secrets, &owner, &secret("second")).unwrap();
    assert_eq!(saved(&store, &secrets, &owner), "second");
    assert_eq!(secrets.count(), 1);
}

#[test]
fn a_failed_replacement_keeps_the_working_secret() {
    let (_directory, mut store, owner) = library();
    let secrets = FakeStore::default();
    vault::save(&mut store, &secrets, &owner, &secret("works")).unwrap();

    secrets.fail_put.set(true);
    vault::save(&mut store, &secrets, &owner, &secret("lost")).unwrap_err();
    secrets.fail_put.set(false);

    secrets.fail_read.set(true);
    vault::save(&mut store, &secrets, &owner, &secret("unverified")).unwrap_err();
    secrets.fail_read.set(false);

    assert_eq!(saved(&store, &secrets, &owner), "works");
    assert_eq!(secrets.count(), 1, "staged values are cleaned up");
    assert!(store.retired_secrets().unwrap().is_empty());
}

#[test]
fn a_crash_between_storing_and_linking_leaves_nothing_behind() {
    let (_directory, mut store, owner) = library();
    let secrets = FakeStore::default();
    vault::save(&mut store, &secrets, &owner, &secret("works")).unwrap();
    // Staging without linking is what a crash at the worst moment looks like.
    vault::stage(&mut store, &secrets, &secret("half done")).unwrap();
    assert_eq!(secrets.count(), 2);

    vault::clean_up(&mut store, &secrets).unwrap();
    assert_eq!(secrets.count(), 1);
    assert_eq!(saved(&store, &secrets, &owner), "works");
}

#[test]
fn a_refused_cleanup_is_retried_later() {
    let (_directory, mut store, owner) = library();
    let secrets = FakeStore::default();
    vault::save(&mut store, &secrets, &owner, &secret("first")).unwrap();
    secrets.fail_delete.set(true);
    vault::save(&mut store, &secrets, &owner, &secret("second")).unwrap();
    assert!(secrets.holds("first"));
    assert_eq!(saved(&store, &secrets, &owner), "second");

    secrets.fail_delete.set(false);
    vault::clean_up(&mut store, &secrets).unwrap();
    assert!(!secrets.holds("first"));
}

#[test]
fn deleting_the_owner_removes_its_secret() {
    let (_directory, mut store, owner) = library();
    let secrets = FakeStore::default();
    vault::save(&mut store, &secrets, &owner, &secret("gone")).unwrap();
    let SecretOwner::Credential(id) = &owner else { unreachable!() };
    store.delete_credential(id).unwrap();
    vault::clean_up(&mut store, &secrets).unwrap();
    assert_eq!(secrets.count(), 0);
    let error = vault::read(&store, &secrets, &owner).unwrap_err();
    assert!(matches!(error, VaultError::Secret(SecretError::Missing)));
}

#[test]
fn forgetting_unlinks_even_when_the_value_cannot_be_removed_yet() {
    let (_directory, mut store, owner) = library();
    let secrets = FakeStore::default();
    vault::save(&mut store, &secrets, &owner, &secret("value")).unwrap();
    secrets.fail_delete.set(true);
    store.unlink_secret(&owner).unwrap();
    vault::clean_up(&mut store, &secrets).unwrap();
    assert_eq!(store.secret(&owner).unwrap(), None);
    assert_eq!(store.retired_secrets().unwrap().len(), 1);
}

#[test]
fn secrets_stay_out_of_debug_output() {
    let shown = format!("{:?}", secret("hunter2"));
    assert!(!shown.contains("hunter2"), "{shown}");
}

/// The real store of this system: persistence, a long key, and no plain text.
/// On Linux this needs an unlocked Secret Service, so it runs on request.
#[test]
#[cfg_attr(not(windows), ignore = "needs a desktop session with a Secret Service")]
fn the_system_store_keeps_a_long_key_across_restarts() {
    let (directory, mut store, owner) = library();
    let vault_directory = directory.path().join("vault");
    let key = format!("SYNTHETIC-{}", "0123456789abcdef".repeat(1024));
    {
        let secrets = vault::open_os_store(&vault_directory).unwrap();
        vault::save(&mut store, &*secrets, &owner, &secret(&key)).unwrap();
    }
    drop(store);

    let mut store = Store::open(&directory.path().join("runedesk.sqlite3"), NOW).unwrap();
    let secrets = vault::open_os_store(&vault_directory).unwrap();
    assert_eq!(saved(&store, &*secrets, &owner), key);
    assert!(matches!(store.secret(&owner).unwrap(), Some(SecretLink::Stored(_))));
    assert_plain_text_absent(directory.path(), b"SYNTHETIC-");

    store.unlink_secret(&owner).unwrap();
    vault::clean_up(&mut store, &*secrets).unwrap();
    assert!(store.retired_secrets().unwrap().is_empty());
    assert!(vault::read(&store, &*secrets, &owner).is_err());
}

fn assert_plain_text_absent(directory: &Path, needle: &[u8]) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_plain_text_absent(&path, needle);
        } else {
            let bytes = std::fs::read(&path).unwrap();
            assert!(!bytes.windows(needle.len()).any(|window| window == needle), "{path:?}");
        }
    }
}
