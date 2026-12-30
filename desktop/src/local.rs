//! A terminal on this computer. Its shell runs behind a pseudo terminal, and a thread of
//! its own passes on what goes in and out.

mod pictures;
mod usage;

pub use usage::LocalPaths;

use std::io::{self, ErrorKind, Read, Write};
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, EventedPty, EventedReadWrite, Options, Pty};
use polling::{Event, Events, PollMode, Poller};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;

use crate::attempt::{ANSWERS_WAITING, Report, announce};
use crate::files::{Answer, Order, RemotePath, Ticket, Work};
use crate::platform::shell;
use crate::runtime::{Connect, Input, Progress};
use crate::terminal::{GridSize, SharedTerminal};
use crate::working_directory;

/// How much output is shown at once, so the window and the keyboard never wait long.
const PIECE: usize = 32 * 1024;
/// The last output can come a little after the shell is gone. This is how long nothing
/// has to come until that was all, and the longest that anybody waits for it.
const QUIET: Duration = Duration::from_millis(100);
const LAST_WORDS: Duration = Duration::from_secs(1);

pub struct Computer {
    paths: Arc<LocalPaths>,
    usage: OnceLock<usage::Shared>,
}

impl Computer {
    pub fn new(paths: LocalPaths) -> Arc<Self> {
        Arc::new(Self { paths: Arc::new(paths), usage: OnceLock::new() })
    }
}

/// Runs one shell until it ends or its input closes.
pub async fn run(
    connect: Connect,
    mut inbox: UnboundedReceiver<Input>,
    computer: Arc<Computer>,
    report: impl Fn(Progress) + Send + Sync + 'static,
) {
    let poller = match Poller::new() {
        Ok(poller) => Arc::new(poller),
        Err(error) => return report(Progress::Failed(error.to_string())),
    };
    let (sender, orders) = mpsc::channel();
    let to_shell = ToShell { sender: Some(sender), poller: poller.clone() };
    let (alive, mut over) = oneshot::channel::<()>();
    let report: Report = Arc::new(report);
    let output = report.clone();
    let home = computer.paths.home.clone();
    let worker = thread::spawn(move || {
        let _alive = alive;
        serve(connect, &poller, &orders, output, home.as_deref())
    });
    let (metrics, wanted) = tokio::sync::mpsc::unbounded_channel();
    let (usage, requests) = tokio::sync::mpsc::unbounded_channel();
    let relay = async {
        while let Some(input) = inbox.recv().await {
            match input {
                Input::Metrics(start) => metrics.send(start).unwrap(),
                Input::Usage(order) => usage.send(order).unwrap(),
                input => to_shell.send(input),
            }
        }
    };
    tokio::select! {
        // The thread ends the shell, and nobody has to wait for that.
        () = relay => return,
        () = crate::metrics::local::serve(wanted, report.clone()) => return,
        () = usage::serve(&computer, requests, report.clone()) => return,
        _ = &mut over => {}
    }
    match worker.join() {
        Ok(Some(end)) => report(end),
        Ok(None) => {}
        Err(panic) => resume_unwind(panic),
    }
}

/// Wakes the thread for everything it is sent, and once nothing more will come.
struct ToShell {
    sender: Option<mpsc::Sender<Input>>,
    poller: Arc<Poller>,
}

impl ToShell {
    fn send(&self, input: Input) {
        if let Some(sender) = &self.sender {
            // A shell that just ended has already reported it.
            let _ = sender.send(input);
        }
        self.wake();
    }

    fn wake(&self) {
        // It fails only if the system is out of resources. The next one tries again.
        let _ = self.poller.notify();
    }
}

impl Drop for ToShell {
    fn drop(&mut self) {
        self.sender = None;
        self.wake();
    }
}

fn start_in(chosen: Option<&str>, home: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(name) = chosen else { return Ok(home.map(Path::to_owned)) };
    let folder = working_directory::in_home(name, home)?;
    // On Unix the terminal library ignores a failed change of folder.
    let check = if cfg!(unix) { folder.join(".") } else { folder.clone() };
    match check.metadata() {
        Ok(info) if info.is_dir() => Ok(Some(folder)),
        Ok(_) => Err("That is not a folder.".to_owned()),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Err("The folder does not exist.".to_owned())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn serve(
    connect: Connect,
    poller: &Arc<Poller>,
    orders: &mpsc::Receiver<Input>,
    report: Report,
    home: Option<&Path>,
) -> Option<Progress> {
    let Connect { target, terminal, .. } = connect;
    let program = target.session.fields.program.as_deref();
    let chosen = target.session.fields.working_directory.as_deref();
    let failed = |reason: String| {
        let program = program.unwrap_or(shell::USUAL);
        let place = chosen.map(|name| format!(" in “{name}”")).unwrap_or_default();
        Some(Progress::Failed(format!("Could not start {program}{place}: {reason}")))
    };
    let sizes = sizes_of(&terminal);
    let start = match start_in(chosen, home) {
        Ok(folder) => folder,
        Err(reason) => return failed(reason),
    };
    let options = Options {
        shell: shell::command(program),
        working_directory: start.clone(),
        env: shell::environment(),
        ..Options::default()
    };
    let pty = match tty::new(&options, window_size(sizes), 0) {
        Ok(pty) => pty,
        Err(error) => return failed(error.to_string()),
    };
    report(Progress::Opened);
    let places = pictures::Places { shell: id(&pty), start, home: home.map(Path::to_owned) };
    let mut shell = Shell { pty, terminal, report, sizes, unread: Vec::new(), places };
    match shell.run(poller, orders) {
        Ok(End::Closed) => None,
        Ok(End::Finished) => Some(Progress::Ended(None)),
        Err(error) => Some(Progress::Ended(Some(error.to_string()))),
    }
}

/// Of the grid, and of one cell in pixels.
fn sizes_of(terminal: &SharedTerminal) -> (GridSize, (u16, u16)) {
    let terminal = terminal.lock();
    (terminal.size(), terminal.cell())
}

fn window_size((grid, cell): (GridSize, (u16, u16))) -> WindowSize {
    let GridSize { columns, lines } = grid;
    WindowSize { num_lines: lines, num_cols: columns, cell_width: cell.0, cell_height: cell.1 }
}

/// The process of the shell.
fn id(pty: &Pty) -> Option<u32> {
    #[cfg(windows)]
    let id = pty.child_watcher().pid().map(std::num::NonZeroU32::get);
    #[cfg(not(windows))]
    let id = Some(pty.child().id());
    id
}

enum End {
    /// The tab closed first.
    Closed,
    Finished,
}

struct Shell {
    pty: Pty,
    terminal: SharedTerminal,
    report: Report,
    /// Of the grid and of one cell.
    sizes: (GridSize, (u16, u16)),
    /// What was typed and the shell has not taken yet.
    unread: Vec<u8>,
    places: pictures::Places,
}

impl Shell {
    fn run(&mut self, poller: &Arc<Poller>, orders: &mpsc::Receiver<Input>) -> io::Result<End> {
        let interest = Event::readable(0);
        // SAFETY: they stay open until after `deregister`, because `self` owns them.
        unsafe { self.pty.register(poller, interest, PollMode::Level)? };
        let end = self.talk(poller, orders, interest);
        self.pty.deregister(poller)?;
        end
    }

    fn talk(
        &mut self,
        poller: &Arc<Poller>,
        orders: &mpsc::Receiver<Input>,
        mut interest: Event,
    ) -> io::Result<End> {
        let mut events = Events::new();
        let mut has_more = false;
        loop {
            // An update of the screen that a program does not finish is shown anyway.
            let due = self.terminal.lock().sync_deadline();
            let pause = match has_more {
                true => Some(Duration::ZERO),
                false => due.map(|due| due.saturating_duration_since(Instant::now())),
            };
            wait(poller, &mut events, pause)?;
            if self.pty.next_child_event().is_some() {
                self.last_words(poller, &mut events)?;
                return Ok(End::Finished);
            }
            loop {
                match orders.try_recv() {
                    Ok(input) => self.obey(input),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(End::Closed),
                }
            }
            match self.show() {
                Ok(more) => has_more = more,
                Err(error) if has_hung_up(&error) => return Ok(End::Finished),
                Err(error) => return Err(error),
            }
            if due.is_some_and(|due| due <= Instant::now()) {
                let answers = self.terminal.lock().end_sync();
                self.answer(&answers);
                announce(&self.terminal, &self.report);
            }
            match self.type_in() {
                Err(error) if has_hung_up(&error) => return Ok(End::Finished),
                typed => typed?,
            }
            if interest.writable == self.unread.is_empty() {
                interest.writable = !self.unread.is_empty();
                self.pty.reregister(poller, interest, PollMode::Level)?;
            }
        }
    }

    fn obey(&mut self, input: Input) {
        match input {
            Input::Keys(bytes) => {
                self.terminal.lock().note_input(&bytes);
                self.unread.extend(bytes);
            }
            Input::Resized => {
                let sizes = sizes_of(&self.terminal);
                if sizes != self.sizes {
                    self.sizes = sizes;
                    self.pty.on_resize(window_size(sizes));
                }
            }
            Input::Files(Order::Start(ticket, Work::Look { path, or, folder })) => {
                self.look(ticket, path, or, folder);
            }
            // There is no server that could ask or offer anything.
            _ => {}
        }
    }

    /// Reads a picture. The shell does not wait for a slow drive.
    fn look(&self, ticket: Ticket, path: String, or: Vec<String>, folder: Option<RemotePath>) {
        let (places, report) = (self.places.clone(), self.report.clone());
        thread::spawn(move || {
            let answer =
                places.read(&path, &or, folder).map_or_else(Answer::Failed, Answer::Picture);
            report(Progress::Files(ticket, answer));
        });
    }

    /// Shows one piece of output. Returns whether there may be more.
    fn show(&mut self) -> io::Result<bool> {
        let mut piece = [0; PIECE];
        let read = match self.pty.reader().read(&mut piece) {
            Err(error) if is_not_now(&error) => 0,
            read => read?,
        };
        if read == 0 {
            return Ok(false);
        }
        let answers = self.terminal.lock().feed(&piece[..read]);
        self.answer(&answers);
        announce(&self.terminal, &self.report);
        Ok(true)
    }

    /// Something the terminal says by itself, because a program asked.
    fn answer(&mut self, answers: &[u8]) {
        if self.unread.len() < ANSWERS_WAITING {
            self.unread.extend(answers);
        }
    }

    /// Gives the shell as much of what was typed as it takes now.
    fn type_in(&mut self) -> io::Result<()> {
        while !self.unread.is_empty() {
            match self.pty.writer().write(&self.unread) {
                Ok(0) => break,
                Ok(taken) => drop(self.unread.drain(..taken)),
                Err(error) if is_not_now(&error) => break,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Shows what is still on its way from a shell that is gone.
    fn last_words(&mut self, poller: &Poller, events: &mut Events) -> io::Result<()> {
        let end = Instant::now() + LAST_WORDS;
        let mut quiet = Instant::now() + QUIET;
        while Instant::now() < quiet.min(end) {
            match self.show() {
                Ok(true) => quiet = Instant::now() + QUIET,
                Ok(false) => {
                    let pause = quiet.min(end).saturating_duration_since(Instant::now());
                    wait(poller, events, Some(pause))?;
                }
                Err(error) if has_hung_up(&error) => break,
                Err(error) => return Err(error),
            }
        }
        // Nobody finishes an update any more.
        self.terminal.lock().end_sync();
        announce(&self.terminal, &self.report);
        Ok(())
    }
}

fn wait(poller: &Poller, events: &mut Events, pause: Option<Duration>) -> io::Result<()> {
    events.clear();
    match poller.wait(events, pause) {
        Err(error) if error.kind() != ErrorKind::Interrupted => Err(error),
        _ => Ok(()),
    }
}

fn is_not_now(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}

/// Linux answers with EIO once no program has the terminal open any more.
fn has_hung_up(error: &io::Error) -> bool {
    const EIO: i32 = 5;
    cfg!(unix) && error.raw_os_error() == Some(EIO)
}
