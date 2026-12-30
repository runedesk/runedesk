//! The window: which screen is in front, and what each click and key leads to.
//!
//! Screens never change anything themselves. They push an [`Action`], and the
//! app carries the actions out once the pass is drawn.

mod desktop;
mod drawer;
mod editor;
mod files;
mod folders;
mod fonts;
mod forwards;
mod grid;
mod hosts;
mod icons;
mod keys;
mod locked;
mod logins;
mod naming;
mod palette;
mod pane;
mod passkey;
mod phone;
mod picture;
mod prompt;
mod rows;
mod secret_field;
mod sessions;
mod settings;
mod sidebar;
mod startup;
mod statistics;
mod strip;
mod terminal;
pub mod theme;
mod updates;
mod widgets;
mod windows;

pub use windows::App;
use windows::viewport;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Instant;

use egui::{Context, Popup, Ui, ViewportCommand, ViewportId};
use fastframe_ui::{
    AlertDialog, AlertDialogAction, Notification, NotificationId, NotificationPlacement,
    NotificationSettings, Notifications,
};
use jiff::tz::TimeZone;

use crate::identity;
use crate::librarian::{Desk, Notice, Reply, Request, VaultState};
use crate::model::{
    Accent, CredentialId, Millis, Passkey, Protocol, Session, SessionFields, SessionId, Settings,
    Theme,
};
use crate::platform::files::{Answer as Chosen, Local, Pick};
use crate::platform::fonts::{FindFonts, Found};
use crate::platform::keyboard::{LockKeys, RawKey, RawKeys};
use crate::platform::security_key::{SecurityKeyError, SecurityKeys};
use crate::platform::verify::{CanVerify, Verify, VerifyError};
use crate::platform::window::{ParentWindow, raise};
use crate::probe::{Reachable, Unreachable, probe};
use crate::runtime::{Connect, Connections, Input, Mailbox, Progress, Target};
use crate::screen::{self, Clip, Screen, SharedScreen};
use crate::ssh::KnownHostsFile;
use crate::ssh_config::ConfigPreview;
use crate::store::{Backup, ImportOutcome, ImportPlan, Library};
use crate::terminal::{SharedTerminal, Terminal};
use crate::trust;
use crate::updates::{Aftermath, Job, Updates};
use crate::vault::passkey::{self as passkeys, Check};
use crate::vault::{Lock, Secret, Verified};
use crate::workspace::{
    ConnectionId, HostKeyOffer, MAX_PANES, Opened, Position, Question, Tab, TabId, TabState,
    Window, Workspace, Zoom,
};
use editor::Editor;
pub use editor::Ticket;
pub use files::Remote;
use folders::FolderDialog;
use fonts::Fonts;
use hosts::HostImport;
use keys::{Command, Place};
use locked::LockScreen;
use logins::Logins;
use palette::{Entry, Palette};
use pane::Panes;
use passkey::{Answer, PasskeyDialog, Task, Work};
use sessions::Sessions;
use settings::SettingsPage;
use sidebar::Sidebar;
use startup::Welcome;
use strip::TabName;
pub use updates::News;
use updates::{Announcement, Updating};
use widgets::count;

/// How many frames pass until the window sees the clipboard it has asked for. eframe
/// takes the wish at the end of one frame and reads at the end of the next. An empty
/// clipboard brings nothing at all.
const CLIPBOARD_FRAMES: u64 = 2;

/// Shows the messages on the right, below the tabs and the buttons under them.
/// They wait for an open menu, because they would cover it and take its clicks.
fn messages(ctx: &Context, scene: &mut Scene) {
    if Popup::is_any_open(ctx) {
        return;
    }
    let mut settings = NotificationSettings::default();
    settings.margin.y = 124.0;
    Notifications::configure(ctx, settings);
    if Notifications::show(ctx).action_clicked(update_message()) {
        let is_ready = scene.updating.is_ready();
        scene.actions.push(if is_ready { Action::RestartToUpdate } else { Action::ShowUpdate });
    }
}

/// The message about a new version. A later version takes its place.
fn update_message() -> NotificationId {
    NotificationId::new("update")
}

/// A screen that is not an open session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Sessions,
    Settings,
}

/// Everything a click or a key can lead to.
enum Action {
    /// Opens a session, or goes to its tab.
    Connect(SessionId),
    /// Opens another terminal on this computer.
    OpenLocalTerminal,
    /// Asks what to open in a new tab.
    ShowPicker,
    New(Option<Box<SessionFields>>),
    Edit(SessionId),
    CloseEditor,
    AskDelete(SessionId),
    ToggleFavorite(SessionId),
    /// Asks for the name of a folder, or whether it can go.
    AskFolder(FolderDialog),
    Copy(String),
    /// Opens the desktop at a host and port in another program.
    OpenViewer(String, u16, Option<TabId>),
    Test {
        ticket: Ticket,
        host: String,
        port: u16,
    },
    Show(Page),
    ShowWelcome,
    ShowShortcuts,
    StartEmpty,
    Focus(TabId),
    Detach(TabId, Option<egui::Pos2>),
    BringBack(Window),
    CloseTab(TabId),
    StepTab {
        window: Window,
        forward: bool,
    },
    Retry(TabId),
    /// Asks what a tab is called while it is open.
    AskTabName(TabId),
    /// An empty name gives it the usual one.
    RenameTab(TabId, String),
    /// Opens a second connection to the same server in a tab of its own.
    Duplicate(TabId),
    /// Asks which session to open beside this pane.
    Split(TabId),
    /// Opens another connection to the same session beside it.
    Repeat(TabId),
    /// Adds a saved session, or the local terminal, after this pane.
    Add(TabId, Option<SessionId>),
    /// Opens the sessions of a folder together in a new tab.
    OpenGrid(String),
    /// Inserts all panes of one tab before or after a pane in another.
    Join(TabId, TabId, Position),
    /// Moves one pane into a tab of its own in the main window.
    Separate(TabId),
    /// Closes every pane of the tab that contains this one.
    CloseGrid(TabId),
    Zoom(TabId, Zoom),
    /// Passes something on to a running connection.
    Send(ConnectionId, Input),
    /// Reads for a terminal or a remote desktop in this window.
    ReadClipboard(ConnectionId),
    StopConnecting(ConnectionId),
    Pick(Pick),
    /// Asks for the file on this computer that goes with one on a server.
    PickFor(ConnectionId, Remote),
    ReadProfile(PathBuf),
    ImportSshConfig,
    Lock,
    Unlock,
    /// Whether RuneDesk opens locked.
    LockApp(bool),
    /// Gives up the saved secrets, to get in without being verified.
    ForgetSecrets,
    /// Opens the form for a shared login, or for a new one.
    EditLogin(Option<CredentialId>),
    Reveal {
        id: CredentialId,
        ticket: u64,
    },
    /// Stops asking for verification before each reveal.
    StopVerifying,
    AddPasskey,
    /// The handle of the passkey.
    RemovePasskey(Vec<u8>),
    /// Goes on with what the passkey dialog is for, maybe with a PIN.
    AskPasskey(Option<Secret>),
    /// Verifies with the system instead of a passkey.
    VerifyBySystem,
    ClosePasskeyDialog,
    LookForUpdates,
    ShowUpdate,
    DownloadUpdate,
    /// Installs the new version, but asks first if that ends sessions.
    RestartToUpdate,
    /// Ends RuneDesk and starts the new version.
    InstallUpdate,
    Library(Request),
}

/// What a screen can see while it draws, and the actions it asks for.
struct Scene<'a> {
    library: &'a Library,
    workspace: &'a Workspace,
    window: Window,
    terminals: &'a HashMap<TabId, SharedTerminal>,
    desktops: &'a HashMap<TabId, SharedScreen>,
    /// The keys that went to a remote desktop since the last pass.
    raw_keys: Vec<RawKey>,
    lock_keys: fn() -> Option<LockKeys>,
    page: Page,
    vault: &'a VaultState,
    /// Why nobody could unlock RuneDesk again. Then it is never locked.
    cannot_lock: Option<&'a str>,
    /// Whether the operating system says that it can verify people.
    system_verifies: bool,
    /// Why it cannot, or why its prompt did not work the last time.
    system_problem: Option<&'a str>,
    updating: &'a Updating,
    fonts: &'a Fonts,
    /// Where RuneDesk keeps everything.
    data: &'a Path,
    is_phone: bool,
    /// Whether there is only room for one thing beside another.
    is_narrow: bool,
    /// Whether a dialog or a tab being dragged has the keyboard.
    dialog: bool,
    drag: Option<strip::Drag>,
    /// Whether the search in the sidebar has the keyboard.
    on_sidebar: bool,
    /// The remote desktop with the keyboard after this pass.
    on_desktop: Option<TabId>,
    now: Millis,
    instant: Instant,
    zone: &'a TimeZone,
    actions: Vec<Action>,
}

impl<'a> Scene<'a> {
    fn front(&self) -> Option<&'a Tab> {
        self.workspace.front(self.window)
    }

    /// The screen in front, unless a session is.
    fn visible_page(&self) -> Option<Page> {
        self.front().is_none().then_some(self.page)
    }

    /// Whether someone wants RuneDesk to lock, and could open it again.
    fn can_lock(&self) -> bool {
        self.vault.locks_app && self.cannot_lock.is_none()
    }

    /// Whether there is a shell here for people. A phone has none.
    fn has_shell(&self) -> bool {
        !self.is_phone
    }

    /// The kinds of sessions that this device can have.
    fn protocols(&self) -> Vec<Protocol> {
        let can_have = |protocol: &Protocol| self.has_shell() || *protocol != Protocol::Local;
        Protocol::ALL.iter().copied().filter(can_have).collect()
    }

    /// Whether another program here can open the desktop too.
    fn opens_in_viewer(&self, fields: &SessionFields) -> bool {
        !self.is_phone && fields.opens_in_viewer()
    }

    /// The state of a session, if it has a tab. Of several, the liveliest counts.
    fn live_state(&self, id: &SessionId) -> Option<&'a TabState> {
        self.workspace.tab_for(id).map(|tab| &tab.state)
    }
}

/// Something that finished in the background. The main window takes these in.
#[derive(Debug)]
pub enum Event {
    Library(Notice),
    Connection(ConnectionId, Progress),
    Tested {
        ticket: Ticket,
        result: Result<Reachable, Unreachable>,
    },
    Picked(Pick, Option<PathBuf>),
    PickedFor(ConnectionId, Remote, Option<PathBuf>),
    ProfileRead(PathBuf, Box<Result<ImportPlan, String>>),
    ConfigRead(Result<ConfigPreview, String>),
    KnownHostsRead(Result<KnownHostsFile, String>),
    Verified(Purpose, Result<Verified, VerifyError>),
    /// What came of the passkey dialog's attempt with this number.
    Passkey(u64, Result<Answer, SecurityKeyError>),
    CanVerify(Result<(), VerifyError>),
    Update(News),
    /// What there is for the terminals if they should have the font with this name.
    Fonts(String, Found),
}

/// What someone has to be verified for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    Unlock,
    Reveal {
        id: CredentialId,
        ticket: u64,
    },
    StopVerifying,
    /// To have RuneDesk open locked, or not any more.
    LockApp(bool),
    AddPasskey,
    /// The handle of the passkey.
    RemovePasskey(Vec<u8>),
}

impl Purpose {
    /// What the prompt says it is for.
    fn reason(&self) -> &'static str {
        match self {
            Self::Unlock => "Unlock RuneDesk",
            Self::Reveal { .. } => "Show a saved secret",
            Self::StopVerifying => "Show saved secrets without asking",
            Self::LockApp(true) => "Lock RuneDesk from now on",
            Self::LockApp(false) => "Stop locking RuneDesk",
            Self::AddPasskey => "Add a passkey or security key",
            Self::RemovePasskey(_) => "Remove a passkey or security key",
        }
    }
}

/// The time, as the two clocks the app needs.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// For deadlines.
    pub instant: Instant,
    /// For what is saved.
    pub millis: Millis,
}

/// Asks for a file on this computer that RuneDesk reads or uses. It returns at once.
pub type PickFile = Box<dyn Fn(&eframe::Frame, Pick, Chosen) + Send>;

/// Works the same for a file that goes to a server or comes from one.
pub type PickLocal = Box<dyn Fn(Option<&eframe::Frame>, Local, Chosen) + Send>;

/// Opens the desktop at a host and port in another program, or says why not.
pub type OpenViewer = Box<dyn Fn(&str, u16) -> Result<(), String> + Send>;

/// What the window needs from the rest of the program.
pub struct Services {
    pub desk: Desk,
    pub connections: Connections,
    pub runtime: tokio::runtime::Handle,
    pub mailbox: Mailbox<Event>,
    pub inbox: mpsc::Receiver<Event>,
    pub clock: Box<dyn Fn() -> Now + Send>,
    /// What the clocks on the wall show here.
    pub zone: TimeZone,
    /// Shows the operating system's identity prompt.
    pub verify: Verify,
    /// Whether that prompt can work on this computer.
    pub can_verify: CanVerify,
    pub security_keys: SecurityKeys,
    pub pick: PickFile,
    pub pick_local: PickLocal,
    /// What someone types on a remote desktop.
    pub raw_keys: RawKeys,
    /// Which of the keys that stay on are on, as far as this computer can tell.
    pub lock_keys: fn() -> Option<LockKeys>,
    pub open_viewer: OpenViewer,
    pub updates: Arc<dyn Updates>,
    pub find_fonts: FindFonts,
    /// What an update left to do.
    pub aftermath: Aftermath,
    /// The person's own folder, for `~` and `.ssh`.
    pub home: PathBuf,
    /// Where RuneDesk keeps everything.
    pub data: PathBuf,
    /// Where Electron profiles were found.
    pub legacy_profiles: Vec<PathBuf>,
}

/// What the window is working with. Screens read it and never change it.
struct Core {
    services: Services,
    shelf: Shelf,
    workspace: Workspace,
    /// What each tab has printed. It stays when the tab connects again.
    terminals: HashMap<TabId, SharedTerminal>,
    /// What each tab shows of a remote desktop. Every attempt gets a new one.
    desktops: HashMap<TabId, SharedScreen>,
    /// The connection that wants to know what is on the clipboard, and the frame in
    /// which it asked. The answer takes [`CLIPBOARD_FRAMES`].
    clipboard_for: HashMap<ViewportId, (ConnectionId, u64)>,
    /// The screen in front while no tab is.
    page: Page,
    lock: Lock,
    /// The tab that was in front when it was locked.
    behind_lock: Option<TabId>,
    vault: VaultState,
    /// Why the system cannot verify anyone, if it says so.
    cannot_verify: Option<String>,
    /// Why nobody could be verified the last time someone tried, although the
    /// system says that it can.
    prompt_failed: Option<String>,
    /// How often a passkey was asked for something.
    asked: u64,
    /// The appearance the window currently shows.
    look: (Accent, Theme),
    fonts: Fonts,
    updating: Updating,
    /// Keeps this version, after an update to it. It waits until the library has opened.
    keep: Option<Job>,
    window: ParentWindow,
    is_phone: bool,
    is_narrow: bool,
}

enum Shelf {
    Loading,
    Unavailable { reason: String, backups: Vec<Backup> },
    Open(Arc<Library>),
}

impl Core {
    /// Absent until the library is open.
    fn scene(&self) -> Option<Scene<'_>> {
        let Shelf::Open(library) = &self.shelf else { return None };
        let now = self.now();
        Some(Scene {
            library,
            workspace: &self.workspace,
            window: Window::Main,
            terminals: &self.terminals,
            desktops: &self.desktops,
            raw_keys: Vec::new(),
            lock_keys: self.services.lock_keys,
            page: self.page,
            vault: &self.vault,
            cannot_lock: self.cannot_lock(),
            system_verifies: self.cannot_verify.is_none(),
            system_problem: self.system_problem(),
            updating: &self.updating,
            fonts: &self.fonts,
            data: &self.services.data,
            is_phone: self.is_phone,
            is_narrow: self.is_narrow,
            dialog: false,
            drag: None,
            on_sidebar: false,
            on_desktop: None,
            now: now.millis,
            instant: now.instant,
            zone: &self.services.zone,
            actions: Vec::new(),
        })
    }

    fn now(&self) -> Now {
        (self.services.clock)()
    }

    fn in_background(&self, work: impl FnOnce() -> Event + Send + 'static) {
        let mailbox = self.services.mailbox.clone();
        self.services.runtime.spawn_blocking(move || mailbox.send(work()));
    }

    fn pick(&self, frame: Option<&eframe::Frame>, what: Pick) {
        let frame = frame.expect("only the main window imports files");
        let mailbox = self.services.mailbox.clone();
        let answer = move |path| mailbox.send(Event::Picked(what, path));
        (self.services.pick)(frame, what, Box::new(answer));
    }

    /// Looks for the font that the terminals should have.
    fn look_for_fonts(&mut self, wanted: &str) {
        if !self.fonts.want(wanted) {
            return;
        }
        let (find, wanted) = (self.services.find_fonts, wanted.to_owned());
        self.in_background(move || {
            let found = find(&wanted);
            Event::Fonts(wanted, found)
        });
    }

    /// Whether RuneDesk looks for new versions and downloads them by itself.
    fn stays_up_to_date(&self) -> bool {
        matches!(&self.shelf, Shelf::Open(library) if library.settings.look_for_updates)
    }

    /// Asks for a new version, because someone did or because it is time to.
    fn look_for_updates(&mut self, asked: bool) {
        self.updating.look(self.now().instant);
        let updates = self.services.updates.clone();
        self.in_background(move || Event::Update(News::Looked { result: updates.look(), asked }));
    }

    fn download_update(&mut self) {
        let Some(version) = self.updating.download() else { return };
        let (updates, mailbox) = (self.services.updates.clone(), self.services.mailbox.clone());
        self.in_background(move || {
            let received = |percent| mailbox.send(Event::Update(News::Received(percent)));
            Event::Update(News::Downloaded(updates.download(&version, &received)))
        });
    }

    fn install_update(&mut self) {
        let Some(install) = self.updating.install() else { return };
        self.in_background(move || Event::Update(News::Installing(install.run())));
    }

    /// Looks whether the system can verify people, which they may set up or
    /// turn off at any time.
    fn check_verification(&self) {
        let can_verify = self.services.can_verify;
        self.in_background(move || Event::CanVerify(can_verify()));
    }

    /// Why nobody could unlock RuneDesk again. A passkey can where the system
    /// cannot.
    fn cannot_lock(&self) -> Option<&str> {
        self.system_problem().filter(|_| self.passkeys().is_empty())
    }

    fn system_problem(&self) -> Option<&str> {
        self.cannot_verify.as_deref().or(self.prompt_failed.as_deref())
    }

    /// Remembers whether the system's prompt works.
    fn prompt_answered(&mut self, result: &Result<Verified, VerifyError>) {
        match result {
            Err(VerifyError::Unavailable(reason)) => self.prompt_failed = Some(reason.clone()),
            Err(VerifyError::NotNow(_)) => {}
            Ok(_) | Err(VerifyError::Canceled | VerifyError::Refused) => self.prompt_failed = None,
        }
    }

    fn passkeys(&self) -> &[Passkey] {
        match &self.shelf {
            Shelf::Open(library) => &library.passkeys,
            Shelf::Loading | Shelf::Unavailable { .. } => &[],
        }
    }

    fn verify_by_system(&self, purpose: Purpose) {
        let (verify, window) = (self.services.verify, self.window);
        self.in_background(move || {
            let proof = verify(window, purpose.reason()).map(|()| Verified::by_os());
            Event::Verified(purpose, proof)
        });
    }

    /// Has a passkey do what the dialog is for. Dropping the result gives up.
    fn ask_passkey(&mut self, task: &Task, pin: Option<Secret>) -> Work {
        self.asked += 1;
        let number = self.asked;
        let SecurityKeys { sign, create } = self.services.security_keys.clone();
        let (passkeys, now) = (self.passkeys().to_vec(), self.now().millis);
        let task = task.clone();
        let answer = async move {
            match task {
                Task::Verify(_) => {
                    let check = Check::new(passkeys)?;
                    let answer = sign(check.challenge(), pin).await?;
                    check.judge(&answer).map(Answer::Verified)
                }
                Task::Add { name } => {
                    let made = create(passkeys::new_key(&passkeys)?, pin).await?;
                    passkeys::made(name.trim().to_owned(), &made, now).map(Answer::Made)
                }
            }
        };
        let mailbox = self.services.mailbox.clone();
        let work = async move { mailbox.send(Event::Passkey(number, answer.await)) };
        Work { number, handle: self.services.runtime.spawn(work).abort_handle() }
    }

    /// Opens a session's tab, or goes to the one it already has. One that
    /// failed or ended connects again. One that is connected to where the
    /// session pointed before an edit stays as it is, and a new one opens.
    fn connect(&mut self, ctx: &Context, id: &SessionId) {
        let Shelf::Open(library) = &self.shelf else { return };
        let Some(session) = library.session(id).cloned() else { return };
        // If there is no way there, that is a problem below.
        let jump_hosts = library.route(&session).unwrap_or_default();
        let tab = self.workspace.place_for(&session, &jump_hosts);
        if !tab.is_some_and(|tab| tab.state.is_live())
            && let Some(problem) = library.problem(&session)
        {
            let message = format!("{} cannot connect yet. {problem}", session.fields.name);
            Notifications::push(ctx, Notification::warning(message));
            return;
        }
        match self.workspace.open(session, &jump_hosts) {
            Opened::New(tab, _) => self.start(tab),
            Opened::Existing(tab) => {
                self.bring_forward(ctx, tab);
                self.retry(tab);
            }
        }
    }

    fn gather(&mut self, after: Option<TabId>, session: Session) -> Option<TabId> {
        let Shelf::Open(library) = &self.shelf else { return None };
        let route = library.route(&session).unwrap_or_default();
        // start also checks incomplete profiles. Leave the reason in that pane.
        match self.workspace.gather(after, session, &route)? {
            Opened::New(id, _) => {
                self.start(id);
                Some(id)
            }
            Opened::Existing(id) => {
                self.retry(id);
                Some(id)
            }
        }
    }

    fn open_grid(&mut self, name: String) {
        let Shelf::Open(library) = &self.shelf else { return };
        let sessions: Vec<_> = library.sessions_in(Some(&name)).cloned().collect();
        if !(2..=MAX_PANES).contains(&sessions.len()) {
            return;
        }
        let mut last = None;
        for session in sessions {
            last = self.gather(last, session);
        }
        if let Some(first) = last.and_then(|id| self.workspace.strip_entry(id)) {
            self.workspace.rename(first, name);
            self.workspace.focus(first);
        }
    }

    fn bring_forward(&self, ctx: &Context, id: TabId) {
        if let Some(tab) = self.workspace.grid(id)
            && tab.window != Window::Main
        {
            raise(ctx, viewport(tab.window));
        }
    }

    /// Starts the connection a tab was just given.
    fn start(&mut self, id: TabId) {
        let Shelf::Open(library) = &self.shelf else { return };
        let Some(tab) = self.workspace.tab(id) else { return };
        let (connection, session) = (tab.connection, tab.session.clone());
        let terminal = self.terminals.entry(id).or_insert_with(Terminal::shared).clone();
        terminal.lock().restart();
        let screen = Screen::after(self.desktops.get(&id));
        self.desktops.insert(id, screen.clone());
        let home = &self.services.home;
        // The session comes first, because it says which jump host has a problem.
        let target = Target::of(&session, library, home);
        let found = target.and_then(|it| Ok((it, Target::route(&session, library, home)?)));
        let (target, jump_hosts) = match found {
            Ok(found) => found,
            Err(reason) => {
                self.workspace.set_state(connection, TabState::Failed(reason));
                return;
            }
        };
        let way = jump_hosts.iter().map(|jump_host| jump_host.session.clone()).collect();
        self.workspace.set_jump_hosts(id, way);
        self.services.connections.start(Connect {
            connection,
            target,
            jump_hosts,
            terminal,
            screen,
        });
    }

    /// Tries a failed or ended tab again, with the profile as it is now. Does
    /// nothing for one that is connected.
    fn retry(&mut self, id: TabId) {
        let Some(tab) = self.workspace.tab(id) else { return };
        let saved = match &self.shelf {
            Shelf::Open(library) => library.session(&tab.session.id),
            Shelf::Loading | Shelf::Unavailable { .. } => None,
        };
        // A deleted profile can still be retried as it was.
        let session = saved.unwrap_or(&tab.session).clone();
        if self.workspace.retry(id, session).is_some() {
            self.start(id);
        }
    }

    /// Gives up on a connection that is not up yet. Its tab stays, so it can
    /// be tried again.
    fn stop_connecting(&mut self, connection: ConnectionId) {
        let canceled = TabState::Failed("You canceled this connection.".to_owned());
        if self.workspace.set_state(connection, canceled).is_some() {
            self.services.connections.close(connection);
        }
    }

    fn send(&mut self, connection: ConnectionId, input: Input) {
        let answers = matches!(input, Input::Trust(_) | Input::Secret(_));
        // An answer only counts for the question that is still open.
        if !answers || self.workspace.resume(connection) {
            self.services.connections.send(connection, input);
        }
    }

    /// Judges the keys that wait for an answer again, by what is on record now.
    /// Someone may have trusted one for another tab in the meantime.
    fn review_host_keys(&mut self) {
        let Shelf::Open(library) = &self.shelf else { return };
        let library = library.clone();
        let waiting: Vec<_> = self.workspace.tabs().filter_map(waiting_for_trust).collect();
        for (connection, mut offer) in waiting {
            let known = library.known_at(&offer.key.host, offer.key.port);
            match trust::standing(&known, &offer.key) {
                None => self.send(connection, Input::Trust(true)),
                Some(standing) => {
                    offer.standing = standing;
                    let question = TabState::Waiting(Question::Trust(offer));
                    self.workspace.set_state(connection, question);
                }
            }
        }
    }

    fn show(&mut self, page: Page) {
        self.workspace.show_sessions();
        self.page = page;
    }

    fn close(&mut self, id: TabId) {
        let was_in_front = self.workspace.focused().is_some();
        if let Some(connection) = self.workspace.close(id) {
            self.services.connections.close(connection);
            self.terminals.remove(&id);
            self.desktops.remove(&id);
        }
        if was_in_front && self.workspace.focused().is_none() {
            self.show(Page::Sessions);
        }
    }

    /// Leaves every session where it is, so none of them has the keyboard or asks its
    /// server for anything while nobody may see it.
    fn lock(&mut self) {
        self.lock.lock();
        self.behind_lock = self.workspace.focused().map(|tab| tab.id);
        self.workspace.show_sessions();
    }

    fn close_all(&mut self) {
        let tabs: Vec<_> = self.workspace.tabs().map(|tab| tab.id).collect();
        for tab in tabs {
            self.close(tab);
        }
    }

    /// Sessions is the first stop in the main window.
    fn step_tab(&mut self, window: Window, forward: bool) {
        let mut stops = Vec::new();
        if window == Window::Main {
            stops.push(None);
        }
        stops.extend(self.workspace.in_window(window).map(|tab| Some(tab.id)));
        let front = self.workspace.front(window).map(|tab| tab.id);
        let Some(current) = stops.iter().position(|stop| *stop == front) else { return };
        let step = if forward { 1 } else { stops.len() - 1 };
        match stops[(current + step) % stops.len()] {
            Some(tab) => self.workspace.focus(tab),
            None => self.show(Page::Sessions),
        }
    }

    fn receive_progress(&mut self, connection: ConnectionId, progress: Progress) {
        let (state, over) = match progress {
            Progress::Output => {
                self.workspace.note_output(connection);
                if let Some(terminal) =
                    self.workspace.owner(connection).and_then(|tab| self.terminals.get(&tab))
                {
                    terminal.lock().acknowledge();
                }
                return;
            }
            // The desktop counts what it has shown itself.
            Progress::Drawn => return,
            // Only the screens know what they asked for.
            Progress::Files(..)
            | Progress::Forward(..)
            | Progress::Metrics(_)
            | Progress::Copied => return,
            Progress::Answered => {
                self.workspace.resume(connection);
                return;
            }
            Progress::Asked(question) => (TabState::Waiting(question), false),
            Progress::Opened => (TabState::Open, false),
            Progress::Failed(reason) => (TabState::Failed(reason), true),
            Progress::Ended(reason) => (TabState::Ended(reason), true),
        };
        let opened = state == TabState::Open;
        let Some(id) = self.workspace.set_state(connection, state) else { return };
        self.review_host_keys();
        if over {
            self.services.connections.close(connection);
        }
        if opened && let Some(tab) = self.workspace.tab(id) {
            self.services.desk.send(Request::MarkUsed(tab.session.id.clone()));
        }
    }
}

#[derive(Default)]
struct Screens {
    sessions: Sessions,
    editor: Option<Editor>,
    welcome: Option<Welcome>,
    logins: Logins,
    settings: SettingsPage,
    panes: Panes,
    sidebar: Sidebar,
    palettes: HashMap<Window, Palette>,
    hosts: Option<HostImport>,
    passkey: Option<PasskeyDialog>,
    /// In place of all the others while RuneDesk is locked.
    lock_screen: LockScreen,
    deleting: Option<SessionId>,
    folder: Option<FolderDialog>,
    tab_name: Option<TabName>,
    shortcuts: bool,
    /// Whether to ask before a restart, because it ends sessions.
    confirm_restart: bool,
    /// Whether the list of sessions was in front in the last pass.
    listing: bool,
    /// How many session forms were opened, to tell them apart.
    forms: u64,
}

impl Screens {
    /// Whether something in front of the screens takes the keyboard.
    fn has_dialog(&self, scene: &Scene) -> bool {
        self.palettes.contains_key(&scene.window)
            || self.hosts.is_some()
            || self.passkey.is_some()
            || self.deleting.is_some()
            || self.folder.is_some()
            || self.tab_name.is_some()
            || self.shortcuts
            || self.confirm_restart
            || (scene.visible_page().is_some() && self.logins.has_dialog())
            || match scene.visible_page() {
                Some(Page::Sessions) => self.editor.as_ref().is_some_and(Editor::is_asking),
                Some(Page::Settings) => self.settings.has_dialog(),
                None => self.panes.has_dialog(scene),
            }
    }

    /// Whether the list of sessions is in front.
    fn is_listing(&self, scene: &Scene) -> bool {
        scene.visible_page() == Some(Page::Sessions)
            && self.editor.is_none()
            && self.welcome.is_none()
    }

    /// Makes nothing readable, and keeps what is being typed.
    fn mask_secrets(&mut self) {
        self.logins.mask_secrets();
        self.panes.mask_secrets();
        if let Some(passkey) = &mut self.passkey {
            passkey.mask_secrets();
        }
        if let Some(editor) = &mut self.editor {
            editor.mask_secrets();
        }
    }

    /// Drops every secret that is shown or being typed.
    fn hide_secrets(&mut self) {
        self.logins.hide_secrets();
        self.panes.hide_secrets();
        if let Some(editor) = &mut self.editor {
            editor.clear_secrets();
        }
    }

    fn next_form(&mut self) -> u64 {
        self.forms += 1;
        self.forms
    }

    fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        scene.dialog = self.has_dialog(scene);
        if scene.is_phone {
            self.go_back(ui.ctx(), scene);
        }
        if !scene.dialog {
            self.shortcuts(ui.ctx(), scene);
        }
        match scene.visible_page() {
            Some(Page::Settings) => {}
            // The form of a session can open the one of a login.
            Some(Page::Sessions) => self.logins.hide_revealed(),
            None => self.logins.hide_secrets(),
        }
        let listing = self.is_listing(scene);
        if listing && !self.listing {
            self.sessions.take_keyboard(scene);
        }
        self.listing = listing;
        strip::show(ui, scene);
        self.panes.tidy(ui.ctx(), scene);
        if scene.front().is_some() {
            self.sidebar.show(ui, scene);
            let frame = egui::Frame::new().fill(ui.visuals().panel_fill);
            egui::CentralPanel::default().frame(frame).show(ui, |ui| self.panes.show(ui, scene));
        } else {
            match (scene.page, &mut self.welcome, &mut self.editor) {
                (Page::Sessions, Some(welcome), _) => welcome.show(ui, scene),
                (Page::Sessions, None, Some(editor)) => editor.show(ui, scene),
                (Page::Sessions, None, None) => self.sessions.show(ui, scene),
                (Page::Settings, ..) => self.settings.show(ui, scene, &mut self.logins),
            }
        }
        strip::finish_drag(ui.ctx(), scene);
        // Last, so the focus each one returns is not taken away again.
        self.dialogs(ui.ctx(), scene);
    }

    /// Shows that RuneDesk is locked, and nothing else.
    fn show_locked(&mut self, ui: &mut Ui, scene: &mut Scene) {
        // Whoever comes back to the list types in its search field again.
        self.listing = false;
        self.panes.tidy(ui.ctx(), scene);
        let is_covered = self.passkey.is_some() || self.lock_screen.has_dialog();
        if scene.is_phone && phone::goes_back(ui.ctx(), is_covered) {
            phone::leave(ui.ctx());
        }
        self.lock_screen.show(ui, scene, is_covered);
        self.lock_screen.dialogs(ui.ctx(), scene);
        if let Some(passkey) = &mut self.passkey {
            passkey.show(ui.ctx(), scene);
        }
    }

    /// Goes where the Back button of a phone leads: out of what is in front, to the list
    /// of sessions, and from there to what was on the screen before RuneDesk.
    fn go_back(&mut self, ctx: &Context, scene: &mut Scene) {
        let page = scene.visible_page();
        let is_form = page == Some(Page::Sessions) && self.editor.is_some();
        if !phone::goes_back(ctx, scene.dialog || is_form) || self.panes.hide_drawer(scene) {
            return;
        }
        if page != Some(Page::Sessions) {
            scene.actions.push(Action::Show(Page::Sessions));
        } else if self.sessions.details {
            self.sessions.toggle_details();
        } else {
            phone::leave(ctx);
        }
    }

    fn shortcuts(&mut self, ctx: &Context, scene: &mut Scene) {
        let tab = scene.front().map(|tab| tab.id);
        let mut commands = keys::pressed(ctx, Place::Everywhere);
        if tab.is_none() {
            commands.extend(keys::pressed(ctx, Place::OutsideSessions));
        }
        let listing = self.is_listing(scene);
        for command in commands {
            match command {
                Command::Search if listing => self.sessions.focus_search(),
                Command::Search if scene.window != Window::Main => {
                    scene.actions.push(Action::ShowPicker)
                }
                Command::Search => {
                    self.palettes.insert(Window::Main, Palette::default());
                    scene.dialog = true;
                }
                Command::ToggleDrawer if listing => self.sessions.toggle_details(),
                Command::CloseTab => scene.actions.extend(tab.map(Action::CloseTab)),
                Command::NextTab | Command::PreviousTab => scene.actions.push(Action::StepTab {
                    window: scene.window,
                    forward: command == Command::NextTab,
                }),
                Command::Fullscreen => terminal::toggle_fullscreen(ctx),
                Command::NewSession => scene.actions.push(Action::New(None)),
                Command::Help => self.shortcuts = true,
                _ => {}
            }
        }
    }

    fn show_picker(&mut self, ctx: &Context, scene: &mut Scene) {
        if self.palettes.get_mut(&scene.window).is_some_and(|picker| !picker.show(ctx, scene)) {
            self.palettes.remove(&scene.window);
        }
    }

    fn dialogs(&mut self, ctx: &Context, scene: &mut Scene) {
        match (scene.visible_page(), &mut self.editor) {
            (Some(Page::Settings), _) => self.settings.dialogs(ctx, scene),
            (Some(Page::Sessions), Some(editor)) => editor.dialogs(ctx, scene),
            (None, _) => self.panes.dialogs(ctx, scene),
            (Some(Page::Sessions), None) => {}
        }
        if scene.visible_page().is_some() {
            self.logins.dialogs(ctx, scene);
        }
        self.show_picker(ctx, scene);
        if self.hosts.as_mut().is_some_and(|hosts| !hosts.show(ctx, scene)) {
            self.hosts = None;
        }
        if self.shortcuts {
            settings::shortcuts(ctx, &mut self.shortcuts);
        }
        self.confirm_delete(ctx, scene);
        self.confirm_restart(ctx, scene);
        if self.folder.as_mut().is_some_and(|folder| !folder.show(ctx, scene)) {
            self.folder = None;
        }
        if self.tab_name.as_mut().is_some_and(|name| !name.show(ctx, scene)) {
            self.tab_name = None;
        }
        if let Some(passkey) = &mut self.passkey {
            passkey.show(ctx, scene);
        }
        messages(ctx, scene);
    }

    fn confirm_restart(&mut self, ctx: &Context, scene: &mut Scene) {
        let sessions = count(scene.workspace.live_count(), "session");
        let answer = AlertDialog::new("restart")
            .title("Restart RuneDesk now?")
            .description(format!("This ends {sessions}, and with it what still runs there."))
            .confirm()
            .ok_text("Restart and install")
            .show(ctx, &mut self.confirm_restart);
        if answer.action == Some(AlertDialogAction::Ok) {
            scene.actions.push(Action::InstallUpdate);
        }
    }

    fn confirm_delete(&mut self, ctx: &Context, scene: &mut Scene) {
        let Some(id) = &self.deleting else { return };
        let Some(session) = scene.library.session(id) else {
            self.deleting = None;
            return;
        };
        let mut open = true;
        let behind: Vec<_> =
            scene.library.behind(id).iter().map(|it| it.fields.name.clone()).collect();
        if !behind.is_empty() {
            AlertDialog::new("delete-jump-host")
                .title("This session is a jump host")
                .description(format!(
                    "Choose another way to connect for {} first.",
                    behind.join(", ")
                ))
                .show(ctx, &mut open);
            if !open {
                self.deleting = None;
            }
            return;
        }
        let live = scene.live_state(id).is_some_and(TabState::is_live);
        let is_local = session.fields.protocol == Protocol::Local;
        let description = match (live, is_local) {
            (true, true) => {
                "It is open right now. Its tab keeps running until you close it, but the saved \
                 session is removed."
            }
            (true, false) => {
                "It is connected right now. Its open tab keeps running until you close it, but \
                 the saved session and its saved password are removed."
            }
            (false, true) => "The saved session is removed. This cannot be undone.",
            (false, false) => {
                "The saved session and its saved password are removed. This cannot be undone."
            }
        };
        let answer = AlertDialog::new("delete-session")
            .title(format!("Delete {}?", session.fields.name))
            .description(description)
            .confirm()
            .destructive()
            .ok_text("Delete session")
            .show(ctx, &mut open);
        if answer.action == Some(AlertDialogAction::Ok) {
            scene.actions.push(Action::Library(Request::DeleteSession(id.clone())));
        }
        if !open {
            self.deleting = None;
        }
    }
}

struct Windows {
    core: Core,
    screens: Screens,
    focused: Option<Window>,
    placements: HashMap<Window, windows::Placement>,
}

impl Windows {
    fn new(ctx: &Context, mut services: Services) -> Self {
        theme::install(ctx);
        let settings = Settings::default();
        let look = (settings.accent, settings.theme);
        theme::apply(ctx, look.0, look.1);
        let mut screens = Screens::default();
        screens.sessions.focus_search();
        let now = (services.clock)().instant;
        let Aftermath { problem, keep } = std::mem::take(&mut services.aftermath);
        if let Some(problem) = problem {
            Notifications::push(ctx, Notification::error(problem));
        }
        let core = Core {
            services,
            shelf: Shelf::Loading,
            workspace: Workspace::default(),
            terminals: HashMap::new(),
            desktops: HashMap::new(),
            clipboard_for: HashMap::new(),
            page: Page::Sessions,
            lock: Lock::new(settings.auto_lock_minutes, now),
            behind_lock: None,
            vault: VaultState::default(),
            cannot_verify: None,
            prompt_failed: None,
            asked: 0,
            look,
            fonts: Fonts::default(),
            updating: Updating::default(),
            keep,
            window: ParentWindow(0),
            is_phone: false,
            is_narrow: false,
        };
        core.check_verification();
        Self { core, screens, focused: None, placements: HashMap::new() }
    }

    /// Locks RuneDesk when nobody has been here for long, if someone wants that.
    fn lock_in_time(&mut self, ctx: &Context) {
        let now = self.core.now().instant;
        if !self.core.scene().is_some_and(|scene| scene.can_lock()) {
            return;
        }
        if self.core.lock.poll(now) {
            self.lock(ctx);
        }
        if let Some(deadline) = self.core.lock.deadline() {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
        }
    }

    /// Looks for a new version when RuneDesk starts and then once a day, if people want that.
    fn look_in_time(&mut self, ctx: &Context) {
        let now = self.core.now().instant;
        let next = self.core.updating.next_look(now);
        let Some(next) = next.filter(|_| self.core.stays_up_to_date()) else { return };
        if next <= now {
            self.core.look_for_updates(false);
        } else {
            ctx.request_repaint_after(next - now);
        }
    }

    fn receive_news(&mut self, ctx: &Context, news: News) {
        let updating = &mut self.core.updating;
        match news {
            News::Looked { result, asked } => {
                updating.looked(result, asked);
                if self.core.stays_up_to_date() {
                    self.core.download_update();
                }
                self.announce_update(ctx);
            }
            News::Received(percent) => updating.received(percent),
            News::Downloaded(result) => {
                updating.downloaded(result);
                self.announce_update(ctx);
            }
            News::Installing(Ok(())) => ctx.send_viewport_cmd(ViewportCommand::Close),
            News::Installing(Err(reason)) => updating.install_failed(&reason),
            News::Kept(Ok(())) => {
                inform(ctx, format!("RuneDesk is now version {}.", identity::VERSION));
            }
            News::Kept(Err(reason)) => {
                let message = format!(
                    "RuneDesk could not keep this version. The one from before comes back in a \
                     minute. {reason}"
                );
                Notifications::push(ctx, Notification::error(message));
            }
        }
    }

    fn announce_update(&mut self, ctx: &Context) {
        let Some(Announcement { version, is_ready }) = self.core.updating.announce() else {
            return;
        };
        let (state, action) = if is_ready { ("ready", "Restart") } else { ("out", "See") };
        let message = Notification::info(format!("{} {version} is {state}.", identity::PRODUCT))
            .action(action)
            .id(update_message())
            // It stays until someone closes it, so it must not cover any buttons.
            .placement(NotificationPlacement::BottomRight);
        Notifications::push(ctx, message);
    }

    /// Closing the window does not throw a text away before someone was asked. While
    /// RuneDesk is locked, nobody could answer.
    fn keep_unsaved_text(&mut self, ctx: &Context) {
        let is_closing = ctx.input(|input| input.viewport().close_requested());
        if !is_closing || self.core.lock.is_locked() {
            return;
        }
        if let Some(tab) = self.screens.panes.unsaved_text(&self.core.workspace) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.core.workspace.focus(tab);
            self.core.bring_forward(ctx, tab);
            if self.core.workspace.focused().is_some_and(|front| front.id == tab) {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            }
        }
    }

    /// Only the keyboard and the pointer count, never traffic or repaints. Comes after
    /// [`Self::lock_in_time`]: after a long pause, the first key press is too late.
    fn notice_activity(&mut self, ctx: &Context, raw_keys: &[RawKey]) {
        if !raw_keys.is_empty() || ctx.input(|input| input.events.iter().any(is_activity)) {
            self.core.lock.note_input(self.core.now().instant);
        }
    }

    /// Hides everything and has the library thread refuse every secret. Connections go
    /// on.
    fn lock(&mut self, ctx: &Context) {
        self.core.lock();
        self.cover_windows(ctx);
        self.core.services.desk.send(Request::Lock);
        self.screens.hide_secrets();
        self.screens.passkey = None;
        self.screens.palettes.clear();
        self.screens.lock_screen = LockScreen::default();
    }

    /// Asks who is there as soon as RuneDesk has opened, if it is locked then.
    fn ask_at_start(&mut self) {
        if self.core.lock.is_locked() && self.screens.lock_screen.takes_its_turn() {
            self.verify(Purpose::Unlock);
        }
    }

    fn receive(&mut self, ctx: &Context, event: Event) {
        match event {
            Event::Library(notice) => self.receive_notice(ctx, notice),
            Event::Connection(connection, Progress::Files(ticket, answer)) => {
                if let Some(tab) = self.core.workspace.owner(connection) {
                    self.screens.panes.received(tab, ticket, answer);
                }
            }
            Event::Connection(connection, Progress::Forward(id, state)) => {
                if let Some(tab) = self.core.workspace.owner(connection) {
                    self.screens.panes.forwards(tab).receive(&id, state);
                }
            }
            Event::Connection(connection, Progress::Metrics(report)) => {
                if let Some(tab) = self.core.workspace.owner(connection) {
                    let now = self.core.now().instant;
                    self.screens.panes.statistics(tab).receive(now, report);
                }
            }
            Event::Connection(connection, progress) => {
                self.core.receive_progress(connection, progress);
            }
            Event::Tested { ticket, result } => {
                if let Some(editor) = &mut self.screens.editor {
                    editor.tested(ticket, result);
                }
            }
            Event::Picked(_, None) => {}
            Event::Picked(what, Some(path)) => self.picked(what, path),
            Event::PickedFor(_, _, None) => {}
            Event::PickedFor(connection, remote, Some(path)) => {
                // A system dialog can stay open past the lock.
                if !self.core.lock.is_locked() {
                    self.transfer(ctx, connection, remote, &path);
                }
            }
            Event::ProfileRead(path, plan) => {
                if let Some(welcome) = &mut self.screens.welcome {
                    welcome.read(path, *plan);
                }
            }
            Event::ConfigRead(result) => {
                if let (Some(hosts), Some(scene)) = (&mut self.screens.hosts, self.core.scene()) {
                    hosts.read(result, &scene);
                }
            }
            Event::KnownHostsRead(result) => self.known_hosts_read(ctx, result),
            Event::Verified(purpose, result) => {
                self.core.prompt_answered(&result);
                if purpose == Purpose::Unlock {
                    self.screens.lock_screen.answered();
                }
                self.verified(ctx, purpose, result);
            }
            Event::Passkey(number, answer) => self.passkey_answered(ctx, number, answer),
            Event::CanVerify(result) => {
                self.core.cannot_verify = result.err().map(|problem| problem.to_string());
            }
            Event::Update(news) => self.receive_news(ctx, news),
            Event::Fonts(wanted, found) => {
                if let Some(found) = self.core.fonts.receive(&wanted, found) {
                    theme::set_fonts(ctx, found);
                }
            }
        }
    }

    fn receive_notice(&mut self, ctx: &Context, notice: Notice) {
        match notice {
            Notice::Library(library, vault) => {
                self.core.lock.set_timeout(library.settings.auto_lock_minutes);
                let look = (library.settings.accent, library.settings.theme);
                if look != self.core.look {
                    self.core.look = look;
                    theme::apply(ctx, look.0, look.1);
                }
                self.core.look_for_fonts(&library.settings.terminal_font);
                if !matches!(self.core.shelf, Shelf::Open(_)) {
                    // No older RuneDesk ran on phones, so nobody has anything to bring along.
                    if library.is_empty() && !self.core.is_phone {
                        self.show_welcome();
                    }
                    if vault.locked {
                        self.core.lock();
                        self.screens.lock_screen = LockScreen::at_start();
                    }
                }
                self.core.shelf = Shelf::Open(library);
                self.core.vault = vault;
                self.core.review_host_keys();
            }
            Notice::Unavailable { reason, backups } => {
                if self.core.keep.is_some() {
                    // The version from before could still open it, and comes back when this
                    // one ends.
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                self.core.shelf = Shelf::Unavailable { reason, backups };
            }
            Notice::Reply(reply) => self.receive_reply(ctx, reply),
            Notice::Failed(reason) => self.request_failed(ctx, reason),
        }
    }

    fn receive_reply(&mut self, ctx: &Context, reply: Reply) {
        match reply {
            Reply::Done => {}
            Reply::SecretsForgotten { left } => {
                self.core.lock.start_over(self.core.now().instant);
                if left == 0 {
                    inform(
                        ctx,
                        "Every saved secret is gone, and RuneDesk is not locked any more."
                            .to_owned(),
                    );
                } else {
                    let message = "RuneDesk is not locked any more and no longer uses its old \
                                   secrets, but the system could not delete all of them yet. \
                                   RuneDesk tries again the next time it starts.";
                    Notifications::push(ctx, Notification::warning(message.to_owned()));
                }
            }
            Reply::SessionSaved { id, connect } => {
                if self.screens.editor.as_ref().is_some_and(Editor::is_saving) {
                    self.screens.editor = None;
                }
                if let Some(scene) = self.core.scene() {
                    self.screens.sessions.reveal(id.clone(), &scene);
                }
                if connect {
                    self.core.connect(ctx, &id);
                }
            }
            Reply::FolderSaved(name) => {
                self.core.show(Page::Sessions);
                self.screens.sessions.select(Entry::Folder(name));
            }
            Reply::CredentialSaved(id) => {
                let login = self.core.scene().and_then(|scene| scene.library.credential(&id));
                if let (Page::Sessions, Some(editor), Some(login)) =
                    (self.core.page, &mut self.screens.editor, login)
                {
                    editor.use_login(&id, login.fields.kind);
                }
                self.screens.logins.saved(id);
            }
            Reply::Revealed { id, ticket, secret } => {
                self.screens.logins.show_secret(ticket, id, secret, self.core.now().instant);
            }
            Reply::HostsImported(hosts) => {
                inform(ctx, format!("Imported {}.", count(hosts, "host")));
                self.screens.welcome = None;
            }
            Reply::KeysImported { keys, conflicts } => {
                inform(ctx, format!("Imported {}.", count(keys, "known host")));
                if conflicts > 0 {
                    let addresses = count(conflicts, "address");
                    let message = format!(
                        "{addresses} kept the key you already trust, which is a different one."
                    );
                    Notifications::push(ctx, Notification::warning(message));
                }
            }
            Reply::ProfileImported(outcome) => {
                self.screens.welcome = None;
                self.screens.sessions.focus_search();
                inform(
                    ctx,
                    match outcome {
                        ImportOutcome::Imported(summary) => {
                            let total = summary.ssh + summary.rdp + summary.sftp;
                            format!("Imported {}.", count(total, "session"))
                        }
                        ImportOutcome::AlreadyImported(_) => {
                            "This profile was imported before. Nothing changed.".to_owned()
                        }
                    },
                );
            }
        }
    }

    /// Shows a failure where the person is looking: in the form that asked, or
    /// as a notification.
    fn request_failed(&mut self, ctx: &Context, reason: String) {
        let locked = self.core.lock.is_locked();
        let Screens { editor, welcome, logins, panes, lock_screen, .. } = &mut self.screens;
        logins.stop_revealing();
        match (editor, welcome) {
            _ if lock_screen.start_over_failed(&reason) => {}
            _ if panes.save_failed(&reason) => {}
            (Some(editor), _) if editor.is_saving() => editor.save_failed(reason),
            (_, Some(welcome)) if welcome.is_importing() => welcome.import_failed(reason),
            // What was typed there is wiped, so the form does not come back.
            _ if logins.is_saving() && !locked => logins.save_failed(reason),
            _ => {
                logins.stop_saving();
                Notifications::push(ctx, Notification::error(reason));
            }
        }
        if locked {
            self.screens.hide_secrets();
        }
    }

    fn picked(&mut self, what: Pick, path: PathBuf) {
        match what {
            Pick::KeyFile => {
                if let Some(editor) = &mut self.screens.editor {
                    editor.picked_key(path.display().to_string());
                }
            }
            Pick::SharedFolder => {
                if let Some(editor) = &mut self.screens.editor {
                    editor.picked_folder(path.display().to_string());
                }
            }
            Pick::WorkingDirectory => {
                if let Some(editor) = &mut self.screens.editor {
                    editor.picked_working_directory(path.display().to_string());
                }
            }
            Pick::LegacyProfile => self.read_profile(path),
            Pick::SshConfig => self.read_config(path),
            Pick::KnownHosts => {
                self.core.in_background(move || Event::KnownHostsRead(settings::read_keys(&path)));
            }
        }
    }

    /// Starts a transfer, if the connection it was for still is the same.
    fn transfer(&mut self, ctx: &Context, connection: ConnectionId, remote: Remote, local: &Path) {
        let Some(tab) = self.core.workspace.owner(connection) else {
            let message = "The connection is gone, so nothing was transferred.";
            Notifications::push(ctx, Notification::warning(message));
            return;
        };
        if let Some(order) = self.screens.panes.files(tab).transfer(remote, local) {
            self.core.send(connection, Input::Files(order));
        }
    }

    fn known_hosts_read(&self, ctx: &Context, result: Result<KnownHostsFile, String>) {
        let file = match result {
            Ok(file) => file,
            Err(reason) => {
                Notifications::push(ctx, Notification::error(reason));
                return;
            }
        };
        if !file.keys.is_empty() {
            self.core.services.desk.send(Request::ImportKnownHosts(file.keys));
        }
        if let Some(first) = file.skipped.first() {
            let lines = count(file.skipped.len(), "line");
            let message = format!("Skipped {lines}. Line {}: {}.", first.line, first.reason);
            Notifications::push(ctx, Notification::warning(message));
        }
    }

    fn read_profile(&mut self, path: PathBuf) {
        let Some(welcome) = &mut self.screens.welcome else { return };
        welcome.reading();
        self.core.in_background(move || {
            let plan = startup::read_profile(&path);
            Event::ProfileRead(path, Box::new(plan))
        });
    }

    fn read_config(&mut self, path: PathBuf) {
        self.screens.hosts = Some(HostImport::new(path.clone()));
        let home = self.core.services.home.clone();
        self.core.in_background(move || Event::ConfigRead(hosts::read_config(&path, &home)));
    }

    fn show_welcome(&mut self) {
        let found = self.core.services.legacy_profiles.clone();
        self.screens.welcome = Some(Welcome::new(found));
    }

    /// Has someone show that it is them, with a passkey if there is one.
    fn verify(&mut self, purpose: Purpose) {
        if self.core.passkeys().is_empty() {
            self.verify_by_system(purpose);
        } else {
            let task = Task::Verify(purpose);
            let work = self.core.ask_passkey(&task, None);
            self.screens.passkey = Some(PasskeyDialog::new(task, Some(work)));
        }
    }

    fn verify_by_system(&mut self, purpose: Purpose) {
        if purpose == Purpose::Unlock {
            self.screens.lock_screen.asking();
        }
        self.core.verify_by_system(purpose);
    }

    fn passkey_answered(
        &mut self,
        ctx: &Context,
        number: u64,
        answer: Result<Answer, SecurityKeyError>,
    ) {
        let slot = &mut self.screens.passkey;
        // Anything else is late, and nobody waits for it any more.
        let Some(dialog) = slot.as_mut().filter(|dialog| dialog.is_waiting_for(number)) else {
            return;
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(problem) => return dialog.failed(problem),
        };
        let task = slot.take().map(PasskeyDialog::into_task);
        match (task, answer) {
            (Some(Task::Verify(purpose)), Answer::Verified(proof)) => {
                self.verified(ctx, purpose, Ok(proof));
            }
            (_, Answer::Made(passkey)) => {
                self.core.services.desk.send(Request::AddPasskey(passkey));
            }
            (_, Answer::Verified(_)) => {}
        }
    }

    fn close_passkey_dialog(&mut self) -> Option<Task> {
        self.screens.passkey.take().map(PasskeyDialog::into_task)
    }

    fn verified(&mut self, ctx: &Context, purpose: Purpose, result: Result<Verified, VerifyError>) {
        // Where nothing can verify anyone, there is also nothing to protect from
        // whoever is here.
        let nothing_can =
            self.core.passkeys().is_empty() && matches!(result, Err(VerifyError::Unavailable(_)));
        match (purpose, result) {
            (Purpose::Unlock, Ok(proof)) => {
                let now = self.core.now().instant;
                self.core.lock.unlock(&proof, now);
                self.check_windows(ctx);
                self.core.services.desk.send(Request::Unlock(proof));
                if let Some(tab) = self.core.behind_lock.take() {
                    self.core.workspace.focus(tab);
                }
            }
            (Purpose::Unlock, Err(problem)) => {
                self.screens.lock_screen.failed(problem.to_string());
            }
            (Purpose::LockApp(locks), Ok(_)) => {
                self.core.services.desk.send(Request::LockApp(locks));
            }
            // Nobody could open it the next time.
            (Purpose::LockApp(false), Err(_)) if nothing_can => {
                self.core.services.desk.send(Request::LockApp(false));
            }
            (Purpose::StopVerifying, Ok(_)) => self.stop_verifying(),
            // The person locked RuneDesk or moved on while the prompt was open.
            (Purpose::AddPasskey, _)
                if self.core.lock.is_locked() || self.screens.passkey.is_some() => {}
            (Purpose::AddPasskey, Ok(_)) => self.name_passkey(),
            (Purpose::AddPasskey, Err(_)) if nothing_can => self.name_passkey(),
            (Purpose::RemovePasskey(handle), Ok(_)) => {
                // Not only once it is gone, or RuneDesk could still lock after its last key.
                if let Shelf::Open(library) = &mut self.core.shelf {
                    let passkeys = &mut Arc::make_mut(library).passkeys;
                    passkeys.retain(|passkey| passkey.handle != handle);
                }
                self.core.services.desk.send(Request::RemovePasskey(handle));
            }
            (Purpose::StopVerifying, Err(problem)) if nothing_can => {
                // Without a way to verify, the setting would only keep people
                // from their own secrets.
                self.stop_verifying();
                Notifications::push(ctx, Notification::warning(problem.to_string()));
            }
            (Purpose::Reveal { ticket, .. }, _) if !self.screens.logins.is_revealing(ticket) => {}
            (Purpose::Reveal { id, ticket }, Ok(_)) => {
                self.core.services.desk.send(Request::Reveal { id, ticket });
            }
            (purpose, Err(problem)) => {
                if matches!(purpose, Purpose::Reveal { .. }) {
                    self.screens.logins.stop_revealing();
                }
                Notifications::push(ctx, Notification::warning(problem.to_string()));
            }
        }
    }

    fn name_passkey(&mut self) {
        let task = Task::Add { name: String::new() };
        self.screens.passkey = Some(PasskeyDialog::new(task, None));
    }

    fn stop_verifying(&self) {
        let Shelf::Open(library) = &self.core.shelf else { return };
        let before = library.settings.clone();
        let after = Settings { require_os_auth: false, ..before.clone() };
        self.core.services.desk.send(Request::ChangeSettings { before, after });
    }

    /// A paste comes back to the window that asked. The connection may
    /// have moved since then. Nothing else should get that paste.
    fn clipboard_read(&mut self, ctx: &Context, window: Window) {
        let viewport = ctx.viewport_id();
        let Some(&(connection, asked)) = self.core.clipboard_for.get(&viewport) else { return };
        let paste = ctx.input(|input| {
            input.events.iter().position(|event| {
                matches!(event, egui::Event::Paste(_) | egui::Event::PasteImage(_))
            })
        });
        if paste.is_none() && ctx.cumulative_frame_nr() < asked + CLIPBOARD_FRAMES {
            ctx.request_repaint();
            return;
        }
        self.core.clipboard_for.remove(&viewport);
        let tab = self.core.workspace.front(window).filter(|tab| {
            tab.connection == connection && tab.state.is_live() && !self.core.lock.is_locked()
        });
        // A terminal takes it from the events itself.
        if let Some(tab) = tab
            && tab.session.fields.protocol.has_terminal()
            && ctx.memory(|memory| memory.has_focus(terminal::id(tab.id)))
        {
            return;
        }
        let clip = paste.and_then(|index| {
            ctx.input_mut(|input| match input.events.remove(index) {
                egui::Event::Paste(text) => Some(Clip::Text(Secret::new(text))),
                egui::Event::PasteImage(picture) => Some(Clip::Picture(picture)),
                _ => None,
            })
        });
        if let Some(tab) = tab.filter(|tab| {
            tab.session.fields.protocol == Protocol::Rdp && ctx.input(|input| input.focused)
        }) && let Some(signal) = self.screens.panes.desktop(tab.id).copied_here(connection, clip)
        {
            self.core.send(connection, Input::Desktop(signal));
        }
    }

    /// Puts what somebody copied on a remote desktop on the clipboard here.
    fn copied_there(&mut self, ctx: &Context, connection: ConnectionId) {
        let now = self.core.now().instant;
        if let Some(tab) = self.core.workspace.owner(connection)
            && let Some(screen) = self.core.desktops.get(&tab)
            && let Some(clip) = screen.lock().take_copied()
            && !self.core.lock.is_locked()
        {
            self.screens.panes.desktop(tab).copied_there(ctx, now, connection, clip);
        }
    }

    fn perform(&mut self, ctx: &Context, action: Action, frame: Option<&eframe::Frame>) {
        let Self { core, screens, .. } = self;
        match action {
            Action::Connect(id) => core.connect(ctx, &id),
            Action::OpenLocalTerminal => {
                let tab = core.workspace.open_another(Session::local_terminal());
                core.start(tab);
            }
            Action::ShowPicker => {
                if ctx.viewport_id() != ViewportId::ROOT {
                    raise(ctx, ViewportId::ROOT);
                }
                screens.palettes.insert(Window::Main, Palette::default());
            }
            Action::New(fields) => {
                core.show(Page::Sessions);
                if screens.editor.as_mut().is_some_and(Editor::has_to_stay) {
                    return;
                }
                let form = screens.next_form();
                screens.editor = Some(Editor::create(form, fields.map(|fields| *fields)));
                screens.welcome = None;
            }
            Action::Edit(id) => {
                if ctx.viewport_id() != ViewportId::ROOT {
                    raise(ctx, ViewportId::ROOT);
                }
                core.show(Page::Sessions);
                let editor = &mut screens.editor;
                if editor.as_mut().is_some_and(|it| it.is_for(&id) || it.has_to_stay()) {
                    return;
                }
                let fields =
                    core.scene().and_then(|it| Some(it.library.session(&id)?.fields.clone()));
                let form = screens.next_form();
                screens.editor = fields.map(|fields| Editor::edit(form, id, fields));
            }
            Action::CloseEditor => screens.editor = None,
            Action::AskDelete(id) => screens.deleting = Some(id),
            Action::ToggleFavorite(id) => {
                core.services.desk.send(Request::ToggleFavorite(id));
            }
            Action::AskFolder(dialog) => screens.folder = Some(dialog),
            Action::Copy(text) => ctx.copy_text(text),
            Action::Test { ticket, host, port } => {
                let mailbox = core.services.mailbox.clone();
                core.services.runtime.spawn(async move {
                    let result = probe(&host, port).await;
                    mailbox.send(Event::Tested { ticket, result });
                });
            }
            Action::Show(page) => {
                core.show(page);
                core.check_verification();
            }
            Action::ShowWelcome => self.show_welcome(),
            Action::ShowShortcuts => screens.shortcuts = true,
            Action::StartEmpty => screens.welcome = None,
            Action::Focus(tab) => core.workspace.focus(tab),
            Action::Detach(tab, at) => self.detach(ctx, tab, at),
            Action::BringBack(window) => self.bring_back(ctx, window),
            Action::StepTab { window, forward } => core.step_tab(window, forward),
            Action::CloseTab(tab) => self.close(ctx, tab),
            Action::Retry(tab) => core.retry(tab),
            Action::AskTabName(tab) => {
                screens.tab_name = core.workspace.grid(tab).map(TabName::new);
            }
            Action::RenameTab(tab, name) => core.workspace.rename(tab, name),
            Action::Duplicate(tab) => {
                if let Some(copy) = core.workspace.duplicate(tab) {
                    core.start(copy);
                }
            }
            Action::Split(tab) => {
                core.workspace.focus(tab);
                if let Some(grid) = core.workspace.grid(tab) {
                    screens.palettes.insert(grid.window, Palette::split(tab));
                }
            }
            Action::Repeat(tab) => {
                if let Some((added, _)) = core.workspace.split(tab) {
                    core.start(added);
                }
            }
            Action::Add(tab, id) => {
                let Shelf::Open(library) = &core.shelf else { return };
                let session = match id {
                    Some(id) => library.session(&id).cloned(),
                    None => Some(Session::local_terminal()),
                };
                if let Some(session) = session {
                    let from_main = core.workspace.focused().is_some();
                    if let Some(added) = core.gather(Some(tab), session)
                        && ctx.viewport_id() != ViewportId::ROOT
                        && let Some(pane) = core.workspace.tab(added)
                    {
                        screens.panes.moved_pane(pane);
                        if from_main && core.workspace.focused().is_none() {
                            core.show(Page::Sessions);
                        }
                        ctx.request_repaint_of(ViewportId::ROOT);
                    }
                }
            }
            Action::OpenGrid(name) => core.open_grid(name),
            Action::Join(from, to, position) => {
                core.workspace.join(from, to, position);
            }
            Action::Separate(tab) => {
                if ctx.viewport_id() != ViewportId::ROOT
                    && let Some(pane) = core.workspace.tab(tab)
                {
                    screens.panes.moved_pane(pane);
                    raise(ctx, ViewportId::ROOT);
                }
                core.workspace.separate(tab);
            }
            Action::CloseGrid(tab) => {
                if let Some(grid) = core.workspace.grid(tab) {
                    let ids: Vec<_> = grid.panes().iter().map(|pane| pane.id).collect();
                    for id in ids {
                        self.close(ctx, id);
                    }
                }
            }
            Action::Zoom(tab, zoom) => {
                let Shelf::Open(library) = &core.shelf else { return };
                let Some(shown) = core.workspace.tab(tab) else { return };
                let range = match shown.session.fields.protocol {
                    Protocol::Rdp => screen::Layout::zooms(ctx.pixels_per_point()),
                    Protocol::Ssh | Protocol::Sftp | Protocol::Local => {
                        theme::terminal_zooms(&library.settings)
                    }
                };
                core.workspace.zoom(tab, zoom, range);
            }
            Action::Send(connection, input) => core.send(connection, input),
            Action::ReadClipboard(connection) => {
                core.clipboard_for
                    .insert(ctx.viewport_id(), (connection, ctx.cumulative_frame_nr()));
                ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
            }
            Action::StopConnecting(connection) => core.stop_connecting(connection),
            Action::Pick(what) => core.pick(frame, what),
            Action::PickFor(connection, remote) => {
                let which = match &remote {
                    Remote::UploadTo(_) => Local::Existing,
                    Remote::Download(from) => {
                        let name = from.name().map(|name| name.for_this_computer());
                        Local::New(name.unwrap_or_default())
                    }
                };
                let mailbox = core.services.mailbox.clone();
                let answer = move |path| mailbox.send(Event::PickedFor(connection, remote, path));
                (core.services.pick_local)(frame, which, Box::new(answer));
            }
            Action::OpenViewer(host, port, tab) => {
                if let Err(reason) = (core.services.open_viewer)(&host, port) {
                    if let Some(tab) = tab {
                        screens.panes.error(tab, reason);
                        ctx.request_repaint();
                    } else {
                        Notifications::push(ctx, Notification::error(reason));
                    }
                }
            }
            Action::ReadProfile(path) => self.read_profile(path),
            Action::ImportSshConfig => {
                let config = core.services.home.join(".ssh").join("config");
                if config.is_file() {
                    self.read_config(config);
                } else {
                    // It is somewhere else, as always on a phone.
                    core.pick(frame, Pick::SshConfig);
                }
            }
            Action::Lock => {
                self.lock(ctx);
                ctx.request_discard("replace the sessions with the lock screen");
            }
            Action::Unlock => self.verify(Purpose::Unlock),
            Action::LockApp(locks) => self.verify(Purpose::LockApp(locks)),
            Action::ForgetSecrets => {
                // Nobody was verified, so what is open there stays out of reach.
                core.close_all();
                self.placements.clear();
                core.services.desk.send(Request::ForgetSecrets);
            }
            Action::EditLogin(id) => {
                let Shelf::Open(library) = &core.shelf else { return };
                screens.logins.edit(id.and_then(|id| library.credential(&id)));
            }
            Action::Reveal { id, ticket } => {
                if core.scene().is_none_or(|scene| scene.library.settings.require_os_auth) {
                    self.verify(Purpose::Reveal { id, ticket });
                } else {
                    core.services.desk.send(Request::Reveal { id, ticket });
                }
            }
            Action::StopVerifying => self.verify(Purpose::StopVerifying),
            Action::AddPasskey => self.verify(Purpose::AddPasskey),
            Action::RemovePasskey(handle) => self.verify(Purpose::RemovePasskey(handle)),
            Action::AskPasskey(pin) => {
                if let Some(dialog) = &mut screens.passkey {
                    let work = core.ask_passkey(dialog.task(), pin);
                    dialog.wait_for(work);
                }
            }
            Action::VerifyBySystem => {
                if let Some(Task::Verify(purpose)) = self.close_passkey_dialog() {
                    self.verify_by_system(purpose);
                }
            }
            Action::ClosePasskeyDialog => {
                if let Some(Task::Verify(Purpose::Reveal { .. })) = self.close_passkey_dialog() {
                    self.screens.logins.stop_revealing();
                }
            }
            Action::LookForUpdates => core.look_for_updates(true),
            Action::ShowUpdate => {
                core.show(Page::Settings);
                screens.settings.show_update();
            }
            Action::DownloadUpdate => core.download_update(),
            Action::RestartToUpdate if core.workspace.live_count() > 0 => {
                screens.confirm_restart = true;
            }
            Action::RestartToUpdate => self.perform(ctx, Action::InstallUpdate, frame),
            Action::InstallUpdate => {
                if screens.editor.as_mut().is_some_and(Editor::has_to_stay) {
                    core.show(Page::Sessions);
                } else if let Some(tab) = screens.panes.unsaved_text(&core.workspace) {
                    core.workspace.focus(tab);
                    core.bring_forward(ctx, tab);
                } else {
                    core.install_update();
                }
            }
            Action::Library(request) => core.services.desk.send(request),
        }
    }
}

fn waiting_for_trust(tab: &Tab) -> Option<(ConnectionId, HostKeyOffer)> {
    match &tab.state {
        TabState::Waiting(Question::Trust(offer)) => Some((tab.connection, offer.clone())),
        _ => None,
    }
}

fn is_activity(event: &egui::Event) -> bool {
    use egui::Event::{Key, MouseWheel, Paste, PointerButton, PointerMoved, Text, Touch};
    matches!(
        event,
        Key { .. }
            | MouseWheel { .. }
            | Paste(_)
            | PointerButton { .. }
            | PointerMoved(_)
            | Text(_)
            | Touch { .. }
    )
}

fn inform(ctx: &Context, message: String) {
    Notifications::push(ctx, Notification::success(message));
}
