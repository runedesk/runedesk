//! How a server that identifies itself compares with what people trusted before.
//! SSH servers show a key, remote desktops a certificate.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use russh::keys::{HashAlg, PublicKey};
use sha2::{Digest, Sha256};

use crate::model::TrustedKey;
use crate::store::{HostTrust, KnownHost};
use crate::workspace::{HostKeyOffer, Standing};

/// The kind of "key" that is a whole certificate, in base64.
pub const CERTIFICATE: &str = "certificate";

/// What to ask about a server, or `None` if exactly this is trusted. `known`
/// holds the records for its address.
pub fn question(known: &[KnownHost], offered: TrustedKey) -> Option<HostKeyOffer> {
    let standing = standing(known, &offered)?;
    let fingerprint = fingerprint(&offered.algorithm, &offered.public_key);
    Some(HostKeyOffer { key: offered, fingerprint, standing })
}

/// Why a key is not trusted, or `None` if it is.
pub fn standing(known: &[KnownHost], offered: &TrustedKey) -> Option<Standing> {
    let mut trusted = Vec::new();
    for record in known {
        if let HostTrust::Trusted { public_key } = &record.trust {
            if (&record.algorithm, public_key) == (&offered.algorithm, &offered.public_key) {
                return None;
            }
            trusted.push(fingerprint(&record.algorithm, public_key));
        }
    }
    // A key of another kind counts as a change too. The kinds on record are
    // asked for first, so a server that still has that key would have shown it.
    Some(match (trusted.is_empty(), known.is_empty()) {
        (false, _) => Standing::Changed(trusted),
        (true, false) => Standing::Unverified,
        (true, true) => Standing::New,
    })
}

/// The fingerprint of a saved key as `ssh-keygen -l` prints it, or that of a
/// certificate as Windows and OpenSSL print it.
pub fn fingerprint(algorithm: &str, public_key: &str) -> String {
    let fingerprint = if algorithm == CERTIFICATE {
        let certificate = STANDARD.decode(public_key).ok();
        certificate.map(|certificate| {
            let bytes = Sha256::digest(certificate);
            let bytes = bytes.iter().map(|byte| format!("{byte:02X}"));
            format!("SHA256:{}", bytes.collect::<Vec<_>>().join(":"))
        })
    } else {
        let key = PublicKey::from_openssh(&format!("{algorithm} {public_key}")).ok();
        key.map(|key| key.fingerprint(HashAlg::Sha256).to_string())
    };
    fingerprint.unwrap_or_else(|| "unreadable".to_owned())
}
