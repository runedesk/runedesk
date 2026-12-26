//! The one thread that owns the library and the secret store.
//!
//! Screens send a [`Request`] and later receive a [`Notice`]. Both the database
//! and the system keyring can block, so neither is ever touched while drawing.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::fs::File;
use std::iter;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use tokio::sync::oneshot;

use crate::crash;
use crate::model::{
    CredentialFields, CredentialId, ForwardId, ForwardRule, Millis, Passkey, Session,
    SessionFields, SessionId, Settings, TrustedKey,
};
use crate::platform::paths::AppPaths;
use crate::store::{
    self, Backup, ImportOutcome, ImportPlan, Library, SecretOwner, SecretRef, Store, StoreError,
};
use crate::vault::{self, Secret, SecretError, SecretStore, VaultError, Verified};

/// What to do with a secret when its owner is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretChange {
    Keep,
    Set(Secret),
    Forget,
}

#[derive(Debug)]
pub enum Request {
    /// Creates a profile when `id` is `None`. `connect` is handed back in the
    /// reply, so connecting waits until the profile is really saved.
    SaveSession {
        id: Option<SessionId>,
        fields: Box<SessionFields>,
        password: SecretChange,
        passphrase: SecretChange,
        connect: bool,
    },
    DeleteSession(SessionId),
    /// Adds it to the favorites, or removes it from them.
    ToggleFavorite(SessionId),
    /// Puts a session into a folder or out of all of them, in front of another or last.
    Place {
        session: SessionId,
        folder: Option<String>,
        before: Option<SessionId>,
    },
    /// Puts a folder in front of another or last.
    PlaceFolder {
        folder: String,
        before: Option<String>,
    },
    CreateFolder(String),
    RenameFolder {
        from: String,
        to: String,
    },
    /// Opens a folder in the list, or closes it.
    ToggleFolder(String),
    /// Its sessions stay in the list.
    DeleteFolder(String),
    /// Adds a forward to a session, or changes the one with the same ID.
    SaveForward(SessionId, ForwardRule),
    DeleteForward(SessionId, ForwardId),
    MarkUsed(SessionId),
    /// With new IDs, because one can be the jump host for another.
    ImportHosts(Vec<(SessionId, SessionFields)>),
    ImportProfile(Box<ImportPlan>),
    SaveCredential {
        id: Option<CredentialId>,
        fields: CredentialFields,
        secret: SecretChange,
    },
    DeleteCredential(CredentialId),
    /// `ticket` comes back with the answer, so one that nobody waits for any
    /// more can be dropped.
    Reveal {
        id: CredentialId,
        ticket: u64,
    },
    /// Saves what someone changed in the settings they had before them.
    ChangeSettings {
        before: Settings,
        after: Settings,
    },
    /// Call only after someone was verified, if anything can do that.
    AddPasskey(Passkey),
    /// The handle of the passkey. Call only after someone was verified.
    RemovePasskey(Vec<u8>),
    /// Whether RuneDesk opens locked. Call only after someone was verified, if anything
    /// can do that.
    LockApp(bool),
    /// Deletes every saved secret and every passkey, unlocks RuneDesk and has it open
    /// unlocked from then on. For someone who cannot unlock it any more.
    ForgetSecrets,
    /// Saves what let `session` sign in, unless that has been edited since.
    SaveSecret {
        session: Box<Session>,
        owner: SecretOwner,
        secret: Secret,
    },
    /// Refuses every saved secret until someone is verified.
    Lock,
    Unlock(Verified),
    /// Trusts this key, and no other, at its address.
    TrustHost(TrustedKey),
    ImportKnownHosts(Vec<TrustedKey>),
    ForgetHost {
        host: String,
        port: u16,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    SessionSaved {
        id: SessionId,
        connect: bool,
    },
    FolderSaved(String),
    CredentialSaved(CredentialId),
    Revealed {
        id: CredentialId,
        ticket: u64,
        secret: Secret,
    },
    HostsImported(usize),
    ProfileImported(ImportOutcome),
    /// `conflicts` counts addresses where another key was trusted already.
    KeysImported {
        keys: usize,
        conflicts: usize,
    },
    /// `left` counts values that the system did not delete yet.
    SecretsForgotten {
        left: usize,
    },
    Done,
}

/// What can be done with the saved secrets right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VaultState {
    pub locked: bool,
    /// Whether RuneDesk opens locked.
    pub locks_app: bool,
    /// Why the system's protected storage cannot be used, if it cannot.
    pub unavailable: Option<String>,
    /// Secrets the library refers to that were gone when they were needed.
    pub missing: HashSet<SecretOwner>,
}

#[derive(Clone, Debug)]
pub enum Notice {
    /// The library or its secrets opened or changed. Always sent before the reply
    /// that caused it.
    Library(Arc<Library>, VaultState),
    /// The library could not be opened. Nothing was changed, and nothing else
    /// works until [`Desk::reopen`] succeeds.
    Unavailable {
        reason: String,
        /// Copies that could replace a damaged library, newest first.
        backups: Vec<Backup>,
    },
    Reply(Reply),
    /// A request failed. The library is as it was before it.
    Failed(String),
}

/// Opens the operating system's secret store.
pub type OpenSecrets = Box<dyn Fn() -> Result<Box<dyn SecretStore>, SecretError> + Send>;

/// The secret store, for as long as RuneDesk is not locked.
struct Secrets {
    open: OpenSecrets,
    /// Opening it can fail; saved profiles still work without it.
    store: Result<Box<dyn SecretStore>, SecretError>,
    locked: bool,
    missing: HashSet<SecretOwner>,
}

impl Secrets {
    fn check_unlocked(&self) -> Result<(), SecretError> {
        if self.locked { Err(SecretError::Locked) } else { Ok(()) }
    }

    /// Tries once more to open a store that was not available before.
    fn get(&mut self) -> Result<&dyn SecretStore, SecretError> {
        self.check_unlocked()?;
        if self.store.is_err() {
            self.store = (self.open)();
        }
        self.store.as_deref().map_err(Clone::clone)
    }
}

/// The state behind the thread. Tests drive it directly.
pub struct Librarian {
    store: Store,
    secrets: Secrets,
    locks_app: bool,
}

type Outcome<T> = Result<T, VaultError>;

/// A change to a secret, with a new value already in the secret store.
enum Staged {
    Keep,
    Link(SecretRef),
    Forget,
}

impl Librarian {
    pub fn new(store: Store, open: OpenSecrets) -> Outcome<Self> {
        let locks_app = store.locks_app()?;
        let secrets = Secrets { store: open(), open, locked: locks_app, missing: HashSet::new() };
        let mut librarian = Self { store, secrets, locks_app };
        // Finish removals that an earlier run could not. Trying again next time
        // is the right answer to any failure here.
        let _ = librarian.clean_up();
        Ok(librarian)
    }

    pub fn library(&self) -> Outcome<Library> {
        Ok(self.store.load()?)
    }

    pub fn vault(&self) -> VaultState {
        VaultState {
            locked: self.secrets.locked,
            locks_app: self.locks_app,
            unavailable: self.secrets.store.as_ref().err().map(ToString::to_string),
            missing: self.secrets.missing.clone(),
        }
    }

    /// Reads a secret, unless RuneDesk is locked.
    pub fn secret(&mut self, owner: &SecretOwner) -> Outcome<Secret> {
        let secret = vault::read(&self.store, self.secrets.get()?, owner);
        if matches!(secret, Err(VaultError::Secret(SecretError::Missing))) {
            self.secrets.missing.insert(owner.clone());
        }
        secret
    }

    /// Reads a secret for a connection that started with `session`.
    pub fn secret_for(&mut self, session: &Session, owner: &SecretOwner) -> Outcome<Secret> {
        self.check_unchanged(session)?;
        self.secret(owner)
    }

    fn check_unchanged(&self, session: &Session) -> Outcome<()> {
        let library = self.library()?;
        let saved = library.session(&session.id);
        if saved.is_some_and(|saved| saved.fields.signs_in_like(&session.fields)) {
            Ok(())
        } else {
            Err(VaultError::SessionChanged)
        }
    }

    /// Removes what nothing refers to any more. Works while RuneDesk is locked,
    /// because it reads nothing.
    fn clean_up(&mut self) -> Outcome<()> {
        match &self.secrets.store {
            Ok(secrets) => vault::clean_up(&mut self.store, &**secrets),
            Err(_) => Ok(()),
        }
    }

    pub fn handle(&mut self, request: Request, now: Millis) -> Outcome<Reply> {
        let done = |()| Reply::Done;
        match request {
            Request::SaveSession { id, fields, password, passphrase, connect } => {
                let id = self.save_session(id, *fields, password, passphrase, now)?;
                Ok(Reply::SessionSaved { id, connect })
            }
            Request::DeleteSession(id) => {
                self.store.delete_session(&id)?;
                self.clean_up().map(done)
            }
            Request::ToggleFavorite(id) => Ok(self.store.toggle_favorite(&id).map(done)?),
            Request::Place { session, folder, before } => {
                Ok(self.store.place(&session, folder.as_deref(), before.as_ref()).map(done)?)
            }
            Request::PlaceFolder { folder, before } => {
                Ok(self.store.place_folder(&folder, before.as_deref()).map(done)?)
            }
            Request::CreateFolder(name) => {
                self.store.create_folder(&name)?;
                Ok(Reply::FolderSaved(name))
            }
            Request::RenameFolder { from, to } => {
                self.store.rename_folder(&from, &to)?;
                Ok(Reply::FolderSaved(to))
            }
            Request::ToggleFolder(name) => Ok(self.store.toggle_folder(&name).map(done)?),
            Request::DeleteFolder(name) => Ok(self.store.delete_folder(&name).map(done)?),
            Request::SaveForward(session, rule) => {
                Ok(self.store.save_forward(&session, &rule).map(done)?)
            }
            Request::DeleteForward(session, id) => {
                Ok(self.store.delete_forward(&session, &id).map(done)?)
            }
            Request::MarkUsed(id) => match self.store.mark_used(&id, now) {
                // Its tab may outlive a deleted profile, and that is fine.
                Ok(()) | Err(StoreError::NotFound) => Ok(Reply::Done),
                Err(error) => Err(error.into()),
            },
            Request::ImportHosts(hosts) => {
                let count = hosts.len();
                self.store.create_sessions(hosts, now)?;
                Ok(Reply::HostsImported(count))
            }
            Request::ImportProfile(plan) => {
                Ok(Reply::ProfileImported(self.store.import(&plan, now)?))
            }
            Request::SaveCredential { id, fields, secret } => {
                let id = self.save_credential(id, fields, secret, now)?;
                Ok(Reply::CredentialSaved(id))
            }
            Request::DeleteCredential(id) => {
                self.secrets.check_unlocked()?;
                self.store.delete_credential(&id)?;
                self.clean_up().map(done)
            }
            Request::Reveal { id, ticket } => {
                let secret = self.secret(&SecretOwner::Credential(id.clone()))?;
                Ok(Reply::Revealed { id, ticket, secret })
            }
            Request::ChangeSettings { before, after } => {
                Ok(self.store.change_settings(&before, &after).map(done)?)
            }
            Request::AddPasskey(passkey) => {
                self.secrets.check_unlocked()?;
                Ok(self.store.add_passkey(&passkey).map(done)?)
            }
            Request::RemovePasskey(handle) => {
                self.secrets.check_unlocked()?;
                Ok(self.store.remove_passkey(&handle).map(done)?)
            }
            Request::LockApp(locks) => {
                self.store.set_locks_app(locks)?;
                self.locks_app = locks;
                Ok(Reply::Done)
            }
            Request::ForgetSecrets => {
                self.store.forget_secrets()?;
                self.locks_app = false;
                self.secrets.locked = false;
                self.secrets.missing.clear();
                // The values can only be deleted from a store that is open.
                let _ = self.secrets.get();
                self.clean_up()?;
                Ok(Reply::SecretsForgotten { left: self.store.retired_secrets()?.len() })
            }
            Request::SaveSecret { session, owner, secret } => {
                self.check_unchanged(&session)?;
                vault::save(&mut self.store, self.secrets.get()?, &owner, &secret)?;
                self.secrets.missing.remove(&owner);
                Ok(Reply::Done)
            }
            Request::Lock => {
                self.secrets.locked = true;
                Ok(Reply::Done)
            }
            Request::Unlock(_) => {
                self.secrets.locked = false;
                Ok(Reply::Done)
            }
            Request::TrustHost(key) => Ok(self.store.trust_host(&key, now).map(done)?),
            Request::ImportKnownHosts(keys) => {
                let (keys, conflicts) = self.store.import_trusted(&keys, now)?;
                Ok(Reply::KeysImported { keys, conflicts })
            }
            Request::ForgetHost { host, port } => {
                Ok(self.store.forget_host(&host, port).map(done)?)
            }
        }
    }

    /// The secrets are stored before the profile that needs them, so a refusal
    /// by the secret store leaves everything as it was.
    fn save_session(
        &mut self,
        id: Option<SessionId>,
        fields: SessionFields,
        password: SecretChange,
        passphrase: SecretChange,
        now: Millis,
    ) -> Outcome<SessionId> {
        let saved = self.stage(password).and_then(|password| {
            let passphrase = self.stage(passphrase)?;
            let id = match id {
                Some(id) => {
                    self.store.update_session(&id, &fields, now)?;
                    id
                }
                None => self.store.create_session(fields, now)?,
            };
            self.settle(&SecretOwner::SessionPassword(id.clone()), password)?;
            self.settle(&SecretOwner::SessionPassphrase(id.clone()), passphrase)?;
            Ok(id)
        });
        self.clean_up()?;
        saved
    }

    fn save_credential(
        &mut self,
        id: Option<CredentialId>,
        fields: CredentialFields,
        secret: SecretChange,
        now: Millis,
    ) -> Outcome<CredentialId> {
        let saved = self.stage(secret).and_then(|secret| match id {
            Some(id) => {
                self.store.update_credential(&id, &fields, now)?;
                self.settle(&SecretOwner::Credential(id.clone()), secret)?;
                Ok(id)
            }
            None => {
                let reference = match &secret {
                    Staged::Link(reference) => Some(reference),
                    Staged::Keep | Staged::Forget => None,
                };
                Ok(self.store.create_credential(fields, reference, now)?)
            }
        });
        self.clean_up()?;
        saved
    }

    fn stage(&mut self, change: SecretChange) -> Outcome<Staged> {
        Ok(match change {
            SecretChange::Keep => Staged::Keep,
            SecretChange::Set(secret) => {
                Staged::Link(vault::stage(&mut self.store, self.secrets.get()?, &secret)?)
            }
            SecretChange::Forget => {
                self.secrets.check_unlocked()?;
                Staged::Forget
            }
        })
    }

    fn settle(&mut self, owner: &SecretOwner, staged: Staged) -> Outcome<()> {
        match staged {
            Staged::Keep => return Ok(()),
            Staged::Link(reference) => self.store.link_secret(owner, &reference)?,
            Staged::Forget => self.store.unlink_secret(owner)?,
        }
        self.secrets.missing.remove(owner);
        Ok(())
    }
}

enum Job {
    Handle(Request),
    Secret(Box<Session>, SecretOwner, oneshot::Sender<Outcome<Secret>>),
    Reopen(Option<Backup>),
}

/// Sends work to the thread. Dropping the last one lets the thread finish.
#[derive(Clone)]
pub struct Desk {
    jobs: mpsc::Sender<Job>,
}

impl Desk {
    pub fn send(&self, request: Request) {
        // The thread only stops once every sender is gone.
        let _ = self.jobs.send(Job::Handle(request));
    }

    /// Fetches a secret for a connection that is being set up with `session`.
    pub async fn secret(&self, session: Session, owner: SecretOwner) -> Result<Secret, VaultError> {
        let (answer, answered) = oneshot::channel();
        let _ = self.jobs.send(Job::Secret(Box::new(session), owner, answer));
        let closed = || SecretError::Unavailable("the library is not open".to_owned());
        answered.await.unwrap_or_else(|_| Err(closed().into()))
    }

    /// Tries again after [`Notice::Unavailable`], from a backup when one is given.
    pub fn reopen(&self, backup: Option<Backup>) {
        let _ = self.jobs.send(Job::Reopen(backup));
    }
}

/// Opens the operating system's secret store, given the vault folder.
pub type OpenVault = fn(&Path) -> Result<Box<dyn SecretStore>, SecretError>;

/// The thread's own state: where the library is and how to report on it.
struct Worker<Now, Notify> {
    /// Keeps a second running copy out. Held from the first successful claim.
    claim: OnceCell<File>,
    paths: AppPaths,
    open_vault: OpenVault,
    now: Now,
    notify: Notify,
}

/// Starts the thread, which opens the library first. `notify` delivers each
/// notice and wakes the window.
pub fn start(
    paths: AppPaths,
    open_vault: OpenVault,
    now: impl Fn() -> Millis + Send + 'static,
    notify: impl Fn(Notice) + Send + 'static,
) -> std::io::Result<(Desk, JoinHandle<()>)> {
    let (jobs, inbox) = mpsc::channel();
    let worker = Worker { claim: OnceCell::new(), paths, open_vault, now, notify };
    let thread =
        std::thread::Builder::new().name("library".to_owned()).spawn(move || worker.run(&inbox))?;
    Ok((Desk { jobs }, thread))
}

impl<Now: Fn() -> Millis, Notify: Fn(Notice)> Worker<Now, Notify> {
    fn run(&self, inbox: &mpsc::Receiver<Job>) {
        let mut librarian = None;
        for job in iter::once(Job::Reopen(None)).chain(inbox) {
            if crash::contain(|| self.work(&mut librarian, job)).is_none() {
                self.recover(&mut librarian);
            }
        }
    }

    fn work(&self, librarian: &mut Option<Librarian>, job: Job) {
        match (job, &mut *librarian) {
            (Job::Reopen(backup), None) => *librarian = self.open(backup.as_ref()),
            (Job::Handle(request), Some(librarian)) => self.handle(librarian, request),
            (Job::Secret(session, owner, answer), Some(librarian)) => {
                let before = librarian.vault();
                // The connection may have been canceled while it waited.
                let _ = answer.send(librarian.secret_for(&session, &owner));
                if librarian.vault() != before {
                    self.show(librarian);
                }
            }
            (Job::Handle(_), None) => {
                (self.notify)(Notice::Failed("The library is not open.".to_owned()));
            }
            // Already open, or nobody can be answered: dropping the sender says so.
            (Job::Reopen(_), Some(_)) | (Job::Secret(..), None) => {}
        }
    }

    /// Goes on after a panic. The database takes back what was not finished, and it
    /// stays locked if it was. Without this, nothing would be saved any more, and
    /// nobody would hear of it.
    fn recover(&self, librarian: &mut Option<Librarian>) {
        let is_fine = librarian
            .as_ref()
            .is_some_and(|librarian| crash::contain(|| self.show(librarian)).is_some());
        (self.notify)(if is_fine {
            Notice::Failed(
                "RuneDesk had an internal error. Look whether your last change is there."
                    .to_owned(),
            )
        } else {
            *librarian = None;
            let reason = "RuneDesk had an internal error while it opened them.".to_owned();
            Notice::Unavailable { reason, backups: Vec::new() }
        });
    }

    fn open(&self, backup: Option<&Backup>) -> Option<Librarian> {
        match self.try_open(backup) {
            Ok((librarian, library)) => {
                // An empty one has nothing to lose, and would push out older copies.
                let worth_keeping = !library.is_empty();
                (self.notify)(Notice::Library(Arc::new(library), librarian.vault()));
                // The library is fine, so a failure must not keep anyone out of it.
                if worth_keeping && let Err(error) = librarian.store.back_up_daily((self.now)()) {
                    let reason = format!("Today's backup could not be made. {error}");
                    (self.notify)(Notice::Failed(reason));
                }
                Some(librarian)
            }
            Err(error) => {
                // Someone who was restoring can choose again if that failed.
                let is_repairable = backup.is_some()
                    || matches!(&error, VaultError::Library(error) if error.is_repairable());
                // A folder that cannot be listed offers nothing to restore from.
                let backups = store::usable_backups(&self.paths.database()).unwrap_or_default();
                (self.notify)(Notice::Unavailable {
                    reason: error.to_string(),
                    backups: if is_repairable { backups } else { Vec::new() },
                });
                None
            }
        }
    }

    fn try_open(&self, backup: Option<&Backup>) -> Outcome<(Librarian, Library)> {
        let database = self.paths.database();
        self.paths.prepare().map_err(|source| StoreError::io(&database, source))?;
        if self.claim.get().is_none() {
            // The cell is still empty: only this thread ever fills it.
            let _ = self.claim.set(store::claim(&database)?);
        }
        if let Some(backup) = backup {
            store::restore(&database, backup, (self.now)())?;
        }
        let store = Store::open(&database, (self.now)())?;
        let (open, vault) = (self.open_vault, self.paths.vault());
        let librarian = Librarian::new(store, Box::new(move || open(&vault)))?;
        let library = librarian.library()?;
        Ok((librarian, library))
    }

    fn handle(&self, librarian: &mut Librarian, request: Request) {
        let changes = !matches!(request, Request::Reveal { .. });
        let before = librarian.vault();
        let result = librarian.handle(request, (self.now)());
        if changes || librarian.vault() != before {
            self.show(librarian);
        }
        (self.notify)(match result {
            Ok(reply) => Notice::Reply(reply),
            Err(error) => Notice::Failed(error.to_string()),
        });
    }

    fn show(&self, librarian: &Librarian) {
        (self.notify)(match librarian.library() {
            Ok(library) => Notice::Library(Arc::new(library), librarian.vault()),
            Err(error) => Notice::Failed(error.to_string()),
        });
    }
}
