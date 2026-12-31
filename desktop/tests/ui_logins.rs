//! Logins that several sessions share, and when saved secrets can be seen.

mod harness;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use egui::Key;
use egui_kittest::kittest::Queryable;
use harness::{CTRL, Desktop, Gate, Memory, Options, Slow, listed};
use runedesk::model::Settings;
use runedesk::store::SecretRef;
use runedesk::vault::{Secret, SecretError, SecretStore};

/// How long a revealed secret may stay readable.
const REVEAL: Duration = Duration::from_secs(30);

const SECRET: &str = "synthetic-reveal-me";

/// A library with shared logins. The tests save one whose secret is really stored.
fn with_logins() -> Options {
    Options { fixture: Some("shared-credentials.json"), ..Options::default() }
}

#[test]
fn a_password_someone_looked_at_is_masked_when_the_window_loses_the_focus() {
    type Open = fn(&mut Desktop);
    let forms: [(&str, Open); 3] = [
        ("Password", |desktop| desktop.press_with(CTRL, Key::N)),
        ("Passphrase, if the key has one", |desktop| {
            desktop.press_with(CTRL, Key::N);
            desktop.click("Key file");
        }),
        ("Password", |desktop| {
            desktop.click("Settings");
            desktop.click("Add a shared login…");
        }),
    ];
    for (field, open) in forms {
        let mut desktop = Desktop::new(Options::default());
        open(&mut desktop);
        desktop.fill(field, "typed");
        desktop.click("Show password");
        assert!(desktop.is_readable(field));
        desktop.look_elsewhere();
        assert!(!desktop.is_readable(field));
        assert_eq!(desktop.value(field).map(|it| it.chars().count()), Some(5), "but it stays");
    }
}

#[test]
fn a_revealed_secret_hides_again_by_itself() {
    let mut desktop = Desktop::new(with_logins());
    desktop.reveal();
    desktop.wait_for(SECRET);
    desktop.skip(REVEAL - Duration::from_secs(1));
    assert!(desktop.shows(SECRET));
    desktop.skip(Duration::from_secs(1));
    assert!(!desktop.shows(SECRET));

    desktop.click("Reveal");
    desktop.wait_for(SECRET);
    desktop.look_elsewhere();
    assert!(!desktop.shows(SECRET), "another window came to the front");
}

#[test]
fn a_revealed_secret_hides_when_someone_is_done_with_it() {
    let mut desktop = Desktop::new(with_logins());
    desktop.reveal();
    desktop.wait_for(SECRET);
    desktop.skip(REVEAL - Duration::from_secs(1));
    desktop.click("Hide");
    assert!(!desktop.shows(SECRET));

    // The time starts again with each look at it.
    desktop.click("Reveal");
    desktop.wait_for(SECRET);
    desktop.skip(REVEAL - Duration::from_secs(1));
    assert!(desktop.shows(SECRET));
    desktop.click("Open deploy key");
    assert!(!desktop.shows(SECRET));
    desktop.click("Open revealed");
    assert!(!desktop.shows(SECRET) && desktop.shows("Reveal"));
}

#[test]
fn nobody_is_asked_to_verify_once_that_is_turned_off() {
    let mut options = Options { verify: |_, _| panic!("nobody wanted that"), ..with_logins() };
    options.prepare = Box::new(|store| {
        let settings = Settings { require_os_auth: false, ..Settings::default() };
        store.save_settings(&settings).unwrap();
    });
    let mut desktop = Desktop::new(options);
    desktop.reveal();
    desktop.wait_for(SECRET);
}

#[test]
fn a_refused_check_keeps_the_secret_hidden_and_says_why() {
    let mut desktop = Desktop::new(Options { verify: harness::canceled, ..with_logins() });
    desktop.reveal();
    desktop.wait_for("Verification was canceled.");
    assert!(!desktop.shows(SECRET));
}

#[test]
fn a_hidden_window_shows_no_secret_when_it_is_back() {
    let mut desktop = Desktop::new(with_logins());
    desktop.reveal();
    desktop.wait_for(SECRET);
    desktop.runs_hidden(Duration::from_secs(1));
    desktop.window.run_ok();
    assert!(!desktop.shows(SECRET));
}

/// Refuses to keep anything from the moment a test says so.
struct Full(Memory, &'static AtomicBool);

impl SecretStore for Full {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        if self.1.load(Ordering::Relaxed) {
            return Err(SecretError::Unavailable("no room".into()));
        }
        self.0.put(reference, secret)
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        self.0.read(reference)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.0.delete(reference)
    }
}

#[test]
fn a_shared_login_is_copied_and_changed() {
    let mut desktop = Desktop::new(with_logins());
    desktop.save_login();
    let edit = |desktop: &mut Desktop, field: &str, text: &str| {
        desktop.click("Edit or replace");
        desktop.replace(field, text);
        desktop.click("Save login");
        desktop.wait_gone("Save login");
        desktop.click("Reveal");
    };
    edit(&mut desktop, "Login name", "renamed");
    desktop.wait_for(SECRET);
    assert!(desktop.shows("renamed") && !desktop.shows("revealed"));
    edit(&mut desktop, "Password", "synthetic-replaced");
    desktop.wait_for("synthetic-replaced");
    assert!(!desktop.shows(SECRET));

    desktop.click("Open deploy key");
    desktop.window.get_by_label("Copy identifier").click();
    assert_eq!(desktop.copied().as_deref(), Some("SHA256:synthetic-fixture-fingerprint"));
}

#[test]
fn a_shared_login_in_use_can_be_renamed_but_not_deleted() {
    let mut desktop = Desktop::new(with_logins());
    desktop.click("Settings");
    desktop.click("Open deploy key");
    desktop.click("Edit or replace");
    desktop.replace("Login name", "release key");
    desktop.click("Save login");
    desktop.wait_gone("Save login");
    assert!(desktop.shows("release key") && !desktop.shows("deploy key"));

    desktop.click("Delete");
    assert!(desktop.shows("This login is in use"));
    assert!(desktop.shows("sign in for web-a, web-b first"), "they still use it");
}

/// Shows the form of a listed session.
fn edit_session(desktop: &mut Desktop, name: &str) {
    desktop.press_with(CTRL, Key::K);
    desktop.type_text(name);
    desktop.focus_list();
    desktop.press(Key::E);
}

#[test]
fn a_shared_login_nobody_signs_in_with_any_more_can_be_deleted() {
    let mut desktop = Desktop::new(with_logins());
    for name in ["web-a", "web-b"] {
        edit_session(&mut desktop, name);
        desktop.click("Password");
        desktop.press_with(CTRL, Key::S);
        desktop.wait_until("it is saved", |window| !listed(window).is_empty());
    }
    desktop.click("Settings");
    desktop.wait_for("SSH key · Enter again · not used");
    desktop.click("Open deploy key");
    desktop.click("Delete");
    desktop.click("Delete login");
    desktop.wait_gone("deploy key");
}

#[test]
fn the_form_of_a_session_adds_and_changes_shared_logins() {
    let mut desktop = Desktop::new(Options::default());
    edit_session(&mut desktop, "build");
    desktop.click("Shared login");
    assert!(desktop.shows("There is none yet.") && !desktop.shows("Edit it…"));
    desktop.click("Add a shared login…");
    desktop.fill("Login name", "team");
    // It has a password field too, and that one belongs to the form in front.
    desktop.fill("Password", SECRET);
    desktop.click("Save login");
    desktop.wait_gone("Save login");
    desktop.wait_for("Edit it…");
    desktop.click("Edit it…");
    assert_eq!(desktop.value("Login name").as_deref(), Some("team"), "it is chosen already");
    desktop.click("Cancel");
    desktop.press_with(CTRL, Key::S);
    let saved = desktop.wait_until_saved("the choice", |library| {
        library.sessions.iter().any(|session| session.fields.credential_id.is_some())
    });
    assert_eq!(saved.users_of(&saved.credentials[0].id).len(), 1);

    // A key is nothing for a remote desktop, so it does not get chosen there.
    edit_session(&mut desktop, "lab");
    desktop.click("Shared login");
    desktop.click("Add a shared login…");
    desktop.fill("Login name", "key");
    desktop.click("Type");
    desktop.click("SSH key");
    desktop.click("Save login");
    desktop.wait_gone("Save login");
    desktop.settle();
    assert!(!desktop.shows("Edit it…"));
}

#[test]
fn a_secret_that_cannot_be_replaced_stays_and_the_form_says_why() {
    static FULL: AtomicBool = AtomicBool::new(false);
    let open_vault = |_: &Path| Ok(Box::new(Full(Memory::default(), &FULL)) as _);
    let mut desktop = Desktop::new(Options { open_vault, ..with_logins() });
    desktop.save_login();
    FULL.store(true, Ordering::Relaxed);
    desktop.click("Edit or replace");
    desktop.replace("Password", "synthetic-replaced");
    desktop.click("Save login");
    desktop.wait_for("no room");
    assert!(desktop.shows("Save login"), "the form stays");
    desktop.click("Cancel");
    desktop.click("Reveal");
    desktop.wait_for(SECRET);
}

#[test]
fn turning_verification_off_needs_a_verification() {
    let label = "Verify it is you before each reveal";
    let mut desktop = Desktop::new(Options { verify: harness::canceled, ..with_logins() });
    desktop.click("Settings");
    desktop.click(label);
    desktop.wait_for("Verification was canceled.");
    desktop.settle();
    assert!(desktop.saved().settings.require_os_auth);
}

#[test]
fn discarded_text_does_not_return_in_the_next_form() {
    let mut desktop = Desktop::new(Options::default());
    let undo = |desktop: &mut Desktop, label: &str| {
        desktop.fill(label, "");
        desktop.press_with(CTRL, Key::Z);
        desktop.value(label)
    };
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("first");
    desktop.fill("Password", "synthetic-1");
    desktop.rest();
    desktop.press(Key::Escape);
    desktop.click("Discard");
    desktop.press_with(CTRL, Key::N);
    assert_eq!(undo(&mut desktop, "Password").as_deref(), Some(""));
    assert_eq!(undo(&mut desktop, "Name").as_deref(), Some(""));
    desktop.press(Key::Escape);

    desktop.click("Settings");
    for label in ["Password", "Private key"] {
        desktop.click("Add a shared login…");
        if label == "Private key" {
            desktop.click("Type");
            desktop.click("SSH key");
        }
        desktop.fill(label, "synthetic-2");
        desktop.rest();
        desktop.click("Cancel");
        desktop.click("Add a shared login…");
        if label == "Private key" {
            desktop.click("Type");
            desktop.click("SSH key");
        }
        assert_eq!(undo(&mut desktop, label).as_deref(), Some(""), "{label}");
        desktop.click("Cancel");
    }
}

#[test]
fn a_slow_save_keeps_its_form_and_nothing_else_can_replace_it() {
    static SAVING: Gate = Gate::open();
    let open_vault = |_: &Path| Ok(Box::new(Slow(Memory::default(), &SAVING)) as _);
    let mut desktop = Desktop::new(Options { open_vault, ..Options::default() });
    let answer = SAVING.close();
    desktop.press_with(CTRL, Key::N);
    desktop.type_text("fresh");
    desktop.fill("Host", "fresh.example");
    desktop.fill("Username", "dev");
    desktop.fill("Password", "synthetic-1");
    desktop.press_with(CTRL, Key::S);
    desktop.press(Key::Escape);
    desktop.press_with(CTRL, Key::N);
    desktop.fill("Name", "changed");
    assert!(!desktop.is_enabled("Cancel"));
    assert_eq!(desktop.value("Name").as_deref(), Some("fresh"), "nothing changes any more");
    assert!(!desktop.shows("Discard your changes?"));
    drop(answer);
    desktop.wait_for("dev@fresh.example");
    assert_eq!(desktop.listed().len(), 5);
}

#[test]
fn an_unavailable_keyring_is_explained_and_sessions_still_work() {
    let open_vault = |_: &Path| Err(SecretError::Unavailable("no keyring".into()));
    let mut desktop = Desktop::new(Options { open_vault, ..with_logins() });
    desktop.click("Settings");
    assert!(desktop.shows("Secure storage is not available: no keyring"));
    desktop.press_with(CTRL, Key::K);
    desktop.type_text("web-a");
    desktop.press(Key::Enter);
    assert_eq!(desktop.connects().len(), 1);
}

#[test]
fn a_secret_the_system_lost_is_asked_for_again() {
    let mut desktop = Desktop::new(with_logins());
    desktop.save_login();
    // The test's secrets last only as long as the app.
    let mut desktop = desktop.restart();
    desktop.click("Settings");
    desktop.click("Open revealed");
    desktop.click("Reveal");
    desktop.wait_for("no longer has this secret");
    desktop.catch_up();
    desktop.click("Edit or replace");
    desktop.fill("Password", SECRET);
    desktop.click("Save login");
    desktop.catch_up();
    desktop.click("Reveal");
    desktop.wait_for(SECRET);
}
