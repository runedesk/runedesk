//! One SSH session, from the first packet to the goodbye.

mod beside;
mod files;
mod folder;
mod forward;
mod handler;
mod host_key;
mod metrics;
mod route;
mod security_key;
mod sftp;
mod sign_in;
mod stream;
mod transfer;
mod tunnel;
mod usage;

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use futures_util::future::join5;
use russh::client::{self, Handle, Msg};
use russh::{Channel, ChannelMsg, Disconnect, Pty};
use tokio::net::{TcpStream, lookup_host};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::yield_now;
use tokio::time::{Instant, sleep_until, timeout};

use crate::attempt::{ANSWERS_WAITING, Attempt, Outcome, Report, Stop, announce};
use crate::dial::{self, dial};
use crate::librarian::Desk;
use crate::platform::security_key::Sign;
use crate::runtime::{Connect, Input, Progress};
use crate::terminal::{GridSize, SharedTerminal, input};
use crate::working_directory;
use crate::workspace::Question;
use folder::Destination;
use forward::Routes;
use handler::{Handler, HostKeyCheck};
pub use host_key::KnownHostsFile;
use host_key::{Verdict, judge};
use route::JumpHost;
pub use route::{Relay, Route};
use sftp::Sftp;
use stream::{Line, Reader, Writer};

/// How long the server may take to get to a shell or to its files.
const READY_WITHIN: Duration = Duration::from_secs(12);
/// An open session asks this often whether the server is still there, and gives
/// up after three questions without an answer.
const KEEPALIVE: Duration = Duration::from_secs(30);
const GOODBYE: Duration = Duration::from_secs(1);
/// How long a server may take to remove what an upload left unfinished.
const CLEANUP: Duration = Duration::from_secs(3);
/// How much output is shown at once. What arrives while the terminal is busy
/// comes as one block of up to two megabytes, and the window and the keyboard
/// should not wait for all of that.
const PIECE: usize = 32 * 1024;

/// What a session is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    /// A terminal. Files are opened beside it once someone wants to see them.
    Shell,
    /// Only files. Nothing runs on the server.
    Files,
}

/// Runs one session until it ends or its input closes.
pub async fn run(
    service: Service,
    connect: Connect,
    inbox: UnboundedReceiver<Input>,
    desk: Desk,
    sign: Sign,
    report: impl Fn(Progress) + Send + Sync + 'static,
) {
    let mut attempt = Attempt::new(connect, inbox, desk, Arc::new(report), READY_WITHIN);
    let mut route = Route::default();
    match attempt.arrive(&mut route, sign).await {
        Ok(link) => attempt.stay(service, &mut route, link).await,
        Err(stop) => route.stopped(&attempt, stop).await,
    }
    route.goodbye().await;
}

/// A verified connection.
struct Link {
    handle: Handle<Handler>,
    line: Line,
    /// Why the server or the network ended it, once it has.
    ended: handler::Ended,
    /// Resolves once it has ended.
    over: oneshot::Receiver<()>,
    /// Where what people do on the server's side of a forward goes.
    routes: Routes,
    /// Has a security key sign something.
    sign: Sign,
}

impl Link {
    /// Why the connection broke.
    async fn lost(&mut self) -> String {
        if let Some(reason) = self.ended.lock().clone() {
            return reason;
        }
        // The reason is known once the session behind the handle is over.
        let result = timeout(GOODBYE, &mut self.handle).await;
        // The handle must not be asked again.
        let mut ended = self.ended.lock();
        let reason = ended.get_or_insert_with(|| match result {
            Ok(Err(error)) => describe(&error),
            _ => "The connection was closed.".to_owned(),
        });
        reason.clone()
    }

    async fn goodbye(mut self) {
        // Nothing is left to do if the server is already gone.
        let _ = self.handle.disconnect(Disconnect::ByApplication, "", "").await;
        let _ = timeout(GOODBYE, self.line.finished()).await;
    }
}

/// A shell, the size it was opened with, and what to type into it first.
struct Shell {
    channel: Channel<Msg>,
    room: Room,
    cd: Option<String>,
    startup: Option<Vec<u8>>,
}

/// How a session that was open is over.
enum End {
    /// The tab closed first.
    Closed,
    Finished,
    Lost,
}

impl Attempt {
    /// Connects to the target, through the jump hosts if there are any.
    async fn arrive(&mut self, route: &mut Route, sign: Sign) -> Outcome<Link> {
        self.travel(route, &sign).await?;
        self.reach(sign, route.last()).await
    }

    /// Serves a session until it is over, and says how it ended.
    async fn stay(&mut self, service: Service, route: &mut Route, mut link: Link) {
        let end = match service {
            Service::Shell => self.use_shell(&mut link).await,
            Service::Files => self.use_files(&mut link).await,
        };
        match end {
            Ok(End::Closed) => {}
            Ok(End::Finished) => (self.report)(Progress::Ended(None)),
            Ok(End::Lost) => {
                let reason = match route.broken(self).await {
                    Some(reason) => reason,
                    None => link.lost().await,
                };
                (self.report)(Progress::Ended(Some(reason)));
            }
            Err(stop) => route.stopped(self, stop).await,
        }
        link.goodbye().await;
    }

    /// Connects to a server straight from this computer.
    async fn dial(&mut self, host: &str, port: u16) -> Outcome<TcpStream> {
        let addresses = self.server(lookup_host((host, port))).await?;
        let addresses: Vec<_> = addresses
            .map_err(|error| Stop::Failed(format!("Could not find {host}: {error}")))?
            .collect();
        let socket = self.server(dial(addresses)).await?.map_err(|error| {
            Stop::Failed(format!("Could not reach {}: {}", self.address, dial::reason(&error)))
        })?;
        // A terminal sends single keys, which should not wait for each other.
        socket.set_nodelay(true).map_err(|error| Stop::Failed(error.to_string()))?;
        Ok(socket)
    }

    /// Connects, from here or from a jump host, and makes sure this is the right server.
    async fn reach(&mut self, sign: Sign, jump_host: Option<&JumpHost>) -> Outcome<Link> {
        let fields = &self.current().session.fields;
        let (host, port) = (fields.host.clone(), fields.port);
        let ends: (Reader, Writer) = match jump_host {
            None => {
                let (read, write) = self.dial(&host, port).await?.into_split();
                (Box::new(read), Box::new(write))
            }
            Some(jump_host) => {
                let channel = self.server(jump_host.open(&host, port)).await?;
                let stream = channel.map_err(Stop::Failed)?.into_stream();
                let (read, write) = tokio::io::split(stream);
                (Box::new(read), Box::new(write))
            }
        };
        let (stream, line) = stream::open(ends, jump_host.map(|it| it.link.line.backlog()));
        let (checks, mut to_check) = mpsc::channel(1);
        let routes = Routes::default();
        let (terminal, report) = (self.connect.terminal.clone(), self.report.clone());
        let (handler, over) = Handler::new(checks, terminal, report, routes.clone());
        let ended = handler.ended();
        let config = Arc::new(handler::config(&self.current().known_hosts, KEEPALIVE));
        let connecting = client::connect_stream(config, stream, handler);
        tokio::pin!(connecting);
        loop {
            tokio::select! {
                result = self.server(&mut connecting) => {
                    let handle = result?.map_err(|error| {
                        let reason = ended.lock().take();
                        Stop::Failed(reason.unwrap_or_else(|| match error {
                            // What anything else does with a visitor that speaks SSH.
                            russh::Error::Disconnect | russh::Error::HUP => format!(
                                "{} hung up at once. It may not be an SSH server.",
                                self.address
                            ),
                            error => describe(&error),
                        }))
                    })?;
                    return Ok(Link { handle, line, ended, over, routes, sign });
                }
                Some(check) = to_check.recv() => self.check_host_key(check).await?,
            }
        }
    }

    async fn check_host_key(&mut self, check: HostKeyCheck) -> Outcome<()> {
        let server = self.current();
        let fields = &server.session.fields;
        let verdict = judge(&server.known_hosts, &fields.host, fields.port, &check.key);
        match verdict {
            Ok(Verdict::Trusted) => {}
            Ok(Verdict::Ask(offer)) => {
                let trusted = self.ask(Question::Trust(offer), |input| match input {
                    Input::Trust(trusted) => Some(trusted),
                    _ => None,
                });
                if !trusted.await? {
                    return Err(Stop::because("You did not accept the server's key."));
                }
            }
            Err(error) => {
                let reason = format!("The server's key could not be checked: {error}");
                return Err(Stop::Failed(reason));
            }
        }
        // If the connection broke in the meantime, connecting reports it.
        let _ = check.accept.send(());
        Ok(())
    }

    async fn use_shell(&mut self, link: &mut Link) -> Outcome<End> {
        let shell = self.open_shell(link).await?;
        (self.report)(Progress::Opened);
        let printed = Notify::new();
        let terminal = self.connect.terminal.clone();
        let (typing, typed) = unbounded_channel();
        let (tools, serving) =
            Tools::beside_a_shell(link, terminal, &printed, typing, &self.report);
        let mut serving = pin!(serving);
        let end = tokio::select! {
            end = self.talk(shell, &tools, &printed, typed) => end,
            // Only once `tools` is gone.
            () = &mut serving => return Ok(End::Lost),
        };
        drop(tools);
        let _ = timeout(CLEANUP, serving).await;
        Ok(end)
    }

    async fn use_files(&mut self, link: &mut Link) -> Outcome<End> {
        self.sign_in(link).await?;
        let sftp = self.server(Sftp::open(&link.handle)).await?.map_err(Stop::Failed)?;
        (self.report)(Progress::Opened);
        let Link { handle, over, .. } = link;
        let (files, orders) = unbounded_channel();
        let mut serving = pin!(files::serve(handle, Some(sftp), orders, self.report.clone()));
        let end = loop {
            tokio::select! {
                input = self.inbox.recv() => match input {
                    // The other end is `serving`.
                    Some(Input::Files(order)) => drop(files.send(order)),
                    Some(_) => {}
                    None => break End::Closed,
                },
                _ = &mut *over => break End::Lost,
                // Only once `files` is gone.
                () = &mut serving => return Ok(End::Lost),
            }
        };
        drop(files);
        let _ = timeout(CLEANUP, serving).await;
        Ok(end)
    }

    async fn open_shell(&mut self, link: &mut Link) -> Outcome<Shell> {
        self.sign_in(link).await?;
        let failed = |error: russh::Error| Stop::Failed(describe(&error));
        let mut channel = self.server(link.handle.channel_open_session()).await?.map_err(failed)?;
        let room = Room::of(&self.connect.terminal);
        let (columns, lines) = (room.grid.columns.into(), room.grid.lines.into());
        let [width, height] = room.pixels;
        // Lets Backspace remove a whole character, not only its last byte.
        let modes = [(Pty::IUTF8, 1)];
        channel
            .request_pty(true, "xterm-256color", columns, lines, width, height, &modes)
            .await
            .map_err(failed)?;
        let terminal = self.connect.terminal.clone();
        // Some servers greet people before they answer.
        let greeting = |data: &[u8]| drop(terminal.lock().feed(data));
        if !self.server(granted(&mut channel, greeting)).await? {
            return Err(Stop::because("The server refused to open a terminal."));
        }
        channel.request_shell(true).await.map_err(failed)?;
        if !self.server(granted(&mut channel, greeting)).await? {
            return Err(Stop::because("The server refused to start a shell."));
        }
        let fields = &self.connect.target.session.fields;
        let cd = fields
            .working_directory
            .as_deref()
            .map(working_directory::go_to)
            .transpose()
            .map_err(Stop::because)?;
        let startup = fields.ssh.as_ref().and_then(|ssh| ssh.startup_command.as_deref());
        let startup = startup.map(|it| input::paste(&format!("{it}\n"), Default::default()));
        Ok(Shell { channel, room, cd, startup })
    }

    /// Passes output and input along until the session is over. `printed` hears of
    /// all output, and `typed` is what a tool types for someone.
    async fn talk(
        &mut self,
        shell: Shell,
        tools: &Tools,
        printed: &Notify,
        mut typed: UnboundedReceiver<Vec<u8>>,
    ) -> End {
        let (mut output, remote) = shell.channel.split();
        let (outgoing, mut queued) = unbounded_channel();
        let waiting = AtomicUsize::new(0);
        // Reading never waits for a write, or both sides could wait forever.
        let send = async {
            while let Some(message) = queued.recv().await {
                let sent = match message {
                    Outgoing::Bytes(bytes) => {
                        waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
                        remote.data_bytes(bytes).await
                    }
                    Outgoing::Room(Room { grid, pixels: [width, height] }) => {
                        let (columns, lines) = (grid.columns.into(), grid.lines.into());
                        remote.window_change(columns, lines, width, height).await
                    }
                };
                if sent.is_err() {
                    break;
                }
            }
            // The session is over. The other half finds out why.
            std::future::pending::<End>().await
        };
        let push = |message: Outgoing| {
            if let Outgoing::Bytes(bytes) = &message {
                waiting.fetch_add(bytes.len(), Ordering::Relaxed);
            }
            // Both ends live as long as this function.
            let _ = outgoing.send(message);
        };
        let answer = |bytes: Vec<u8>| {
            if !bytes.is_empty() && waiting.load(Ordering::Relaxed) < ANSWERS_WAITING {
                push(Outgoing::Bytes(bytes));
            }
        };
        let terminal = self.connect.terminal.clone();
        let offers_files = self.connect.target.session.fields.offers_files();
        let mut room = shell.room;
        let mut follow_size = || {
            let now = Room::of(&terminal);
            if now != room {
                room = now;
                push(Outgoing::Room(now));
            }
        };
        let receive = async {
            let mut finished = false;
            let mut unread = Bytes::new();
            let mut unfinished_update: Option<Instant> = None;
            // The pane may have changed while the shell was opening.
            follow_size();
            if let Some(cd) = shell.cd {
                // A complete command that cannot take the shell to another computer.
                terminal.lock().note_command();
                push(Outgoing::Bytes(cd.into_bytes()));
            }
            if let Some(command) = shell.startup {
                terminal.lock().note_input(&command);
                push(Outgoing::Bytes(command));
            }
            loop {
                let update_due = unfinished_update.unwrap_or(self.deadline);
                tokio::select! {
                    // Lets the other half send something between two pieces.
                    () = yield_now(), if !unread.is_empty() => {
                        let piece = unread.split_to(unread.len().min(PIECE));
                        let (answers, due) = feed(&terminal, &piece, &self.report);
                        answer(answers);
                        unfinished_update = due;
                        printed.notify_one();
                    }
                    message = output.wait(), if unread.is_empty() => match message {
                        Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                            unread = data;
                        }
                        Some(
                            ChannelMsg::ExitStatus { .. }
                            | ChannelMsg::ExitSignal { .. }
                            | ChannelMsg::Eof
                            | ChannelMsg::Close,
                        ) => finished = true,
                        Some(_) => {}
                        None => {
                            // Nobody finishes an update any more.
                            terminal.lock().end_sync();
                            return if finished { End::Finished } else { End::Lost };
                        }
                    },
                    input = self.inbox.recv() => match input {
                        Some(Input::Keys(bytes)) => {
                            terminal.lock().note_input(&bytes);
                            push(Outgoing::Bytes(bytes));
                        }
                        Some(Input::Resized) => follow_size(),
                        Some(Input::Files(_)) if !offers_files => {}
                        Some(input) => tools.pass(input),
                        None => return End::Closed,
                    },
                    Some(bytes) = typed.recv() => push(Outgoing::Bytes(bytes)),
                    () = sleep_until(update_due), if unfinished_update.is_some() => {
                        answer(terminal.lock().end_sync());
                        unfinished_update = None;
                        announce(&terminal, &self.report);
                    }
                }
            }
        };
        tokio::select! {
            end = receive => end,
            end = send => end,
        }
    }
}

/// What runs beside a shell, on channels of its own. Whatever happens there,
/// the shell goes on.
struct Tools {
    files: UnboundedSender<crate::files::Order>,
    forwards: UnboundedSender<crate::forward::Order>,
    metrics: UnboundedSender<bool>,
    usage: UnboundedSender<crate::metrics::limits::Order>,
    folder: UnboundedSender<bool>,
    /// Where the shell should go. Only the last one counts.
    destination: watch::Sender<Option<Destination>>,
}

impl Tools {
    /// Also returns the work, which ends once these are dropped.
    fn beside_a_shell<'a>(
        link: &'a Link,
        terminal: SharedTerminal,
        printed: &'a Notify,
        typing: UnboundedSender<Vec<u8>>,
        report: &Report,
    ) -> (Self, impl Future<Output = ()> + 'a) {
        let (files, file_orders) = unbounded_channel();
        let (forwards, forward_orders) = unbounded_channel();
        let (metrics, metrics_wanted) = unbounded_channel();
        let (usage, usage_orders) = unbounded_channel();
        let (folder, folder_wanted) = unbounded_channel();
        let (destination, wish) = watch::channel(None);
        let Link { handle, line, routes, .. } = link;
        let report = || report.clone();
        let work = join5(
            files::serve(handle, None, file_orders, report()),
            forward::serve(handle, routes.clone(), line.backlog(), forward_orders, report()),
            metrics::serve(handle, metrics_wanted, report()),
            usage::serve(handle, usage_orders, report()),
            folder::serve(
                handle,
                folder_wanted,
                folder::Shell { terminal, printed, typing, wish },
                report(),
            ),
        );
        (Self { files, forwards, metrics, usage, folder, destination }, work.map(drop))
    }

    /// The other ends live as long as the session.
    fn pass(&self, input: Input) {
        match input {
            Input::Files(order) => drop(self.files.send(order)),
            Input::Forward(order) => drop(self.forwards.send(order)),
            Input::Usage(order) => drop(self.usage.send(order)),
            Input::Metrics(wanted) => drop(self.metrics.send(wanted)),
            Input::Follow(wanted) => drop(self.folder.send(wanted)),
            Input::BringShell(ticket, folder) => {
                self.destination.send_replace(Some(Destination { ticket, folder }));
            }
            Input::Keys(_) | Input::Resized | Input::Trust(_) | Input::Secret(_) => {}
            Input::Desktop(_) => {}
        }
    }
}

enum Outgoing {
    Bytes(Vec<u8>),
    Room(Room),
}

/// The size of a terminal. Programs that show pictures need it in pixels too.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Room {
    grid: GridSize,
    pixels: [u32; 2],
}

impl Room {
    fn of(terminal: &SharedTerminal) -> Self {
        let terminal = terminal.lock();
        Self { grid: terminal.size(), pixels: terminal.pixels() }
    }
}

/// Shows output. Returns what the terminal answers, and when an update that a
/// program has not finished yet must be shown anyway.
fn feed(terminal: &SharedTerminal, data: &[u8], report: &Report) -> (Vec<u8>, Option<Instant>) {
    let (answers, due) = {
        let mut terminal = terminal.lock();
        (terminal.feed(data), terminal.sync_deadline())
    };
    announce(terminal, report);
    (answers, due.map(Instant::from_std))
}

/// Shows something the server says before there is a shell.
fn say(terminal: &SharedTerminal, report: &Report, text: &str) {
    if !text.trim().is_empty() {
        terminal.lock().print(text.trim_end());
        announce(terminal, report);
    }
}

/// Waits for the server's answer to a request. Output can come before it.
async fn granted(channel: &mut Channel<Msg>, mut output: impl FnMut(&[u8])) -> bool {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return true,
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                output(&data);
            }
            Some(ChannelMsg::Failure | ChannelMsg::Close) | None => return false,
            Some(_) => {}
        }
    }
}

/// A failure in words that say what to do about it, where that is known.
fn describe(error: &russh::Error) -> String {
    use russh::Error;
    match error {
        Error::IO(error) => format!("The connection was lost: {}", dial::reason(error)),
        Error::KeepaliveTimeout | Error::InactivityTimeout => {
            "The server stopped answering.".to_owned()
        }
        Error::Disconnect | Error::HUP | Error::SendError | Error::RecvError => {
            "The server closed the connection.".to_owned()
        }
        Error::NoCommonAlgo { kind, theirs, .. } => {
            let offered = theirs.join(", ");
            format!(
                "The server only offers methods RuneDesk does not support ({kind:?}: {offered})."
            )
        }
        // The library hangs up when the server has no way left.
        Error::NoAuthMethod => {
            "The server refused the sign-in and does not allow another try.".to_owned()
        }
        Error::Version => "Something other than an SSH server answered.".to_owned(),
        error => format!("The SSH connection failed: {error}"),
    }
}
