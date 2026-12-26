//! Requests from the screens, answered through a real database file.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use runedesk::librarian::{self, Desk, Librarian, Notice, OpenVault, Reply, Request, SecretChange};
use runedesk::model::{
    AuthMethod, CredentialFields, CredentialKind, Passkey, Protocol, Session, SessionDraft,
    SessionFields, SessionId, Settings, Theme, TrustedKey,
};
use runedesk::platform::paths::AppPaths;
use runedesk::store::{Library, SecretLink, SecretOwner, SecretRef, Store};
use runedesk::vault::{Secret, SecretError, SecretStore, VaultError};

const NOW: i64 = 1_800_000_000_000;

fn profile(name: &str) -> SessionFields {
    let mut draft = SessionDraft::new();
    draft.fields.name = name.into();
    draft.fields.host = format!("{name}.example");
    draft.fields.username = Some("dev".into());
    draft.validate(|_| None).unwrap()
}

fn save(id: Option<SessionId>, fields: SessionFields, password: SecretChange) -> Request {
    let (fields, passphrase) = (Box::new(fields), SecretChange::Keep);
    Request::SaveSession { id, fields, password, passphrase, connect: true }
}

fn secret(value: &str) -> Secret {
    Secret::new(value.into())
}

struct Test {
    directory: tempfile::TempDir,
}

impl Test {
    fn new() -> Self {
        Self { directory: tempfile::tempdir().unwrap() }
    }

    fn store(&self) -> Store {
        Store::open(&self.directory.path().join("runedesk.sqlite3"), NOW).unwrap()
    }

    fn without_keyring(&self) -> Librarian {
        Librarian::new(self.store(), Box::new(|| no_keyring(Path::new("")))).unwrap()
    }

    #[cfg(windows)]
    fn librarian(&self) -> Librarian {
        let vault = self.directory.path().join("vault");
        let open = move || runedesk::vault::open_os_store(&vault);
        Librarian::new(self.store(), Box::new(open)).unwrap()
    }
}

#[test]
fn profiles_can_be_saved_without_a_keyring_but_their_passwords_cannot() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let refused = save(None, profile("build"), SecretChange::Set(secret("pw")));
    librarian.handle(refused, NOW).unwrap_err();
    assert!(librarian.library().unwrap().is_empty(), "nothing is saved halfway");

    let reply = librarian.handle(save(None, profile("build"), SecretChange::Keep), NOW).unwrap();
    assert!(matches!(reply, Reply::SessionSaved { connect: true, .. }));
    assert_eq!(librarian.library().unwrap().sessions.len(), 1);
}

#[test]
fn a_credential_is_not_created_when_its_secret_cannot_be_stored() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let fields = CredentialFields {
        name: "key".into(),
        kind: CredentialKind::Key,
        identifier: None,
        notes: None,
        favorite: false,
    };
    let request =
        Request::SaveCredential { id: None, fields, secret: SecretChange::Set(secret("k")) };
    librarian.handle(request, NOW).unwrap_err();
    assert!(librarian.library().unwrap().credentials.is_empty());
}

/// A keyring that opens and then refuses to keep anything.
struct Refusing;

impl SecretStore for Refusing {
    fn put(&self, _: &SecretRef, _: &Secret) -> Result<(), SecretError> {
        Err(SecretError::Denied)
    }

    fn read(&self, _: &SecretRef) -> Result<Secret, SecretError> {
        Err(SecretError::Missing)
    }

    fn delete(&self, _: &SecretRef) -> Result<(), SecretError> {
        Ok(())
    }
}

#[test]
fn a_refused_password_leaves_the_library_as_it_was() {
    let test = Test::new();
    let mut librarian = Librarian::new(test.store(), Box::new(|| Ok(Box::new(Refusing)))).unwrap();
    let with_password = |id, name| save(id, profile(name), SecretChange::Set(secret("pw")));
    for _ in 0..2 {
        librarian.handle(with_password(None, "build"), NOW).unwrap_err();
    }
    assert!(librarian.library().unwrap().is_empty(), "trying again adds no copies");

    librarian.handle(save(None, profile("build"), SecretChange::Keep), NOW).unwrap();
    let before = librarian.library().unwrap();
    let id = before.sessions[0].id.clone();
    librarian.handle(with_password(Some(id), "renamed"), NOW).unwrap_err();
    assert_eq!(librarian.library().unwrap(), before);
}

#[test]
fn secrets_are_refused_while_it_is_locked() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    librarian.handle(save(None, profile("build"), SecretChange::Keep), NOW).unwrap();
    let id = librarian.library().unwrap().sessions[0].id.clone();
    assert!(!librarian.vault().locked, "nobody asked for a lock");
    librarian.handle(Request::LockApp(true), NOW).unwrap();
    assert!(!librarian.vault().locked, "only from the next start on");
    drop(librarian);

    let mut librarian = test.without_keyring();
    assert!(librarian.vault().locked && librarian.vault().locks_app);
    let owner = SecretOwner::SessionPassword(id.clone());
    let refused = |result: Result<Reply, VaultError>| {
        assert!(matches!(result, Err(VaultError::Secret(SecretError::Locked))), "{result:?}");
    };
    refused(librarian.secret(&owner).map(|_| Reply::Done));
    refused(librarian.handle(Request::Reveal { id: "any".into(), ticket: 0 }, NOW));
    refused(librarian.handle(Request::DeleteCredential("any".into()), NOW));
    for change in [SecretChange::Set(secret("pw")), SecretChange::Forget] {
        refused(librarian.handle(save(Some(id.clone()), profile("build"), change), NOW));
    }
    // What involves no secret goes on.
    librarian.handle(save(Some(id.clone()), profile("renamed"), SecretChange::Keep), NOW).unwrap();
    librarian.handle(Request::DeleteSession(id), NOW).unwrap();
}

#[test]
fn an_import_adds_keys_only_beside_one_that_is_trusted() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let key = |algorithm: &str, public_key: &str| TrustedKey {
        host: "build.example".into(),
        port: 22,
        algorithm: algorithm.into(),
        public_key: public_key.into(),
    };
    let trusted = key("ssh-ed25519", "AAAA-synthetic-new");
    let other = key("ecdsa-sha2-nistp256", "AAAA-synthetic-other");
    librarian.handle(Request::TrustHost(trusted.clone()), NOW).unwrap();
    let mut import = |keys: Vec<TrustedKey>| {
        let reply = librarian.handle(Request::ImportKnownHosts(keys), NOW).unwrap();
        (reply, librarian.library().unwrap().known_hosts.len())
    };
    // Someone may have replaced exactly this one on purpose.
    let refused = Reply::KeysImported { keys: 0, conflicts: 1 };
    assert_eq!(import(vec![other.clone()]), (refused.clone(), 1));
    let replaced = key("ssh-ed25519", "AAAA-synthetic-old");
    assert_eq!(import(vec![replaced.clone(), other.clone()]), (refused.clone(), 1));
    assert_eq!(import(vec![trusted.clone(), replaced]), (refused, 1));
    // A file that has the trusted one too is about the same server.
    let added = Reply::KeysImported { keys: 1, conflicts: 0 };
    assert_eq!(import(vec![trusted, other]), (added, 2));
}

#[test]
fn a_keyring_that_was_not_there_is_tried_again_when_needed() {
    static READY: AtomicBool = AtomicBool::new(false);
    let test = Test::new();
    let open = || match READY.load(Ordering::Relaxed) {
        true => Ok(Box::new(Refusing) as Box<dyn SecretStore>),
        false => Err(SecretError::Unavailable("no keyring".into())),
    };
    let mut librarian = Librarian::new(test.store(), Box::new(open)).unwrap();
    assert!(librarian.vault().unavailable.is_some());
    READY.store(true, Ordering::Relaxed);
    let owner = SecretOwner::Credential("any".into());
    librarian.secret(&owner).unwrap_err();
    assert_eq!(librarian.vault().unavailable, None);
}

#[test]
fn using_and_starring_do_not_count_as_edits() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    librarian.handle(save(None, profile("build"), SecretChange::Keep), NOW).unwrap();
    let id = librarian.library().unwrap().sessions[0].id.clone();
    librarian.handle(Request::MarkUsed(id.clone()), NOW + 5).unwrap();
    librarian.handle(Request::ToggleFavorite(id), NOW + 6).unwrap();
    let session = librarian.library().unwrap().sessions.remove(0);
    assert_eq!((session.last_used_at, session.updated_at), (Some(NOW + 5), NOW));
}

#[test]
fn what_someone_changes_before_the_first_answer_is_not_lost() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    librarian.handle(save(None, profile("build"), SecretChange::Keep), NOW).unwrap();
    let id = librarian.library().unwrap().sessions[0].id.clone();
    // The window still shows how it was before the first of them.
    for _ in 0..2 {
        librarian.handle(Request::ToggleFavorite(id.clone()), NOW).unwrap();
    }
    assert!(!librarian.library().unwrap().sessions[0].fields.favorite);

    let before = librarian.library().unwrap().settings;
    let strict = Settings { auto_lock_minutes: 1, terminal_font_size: 9.5, ..before.clone() };
    let light = Settings { theme: Theme::Light, ..before.clone() };
    for after in [strict.clone(), light] {
        librarian.handle(Request::ChangeSettings { before: before.clone(), after }, NOW).unwrap();
    }
    let both = Settings { theme: Theme::Light, ..strict };
    assert_eq!(librarian.library().unwrap().settings, both);
}

#[test]
fn the_saved_order_survives_a_restart() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let hosts = ["a", "b", "c"].map(|name| (SessionId::generate(), profile(name))).to_vec();
    assert_eq!(
        librarian.handle(Request::ImportHosts(hosts), NOW).unwrap(),
        Reply::HostsImported(3)
    );
    let ids: Vec<_> = librarian.library().unwrap().sessions.into_iter().map(|s| s.id).collect();
    let (session, before) = (ids[2].clone(), Some(ids[0].clone()));
    librarian.handle(Request::Place { session, folder: None, before }, NOW).unwrap();
    librarian.handle(Request::MarkUsed(ids[1].clone()), NOW).unwrap();
    drop(librarian);
    let library = test.without_keyring().library().unwrap();
    let names: Vec<_> = library.sessions.iter().map(|s| s.fields.name.as_str()).collect();
    assert_eq!(names, ["c", "a", "b"]);
}

/// An ID for each name, and a profile that connects through the one it is given.
fn chain(links: &[(&str, Option<&str>)]) -> Vec<(SessionId, SessionFields)> {
    let ids: HashMap<_, _> = links.iter().map(|(name, _)| (*name, SessionId::generate())).collect();
    let session = |(name, through): &(&str, Option<&str>)| {
        let through = through.map(|name| ids[name].clone());
        (ids[name].clone(), SessionFields { through, ..profile(name) })
    };
    links.iter().map(session).collect()
}

/// What leads to a session, or why nothing does.
fn route(library: &Library, id: &SessionId) -> Result<Vec<String>, String> {
    let route = library.route(library.session(id).unwrap())?;
    Ok(route.into_iter().map(|session| session.fields.name.clone()).collect())
}

fn names(sessions: Vec<&Session>) -> Vec<&str> {
    sessions.into_iter().map(|session| session.fields.name.as_str()).collect()
}

#[test]
fn jump_hosts_are_kept_with_the_sessions_behind_them() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    // The first ones name some that come later.
    let hosts = chain(&[("build", Some("inner")), ("inner", Some("gate")), ("gate", None)]);
    let [build, inner, gate] = [0, 1, 2].map(|at: usize| hosts[at].0.clone());
    librarian.handle(Request::ImportHosts(hosts), NOW).unwrap();
    drop(librarian);

    let mut librarian = test.without_keyring();
    let library = librarian.library().unwrap();
    assert_eq!(route(&library, &build).unwrap(), ["gate", "inner"]);
    assert_eq!(route(&library, &gate).unwrap(), [""; 0]);
    assert_eq!(names(library.behind(&gate)), ["inner"]);
    // Nothing can go through itself, or through what is behind it.
    assert_eq!(names(library.jump_hosts_for(Some(&gate))), [""; 0]);
    assert_eq!(names(library.jump_hosts_for(Some(&inner))), ["gate"]);
    assert_eq!(names(library.jump_hosts_for(None)), ["build", "inner", "gate"]);

    for (id, others) in [(&gate, "inner"), (&inner, "build")] {
        let error = librarian.handle(Request::DeleteSession(id.clone()), NOW).unwrap_err();
        assert_eq!(error.to_string(), format!("This session is still the jump host for {others}."));
    }
    librarian.handle(save(Some(build), profile("build"), SecretChange::Keep), NOW).unwrap();
    librarian.handle(Request::DeleteSession(inner), NOW).unwrap();
    librarian.handle(Request::DeleteSession(gate), NOW).unwrap();
    assert_eq!(names(librarian.library().unwrap().sessions.iter().collect()), ["build"]);
}

#[test]
fn a_session_says_what_is_wrong_with_its_jump_hosts() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let hosts = chain(&[("build", Some("inner")), ("inner", Some("gate")), ("gate", None)]);
    let [build, inner, gate] = [0, 1, 2].map(|at: usize| hosts[at].0.clone());
    librarian.handle(Request::ImportHosts(hosts), NOW).unwrap();
    let mut problem_with = |fields: SessionFields| {
        librarian.handle(save(Some(gate.clone()), fields, SecretChange::Keep), NOW).unwrap();
        let library = librarian.library().unwrap();
        library.problem(library.session(&build).unwrap())
    };
    assert_eq!(problem_with(profile("gate")), None);
    let nobody = SessionFields { username: None, ..profile("gate") };
    let expected = "Its jump host gate needs details: Enter a username.";
    assert_eq!(problem_with(nobody).as_deref(), Some(expected));
    let desktop = SessionFields { protocol: Protocol::Rdp, ..profile("gate") };
    let expected = "gate is not an SSH session, so it cannot be a jump host.";
    assert_eq!(problem_with(desktop).as_deref(), Some(expected));
    let circle = SessionFields { through: Some(inner), ..profile("gate") };
    assert_eq!(problem_with(circle).as_deref(), Some("Its jump hosts lead in a circle."));
}

#[test]
fn a_profile_never_names_a_jump_host_that_is_not_there() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let missing = SessionFields { through: Some(SessionId::generate()), ..profile("build") };
    librarian.handle(save(None, missing, SecretChange::Keep), NOW).unwrap_err();
    assert!(librarian.library().unwrap().sessions.is_empty(), "nothing is saved halfway");
}

#[test]
fn a_credential_in_use_names_the_profiles_that_need_it() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    let fields = CredentialFields {
        name: "shared".into(),
        kind: CredentialKind::Password,
        identifier: None,
        notes: None,
        favorite: false,
    };
    let request = Request::SaveCredential { id: None, fields, secret: SecretChange::Keep };
    let Reply::CredentialSaved(credential) = librarian.handle(request, NOW).unwrap() else {
        panic!("expected the new credential");
    };
    let mut fields = profile("web");
    fields.auth_method = AuthMethod::Credential;
    fields.credential_id = Some(credential.clone());
    librarian.handle(save(None, fields.clone(), SecretChange::Keep), NOW).unwrap();
    let id = librarian.library().unwrap().sessions[0].id.clone();

    let error = librarian.handle(Request::DeleteCredential(credential.clone()), NOW).unwrap_err();
    assert_eq!(error.to_string(), "This login is still used by web.");

    fields.auth_method = AuthMethod::Password;
    librarian.handle(save(Some(id), fields, SecretChange::Keep), NOW).unwrap();
    librarian.handle(Request::DeleteCredential(credential), NOW).unwrap();
    assert_eq!(librarian.library().unwrap().sessions[0].fields.credential_id, None);
}

#[cfg(windows)]
#[test]
fn a_blank_password_keeps_the_saved_one_and_forget_removes_it() {
    let test = Test::new();
    let mut librarian = test.librarian();
    librarian.handle(save(None, profile("a"), SecretChange::Set(secret("pw"))), NOW).unwrap();
    let id = librarian.library().unwrap().sessions[0].id.clone();
    let owner = SecretOwner::SessionPassword(id.clone());

    librarian.handle(save(Some(id.clone()), profile("b"), SecretChange::Keep), NOW).unwrap();
    assert_eq!(librarian.secret(&owner).unwrap(), secret("pw"));

    librarian.handle(save(Some(id), profile("b"), SecretChange::Forget), NOW).unwrap();
    librarian.secret(&owner).unwrap_err();
    let left = std::fs::read_dir(test.directory.path().join("vault")).unwrap().count();
    assert_eq!(left, 0, "the protected file is gone too");
}

fn no_keyring(_: &Path) -> Result<Box<dyn SecretStore>, SecretError> {
    Err(SecretError::Unavailable("no keyring".into()))
}

/// The running thread and what it said, for a library in a temporary folder.
struct Running {
    desk: Desk,
    notices: mpsc::Receiver<Notice>,
}

impl Running {
    fn start(directory: &Path) -> Self {
        Self::start_with(directory, no_keyring, || NOW)
    }

    fn start_with(
        directory: &Path,
        open_vault: OpenVault,
        now: impl Fn() -> i64 + Send + 'static,
    ) -> Self {
        let (sender, notices) = mpsc::channel();
        // The test may stop listening before the thread is done.
        let notify = move |notice| drop(sender.send(notice));
        let paths = AppPaths::at(directory.to_owned());
        let (desk, _) = librarian::start(paths, open_vault, now, notify).unwrap();
        Self { desk, notices }
    }

    fn next(&self) -> Notice {
        self.notices.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn library(&self) -> Arc<Library> {
        match self.next() {
            Notice::Library(library, _) => library,
            other => panic!("expected the library, got {other:?}"),
        }
    }
}

#[test]
fn the_thread_sends_the_new_library_before_the_reply() {
    let test = Test::new();
    let running = Running::start(test.directory.path());
    assert!(running.library().is_empty(), "opening reports the library first");

    running.desk.send(save(None, profile("build"), SecretChange::Keep));
    assert_eq!(running.library().sessions.len(), 1);
    assert!(matches!(running.next(), Notice::Reply(Reply::SessionSaved { .. })));

    running.desk.send(Request::ForgetHost { host: "nobody.example".into(), port: 22 });
    running.library();
    assert!(matches!(running.next(), Notice::Failed(_)));
}

/// A keyring with an error in its code.
struct Broken;

impl SecretStore for Broken {
    fn put(&self, _: &SecretRef, _: &Secret) -> Result<(), SecretError> {
        panic!("synthetic")
    }

    fn read(&self, _: &SecretRef) -> Result<Secret, SecretError> {
        panic!("synthetic")
    }

    fn delete(&self, _: &SecretRef) -> Result<(), SecretError> {
        Ok(())
    }
}

impl Running {
    #[track_caller]
    fn internal_error(&self) {
        let notice = self.next();
        assert!(matches!(&notice, Notice::Failed(it) if it.contains("internal")), "{notice:?}");
    }
}

#[test]
fn an_internal_error_saves_nothing_halfway_and_the_library_goes_on() {
    let test = Test::new();
    let running = Running::start_with(test.directory.path(), |_| Ok(Box::new(Broken)), || NOW);
    running.library();
    running.desk.send(save(None, profile("lost"), SecretChange::Set(secret("pw"))));
    assert!(running.library().is_empty());
    running.internal_error();

    running.desk.send(save(None, profile("build"), SecretChange::Keep));
    assert_eq!(running.library().sessions[0].fields.name, "build");
}

#[test]
fn an_internal_error_unlocks_nothing() {
    let test = Test::new();
    let is_broken = Arc::new(AtomicBool::new(false));
    let broken = is_broken.clone();
    let now = move || if broken.load(Ordering::Relaxed) { panic!("synthetic") } else { NOW };
    let running = Running::start_with(test.directory.path(), |_| Ok(Box::new(Refusing)), now);
    running.library();
    running.desk.send(Request::Lock);
    running.library();
    assert!(matches!(running.next(), Notice::Reply(Reply::Done)));

    is_broken.store(true, Ordering::Relaxed);
    running.desk.send(Request::MarkUsed("any".into()));
    let Notice::Library(_, vault) = running.next() else { panic!("it shows what is left") };
    assert!(vault.locked);
    running.internal_error();
}

#[test]
fn an_internal_error_while_opening_leaves_another_try() {
    static IS_FINE: AtomicBool = AtomicBool::new(false);
    let test = Test::new();
    let open_vault = |_: &Path| {
        assert!(IS_FINE.load(Ordering::Relaxed), "synthetic");
        Err(SecretError::Unavailable("no keyring".into()))
    };
    let running = Running::start_with(test.directory.path(), open_vault, || NOW);
    let problem = running.next();
    assert!(matches!(problem, Notice::Unavailable { reason, .. } if reason.contains("internal")));
    IS_FINE.store(true, Ordering::Relaxed);
    running.desk.reopen(None);
    assert!(running.library().is_empty());
}

#[test]
fn a_damaged_library_is_reported_and_restored_from_a_backup() {
    let test = Test::new();
    let database = test.directory.path().join("runedesk.sqlite3");
    let mut librarian = test.without_keyring();
    librarian.handle(save(None, profile("build"), SecretChange::Keep), NOW).unwrap();
    drop(librarian);
    test.store().back_up_daily(NOW).unwrap();
    let damaged = b"this is no longer a database, whatever it was before".repeat(40);
    std::fs::write(&database, &damaged).unwrap();

    let running = Running::start(test.directory.path());
    let Notice::Unavailable { backups, .. } = running.next() else {
        panic!("a damaged library must not open as an empty one");
    };
    assert_eq!(std::fs::read(&database).unwrap(), damaged, "looking at it changes nothing");
    running.desk.send(Request::ToggleFavorite("anything".into()));
    assert!(matches!(running.next(), Notice::Failed(_)));

    running.desk.reopen(Some(backups[0].clone()));
    assert_eq!(running.library().sessions[0].fields.name, "build");
}

fn passkey(number: u8) -> Passkey {
    let (handle, public_key) = (vec![number; 4], vec![number]);
    Passkey { name: format!("key {number}"), handle, public_key, created_at: number.into() }
}

#[test]
fn passkeys_change_only_while_it_is_unlocked() {
    let test = Test::new();
    let mut librarian = test.without_keyring();
    for number in [2, 1] {
        librarian.handle(Request::AddPasskey(passkey(number)), NOW).unwrap();
    }
    librarian.handle(Request::AddPasskey(passkey(1)), NOW).unwrap_err();
    librarian.handle(Request::RemovePasskey(vec![9]), NOW).unwrap_err();
    assert_eq!(librarian.library().unwrap().passkeys, [passkey(1), passkey(2)], "oldest first");

    librarian.handle(Request::Lock, NOW).unwrap();
    for request in [Request::AddPasskey(passkey(3)), Request::RemovePasskey(vec![1; 4])] {
        let refused = librarian.handle(request, NOW).unwrap_err();
        assert!(matches!(refused, VaultError::Secret(SecretError::Locked)));
    }
    assert_eq!(librarian.library().unwrap().passkeys.len(), 2);
}

/// Without a keyring the values cannot be deleted yet, and nobody may lose track
/// of them.
#[test]
fn starting_over_leaves_nothing_that_was_saved_in_use() {
    let test = Test::new();
    let mut store = test.store();
    let session = store.create_session(profile("build"), NOW).unwrap();
    let owner = SecretOwner::SessionPassword(session);
    let reference = SecretRef::generate();
    store.link_secret(&owner, &reference).unwrap();
    drop(store);

    let mut librarian = test.without_keyring();
    librarian.handle(Request::AddPasskey(passkey(1)), NOW).unwrap();
    librarian.handle(Request::LockApp(true), NOW).unwrap();
    librarian.handle(Request::Lock, NOW).unwrap();
    let reply = librarian.handle(Request::ForgetSecrets, NOW).unwrap();
    assert_eq!(reply, Reply::SecretsForgotten { left: 1 });
    assert!(!librarian.vault().locked && !librarian.vault().locks_app);
    let library = librarian.library().unwrap();
    assert!(library.passkeys.is_empty());
    assert_eq!(library.secrets[&owner], SecretLink::NeedsInput);
    drop(librarian);
    let store = test.store();
    assert!(!store.locks_app().unwrap());
    assert_eq!(store.retired_secrets().unwrap(), [reference]);
}

/// A keyring that several librarians share, as they do on a real computer.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<HashMap<String, Secret>>>);

impl SecretStore for Shared {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.0.lock().unwrap().insert(reference.as_str().to_owned(), secret.clone());
        Ok(())
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        self.0.lock().unwrap().get(reference.as_str()).cloned().ok_or(SecretError::Missing)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.0.lock().unwrap().remove(reference.as_str());
        Ok(())
    }
}

/// A library with one password that only a passkey opens.
fn locked_library(test: &Test, keyring: &Shared) {
    let keyring = keyring.clone();
    let open = move || Ok(Box::new(keyring.clone()) as Box<dyn SecretStore>);
    let mut librarian = Librarian::new(test.store(), Box::new(open)).unwrap();
    let password = SecretChange::Set(secret("pw"));
    librarian.handle(save(None, profile("build"), password), NOW).unwrap();
    librarian.handle(Request::AddPasskey(passkey(1)), NOW).unwrap();
    librarian.handle(Request::LockApp(true), NOW).unwrap();
}

#[test]
fn starting_over_tries_a_keyring_that_was_not_there_before() {
    let (test, keyring) = (Test::new(), Shared::default());
    locked_library(&test, &keyring);
    let ready = Arc::new(AtomicBool::new(false));
    let open = {
        let (keyring, ready) = (keyring.clone(), ready.clone());
        move || match ready.load(Ordering::SeqCst) {
            true => Ok(Box::new(keyring.clone()) as Box<dyn SecretStore>),
            false => no_keyring(Path::new("")),
        }
    };
    let mut librarian = Librarian::new(test.store(), Box::new(open)).unwrap();
    ready.store(true, Ordering::SeqCst);
    let reply = librarian.handle(Request::ForgetSecrets, NOW).unwrap();
    assert_eq!(reply, Reply::SecretsForgotten { left: 0 });
    assert!(keyring.0.lock().unwrap().is_empty());
}

#[test]
fn starting_over_changes_nothing_when_it_fails() {
    let (test, keyring) = (Test::new(), Shared::default());
    locked_library(&test, &keyring);
    let stubborn = "CREATE TRIGGER stubborn BEFORE DELETE ON passkeys
                    BEGIN SELECT RAISE(ABORT, 'disk'); END";
    let database = test.directory.path().join("runedesk.sqlite3");
    rusqlite::Connection::open(database).unwrap().execute_batch(stubborn).unwrap();
    let shared = keyring.clone();
    let open = move || Ok(Box::new(shared.clone()) as Box<dyn SecretStore>);
    let mut librarian = Librarian::new(test.store(), Box::new(open)).unwrap();
    let before = librarian.library().unwrap();
    librarian.handle(Request::ForgetSecrets, NOW).unwrap_err();
    assert!(librarian.vault().locked && test.store().locks_app().unwrap());
    assert_eq!(librarian.library().unwrap(), before);
    assert_eq!(keyring.0.lock().unwrap().len(), 1);
}
