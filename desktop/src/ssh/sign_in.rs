//! Proving who is connecting, with the method the profile names and no other.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use russh::client::{AuthResult, KeyboardInteractiveAuthResponse, Prompt};
use russh::keys::{self, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::{MethodKind, MethodSet};
use tokio::time::timeout;

use super::security_key::DeviceKey;
use super::{Link, describe, say};
use crate::attempt::{Asking, Attempt, Candidate, Outcome, Stop, canceled};
use crate::runtime::{Saved, SecretAnswer, SignIn};
use crate::vault::Secret;
use crate::workspace::{SecretKind, SecretRequest};

/// No private key is larger. Something else was chosen by mistake.
const LARGEST_KEY: u64 = 1024 * 1024;
/// How long the server may take to judge a password, a key or an answer.
const JUDGED_WITHIN: Duration = Duration::from_secs(120);

/// What the server said to an attempt to sign in.
pub(super) enum Answer {
    Welcome,
    /// This was right, but the server wants one more proof.
    More(MethodSet),
    Refused(MethodSet),
}

impl Link {
    /// What a step of signing in came to. The library calls a connection that
    /// broke a refusal, so that is told apart here.
    pub(super) async fn verdict(
        &mut self,
        result: Result<AuthResult, russh::Error>,
    ) -> Outcome<Answer> {
        match self.checked(result).await? {
            AuthResult::Success => Ok(Answer::Welcome),
            AuthResult::Failure { remaining_methods, partial_success } => {
                self.refusal(remaining_methods, partial_success).await
            }
        }
    }

    async fn checked<T>(&mut self, result: Result<T, russh::Error>) -> Outcome<T> {
        if self.handle.is_closed() {
            return Err(Stop::Failed(self.lost().await));
        }
        result.map_err(|error| Stop::Failed(describe(&error)))
    }

    /// Either the server says how to go on, or the connection is over.
    async fn refusal(&mut self, remaining: MethodSet, partial_success: bool) -> Outcome<Answer> {
        match (remaining.is_empty(), partial_success) {
            (true, _) => Err(Stop::Failed(self.lost().await)),
            (false, true) => Ok(Answer::More(remaining)),
            (false, false) => Ok(Answer::Refused(remaining)),
        }
    }
}

/// How one try to sign in with a password went.
struct Try {
    answer: Answer,
    /// The password, if the server wanted it.
    password: Option<Candidate>,
    /// Whether the person answered other questions as well.
    questions: bool,
}

impl Attempt {
    pub(super) async fn sign_in(&mut self, link: &mut Link) -> Outcome<()> {
        let user = self.connect.session.fields.username.clone();
        let user = user.ok_or_else(|| Stop::because("Add a username before connecting."))?;
        // Asks which methods there are. A server without passwords lets us in.
        // Some have a person approve the visit before they answer even this.
        let result = self.judged(link.handle.authenticate_none(&user)).await?;
        let methods = match link.verdict(result).await? {
            Answer::Welcome => return Ok(()),
            Answer::More(methods) | Answer::Refused(methods) => methods,
        };
        let sign_in = self.connect.sign_in.clone();
        let with_password = matches!(sign_in, SignIn::Password { .. });
        // Not worth asking anyone for a passphrase then.
        if !with_password && !methods.contains(&MethodKind::PublicKey) {
            return Err(Stop::Failed(refused("a key", &methods)));
        }
        match sign_in {
            SignIn::Password { saved, credential } => {
                self.with_password(link, &user, methods, saved, credential).await
            }
            SignIn::KeyFile { path, passphrase } => {
                let text = read_key(&path).await.map_err(|reason| {
                    Stop::Failed(format!("Could not read the key {}: {reason}", path.display()))
                })?;
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                let name = name.into_owned();
                let key = parse_key(&text, &name).map_err(Stop::Failed)?;
                let (key, save) = self.unlock(key, &text, passphrase, &name).await?;
                self.with_key(link, &user, key, &name, save.into_iter().collect()).await
            }
            SignIn::VaultKey { saved, credential, passphrase } => {
                let (key, save) = self.vault_key(saved, passphrase, &credential).await?;
                self.with_key(link, &user, key, &credential, save).await
            }
        }
    }

    /// Waits for the server to judge what it was given. That can take as long
    /// as someone needs to approve a sign-in on their phone.
    pub(super) async fn judged<T>(&mut self, work: impl Future<Output = T>) -> Outcome<T> {
        let judged = self.person(timeout(JUDGED_WITHIN, work)).await?;
        judged.map_err(|_| {
            let seconds = JUDGED_WITHIN.as_secs();
            Stop::Failed(format!("{} did not answer within {seconds} seconds.", self.address))
        })
    }

    async fn with_password(
        &mut self,
        link: &mut Link,
        user: &str,
        mut methods: MethodSet,
        saved: Saved,
        credential: Option<String>,
    ) -> Outcome<()> {
        let mut asking = Asking::new(saved, SecretKind::Password { credential });
        let mut has_questions = true;
        loop {
            // Questions come first, as in OpenSSH. A server that also wants a
            // code often lists `password` as well, but never accepts it.
            let tried = if has_questions && methods.contains(&MethodKind::KeyboardInteractive) {
                self.interactive(link, user, Some(&mut asking)).await?
            } else if methods.contains(&MethodKind::Password) {
                let password = self.next(&mut asking).await?;
                let sent = link.handle.authenticate_password(user, password.value.expose());
                let result = self.judged(sent).await?;
                let answer = link.verdict(result).await?;
                Try { answer, password: Some(password), questions: false }
            } else {
                return Err(Stop::Failed(match asking.problem {
                    Some(problem) => format!("{problem} It does not allow another try."),
                    None => refused("a password", &methods),
                }));
            };
            let remaining = match tried.answer {
                Answer::Welcome => {
                    self.save(tried.password);
                    return Ok(());
                }
                Answer::More(methods) => {
                    self.second_factor(link, user, &methods).await?;
                    self.save(tried.password);
                    return Ok(());
                }
                Answer::Refused(remaining) => remaining,
            };
            methods = remaining;
            match (tried.password, tried.questions) {
                (Some(_), false) => asking.refused("The server did not accept that password."),
                (_, true) => {
                    // Either could have been wrong, and a code is so more often.
                    asking.problem = Some("The server did not accept those answers.".to_owned());
                }
                // It lists questions, but has none.
                (None, false) => has_questions = false,
            }
        }
    }

    async fn with_key(
        &mut self,
        link: &mut Link,
        user: &str,
        key: PrivateKey,
        name: &str,
        save: Vec<Candidate>,
    ) -> Outcome<()> {
        let answer = if let Some(device_key) = DeviceKey::of(&key) {
            self.with_security_key(link, user, &key, &device_key, name).await?
        } else {
            self.with_plain_key(link, user, key).await?
        };
        match answer {
            Answer::Welcome => {}
            Answer::More(methods) => self.second_factor(link, user, &methods).await?,
            Answer::Refused(methods) => {
                return Err(Stop::Failed(refused(&format!("the key {name}"), &methods)));
            }
        }
        self.save(save);
        Ok(())
    }

    async fn with_plain_key(
        &mut self,
        link: &mut Link,
        user: &str,
        key: PrivateKey,
    ) -> Outcome<Answer> {
        let mut hashes = self.hashes_for(link, &key).await?.into_iter().peekable();
        let key = Arc::new(key);
        loop {
            let key = PrivateKeyWithHashAlg::new(key.clone(), hashes.next().flatten());
            let result = self.judged(link.handle.authenticate_publickey(user, key)).await?;
            let answer = link.verdict(result).await?;
            if !matches!(answer, Answer::Refused(_)) || hashes.peek().is_none() {
                return Ok(answer);
            }
        }
    }

    /// RSA keys can sign with different hashes, and servers differ in what they
    /// accept. Holds the ones to try, in order.
    async fn hashes_for(&mut self, link: &Link, key: &PrivateKey) -> Outcome<Vec<Option<HashAlg>>> {
        if !key.algorithm().is_rsa() {
            return Ok(vec![None]);
        }
        let supported = self.server(link.handle.best_supported_rsa_hash()).await?;
        let supported = supported.map_err(|error| Stop::Failed(describe(&error)))?;
        // A server that does not say may be so old that it only knows SHA-1.
        Ok(supported.map_or_else(|| vec![Some(HashAlg::Sha256), None], |hash| vec![hash]))
    }

    /// The server accepted the chosen method and asks for one more proof.
    async fn second_factor(
        &mut self,
        link: &mut Link,
        user: &str,
        methods: &MethodSet,
    ) -> Outcome<()> {
        if !methods.contains(&MethodKind::KeyboardInteractive) {
            let list = method_names(methods);
            let reason =
                format!("The server also wants a sign-in RuneDesk cannot do here: {list}.");
            return Err(Stop::Failed(reason));
        }
        match self.interactive(link, user, None).await?.answer {
            Answer::Welcome => Ok(()),
            Answer::More(_) | Answer::Refused(_) => {
                Err(Stop::because("The server did not accept that answer."))
            }
        }
    }

    /// Answers the server's own questions. `asking` knows the password, which
    /// answers the first question for one. All others go to the person.
    async fn interactive(
        &mut self,
        link: &mut Link,
        user: &str,
        mut asking: Option<&mut Asking>,
    ) -> Outcome<Try> {
        use KeyboardInteractiveAuthResponse as Step;
        let (mut password, mut questions) = (None, false);
        let start = link.handle.authenticate_keyboard_interactive_start(user, None);
        let mut result = self.judged(start).await?;
        let answer = loop {
            let (instructions, prompts) = match link.checked(result).await? {
                Step::Success => break Answer::Welcome,
                Step::Failure { remaining_methods, partial_success } => {
                    break link.refusal(remaining_methods, partial_success).await?;
                }
                Step::InfoRequest { instructions, prompts, .. } => (instructions, prompts),
            };
            let answers = match asking.as_deref_mut() {
                _ if prompts.is_empty() => {
                    self.say(&instructions);
                    Vec::new()
                }
                Some(asking) if password.is_none() && wants_password(&prompts, user) => {
                    self.say(&instructions);
                    let candidate = self.next(asking).await?;
                    let answer = candidate.value.expose().to_owned();
                    password = Some(candidate);
                    vec![answer]
                }
                asking => {
                    questions = true;
                    // The first one was wrong, or it is being changed, or there are
                    // two. Nobody can tell which one to save.
                    if let Some(password) = &mut password
                        && prompts.iter().any(|it| words(&it.prompt).any(|it| it == "password"))
                    {
                        password.save_as = None;
                    }
                    let problem = asking.and_then(|asking| asking.problem.take());
                    self.ask_prompts(&instructions, prompts, problem).await?
                }
            };
            let respond = link.handle.authenticate_keyboard_interactive_respond(answers);
            result = self.judged(respond).await?;
        };
        Ok(Try { answer, password, questions })
    }

    /// Shows something the server says without asking anything.
    fn say(&self, text: &str) {
        say(&self.connect.terminal, &self.report, text);
    }

    async fn ask_prompts(
        &mut self,
        instructions: &str,
        prompts: Vec<Prompt>,
        problem: Option<String>,
    ) -> Outcome<Vec<String>> {
        let count = prompts.len();
        let prompts = prompts.into_iter().map(|it| (readable(&it.prompt), it.echo)).collect();
        let kind = SecretKind::Prompts { instructions: readable(instructions), prompts };
        let request = SecretRequest { kind, problem, saved_but_locked: false, remember: None };
        loop {
            match self.ask_secret(request.clone()).await? {
                SecretAnswer::Given { values, .. } if values.len() == count => {
                    return Ok(values.iter().map(|value| value.expose().to_owned()).collect());
                }
                SecretAnswer::Given { .. } | SecretAnswer::UseSaved => {}
                SecretAnswer::Cancel => return Err(canceled()),
            }
        }
    }

    /// A key from the vault, and what to save if the server accepts it.
    async fn vault_key(
        &mut self,
        saved: Saved,
        passphrase: Saved,
        credential: &str,
    ) -> Outcome<(PrivateKey, Vec<Candidate>)> {
        let kind = SecretKind::PrivateKey { credential: credential.to_owned() };
        let mut asking = Asking::new(saved, kind);
        loop {
            let text = self.next(&mut asking).await?;
            match parse_key(&text.value, credential) {
                Ok(key) => {
                    let (key, unlocked_by) =
                        self.unlock(key, &text.value, passphrase, credential).await?;
                    return Ok((key, unlocked_by.into_iter().chain([text]).collect()));
                }
                Err(reason) => asking.refused(reason),
            }
        }
    }

    /// Asks for the passphrase of a key that has one.
    async fn unlock(
        &mut self,
        key: Key,
        text: &Secret,
        passphrase: Saved,
        name: &str,
    ) -> Outcome<(PrivateKey, Option<Candidate>)> {
        if let Key::Open(key) = key {
            return Ok((*key, None));
        }
        let mut asking = Asking::new(passphrase, SecretKind::Passphrase { key: name.to_owned() });
        loop {
            let candidate = self.next(&mut asking).await?;
            let (text, passphrase) = (text.clone(), candidate.value.clone());
            // Unlocking is slow on purpose, so it stays off the network threads
            // and does not count against the server.
            let unlock = move || {
                keys::decode_secret_key(text.expose().trim_start(), Some(passphrase.expose()))
            };
            let key = self.person(tokio::task::spawn_blocking(unlock)).await?;
            match key.map_err(|error| Stop::Failed(error.to_string()))? {
                Ok(key) => return Ok((key, Some(candidate))),
                Err(error) if is_unsupported(&error) => {
                    return Err(Stop::Failed(old_encryption(name)));
                }
                Err(_) => asking.refused("That passphrase does not open the key."),
            }
        }
    }
}

/// Whether the server asks for the password and nothing else. Its other hidden
/// questions, such as one for a code or for a new password, are for the person.
fn wants_password(prompts: &[Prompt], user: &str) -> bool {
    const OTHER: [&str; 8] = ["code", "passcode", "time", "otp", "token", "new", "old", "current"];
    let [Prompt { prompt, echo: false }] = prompts else { return false };
    // Some say whose password they want, and a name can contain any word.
    let names = |part: &&str| !part.contains('@') && part.trim_matches([':', '\'', '"']) != user;
    let prompt = prompt.split_whitespace().filter(names).collect::<Vec<_>>().join(" ");
    words(&prompt).any(|word| word == "password")
        && !words(&prompt).any(|word| OTHER.contains(&word.as_str()))
}

fn words(text: &str) -> impl Iterator<Item = String> {
    text.split(|it: char| !it.is_alphanumeric()).map(str::to_lowercase)
}

enum Key {
    Open(Box<PrivateKey>),
    /// It needs a passphrase.
    Locked,
}

fn parse_key(text: &Secret, name: &str) -> Result<Key, String> {
    let text = text.expose().trim_start();
    if text.starts_with("ssh-") || text.starts_with("ecdsa-") {
        return Err(format!("{name} is a public key. Choose the private key that goes with it."));
    }
    let field = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
    // How OpenSSL encrypted keys before there was a format for it. The library
    // reads what ssh-keygen made most of the time.
    if let Some(cipher) = field("DEK-Info:")
        && !(cipher.starts_with("AES-128-CBC") && text.contains("BEGIN RSA PRIVATE KEY"))
    {
        return Err(old_encryption(name));
    }
    let is_putty = text.starts_with("PuTTY-User-Key-File-");
    if is_putty && field("Encryption:").is_some_and(|cipher| cipher != "none") {
        return Ok(Key::Locked);
    }
    match keys::decode_secret_key(text, None) {
        Ok(key) => Ok(Key::Open(Box::new(key))),
        Err(keys::Error::KeyIsEncrypted) => Ok(Key::Locked),
        // The library does not recognize this kind as encrypted.
        Err(_) if text.contains("BEGIN ENCRYPTED PRIVATE KEY") => Ok(Key::Locked),
        Err(error) => Err(format!("{name} is not a private key RuneDesk can read: {error}")),
    }
}

/// Whether no passphrase would help. The library only says so in its text: it
/// cannot make sense of the identifier of an old cipher.
fn is_unsupported(error: &keys::Error) -> bool {
    use keys::Error::{UnknownAlgorithm, UnsupportedKeyType};
    let text = error.to_string();
    // A wrong passphrase makes noise of the key, which can look like a kind of
    // value that the library does not know.
    matches!(error, UnknownAlgorithm(_) | UnsupportedKeyType { .. })
        || text.contains("unsupported") && !text.contains("DER tag")
        || text.contains("OBJECT IDENTIFIER")
}

fn old_encryption(name: &str) -> String {
    format!(
        "{name} is encrypted in a way RuneDesk does not support. Run ssh-keygen -p on a copy of \
         it, which rewrites the key in the current format."
    )
}

async fn read_key(path: &Path) -> Result<Secret, String> {
    let path = path.to_owned();
    let read = move || {
        let size = std::fs::metadata(&path)?.len();
        if size > LARGEST_KEY {
            return Err(std::io::Error::other("the file is too large to be a key"));
        }
        std::fs::read_to_string(&path)
    };
    let text = tokio::task::spawn_blocking(read).await.map_err(|error| error.to_string())?;
    text.map(Secret::new).map_err(|error| error.to_string())
}

fn refused(what: &str, methods: &MethodSet) -> String {
    let mut reason = format!("The server did not accept {what}.");
    if !methods.is_empty() {
        reason += &format!(" It accepts: {}.", method_names(methods));
    }
    reason
}

fn method_names(methods: &MethodSet) -> String {
    let names = methods.iter().map(|method| match method {
        MethodKind::Password => "password",
        MethodKind::PublicKey => "key",
        MethodKind::KeyboardInteractive => "questions",
        MethodKind::HostBased => "host-based",
        MethodKind::GssapiWithMic => "Kerberos",
        MethodKind::None => "none",
    });
    names.collect::<Vec<_>>().join(", ")
}

/// Text a server wrote, without control codes.
fn readable(text: &str) -> String {
    let lines = text.lines().map(|line| line.chars().filter(|it| !it.is_control()).collect());
    lines.collect::<Vec<String>>().join("\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_question_for_the_password_gets_it() {
        let hidden = |prompt: &str| Prompt { prompt: prompt.to_owned(), echo: false };
        for (user, prompt) in [
            ("dev", "Password: "),
            ("dev", "dev's Password:"),
            ("dev", "Password for dev@build:"),
            ("vscode", "Password for vscode@code-1.example:"),
            ("token", "Password for 'token': "),
            ("dev", "Password for dev on hotplug.example: "),
        ] {
            assert!(wants_password(&[hidden(prompt)], user), "{prompt}");
        }
        for prompt in [
            "PIN: ",
            "Token: ",
            "Password + OTP: ",
            "Password & verification code: ",
            "One-time password: ",
            "New password: ",
            "Retype new password: ",
            "(current) UNIX password: ",
        ] {
            assert!(!wants_password(&[hidden(prompt)], "dev"), "{prompt}");
        }
        let shown = [Prompt { prompt: "Password: ".to_owned(), echo: true }];
        assert!(!wants_password(&shown, "dev"), "what is typed there can be read");
        let two = [hidden("Password: "), hidden("Password: ")];
        assert!(!wants_password(&two, "dev"));
    }
}
