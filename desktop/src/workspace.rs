//! Open tabs: which connection each one owns, what state it is in and what
//! happens to its neighbours when it opens, splits or closes.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::RangeInclusive;

use crate::model::{Session, SessionId, TrustedKey};

/// One pane. Keeps its identity while people move around the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(u64);

/// A detached window outlives either half of a split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Window {
    #[default]
    Main,
    Detached(u64),
}

/// One connection attempt. A retry gets a new one, so late events from the
/// previous attempt no longer match anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnectionId(u64);

/// What a connection cannot decide by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// Whether this really is the server someone meant.
    Trust(HostKeyOffer),
    Secret(SecretRequest),
    /// Someone has to touch the security key that holds this key. The device
    /// itself says when that has happened.
    Touch {
        key: String,
        /// What the jump host is called that this is for. `None` if it is for the session.
        jump_host: Option<String>,
    },
}

/// The key a server identified itself with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKeyOffer {
    pub key: TrustedKey,
    /// As `ssh-keygen -l` prints it: `SHA256:` and the hash in base64.
    pub fingerprint: String,
    pub standing: Standing,
}

/// Why a server's key is not trusted yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    New,
    /// RuneDesk 0.1 knew this server but kept too little of its key to check.
    Unverified,
    /// A different key was trusted here before. Holds those fingerprints.
    Changed(Vec<String>),
}

/// Something only the person knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretRequest {
    pub kind: SecretKind,
    /// Why the last answer or the saved value did not work.
    pub problem: Option<String>,
    /// A saved value that was not used because RuneDesk was locked.
    pub saved_but_locked: bool,
    /// Whether the answer can be saved, and what to suggest.
    pub remember: Option<bool>,
    /// The jump host it is for. `None` if it is for the session itself.
    pub jump_host: Option<Box<Session>>,
}

impl SecretRequest {
    /// Asks for the first time, for something that is not saved.
    pub fn new(kind: SecretKind) -> Self {
        Self { kind, problem: None, saved_but_locked: false, remember: None, jump_host: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretKind {
    /// For the session itself, or for a shared login with this name.
    Password { credential: Option<String> },
    /// The private key a shared login should hold.
    PrivateKey { credential: String },
    /// What an encrypted key is locked with. Names the file or credential.
    Passphrase { key: String },
    /// What unlocks the security key that holds this key.
    Pin { key: String },
    /// The server asks in its own words. Each prompt says whether to show what
    /// is typed.
    Prompts { instructions: String, prompts: Vec<(String, bool)> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabState {
    Connecting,
    /// Paused until someone answers.
    Waiting(Question),
    Open,
    /// The connection never came up.
    Failed(String),
    /// The connection was up and is now over.
    Ended(Option<String>),
}

impl TabState {
    pub fn can_retry(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::Ended(_))
    }

    pub fn is_live(&self) -> bool {
        !self.can_retry()
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: TabId,
    pub window: Window,
    /// The profile as it was when this tab connected. Later edits do not apply.
    pub session: Session,
    /// The jump hosts that led there, the first one first. They were like this then, too.
    pub jump_hosts: Vec<Session>,
    pub connection: ConnectionId,
    pub state: TabState,
    /// Output received while the tab was out of sight.
    pub unread: u32,
    /// Terminal font size offset in points.
    pub zoom: i8,
    /// Tells tabs with the same profile apart. The first is 1.
    number: u32,
    /// What someone called it, for as long as it is open.
    name: Option<String>,
    /// Larger for a tab that was in front more recently.
    front: u64,
    /// Set on the right half of a split: the tab it sits beside.
    beside: Option<TabId>,
}

impl Tab {
    /// What the strip calls it.
    pub fn title(&self) -> Cow<'_, str> {
        self.name.as_deref().map_or_else(|| self.usual_title(), Cow::from)
    }

    /// What the strip calls it unless someone gave it another name.
    pub fn usual_title(&self) -> Cow<'_, str> {
        let name = self.session.fields.name.as_str();
        if self.number == 1 { name.into() } else { format!("{name} ({})", self.number).into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    Reset,
}

/// What opening a profile led to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// The profile already had a tab, which is now in front.
    Existing(TabId),
    /// A new tab that needs its connection started.
    New(TabId, ConnectionId),
}

#[derive(Default)]
pub struct Workspace {
    tabs: Vec<Tab>,
    hidden: HashSet<Window>,
    /// The pane in front in the main window. `None` while the Sessions list is in front.
    focused: Option<TabId>,
    next_id: u64,
}

impl Workspace {
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// How many sessions end together with RuneDesk.
    pub fn live_count(&self) -> usize {
        self.tabs.iter().filter(|tab| tab.state.is_live()).count()
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn focused(&self) -> Option<&Tab> {
        self.tab(self.focused?)
    }

    /// Tabs that get their own place in the strip, in order.
    pub fn strip(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().filter(|tab| tab.beside.is_none() && tab.window == Window::Main)
    }

    /// One entry per window, in the order in which they would return.
    pub fn detached(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().filter(|tab| tab.beside.is_none() && tab.window != Window::Main)
    }

    pub fn front(&self, window: Window) -> Option<&Tab> {
        if window == Window::Main {
            return self.focused();
        }
        self.tabs.iter().filter(|tab| tab.window == window).max_by_key(|tab| tab.front)
    }

    /// Both halves move. Their place in the list and their connections stay the same.
    pub fn detach(&mut self, id: TabId) -> Option<Window> {
        let entry = self.strip_entry(id)?;
        if self.tab(entry)?.window != Window::Main {
            return None;
        }
        let next = self.neighbour(entry);
        let was_in_front = self.in_front(id);
        let window = Window::Detached(self.issue_id());
        let front = self.recent_half(entry);
        for tab in &mut self.tabs {
            if tab.id == entry || tab.beside == Some(entry) {
                tab.window = window;
            }
        }
        self.focus(front);
        if was_in_front {
            self.show_neighbour(next);
        }
        Some(window)
    }

    pub fn bring_back(&mut self, window: Window) {
        if window == Window::Main {
            return;
        }
        let Some(front) = self.front(window).map(|tab| tab.id) else { return };
        for tab in &mut self.tabs {
            if tab.window == window {
                tab.window = Window::Main;
            }
        }
        self.hidden.remove(&window);
        self.focus(front);
    }

    fn neighbour(&self, entry: TabId) -> Option<TabId> {
        let mut strip = self.strip().peekable();
        let mut previous = None;
        while let Some(tab) = strip.next() {
            if tab.id == entry {
                return strip.peek().map(|next| next.id).or(previous);
            }
            previous = Some(tab.id);
        }
        None
    }

    fn show_neighbour(&mut self, entry: Option<TabId>) {
        self.focused = None;
        if let Some(entry) = entry {
            self.focus(self.recent_half(entry));
        }
    }

    /// The half of a strip entry that was in front last.
    pub fn recent_half(&self, entry: TabId) -> TabId {
        let halves = self.tab(entry).into_iter().chain(self.right_half(entry));
        halves.max_by_key(|half| half.front).map_or(entry, |half| half.id)
    }

    pub fn right_half(&self, left: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.beside == Some(left))
    }

    /// The strip entry a pane belongs to: itself, or the tab it was split from.
    pub fn strip_entry(&self, id: TabId) -> Option<TabId> {
        self.tab(id).map(|tab| tab.beside.unwrap_or(id))
    }

    pub fn is_visible(&self, id: TabId) -> bool {
        self.tab(id).is_some_and(|tab| !self.hidden.contains(&tab.window) && self.in_front(id))
    }

    fn in_front(&self, id: TabId) -> bool {
        self.tab(id).is_some_and(|tab| {
            tab.window != Window::Main
                || self.strip_entry(id)
                    == self.focused.and_then(|focused| self.strip_entry(focused))
        })
    }

    /// A covered window still has a tab in front, but nobody sees its output.
    /// Returns whether that changed.
    pub fn set_visible(&mut self, window: Window, visible: bool) -> bool {
        if !visible {
            return self.hidden.insert(window);
        }
        let changed = self.hidden.remove(&window);
        if changed && let Some(tab) = self.front(window) {
            self.focus(tab.id);
        }
        changed
    }

    /// The tab of a session that is the most alive, if it has any.
    pub fn tab_for(&self, session: &SessionId) -> Option<&Tab> {
        self.most_alive(|tab| &tab.session.id == session)
    }

    /// The tab where a profile can be opened. One that is still connected to
    /// where the profile or its jump hosts pointed before an edit is not.
    pub fn place_for(&self, session: &Session, jump_hosts: &[&Session]) -> Option<&Tab> {
        let leads_there = |tab: &Tab| {
            let is_like =
                |(then, now): (&Session, &&Session)| then.fields.signs_in_like(&now.fields);
            tab.session.fields.signs_in_like(&session.fields)
                && tab.jump_hosts.len() == jump_hosts.len()
                && tab.jump_hosts.iter().zip(jump_hosts).all(is_like)
        };
        self.most_alive(|tab| {
            tab.session.id == session.id && (tab.state.can_retry() || leads_there(tab))
        })
    }

    fn most_alive(&self, matches: impl Fn(&Tab) -> bool) -> Option<&Tab> {
        let life = |tab: &Tab| match tab.state {
            TabState::Waiting(_) => 4,
            TabState::Open => 3,
            TabState::Connecting => 2,
            TabState::Failed(_) => 1,
            TabState::Ended(_) => 0,
        };
        // Of two that are equal, the one in front, or else the first.
        let tabs = self.tabs.iter().rev().filter(|tab| matches(tab));
        tabs.max_by_key(|tab| (life(tab), self.focused == Some(tab.id)))
    }

    /// Opens a profile, or brings its existing tab to the front.
    pub fn open(&mut self, session: Session, jump_hosts: &[&Session]) -> Opened {
        if let Some(existing) = self.place_for(&session, jump_hosts).map(|tab| tab.id) {
            self.focus(existing);
            return Opened::Existing(existing);
        }
        let (id, connection) = self.add(session, 0, None);
        self.focus(id);
        Opened::New(id, connection)
    }

    /// Opens a profile in a tab of its own, even if it has one already.
    pub fn open_another(&mut self, session: Session) -> TabId {
        let (id, _) = self.add(session, 0, None);
        self.focus(id);
        id
    }

    /// Opens a second, independent connection in a tab right behind the first.
    pub fn duplicate(&mut self, id: TabId) -> Option<TabId> {
        let entry = self.strip_entry(id)?;
        let place = self.tabs.iter().position(|tab| tab.id == entry)?;
        let tab = self.tab(id)?;
        let (session, zoom) = (tab.session.clone(), tab.zoom);
        let (copy, _) = self.add(session, zoom, None);
        self.tabs[place + 1..].rotate_right(1);
        self.focus(copy);
        Some(copy)
    }

    /// Opens a second, independent connection to the same profile beside `id`.
    pub fn split(&mut self, id: TabId) -> Option<(TabId, ConnectionId)> {
        let left = self.tab(self.strip_entry(id)?)?;
        if self.right_half(left.id).is_some() {
            return None;
        }
        let (session, zoom, left) = (left.session.clone(), left.zoom, left.id);
        let added = self.add(session, zoom, Some(left));
        self.focus(added.0);
        Some(added)
    }

    fn add(&mut self, session: Session, zoom: i8, beside: Option<TabId>) -> (TabId, ConnectionId) {
        let id = TabId(self.issue_id());
        let connection = ConnectionId(self.issue_id());
        // Half of a split takes the place of the other one when that closes.
        let left = beside.and_then(|left| self.tab(left));
        let number = left.map_or_else(|| self.free_number(&session.id), |left| left.number);
        let window = left.map_or(Window::Main, |left| left.window);
        self.tabs.push(Tab {
            id,
            window,
            session,
            jump_hosts: Vec::new(),
            connection,
            state: TabState::Connecting,
            unread: 0,
            zoom,
            number,
            name: None,
            front: 0,
            beside,
        });
        (id, connection)
    }

    /// Calls a tab something else until it closes. Without a name, it gets its usual one.
    pub fn rename(&mut self, id: TabId, name: String) {
        if let Some(tab) = self.strip_entry(id).and_then(|entry| self.tab_mut(entry)) {
            tab.name = (!name.is_empty()).then_some(name);
        }
    }

    fn free_number(&self, session: &SessionId) -> u32 {
        let is_taken =
            |number| self.tabs.iter().any(|tab| tab.session.id == *session && tab.number == number);
        (1..).find(|number| !is_taken(*number)).unwrap_or(1)
    }

    fn issue_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn show_sessions(&mut self) {
        self.focused = None;
    }

    pub fn focus(&mut self, id: TabId) {
        let Some(tab) = self.tab(id) else { return };
        let visible = !self.hidden.contains(&tab.window);
        if tab.window == Window::Main {
            self.focused = Some(id);
        }
        let entry = self.strip_entry(id);
        let now = self.issue_id();
        for tab in &mut self.tabs {
            if tab.id == id {
                tab.front = now;
            }
            if visible && Some(tab.beside.unwrap_or(tab.id)) == entry {
                tab.unread = 0;
            }
        }
    }

    /// Closes one pane. The other half of a split stays open and takes focus,
    /// and closing the last tab returns to the Sessions list.
    pub fn close(&mut self, id: TabId) -> Option<ConnectionId> {
        let index = self.tabs.iter().position(|tab| tab.id == id)?;
        let in_front = self.in_front(id);
        let neighbour = self.neighbour(id);
        let closed = self.tabs.remove(index);

        let survivor = closed.beside.or_else(|| {
            let right = self.tabs.iter().position(|tab| tab.beside == Some(id))?;
            let mut right = self.tabs.remove(right);
            right.beside = None;
            right.name.clone_from(&closed.name);
            let right_id = right.id;
            self.tabs.insert(index, right);
            Some(right_id)
        });
        if closed.window != Window::Main {
            if survivor.is_none() {
                self.hidden.remove(&closed.window);
            }
        } else if in_front {
            self.show_neighbour(survivor.or(neighbour));
        }
        Some(closed.connection)
    }

    /// Goes on after an answer. Returns whether that attempt was waiting for one.
    pub fn resume(&mut self, connection: ConnectionId) -> bool {
        let tab = self.owner(connection).and_then(|id| self.tab_mut(id));
        let waiting = tab.filter(|tab| matches!(tab.state, TabState::Waiting(_)));
        waiting.map(|tab| tab.state = TabState::Connecting).is_some()
    }

    /// Starts a fresh attempt for a failed or ended tab, with the given profile.
    pub fn retry(&mut self, id: TabId, session: Session) -> Option<ConnectionId> {
        let connection = ConnectionId(self.issue_id());
        let tab = self.tab_mut(id).filter(|tab| tab.state.can_retry())?;
        tab.connection = connection;
        tab.session = session;
        tab.state = TabState::Connecting;
        Some(connection)
    }

    /// Notes how the connection of a tab gets there, once that is known.
    pub fn set_jump_hosts(&mut self, id: TabId, jump_hosts: Vec<Session>) {
        if let Some(tab) = self.tab_mut(id) {
            tab.jump_hosts = jump_hosts;
        }
    }

    /// The tab a connection belongs to, unless that attempt is over.
    pub fn owner(&self, connection: ConnectionId) -> Option<TabId> {
        let current = |tab: &&Tab| tab.connection == connection && tab.state.is_live();
        self.tabs.iter().find(current).map(|tab| tab.id)
    }

    /// Applies a state change reported by a connection. Returns the tab it
    /// changed, or `None` when the attempt is no longer current.
    pub fn set_state(&mut self, connection: ConnectionId, state: TabState) -> Option<TabId> {
        let id = self.owner(connection)?;
        self.tab_mut(id)?.state = state;
        Some(id)
    }

    /// Counts output that arrived while its tab was out of sight.
    pub fn note_output(&mut self, connection: ConnectionId) {
        let Some(id) = self.owner(connection) else { return };
        if self.is_visible(id) {
            return;
        }
        if let Some(tab) = self.tab_mut(id) {
            tab.unread = tab.unread.saturating_add(1);
        }
    }

    /// Changes the size of the text. `range` holds the offsets that still make
    /// a difference.
    pub fn zoom(&mut self, id: TabId, zoom: Zoom, range: RangeInclusive<i8>) {
        let Some(tab) = self.tab_mut(id) else { return };
        let clamp = |offset: i8| offset.clamp(*range.start(), *range.end());
        tab.zoom = match zoom {
            Zoom::In => clamp(clamp(tab.zoom) + 1),
            Zoom::Out => clamp(clamp(tab.zoom) - 1),
            Zoom::Reset => 0,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionDraft;

    fn session(name: &str) -> Session {
        let mut fields = SessionDraft::new().fields;
        fields.name = name.into();
        Session {
            id: name.into(),
            fields,
            forwards: Vec::new(),
            last_used_at: None,
            created_at: 0,
            updated_at: 0,
            missing_credential: None,
        }
    }

    fn open(workspace: &mut Workspace, name: &str) -> (TabId, ConnectionId) {
        match workspace.open(session(name), &[]) {
            Opened::New(tab, connection) => (tab, connection),
            Opened::Existing(_) => panic!("{name} was already open"),
        }
    }

    fn focused(workspace: &Workspace) -> Option<TabId> {
        workspace.focused().map(|tab| tab.id)
    }

    #[test]
    fn a_session_is_as_alive_as_the_livelier_half_of_its_split() {
        use TabState::{Connecting, Ended, Failed, Open, Waiting};
        let waiting = || {
            let kind = SecretKind::Password { credential: None };
            Waiting(Question::Secret(SecretRequest::new(kind)))
        };
        let order = [Ended(None), Failed(String::new()), Connecting, Open, waiting()];
        for (index, livelier) in order.iter().enumerate() {
            for other in &order[..index] {
                for (left_state, right_state) in [(livelier, other), (other, livelier)] {
                    let mut workspace = Workspace::default();
                    let (left, first) = open(&mut workspace, "a");
                    let (right, second) = workspace.split(left).unwrap();
                    workspace.set_state(first, left_state.clone());
                    workspace.set_state(second, right_state.clone());
                    let expected = if left_state == livelier { left } else { right };
                    assert_eq!(workspace.tab_for(&"a".into()).unwrap().id, expected);
                }
            }
        }
    }

    #[test]
    fn connecting_again_focuses_the_existing_tab() {
        let mut workspace = Workspace::default();
        let (first, _) = open(&mut workspace, "a");
        open(&mut workspace, "b");
        workspace.show_sessions();
        assert_eq!(workspace.open(session("a"), &[]), Opened::Existing(first));
        assert_eq!(focused(&workspace), Some(first));
        assert_eq!(workspace.tabs().len(), 2);
    }

    #[test]
    fn a_copy_opens_right_behind_its_tab_and_has_a_number() {
        let titles = |workspace: &Workspace| -> Vec<String> {
            workspace.strip().map(|tab| tab.title().into_owned()).collect()
        };
        let mut workspace = Workspace::default();
        let (first, connection) = open(&mut workspace, "a");
        open(&mut workspace, "b");
        let second = workspace.duplicate(first).unwrap();
        assert_eq!(focused(&workspace), Some(second));
        assert_ne!(workspace.tab(second).unwrap().connection, connection);
        assert_eq!(titles(&workspace), ["a", "a (2)", "b"]);

        // Half of a split is copied into a tab too, and takes the name of a closed half.
        let (half, _) = workspace.split(second).unwrap();
        workspace.duplicate(half).unwrap();
        assert_eq!(titles(&workspace), ["a", "a (2)", "a (3)", "b"]);
        workspace.close(second);
        workspace.close(first);
        assert_eq!(titles(&workspace), ["a (2)", "a (3)", "b"], "a name stays what it was");
        workspace.open_another(session("a"));
        assert_eq!(titles(&workspace), ["a (2)", "a (3)", "b", "a"]);
    }

    #[test]
    fn a_name_stays_until_the_tab_closes() {
        let title = |workspace: &Workspace, id| workspace.tab(id).unwrap().title().into_owned();
        let mut workspace = Workspace::default();
        let (first, connection) = open(&mut workspace, "a");
        workspace.rename(first, "logs".into());
        assert_eq!(title(&workspace, first), "logs");
        let copy = workspace.duplicate(first).unwrap();
        assert_eq!(title(&workspace, copy), "a (2)", "the name is of that one tab");

        // Both halves of a split have one name, whichever is left.
        let (right, _) = workspace.split(first).unwrap();
        workspace.rename(right, "both".into());
        assert_eq!(title(&workspace, first), "both");
        workspace.close(first);
        assert_eq!(title(&workspace, right), "both");

        workspace.rename(right, String::new());
        assert_eq!(title(&workspace, right), "a");
        workspace.rename(copy, "again".into());
        let id = workspace.tab(copy).unwrap().connection;
        workspace.set_state(id, TabState::Ended(None));
        workspace.retry(copy, session("a")).unwrap();
        assert_eq!(title(&workspace, copy), "again");
        assert_ne!(connection, id);
    }

    #[test]
    fn a_profile_that_moved_does_not_open_in_a_tab_that_is_still_elsewhere() {
        let mut workspace = Workspace::default();
        let (old, connection) = open(&mut workspace, "a");
        let mut moved = session("a");
        moved.fields.name = "renamed".into();
        assert_eq!(workspace.open(moved.clone(), &[]), Opened::Existing(old));
        moved.fields.host = "elsewhere.example".into();
        let Opened::New(new, second) = workspace.open(moved.clone(), &[]) else { panic!() };
        assert_ne!(new, old);
        workspace.set_state(second, TabState::Ended(None));
        workspace.set_state(connection, TabState::Open);
        assert_eq!(workspace.open(moved.clone(), &[]), Opened::Existing(new), "that one is free");
        workspace.close(new);
        workspace.set_state(connection, TabState::Failed("refused".into()));
        assert_eq!(workspace.open(moved, &[]), Opened::Existing(old));
    }

    #[test]
    fn a_jump_host_that_moved_leads_elsewhere_as_well() {
        let mut workspace = Workspace::default();
        let (tab, connection) = open(&mut workspace, "a");
        let gate = session("gate");
        workspace.set_jump_hosts(tab, vec![gate.clone()]);
        workspace.set_state(connection, TabState::Open);
        let mut moved = gate.clone();
        moved.fields.name = "renamed".into();
        let finds = |workspace: &Workspace, jump_hosts: &[&Session]| {
            workspace.place_for(&session("a"), jump_hosts).map(|tab| tab.id)
        };
        assert_eq!(finds(&workspace, &[&moved]), Some(tab));
        moved.fields.host = "elsewhere.example".into();
        for jump_hosts in [&[&moved] as &[&Session], &[&moved, &gate], &[]] {
            assert_eq!(finds(&workspace, jump_hosts), None, "{jump_hosts:?}");
        }
    }

    #[test]
    fn a_session_is_as_alive_as_its_liveliest_tab() {
        let mut workspace = Workspace::default();
        let (left, left_connection) = open(&mut workspace, "a");
        let (right, right_connection) = workspace.split(left).unwrap();
        workspace.set_state(right_connection, TabState::Open);
        workspace.set_state(left_connection, TabState::Ended(None));
        let id = SessionId::from("a");
        assert_eq!(workspace.tab_for(&id).map(|tab| tab.id), Some(right));
        assert_eq!(workspace.open(session("a"), &[]), Opened::Existing(right));
    }

    #[test]
    fn of_two_tabs_as_alive_the_one_in_front_stays_there() {
        let mut workspace = Workspace::default();
        let (first, _) = open(&mut workspace, "a");
        let second = workspace.duplicate(first).unwrap();
        assert_eq!(focused(&workspace), Some(second));
        assert_eq!(workspace.open(session("a"), &[]), Opened::Existing(second));
        workspace.show_sessions();
        assert_eq!(workspace.open(session("a"), &[]), Opened::Existing(first));
    }

    #[test]
    fn the_strip_remembers_which_half_was_in_front() {
        let mut workspace = Workspace::default();
        let (left, _) = open(&mut workspace, "a");
        assert_eq!(workspace.recent_half(left), left);
        let (right, _) = workspace.split(left).unwrap();
        workspace.show_sessions();
        assert_eq!(workspace.recent_half(left), right);
        workspace.focus(left);
        workspace.show_sessions();
        assert_eq!(workspace.recent_half(left), left);
    }

    #[test]
    fn a_split_is_an_independent_connection_in_one_strip_entry() {
        let mut workspace = Workspace::default();
        let (left, left_connection) = open(&mut workspace, "a");
        let (right, right_connection) = workspace.split(left).unwrap();
        assert_ne!(left_connection, right_connection);
        assert_eq!(workspace.strip().count(), 1);
        assert!(workspace.is_visible(left) && workspace.is_visible(right));
        assert_eq!(workspace.split(right), None, "a split has two halves at most");
    }

    #[test]
    fn closing_either_half_keeps_the_other() {
        for close_left in [true, false] {
            let mut workspace = Workspace::default();
            open(&mut workspace, "before");
            let (left, _) = open(&mut workspace, "a");
            let (right, _) = workspace.split(left).unwrap();
            open(&mut workspace, "after");
            workspace.focus(left);
            let (closed, kept) = if close_left { (left, right) } else { (right, left) };
            workspace.close(closed).unwrap();
            assert_eq!(focused(&workspace), Some(kept));
            assert_eq!(workspace.right_half(kept).map(|tab| tab.id), None);
            let strip: Vec<_> = workspace.strip().map(|tab| tab.id).collect();
            assert_eq!((strip.len(), strip[1]), (3, kept), "the survivor keeps the place");
        }
    }

    #[test]
    fn closing_the_last_tab_returns_to_sessions() {
        let mut workspace = Workspace::default();
        let (first, _) = open(&mut workspace, "a");
        let (second, _) = open(&mut workspace, "b");
        workspace.close(second);
        assert_eq!(focused(&workspace), Some(first));
        workspace.close(first);
        assert_eq!(focused(&workspace), None);
        assert_eq!(workspace.close(first), None, "closing twice is harmless");
    }

    #[test]
    fn closing_a_background_tab_leaves_focus_alone() {
        let mut workspace = Workspace::default();
        let (first, _) = open(&mut workspace, "a");
        open(&mut workspace, "b");
        workspace.show_sessions();
        workspace.close(first);
        assert_eq!(focused(&workspace), None);
    }

    #[test]
    fn events_from_an_old_attempt_are_ignored() {
        let mut workspace = Workspace::default();
        let (tab, first) = open(&mut workspace, "a");
        assert_eq!(workspace.retry(tab, session("a")), None, "still connecting");
        workspace.set_state(first, TabState::Failed("timed out".into()));
        let second = workspace.retry(tab, session("a")).unwrap();
        assert_eq!(workspace.set_state(first, TabState::Open), None);
        assert_eq!(workspace.tab(tab).unwrap().state, TabState::Connecting);
        assert_eq!(workspace.set_state(second, TabState::Open), Some(tab));
        workspace.close(tab);
        assert_eq!(workspace.set_state(second, TabState::Ended(None)), None);
    }

    #[test]
    fn a_failure_is_not_overwritten_by_its_own_late_events() {
        let mut workspace = Workspace::default();
        let (tab, connection) = open(&mut workspace, "a");
        workspace.set_state(connection, TabState::Failed("refused".into()));
        workspace.set_state(connection, TabState::Ended(None));
        assert_eq!(workspace.tab(tab).unwrap().state, TabState::Failed("refused".into()));
    }

    #[test]
    fn unread_counts_only_hidden_output_and_clear_on_focus() {
        let mut workspace = Workspace::default();
        let (first, connection) = open(&mut workspace, "a");
        workspace.note_output(connection);
        assert_eq!(workspace.tab(first).unwrap().unread, 0);
        workspace.show_sessions();
        workspace.note_output(connection);
        workspace.note_output(connection);
        assert_eq!(workspace.tab(first).unwrap().unread, 2);
        workspace.focus(first);
        assert_eq!(workspace.tab(first).unwrap().unread, 0);
    }

    #[test]
    fn a_split_goes_and_comes_back_in_one_piece() {
        let mut workspace = Workspace::default();
        let (before, _) = open(&mut workspace, "before");
        let (left, first) = open(&mut workspace, "a");
        let (right, second) = workspace.split(left).unwrap();
        let (after, _) = open(&mut workspace, "after");
        workspace.focus(right);
        let window = workspace.detach(left).unwrap();
        assert_eq!(focused(&workspace), Some(after));
        assert_eq!(workspace.front(window).unwrap().id, right);
        assert!(workspace.is_visible(left) && workspace.is_visible(right));
        assert_eq!(workspace.detach(right), None);
        assert_eq!(workspace.open(session("a"), &[]), Opened::Existing(left));
        assert_eq!(workspace.front(window).unwrap().id, left);
        assert_eq!(focused(&workspace), Some(after));
        workspace.bring_back(window);
        assert_eq!(workspace.strip().map(|tab| tab.id).collect::<Vec<_>>(), [before, left, after]);
        assert_eq!(focused(&workspace), Some(left));
        assert_eq!(workspace.right_half(left).unwrap().id, right);
        assert_eq!((workspace.owner(first), workspace.owner(second)), (Some(left), Some(right)));
    }

    #[test]
    fn the_last_half_closes_its_window_and_leaves_the_others_alone() {
        for close_left in [false, true] {
            let mut workspace = Workspace::default();
            let (left, _) = open(&mut workspace, "a");
            let (other, _) = open(&mut workspace, "b");
            let window = workspace.detach(left).unwrap();
            let (right, _) = workspace.split(left).unwrap();
            workspace.rename(right, "logs".into());
            assert_eq!(focused(&workspace), Some(other));
            let second = workspace.detach(other).unwrap();
            assert_eq!(focused(&workspace), None);
            assert_ne!(window, second);
            let (closed, kept) = if close_left { (left, right) } else { (right, left) };
            workspace.close(closed);
            assert_eq!(workspace.front(window).unwrap().id, kept);
            assert_eq!(workspace.front(window).unwrap().title(), "logs");
            let copy = workspace.duplicate(kept).unwrap();
            assert_eq!(workspace.tab(copy).unwrap().title(), "a (2)");
            workspace.close(kept);
            assert!(workspace.front(window).is_none());
            assert_eq!(workspace.detached().count(), 1);
            assert_eq!(focused(&workspace), Some(copy));
        }
    }

    #[test]
    fn only_a_window_in_sight_reads_its_output() {
        let mut workspace = Workspace::default();
        let (tab, connection) = open(&mut workspace, "a");
        workspace.show_sessions();
        workspace.note_output(connection);
        let window = workspace.detach(tab).unwrap();
        workspace.note_output(connection);
        assert_eq!(workspace.tab(tab).unwrap().unread, 0);
        workspace.set_visible(window, false);
        workspace.note_output(connection);
        assert_eq!(workspace.tab(tab).unwrap().unread, 1);
        workspace.set_visible(window, true);
        assert_eq!(workspace.tab(tab).unwrap().unread, 0);
        assert_eq!(focused(&workspace), None);
    }

    #[test]
    fn zoom_stays_in_range() {
        let mut workspace = Workspace::default();
        let (tab, _) = open(&mut workspace, "a");
        let mut zoom = |steps: usize, zoom: Zoom, range: RangeInclusive<i8>| {
            (0..steps).for_each(|_| workspace.zoom(tab, zoom, range.clone()));
            workspace.tab(tab).unwrap().zoom
        };
        assert_eq!(zoom(40, Zoom::In, -5..=15), 15);
        assert_eq!(zoom(40, Zoom::Out, -5..=15), -5);
        assert_eq!(zoom(1, Zoom::In, -5..=15), -4, "the first step back already counts");
        // The base size changed in the settings.
        assert_eq!(zoom(1, Zoom::In, -1..=19), 0);
        assert_eq!(zoom(1, Zoom::Reset, -5..=15), 0);
    }
}
