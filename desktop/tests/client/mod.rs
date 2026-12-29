//! Everything between a screen and the network, for tests that talk to a server.

#![allow(dead_code)]

pub mod files;
pub mod forwards;

use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use runedesk::connector::connector;
use runedesk::librarian::{self, Desk, Notice, Reply, Request, SecretChange};
use runedesk::model::{
    CredentialFields, CredentialId, CredentialKind, SessionDraft, SessionFields, SessionId,
    TrustedKey,
};
use runedesk::platform::paths::AppPaths;
use runedesk::runtime::{Connect, Connections, Input, Progress, SecretAnswer, Target};
use runedesk::screen::SharedScreen;
use runedesk::store::{Library, SecretOwner};
use runedesk::terminal::{SharedTerminal, Terminal};
use runedesk::vault::{Secret, SecretError, SecretStore};
use runedesk::workspace::{ConnectionId, HostKeyOffer, Opened, Question, SecretRequest, Workspace};
use russh::keys::PrivateKey;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::device::Device;
use crate::harness::Memory;
use crate::server::{Options, PASSWORD, Server, USER};

pub const NOW: i64 = 1_800_000_000_000;
/// More than any step takes, also on a busy build machine.
pub const PATIENCE: Duration = Duration::from_secs(30);

pub fn secret(value: &str) -> Secret {
    Secret::new(value.to_owned())
}

/// Waits until `check` returns something.
pub fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "waited too long until {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Everything between a screen and the network.
pub struct Client {
    // Dropped first, so everything below can finish.
    pub connections: Connections,
    pub workspace: Workspace,
    pub reports: Arc<Mutex<Vec<(ConnectionId, Progress)>>>,
    pub desk: Desk,
    /// The security key in this computer.
    pub device: Arc<Device>,
    pub notices: mpsc::Receiver<Notice>,
    pub library: Arc<Library>,
    pub runtime: tokio::runtime::Runtime,
    pub directory: tempfile::TempDir,
}

pub struct Attempt {
    pub connection: ConnectionId,
    pub session: SessionId,
    pub terminal: SharedTerminal,
    pub screen: SharedScreen,
    /// How many reports the test has read.
    read: usize,
}

impl Attempt {
    pub fn text(&self) -> String {
        self.terminal.lock().screen().text()
    }

    pub fn wait_for(&self, text: &str) {
        until(&format!("the terminal shows “{text}”"), || {
            self.text().contains(text).then_some(())
        });
    }
}

impl Client {
    pub fn new() -> Self {
        Self::with_secrets(|_| Ok(Box::<Memory>::default()))
    }

    pub fn with_secrets(open: fn(&Path) -> Result<Box<dyn SecretStore>, SecretError>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (notify, notices) = mpsc::channel();
        let paths = AppPaths::at(directory.path().to_owned());
        let notify = move |notice| drop(notify.send(notice));
        let (desk, _) = librarian::start(paths, open, || NOW, notify).unwrap();
        let Notice::Library(library, _) = notices.recv_timeout(PATIENCE).unwrap() else {
            panic!("the library did not open")
        };
        let reports = Arc::<Mutex<Vec<_>>>::default();
        let sink = reports.clone();
        let device = Device::plugged_in();
        let connector = connector(
            desk.clone(),
            device.sign(),
            runedesk::connector::LocalPaths::new(Some(directory.path().to_owned())),
            move |connection, progress| {
                sink.lock().unwrap().push((connection, progress));
            },
        );
        Self {
            connections: Connections::new(runtime.handle().clone(), connector),
            workspace: Workspace::default(),
            reports,
            desk,
            device,
            notices,
            library,
            runtime,
            directory,
        }
    }

    /// Has the library do something, and takes in what changed.
    pub fn ask(&mut self, request: Request) -> Reply {
        self.desk.send(request);
        loop {
            match self.notices.recv_timeout(PATIENCE).unwrap() {
                Notice::Library(library, _) => self.library = library,
                Notice::Reply(reply) => return reply,
                other => panic!("{other:?}"),
            }
        }
    }

    /// Waits for a change that a connection asked for.
    pub fn hear(&mut self) {
        loop {
            match self.notices.recv_timeout(PATIENCE).unwrap() {
                Notice::Library(library, _) => self.library = library,
                Notice::Reply(_) => return,
                other => panic!("{other:?}"),
            }
        }
    }

    /// Why the library did not do what a connection asked for.
    pub fn refusal(&mut self) -> String {
        loop {
            match self.notices.recv_timeout(PATIENCE).unwrap() {
                Notice::Library(library, _) => self.library = library,
                Notice::Failed(reason) => return reason,
                other => panic!("{other:?}"),
            }
        }
    }

    pub fn fields(server: &Server) -> SessionFields {
        let mut fields = SessionDraft::new().fields;
        fields.name = "build".to_owned();
        fields.host = server.address.ip().to_string();
        fields.port = server.address.port();
        fields.username = Some(USER.to_owned());
        fields
    }

    pub fn save(&mut self, fields: SessionFields, password: SecretChange) -> SessionId {
        self.save_as(None, fields, password)
    }

    pub fn edit(&mut self, session: &SessionId, fields: SessionFields, password: &str) {
        let password = SecretChange::Set(secret(password));
        self.save_as(Some(session.clone()), fields, password);
    }

    pub fn save_as(
        &mut self,
        id: Option<SessionId>,
        fields: SessionFields,
        password: SecretChange,
    ) -> SessionId {
        let (fields, passphrase) = (Box::new(fields), SecretChange::Keep);
        match self.ask(Request::SaveSession { id, fields, password, passphrase, connect: false }) {
            Reply::SessionSaved { id, .. } => id,
            other => panic!("{other:?}"),
        }
    }

    pub fn save_credential(&mut self, kind: CredentialKind, value: &str) -> CredentialId {
        let name = "deploy".to_owned();
        let fields = CredentialFields { name, ..CredentialFields::new(kind) };
        let secret = SecretChange::Set(secret(value));
        match self.ask(Request::SaveCredential { id: None, fields, secret }) {
            Reply::CredentialSaved(id) => id,
            other => panic!("{other:?}"),
        }
    }

    /// Trusts what the server will show, as if someone had done so before.
    pub fn trust(&mut self, server: &Server, host_key: &PrivateKey) {
        self.trust_as(&server.address.ip().to_string(), server, host_key);
    }

    /// The same, for a server that has that name behind a jump host.
    pub fn trust_as(&mut self, host: &str, server: &Server, host_key: &PrivateKey) {
        let line = host_key.public_key().to_openssh().unwrap();
        let mut words = line.split(' ').map(str::to_owned);
        let key = TrustedKey {
            host: host.to_owned(),
            port: server.address.port(),
            algorithm: words.next().unwrap(),
            public_key: words.next().unwrap(),
        };
        self.ask(Request::TrustHost(key));
    }

    pub fn connect(&mut self, session: &SessionId) -> Attempt {
        let profile = self.library.session(session).unwrap().clone();
        let connection = match self.workspace.open(profile, &[]) {
            Opened::New(_, connection) => connection,
            Opened::Existing(tab) => self.workspace.split(tab).unwrap().1,
        };
        let terminal = Terminal::shared();
        self.start(session, connection, terminal)
    }

    /// Another attempt in the same tab, after the last one ended.
    pub fn retry(&mut self, last: Attempt) -> Attempt {
        let tab = self.workspace.tabs().find(|tab| tab.connection == last.connection);
        let tab = tab.unwrap().id;
        let ended = runedesk::workspace::TabState::Ended(None);
        self.workspace.set_state(last.connection, ended);
        let profile = self.library.session(&last.session).unwrap().clone();
        let connection = self.workspace.retry(tab, profile).unwrap();
        last.terminal.lock().restart();
        self.start(&last.session, connection, last.terminal)
    }

    pub fn start(
        &mut self,
        session: &SessionId,
        connection: ConnectionId,
        terminal: SharedTerminal,
    ) -> Attempt {
        let connect = self.request_to_connect(session, connection, terminal.clone());
        let screen = connect.screen.clone();
        self.connections.start(connect);
        Attempt { connection, session: session.clone(), terminal, screen, read: 0 }
    }

    pub fn request_to_connect(
        &self,
        session: &SessionId,
        connection: ConnectionId,
        terminal: SharedTerminal,
    ) -> Connect {
        let (library, home) = (&self.library, self.directory.path());
        let session = library.session(session).unwrap();
        Connect {
            connection,
            target: Target::of(session, library, home).unwrap(),
            jump_hosts: Target::route(session, library, home).unwrap(),
            terminal,
            screen: SharedScreen::default(),
        }
    }

    /// Has `run` make one attempt on a clock that `during` can move. What `run`
    /// sends is what `during` gets.
    pub fn on_a_movable_clock<Run: Future<Output = ()> + Send + 'static>(
        &mut self,
        session: &SessionId,
        run: impl FnOnce(Connect, UnboundedReceiver<Input>, UnboundedSender<Progress>) -> Run,
        during: impl AsyncFnOnce(UnboundedReceiver<Progress>, UnboundedSender<Input>),
    ) {
        let profile = self.library.session(session).unwrap().clone();
        let Opened::New(_, connection) = self.workspace.open(profile, &[]) else { panic!() };
        let connect = self.request_to_connect(session, connection, Terminal::shared());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (report, reports) = unbounded_channel();
            let (input, inbox) = unbounded_channel();
            tokio::spawn(run(connect, inbox, report));
            during(reports, input).await;
        });
    }

    pub fn reports_of(&self, connection: ConnectionId) -> Vec<Progress> {
        let reports = self.reports.lock().unwrap();
        let own = reports.iter().filter(|(id, _)| *id == connection);
        own.map(|(_, progress)| progress.clone())
            .filter(|progress| *progress != Progress::Output)
            .collect()
    }

    /// The next thing the connection says, apart from having output.
    pub fn next(&self, attempt: &mut Attempt) -> Progress {
        let next = until("the connection says something", || {
            self.reports_of(attempt.connection).get(attempt.read).cloned()
        });
        attempt.read += 1;
        next
    }

    pub fn offer(&self, attempt: &mut Attempt) -> HostKeyOffer {
        match self.next(attempt) {
            Progress::Asked(Question::Trust(offer)) => offer,
            other => panic!("expected a host key, not {other:?}"),
        }
    }

    pub fn request(&self, attempt: &mut Attempt) -> SecretRequest {
        match self.next(attempt) {
            Progress::Asked(Question::Secret(request)) => request,
            other => panic!("expected a question, not {other:?}"),
        }
    }

    pub fn opened(&self, attempt: &mut Attempt) {
        assert_eq!(self.next(attempt), Progress::Opened);
    }

    pub fn failed(&self, attempt: &mut Attempt) -> String {
        match self.next(attempt) {
            Progress::Failed(reason) => reason,
            other => panic!("expected a failure, not {other:?}"),
        }
    }

    pub fn send(&self, attempt: &Attempt, input: Input) {
        self.connections.send(attempt.connection, input);
    }

    pub fn give(&self, attempt: &Attempt, values: &[&str], remember: bool) {
        let values = values.iter().map(|value| secret(value)).collect();
        self.send(attempt, Input::Secret(SecretAnswer::Given { values, remember }));
    }

    pub fn type_text(&self, attempt: &Attempt, text: &str) {
        self.send(attempt, Input::Keys(text.as_bytes().to_vec()));
    }

    /// What is saved for a session's password, in the clear.
    pub fn password_of(&self, session: &SessionId) -> Option<String> {
        self.value_of(session, SecretOwner::SessionPassword(session.clone()))
    }

    pub fn value_of(&self, session: &SessionId, owner: SecretOwner) -> Option<String> {
        let session = self.library.session(session).unwrap().clone();
        let secret = self.runtime.block_on(self.desk.secret(session, owner));
        secret.ok().map(|secret| secret.expose().to_owned())
    }

    /// Nothing of a connection may go on after it is over.
    pub fn expect_no_tasks(&self) {
        let metrics = self.runtime.metrics();
        until("every task has ended", || (metrics.num_alive_tasks() == 0).then_some(()));
    }
}

/// A saved password for a server whose key is trusted.
pub fn ready(options: Options) -> (Server, Client, SessionId) {
    let host_key = options.host_key.clone();
    let server = Server::start(options);
    let mut client = Client::new();
    client.trust(&server, &host_key);
    let password = SecretChange::Set(secret(PASSWORD));
    let session = client.save(Client::fields(&server), password);
    (server, client, session)
}
