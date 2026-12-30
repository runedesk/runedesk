//! The files on a server, beside a terminal or in a tab of their own.

mod dialogs;
mod list;
mod markdown;
mod picture;
mod text;
mod transfers;

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::time::Instant;

use egui::scroll_area::ScrollBarVisibility;
use egui::{Align, Context, Key, Label, Layout, Modifiers, RichText, ScrollArea, Ui, UiBuilder};
use fastframe_ui::{
    Breadcrumb, Button, Empty, Input, Menu, MenuItem, MenuUi, Toggle, toggle_styles::Checkbox,
    tokens,
};

use super::drawer::{bar, left};
use super::icons::Icon;
use super::keys::{self, Command, Place};
use super::pane::Message as Notice;
use super::widgets::{self, count};
use super::{Action, Scene};
use crate::files::{Answer, FileName, Listing, Order, RemotePath, Ticket, Work};
use crate::model::{CredentialId, Session, SessionFields};
use crate::runtime::Input as Message;
use crate::terminal::{BASH_REPORT, Link, Place as Whereabouts, SharedTerminal};
use crate::workspace::{ConnectionId, Tab, TabId, TabState};
use dialogs::{Dialog, Wish};
use list::{Choice, List};
use picture::PictureForm;
use text::TextForm;
use transfers::{News, Transfers};

/// Messages higher than this scroll, so the list and the buttons stay in reach.
const PROBLEMS: f32 = 100.0;
const STATUS: f32 = 26.0;
/// What a shell says about itself does not include whether it waits for a command.
const CANNOT_BRING: &str = "The terminal stays in its folder, because this server does not tell \
                            whether something is running in it.";

/// Which file on the server someone is choosing one on this computer for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
    /// The folder that a file goes into.
    UploadTo(RemotePath),
    Download(RemotePath),
}

/// The files of one tab. It stays where it was when the tab connects again.
#[derive(Default)]
pub struct Browser {
    /// The attempt that every ticket below belongs to.
    connection: Option<ConnectionId>,
    /// Where that one led, and through which servers.
    route: Option<Vec<Server>>,
    tickets: u64,
    listing: Option<Listing>,
    /// Where to go the next time this can be seen and is connected.
    next: Option<Work>,
    /// Where it is going. Answers to anything before that no longer matter.
    visit: Option<(Ticket, Work)>,
    /// Whether the folder has changed while someone was opening something else.
    is_stale: bool,
    /// Why someone could not go somewhere. It matters until they go on.
    problem: Option<(String, Work)>,
    /// What else did not work. It stays until someone has read it.
    failures: Vec<String>,
    /// New folders, new names and deletions, each with what to select after it.
    changes: HashMap<Ticket, Option<FileName>>,
    list: List,
    /// A path that someone is typing.
    typed: Option<Typed>,
    /// Whether these files and the shell go to the same folders, once someone has chosen.
    follow: Option<bool>,
    /// The connection that looks up where its shell is, for as long as someone
    /// sees the files follow it.
    watched: Option<ConnectionId>,
    /// The last folder of the shell that this went to.
    followed: Option<RemotePath>,
    /// Where someone went here, until the shell is told to come along.
    lead: Option<RemotePath>,
    /// The shell is on its way. Where it was before no longer matters.
    bringing: Option<Ticket>,
    /// Why the shell did not come along.
    stayed: Option<String>,
    dialog: Option<Dialog>,
    transfers: Transfers,
    /// Whether this was on the screen in the last pass.
    is_shown: bool,
    /// Whether one of the menus above the list has the keyboard.
    menu_is_open: bool,
}

/// What a session and its jump hosts have to have in common with the last time, or
/// the files are others.
#[derive(PartialEq, Eq)]
struct Server {
    host: String,
    port: u16,
    username: Option<String>,
    credential: Option<CredentialId>,
}

impl Server {
    fn of(session: &Session) -> Self {
        let SessionFields { host, port, username, credential_id, .. } = &session.fields;
        Self {
            host: host.clone(),
            port: *port,
            username: username.clone(),
            credential: credential_id.clone(),
        }
    }

    fn route(tab: &Tab) -> Vec<Self> {
        tab.jump_hosts.iter().chain([&tab.session]).map(Self::of).collect()
    }
}

struct Typed {
    path: String,
    had_keyboard: bool,
}

/// Where the files are shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Room {
    /// Beside a terminal, which has the keyboard unless the drawer does.
    Drawer { owns_keyboard: bool },
    /// All of the pane.
    Pane,
}

impl Browser {
    /// Without a connection, a text with changes waits out of sight for the next one.
    pub fn has_dialog(&self) -> bool {
        self.dialog.is_some() && self.connection.is_some()
    }

    /// Whether changes to a text would be lost now. Then it asks about that first.
    pub fn has_to_stay(&mut self) -> bool {
        match &mut self.dialog {
            Some(Dialog::Text(text)) => text.has_to_stay(),
            _ => false,
        }
    }

    pub fn menu_is_open(&self) -> bool {
        self.menu_is_open
    }

    /// Gives the list the keyboard once it is drawn.
    pub fn take_keyboard(&mut self) {
        self.list.wants_keyboard = true;
    }

    pub fn moved(&mut self) {
        if let Some(dialog) = &mut self.dialog {
            dialog.moved();
        }
        self.list.wants_keyboard = true;
    }

    /// The files are out of sight.
    pub fn leave(&mut self, scene: &mut Scene) {
        self.watch(scene, None);
        (self.lead, self.bringing) = (None, None);
        self.list.leave();
        self.typed = None;
        (self.is_shown, self.menu_is_open) = (false, false);
    }

    /// Drops what belongs to a connection that is over. Call it in every pass,
    /// also while this is out of sight.
    pub fn keep_up(&mut self, tab: &Tab, messages: &mut VecDeque<Notice>) {
        let is_new = tab.state == TabState::Open && self.connection.is_none();
        if is_new && self.route.as_ref().is_some_and(|before| *before != Server::route(tab)) {
            // None of these files may be taken for one over there.
            let (show_hidden, follow) = (self.list.show_hidden, self.follow);
            let mut dialog = self.dialog.take();
            if let Some(Dialog::Text(text)) = &mut dialog {
                text.moved();
            }
            *self = Self { follow, dialog, ..Self::default() };
            self.list.show_hidden = show_hidden;
        }
        let is_over = tab.state != TabState::Open || self.connection != Some(tab.connection);
        if !is_over || self.connection.take().is_none() {
            return;
        }
        self.watched = None;
        let cut = self.transfers.drop_all();
        if cut > 0 {
            let name = &tab.session.fields.name;
            let message =
                format!("{name} disconnected before {} finished.", count(cut, "transfer"));
            messages.push_back(Notice::Warning(message));
        }
        match &mut self.dialog {
            Some(Dialog::Text(text)) if text.is_changed() => {
                text.disconnected();
                let message = format!(
                    "What you changed in {} is not saved. It is here again once {} is connected.",
                    text.name(),
                    tab.session.fields.name
                );
                messages.push_back(Notice::Unsaved(message));
            }
            dialog => *dialog = None,
        }
        self.next = self.here();
        (self.visit, self.problem, self.typed) = (None, None, None);
        (self.followed, self.is_stale) = (None, false);
        (self.lead, self.bringing, self.stayed) = (None, None, None);
        self.changes.clear();
    }

    /// The folder on the screen, to list it again.
    fn here(&self) -> Option<Work> {
        self.listing.as_ref().map(|listing| Work::List(Some(listing.folder.clone())))
    }

    fn ticket(&mut self) -> Ticket {
        self.tickets += 1;
        Ticket(self.tickets)
    }

    fn start(&mut self, scene: &mut Scene, tab: &Tab, work: Work) -> Ticket {
        let ticket = self.ticket();
        let order = Message::Files(Order::Start(ticket, work));
        scene.actions.push(Action::Send(tab.connection, order));
        ticket
    }

    /// Opens a picture that a program in the terminal wrote about, in `folder` unless that
    /// program is in another one.
    pub fn look(&mut self, scene: &mut Scene, tab: &Tab, link: Link, folder: Option<RemotePath>) {
        self.belong_to(tab);
        // A text may have waited for this connection.
        if self.dialog.is_none() {
            let Link { url: path, or, .. } = link;
            let name = path.rsplit(['/', '\\']).next().unwrap_or_default().to_owned();
            let ticket = self.start(scene, tab, Work::Look { path, or, folder });
            self.dialog = Some(Dialog::Picture(PictureForm::opening(name, ticket)));
        }
    }

    /// Starts a transfer with a file that someone chose on this computer.
    pub fn transfer(&mut self, remote: Remote, local: &Path) -> Option<Order> {
        let ticket = self.ticket();
        self.transfers.start(ticket, remote, local)
    }

    /// Takes in what came of an order.
    pub fn receive(&mut self, ticket: Ticket, answer: Answer, messages: &mut VecDeque<Notice>) {
        if let Some(Dialog::Picture(picture)) = &mut self.dialog
            && picture.waits_for() == Some(ticket)
        {
            return picture.arrived(answer);
        }
        if self.visit.as_ref().is_some_and(|(visit, _)| *visit == ticket) {
            return self.arrive(answer);
        }
        if let Some(name) = self.changes.remove(&ticket) {
            return self.changed(ticket, name, answer);
        }
        if self.bringing.take_if(|bringing| *bringing == ticket).is_some() {
            if let Answer::Failed(reason) = answer {
                self.stayed = Some(reason);
            }
            return;
        }
        let News { changed, failure, question, done } = self.transfers.receive(ticket, answer);
        if let Some(done) = done {
            messages.push_back(Notice::Done(done, Instant::now()));
        }
        if let Some(failure) = failure {
            if self.is_shown {
                self.failures.push(failure);
            } else {
                messages.push_back(Notice::Error(failure));
            }
        }
        if let Some(question) = question.filter(|_| !self.is_shown) {
            messages.push_back(Notice::Warning(question));
        }
        let here = self.listing.as_ref().map(|listing| &listing.folder);
        if changed.is_some() && changed.as_ref() == here {
            self.refresh();
        }
    }

    fn arrive(&mut self, answer: Answer) {
        let Some((_, work)) = self.visit.take() else { return };
        match answer {
            Answer::Listed(listing) => {
                let is_elsewhere =
                    self.listing.as_ref().is_some_and(|before| before.folder != listing.folder);
                // The shell may be on its way to somewhere else.
                let is_there =
                    self.bringing.is_none() && self.followed.as_ref() == Some(&listing.folder);
                if is_elsewhere {
                    self.stayed = None;
                    self.lead = (!is_there).then(|| listing.folder.clone());
                }
                self.list.arrive(self.listing.as_ref(), &listing);
                self.listing = Some(listing);
                self.is_stale = false;
            }
            // Whoever has started something else no longer waits for it.
            Answer::Read(preview) if self.dialog.is_none() => {
                self.dialog = Some(Dialog::Text(TextForm::new(preview)));
            }
            Answer::Picture(file) if self.dialog.is_none() => {
                let name = match &work {
                    Work::Open(path) => path.name().map(|name| name.to_string()),
                    _ => None,
                };
                let form = PictureForm::new(name.unwrap_or_default(), file);
                self.dialog = Some(Dialog::Picture(form));
            }
            Answer::Failed(reason) => self.problem = Some((reason, work)),
            _ => {}
        }
        if std::mem::take(&mut self.is_stale) {
            self.refresh();
        }
    }

    fn changed(&mut self, ticket: Ticket, name: Option<FileName>, answer: Answer) {
        let waiting = self.dialog.as_mut().filter(|dialog| dialog.is_waiting_for(ticket));
        match (answer, waiting) {
            (Answer::Failed(reason), Some(dialog)) => dialog.failed(reason),
            (Answer::Failed(reason), None) => self.failures.push(reason),
            (Answer::Changed, Some(Dialog::Text(text))) => text.ask_to_replace(),
            (_, waiting) => {
                match waiting {
                    // Someone may want to change more of it.
                    Some(Dialog::Text(text)) => text.arrived(),
                    Some(_) => self.dialog = None,
                    None => {}
                }
                if let Some(name) = name {
                    self.list.expect(name);
                }
                self.refresh();
            }
        }
    }

    /// Lists the folder again, because something in it has changed. Nobody who
    /// is on the way to somewhere else is held up by that.
    fn refresh(&mut self) {
        let here = self.here();
        let going = self.next.as_ref().or(self.visit.as_ref().map(|(_, work)| work));
        if going.is_none() || going == here.as_ref() {
            self.next = here;
        } else {
            self.is_stale = true;
        }
    }

    /// Does what someone wants, which ends whatever they wanted before.
    fn want(&mut self, work: Option<Work>) {
        self.next = work;
        self.problem = None;
    }

    fn go(&mut self, folder: RemotePath) {
        self.want(Some(Work::List(Some(folder))));
    }

    fn go_up(&mut self) {
        let parent = self.listing.as_ref().and_then(|listing| listing.folder.parent());
        if let Some(parent) = parent {
            self.go(parent);
        }
    }

    /// From now on, every ticket is for the connection that this tab has now.
    fn belong_to(&mut self, tab: &Tab) {
        if self.connection.replace(tab.connection) != Some(tab.connection) {
            self.route = Some(Server::route(tab));
        }
    }

    /// Goes where someone wants to go, or to the start.
    fn set_out(&mut self, scene: &mut Scene, tab: &Tab) {
        self.belong_to(tab);
        let is_new = self.listing.is_none() && self.visit.is_none() && self.problem.is_none();
        let next = self.next.take().or_else(|| is_new.then_some(Work::List(None)));
        if let Some(work) = next {
            if let Some((left, _)) = self.visit.take() {
                let stop = Message::Files(Order::Stop(left));
                scene.actions.push(Action::Send(tab.connection, stop));
            }
            let ticket = self.start(scene, tab, work.clone());
            self.visit = Some((ticket, work));
        }
    }

    /// Has this connection look up where its shell is, and no other one.
    fn watch(&mut self, scene: &mut Scene, connection: Option<ConnectionId>) {
        if self.watched == connection {
            return;
        }
        let mut send = |connection, is_wanted| {
            scene.actions.push(Action::Send(connection, Message::Follow(is_wanted)));
        };
        if let Some(before) = std::mem::replace(&mut self.watched, connection) {
            send(before, false);
        }
        if let Some(now) = connection {
            send(now, true);
        }
    }

    /// Goes where the shell goes, and has it come along when someone goes elsewhere here.
    fn keep_together(&mut self, scene: &mut Scene, tab: &Tab, shell: &SharedTerminal) {
        let (place, is_looked_up) = {
            let shell = shell.lock();
            (shell.place(), shell.is_looked_up())
        };
        if !is_looked_up {
            // Nobody would answer.
            self.bringing = None;
        }
        if let Some(folder) = self.lead.take() {
            if is_looked_up {
                let ticket = self.ticket();
                let order = Message::BringShell(ticket, folder);
                scene.actions.push(Action::Send(tab.connection, order));
                self.bringing = Some(ticket);
            } else if matches!(place, Whereabouts::Here(_)) {
                self.stayed = Some(CANNOT_BRING.to_owned());
            }
        }
        if self.bringing.is_none()
            && let Whereabouts::Here(folder) = place
            && self.followed.as_ref() != Some(&folder)
        {
            self.followed = Some(folder.clone());
            self.stayed = None;
            let is_here = self.listing.as_ref().is_some_and(|here| here.folder == folder);
            if !is_here || self.next.is_some() || self.visit.is_some() {
                self.go(folder);
            }
        }
    }

    /// Takes Escape, if it is meant for the list.
    pub fn is_escaped(&self, ui: &Ui, tab: TabId) -> bool {
        self.list.is_escaped(ui, tab)
    }

    /// Shows the files, beside `shell` if there is one. `keyboard` tells whether
    /// the list may have the keyboard.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        tab: &Tab,
        room: Room,
        shell: Option<&SharedTerminal>,
        keyboard: bool,
    ) {
        self.is_shown = true;
        ui.spacing_mut().item_spacing.y = 4.0;
        if tab.state != TabState::Open {
            self.leave(scene);
            return offline(ui);
        }
        let commands = if keyboard && self.list.has_keyboard(ui, tab.id) {
            keys::pressed(ui.ctx(), Place::Files)
        } else {
            Vec::new()
        };
        bar(ui, |ui| {
            if room == Room::Pane {
                self.buttons(ui, scene, tab);
            }
            if ui.available_width() >= 40.0 {
                self.address(ui);
            }
        });
        let keyboard = keyboard && !self.menu_is_open;
        if let Some(shell) = shell {
            self.following(ui, scene, shell);
        }
        self.about_problems(ui);

        let area = ui.available_rect_before_wrap();
        let footer = (area.bottom() - self.transfers.height() - STATUS).max(area.top());
        let page = ((footer - area.top()) / list::ROW) as usize;
        for command in commands {
            self.command(scene, tab, command, page);
        }
        let below = area.with_min_y(footer);
        ui.scope_builder(UiBuilder::new().max_rect(area.with_max_y(footer)), |ui| {
            self.entries(ui, scene, tab, room, keyboard);
        });
        ui.scope_builder(UiBuilder::new().max_rect(below), |ui| {
            self.transfers.show(ui, scene, tab);
            self.status(ui, scene);
        });
        // Even if the server cannot tell yet, because that may change.
        let is_watched = shell.is_some() && self.follow != Some(false);
        self.watch(scene, is_watched.then_some(tab.connection));
        match shell {
            Some(shell) if self.follows(&shell.lock().place()) => {
                self.keep_together(scene, tab, shell);
            }
            _ => self.lead = None,
        }
        self.set_out(scene, tab);
    }

    fn command(&mut self, scene: &mut Scene, tab: &Tab, command: Command, page: usize) {
        let choice = match command {
            Command::Parent => return self.go_up(),
            Command::Refresh => return self.want(self.here()),
            Command::GoTo => return self.type_path(),
            Command::Open => Choice::Open,
            Command::Rename => Choice::Rename,
            Command::Delete => Choice::Delete,
            _ => {
                if let Some(listing) = &self.listing {
                    self.list.follow(listing, command, page);
                }
                return;
            }
        };
        self.choose(scene, tab, choice);
    }

    /// Does something with the selected entry.
    fn choose(&mut self, scene: &mut Scene, tab: &Tab, choice: Choice) {
        let Some(listing) = &self.listing else { return };
        let Some(entry) = self.list.selected(listing) else { return };
        let path = listing.folder.join(&entry.name);
        match choice {
            Choice::Open => self.want(Some(Work::Open(path))),
            Choice::Download => {
                scene.actions.push(Action::PickFor(tab.connection, Remote::Download(path)));
            }
            Choice::CopyPath => {
                let text = path.exact().map_or_else(|| path.to_string(), str::to_owned);
                scene.actions.push(Action::Copy(text));
            }
            Choice::Rename => self.dialog = Some(Dialog::rename(path)),
            Choice::Delete => self.dialog = Some(Dialog::Delete { path, kind: entry.kind }),
        }
    }

    /// From right to left, before everything else.
    pub fn buttons(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab) {
        ui.spacing_mut().item_spacing.x = 4.0;
        let more = widgets::icon_button(ui, Icon::More, "More file actions", None);
        let compact = ui.available_width() < 180.0;
        let (mut upload, mut refresh) = (false, false);
        self.menu_is_open = Menu::new()
            .show(&more, |menu| {
                if compact && self.listing.is_some() {
                    upload = menu.item("Upload a file").clicked();
                    refresh = menu.item("Refresh").clicked();
                }
                self.menu(menu);
            })
            .is_some();
        let Some(listing) = &self.listing else { return };
        if !compact {
            upload = widgets::icon_button(ui, Icon::Upload, "Upload a file", None).clicked();
            refresh = widgets::icon_button(ui, Icon::Refresh, "Refresh", Some(Command::Refresh))
                .clicked();
        }
        if upload {
            let into = Remote::UploadTo(listing.folder.clone());
            scene.actions.push(Action::PickFor(tab.connection, into));
        }
        if refresh {
            self.want(self.here());
        }
    }

    fn menu(&mut self, menu: &mut MenuUi<'_>) {
        let no_folder = self.listing.is_none();
        if menu.add(MenuItem::new("New folder…").disabled(no_folder)).clicked()
            && let Some(listing) = &self.listing
        {
            self.dialog = Some(Dialog::new_folder(listing.folder.clone()));
            self.take_keyboard();
        }
        let go = MenuItem::new("Go to folder…").disabled(no_folder);
        if menu.add(with_key(go, Command::GoTo)).clicked() {
            self.type_path();
        }
        menu.separator();
        if menu.checkbox("Show hidden files", &mut self.list.show_hidden).changed() {
            self.take_keyboard();
        }
    }

    /// Whether the files and a shell in this place go together. They do from the start
    /// if that is possible. Only someone who asks for it hears why it is not.
    fn follows(&self, place: &Whereabouts) -> bool {
        let is_possible = matches!(place, Whereabouts::Pending | Whereabouts::Here(_));
        self.follow.unwrap_or(is_possible)
    }

    /// The switch that keeps the files and the shell together, and why they are not.
    fn following(&mut self, ui: &mut Ui, scene: &mut Scene, shell: &SharedTerminal) {
        let mut follows = self.follows(&shell.lock().place());
        let toggle = Toggle::new(&mut follows, "Follow the terminal").style(&Checkbox);
        let about = "The files go where the terminal goes, and the terminal goes where you go here";
        if ui.add(toggle).on_hover_text(about).changed() {
            self.follow = Some(follows);
            (self.followed, self.lead) = (None, None);
            (self.bringing, self.stayed) = (None, None);
            self.take_keyboard();
        }
        if !follows {
            return;
        }
        about_place(ui, scene, shell);
        if let Some(reason) = &self.stayed {
            widgets::note(ui, reason.as_str());
        }
    }

    /// The way to this folder, or the field for another one.
    fn address(&mut self, ui: &mut Ui) {
        left(ui, |ui| self.way(ui));
    }

    fn way(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 4.0;
        let Some(listing) = &self.listing else { return };
        if self.typed.is_some() {
            return self.path_field(ui);
        }
        let up = Button::icon_only(widgets::icon(ui, Icon::ChevronUp))
            .small()
            .accessibility_label("Parent folder")
            .disabled(listing.folder.parent().is_none());
        let up = widgets::with_key(ui.add(up), Command::Parent).clicked();
        let trail = listing.folder.trail();
        let name = |folder: &RemotePath| match folder.name() {
            Some(name) => shortened(&name.to_string()),
            None => "/".to_owned(),
        };
        let most = if ui.available_width() < 400.0 { 2 } else { 5 };
        let hidden = trail.len().saturating_sub(most);
        let mut chosen = None;
        if hidden > 0 && ui.available_width() >= 80.0 {
            let more = widgets::named(ui.add(Button::ghost("…").small()), "Folders above");
            let menu = Menu::new().max_height(320.0).show(&more, |menu| {
                for (place, folder) in trail[..hidden].iter().enumerate() {
                    if menu.item(name(folder)).clicked() {
                        chosen = Some(place);
                    }
                }
            });
            self.menu_is_open |= menu.is_some();
        }
        let way = Breadcrumb::new()
            .items(trail[hidden..].iter().map(name))
            .clickable(true)
            .id_salt("way");
        // Long names push the start of the way out of sight, not its end.
        let shown = ScrollArea::horizontal()
            .stick_to_right(true)
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| way.show(ui).clicked);
        if up {
            self.go_up();
        } else if let Some(place) = chosen.or(shown.inner.map(|place| hidden + place)) {
            self.go(trail[place].clone());
            self.take_keyboard();
        }
    }

    fn type_path(&mut self) {
        self.typed = self
            .listing
            .as_ref()
            .map(|listing| Typed { path: listing.folder.to_string(), had_keyboard: false });
    }

    fn path_field(&mut self, ui: &mut Ui) {
        let (Some(typed), Some(listing)) = (&mut self.typed, &self.listing) else { return };
        // Taken before the field can use it.
        let go = typed.had_keyboard
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        let field = Input::new(&mut typed.path)
            .small()
            .accessibility_label("Folder to go to")
            .select_all(!typed.had_keyboard)
            .show(ui)
            .response;
        // Escape takes the keyboard away too.
        let is_left = typed.had_keyboard && !field.has_focus();
        if !std::mem::replace(&mut typed.had_keyboard, true) {
            field.request_focus();
        }
        if go {
            // What is on the screen can stand for bytes that it cannot show.
            let is_same = typed.path == listing.folder.to_string();
            let typed = listing.folder.resolve(&typed.path, &listing.home);
            self.go(if is_same { listing.folder.clone() } else { typed });
        }
        if go || is_left {
            self.typed = None;
            self.take_keyboard();
        }
    }

    /// What did not work, above the entries that are still right.
    fn about_problems(&mut self, ui: &mut Ui) {
        let problem = self.problem.as_ref().filter(|_| self.listing.is_some());
        if problem.is_none() && self.failures.is_empty() {
            return;
        }
        let dismiss = |ui: &mut Ui| ui.add(Button::ghost("Dismiss").small()).clicked();
        let (mut again, mut is_read, mut read) = (None, false, None);
        ScrollArea::vertical().id_salt("problems").max_height(PROBLEMS).show(ui, |ui| {
            for (place, reason) in self.failures.iter().enumerate() {
                widgets::error(ui, reason.as_str());
                if ui.push_id(place, dismiss).inner {
                    read = Some(place);
                }
            }
            if let Some((reason, work)) = problem {
                widgets::error(ui, reason.as_str());
                ui.horizontal(|ui| {
                    if ui.add(Button::new("Try again").small()).clicked() {
                        again = Some(work.clone());
                    }
                    is_read = dismiss(ui);
                });
            }
        });
        if again.is_some() {
            self.want(again);
        } else if is_read {
            self.problem = None;
        } else if let Some(place) = read {
            self.failures.remove(place);
        }
    }

    /// The list, or why there is none.
    fn entries(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab, room: Room, keyboard: bool) {
        // It can have the keyboard before there is anything in it. Taking it only
        // then could interrupt someone who has gone back to the terminal.
        let list = self.list.area(ui, tab.id, room, keyboard);
        let Some(listing) = &self.listing else { return self.nothing_yet(ui) };
        if let Some(choice) = self.list.show(ui, listing, tab.id, &list, scene.zone) {
            self.choose(scene, tab, choice);
        }
    }

    fn nothing_yet(&mut self, ui: &mut Ui) {
        let Some((reason, again)) = &self.problem else {
            Empty::new().title("Opening the files…").show(ui, |_| {});
            return;
        };
        let again = again.clone();
        let is_start = again == Work::List(None);
        Empty::new()
            .icon(widgets::icon(ui, Icon::Folder))
            .title("The files could not be opened")
            .description(reason.as_str())
            .show(ui, |ui| {
                if ui.add(Button::new("Try again")).clicked() {
                    self.want(Some(again));
                }
                if !is_start && ui.add(Button::new("Go to the first folder")).clicked() {
                    self.want(Some(Work::List(None)));
                }
            });
    }

    /// One line about the folder and what is selected in it.
    fn status(&self, ui: &mut Ui, scene: &Scene) {
        let text = match (&self.visit, &self.listing) {
            (Some((_, Work::Open(path) | Work::List(Some(path)))), Some(_)) => {
                format!("Opening {}…", path.name().map_or("/".to_owned(), |name| name.to_string()))
            }
            (_, Some(listing)) => self.list.summary(listing, scene.zone, ui.available_width()),
            (_, None) => return,
        };
        let color = tokens(ui.ctx()).muted_foreground;
        let text = RichText::new(text).size(12.0).color(color);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(Label::new(text).truncate());
        });
    }

    pub fn dialogs(&mut self, ctx: &Context, scene: &mut Scene, tab: &Tab) {
        let Some(mut dialog) = self.dialog.take() else { return };
        match dialog.show(ctx, tab.id) {
            Wish::Stay => self.dialog = Some(dialog),
            Wish::Close => {
                if let Dialog::Picture(picture) = &dialog
                    && let Some(ticket) = picture.waits_for()
                {
                    let stop = Message::Files(Order::Stop(ticket));
                    scene.actions.push(Action::Send(tab.connection, stop));
                }
            }
            Wish::Change(work, name) => {
                let ticket = self.start(scene, tab, work);
                self.changes.insert(ticket, name);
                self.dialog = dialog.wait_for(ticket);
            }
        }
    }
}

/// Says why nothing is followed, if neither the server nor the shell tells where the
/// shell is. RuneDesk never types into it to find out.
fn about_place(ui: &mut Ui, scene: &mut Scene, shell: &SharedTerminal) {
    let place = shell.lock().place();
    match place {
        Whereabouts::Pending | Whereabouts::Here(_) => {}
        Whereabouts::Unknown => {
            widgets::note(
                ui,
                "This server does not tell which folder the shell is in, and neither does the \
                 shell. With a line in ~/.bashrc, bash does.",
            );
            if ui.add(Button::new("Copy the line for bash").small()).clicked() {
                scene.actions.push(Action::Copy(BASH_REPORT.to_owned()));
            }
        }
        Whereabouts::Somewhere(computer) => {
            let name = match computer.as_str() {
                "" => "that does not say its name".to_owned(),
                name => format!("called {}", shortened(name)),
            };
            widgets::note(
                ui,
                format!(
                    "The shell is on a computer {name}. Follow it only if these files are on \
                     that computer too."
                ),
            );
            if ui.add(Button::new("Follow it").small()).clicked() {
                shell.lock().accept_place();
            }
        }
    }
}

fn offline(ui: &mut Ui) {
    let description = "They are here again once the session is connected.";
    let icon = widgets::icon(ui, Icon::Folder);
    Empty::new().icon(icon).title("No files right now").description(description).show(ui, |_| {});
}

fn with_key(item: MenuItem<'_>, command: Command) -> MenuItem<'_> {
    match keys::shortcut(command) {
        Some(shortcut) => item.shortcut(shortcut),
        None => item,
    }
}

/// A name that fits between others.
fn shortened(name: &str) -> String {
    const MOST: usize = 28;
    if name.chars().count() <= MOST {
        return name.to_owned();
    }
    name.chars().take(MOST - 1).chain(['…']).collect()
}
