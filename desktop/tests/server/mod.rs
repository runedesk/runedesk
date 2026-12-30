//! An SSH server inside the test, on a loopback port and a runtime of its own.

// Every test file uses a part of this.
#![allow(dead_code)]

pub mod files;
pub mod tunnels;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{
    self, Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Response, Server as _, Session,
    VerifiedPublicKey,
};
use russh::{Channel, ChannelId, ChannelOpenFailure, MethodKind, MethodSet, Preferred, Pty};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

use files::{Files, SharedDisk};
use tunnels::SharedTunnels;

pub const USER: &str = "dev";
pub const PASSWORD: &str = "synthetic-password";
pub const CODE: &str = "123456";
/// How many lines `flood` prints at the least.
const FLOOD: usize = 10_000;

/// One set of questions, and the right answers.
#[derive(Clone)]
pub struct Round {
    pub says: &'static str,
    pub prompts: Vec<(&'static str, bool)>,
    pub answers: Vec<&'static str>,
}

/// What a client does to sign in, one after another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// It asks what the ways to sign in are.
    Visit,
    Password,
    /// It shows a key, and signs something once the server knows that key.
    Key,
    Signature,
    /// It is ready for questions, and then answers them.
    Questions,
    Answers,
}

/// What a client needs before someone can type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Terminal,
    Shell,
}

impl Round {
    pub fn password() -> Self {
        Self::asking(vec![("Password: ", false)], vec![PASSWORD])
    }

    pub fn code() -> Self {
        Self::asking(vec![("One-time code: ", true)], vec![CODE])
    }

    pub fn asking(prompts: Vec<(&'static str, bool)>, answers: Vec<&'static str>) -> Self {
        Self { says: "", prompts, answers }
    }
}

/// The same key for the same number, in every run.
pub fn key(number: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[number; 32]))
}

#[derive(Clone)]
pub struct Options {
    pub host_key: PrivateKey,
    /// What it offers. A second one is wanted only after a password.
    pub methods: Vec<MethodKind>,
    /// What it asks someone who answers questions instead of sending a password.
    pub questions: Vec<Round>,
    /// Whether it lists passwords, but refuses each of them.
    pub refuses_passwords: bool,
    /// Whether it takes RSA keys only with the signatures of old.
    pub old_rsa: bool,
    /// Whether it hangs up as soon as someone wants to sign in.
    pub hangs_up: bool,
    /// How many wrong tries it takes before it hangs up and says why.
    pub tries: usize,
    /// How much it takes before a client has to wait.
    pub window: u32,
    pub authorized: Vec<PublicKey>,
    /// What it does not answer at once, and how long that takes.
    pub slow: Option<(Step, Duration)>,
    /// Whether a password alone is not enough.
    pub second_factor: bool,
    /// Whether a wrong password was the last one.
    pub single_try: bool,
    /// What someone who has signed in does not get.
    pub refuses: Option<Part>,
    pub banner: Option<&'static str>,
    /// How long it takes to give someone a shell.
    pub delay: Duration,
    /// How many channels it opens for one connection.
    pub channels: usize,
    /// How long it takes to open another one beside a shell.
    pub channel_delay: Duration,
    /// How long it is silent when somebody connects.
    pub silent_for: Duration,
    /// How many bytes a second get to it, if the line there is slow.
    pub pace: Option<u32>,
    /// What it does with a command that someone wants to run.
    pub commands: Commands,
}

/// What the server does with commands for statistics, usage and the shell's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commands {
    /// It answers each line with numbers.
    Answer,
    /// It answers that many times, and then ends.
    AnswerTimes(usize),
    /// It answers each line with the next of these, and stays with the last.
    Say(&'static [&'static str]),
    /// It is something else than Linux.
    OtherSystem,
    Refuse,
    /// It starts them, and then nothing comes.
    KeepSilent,
    /// It prints this line all the time, whether someone asks or not.
    Babble(&'static str),
    /// It has no shell that could run them.
    EndAtOnce,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            host_key: key(1),
            methods: vec![MethodKind::Password, MethodKind::PublicKey],
            questions: vec![Round {
                says: "Look at your\x1b[31m phone.",
                ..Round::asking(
                    vec![("Password: ", false), ("One-time code: ", true)],
                    vec![PASSWORD, CODE],
                )
            }],
            refuses_passwords: false,
            old_rsa: false,
            hangs_up: false,
            tries: 10,
            window: 2 * 1024 * 1024,
            authorized: vec![key(2).public_key().clone()],
            slow: None,
            second_factor: false,
            single_try: false,
            refuses: None,
            banner: None,
            delay: Duration::ZERO,
            channels: 10,
            channel_delay: Duration::ZERO,
            silent_for: Duration::ZERO,
            pace: None,
            commands: Commands::Refuse,
        }
    }
}

/// What the server saw, for a test to check.
#[derive(Default)]
pub struct Seen {
    pub steps: Vec<Step>,
    /// Each password it was given, right or wrong.
    pub passwords: Vec<String>,
    /// The answers to each round of questions.
    pub answers: Vec<Vec<String>>,
    /// How each key that was offered would sign.
    pub offered: Vec<String>,
    /// What was typed into each shell, in the order the shells opened.
    pub shells: Vec<String>,
    /// Each size a terminal had, the first one included.
    pub sizes: Vec<(u32, u32)>,
    /// The same in pixels.
    pub pixels: Vec<(u32, u32)>,
    pub terminals: Vec<String>,
    /// Each command it was asked to run.
    pub commands: Vec<String>,
    /// How often each of them was asked for numbers.
    pub asked: Vec<usize>,
}

/// What is between a client and the server.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cable {
    Fine,
    Cut,
    /// Nothing gets through, and neither side is told.
    Silent,
}

pub struct Server {
    /// Where clients connect. It leads through a cable that can be cut.
    pub address: SocketAddr,
    pub seen: Arc<Mutex<Seen>>,
    pub disk: SharedDisk,
    pub tunnels: SharedTunnels,
    /// How many bytes got to it over a slow line.
    arrived: Arc<AtomicU64>,
    cable: watch::Sender<Cable>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Server {
    pub fn start(options: Options) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let seen = Arc::<Mutex<Seen>>::default();
        let mut preferred = Preferred::DEFAULT;
        if options.old_rsa {
            // It also tells clients nothing about RSA.
            preferred.key = vec![options.host_key.algorithm()].into();
        }
        let mut config = server::Config::default();
        config.preferred = preferred;
        config.max_auth_attempts = options.tries;
        config.window_size = options.window;
        config.keys = vec![options.host_key.clone()];
        config.methods = MethodSet::from(options.methods.as_slice());
        // One second by default, which would only make the tests slower.
        config.auth_rejection_time = Duration::from_millis(5);
        config.auth_rejection_time_initial = Some(Duration::ZERO);
        config.nodelay = true;
        let config = Arc::new(config);
        let (pace, silent_for) = (options.pace, options.silent_for);
        let (cable, state) = watch::channel(Cable::Fine);
        let disk = SharedDisk::default();
        let tunnels = SharedTunnels::default();
        let mut acceptor = Acceptor {
            options: Arc::new(options),
            seen: seen.clone(),
            disk: disk.clone(),
            tunnels: tunnels.clone(),
        };
        let bound = std::thread::scope(|scope| {
            // A test may already be inside a runtime of its own.
            scope.spawn(|| runtime.block_on(bind_two(pace.is_some()))).join().unwrap()
        });
        let ((outside, address), (inside, server_address)) = bound;
        let arrived = Arc::<AtomicU64>::default();
        let counter = arrived.clone();
        runtime.spawn(async move { acceptor.run_on_socket(config, &inside).await });
        runtime.spawn(async move {
            while let Ok((client, _)) = outside.accept().await {
                let mut state = state.clone();
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut client = client;
                    tokio::time::sleep(silent_for).await;
                    let mut server = TcpStream::connect(server_address).await.unwrap();
                    let carry = async {
                        let Some(pace) = pace else {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                            return;
                        };
                        let (from_client, mut to_client) = client.split();
                        let (mut from_server, to_server) = server.split();
                        let _ = tokio::try_join!(
                            crawl(from_client, to_server, pace, &counter),
                            tokio::io::copy(&mut from_server, &mut to_client),
                        );
                    };
                    tokio::select! {
                        () = carry => {}
                        _ = state.wait_for(|cable| *cable != Cable::Fine) => {}
                    }
                    let _ = state.wait_for(|cable| *cable != Cable::Silent).await;
                });
            }
        });
        Self { address, seen, disk, tunnels, arrived, cable, runtime: Some(runtime) }
    }

    /// Breaks every connection without a word. New ones work again.
    pub fn cut(&self) {
        self.cable.send(Cable::Cut).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        self.cable.send(Cable::Fine).unwrap();
    }

    /// Lets nothing through any more, without a word to anyone.
    pub fn silence(&self) {
        self.cable.send(Cable::Silent).unwrap();
    }

    pub fn arrived(&self) -> u64 {
        self.arrived.load(Ordering::Relaxed)
    }

    pub fn shells(&self) -> Vec<String> {
        self.seen.lock().unwrap().shells.clone()
    }

    pub fn sizes(&self) -> Vec<(u32, u32)> {
        self.seen.lock().unwrap().sizes.clone()
    }

    pub fn passwords(&self) -> Vec<String> {
        self.seen.lock().unwrap().passwords.clone()
    }

    pub fn answers(&self) -> Vec<Vec<String>> {
        self.seen.lock().unwrap().answers.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Also allowed inside another runtime, unlike waiting for it.
        self.runtime.take().unwrap().shutdown_background();
    }
}

/// Passes on only so many bytes a second, and counts them.
async fn crawl(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    pace: u32,
    arrived: &AtomicU64,
) -> std::io::Result<()> {
    let mut part = vec![0; 20_000];
    let mut due = Instant::now();
    loop {
        let count = from.read(&mut part).await?;
        if count == 0 {
            return Ok(());
        }
        to.write_all(&part[..count]).await?;
        arrived.fetch_add(count as u64, Ordering::Relaxed);
        // It catches up when a timer was late, but not after a break.
        let earliest = Instant::now() - Duration::from_millis(50);
        due = due.max(earliest) + Duration::from_secs(1) * count as u32 / pace;
        tokio::time::sleep_until(due).await;
    }
}

/// How much a slow line holds. The system would keep megabytes otherwise, and
/// whatever comes later would wait behind them.
const ON_THE_LINE: u32 = 64 * 1024;

/// Listens for clients, and for what comes out of the cable.
async fn bind_two(is_slow: bool) -> ((TcpListener, SocketAddr), (TcpListener, SocketAddr)) {
    let bind = |is_slow| {
        let socket = TcpSocket::new_v4().unwrap();
        if is_slow {
            // Each connection gets it from here.
            socket.set_recv_buffer_size(ON_THE_LINE).unwrap();
        }
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let listener = socket.listen(1024).unwrap();
        let address = listener.local_addr().unwrap();
        (listener, address)
    };
    (bind(is_slow), bind(false))
}

struct Acceptor {
    options: Arc<Options>,
    seen: Arc<Mutex<Seen>>,
    disk: SharedDisk,
    tunnels: SharedTunnels,
}

impl server::Server for Acceptor {
    type Handler = Connection;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Connection {
        Connection {
            options: self.options.clone(),
            seen: self.seen.clone(),
            disk: self.disk.clone(),
            tunnels: self.tunnels.clone(),
            password_was_right: false,
            round: 0,
            shells: HashMap::new(),
            opened: HashMap::new(),
            commands: HashMap::new(),
            flood: None,
        }
    }
}

struct Connection {
    options: Arc<Options>,
    seen: Arc<Mutex<Seen>>,
    disk: SharedDisk,
    tunnels: SharedTunnels,
    password_was_right: bool,
    /// Which questions come next.
    round: usize,
    /// Which entry of [`Seen::shells`] belongs to a channel.
    shells: HashMap<ChannelId, usize>,
    /// Channels nobody has asked anything of yet.
    opened: HashMap<ChannelId, Channel<Msg>>,
    /// Which entry of [`Seen::commands`] belongs to a channel.
    commands: HashMap<ChannelId, usize>,
    /// Ends the flood that is going on.
    flood: Option<oneshot::Sender<()>>,
}

impl Connection {
    async fn take_time_for(&self, step: Step) {
        self.seen.lock().unwrap().steps.push(step);
        if let Some((slow, takes)) = self.options.slow
            && slow == step
        {
            tokio::time::sleep(takes).await;
        }
    }

    /// Like OpenSSH, it lets people try again.
    fn accept_if(&self, condition: bool) -> Auth {
        if condition {
            return Auth::Accept;
        }
        let mut methods = MethodSet::from(self.options.methods.as_slice());
        if self.options.single_try {
            methods.remove(MethodKind::Password);
        }
        Auth::Reject { proceed_with_methods: Some(methods), partial_success: false }
    }

    fn check_key(&self, user: &str, key: &PublicKey) -> Auth {
        let mut authorized = self.options.authorized.iter();
        let known = authorized.any(|known| known.key_data() == key.key_data());
        let offered = self.options.methods.contains(&MethodKind::PublicKey);
        self.accept_if(user == USER && known && offered)
    }

    fn check_password(&mut self, user: &str, password: &str) -> Auth {
        self.seen.lock().unwrap().passwords.push(password.to_owned());
        let right = password == PASSWORD && !self.options.refuses_passwords;
        self.password_was_right = user == USER && right;
        if self.password_was_right && self.options.second_factor {
            let next = MethodSet::from([MethodKind::KeyboardInteractive].as_slice());
            return Auth::Reject { proceed_with_methods: Some(next), partial_success: true };
        }
        self.accept_if(self.password_was_right)
    }
}

impl Connection {
    fn end_command(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        self.commands.remove(&channel);
        session.close(channel)
    }

    /// Sends the numbers of a server that has been busy half of the time and has
    /// sent 1000 bytes a second, in pieces that mean nothing on their own.
    fn answer(
        &mut self,
        channel: ChannelId,
        command: usize,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        let times = {
            let asked = &mut self.seen.lock().unwrap().asked[command];
            *asked += 1;
            *asked
        };
        if self.options.commands == Commands::Answer
            && self.seen.lock().unwrap().commands[command] == "sh -s"
        {
            return Ok(());
        }
        let is_last = match self.options.commands {
            Commands::Answer => false,
            Commands::AnswerTimes(most) => times > most,
            Commands::Say(answers) => {
                return session.data(channel, answers[times.min(answers.len()) - 1]);
            }
            _ => return Ok(()),
        };
        if is_last {
            return self.end_command(channel, session);
        }
        let (ticks, bytes) = (times * 50, times * 1000);
        session.data(channel, format!("M|{ticks} 0 0 {ticks} 0 0 0 0 0 0|8000 60"))?;
        session.data(channel, format!("00|250 1000|{bytes}|{times}.0"))?;
        session.data(channel, "0\n")
    }
}

impl server::Handler for Connection {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<Auth, Self::Error> {
        self.take_time_for(Step::Visit).await;
        if self.options.hangs_up { Err(russh::Error::Disconnect) } else { Ok(Auth::reject()) }
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let answer = self.check_password(user, password);
        self.take_time_for(Step::Password).await;
        Ok(answer)
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.seen.lock().unwrap().offered.push(offer.algorithm.to_string());
        self.take_time_for(Step::Key).await;
        if self.options.old_rsa && offer.algorithm.as_str() != "ssh-rsa" {
            return Ok(self.accept_if(false));
        }
        Ok(self.check_key(user, offer.public_key))
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        self.take_time_for(Step::Signature).await;
        Ok(self.check_key(user, key.public_key))
    }

    /// Asks for the code after a password, or else whatever a test wants.
    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let rounds = if self.password_was_right {
            vec![Round { says: self.options.questions[0].says, ..Round::code() }]
        } else {
            self.options.questions.clone()
        };
        if let Some(answers) = response {
            let round = &rounds[self.round];
            let answers: Vec<_> =
                answers.map(|answer| String::from_utf8_lossy(&answer).into_owned()).collect();
            let right = user == USER && answers == round.answers;
            self.seen.lock().unwrap().answers.push(answers);
            self.take_time_for(Step::Answers).await;
            self.round += 1;
            if !right || self.round == rounds.len() {
                return Ok(self.accept_if(right));
            }
        } else {
            self.take_time_for(Step::Questions).await;
            self.round = 0;
            if rounds.is_empty() {
                return Ok(self.accept_if(false));
            }
        }
        let Round { says, prompts, .. } = &rounds[self.round];
        let prompts: Vec<_> = prompts.iter().map(|(text, echo)| ((*text).into(), *echo)).collect();
        Ok(Auth::Partial {
            name: "Sign in".into(),
            instructions: (*says).into(),
            prompts: prompts.into(),
        })
    }

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        Ok(self.options.banner.map(str::to_owned))
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        tokio::time::sleep(self.options.delay).await;
        let count = self.shells.len() + self.opened.len() + self.commands.len();
        if count >= self.options.channels {
            reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        }
        self.opened.insert(channel.id(), channel);
        let delay =
            if self.shells.is_empty() { Duration::ZERO } else { self.options.channel_delay };
        if delay.is_zero() {
            reply.accept().await;
            return Ok(());
        }
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            reply.accept().await;
        });
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.opened.remove(&channel);
        self.commands.remove(&channel);
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let to = (host.to_owned(), port);
        tokio::spawn(tunnels::connect(self.tunnels.clone(), channel, to, reply));
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let at = (address.to_owned(), *port);
        Ok(tunnels::listen(&self.tunnels, session.handle(), at).await)
    }

    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _: &mut Session,
    ) -> Result<bool, Self::Error> {
        Ok(tunnels::stop_listening(&self.tunnels, address, port))
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let number = {
            let mut seen = self.seen.lock().unwrap();
            seen.commands.push(String::from_utf8_lossy(command).into_owned());
            seen.asked.push(0);
            seen.commands.len() - 1
        };
        if self.options.commands == Commands::Refuse {
            // A client may already have sent what it has for the command.
            tokio::time::sleep(Duration::from_millis(50)).await;
            return session.channel_failure(channel);
        }
        let opened = self.opened.remove(&channel);
        self.commands.insert(channel, number);
        session.channel_success(channel)?;
        match self.options.commands {
            Commands::OtherSystem => {
                session.data(channel, "N|FreeBSD\n")?;
                self.end_command(channel, session)
            }
            Commands::EndAtOnce => {
                session.data(channel, "This account is not for you.\n")?;
                self.end_command(channel, session)
            }
            Commands::KeepSilent => Ok(()),
            _ if command == b"sh -s" => Ok(()),
            Commands::Babble(line) => {
                let lines = line.repeat(10_000);
                let channel = opened.unwrap();
                tokio::spawn(
                    async move { while channel.data_bytes(lines.clone()).await.is_ok() {} },
                );
                Ok(())
            }
            _ => session.data(channel, "Welcome!\nO|Linux 6.1.0-test\n"),
        }
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Like OpenSSH, it keeps a channel it refused this until that is closed.
        let offered = name == "sftp" && self.disk.lock().unwrap().offers_files;
        let opened = if offered { self.opened.remove(&channel) } else { None };
        let Some(opened) = opened else { return session.channel_failure(channel) };
        session.channel_success(channel)?;
        russh_sftp::server::run(opened.into_stream(), Files::new(self.disk.clone())).await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        terminal: &str,
        columns: u32,
        lines: u32,
        width: u32,
        height: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.options.refuses == Some(Part::Terminal) {
            return session.channel_failure(channel);
        }
        let mut seen = self.seen.lock().unwrap();
        seen.terminals.push(terminal.to_owned());
        seen.sizes.push((columns, lines));
        seen.pixels.push((width, height));
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.options.refuses == Some(Part::Shell) {
            return session.channel_failure(channel);
        }
        let number = {
            let mut seen = self.seen.lock().unwrap();
            seen.shells.push(String::new());
            seen.shells.len()
        };
        self.opened.remove(&channel);
        self.shells.insert(channel, number - 1);
        session.channel_success(channel)?;
        session.data(channel, format!("shell {number}\r\n$ "))
    }

    /// Repeats what is typed, and knows a few commands. A key ends a flood.
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(command) = self.commands.get(&channel) {
            return self.answer(channel, *command, session);
        }
        let Some(shell) = self.shells.get(&channel) else { return Ok(()) };
        let line = {
            let mut seen = self.seen.lock().unwrap();
            seen.shells[*shell].push_str(&String::from_utf8_lossy(data));
            let typed = seen.shells[*shell].strip_suffix('\r').unwrap_or_default();
            typed.rsplit('\r').next().unwrap_or_default().to_owned()
        };
        if let Some(flood) = self.flood.take() {
            let _ = flood.send(());
            return Ok(());
        }
        session.data(channel, data.to_vec())?;
        match line.as_str() {
            "exit" => {
                session.exit_status_request(channel, 7)?;
                session.eof(channel)?;
                session.close(channel)
            }
            // As if this went on to another computer.
            "knock" => {
                let handle = session.handle();
                tokio::spawn(async move {
                    let opened = tunnels::knock(handle.clone()).await;
                    handle.data(channel, format!("\r\nopened {opened:?}\r\n")).await
                });
                Ok(())
            }
            "leave" => session.data(channel, "\x1b]7;file://other/srv\x07I am there".to_owned()),
            "flood" => {
                let handle = session.handle();
                let (stop, stopped) = oneshot::channel();
                self.flood = Some(stop);
                tokio::spawn(flood(handle, channel, stopped));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn window_change_request(
        &mut self,
        _: ChannelId,
        columns: u32,
        lines: u32,
        width: u32,
        height: u32,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let mut seen = self.seen.lock().unwrap();
        seen.sizes.push((columns, lines));
        seen.pixels.push((width, height));
        Ok(())
    }
}

/// Prints numbered lines until it is stopped, and then how many there were.
async fn flood(handle: server::Handle, channel: ChannelId, mut stop: oneshot::Receiver<()>) {
    let mut count = 0;
    while count < FLOOD || stop.try_recv().is_err() {
        let lines = (count..count + 2_500).map(|line| format!("line {line}\r\n"));
        if handle.data(channel, lines.collect::<String>()).await.is_err() {
            return;
        }
        count += 2_500;
    }
    let _ = handle.data(channel, format!("{count} lines in all\r\n")).await;
}
