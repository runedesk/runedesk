//! SSH sessions from the first packet to the last, against a real server on
//! loopback: which keys are trusted, what is sent to whom, and what is left
//! behind afterwards.

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::{Attempt, Client, ready, secret, until};
use device::{PIN, key_file};
use harness::Memory;
use runedesk::connector::connector;
use runedesk::librarian::{Request, SecretChange};
use runedesk::model::{
    AuthMethod, CredentialId, CredentialKind, SessionFields, SessionId, SshOptions,
};
use runedesk::platform::security_key::SecurityKeyError;
use runedesk::runtime::{Connections, Input, Progress, SecretAnswer};
use runedesk::ssh::{self, Service};
use runedesk::store::{SecretOwner, SecretRef};
use runedesk::terminal::{GridSize, Terminal};
use runedesk::trust::fingerprint;
use runedesk::vault::{Secret, SecretError, SecretStore};
use runedesk::workspace::{Opened, Question, SecretKind, SecretRequest, Standing};
use russh::MethodKind;
use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use server::{CODE, Options, PASSWORD, Part, Round, Server, Step, key};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

#[test]
fn a_new_server_gets_nothing_before_someone_trusts_it() {
    let server = Server::start(Options::default());
    let mut client = Client::new();
    let password = SecretChange::Set(secret(PASSWORD));
    let session = client.save(Client::fields(&server), password);

    let mut attempt = client.connect(&session);
    let offer = client.offer(&mut attempt);
    assert_eq!(offer.standing, Standing::New);
    assert_eq!((offer.key.host.as_str(), offer.key.port), ("127.0.0.1", server.address.port()));
    assert_eq!(offer.key.algorithm, "ssh-ed25519");
    assert_eq!(offer.fingerprint, key(1).fingerprint(HashAlg::Sha256).to_string());
    assert_eq!(fingerprint(&offer.key.algorithm, &offer.key.public_key), offer.fingerprint);
    assert!(server.passwords().is_empty());

    client.send(&attempt, Input::Trust(false));
    assert!(client.failed(&mut attempt).contains("did not accept the server's key"));
    assert!(server.passwords().is_empty(), "a refused server never sees the password");
    client.expect_no_tasks();

    // Accepting once does not put it on record.
    let mut attempt = client.retry(attempt);
    client.offer(&mut attempt);
    client.send(&attempt, Input::Trust(true));
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    assert_eq!(server.passwords(), [PASSWORD]);
    assert_eq!(server.seen.lock().unwrap().terminals, ["xterm-256color"]);
    assert!(client.library.known_hosts.is_empty());
}

#[test]
fn a_changed_key_is_never_taken_for_the_old_one() {
    let server = Server::start(Options { host_key: key(9), ..Options::default() });
    let mut client = Client::new();
    client.trust(&server, &key(1));
    let password = SecretChange::Set(secret(PASSWORD));
    let session = client.save(Client::fields(&server), password);
    let mut attempt = client.connect(&session);
    let offer = client.offer(&mut attempt);
    let before = key(1).fingerprint(HashAlg::Sha256).to_string();
    assert_eq!(offer.standing, Standing::Changed(vec![before]));
    assert_eq!(offer.fingerprint, key(9).fingerprint(HashAlg::Sha256).to_string());
    client.send(&attempt, Input::Trust(false));
    client.failed(&mut attempt);
    assert!(server.passwords().is_empty());

    // Someone checked it and replaced the record. Then it is no longer asked.
    client.ask(Request::TrustHost(offer.key));
    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
}

#[test]
fn a_password_is_asked_for_until_it_works_and_only_then_saved() {
    let (server, mut client, _) = ready(Options::default());
    let session = client.save(Client::fields(&server), SecretChange::Set(secret("outdated")));
    let mut attempt = client.connect(&session);

    // The saved one is tried first, and its failure is explained.
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Password { credential: None });
    assert_eq!(request.problem.as_deref(), Some("The server did not accept that password."));
    assert_eq!(request.remember, Some(true), "it was saved before");
    client.give(&attempt, &["wrong"], true);
    client.request(&mut attempt);
    assert_eq!(client.password_of(&session).as_deref(), Some("outdated"));

    client.give(&attempt, &[PASSWORD], true);
    client.opened(&mut attempt);
    client.hear();
    assert_eq!(server.passwords(), ["outdated", "wrong", PASSWORD]);
    assert_eq!(client.password_of(&session).as_deref(), Some(PASSWORD));
}

#[test]
fn a_server_with_a_single_try_is_not_asked_again() {
    let (server, mut client, _) = ready(Options { single_try: true, ..Options::default() });
    let session = client.save(Client::fields(&server), SecretChange::Set(secret("outdated")));
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    let expected = "The server did not accept that password. It does not allow another try.";
    assert_eq!(reason, expected);
    assert_eq!(server.passwords(), ["outdated"]);

    // Some have no other way to sign in either.
    let methods = vec![MethodKind::Password];
    let (server, mut client, _) =
        ready(Options { methods, single_try: true, ..Options::default() });
    let session = client.save(Client::fields(&server), SecretChange::Set(secret("outdated")));
    let mut attempt = client.connect(&session);
    let expected = "The server refused the sign-in and does not allow another try.";
    assert_eq!(client.failed(&mut attempt), expected);
}

#[test]
fn a_typo_while_it_is_locked_does_not_cost_the_saved_password() {
    let (_server, mut client, session) = ready(Options::default());
    client.ask(Request::Lock);
    let mut attempt = client.connect(&session);
    assert!(client.request(&mut attempt).saved_but_locked);
    client.give(&attempt, &["typo"], false);
    let request = client.request(&mut attempt);
    assert_eq!(request.problem.as_deref(), Some("The server did not accept that password."));
    assert!(request.saved_but_locked, "nobody has tried the saved one");
}

#[test]
fn a_password_for_one_time_is_not_saved() {
    let (server, mut client, _) = ready(Options::default());
    let session = client.save(Client::fields(&server), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!((request.problem, request.remember), (None, Some(false)));
    client.give(&attempt, &[PASSWORD], false);
    client.opened(&mut attempt);
    client.type_text(&attempt, "ok");
    attempt.wait_for("$ ok");
    assert_eq!(client.password_of(&session), None);
    assert!(client.library.secrets.len() == 1, "only the other session has one");
}

#[test]
fn only_the_chosen_method_is_tried() {
    let (server, mut client, session) =
        ready(Options { methods: vec![MethodKind::PublicKey], ..Options::default() });
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    assert_eq!(reason, "The server did not accept a password. It accepts: key.");
    assert!(server.passwords().is_empty());

    let (server, mut client, _) =
        ready(Options { methods: vec![MethodKind::Password], ..Options::default() });
    let path = write_key(&client, "id_ed25519", &key(2));
    let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    assert_eq!(reason, "The server did not accept a key. It accepts: password.");
    assert!(server.passwords().is_empty(), "a saved password is not a fallback");
}

fn write_key(client: &Client, name: &str, key: &PrivateKey) -> PathBuf {
    let path = client.directory.path().join(name);
    std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap()).unwrap();
    path
}

fn encrypted(key: &PrivateKey, passphrase: &str) -> PrivateKey {
    // A real key uses more rounds, which would only slow the test down.
    let kdf = Kdf::Bcrypt { salt: vec![7; 16], rounds: 4 };
    key.encrypt_with(Cipher::Aes256Ctr, kdf, 7, passphrase).unwrap()
}

fn with_key(mut fields: SessionFields, path: &Path) -> SessionFields {
    fields.auth_method = AuthMethod::Key;
    let key_path = Some(path.display().to_string());
    fields.ssh = Some(SshOptions { key_path, ..SshOptions::default() });
    fields
}

#[test]
fn a_key_file_signs_in_and_asks_for_its_passphrase() {
    let (server, mut client, _) = ready(Options::default());
    write_key(&client, "id_plain", &key(2));
    let in_home = with_key(Client::fields(&server), Path::new("~/id_plain"));
    let session = client.save(in_home, SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);

    let path = write_key(&client, "id_locked", &encrypted(&key(2), "synthetic-phrase"));
    let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Passphrase { key: "id_locked".to_owned() });
    client.give(&attempt, &["wrong"], true);
    let request = client.request(&mut attempt);
    assert_eq!(request.problem.as_deref(), Some("That passphrase does not open the key."));
    client.give(&attempt, &["synthetic-phrase"], true);
    client.opened(&mut attempt);
    client.hear();

    // The next time, the saved passphrase does it.
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
}

#[test]
fn a_key_file_that_cannot_be_used_says_why() {
    let (server, mut client, _) = ready(Options::default());
    let missing = client.directory.path().join("id_gone");
    let public = client.directory.path().join("id_ed25519.pub");
    std::fs::write(&public, key(2).public_key().to_openssh().unwrap()).unwrap();
    let other = client.directory.path().join("notes.txt");
    std::fs::write(&other, "not a key").unwrap();
    for (path, expected) in [
        (missing, "Could not read the key"),
        (public, "is a public key"),
        (other, "is not a private key RuneDesk can read"),
    ] {
        let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
        let mut attempt = client.connect(&session);
        let reason = client.failed(&mut attempt);
        assert!(reason.contains(expected), "{reason}");
    }
    // A key the server does not know.
    let path = write_key(&client, "id_other", &key(3));
    let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    assert!(client.failed(&mut attempt).contains("did not accept the key id_other"));
}

/// A session with a key that is on the security key, and a server that knows it.
fn with_device_key(algorithm: Algorithm, verify: bool) -> (Server, Client, SessionId) {
    let key = key_file(algorithm, verify);
    let authorized = vec![key.public_key().clone()];
    let (server, mut client, _) = ready(Options { authorized, ..Options::default() });
    let path = write_key(&client, "id_sk", &key);
    let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
    (server, client, session)
}

fn asks_for_a_touch(client: &Client, attempt: &mut Attempt) {
    let touch = Question::Touch { key: "id_sk".to_owned(), jump_host: None };
    assert_eq!(client.next(attempt), Progress::Asked(touch));
}

#[test]
fn a_security_key_signs_in_once_it_is_touched() {
    for algorithm in [Algorithm::SkEd25519, Algorithm::SkEcdsaSha2NistP256] {
        let (_server, mut client, session) = with_device_key(algorithm.clone(), false);
        let mut attempt = client.connect(&session);
        asks_for_a_touch(&client, &mut attempt);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(client.reports_of(attempt.connection).len(), 1, "{algorithm} waits");
        client.device.touch();
        assert_eq!(client.next(&mut attempt), Progress::Answered);
        client.opened(&mut attempt);
        attempt.wait_for("shell 1");
        assert_eq!(client.device.asked().len(), 1);
    }
}

#[test]
fn a_security_key_can_want_its_pin_first() {
    let (_server, mut client, session) = with_device_key(Algorithm::SkEd25519, true);
    let mut attempt = client.connect(&session);
    asks_for_a_touch(&client, &mut attempt);
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Pin { key: "id_sk".to_owned() });
    assert_eq!((request.problem, request.remember), (None, None), "a PIN is never saved");
    client.give(&attempt, &["0000"], true);
    asks_for_a_touch(&client, &mut attempt);
    let problem = client.request(&mut attempt).problem.unwrap();
    assert!(problem.contains("7 tries are left"), "{problem}");
    client.device.touch();
    client.give(&attempt, &[PIN], true);
    asks_for_a_touch(&client, &mut attempt);
    assert_eq!(client.next(&mut attempt), Progress::Answered);
    client.opened(&mut attempt);
    let pins: Vec<_> = client.device.asked().into_iter().map(|(_, pin)| pin).collect();
    assert_eq!(pins, [None, Some("0000".to_owned()), Some(PIN.to_owned())]);
}

#[test]
fn nobody_touches_a_key_that_the_server_does_not_know() {
    let (server, mut client, _) = ready(Options::default());
    let path = write_key(&client, "id_sk", &key_file(Algorithm::SkEd25519, false));
    let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    assert!(client.failed(&mut attempt).contains("did not accept the key id_sk"));
    assert!(client.device.asked().is_empty());
}

#[test]
fn a_security_key_that_does_not_sign_says_why() {
    let (_server, mut client, session) = with_device_key(Algorithm::SkEd25519, false);
    for (problem, expected) in [
        (SecurityKeyError::Canceled, "Signing in was canceled."),
        (SecurityKeyError::TimedOut, "Nobody touched the security key in time."),
        (SecurityKeyError::NotFound, "No security key is plugged in."),
    ] {
        client.device.refuse(problem);
        let mut attempt = client.connect(&session);
        asks_for_a_touch(&client, &mut attempt);
        assert_eq!(client.failed(&mut attempt), expected);
        let ended = Instant::now();
        client.expect_no_tasks();
        assert!(ended.elapsed() < Duration::from_millis(500), "it says goodbye at once");
        let tab = client.workspace.tab_for(&session).unwrap().id;
        client.workspace.close(tab);
    }
}

#[test]
fn closing_a_tab_stops_waiting_for_a_touch() {
    let (_server, mut client, session) = with_device_key(Algorithm::SkEd25519, false);
    let mut attempt = client.connect(&session);
    asks_for_a_touch(&client, &mut attempt);
    client.connections.close(attempt.connection);
    let closed = Instant::now();
    client.expect_no_tasks();
    assert!(closed.elapsed() < Duration::from_millis(500), "it says goodbye at once");
    client.device.touch();
    assert_eq!(client.reports_of(attempt.connection).len(), 1, "nothing comes of it later");
}

#[test]
fn a_server_that_hangs_up_before_the_touch_has_not_refused_the_key() {
    let (server, mut client, session) = with_device_key(Algorithm::SkEd25519, false);
    let mut attempt = client.connect(&session);
    asks_for_a_touch(&client, &mut attempt);
    server.cut();
    client.device.touch();
    assert_eq!(client.next(&mut attempt), Progress::Answered);
    let reason = client.failed(&mut attempt);
    assert!(reason.contains("connection was lost"), "{reason}");
}

#[test]
fn an_encrypted_file_for_a_security_key_asks_for_both() {
    let key = key_file(Algorithm::SkEcdsaSha2NistP256, false);
    let authorized = vec![key.public_key().clone()];
    let (server, mut client, _) = ready(Options { authorized, ..Options::default() });
    let path = write_key(&client, "id_sk", &encrypted(&key, "synthetic-phrase"));
    let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let kind = client.request(&mut attempt).kind;
    assert_eq!(kind, SecretKind::Passphrase { key: "id_sk".to_owned() });
    client.give(&attempt, &["synthetic-phrase"], false);
    asks_for_a_touch(&client, &mut attempt);
    client.device.touch();
    assert_eq!(client.next(&mut attempt), Progress::Answered);
    client.opened(&mut attempt);
}

#[test]
fn shared_logins_sign_in() {
    let (server, mut client, _) = ready(Options::default());
    let with = |id: CredentialId| {
        let auth_method = AuthMethod::Credential;
        SessionFields { auth_method, credential_id: Some(id), ..Client::fields(&server) }
    };
    for kind in [CredentialKind::Password, CredentialKind::Token] {
        let saved = client.save_credential(kind, PASSWORD);
        let session = client.save(with(saved), SecretChange::Keep);
        let mut attempt = client.connect(&session);
        client.opened(&mut attempt);
    }

    let text = encrypted(&key(2), "synthetic-phrase").to_openssh(LineEnding::LF).unwrap();
    let stored = client.save_credential(CredentialKind::Key, &text);
    let session = client.save(with(stored.clone()), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Passphrase { key: "deploy".to_owned() });
    client.give(&attempt, &["synthetic-phrase"], false);
    client.opened(&mut attempt);

    // One whose key is no longer readable asks for it, and keeps a good one.
    let broken = client.save_credential(CredentialKind::Key, "not a key");
    let session = client.save(with(broken.clone()), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::PrivateKey { credential: "deploy".to_owned() });
    assert!(request.problem.unwrap().contains("not a private key"));
    let plain = key(2).to_openssh(LineEnding::LF).unwrap();
    client.give(&attempt, &[&plain], true);
    client.opened(&mut attempt);
    client.hear();
    let saved = client.value_of(&session, SecretOwner::Credential(broken));
    assert_eq!(saved.as_deref(), Some(plain.as_str()));
}

#[test]
fn a_server_can_ask_for_a_second_factor() {
    let options = Options { second_factor: true, ..Options::default() };
    let (_server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    let prompts = vec![("One-time code:".to_owned(), true)];
    let instructions = "Look at your[31m phone.".to_owned();
    assert_eq!(request.kind, SecretKind::Prompts { instructions, prompts });
    assert_eq!(request.remember, None, "a code is never worth saving");
    client.give(&attempt, &[CODE], false);
    client.opened(&mut attempt);

    let mut attempt = client.retry(attempt);
    client.request(&mut attempt);
    client.give(&attempt, &["000000"], false);
    assert_eq!(client.failed(&mut attempt), "The server did not accept that answer.");
}

#[test]
fn questions_a_password_does_not_answer_go_to_the_person() {
    let methods = vec![MethodKind::KeyboardInteractive];
    let (_server, mut client, session) = ready(Options { methods, ..Options::default() });
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    let SecretKind::Prompts { prompts, .. } = request.kind else { panic!("{request:?}") };
    assert_eq!(prompts, [("Password:".to_owned(), false), ("One-time code:".to_owned(), true)]);
    client.give(&attempt, &[PASSWORD, CODE], false);
    client.opened(&mut attempt);
}

/// A server that asks questions and also lists passwords, as one with a second
/// factor does by default.
fn with_questions(questions: Vec<Round>) -> Options {
    let methods =
        vec![MethodKind::PublicKey, MethodKind::Password, MethodKind::KeyboardInteractive];
    Options { methods, questions, refuses_passwords: true, ..Options::default() }
}

fn prompts_of(request: &SecretRequest) -> Vec<&str> {
    let SecretKind::Prompts { prompts, .. } = &request.kind else { panic!("{request:?}") };
    prompts.iter().map(|(prompt, _)| prompt.as_str()).collect()
}

#[test]
fn the_saved_password_answers_only_the_question_for_it() {
    let before = Round::asking(vec![("Verification code: ", false)], vec![CODE]);
    for (questions, answers) in [
        (vec![Round::password(), Round::code()], [[PASSWORD], [CODE]]),
        (vec![before, Round::password()], [[CODE], [PASSWORD]]),
    ] {
        let (server, mut client, session) = ready(with_questions(questions));
        let mut attempt = client.connect(&session);
        let request = client.request(&mut attempt);
        assert!(prompts_of(&request)[0].contains("code"));
        client.give(&attempt, &[CODE], false);
        client.opened(&mut attempt);
        assert_eq!(server.answers(), answers);
        assert!(server.passwords().is_empty(), "questions come before the plain password");
    }
    // Someone has to see what a question like this one wants.
    let both = Round::asking(vec![("Password & verification code: ", false)], vec!["both"]);
    let (_server, mut client, session) = ready(with_questions(vec![both]));
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!(prompts_of(&request), ["Password & verification code:"]);
    client.give(&attempt, &["both"], false);
    client.opened(&mut attempt);
}

#[test]
fn a_wrong_code_does_not_cost_the_saved_password() {
    let (server, mut client, session) =
        ready(with_questions(vec![Round::password(), Round::code()]));
    let mut attempt = client.connect(&session);
    assert_eq!(client.request(&mut attempt).problem, None);
    client.give(&attempt, &["000000"], false);
    let request = client.request(&mut attempt);
    assert_eq!(prompts_of(&request), ["One-time code:"], "the password is not asked for again");
    assert_eq!(request.problem.as_deref(), Some("The server did not accept those answers."));
    client.give(&attempt, &[CODE], false);
    client.opened(&mut attempt);
    assert_eq!(server.answers(), [[PASSWORD], ["000000"], [PASSWORD], [CODE]]);
}

#[test]
fn a_password_that_answered_a_question_is_saved_once_everything_is_right() {
    let (server, mut client, _) = ready(with_questions(vec![Round::password(), Round::code()]));
    let session = client.save(Client::fields(&server), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.give(&attempt, &["wrong"], true);
    let request = client.request(&mut attempt);
    assert_eq!(request.kind, SecretKind::Password { credential: None });
    assert_eq!(request.problem.as_deref(), Some("The server did not accept that password."));
    assert_eq!(request.remember, Some(true), "it stays as someone chose it");
    client.give(&attempt, &[PASSWORD], true);
    let request = client.request(&mut attempt);
    assert_eq!(request.problem, None, "this password was right");
    assert_eq!(client.password_of(&session), None, "not before the code was right");
    client.give(&attempt, &[CODE], false);
    client.opened(&mut attempt);
    client.hear();
    assert_eq!(client.password_of(&session).as_deref(), Some(PASSWORD));
}

#[test]
fn a_password_is_not_saved_if_the_server_asks_for_another_one() {
    let again = Round::password();
    let change = Round::asking(
        vec![("New password: ", false), ("Retype new password: ", false)],
        vec!["the next one", "the next one"],
    );
    for (first, second) in [("a typo", again), (PASSWORD, change)] {
        let first_round = Round::asking(vec![("Password: ", false)], vec![first]);
        let (server, mut client, _) = ready(with_questions(vec![first_round, second.clone()]));
        let session = client.save(Client::fields(&server), SecretChange::Keep);
        let mut attempt = client.connect(&session);
        client.request(&mut attempt);
        client.give(&attempt, &[first], true);
        let request = client.request(&mut attempt);
        assert_eq!(prompts_of(&request).len(), second.answers.len());
        client.give(&attempt, &second.answers, false);
        client.opened(&mut attempt);
        // The library does one thing after another, so it would have saved it by now.
        client.ask(Request::Lock);
        let owner = SecretOwner::SessionPassword(session);
        assert!(!client.library.secrets.contains_key(&owner), "{first}");
    }

    // Nor is the saved one sent twice.
    let (server, mut client, session) =
        ready(with_questions(vec![Round::password(), Round::password()]));
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.give(&attempt, &["something else"], false);
    client.next(&mut attempt);
    assert_eq!(server.answers()[..2], [[PASSWORD], ["something else"]]);
}

#[test]
fn a_server_that_lists_questions_but_has_none_gets_the_password() {
    let options = Options { refuses_passwords: false, ..with_questions(Vec::new()) };
    let (server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    assert_eq!(server.passwords(), [PASSWORD]);
}

#[test]
fn what_a_server_says_without_a_question_is_shown() {
    let notice = Round {
        says: "Your password expires\x1b[2J tomorrow.",
        ..Round::asking(Vec::new(), Vec::new())
    };
    let (_server, mut client, session) = ready(with_questions(vec![Round::password(), notice]));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    let text = attempt.text();
    assert!(text.starts_with("Your password expires[2J tomorrow.\nshell 1"), "{text}");
}

#[test]
fn a_connection_that_breaks_while_signing_in_is_not_a_refusal() {
    let (server, mut client, _) = ready(Options { hangs_up: true, ..Options::default() });
    let path = write_key(&client, "id_locked", &encrypted(&key(2), "synthetic-phrase"));
    for fields in [Client::fields(&server), with_key(Client::fields(&server), &path)] {
        let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
        let mut attempt = client.connect(&session);
        let reason = client.failed(&mut attempt);
        assert!(reason.contains("connection was lost"), "{reason}");
    }
    assert!(server.passwords().is_empty());

    let (server, mut client, _) = ready(Options { tries: 3, ..Options::default() });
    let session = client.save(Client::fields(&server), SecretChange::Set(secret("wrong")));
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.give(&attempt, &["wrong too"], false);
    client.request(&mut attempt);
    client.give(&attempt, &[PASSWORD], false);
    let reason = client.failed(&mut attempt);
    assert!(reason.contains("Too many authentication attempts"), "{reason}");
}

#[test]
fn key_files_from_other_programs_ask_for_their_passphrase() {
    let authorized = vec![PublicKey::from_openssh(keys::ED25519_PUBLIC).unwrap()];
    let (server, mut client, _) = ready(Options { authorized, ..Options::default() });
    let connect = |client: &mut Client, name: &str, text: &str| {
        let path = client.directory.path().join(name);
        std::fs::write(&path, text).unwrap();
        let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
        client.connect(&session)
    };
    for (name, text) in [
        ("openssl.pem", keys::PKCS8_AES.to_owned()),
        ("putty.ppk", keys::PUTTY.to_owned()),
        ("windows.ppk", format!("\r\n{}", keys::PUTTY.replace('\n', "\r\n"))),
    ] {
        let mut attempt = connect(&mut client, name, &text);
        assert_eq!(client.request(&mut attempt).kind, SecretKind::Passphrase { key: name.into() });
        client.give(&attempt, &["wrong"], false);
        let problem = client.request(&mut attempt).problem;
        assert_eq!(problem.as_deref(), Some("That passphrase does not open the key."), "{name}");
        client.give(&attempt, &[keys::PASSPHRASE], false);
        client.opened(&mut attempt);
    }
    // With this one, the noise it makes of the key looks like something unknown.
    let mut attempt = connect(&mut client, "id_rsa", keys::RSA_PEM);
    client.request(&mut attempt);
    client.give(&attempt, &["wrong1834"], false);
    let problem = client.request(&mut attempt).problem;
    assert_eq!(problem.as_deref(), Some("That passphrase does not open the key."));

    // Nobody is asked for a passphrase again and again that cannot help.
    for (name, text) in [("3des.pem", keys::PKCS8_3DES), ("old-3des.pem", keys::PKCS8_OLD_3DES)] {
        let mut attempt = connect(&mut client, name, text);
        client.request(&mut attempt);
        client.give(&attempt, &[keys::PASSPHRASE], false);
        let reason = client.failed(&mut attempt);
        assert!(reason.contains("Run ssh-keygen -p on a copy"), "{reason}");
    }
    for kind in ["EC", "RSA"] {
        let cipher = if kind == "EC" { "AES-128-CBC" } else { "AES-256-CBC" };
        let text = format!(
            "-----BEGIN {kind} PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\
             DEK-Info: {cipher},00000000000000000000000000000000\n\nAAAA\n\
             -----END {kind} PRIVATE KEY-----\n"
        );
        let mut attempt = connect(&mut client, "old.pem", &text);
        let reason = client.failed(&mut attempt);
        assert!(reason.contains("Run ssh-keygen -p on a copy"), "{reason}");
    }
}

#[test]
fn an_rsa_key_signs_the_old_way_only_for_a_server_that_knows_no_other() {
    let sha2 = "rsa-sha2-256";
    for (old_rsa, expected) in [(true, vec![sha2, "ssh-rsa"]), (false, vec!["rsa-sha2-512"])] {
        let authorized = vec![PublicKey::from_openssh(keys::RSA_PUBLIC).unwrap()];
        let (server, mut client, _) = ready(Options { authorized, old_rsa, ..Options::default() });
        let path = client.directory.path().join("id_rsa");
        std::fs::write(&path, keys::RSA_PEM).unwrap();
        let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
        let mut attempt = client.connect(&session);
        client.request(&mut attempt);
        client.give(&attempt, &[keys::PASSPHRASE], false);
        client.opened(&mut attempt);
        assert_eq!(server.seen.lock().unwrap().offered, expected);
    }
}

#[test]
fn a_secret_never_follows_a_session_to_another_server() {
    let (old, mut client, _) = ready(Options::default());
    let new = Server::start(Options::default());
    client.trust(&new, &key(1));
    // Edited while the old address still asks whether its key is right.
    let host_key = key(4);
    let first = Server::start(Options { host_key, ..Options::default() });
    let session = client.save(Client::fields(&first), SecretChange::Set(secret("for the first")));
    let mut attempt = client.connect(&session);
    client.offer(&mut attempt);
    client.edit(&session, Client::fields(&new), PASSWORD);
    client.send(&attempt, Input::Trust(true));
    let request = client.request(&mut attempt);
    assert!(request.problem.unwrap().contains("The saved session changed"));
    assert!(first.passwords().is_empty(), "it does not get the password for the new address");

    // What is typed now does not replace the new password either.
    client.give(&attempt, &[PASSWORD], true);
    client.opened(&mut attempt);
    let reason = client.refusal();
    assert!(reason.contains("The saved session changed"), "{reason}");
    client.edit(&session, Client::fields(&old), "for the old one");
    assert_eq!(client.password_of(&session).as_deref(), Some("for the old one"));

    // A deleted session leaves nothing behind.
    let gone = client.library.session(&session).unwrap().clone();
    let owner = SecretOwner::SessionPassword(session.clone());
    client.ask(Request::DeleteSession(session));
    let (session, secret) = (Box::new(gone), secret(PASSWORD));
    client.desk.send(Request::SaveSecret { session, owner: owner.clone(), secret });
    client.refusal();
    assert!(!client.library.secrets.contains_key(&owner));
}

#[test]
fn canceling_or_closing_while_it_asks_leaves_nothing_behind() {
    let (server, mut client, _) = ready(Options::default());
    let startup_command = Some("uptime".to_owned());
    let ssh = Some(SshOptions { startup_command, ..SshOptions::default() });
    let fields = SessionFields { ssh, ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.request(&mut attempt);
    client.send(&attempt, Input::Secret(SecretAnswer::Cancel));
    assert_eq!(client.failed(&mut attempt), "Signing in was canceled.");
    client.expect_no_tasks();

    let mut attempt = client.retry(attempt);
    client.request(&mut attempt);
    let before = client.reports_of(attempt.connection).len();
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    assert_eq!(client.reports_of(attempt.connection).len(), before, "nobody is told any more");
    assert!(server.passwords().is_empty());
    assert!(server.shells().is_empty(), "and its first command goes nowhere");
}

#[test]
fn a_dropped_network_is_reported_and_the_next_attempt_goes_on_below() {
    let (server, mut client, session) = ready(Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    client.type_text(&attempt, "before");
    attempt.wait_for("$ before");
    server.cut();
    let Progress::Ended(Some(reason)) = client.next(&mut attempt) else { panic!("no reason") };
    assert!(reason.contains("lost") || reason.contains("closed"), "{reason}");
    client.expect_no_tasks();

    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    attempt.wait_for("shell 2");
    let text = attempt.text();
    assert!(text.find("$ before").unwrap() < text.find("shell 2").unwrap(), "{text}");
}

#[test]
fn a_shell_that_exits_ends_the_session_without_a_complaint() {
    let (_server, mut client, session) = ready(Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    client.type_text(&attempt, "exit\r");
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
    client.expect_no_tasks();
}

#[test]
fn the_startup_command_is_typed_once_for_each_shell() {
    let (server, mut client, _) = ready(Options::default());
    let mut fields = Client::fields(&server);
    let startup_command = Some("uptime".to_owned());
    fields.ssh = Some(SshOptions { startup_command, ..SshOptions::default() });
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("$ uptime");
    client.type_text(&attempt, "exit\r");
    client.next(&mut attempt);
    assert_eq!(server.shells(), ["uptime\rexit\r"]);

    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    until("the second shell gets it", || (server.shells().len() == 2).then_some(()));
    until("it is typed", || (server.shells()[1] == "uptime\r").then_some(()));
}

#[test]
fn the_shell_goes_to_its_folder_before_the_startup_command_each_time() {
    let (server, mut client, _) = ready(Options::default());
    let mut fields = Client::fields(&server);
    fields.working_directory = Some("~/Joe's $work".into());
    fields.ssh.get_or_insert_default().startup_command = Some("pwd".into());
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    let first = " cd ~/'Joe'\\''s $work'\rpwd\r";
    for count in 1..=2 {
        if count == 2 {
            attempt = client.retry(attempt);
        }
        client.opened(&mut attempt);
        client.type_text(&attempt, "exit\r");
        assert_eq!(client.next(&mut attempt), Progress::Ended(None));
        assert_eq!(server.shells(), vec![format!("{first}exit\r"); count]);
    }
}

#[test]
fn a_server_that_takes_no_input_yet_does_not_hold_up_the_startup_command() {
    let (_server, mut client, _) = ready(Options { window: 0, ..Options::default() });
    let mut fields = Client::fields(&_server);
    let startup_command = Some("uptime".to_owned());
    fields.ssh = Some(SshOptions { startup_command, ..SshOptions::default() });
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
}

#[test]
fn output_a_program_never_finished_is_shown_when_the_session_ends() {
    let (server, mut client, session) = ready(Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    client.type_text(&attempt, "\x1b[?2026h\r");
    client.type_text(&attempt, "exit\r");
    assert_eq!(client.next(&mut attempt), Progress::Ended(None));
    assert_eq!(attempt.text(), "shell 1\nexit");

    let mut attempt = client.retry(attempt);
    client.opened(&mut attempt);
    client.type_text(&attempt, "\x1b[?2026hcut off");
    // On a busy computer the update can be shown as overdue before anyone looks.
    until("it arrived", || {
        let mut terminal = attempt.terminal.lock();
        let held_back = terminal.sync_deadline().is_some();
        (held_back || terminal.screen().text().contains("cut off")).then_some(())
    });
    server.cut();
    assert!(matches!(client.next(&mut attempt), Progress::Ended(Some(_))));
    assert!(attempt.text().ends_with("cut off"), "{}", attempt.text());
}

#[test]
fn tabs_and_the_halves_of_a_split_are_separate_connections() {
    let (server, mut client, _) = ready(Options::default());
    let mut attempts = Vec::new();
    let mut last = None;
    for _ in 0..3 {
        let password = SecretChange::Set(secret(PASSWORD));
        let session = client.save(Client::fields(&server), password);
        attempts.push(client.connect(&session));
        last = Some(session);
    }
    // The profile of the last tab again, beside it.
    attempts.push(client.connect(&last.unwrap()));
    for attempt in &mut attempts {
        client.opened(attempt);
    }
    for (index, attempt) in attempts.iter().enumerate() {
        client.type_text(attempt, &format!("mine-{index}"));
    }
    for (index, attempt) in attempts.iter().enumerate() {
        attempt.wait_for(&format!("mine-{index}"));
        assert_eq!(attempt.text().matches("mine-").count(), 1);
    }
    assert_eq!(server.shells().len(), 4);

    client.connections.close(attempts[3].connection);
    client.type_text(&attempts[2], " still here");
    attempts[2].wait_for("mine-2 still here");
    for attempt in &attempts {
        client.connections.close(attempt.connection);
    }
    client.expect_no_tasks();
}

#[test]
fn the_shell_starts_at_the_size_of_its_pane_and_follows_it() {
    let options = Options { delay: Duration::from_millis(150), ..Options::default() };
    let (server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    let resize = |attempt: &Attempt, columns, lines| {
        assert!(attempt.terminal.lock().resize(GridSize { columns, lines }, (8, 16)));
        client.send(attempt, Input::Resized);
    };
    // The window measures its pane while the connection is still being made.
    resize(&attempt, 90, 30);
    client.opened(&mut attempt);
    resize(&attempt, 132, 43);
    client.send(&attempt, Input::Resized);
    client.type_text(&attempt, "x");
    attempt.wait_for("$ x");
    assert_eq!(server.sizes(), [(90, 30), (132, 43)], "each size once");
    // The window went to a screen with another scale.
    let size = GridSize { columns: 132, lines: 43 };
    assert!(attempt.terminal.lock().resize(size, (12, 24)));
    client.send(&attempt, Input::Resized);
    let pixels = [(720, 480), (1056, 688), (1584, 1032)];
    until("programs hear of it", || (server.seen.lock().unwrap().pixels == pixels).then_some(()));
}

#[test]
fn a_server_that_gives_no_shell_says_so_and_is_left() {
    let refusals = [
        (Part::Terminal, "The server refused to open a terminal."),
        (Part::Shell, "The server refused to start a shell."),
    ];
    for (part, expected) in refusals {
        let (server, mut client, session) =
            ready(Options { refuses: Some(part), ..Options::default() });
        let mut attempt = client.connect(&session);
        assert_eq!(client.failed(&mut attempt), expected);
        client.expect_no_tasks();
        assert!(server.shells().is_empty());
    }
}

#[test]
fn a_flood_arrives_complete_and_never_holds_up_the_window() {
    let (_server, mut client, session) = ready(Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    client.type_text(&attempt, "flood\r");
    // It goes on until someone presses a key, and the window gets to see that.
    let mut seen = HashSet::new();
    until("the window has seen some of it", || {
        seen.insert(attempt.text());
        (seen.len() > 10).then_some(())
    });
    client.type_text(&attempt, "q");
    attempt.wait_for("lines in all");
    // In order and without gaps, as far back as the terminal remembers.
    let mut terminal = attempt.terminal.lock();
    let text = terminal.screen().text();
    let count = text.lines().find_map(|line| line.strip_suffix(" lines in all")).unwrap();
    let count: usize = count.parse().unwrap();
    let mut expected = count;
    while expected > count - 4_000 {
        let text = terminal.screen().text();
        for line in text.lines().rev().filter_map(|line| line.strip_prefix("line ")) {
            let line: usize = line.parse().unwrap();
            if line < expected {
                assert_eq!(line, expected - 1);
                expected = line;
            }
        }
        terminal.scroll_page(true);
    }
}

#[test]
fn output_that_piled_up_does_not_come_all_at_once() {
    let (_server, mut client, session) = ready(Options::default());
    let terminal = Terminal::shared();
    // The highest number on the screen, each time there is something new.
    let seen = Arc::<Mutex<Vec<usize>>>::default();
    let look = {
        let (terminal, seen) = (terminal.clone(), seen.clone());
        move || {
            let mut terminal = terminal.lock();
            terminal.acknowledge();
            let text = terminal.screen().text();
            let numbers = text.lines().filter_map(|line| line.strip_prefix("line "));
            let highest = numbers.filter_map(|number| number.parse::<usize>().ok()).max();
            seen.lock().unwrap().extend(highest);
            // Slower than the server, so its output has to wait.
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let reports = client.reports.clone();
    let connector = connector(
        client.desk.clone(),
        client.device.sign(),
        runedesk::connector::LocalPaths::new(Some(client.directory.path().to_owned())),
        move |connection, progress| {
            if progress == Progress::Output {
                look();
            }
            reports.lock().unwrap().push((connection, progress));
        },
    );
    client.connections = Connections::new(client.runtime.handle().clone(), connector);
    let profile = client.library.session(&session).unwrap().clone();
    let Opened::New(_, connection) = client.workspace.open(profile, &[]) else { panic!() };
    let mut attempt = client.start(&session, connection, terminal);
    client.opened(&mut attempt);
    client.type_text(&attempt, "flood\r");
    until("much of it was shown", || {
        seen.lock().unwrap().last().filter(|it| **it > 50_000).copied()
    });
    client.type_text(&attempt, "q");
    attempt.wait_for("lines in all");
    let seen = seen.lock().unwrap();
    let steps = seen.windows(2).map(|looks| looks[1].saturating_sub(looks[0]));
    // At eight bytes or more for each line that is at most 32 KB.
    assert!(steps.max().unwrap() <= 4_096, "{seen:?}");
}

#[test]
fn a_tab_closed_during_a_flood_goes_quiet() {
    let (_server, mut client, session) = ready(Options::default());
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    client.type_text(&attempt, "flood\r");
    attempt.wait_for("line ");
    client.connections.close(attempt.connection);
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
    let reports = client.reports.lock().unwrap().len();
    client.type_text(&attempt, "late");
    client.send(&attempt, Input::Resized);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(client.reports.lock().unwrap().len(), reports);
    assert_eq!(client.reports_of(attempt.connection), [Progress::Opened]);
}

/// What a connection has told the window so far, output included.
fn told(client: &Client, attempt: &Attempt) -> Vec<Progress> {
    let reports = client.reports.lock().unwrap();
    let own = reports.iter().filter(|(id, _)| *id == attempt.connection);
    own.map(|(_, progress)| progress.clone()).collect()
}

#[test]
fn what_the_server_says_while_signing_in_reaches_the_window_at_once() {
    // Before anything else, or it was kept until the sign-in was over.
    let is_output = |first: &Progress| *first == Progress::Output;
    let slow = Some((Step::Visit, SLOW));
    let options = Options { banner: Some("Open this link"), slow, ..Options::default() };
    let (_server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    attempt.wait_for("Open this link");
    until("the window is told", || told(&client, &attempt).first().cloned().filter(is_output));
    client.opened(&mut attempt);

    let question = Round { says: "Use your main password.", ..Round::password() };
    let slow = Some((Step::Answers, SLOW));
    let (_server, mut client, session) = ready(Options { slow, ..with_questions(vec![question]) });
    let mut attempt = client.connect(&session);
    attempt.wait_for("Use your main password.");
    until("the window is told", || told(&client, &attempt).first().cloned().filter(is_output));
    client.opened(&mut attempt);
}

/// Runs one attempt on a clock the test can move. `during` gets what it reports.
fn on_a_movable_clock(
    client: &mut Client,
    session: &SessionId,
    during: impl AsyncFnOnce(UnboundedReceiver<Progress>, UnboundedSender<Input>),
) {
    let (desk, sign) = (client.desk.clone(), client.device.sign());
    let run = |connect, inbox, reports: UnboundedSender<Progress>| {
        let report = move |progress| drop(reports.send(progress));
        ssh::run(Service::Shell, connect, inbox, desk, sign, report)
    };
    client.on_a_movable_clock(session, run, during);
}

#[test]
fn a_server_that_says_nothing_is_given_up_after_twelve_seconds() {
    let (server, mut client, _) = ready(Options::default());
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut fields = Client::fields(&server);
    fields.port = silent.local_addr().unwrap().port();
    let session = client.save(fields, SecretChange::Set(secret(PASSWORD)));
    on_a_movable_clock(&mut client, &session, async |mut reports, _input| {
        // The clock now jumps to the next deadline whenever nothing happens.
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let Some(Progress::Failed(reason)) = reports.recv().await else { panic!() };
        assert!(reason.contains("did not get ready within 12 seconds"), "{reason}");
        assert_eq!(started.elapsed().as_secs(), 12);
    });
}

#[test]
fn a_network_that_goes_silent_is_noticed_after_two_minutes() {
    let (server, mut client, session) = ready(Options::default());
    on_a_movable_clock(&mut client, &session, async |mut reports, _input| {
        while reports.recv().await != Some(Progress::Opened) {}
        server.silence();
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let end = loop {
            match reports.recv().await {
                Some(Progress::Output) => {}
                end => break end,
            }
        };
        let Some(Progress::Ended(Some(reason))) = end else { panic!("{end:?}") };
        assert_eq!(reason, "The server stopped answering.");
        // The clock was real until the pause, so a slow start already took some of it.
        assert!((118..=120).contains(&started.elapsed().as_secs()));
    });
}

#[test]
fn time_to_think_does_not_count_against_the_server() {
    let server = Server::start(Options::default());
    let mut client = Client::new();
    let session = client.save(Client::fields(&server), SecretChange::Keep);
    on_a_movable_clock(&mut client, &session, async |mut reports, input| {
        let think = async || {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(60)).await;
            tokio::time::resume();
        };
        assert!(matches!(reports.recv().await, Some(Progress::Asked(Question::Trust(_)))));
        think().await;
        input.send(Input::Trust(true)).unwrap();
        assert!(matches!(reports.recv().await, Some(Progress::Asked(Question::Secret(_)))));
        think().await;
        let values = vec![secret(PASSWORD)];
        let answer = SecretAnswer::Given { values, remember: false };
        input.send(Input::Secret(answer)).unwrap();
        assert_eq!(reports.recv().await, Some(Progress::Opened));
    });
}

/// Lets a minute pass while something real goes on, which takes only a moment.
async fn a_minute_later(goes_on: impl Fn() -> bool) {
    while !goes_on() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::resume();
}

/// Long enough to notice that the server is busy.
const SLOW: Duration = Duration::from_millis(400);

/// Signs in while the server takes a minute for one step.
fn opens_after_a_minute(server: &Server, client: &mut Client, session: &SessionId, step: Step) {
    on_a_movable_clock(client, session, async |mut reports, _input| {
        a_minute_later(|| server.seen.lock().unwrap().steps.contains(&step)).await;
        let mut last = None;
        while !matches!(last, Some(Progress::Opened | Progress::Failed(_))) {
            last = reports.recv().await;
        }
        assert_eq!(last, Some(Progress::Opened), "{step:?}");
    });
}

#[test]
fn a_sign_in_can_be_approved_on_a_phone() {
    for step in [Step::Visit, Step::Password, Step::Questions, Step::Answers] {
        let options = if matches!(step, Step::Questions | Step::Answers) {
            with_questions(vec![Round::password()])
        } else {
            Options::default()
        };
        let (server, mut client, session) = ready(Options { slow: Some((step, SLOW)), ..options });
        opens_after_a_minute(&server, &mut client, &session, step);
    }
    for step in [Step::Key, Step::Signature] {
        let slow = Some((step, SLOW));
        let (server, mut client, _) = ready(Options { slow, ..Options::default() });
        let path = write_key(&client, "id_own", &key(2));
        let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
        opens_after_a_minute(&server, &mut client, &session, step);
    }
    // But nobody waits for it forever.
    let slow = Some((Step::Password, Duration::from_secs(600)));
    let (server, mut client, session) = ready(Options { slow, ..Options::default() });
    on_a_movable_clock(&mut client, &session, async |mut reports, _input| {
        a_minute_later(|| !server.passwords().is_empty()).await;
        tokio::time::pause();
        let Some(Progress::Failed(reason)) = reports.recv().await else { panic!() };
        assert!(reason.contains("did not answer within 120 seconds"), "{reason}");
    });
}

#[test]
fn a_server_may_take_a_while_to_judge_a_security_key() {
    for step in [Step::Key, Step::Signature] {
        let key = key_file(Algorithm::SkEd25519, false);
        let authorized = vec![key.public_key().clone()];
        let slow = Some((step, SLOW));
        let (server, mut client, _) = ready(Options { authorized, slow, ..Options::default() });
        let path = write_key(&client, "id_sk", &key);
        let session = client.save(with_key(Client::fields(&server), &path), SecretChange::Keep);
        client.device.touch();
        opens_after_a_minute(&server, &mut client, &session, step);
    }
}

/// Someone has to unlock the system's keyring first.
#[derive(Default)]
struct Locked(Memory);

static UNLOCKING: AtomicBool = AtomicBool::new(false);

impl SecretStore for Locked {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.0.put(reference, secret)
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        UNLOCKING.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(400));
        self.0.read(reference)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.0.delete(reference)
    }
}

#[test]
fn unlocking_the_keyring_does_not_count_against_the_server() {
    let server = Server::start(Options::default());
    let mut client = Client::with_secrets(|_| Ok(Box::<Locked>::default()));
    client.trust(&server, &key(1));
    let password = SecretChange::Set(secret(PASSWORD));
    let session = client.save(Client::fields(&server), password);
    // Saving has read it back once.
    UNLOCKING.store(false, Ordering::SeqCst);
    on_a_movable_clock(&mut client, &session, async |mut reports, _input| {
        a_minute_later(|| UNLOCKING.load(Ordering::SeqCst)).await;
        assert_eq!(reports.recv().await, Some(Progress::Opened));
    });
}

/// The system loses every secret once `LOST` is set.
#[derive(Default)]
struct Forgetful(Memory);

static LOST: AtomicBool = AtomicBool::new(false);

impl SecretStore for Forgetful {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.0.put(reference, secret)
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        if LOST.load(Ordering::SeqCst) {
            return Err(SecretError::Missing);
        }
        self.0.read(reference)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.0.delete(reference)
    }
}

#[test]
fn a_secret_that_the_system_lost_is_asked_for() {
    let server = Server::start(Options::default());
    let mut client = Client::with_secrets(|_| Ok(Box::<Forgetful>::default()));
    client.trust(&server, &key(1));
    let credential_id = Some(client.save_credential(CredentialKind::Password, PASSWORD));
    let auth_method = AuthMethod::Credential;
    let fields = SessionFields { auth_method, credential_id, ..Client::fields(&server) };
    let session = client.save(fields, SecretChange::Keep);
    LOST.store(true, Ordering::SeqCst);
    let mut attempt = client.connect(&session);
    let request = client.request(&mut attempt);
    assert_eq!(request.problem.as_deref(), Some("The saved secret is missing. Enter it again."));
    client.give(&attempt, &[PASSWORD], false);
    client.opened(&mut attempt);
}

#[test]
fn quitting_ends_every_connection() {
    let (_server, mut client, session) = ready(Options::default());
    let mut open = client.connect(&session);
    client.opened(&mut open);
    let waiting = client.save(Client::fields(&_server), SecretChange::Keep);
    let mut waiting = client.connect(&waiting);
    client.request(&mut waiting);
    let Client { connections, runtime, desk, .. } = client;
    drop((connections, desk));
    let metrics = runtime.metrics();
    until("every task has ended", || (metrics.num_alive_tasks() == 0).then_some(()));
}

#[test]
fn a_banner_is_shown_but_cannot_control_the_terminal() {
    let options = Options { banner: Some("Welcome\x1b[2J\r\nto build"), ..Options::default() };
    let (_server, mut client, session) = ready(options);
    let mut attempt = client.connect(&session);
    client.opened(&mut attempt);
    attempt.wait_for("shell 1");
    let text = attempt.text();
    assert!(text.starts_with("Welcome[2J\nto build\nshell 1"), "{text}");
}

#[test]
fn an_address_without_an_ssh_server_is_explained() {
    let (server, mut client, _) = ready(Options::default());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut fields = Client::fields(&server);
    fields.port = listener.local_addr().unwrap().port();
    let password = SecretChange::Set(secret(PASSWORD));
    let session = client.save(fields.clone(), password.clone());

    let web = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n").unwrap();
        let _ = socket.read(&mut [0; 100]);
    });
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    assert!(reason.contains("may not be an SSH server"), "{reason}");
    web.join().unwrap();

    // The listener is gone now.
    let mut attempt = client.retry(attempt);
    let reason = client.failed(&mut attempt);
    assert!(reason.contains("nothing accepts connections there"), "{reason}");

    fields.host = "no-such-host.invalid".to_owned();
    let session = client.save(fields, password);
    let mut attempt = client.connect(&session);
    let reason = client.failed(&mut attempt);
    assert!(reason.starts_with("Could not find no-such-host.invalid"), "{reason}");
}
