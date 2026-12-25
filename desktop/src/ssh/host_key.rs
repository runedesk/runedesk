//! Which servers are the ones they say they are.

use std::collections::HashMap;

use russh::Preferred;
use russh::keys::ssh_key::known_hosts::{Entry, HostPatterns, Marker};
use russh::keys::{Algorithm, PublicKey, ssh_key};

use crate::model::TrustedKey;
use crate::ssh_config::Skipped;
use crate::store::KnownHost;
use crate::trust;
use crate::workspace::HostKeyOffer;

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Trusted,
    Ask(HostKeyOffer),
}

/// Compares a server's complete key with `known`, the records for its address.
/// An error means the key cannot be compared, and so must not be used.
pub fn judge(
    known: &[KnownHost],
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Result<Verdict, ssh_key::Error> {
    let offered = trusted_key(host, port, key)?;
    Ok(trust::question(known, offered).map_or(Verdict::Trusted, Verdict::Ask))
}

/// The whole key in the form the library keeps it.
fn trusted_key(host: &str, port: u16, key: &PublicKey) -> Result<TrustedKey, ssh_key::Error> {
    let line = key.to_openssh()?;
    // The kind of key, the key, and sometimes a comment.
    let mut words = line.split(' ').map(str::to_owned);
    let (Some(algorithm), Some(public_key)) = (words.next(), words.next()) else {
        return Err(ssh_key::Error::FormatEncoding);
    };
    Ok(TrustedKey { host: host.to_ascii_lowercase(), port, algorithm, public_key })
}

/// The usual kinds of key, those on record first.
pub fn preferred_algorithms(known: &[KnownHost]) -> Vec<Algorithm> {
    let on_record = |algorithm: &Algorithm| {
        // One RSA key can sign in several ways, and is stored under one name.
        let name =
            if matches!(algorithm, Algorithm::Rsa { .. }) { "ssh-rsa" } else { algorithm.as_str() };
        known.iter().any(|record| record.algorithm == name)
    };
    let mut algorithms = Preferred::DEFAULT.key.to_vec();
    algorithms.sort_by_key(|algorithm| !on_record(algorithm));
    algorithms
}

/// What an OpenSSH `known_hosts` file holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct KnownHostsFile {
    pub keys: Vec<TrustedKey>,
    pub skipped: Vec<Skipped>,
}

impl KnownHostsFile {
    /// Lines that do not name a server in full are skipped with the reason.
    pub fn parse(text: &str) -> Self {
        let mut file = Self::default();
        let mut seen = HashMap::new();
        let entries = text.lines().filter_map(|line| line.trim().parse::<Entry>().ok());
        let revoked: Vec<_> = entries
            .filter(|entry| entry.marker() == Some(&Marker::Revoked))
            .map(|entry| entry.public_key().key_data().clone())
            .collect();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut skip = |reason: &str| {
                file.skipped.push(Skipped { line: index + 1, reason: reason.to_owned() });
            };
            let Ok(entry) = line.parse::<Entry>() else {
                skip("it is damaged or uses an unknown kind of key");
                continue;
            };
            match entry.marker() {
                Some(marker) => {
                    skip(match marker {
                        Marker::Revoked => {
                            "a revoked key is not kept, and is asked about like any new one"
                        }
                        Marker::CertAuthority => "certificate authorities are not supported",
                    });
                    continue;
                }
                None if revoked.contains(entry.public_key().key_data()) => {
                    skip("its key was revoked");
                    continue;
                }
                None => {}
            }
            let HostPatterns::Patterns(patterns) = entry.host_patterns() else {
                skip("the name is hashed, so it cannot be read back");
                continue;
            };
            for pattern in patterns {
                let Some((host, port)) = address(pattern) else {
                    skip(&format!("{pattern} is not one single address"));
                    continue;
                };
                let Ok(key) = trusted_key(host, port, entry.public_key()) else {
                    skip("its key cannot be written back");
                    continue;
                };
                let id = (key.host.clone(), port, key.algorithm.clone());
                match seen.insert(id, key.public_key.clone()) {
                    None => file.keys.push(key),
                    Some(first) if first == key.public_key => {}
                    Some(_) => skip(&format!("{pattern} has another key further up")),
                }
            }
        }
        file
    }
}

/// `host` or `[host]:port`, without wildcards.
fn address(pattern: &str) -> Option<(&str, u16)> {
    if pattern.is_empty() || pattern.contains(['*', '?', '!']) {
        return None;
    }
    let Some(rest) = pattern.strip_prefix('[') else { return Some((pattern, 22)) };
    let (host, port) = rest.split_once("]:")?;
    let port = port.parse().ok().filter(|port| *port > 0)?;
    (!host.is_empty()).then_some((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::HostTrust;
    use crate::trust::fingerprint;
    use crate::workspace::Standing;

    const ED25519: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const OTHER: &str = "AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";
    const BAD: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIN2Q4h4JDMAcUqkIgJLyqWPljE0kvzYcQyfYEvAA3EbQ";
    const ECDSA: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBHwf2HMM5TRXvo2SQJjsNkiDD5KqiiNjrGVv3UUh+mMT5RHxiRtOnlqvjhQtBq0VpmpCV/PwUdhOig4vkbqAcEc=";

    fn key(data: &str) -> PublicKey {
        PublicKey::from_openssh(&format!("ssh-ed25519 {data}")).unwrap()
    }

    fn record(algorithm: &str, trust: HostTrust) -> KnownHost {
        let algorithm = algorithm.to_owned();
        KnownHost { host: "Build.example".into(), port: 22, algorithm, trust, verified_at: 0 }
    }

    fn trusted(algorithm: &str, public_key: &str) -> KnownHost {
        record(algorithm, HostTrust::Trusted { public_key: public_key.into() })
    }

    fn standing(known: &[KnownHost]) -> Option<Standing> {
        match judge(known, "build.example", 22, &key(ED25519)).unwrap() {
            Verdict::Trusted => None,
            Verdict::Ask(offer) => Some(offer.standing),
        }
    }

    #[test]
    fn only_the_complete_key_is_trusted() {
        assert_eq!(standing(&[]), Some(Standing::New));
        assert_eq!(standing(&[trusted("ssh-ed25519", ED25519)]), None);
        let legacy = HostTrust::Unverified { legacy_fingerprint: ED25519[..64].into() };
        assert_eq!(standing(&[record("ssh-ed25519", legacy)]), Some(Standing::Unverified));
        assert!(matches!(
            standing(&[trusted("ssh-ed25519", &ED25519[..64])]),
            Some(Standing::Changed(_))
        ));
    }

    #[test]
    fn another_key_or_another_kind_of_key_is_a_change() {
        let saved = Standing::Changed(vec![fingerprint("ssh-ed25519", OTHER)]);
        assert_eq!(standing(&[trusted("ssh-ed25519", OTHER)]), Some(saved));
        assert!(matches!(
            standing(&[trusted("ecdsa-sha2-nistp256", ECDSA)]),
            Some(Standing::Changed(_))
        ));
        // Accepting the new kind leaves the old one on record. Both then count.
        let both = [trusted("ecdsa-sha2-nistp256", ECDSA), trusted("ssh-ed25519", ED25519)];
        assert_eq!(standing(&both), None);
    }

    #[test]
    fn the_kind_of_key_on_record_is_asked_for_first() {
        let first = |known: &[KnownHost]| preferred_algorithms(known)[0].clone();
        assert_eq!(first(&[]), Algorithm::Ed25519);
        assert!(first(&[trusted("ssh-rsa", "")]).is_rsa());
        assert!(matches!(first(&[trusted("ecdsa-sha2-nistp256", "")]), Algorithm::Ecdsa { .. }));
        assert_eq!(preferred_algorithms(&[]).len(), Preferred::DEFAULT.key.len());
    }

    #[test]
    fn known_hosts_lines_become_complete_records() {
        let text = format!(
            "# a comment\n\
             \n\
             build.example,192.0.2.7 ssh-ed25519 {ED25519} dev@laptop\n\
             [Build.example]:2222 ecdsa-sha2-nistp256 {ECDSA}\n\
             [2001:db8::7]:2222\tssh-ed25519 {ED25519}\n\
             build.example ssh-ed25519 {ED25519}\n\
             build.example ssh-ed25519 {OTHER}\n\
             *.example ssh-ed25519 {ED25519}\n\
             |1|F1E1KeoE/eEWhi10WpGv4OdiO6Y=|3988QV0VE8wmZL7suNrYQLITLCg= ssh-ed25519 {ED25519}\n\
             @cert-authority *.example ssh-ed25519 {ED25519}\n\
             @revoked build.example ssh-ed25519 {BAD}\n\
             build.example ssh-ed25519 AAAAbroken\n\
             nonsense\n\
             other.example ssh-ed25519 {BAD}\n"
        );
        let file = KnownHostsFile::parse(&text);
        let addresses: Vec<_> = file
            .keys
            .iter()
            .map(|key| (key.host.as_str(), key.port, key.algorithm.as_str()))
            .collect();
        assert_eq!(
            addresses,
            [
                ("build.example", 22, "ssh-ed25519"),
                ("192.0.2.7", 22, "ssh-ed25519"),
                ("build.example", 2222, "ecdsa-sha2-nistp256"),
                ("2001:db8::7", 2222, "ssh-ed25519"),
            ]
        );
        assert_eq!(file.keys[0].public_key, ED25519);
        let skipped: Vec<_> = file.skipped.iter().map(|skipped| skipped.line).collect();
        assert_eq!(skipped, [7, 8, 9, 10, 11, 12, 13, 14]);
        // It does not matter which of the two lines comes first, or for which server.
        assert_eq!(file.skipped[7].reason, "its key was revoked");
    }
}
