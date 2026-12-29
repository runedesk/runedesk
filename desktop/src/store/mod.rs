//! The local library: profiles, credentials, settings, known hosts and secret
//! references in one SQLite file. Secret values never reach this module.

mod legacy;
mod schema;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Row, Transaction, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

pub use legacy::{ImportPlan, ImportSummary, ImportedCredential, LegacyError};
pub use schema::{Backup, backups, claim, restore, usable_backups};

use crate::model::{
    AuthMethod, Credential, CredentialFields, CredentialId, CredentialKind, ForwardId, ForwardRule,
    Millis, Passkey, Protocol, Session, SessionFields, SessionId, Settings, TrustedKey,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("The library file is damaged: {0}")]
    Damaged(String),
    #[error(
        "This library was saved by a newer RuneDesk (version {found}, this one reads up to \
         {supported}). A newer RuneDesk can open it."
    )]
    NewerVersion { found: usize, supported: usize },
    #[error("RuneDesk is already open. Close the other window, then try again.")]
    AlreadyOpen,
    #[error("Could not access {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("The library could not be read or saved: {0}")]
    Database(#[source] rusqlite::Error),
    #[error("That item no longer exists.")]
    NotFound,
    #[error("This login is still used by {}.", .0.join(", "))]
    CredentialInUse(Vec<String>),
    #[error("This session is still the jump host for {}.", .0.join(", "))]
    JumpHostInUse(Vec<String>),
    #[error("Import needs an empty library. This one already has saved items.")]
    LibraryNotEmpty,
    #[error("The import did not verify: {0}. Nothing was changed.")]
    ImportMismatch(&'static str),
}

impl StoreError {
    pub(crate) fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io { path: path.to_owned(), source }
    }

    /// Whether restoring a backup could help.
    pub fn is_repairable(&self) -> bool {
        match self {
            // The one that a newer version made before it changed the library.
            Self::Damaged(_) | Self::NewerVersion { .. } => true,
            // A bad sector, or a disk that is only away for a moment.
            Self::Database(error) => error.sqlite_error_code() == Some(ErrorCode::SystemIoFailure),
            _ => false,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::Error::{
            FromSqlConversionFailure, IntegralValueOutOfRange, InvalidColumnType, Utf8Error,
        };
        // Values this app would never have written are damage as well.
        let unreadable = matches!(
            error,
            FromSqlConversionFailure(..)
                | IntegralValueOutOfRange(..)
                | InvalidColumnType(..)
                | Utf8Error(..)
        );
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
                Self::Damaged(error.to_string())
            }
            _ if unreadable => Self::Damaged(error.to_string()),
            _ => Self::Database(error),
        }
    }
}

type Result<T, E = StoreError> = std::result::Result<T, E>;

/// A saved secret's owner. The value lives in the operating system's store.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SecretOwner {
    Credential(CredentialId),
    SessionPassword(SessionId),
    SessionPassphrase(SessionId),
}

impl SecretOwner {
    fn columns(&self) -> (&'static str, &str) {
        match self {
            Self::Credential(id) => ("credential", id.as_str()),
            Self::SessionPassword(id) => ("session-password", id.as_str()),
            Self::SessionPassphrase(id) => ("session-passphrase", id.as_str()),
        }
    }

    fn from_columns(kind: &str, id: String) -> Result<Self> {
        match kind {
            "credential" => Ok(Self::Credential(id.into())),
            "session-password" => Ok(Self::SessionPassword(id.into())),
            "session-passphrase" => Ok(Self::SessionPassphrase(id.into())),
            _ => Err(StoreError::Damaged(format!("unknown secret owner {kind}"))),
        }
    }
}

/// An opaque key into the secret store. Says nothing about what it protects.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SecretRef(String);

impl SecretRef {
    pub fn generate() -> Self {
        Self(ulid::Ulid::new().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretLink {
    Stored(SecretRef),
    /// The old app had this secret, or this one did before everything was
    /// forgotten. It has to be entered again.
    NeedsInput,
}

impl SecretLink {
    fn from_column(reference: Option<String>) -> Self {
        reference.map_or(Self::NeedsInput, |reference| Self::Stored(SecretRef(reference)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHost {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub trust: HostTrust,
    pub verified_at: Millis,
}

impl KnownHost {
    /// Names are not case-sensitive.
    pub fn is_at(&self, host: &str, port: u16) -> bool {
        self.port == port && self.host.eq_ignore_ascii_case(host)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostTrust {
    /// The complete public key, base64 as OpenSSH writes it.
    Trusted { public_key: String },
    /// Imported from v1, which kept only part of the key. Never grants trust.
    Unverified { legacy_fingerprint: String },
}

/// Holds sessions in the list. A session names its folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    /// Whether its sessions show.
    pub is_open: bool,
}

/// A consistent picture of everything stored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    /// In the person's own order.
    pub sessions: Vec<Session>,
    /// By name.
    pub folders: Vec<Folder>,
    pub credentials: Vec<Credential>,
    pub settings: Settings,
    pub known_hosts: Vec<KnownHost>,
    /// What unlocks RuneDesk besides the operating system, oldest first.
    pub passkeys: Vec<Passkey>,
    pub secrets: HashMap<SecretOwner, SecretLink>,
}

impl Library {
    pub fn session(&self, id: &SessionId) -> Option<&Session> {
        self.sessions.iter().find(|session| &session.id == id)
    }

    pub fn credential(&self, id: &CredentialId) -> Option<&Credential> {
        self.credentials.iter().find(|credential| &credential.id == id)
    }

    /// The host keys on record for an address.
    pub fn known_at(&self, host: &str, port: u16) -> Vec<KnownHost> {
        self.known_hosts.iter().filter(|known| known.is_at(host, port)).cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.credentials.is_empty()
    }

    pub fn folder(&self, name: &str) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.name == name)
    }

    /// The sessions in a folder, or those in none, in the person's own order.
    pub fn sessions_in(&self, folder: Option<&str>) -> impl Iterator<Item = &Session> {
        self.sessions.iter().filter(move |session| session.fields.folder.as_deref() == folder)
    }

    /// Every tag in use, sorted.
    pub fn tags(&self) -> BTreeSet<String> {
        self.sessions.iter().flat_map(|session| session.fields.tags.iter().cloned()).collect()
    }

    /// The sessions that sign in with a credential, in list order. One that
    /// only remembers it from an earlier sign-in method does not count.
    pub fn users_of(&self, id: &CredentialId) -> Vec<&Session> {
        let uses = |session: &&Session| {
            let fields = &session.fields;
            fields.auth_method == AuthMethod::Credential
                && fields.credential_id.as_ref() == Some(id)
        };
        self.sessions.iter().filter(uses).collect()
    }

    pub fn kind_of(&self, id: &CredentialId) -> Option<CredentialKind> {
        self.credential(id).map(|credential| credential.fields.kind)
    }

    /// The jump hosts that lead to a session, the first one first, or why they lead
    /// nowhere.
    pub fn route(&self, session: &Session) -> Result<Vec<&Session>, String> {
        let mut route: Vec<&Session> = Vec::new();
        let mut next = session.fields.through.as_ref();
        while let Some(id) = next {
            let jump_host = self.session(id).ok_or("Its jump host no longer exists.")?;
            let SessionFields { name, protocol, through, .. } = &jump_host.fields;
            if *protocol != Protocol::Ssh {
                return Err(format!("{name} is not an SSH session, so it cannot be a jump host."));
            }
            if *id == session.id || route.iter().any(|it| it.id == *id) {
                return Err("Its jump hosts lead in a circle.".to_owned());
            }
            route.push(jump_host);
            next = through.as_ref();
        }
        route.reverse();
        Ok(route)
    }

    /// The sessions that connect through this one, in list order.
    pub fn behind(&self, id: &SessionId) -> Vec<&Session> {
        let sessions = self.sessions.iter();
        sessions.filter(|session| session.fields.through.as_ref() == Some(id)).collect()
    }

    /// What can be the jump host for a session, in list order. One that is new has no ID.
    pub fn jump_hosts_for(&self, id: Option<&SessionId>) -> Vec<&Session> {
        let leads_back = |route: &[&Session]| route.iter().any(|it| Some(&it.id) == id);
        let fits = |session: &&Session| {
            session.fields.protocol == Protocol::Ssh
                && Some(&session.id) != id
                && self.route(session).is_ok_and(|route| !leads_back(&route))
        };
        self.sessions.iter().filter(fits).collect()
    }

    /// Why a session cannot be opened until someone edits it, or one of its jump hosts.
    pub fn problem(&self, session: &Session) -> Option<String> {
        let own_problem = |session: &Session| {
            let problems = session.fields.problems(|id| self.kind_of(id));
            problems.first().map(|problem| problem.message)
        };
        if let Some(problem) = own_problem(session) {
            return Some(problem.to_owned());
        }
        match self.route(session) {
            Ok(route) => route.into_iter().find_map(|jump_host| {
                let problem = own_problem(jump_host)?;
                Some(format!("Its jump host {} needs details: {problem}", jump_host.fields.name))
            }),
            Err(reason) => Some(reason),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportOutcome {
    Imported(ImportSummary),
    /// The same file was imported before. Nothing changed.
    AlreadyImported(ImportSummary),
}

pub struct Store {
    connection: Connection,
    path: PathBuf,
}

impl Store {
    /// Opens the library, creating it only if the file does not exist yet.
    pub fn open(path: &Path, now: Millis) -> Result<Self> {
        let connection = schema::open(path, schema::MIGRATIONS, now)?;
        Ok(Self { connection, path: path.to_owned() })
    }

    /// Keeps a copy of the library from each of the last days it was used. Call
    /// this only after [`Self::load`] has worked: copies of a damaged library
    /// would push out the good ones.
    pub fn back_up_daily(&self, now: Millis) -> Result<()> {
        schema::back_up_daily(&self.connection, &self.path, now)
    }

    pub fn load(&self) -> Result<Library> {
        load(&self.connection)
    }

    pub fn create_session(&mut self, fields: SessionFields, now: Millis) -> Result<SessionId> {
        let id = SessionId::generate();
        self.create_sessions(vec![(id.clone(), fields)], now)?;
        Ok(id)
    }

    /// Adds profiles at the end of the list, all of them or none. They come with new IDs,
    /// so that one can be the jump host for another.
    pub fn create_sessions(
        &mut self,
        profiles: Vec<(SessionId, SessionFields)>,
        now: Millis,
    ) -> Result<()> {
        let next = "SELECT COALESCE(MAX(position), -1) + 1 FROM sessions";
        self.write(|transaction| {
            let first: i64 = transaction.query_row(next, [], |row| row.get(0))?;
            for (position, (id, fields)) in (first..).zip(profiles) {
                let session = Session {
                    id,
                    fields,
                    last_used_at: None,
                    created_at: now,
                    updated_at: now,
                    missing_credential: None,
                    forwards: Vec::new(),
                };
                insert_session(transaction, &session, position)?;
            }
            Ok(())
        })
    }

    /// Replaces the editable fields and settles any repair left by an import.
    pub fn update_session(
        &mut self,
        id: &SessionId,
        fields: &SessionFields,
        now: Millis,
    ) -> Result<()> {
        self.write(|transaction| {
            if let Some(folder) = &fields.folder {
                open_folder(transaction, folder)?;
            }
            found(transaction.execute(
                "UPDATE sessions SET name = ?2, protocol = ?3, host = ?4, port = ?5,
                    username = ?6, auth_method = ?7, credential_id = ?8, folder = ?9, tags = ?10,
                    notes = ?11, favorite = ?12, ssh_options = ?13, rdp_options = ?14,
                    updated_at = ?15, program = ?16, through = ?17, working_directory = ?18,
                    missing_credential_id = NULL
                 WHERE id = ?1",
                params![
                    id.as_str(),
                    fields.name,
                    fields.protocol.as_str(),
                    fields.host,
                    fields.port,
                    fields.username,
                    fields.auth_method.as_str(),
                    fields.credential_id.as_ref().map(CredentialId::as_str),
                    fields.folder,
                    to_json(&fields.tags),
                    fields.notes,
                    fields.favorite,
                    fields.ssh.as_ref().map(to_json),
                    fields.rdp.as_ref().map(to_json),
                    now,
                    fields.program,
                    fields.through.as_ref().map(SessionId::as_str),
                    fields.working_directory,
                ],
            )?)
        })
    }

    /// Deletes a profile that no other one connects through, and retires the secrets only
    /// it could use.
    pub fn delete_session(&mut self, id: &SessionId) -> Result<()> {
        self.write(|transaction| {
            let behind = "SELECT name FROM sessions WHERE through = ?1 ORDER BY position";
            let behind = names(transaction, behind, id.as_str())?;
            if !behind.is_empty() {
                return Err(StoreError::JumpHostInUse(behind));
            }
            retire(transaction, &SecretOwner::SessionPassword(id.clone()))?;
            retire(transaction, &SecretOwner::SessionPassphrase(id.clone()))?;
            found(transaction.execute("DELETE FROM sessions WHERE id = ?1", [id.as_str()])?)
        })
    }

    /// Adds a forward to a session, or changes the one with the same ID.
    pub fn save_forward(&mut self, session: &SessionId, rule: &ForwardRule) -> Result<()> {
        self.change_forwards(session, |forwards| {
            match forwards.iter_mut().find(|saved| saved.id == rule.id) {
                Some(saved) => *saved = rule.clone(),
                None => forwards.push(rule.clone()),
            }
        })
    }

    /// Does nothing if it is gone already.
    pub fn delete_forward(&mut self, session: &SessionId, id: &ForwardId) -> Result<()> {
        self.change_forwards(session, |forwards| forwards.retain(|saved| saved.id != *id))
    }

    fn change_forwards(
        &mut self,
        session: &SessionId,
        change: impl FnOnce(&mut Vec<ForwardRule>),
    ) -> Result<()> {
        self.write(|transaction| {
            let sql = "SELECT forwards FROM sessions WHERE id = ?1";
            let saved = transaction.query_row(sql, [session.as_str()], |row| row.get(0));
            let saved: String = saved.optional()?.ok_or(StoreError::NotFound)?;
            let mut forwards = from_json(&saved, "sessions.forwards")?;
            change(&mut forwards);
            let sql = "UPDATE sessions SET forwards = ?2 WHERE id = ?1";
            found(transaction.execute(sql, [session.as_str(), &to_json(&forwards)])?)
        })
    }

    pub fn toggle_favorite(&mut self, id: &SessionId) -> Result<()> {
        let sql = "UPDATE sessions SET favorite = NOT favorite WHERE id = ?1";
        found(self.connection.execute(sql, params![id.as_str()])?)
    }

    /// Records a successful connection.
    pub fn mark_used(&mut self, id: &SessionId, now: Millis) -> Result<()> {
        let sql = "UPDATE sessions SET last_used_at = ?2 WHERE id = ?1";
        found(self.connection.execute(sql, params![id.as_str(), now])?)
    }

    /// Puts a session into a folder, or out of all of them. There it comes in front of
    /// another session, or last. A folder that is not there yet is made.
    pub fn place(
        &mut self,
        id: &SessionId,
        folder: Option<&str>,
        before: Option<&SessionId>,
    ) -> Result<()> {
        self.write(|transaction| {
            if let Some(name) = folder {
                let sql = format!("{ADD_FOLDER} ON CONFLICT (name) DO NOTHING");
                transaction.execute(&sql, [name])?;
            }
            let sql = "UPDATE sessions SET folder = ?2 WHERE id = ?1";
            found(transaction.execute(sql, params![id.as_str(), folder])?)?;
            move_row(transaction, ("sessions", "id"), id.as_str(), before.map(SessionId::as_str))
        })
    }

    /// Puts a folder in front of another, or last.
    pub fn place_folder(&mut self, name: &str, before: Option<&str>) -> Result<()> {
        self.write(|transaction| move_row(transaction, ("folders", "name"), name, before))
    }

    pub fn create_folder(&mut self, name: &str) -> Result<()> {
        self.connection.execute(ADD_FOLDER, [name])?;
        Ok(())
    }

    /// Its sessions stay in it.
    pub fn rename_folder(&mut self, from: &str, to: &str) -> Result<()> {
        let sql = "UPDATE folders SET name = ?2 WHERE name = ?1";
        found(self.connection.execute(sql, [from, to])?)
    }

    /// Opens a folder, or closes it.
    pub fn toggle_folder(&mut self, name: &str) -> Result<()> {
        let sql = "UPDATE folders SET is_open = NOT is_open WHERE name = ?1";
        found(self.connection.execute(sql, [name])?)
    }

    /// Its sessions stay, without a folder.
    pub fn delete_folder(&mut self, name: &str) -> Result<()> {
        found(self.connection.execute("DELETE FROM folders WHERE name = ?1", [name])?)
    }

    pub fn create_credential(
        &mut self,
        fields: CredentialFields,
        secret: Option<&SecretRef>,
        now: Millis,
    ) -> Result<CredentialId> {
        let credential = Credential {
            id: CredentialId::generate(),
            fields,
            last_used_at: None,
            created_at: now,
            updated_at: now,
        };
        self.write(|transaction| {
            insert_credential(transaction, &credential, None)?;
            match secret {
                Some(reference) => {
                    link(transaction, &SecretOwner::Credential(credential.id.clone()), reference)
                }
                None => Ok(()),
            }
        })?;
        Ok(credential.id)
    }

    pub fn update_credential(
        &mut self,
        id: &CredentialId,
        fields: &CredentialFields,
        now: Millis,
    ) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE credentials SET name = ?2, kind = ?3, identifier = ?4, notes = ?5,
                favorite = ?6, updated_at = ?7
             WHERE id = ?1",
            params![
                id.as_str(),
                fields.name,
                fields.kind.as_str(),
                fields.identifier,
                fields.notes,
                fields.favorite,
                now,
            ],
        )?;
        found(changed)
    }

    /// Deletes a credential nobody signs in with and retires its secret.
    pub fn delete_credential(&mut self, id: &CredentialId) -> Result<()> {
        self.write(|transaction| {
            let users = "SELECT name FROM sessions
                WHERE credential_id = ?1 AND auth_method = 'credential' ORDER BY position";
            let users = names(transaction, users, id.as_str())?;
            if !users.is_empty() {
                return Err(StoreError::CredentialInUse(users));
            }
            // Profiles that merely remember it from an earlier sign-in method let go.
            let forget = "UPDATE sessions SET credential_id = NULL WHERE credential_id = ?1";
            transaction.execute(forget, [id.as_str()])?;
            retire(transaction, &SecretOwner::Credential(id.clone()))?;
            found(transaction.execute("DELETE FROM credentials WHERE id = ?1", [id.as_str()])?)
        })
    }

    pub fn save_settings(&mut self, settings: &Settings) -> Result<()> {
        save_settings(&self.connection, settings)
    }

    /// Saves what differs between `before` and `after`. The rest may have changed since
    /// someone looked at it, and stays.
    pub fn change_settings(&mut self, before: &Settings, after: &Settings) -> Result<()> {
        let saved = load_settings(&self.connection)?;
        let [mut settings, before, after] = [&saved, before, after].map(|it| json!(it));
        for (name, value) in after.as_object().into_iter().flatten() {
            if before[name] != *value {
                settings[name] = value.clone();
            }
        }
        self.save_settings(&from_json(&settings.to_string(), "settings.value")?)
    }

    /// Whether RuneDesk opens locked. It is no setting, because restoring those must not
    /// turn it off.
    pub fn locks_app(&self) -> Result<bool> {
        let sql = "SELECT locks_app FROM vault";
        let locks = self.connection.query_row(sql, [], |row| row.get(0)).optional()?;
        Ok(locks.unwrap_or(false))
    }

    pub fn set_locks_app(&mut self, locks: bool) -> Result<()> {
        let sql = "INSERT OR REPLACE INTO vault (id, locks_app) VALUES (1, ?1)";
        self.connection.execute(sql, [locks])?;
        Ok(())
    }

    pub fn add_passkey(&mut self, passkey: &Passkey) -> Result<()> {
        let Passkey { name, handle, public_key, created_at } = passkey;
        self.connection.execute(
            "INSERT INTO passkeys (handle, name, public_key, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![handle, name, public_key, created_at],
        )?;
        Ok(())
    }

    pub fn remove_passkey(&mut self, handle: &[u8]) -> Result<()> {
        found(self.connection.execute("DELETE FROM passkeys WHERE handle = ?1", [handle])?)
    }

    /// Lets go of every secret and passkey, and does not lock RuneDesk any more. Whoever
    /// had a secret is known to need a new one.
    pub fn forget_secrets(&mut self) -> Result<()> {
        self.write(|transaction| {
            transaction.execute_batch(
                "INSERT INTO retired_secrets (reference)
                     SELECT reference FROM secrets WHERE reference IS NOT NULL;
                 UPDATE secrets SET reference = NULL;
                 DELETE FROM passkeys;
                 UPDATE vault SET locks_app = 0;",
            )?;
            Ok(())
        })
    }

    /// Remembers a host key someone verified, replacing any earlier record.
    pub fn trust_host(&mut self, key: &TrustedKey, now: Millis) -> Result<()> {
        self.write(|transaction| {
            forget_host(transaction, &key.host, key.port)?;
            insert_known_host(transaction, &trusted(key, now))
        })
    }

    /// Adds keys from another program's list. An address where a different key
    /// is already trusted is left alone, unless the list has the trusted one as
    /// well. Returns how many keys were added, and how many addresses were not.
    pub fn import_trusted(&mut self, keys: &[TrustedKey], now: Millis) -> Result<(usize, usize)> {
        self.write(|transaction| {
            let known = load(transaction)?.known_hosts;
            let mut addresses = BTreeMap::<_, Vec<&TrustedKey>>::new();
            for key in keys {
                addresses.entry((key.host.to_ascii_lowercase(), key.port)).or_default().push(key);
            }
            let (mut added, mut conflicts) = (0, 0);
            for ((host, port), keys) in addresses {
                let Some(keys) = new_keys(&known, &host, port, keys) else {
                    conflicts += 1;
                    continue;
                };
                // Now that whole keys are known, what v1 kept of one is of no use.
                let sql = "DELETE FROM known_hosts
                           WHERE host = ?1 COLLATE NOCASE AND port = ?2 AND public_key IS NULL";
                transaction.execute(sql, params![host, port])?;
                for key in &keys {
                    insert_known_host(transaction, &trusted(key, now))?;
                }
                added += keys.len();
            }
            Ok((added, conflicts))
        })
    }

    /// Forgets every key recorded for this address.
    pub fn forget_host(&mut self, host: &str, port: u16) -> Result<()> {
        found(forget_host(&self.connection, host, port)?)
    }

    /// Points an owner at a secret that is already stored, and retires the old one.
    pub fn link_secret(&mut self, owner: &SecretOwner, reference: &SecretRef) -> Result<()> {
        self.write(|transaction| link(transaction, owner, reference))
    }

    pub fn secret(&self, owner: &SecretOwner) -> Result<Option<SecretLink>> {
        let (kind, id) = owner.columns();
        let sql = "SELECT reference FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2";
        let row: Option<Option<String>> =
            self.connection.query_row(sql, [kind, id], |row| row.get(0)).optional()?;
        Ok(row.map(SecretLink::from_column))
    }

    /// Queues a reference for removal before its value is written, so an
    /// interrupted save cannot leave the value behind. Linking undoes this.
    pub fn stage_secret(&mut self, reference: &SecretRef) -> Result<()> {
        let sql = "INSERT INTO retired_secrets (reference) VALUES (?1)";
        self.connection.execute(sql, [reference.as_str()])?;
        Ok(())
    }

    pub fn unlink_secret(&mut self, owner: &SecretOwner) -> Result<()> {
        self.write(|transaction| retire(transaction, owner))
    }

    /// References whose values still have to be removed from the secret store.
    pub fn retired_secrets(&self) -> Result<Vec<SecretRef>> {
        let mut statement = self.connection.prepare("SELECT reference FROM retired_secrets")?;
        let references = statement.query_map([], |row| row.get(0).map(SecretRef))?;
        Ok(references.collect::<rusqlite::Result<_>>()?)
    }

    /// Call once the secret store has confirmed the value is gone.
    pub fn forget_retired(&mut self, reference: &SecretRef) -> Result<()> {
        let sql = "DELETE FROM retired_secrets WHERE reference = ?1";
        self.connection.execute(sql, [reference.as_str()])?;
        Ok(())
    }

    /// Writes a checked v1 import in one transaction, or changes nothing.
    pub fn import(&mut self, plan: &ImportPlan, now: Millis) -> Result<ImportOutcome> {
        let sql = "SELECT summary FROM imports WHERE source_digest = ?1";
        let earlier: Option<String> =
            self.connection.query_row(sql, [&plan.digest], |row| row.get(0)).optional()?;
        if let Some(summary) = earlier {
            return Ok(ImportOutcome::AlreadyImported(from_json(&summary, "imports.summary")?));
        }
        if !self.load()?.is_empty() {
            return Err(StoreError::LibraryNotEmpty);
        }
        let summary = plan.summary();
        self.write(|transaction| {
            for imported in &plan.credentials {
                let keychain_ref = imported.legacy_keychain_ref.as_deref();
                insert_credential(transaction, &imported.credential, keychain_ref)?;
            }
            let groups = plan.sessions.iter().filter_map(|it| it.fields.folder.as_deref());
            let mut groups: Vec<_> = groups.collect();
            groups.sort_by_key(|name| name.to_lowercase());
            for group in groups {
                open_folder(transaction, group)?;
            }
            for (position, session) in (0_i64..).zip(&plan.sessions) {
                insert_session(transaction, session, position)?;
            }
            for host in &plan.known_hosts {
                insert_known_host(transaction, host)?;
            }
            for owner in &plan.needs_input {
                let (kind, id) = owner.columns();
                let sql = "INSERT INTO secrets (owner_kind, owner_id) VALUES (?1, ?2)";
                transaction.execute(sql, [kind, id])?;
            }
            save_settings(transaction, &plan.settings)?;
            transaction.execute(
                "INSERT INTO imports (source_digest, completed_at, summary) VALUES (?1, ?2, ?3)",
                params![plan.digest, now, to_json(&summary)],
            )?;
            match import_difference(&load(transaction)?, plan) {
                Some(difference) => Err(StoreError::ImportMismatch(difference)),
                None => Ok(()),
            }
        })?;
        self.check_saved_import(plan)?;
        Ok(ImportOutcome::Imported(summary))
    }

    /// Reads a finished import back from the file, as the next start will.
    fn check_saved_import(&self, plan: &ImportPlan) -> Result<()> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let saved = load(&Connection::open_with_flags(&self.path, flags)?)?;
        match import_difference(&saved, plan) {
            Some(difference) => {
                Err(StoreError::Damaged(format!("after saving the import, {difference}")))
            }
            None => Ok(()),
        }
    }

    fn write<T>(&mut self, change: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let transaction = self.connection.transaction()?;
        let value = change(&transaction)?;
        transaction.commit()?;
        Ok(value)
    }
}

/// What was stored differently from what was planned, if anything.
fn import_difference(stored: &Library, plan: &ImportPlan) -> Option<&'static str> {
    let credentials = || plan.credentials.iter().map(|imported| &imported.credential);
    let needs_input = plan.needs_input.iter().map(|owner| (owner.clone(), SecretLink::NeedsInput));
    // A key that was trusted here before the import stays, and is worth more.
    let is_recorded = |host: &KnownHost| {
        stored.known_hosts.iter().any(|saved| {
            let same = (&saved.host, saved.port, &saved.algorithm)
                == (&host.host, host.port, &host.algorithm);
            saved == host || (same && matches!(saved.trust, HostTrust::Trusted { .. }))
        })
    };
    if stored.sessions != plan.sessions {
        Some("profiles differ")
    } else if stored.credentials.len() != plan.credentials.len()
        || !credentials().all(|credential| stored.credential(&credential.id) == Some(credential))
    {
        Some("credentials differ")
    } else if stored.settings != plan.settings {
        Some("settings differ")
    } else if !plan.known_hosts.iter().all(is_recorded) {
        Some("known hosts differ")
    } else if stored.secrets != needs_input.collect() {
        Some("the secrets to enter again differ")
    } else {
        None
    }
}

/// The names that a query finds for an ID.
fn names(connection: &Connection, sql: &str, id: &str) -> Result<Vec<String>> {
    let mut statement = connection.prepare(sql)?;
    let names = statement.query_map([id], |row| row.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

fn found(changed_rows: usize) -> Result<()> {
    if changed_rows == 0 { Err(StoreError::NotFound) } else { Ok(()) }
}

fn link(transaction: &Transaction<'_>, owner: &SecretOwner, reference: &SecretRef) -> Result<()> {
    retire(transaction, owner)?;
    let staged = "DELETE FROM retired_secrets WHERE reference = ?1";
    transaction.execute(staged, [reference.as_str()])?;
    let (kind, id) = owner.columns();
    let sql = "INSERT INTO secrets (owner_kind, owner_id, reference) VALUES (?1, ?2, ?3)";
    transaction.execute(sql, [kind, id, reference.as_str()])?;
    Ok(())
}

/// Detaches an owner's secret and queues its value for removal.
fn retire(transaction: &Transaction<'_>, owner: &SecretOwner) -> Result<()> {
    let (kind, id) = owner.columns();
    transaction.execute(
        "INSERT INTO retired_secrets (reference)
         SELECT reference FROM secrets
         WHERE owner_kind = ?1 AND owner_id = ?2 AND reference IS NOT NULL",
        [kind, id],
    )?;
    let sql = "DELETE FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2";
    transaction.execute(sql, [kind, id])?;
    Ok(())
}

/// Adds an open folder behind all others.
const ADD_FOLDER: &str = "INSERT INTO folders (name, is_open, position)
    VALUES (?1, 1, (SELECT coalesce(max(position), 0) + 1 FROM folders))";

/// Shows what is in a folder, also in one that is not there yet.
fn open_folder(connection: &Connection, name: &str) -> Result<()> {
    let sql = format!("{ADD_FOLDER} ON CONFLICT (name) DO UPDATE SET is_open = 1");
    connection.execute(&sql, [name])?;
    Ok(())
}

/// Puts a row in front of another, or last, in a table that has a position for each.
fn move_row(
    transaction: &Transaction<'_>,
    (table, key): (&'static str, &'static str),
    moved: &str,
    before: Option<&str>,
) -> Result<()> {
    let sql = format!("SELECT {key} FROM {table} ORDER BY position, {key}");
    let mut order = rows(transaction, &sql, |row| Ok(row.get::<_, String>(0)?))?;
    let from = order.iter().position(|it| it == moved).ok_or(StoreError::NotFound)?;
    let moved = order.remove(from);
    let to = order.iter().position(|it| Some(it.as_str()) == before);
    order.insert(to.unwrap_or(order.len()), moved);
    let sql = format!("UPDATE {table} SET position = ?2 WHERE {key} = ?1");
    let mut update = transaction.prepare(&sql)?;
    for (position, it) in (0_i64..).zip(&order) {
        update.execute(params![it, position])?;
    }
    Ok(())
}

fn insert_session(connection: &Connection, session: &Session, position: i64) -> Result<()> {
    let fields = &session.fields;
    if let Some(folder) = &fields.folder {
        open_folder(connection, folder)?;
    }
    connection.execute(
        "INSERT INTO sessions (id, position, name, protocol, host, port, username, auth_method,
            credential_id, missing_credential_id, folder, tags, notes, favorite, last_used_at,
            created_at, updated_at, ssh_options, rdp_options, forwards, program, through,
            working_directory)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
            ?19, ?20, ?21, ?22, ?23)",
        params![
            session.id.as_str(),
            position,
            fields.name,
            fields.protocol.as_str(),
            fields.host,
            fields.port,
            fields.username,
            fields.auth_method.as_str(),
            fields.credential_id.as_ref().map(CredentialId::as_str),
            session.missing_credential.as_ref().map(CredentialId::as_str),
            fields.folder,
            to_json(&fields.tags),
            fields.notes,
            fields.favorite,
            session.last_used_at,
            session.created_at,
            session.updated_at,
            fields.ssh.as_ref().map(to_json),
            fields.rdp.as_ref().map(to_json),
            to_json(&session.forwards),
            fields.program,
            fields.through.as_ref().map(SessionId::as_str),
            fields.working_directory,
        ],
    )?;
    Ok(())
}

fn insert_credential(
    connection: &Connection,
    credential: &Credential,
    legacy_keychain_ref: Option<&str>,
) -> Result<()> {
    let fields = &credential.fields;
    connection.execute(
        "INSERT INTO credentials (id, name, kind, identifier, notes, favorite, last_used_at,
            created_at, updated_at, legacy_keychain_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            credential.id.as_str(),
            fields.name,
            fields.kind.as_str(),
            fields.identifier,
            fields.notes,
            fields.favorite,
            credential.last_used_at,
            credential.created_at,
            credential.updated_at,
            legacy_keychain_ref,
        ],
    )?;
    Ok(())
}

/// Those of the keys for an address that are not trusted yet, or `None` if they
/// go against the ones that are. A list with none of those may well be older than
/// the last change of key.
fn new_keys<'a>(
    known: &[KnownHost],
    host: &str,
    port: u16,
    keys: Vec<&'a TrustedKey>,
) -> Option<Vec<&'a TrustedKey>> {
    let trusted = known.iter().filter(|known| known.is_at(host, port));
    let trusted: Vec<_> = trusted
        .filter_map(|known| match &known.trust {
            HostTrust::Trusted { public_key } => Some((&known.algorithm, public_key)),
            HostTrust::Unverified { .. } => None,
        })
        .collect();
    let is_trusted = |key: &&TrustedKey| trusted.contains(&(&key.algorithm, &key.public_key));
    let (old, new): (Vec<_>, Vec<_>) = keys.into_iter().partition(is_trusted);
    let replaces = |key: &&TrustedKey| trusted.iter().any(|(kind, _)| **kind == key.algorithm);
    (trusted.is_empty() || !old.is_empty() && !new.iter().any(replaces)).then_some(new)
}

fn trusted(key: &TrustedKey, now: Millis) -> KnownHost {
    let TrustedKey { host, port, algorithm, public_key } = key.clone();
    KnownHost { host, port, algorithm, trust: HostTrust::Trusted { public_key }, verified_at: now }
}

/// Returns how many keys were on record.
fn forget_host(connection: &Connection, host: &str, port: u16) -> Result<usize> {
    let sql = "DELETE FROM known_hosts WHERE host = ?1 COLLATE NOCASE AND port = ?2";
    Ok(connection.execute(sql, params![host, port])?)
}

/// Replaces an earlier record, except that an unverified one never takes the
/// place of a trusted key.
fn insert_known_host(connection: &Connection, host: &KnownHost) -> Result<()> {
    let (public_key, legacy_fingerprint) = match &host.trust {
        HostTrust::Trusted { public_key } => (Some(public_key), None),
        HostTrust::Unverified { legacy_fingerprint } => (None, Some(legacy_fingerprint)),
    };
    connection.execute(
        "INSERT INTO known_hosts
            (host, port, algorithm, public_key, legacy_fingerprint, verified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (host, port, algorithm) DO UPDATE SET
            public_key = excluded.public_key,
            legacy_fingerprint = excluded.legacy_fingerprint,
            verified_at = excluded.verified_at
         WHERE known_hosts.public_key IS NULL OR excluded.public_key IS NOT NULL",
        params![
            host.host,
            host.port,
            host.algorithm,
            public_key,
            legacy_fingerprint,
            host.verified_at,
        ],
    )?;
    Ok(())
}

fn save_settings(connection: &Connection, settings: &Settings) -> Result<()> {
    let sql = "INSERT OR REPLACE INTO settings (id, value) VALUES (1, ?1)";
    connection.execute(sql, [to_json(settings)])?;
    Ok(())
}

fn load_settings(connection: &Connection) -> Result<Settings> {
    let settings: Option<String> = connection
        .query_row("SELECT value FROM settings WHERE id = 1", [], |row| row.get(0))
        .optional()?;
    let settings = settings.map(|text| from_json(&text, "settings.value")).transpose()?;
    Ok(settings.unwrap_or_default())
}

fn load(connection: &Connection) -> Result<Library> {
    let secrets = rows(connection, "SELECT * FROM secrets", |row| {
        let kind: String = row.get("owner_kind")?;
        let owner = SecretOwner::from_columns(&kind, row.get("owner_id")?)?;
        let link = SecretLink::from_column(row.get("reference")?);
        Ok((owner, link))
    })?;
    Ok(Library {
        sessions: rows(connection, "SELECT * FROM sessions ORDER BY position, id", session)?,
        folders: rows(connection, "SELECT * FROM folders ORDER BY position, name", |row| {
            Ok(Folder { name: row.get("name")?, is_open: row.get("is_open")? })
        })?,
        credentials: rows(
            connection,
            "SELECT * FROM credentials ORDER BY name COLLATE NOCASE, id",
            credential,
        )?,
        settings: load_settings(connection)?,
        known_hosts: rows(
            connection,
            "SELECT * FROM known_hosts ORDER BY host, port, algorithm",
            known_host,
        )?,
        passkeys: rows(connection, "SELECT * FROM passkeys ORDER BY created_at, handle", passkey)?,
        secrets: secrets.into_iter().collect(),
    })
}

fn rows<T>(
    connection: &Connection,
    sql: &str,
    mut read: impl FnMut(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query([])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(read(row)?);
    }
    Ok(items)
}

fn session(row: &Row<'_>) -> Result<Session> {
    let ssh: Option<String> = row.get("ssh_options")?;
    let rdp: Option<String> = row.get("rdp_options")?;
    Ok(Session {
        id: row.get::<_, String>("id")?.into(),
        fields: SessionFields {
            name: row.get("name")?,
            protocol: stored(row, "protocol", Protocol::parse)?,
            host: row.get("host")?,
            port: row.get("port")?,
            username: row.get("username")?,
            auth_method: stored(row, "auth_method", crate::model::AuthMethod::parse)?,
            credential_id: row.get::<_, Option<String>>("credential_id")?.map(Into::into),
            folder: row.get("folder")?,
            tags: from_json(&row.get::<_, String>("tags")?, "sessions.tags")?,
            notes: row.get("notes")?,
            favorite: row.get("favorite")?,
            ssh: ssh.map(|text| from_json(&text, "sessions.ssh_options")).transpose()?,
            rdp: rdp.map(|text| from_json(&text, "sessions.rdp_options")).transpose()?,
            program: row.get("program")?,
            working_directory: row.get("working_directory")?,
            through: row.get::<_, Option<String>>("through")?.map(Into::into),
        },
        forwards: from_json(&row.get::<_, String>("forwards")?, "sessions.forwards")?,
        last_used_at: row.get("last_used_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        missing_credential: row.get::<_, Option<String>>("missing_credential_id")?.map(Into::into),
    })
}

fn credential(row: &Row<'_>) -> Result<Credential> {
    Ok(Credential {
        id: row.get::<_, String>("id")?.into(),
        fields: CredentialFields {
            name: row.get("name")?,
            kind: stored(row, "kind", crate::model::CredentialKind::parse)?,
            identifier: row.get("identifier")?,
            notes: row.get("notes")?,
            favorite: row.get("favorite")?,
        },
        last_used_at: row.get("last_used_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn known_host(row: &Row<'_>) -> Result<KnownHost> {
    let trust = match row.get::<_, Option<String>>("public_key")? {
        Some(public_key) => HostTrust::Trusted { public_key },
        None => HostTrust::Unverified { legacy_fingerprint: row.get("legacy_fingerprint")? },
    };
    Ok(KnownHost {
        host: row.get("host")?,
        port: row.get("port")?,
        algorithm: row.get("algorithm")?,
        trust,
        verified_at: row.get("verified_at")?,
    })
}

fn passkey(row: &Row<'_>) -> Result<Passkey> {
    Ok(Passkey {
        name: row.get("name")?,
        handle: row.get("handle")?,
        public_key: row.get("public_key")?,
        created_at: row.get("created_at")?,
    })
}

fn stored<T>(row: &Row<'_>, column: &str, parse: impl Fn(&str) -> Option<T>) -> Result<T> {
    let text: String = row.get(column)?;
    parse(&text).ok_or_else(|| StoreError::Damaged(format!("unknown {column} {text:?}")))
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("plain data always serializes")
}

fn from_json<T: DeserializeOwned>(text: &str, column: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|error| StoreError::Damaged(format!("{column}: {error}")))
}
