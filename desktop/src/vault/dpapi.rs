//! Secrets protected for the signed-in Windows user with DPAPI, one file each.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;
use zeroize::Zeroize;

use crate::store::SecretRef;
use crate::vault::{Secret, SecretError, SecretStore};

struct Dpapi {
    directory: PathBuf,
}

pub fn open(directory: &Path) -> Result<Box<dyn SecretStore>, SecretError> {
    fs::create_dir_all(directory).map_err(describe)?;
    Ok(Box::new(Dpapi { directory: directory.to_owned() }))
}

impl Dpapi {
    fn file(&self, reference: &SecretRef) -> PathBuf {
        self.directory.join(format!("{}.dpapi", reference.as_str()))
    }
}

impl SecretStore for Dpapi {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        let protected = protect(secret.expose().as_bytes(), reference)?;
        // References are never reused, so an existing file means a mistake.
        let mut file = fs::File::create_new(self.file(reference)).map_err(describe)?;
        file.write_all(&protected).and_then(|()| file.sync_all()).map_err(describe)
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        let protected = fs::read(self.file(reference)).map_err(describe)?;
        let value = String::from_utf8(unprotect(&protected, reference)?).map_err(|error| {
            error.into_bytes().zeroize();
            SecretError::Unavailable("the saved value is damaged".to_owned())
        })?;
        Ok(Secret::new(value))
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        match fs::remove_file(self.file(reference)).map_err(describe) {
            Err(SecretError::Missing) => Ok(()),
            result => result,
        }
    }
}

fn describe(error: std::io::Error) -> SecretError {
    match error.kind() {
        ErrorKind::NotFound => SecretError::Missing,
        ErrorKind::PermissionDenied => SecretError::Denied,
        _ => SecretError::Unavailable(error.to_string()),
    }
}

/// Binds the protected bytes to their reference, so swapped files do not open.
fn protect(value: &[u8], reference: &SecretRef) -> Result<Vec<u8>, SecretError> {
    let (input, entropy) = (blob(value), blob(reference.as_str().as_bytes()));
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: both inputs outlive the call and are only read. On success the
    // system fills `output` with a buffer that `take` copies and frees.
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|error| SecretError::Unavailable(error.message()))?;
        Ok(take(output))
    }
}

fn unprotect(protected: &[u8], reference: &SecretRef) -> Result<Vec<u8>, SecretError> {
    let (input, entropy) = (blob(protected), blob(reference.as_str().as_bytes()));
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|error| SecretError::Unavailable(error.message()))?;
        Ok(take(output))
    }
}

/// A read-only view of `bytes` in the shape DPAPI expects.
fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).expect("secrets are far below 4 GiB"),
        pbData: bytes.as_ptr().cast_mut(),
    }
}

/// Copies a buffer DPAPI allocated, then wipes and frees the original.
///
/// # Safety
/// `blob` must come from a successful DPAPI call and must not be used again.
unsafe fn take(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: the caller guarantees a valid, exclusively owned LocalAlloc buffer.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(blob.pbData, blob.cbData as usize);
        let copy = bytes.to_vec();
        bytes.zeroize();
        LocalFree(Some(HLOCAL(blob.pbData.cast())));
        copy
    }
}
