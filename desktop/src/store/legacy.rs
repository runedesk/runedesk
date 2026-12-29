//! Reading a RuneDesk 0.1.x `runedesk.json` and mapping it to native records.
//!
//! The source is only ever opened for reading. Encrypted vault values are
//! noticed, so people can be asked for those secrets again, but never kept.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::{HostTrust, KnownHost, SecretOwner};
use crate::model::{
    AuthMethod, BUILT_IN_FONT, Credential, CredentialFields, CredentialId, CredentialKind,
    ForwardDirection, ForwardId, ForwardRule, Millis, Protocol, RdpOptions, Session, SessionFields,
    SessionId, Settings, SshOptions, non_blank, parse_bind_address,
};

const SUPPORTED_SCHEMA: u64 = 1;
/// Far above any real profile, low enough to refuse the wrong file quickly.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum LegacyError {
    #[error("Could not read {path}: {source}")]
    Read { path: String, source: std::io::Error },
    #[error("This file is too large to be a RuneDesk profile.")]
    TooLarge,
    #[error("This file is damaged or is not a RuneDesk profile: {0}")]
    Malformed(String),
    #[error("This profile uses schema version {0}, which this version cannot import.")]
    UnsupportedSchema(String),
    #[error("{location}: {reason}")]
    Record { location: String, reason: String },
}

/// Everything an import would write, checked but not yet stored.
#[derive(Clone, Debug)]
pub struct ImportPlan {
    /// SHA-256 of the source bytes. Identifies a completed import.
    pub digest: String,
    pub sessions: Vec<Session>,
    pub credentials: Vec<ImportedCredential>,
    pub settings: Settings,
    /// Preferences that could not be read, by their v1 name. They have their
    /// default value now.
    pub reset_preferences: Vec<String>,
    pub known_hosts: Vec<KnownHost>,
    /// Owners whose secret existed in the old vault and must be entered again.
    pub needs_input: Vec<SecretOwner>,
    pub orphaned_secrets: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedCredential {
    pub credential: Credential,
    pub legacy_keychain_ref: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub ssh: usize,
    pub rdp: usize,
    pub sftp: usize,
    pub credentials: usize,
    pub known_hosts: usize,
    pub needs_input: usize,
    pub orphaned_secrets: usize,
    pub needs_repair: usize,
    /// See [`ImportPlan::reset_preferences`].
    #[serde(default)]
    pub reset_preferences: Vec<String>,
}

impl ImportPlan {
    pub fn read(path: &Path) -> Result<Self, LegacyError> {
        let failed = |source| LegacyError::Read { path: path.display().to_string(), source };
        let mut bytes = Vec::new();
        let file = File::open(path).map_err(failed)?;
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(failed)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(LegacyError::TooLarge);
        }
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, LegacyError> {
        let malformed = |error: serde_json::Error| LegacyError::Malformed(error.to_string());
        // Windows editors like to add a byte order mark, which JSON does not allow.
        let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let root: Value = serde_json::from_slice(text).map_err(malformed)?;
        let Value::Object(mut root) = root else {
            return Err(LegacyError::Malformed("the top level is not an object".into()));
        };
        match root.get("schemaVersion") {
            Some(version) if version.as_u64() == Some(SUPPORTED_SCHEMA) => {}
            Some(version) => return Err(LegacyError::UnsupportedSchema(version.to_string())),
            None => return Err(LegacyError::Malformed("schemaVersion is missing".into())),
        }

        let credentials: Vec<V1Credential> = records(root.remove("credentials"), "credentials")?;
        let sessions: Vec<V1Session> = records(root.remove("sessions"), "sessions")?;
        let known_hosts: Vec<V1KnownHost> = records(root.remove("knownHosts"), "knownHosts")?;
        let preferences: Map<String, Value> = optional(root.remove("settings"), "settings")?;
        let (settings, reset_preferences) = Preferences::new(preferences).into_native();
        let vault: HashMap<String, Value> = optional(root.remove("vault"), "vault")?;
        unique(credentials.iter().map(|credential| &credential.id), "credentials")?;
        unique(sessions.iter().map(|session| &session.id), "sessions")?;

        let credentials: Vec<_> = credentials.into_iter().map(V1Credential::into_native).collect();
        let credential_ids: HashSet<&CredentialId> =
            credentials.iter().map(|imported| &imported.credential.id).collect();
        let sessions: Vec<_> =
            sessions.into_iter().map(|session| session.into_native(&credential_ids)).collect();
        let (needs_input, orphaned_secrets) = secret_owners(&vault, &sessions, &credential_ids);

        Ok(Self {
            digest: hex(&Sha256::digest(bytes)),
            settings,
            reset_preferences,
            known_hosts: latest_per_host(known_hosts),
            needs_input,
            orphaned_secrets,
            sessions,
            credentials,
        })
    }

    pub fn summary(&self) -> ImportSummary {
        let count =
            |protocol| self.sessions.iter().filter(|s| s.fields.protocol == protocol).count();
        ImportSummary {
            ssh: count(Protocol::Ssh),
            rdp: count(Protocol::Rdp),
            sftp: count(Protocol::Sftp),
            credentials: self.credentials.len(),
            known_hosts: self.known_hosts.len(),
            needs_input: self.needs_input.len(),
            orphaned_secrets: self.orphaned_secrets,
            needs_repair: self.needs_repair().count(),
            reset_preferences: self.reset_preferences.clone(),
        }
    }

    /// Profiles that import fine but cannot connect until someone completes them.
    pub fn needs_repair(&self) -> impl Iterator<Item = (&Session, &'static str)> {
        let kind_of = |id: &CredentialId| {
            let mut credentials = self.credentials.iter().map(|imported| &imported.credential);
            credentials.find(|credential| &credential.id == id).map(|it| it.fields.kind)
        };
        self.sessions.iter().filter_map(move |session| {
            let problem = session.fields.problems(kind_of).into_iter().next()?;
            Some((session, problem.message))
        })
    }
}

/// Reads each record on its own, so an error names the record and the field.
fn records<T: DeserializeOwned>(list: Option<Value>, name: &str) -> Result<Vec<T>, LegacyError> {
    let items = match list {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(record_error(name, "expected a list")),
    };
    let read = |(index, item)| field_by_field(item, &format!("{name}[{index}]"));
    items.into_iter().enumerate().map(read).collect()
}

fn optional<T: DeserializeOwned + Default>(
    value: Option<Value>,
    name: &str,
) -> Result<T, LegacyError> {
    match value {
        None | Some(Value::Null) => Ok(T::default()),
        Some(value) => field_by_field(value, name),
    }
}

fn field_by_field<T: DeserializeOwned>(value: Value, location: &str) -> Result<T, LegacyError> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let path = error.path().to_string();
        let location = if path == "." { location.to_owned() } else { format!("{location}.{path}") };
        record_error(&location, error.inner())
    })
}

fn record_error(location: &str, reason: impl fmt::Display) -> LegacyError {
    LegacyError::Record { location: location.to_owned(), reason: reason.to_string() }
}

fn unique<'a>(ids: impl Iterator<Item = &'a String>, name: &str) -> Result<(), LegacyError> {
    let mut seen: HashMap<&String, usize> = HashMap::new();
    for (index, id) in ids.enumerate() {
        if id.trim().is_empty() {
            return Err(record_error(&format!("{name}[{index}].id"), "the ID is blank"));
        }
        if let Some(first) = seen.insert(id, index) {
            let reason = format!("uses the same ID as {name}[{first}]");
            return Err(record_error(&format!("{name}[{index}]"), reason));
        }
    }
    Ok(())
}

/// Splits old vault keys into known owners and a count of leftovers.
fn secret_owners(
    vault: &HashMap<String, Value>,
    sessions: &[Session],
    credentials: &HashSet<&CredentialId>,
) -> (Vec<SecretOwner>, usize) {
    let session_ids: HashSet<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    let owner_of = |key: &str| {
        if let Some(rest) = key.strip_prefix("session:") {
            let (id, slot) = rest.rsplit_once(':')?;
            let id = session_ids.get(id).map(|id| SessionId::from(*id))?;
            return match slot {
                "password" => Some(SecretOwner::SessionPassword(id)),
                "passphrase" => Some(SecretOwner::SessionPassphrase(id)),
                _ => None,
            };
        }
        let id = CredentialId::from(key);
        credentials.contains(&id).then_some(SecretOwner::Credential(id))
    };
    let mut owners: Vec<_> = vault.keys().filter_map(|key| owner_of(key)).collect();
    owners.sort();
    let orphans = vault.len() - owners.len();
    (owners, orphans)
}

/// v1 could list one host key several times. Keep the most recent of each.
fn latest_per_host(hosts: Vec<V1KnownHost>) -> Vec<KnownHost> {
    let mut latest: Vec<KnownHost> = Vec::new();
    for host in hosts {
        let host = host.into_native();
        let same = |seen: &&mut KnownHost| {
            seen.host == host.host && seen.port == host.port && seen.algorithm == host.algorithm
        };
        match latest.iter_mut().find(same) {
            Some(seen) if seen.verified_at < host.verified_at => *seen = host,
            Some(_) => {}
            None => latest.push(host),
        }
    }
    latest
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1Session {
    id: String,
    name: String,
    #[serde(deserialize_with = "protocol")]
    protocol: Protocol,
    host: String,
    #[serde(deserialize_with = "port")]
    port: u16,
    username: Option<String>,
    auth_method: AuthMethod,
    credential_id: Option<String>,
    group: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    notes: Option<String>,
    #[serde(default)]
    favorite: bool,
    last_used_at: Option<Millis>,
    created_at: Millis,
    updated_at: Millis,
    ssh_options: Option<V1SshOptions>,
    rdp_options: Option<V1RdpOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1SshOptions {
    key_path: Option<String>,
    terminal_profile: Option<String>,
    startup_command: Option<String>,
    agent_forward: Option<bool>,
    sftp_enabled: Option<bool>,
    x11_forward: Option<bool>,
    #[serde(default)]
    port_forwards: Vec<V1Forward>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1Forward {
    label: Option<String>,
    #[serde(rename = "type")]
    direction: ForwardDirection,
    bind_address: Option<String>,
    #[serde(deserialize_with = "port")]
    bind_port: u16,
    dest_host: String,
    #[serde(deserialize_with = "port")]
    dest_port: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1RdpOptions {
    screen: Option<String>,
    fullscreen: Option<bool>,
    multimon: Option<bool>,
    color_depth: Option<u8>,
    clipboard: Option<bool>,
    audio: Option<bool>,
    ignore_cert: Option<bool>,
    domain: Option<String>,
    reconnect: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1Credential {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: CredentialKind,
    keychain_ref: Option<String>,
    identifier: Option<String>,
    notes: Option<String>,
    #[serde(default)]
    favorite: bool,
    last_used_at: Option<Millis>,
    created_at: Millis,
    updated_at: Millis,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1KnownHost {
    host: String,
    #[serde(deserialize_with = "port")]
    port: u16,
    #[serde(rename = "algo")]
    algorithm: String,
    fingerprint: String,
    verified_at: Millis,
}

/// RuneDesk 0.1 had no terminals on this computer.
fn protocol<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Protocol, D::Error> {
    match Protocol::deserialize(deserializer)? {
        Protocol::Local => {
            Err(serde::de::Error::custom("`Local` is not a protocol of RuneDesk 0.1"))
        }
        protocol => Ok(protocol),
    }
}

fn port<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let number = serde_json::Number::deserialize(deserializer)?;
    let port = number.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0);
    port.ok_or_else(|| serde::de::Error::custom(format!("{number} is not a port from 1 to 65535")))
}

impl V1Session {
    fn into_native(self, credentials: &HashSet<&CredentialId>) -> Session {
        let mut ssh = self.ssh_options;
        let forwards = ssh.as_mut().map(|ssh| std::mem::take(&mut ssh.port_forwards));
        let reference = non_blank(self.credential_id).map(CredentialId::from);
        let (credential_id, missing_credential) = match reference {
            Some(id) if credentials.contains(&id) => (Some(id), None),
            missing => (None, missing),
        };
        Session {
            id: self.id.into(),
            fields: SessionFields {
                name: self.name,
                protocol: self.protocol,
                host: self.host,
                port: self.port,
                username: non_blank(self.username),
                auth_method: self.auth_method,
                credential_id,
                folder: non_blank(self.group),
                tags: self.tags,
                notes: self.notes,
                favorite: self.favorite,
                ssh: ssh.map(V1SshOptions::into_native),
                rdp: self.rdp_options.map(V1RdpOptions::into_native),
                program: None,
                working_directory: None,
                through: None,
            },
            forwards: forwards.into_iter().flatten().map(V1Forward::into_native).collect(),
            last_used_at: self.last_used_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
            missing_credential,
        }
    }
}

impl V1SshOptions {
    fn into_native(self) -> SshOptions {
        SshOptions {
            key_path: non_blank(self.key_path),
            startup_command: non_blank(self.startup_command),
            sftp_enabled: self.sftp_enabled,
            agent_forward: self.agent_forward,
            x11_forward: self.x11_forward,
            terminal_profile: self.terminal_profile,
        }
    }
}

impl V1Forward {
    fn into_native(self) -> ForwardRule {
        let bind_address = self.bind_address.unwrap_or_default();
        ForwardRule {
            id: ForwardId::generate(),
            name: non_blank(self.label),
            direction: self.direction,
            // One that makes no sense stays, and says so once someone starts it.
            bind_address: parse_bind_address(&bind_address).unwrap_or(bind_address),
            bind_port: self.bind_port,
            dest_host: self.dest_host,
            dest_port: self.dest_port,
        }
    }
}

impl V1RdpOptions {
    fn into_native(self) -> RdpOptions {
        RdpOptions {
            screen: self.screen,
            fullscreen: self.fullscreen,
            multimon: self.multimon,
            color_depth: self.color_depth,
            clipboard: self.clipboard,
            audio: self.audio,
            shared_folder: None,
            ignore_cert: self.ignore_cert,
            domain: self.domain,
            reconnect: self.reconnect,
        }
    }
}

impl V1Credential {
    fn into_native(self) -> ImportedCredential {
        ImportedCredential {
            credential: Credential {
                id: self.id.into(),
                fields: CredentialFields {
                    name: self.name,
                    kind: self.kind,
                    identifier: self.identifier,
                    notes: self.notes,
                    favorite: self.favorite,
                },
                last_used_at: self.last_used_at,
                created_at: self.created_at,
                updated_at: self.updated_at,
            },
            legacy_keychain_ref: self.keychain_ref,
        }
    }
}

/// The v1 settings, each read on its own. v1 saved and used whatever it was
/// given, so one odd preference must not keep someone from their sessions.
struct Preferences {
    values: Map<String, Value>,
    reset: Vec<String>,
}

impl Preferences {
    fn new(values: Map<String, Value>) -> Self {
        Self { values, reset: Vec::new() }
    }

    fn take<T: DeserializeOwned>(&mut self, name: &str, default: T) -> T {
        self.take_as(name, default, |value| serde_json::from_value(value).ok())
    }

    fn take_as<T>(&mut self, name: &str, default: T, read: fn(Value) -> Option<T>) -> T {
        let Some(value) = self.values.remove(name) else { return default };
        read(value).unwrap_or_else(|| {
            self.reset.push(name.to_owned());
            default
        })
    }

    /// The settings, and which of them are defaults because v1's was unusable.
    fn into_native(mut self) -> (Settings, Vec<String>) {
        let defaults = Settings::default();
        let settings = Settings {
            accent: self.take("accent", defaults.accent),
            theme: self.take("theme", defaults.theme),
            auto_lock_minutes: self.take_as(
                "autoLockMinutes",
                defaults.auto_lock_minutes,
                auto_lock_minutes,
            ),
            require_os_auth: self.take("requireOSAuth", defaults.require_os_auth),
            terminal_font: self.take_as("terminalFont", defaults.terminal_font, terminal_font),
            terminal_font_size: self.take_as(
                "terminalFontSize",
                defaults.terminal_font_size,
                font_size,
            ),
            copy_on_select: self.take("copyOnSelect", defaults.copy_on_select),
            paste_newline_confirm: self.take("pasteNewlineConfirm", defaults.paste_newline_confirm),
            show_statistics: defaults.show_statistics,
            show_usage: defaults.show_usage,
            declined_claude: defaults.declined_claude,
            show_folders: defaults.show_folders,
            show_sidebar: defaults.show_sidebar,
            look_for_updates: defaults.look_for_updates,
        };
        (settings, self.reset)
    }
}

/// v1 never locked by itself when this was null, zero or negative.
fn auto_lock_minutes(value: Value) -> Option<u32> {
    match value {
        Value::Null => Some(0),
        value if value.as_f64()? <= 0.0 => Some(0),
        value => u32::try_from(value.as_u64()?).ok(),
    }
}

/// v1 called whatever font the system had for this `monospace`, and offered it as the
/// default. The default is the built-in font now.
fn terminal_font(value: Value) -> Option<String> {
    let name = value.as_str()?.trim();
    let is_default = name.is_empty() || name == "monospace";
    Some(if is_default { BUILT_IN_FONT } else { name }.to_owned())
}

/// Only sizes that someone could have been reading.
fn font_size(value: Value) -> Option<f32> {
    let size = value.as_f64()? as f32;
    (6.0..=72.0).contains(&size).then_some(size)
}

impl V1KnownHost {
    fn into_native(self) -> KnownHost {
        KnownHost {
            host: self.host,
            port: self.port,
            algorithm: self.algorithm,
            // v1 kept only the start of the key, which proves nothing.
            trust: HostTrust::Unverified { legacy_fingerprint: self.fingerprint },
            verified_at: self.verified_at,
        }
    }
}
