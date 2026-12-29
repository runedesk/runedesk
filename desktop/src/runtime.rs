//! Live connections: starting them, feeding them and making sure they stop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::files::{Answer, Order, RemotePath, Ticket};
use crate::forward;
use crate::metrics;
use crate::model::{AuthMethod, CredentialKind, ForwardId, Session};
use crate::rdp::Signal;
use crate::screen::SharedScreen;
use crate::ssh_config::expand_home;
use crate::store::{KnownHost, Library, SecretLink, SecretOwner};
use crate::terminal::SharedTerminal;
use crate::vault::Secret;
use crate::workspace::{ConnectionId, Question};

/// How long a closed connection may take to clean up and say goodbye.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Everything one attempt needs to start.
#[derive(Clone)]
pub struct Connect {
    pub connection: ConnectionId,
    pub target: Target,
    /// The servers that lead to the target, the first one first.
    pub jump_hosts: Vec<Target>,
    /// Where output goes. It outlives the attempt, so a retry goes on below.
    pub terminal: SharedTerminal,
    /// Where a remote desktop appears. This attempt is the only one that draws on it.
    pub screen: SharedScreen,
}

/// One server, or this computer, and what it takes to get in.
#[derive(Clone)]
pub struct Target {
    /// The profile as it is now. Later edits do not reach this attempt.
    pub session: Session,
    pub sign_in: SignIn,
    /// What is on record for this address.
    pub known_hosts: Vec<KnownHost>,
}

impl Target {
    /// `Err` says what is missing from the profile.
    pub fn of(session: &Session, library: &Library, home: &Path) -> Result<Self, String> {
        let sign_in = SignIn::of(session, library, home)?;
        let known_hosts = library.known_at(&session.fields.host, session.fields.port);
        Ok(Self { session: session.clone(), sign_in, known_hosts })
    }

    /// The jump hosts that lead to a session, the first one first.
    pub fn route(session: &Session, library: &Library, home: &Path) -> Result<Vec<Self>, String> {
        let route = library.route(session)?.into_iter();
        route.map(|jump_host| Self::of(jump_host, library, home)).collect()
    }
}

/// One of the profile's secrets, and what is saved for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub owner: SecretOwner,
    /// `None` if it was never saved.
    pub link: Option<SecretLink>,
}

/// How to sign in. Only the chosen method is ever tried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignIn {
    Password { saved: Saved, credential: Option<String> },
    KeyFile { path: PathBuf, passphrase: Saved },
    VaultKey { saved: Saved, credential: String, passphrase: Saved },
}

impl SignIn {
    /// `Err` says what is missing from the profile.
    pub fn of(session: &Session, library: &Library, home: &Path) -> Result<Self, String> {
        let saved = |owner: SecretOwner| {
            let link = library.secrets.get(&owner).cloned();
            Saved { owner, link }
        };
        let passphrase = || saved(SecretOwner::SessionPassphrase(session.id.clone()));
        let fields = &session.fields;
        if let Some(problem) = library.problem(session) {
            return Err(problem);
        }
        Ok(match (fields.auth_method, fields.key_path(), &fields.credential_id) {
            (AuthMethod::Key, Some(path), _) => {
                Self::KeyFile { path: expand_home(path, home).into(), passphrase: passphrase() }
            }
            (AuthMethod::Credential, _, Some(id)) => {
                let credential =
                    library.credential(id).ok_or("Its shared login no longer exists.")?;
                let (name, kind) = (credential.fields.name.clone(), credential.fields.kind);
                let saved = saved(SecretOwner::Credential(id.clone()));
                if kind == CredentialKind::Key {
                    Self::VaultKey { saved, credential: name, passphrase: passphrase() }
                } else {
                    Self::Password { saved, credential: Some(name) }
                }
            }
            _ => Self::Password {
                saved: saved(SecretOwner::SessionPassword(session.id.clone())),
                credential: None,
            },
        })
    }
}

/// What a screen sends to a running connection.
#[derive(Debug)]
pub enum Input {
    /// Bytes for the remote program.
    Keys(Vec<u8>),
    /// The terminal or the screen has another size now. The connection looks up
    /// which.
    Resized,
    /// Whether to go on with the key the server showed.
    Trust(bool),
    Secret(SecretAnswer),
    Files(Order),
    Forward(forward::Order),
    /// Whether someone looks at the statistics below the terminal.
    Metrics(bool),
    Usage(metrics::limits::Order),
    /// Whether someone wants to know which folder the shell is in.
    Follow(bool),
    /// Someone went to a folder, and the shell should come along. Only while somebody wants
    /// to know where it is. The answer comes like one about files.
    BringShell(Ticket, RemotePath),
    /// What someone does on a remote desktop.
    Desktop(Signal),
}

/// The answer to a [`crate::workspace::SecretRequest`].
#[derive(Debug)]
pub enum SecretAnswer {
    /// One value for each thing that was asked for.
    Given {
        values: Vec<Secret>,
        remember: bool,
    },
    /// RuneDesk is unlocked now, so the saved value can be used after all.
    UseSaved,
    Cancel,
}

/// What a connection reports. Each report carries its attempt's identity.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// It waits for an answer.
    Asked(Question),
    /// It goes on, because the answer came from elsewhere.
    Answered,
    Opened,
    /// The terminal has something new to show. Sent once until it is drawn.
    Output,
    /// The remote desktop has something new to show. Sent once until it is drawn.
    Drawn,
    /// Somebody copied a text on the remote desktop. Sent once until the window takes
    /// it from the screen.
    Copied,
    /// What came of an order about files.
    Files(Ticket, Answer),
    /// How one of its forwards is doing now.
    Forward(ForwardId, forward::State),
    Metrics(metrics::Report),
    /// The connection never came up.
    Failed(String),
    /// The connection was up and is over, with the reason if it was unexpected.
    Ended(Option<String>),
}

/// Runs one connection until it ends or its input closes.
pub type Connector = Box<dyn Fn(Connect, UnboundedReceiver<Input>) -> JoinHandle<()> + Send>;

/// The connections in progress. Dropping it closes them all.
pub struct Connections {
    connector: Connector,
    live: HashMap<ConnectionId, (UnboundedSender<Input>, JoinHandle<()>)>,
    runtime: tokio::runtime::Handle,
}

impl Connections {
    pub fn new(runtime: tokio::runtime::Handle, connector: Connector) -> Self {
        Self { connector, live: HashMap::new(), runtime }
    }

    pub fn start(&mut self, connect: Connect) {
        let (sender, inbox) = unbounded_channel();
        let connection = connect.connection;
        let _context = self.runtime.enter();
        self.live.insert(connection, (sender, (self.connector)(connect, inbox)));
    }

    pub fn send(&self, connection: ConnectionId, input: Input) {
        if let Some((sender, _)) = self.live.get(&connection) {
            // A connection that just ended has already reported why.
            let _ = sender.send(input);
        }
    }

    /// Asks the connection to stop, and stops it if it does not. Closing one
    /// that is already gone does nothing.
    pub fn close(&mut self, connection: ConnectionId) {
        let Some((sender, mut worker)) = self.live.remove(&connection) else { return };
        drop(sender);
        self.runtime.spawn(async move {
            if tokio::time::timeout(CLOSE_TIMEOUT, &mut worker).await.is_err() {
                worker.abort();
            }
        });
    }
}

/// Delivers results to the window and wakes it.
pub struct Mailbox<T> {
    sender: mpsc::Sender<T>,
    wake: egui::Context,
}

impl<T> Clone for Mailbox<T> {
    fn clone(&self) -> Self {
        Self { sender: self.sender.clone(), wake: self.wake.clone() }
    }
}

impl<T> Mailbox<T> {
    pub fn new(wake: egui::Context) -> (Self, mpsc::Receiver<T>) {
        let (sender, inbox) = mpsc::channel();
        (Self { sender, wake }, inbox)
    }

    pub fn send(&self, message: T) {
        // The window may be closing, and then nobody needs the answer.
        if self.sender.send(message).is_ok() {
            self.wake.request_repaint_of(egui::ViewportId::ROOT);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use tokio::runtime::Handle;
    use tokio::sync::mpsc::UnboundedReceiver as Inbox;
    use tokio::time::Instant;

    use super::*;
    use crate::model::SessionDraft;
    use crate::terminal::Terminal;
    use crate::workspace::{Opened, Workspace};

    /// Says so when it goes away, however its worker ends.
    struct Guard(UnboundedSender<&'static str>);

    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.send("gone");
        }
    }

    fn attempt() -> Connect {
        let session = Session {
            id: "a".into(),
            fields: SessionDraft::new().fields,
            last_used_at: None,
            created_at: 0,
            updated_at: 0,
            missing_credential: None,
            forwards: Vec::new(),
        };
        match Workspace::default().open(session.clone(), &[]) {
            Opened::New(_, connection) => connect(connection, session),
            Opened::Existing(_) => unreachable!("the workspace was empty"),
        }
    }

    fn connect(connection: ConnectionId, session: Session) -> Connect {
        let owner = SecretOwner::SessionPassword(session.id.clone());
        let sign_in = SignIn::Password { saved: Saved { owner, link: None }, credential: None };
        let (terminal, screen) = (Terminal::shared(), SharedScreen::default());
        let target = Target { session, sign_in, known_hosts: Vec::new() };
        Connect { connection, target, jump_hosts: Vec::new(), terminal, screen }
    }

    /// Connections whose workers do `work`, and what those workers say.
    fn connections<F: Future<Output = ()> + Send + 'static>(
        work: impl Fn(Inbox<Input>, Guard) -> F + Send + 'static,
    ) -> (Connections, Inbox<&'static str>) {
        let (sender, said) = unbounded_channel();
        let connector = move |_, inbox| tokio::spawn(work(inbox, Guard(sender.clone())));
        (Connections::new(Handle::current(), Box::new(connector)), said)
    }

    async fn until_closed(mut inbox: Inbox<Input>) {
        while inbox.recv().await.is_some() {}
    }

    #[tokio::test(start_paused = true)]
    async fn a_worker_that_ignores_the_close_is_stopped_after_the_timeout() {
        let (mut connections, mut said) = connections(|inbox, guard| async move {
            let _held = (inbox, guard);
            pending().await
        });
        let connect = attempt();
        connections.start(connect.clone());
        let closed = Instant::now();
        connections.close(connect.connection);
        let last_words = tokio::time::timeout(2 * CLOSE_TIMEOUT, said.recv()).await;
        assert_eq!(last_words, Ok(Some("gone")));
        assert_eq!(closed.elapsed(), CLOSE_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_worker_gets_the_time_to_say_goodbye() {
        const GOODBYE: Duration = Duration::from_millis(1_500);
        let (mut connections, mut said) = connections(|inbox, guard| async move {
            until_closed(inbox).await;
            tokio::time::sleep(GOODBYE).await;
            let _ = guard.0.send("goodbye");
        });
        let connect = attempt();
        connections.start(connect.clone());
        let closed = Instant::now();
        connections.close(connect.connection);
        assert_eq!(said.recv().await, Some("goodbye"));
        assert_eq!(said.recv().await, Some("gone"));
        assert_eq!(closed.elapsed(), GOODBYE);
    }

    #[tokio::test(start_paused = true)]
    async fn closing_again_or_after_the_end_does_nothing() {
        let (mut connections, mut said) = connections(|inbox, guard| async move {
            let _held = guard;
            until_closed(inbox).await;
        });
        let connect = attempt();
        connections.start(connect.clone());
        connections.close(connect.connection);
        connections.close(connect.connection);
        assert_eq!(said.recv().await, Some("gone"));
        connections.close(connect.connection);
        connections.send(connect.connection, Input::Keys(b"late".to_vec()));

        // One that ended by itself can still be closed.
        let (mut connections, mut said) = self::connections(|_, guard| async move { drop(guard) });
        connections.start(connect.clone());
        assert_eq!(said.recv().await, Some("gone"));
        connections.send(connect.connection, Input::Keys(b"late".to_vec()));
        connections.close(connect.connection);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_connections_closes_every_one() {
        let (mut connections, mut said) = connections(|inbox, guard| async move {
            let _held = guard;
            until_closed(inbox).await;
        });
        let mut workspace = Workspace::default();
        let mut session = attempt().target.session;
        for name in ["a", "b", "c"] {
            session.id = name.into();
            let Opened::New(_, connection) = workspace.open(session.clone(), &[]) else { panic!() };
            connections.start(connect(connection, session.clone()));
        }
        let started = Instant::now();
        drop(connections);
        for _ in 0..3 {
            assert_eq!(said.recv().await, Some("gone"));
        }
        // The last sender was the connector's own.
        assert_eq!(said.recv().await, None);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}
