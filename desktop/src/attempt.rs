//! One attempt to connect: how long it may take, what it asks people, and the
//! secrets it gets to use. The same for every protocol.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep_until};

use crate::librarian::{Desk, Request};
use crate::model::{Session, host_port};
use crate::runtime::{Connect, Input, Progress, Saved, SecretAnswer, Target};
use crate::store::{SecretLink, SecretOwner};
use crate::terminal::SharedTerminal;
use crate::vault::{Secret, SecretError, VaultError};
use crate::workspace::{Question, SecretKind, SecretRequest};

pub type Report = Arc<dyn Fn(Progress) + Send + Sync>;

/// Answers of a terminal wait while the other side does not read. Past this they are
/// dropped, or a program could fill the memory by asking forever.
pub const ANSWERS_WAITING: usize = 256 * 1024;

/// Tells the window about new output, unless it knows that there is some.
pub fn announce(terminal: &SharedTerminal, report: &Report) {
    if terminal.lock().announce() {
        report(Progress::Output);
    }
}

/// Why an attempt is over before it was ready.
#[derive(Debug)]
pub enum Stop {
    /// The tab is gone, so nobody has to be told.
    Closed,
    Failed(String),
}

impl Stop {
    pub fn because(reason: impl Into<String>) -> Self {
        Self::Failed(reason.into())
    }
}

pub type Outcome<T> = Result<T, Stop>;

pub struct Attempt {
    pub connect: Connect,
    /// Which jump host this is about right now. `None` is the target.
    at: Option<usize>,
    /// `host:port` of the server this is about right now, for messages.
    pub address: String,
    pub inbox: UnboundedReceiver<Input>,
    pub desk: Desk,
    pub report: Report,
    /// How long each server may take until it is of use. Time spent waiting for a
    /// person does not count.
    budget: Duration,
    pub deadline: Instant,
}

impl Attempt {
    pub fn new(
        connect: Connect,
        inbox: UnboundedReceiver<Input>,
        desk: Desk,
        report: Report,
        budget: Duration,
    ) -> Self {
        let address = address_of(&connect.target);
        let deadline = Instant::now() + budget;
        Self { connect, at: None, address, inbox, desk, report, budget, deadline }
    }

    /// Goes on with one of the jump hosts, or with the target.
    pub fn turn_to(&mut self, jump_host: Option<usize>) {
        self.at = jump_host;
        self.address = address_of(self.current());
        self.deadline = Instant::now() + self.budget;
    }

    /// The server this is about right now.
    pub fn current(&self) -> &Target {
        self.at.map_or(&self.connect.target, |at| &self.connect.jump_hosts[at])
    }

    /// The same, unless it is the target.
    pub fn jump_host(&self) -> Option<&Session> {
        self.at.map(|_| &self.current().session)
    }

    /// How many jump hosts lead to that server.
    pub fn jump_hosts_before(&self) -> usize {
        self.at.unwrap_or(self.connect.jump_hosts.len())
    }

    pub fn stopped(&self, stop: Stop) {
        if let Stop::Failed(reason) = stop {
            let reason = match self.jump_host() {
                Some(jump_host) => format!("Jump host {}: {reason}", jump_host.fields.name),
                None => reason,
            };
            (self.report)(Progress::Failed(reason));
        }
    }

    /// Waits for the server, unless the tab closes or the time is up.
    pub async fn server<T>(&mut self, work: impl Future<Output = T>) -> Outcome<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                result = &mut work => return Ok(result),
                () = sleep_until(self.deadline) => {
                    let seconds = self.budget.as_secs();
                    let address = &self.address;
                    let reason = format!("{address} did not get ready within {seconds} seconds.");
                    return Err(Stop::Failed(reason));
                }
                // Nothing that can be sent now has a meaning yet.
                input = self.inbox.recv() => if input.is_none() {
                    return Err(Stop::Closed);
                }
            }
        }
    }

    /// Waits for something that takes a person's time and not the server's.
    pub async fn person<T>(&mut self, work: impl Future<Output = T>) -> Outcome<T> {
        let started = Instant::now();
        tokio::pin!(work);
        let result = loop {
            tokio::select! {
                result = &mut work => break result,
                input = self.inbox.recv() => if input.is_none() {
                    return Err(Stop::Closed);
                }
            }
        };
        self.deadline += started.elapsed();
        Ok(result)
    }

    /// Asks a person. `answer` picks out the reply to this question.
    pub async fn ask<T>(
        &mut self,
        question: Question,
        answer: impl Fn(Input) -> Option<T>,
    ) -> Outcome<T> {
        let asked = Instant::now();
        (self.report)(Progress::Asked(question));
        let answer = loop {
            let input = self.inbox.recv().await.ok_or(Stop::Closed)?;
            if let Some(answer) = answer(input) {
                break answer;
            }
        };
        self.deadline += asked.elapsed();
        Ok(answer)
    }

    /// Saves what the server has accepted. A wrong value never gets here, so a
    /// working one is never lost.
    pub fn save(&self, accepted: impl IntoIterator<Item = Candidate>) {
        for Candidate { value: secret, save_as } in accepted {
            if let Some(owner) = save_as {
                let session = Box::new(self.current().session.clone());
                self.desk.send(Request::SaveSecret { session, owner, secret });
            }
        }
    }

    /// The saved value if it can be used, or what the person enters.
    pub async fn next(&mut self, asking: &mut Asking) -> Outcome<Candidate> {
        loop {
            if asking.chances > 0 {
                let (desk, session) = (self.desk.clone(), self.current().session.clone());
                let owner = asking.saved.owner.clone();
                // The system may ask someone to unlock its keyring first.
                match self.person(desk.secret(session, owner)).await? {
                    Ok(value) => {
                        asking.chances -= 1;
                        asking.used_saved = true;
                        return Ok(Candidate { value, save_as: None });
                    }
                    // Unlocking makes it worth another try.
                    Err(VaultError::Secret(SecretError::Locked)) => {}
                    Err(problem) => {
                        asking.chances = 0;
                        asking.problem = Some(problem.to_string());
                    }
                }
            }
            match self.ask_secret(asking.request()).await? {
                SecretAnswer::Given { mut values, remember } => {
                    let Some(value) = values.pop() else { continue };
                    asking.problem = None;
                    asking.used_saved = false;
                    asking.remember = remember;
                    let save_as = remember.then(|| asking.saved.owner.clone());
                    return Ok(Candidate { value, save_as });
                }
                SecretAnswer::UseSaved => {}
                SecretAnswer::Cancel => return Err(canceled()),
            }
        }
    }

    /// Also tells the person if it is for a jump host.
    pub async fn ask_secret(&mut self, mut request: SecretRequest) -> Outcome<SecretAnswer> {
        request.jump_host = self.jump_host().cloned().map(Box::new);
        self.ask(Question::Secret(request), |input| match input {
            Input::Secret(answer) => Some(answer),
            _ => None,
        })
        .await
    }
}

/// A value and where it goes once the server has accepted it.
pub struct Candidate {
    pub value: Secret,
    pub save_as: Option<SecretOwner>,
}

/// Asks for one of the profile's own secrets until it works.
pub struct Asking {
    saved: Saved,
    kind: SecretKind,
    /// What went wrong last, until someone has seen it.
    pub problem: Option<String>,
    /// How often the saved value is still worth trying. It gets a second chance
    /// if the server refused it together with something else.
    chances: u8,
    /// Whether the value that was handed out last is the saved one.
    used_saved: bool,
    remember: bool,
}

impl Asking {
    pub fn new(saved: Saved, kind: SecretKind) -> Self {
        let chances = if matches!(saved.link, Some(SecretLink::Stored(_))) { 2 } else { 0 };
        // Someone who had it saved before most likely wants that again.
        let remember = saved.link.is_some();
        Self { saved, kind, problem: None, chances, used_saved: false, remember }
    }

    pub fn request(&self) -> SecretRequest {
        SecretRequest {
            problem: self.problem.clone(),
            saved_but_locked: self.chances > 0,
            remember: Some(self.remember),
            ..SecretRequest::new(self.kind.clone())
        }
    }

    /// The last value itself was wrong. If it was the saved one, that is not
    /// tried again.
    pub fn refused(&mut self, problem: impl Into<String>) {
        if self.used_saved {
            self.chances = 0;
        }
        self.problem = Some(problem.into());
    }
}

fn address_of(target: &Target) -> String {
    host_port(&target.session.fields.host, target.session.fields.port)
}

pub fn canceled() -> Stop {
    Stop::because("Signing in was canceled.")
}
