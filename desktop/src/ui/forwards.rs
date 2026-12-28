//! Port forwards of one connection: which ones are saved, and which ones run.

use std::collections::VecDeque;

use egui::{Context, FontId, Id, Label, RichText, ScrollArea, Ui};
use fastframe_ui::{
    AlertDialog, AlertDialogAction, Button, Dialog as Window, Empty, Input, Menu, MenuItem, tokens,
};

use super::drawer::{bar, left};
use super::icons::Icon;
use super::pane::Message as Notice;
use super::widgets::{self, count, field};
use super::{Action, Scene};
use crate::forward::{Order, State};
use crate::librarian::Request;
use crate::model::{ForwardDirection, ForwardDraft, ForwardField, ForwardId, ForwardRule};
use crate::runtime::Input as Message;
use crate::workspace::{ConnectionId, Tab, TabState};

/// The forwards of one tab.
#[derive(Default)]
pub struct Forwards {
    /// The attempt that everything in `live` belongs to.
    connection: Option<ConnectionId>,
    live: Vec<Live>,
    /// How many the connection has taken along so far.
    cut_off: usize,
    dialog: Option<Dialog>,
    wants_keyboard: bool,
    menu_is_open: bool,
}

/// A forward that someone started on this connection.
struct Live {
    /// What it does, even if the saved one says something else by now.
    rule: ForwardRule,
    stage: Stage,
}

#[derive(Clone, PartialEq, Eq)]
enum Stage {
    Starting,
    Running {
        connections: usize,
        problem: Option<String>,
    },
    Stopping,
    /// It does not run, for this reason.
    Failed(String),
}

enum Dialog {
    Edit(Box<Form>),
    Delete(ForwardRule),
}

/// What someone does with a forward.
#[derive(Clone, Copy)]
enum Choice {
    Start,
    Stop,
    Edit,
    Delete,
}

impl Forwards {
    pub fn has_dialog(&self) -> bool {
        self.dialog.is_some()
    }

    /// The save did not go through. Returns whether the form was waiting for it.
    pub fn save_failed(&mut self, reason: &str) -> bool {
        let Some(Dialog::Edit(form)) = &mut self.dialog else { return false };
        let was_saving = form.saving.take().is_some();
        if was_saving {
            form.failure = Some(reason.to_owned());
        }
        was_saving
    }

    pub fn menu_is_open(&self) -> bool {
        self.menu_is_open
    }

    /// This is out of sight.
    pub fn leave(&mut self) {
        (self.wants_keyboard, self.menu_is_open) = (false, false);
    }

    /// Gives the first button the keyboard once it is drawn.
    pub fn take_keyboard(&mut self) {
        self.wants_keyboard = true;
    }

    /// How many are at work, or about to be.
    pub fn running(&self) -> usize {
        self.live.iter().filter(|live| live.is_running()).count()
    }

    /// Drops what belongs to a connection that is over. Call it in every pass,
    /// also while this is out of sight.
    pub fn keep_up(&mut self, tab: &Tab, messages: &mut VecDeque<Notice>) {
        let is_over = tab.state != TabState::Open || self.connection != Some(tab.connection);
        if !is_over || self.connection.take().is_none() {
            return;
        }
        let cut_off = std::mem::take(&mut self.cut_off) + self.running();
        self.live.clear();
        if cut_off > 0 {
            let name = &tab.session.fields.name;
            let message =
                format!("{name} is no longer connected, so {} stopped.", count(cut_off, "forward"));
            messages.push_back(Notice::Warning(message));
        }
    }

    /// Takes in how one of them is doing.
    pub fn receive(&mut self, id: &ForwardId, state: State) {
        let Some(place) = self.live.iter().position(|live| live.rule.id == *id) else { return };
        let live = &mut self.live[place];
        match state {
            State::Running { connections, problem } => {
                // It goes on until it says that it has stopped.
                if live.stage != Stage::Stopping {
                    live.stage = Stage::Running { connections, problem };
                }
            }
            State::Failed(reason) => live.stage = Stage::Failed(reason),
            State::Stopped => {
                // Nobody asked for that, so the connection is about to end.
                self.cut_off += usize::from(live.stage != Stage::Stopping);
                self.live.remove(place);
            }
        }
    }

    pub fn buttons(&mut self, ui: &mut Ui, scene: &Scene, tab: &Tab) {
        // One that is not in the library any more has nowhere to keep them.
        if scene.library.session(&tab.session.id).is_none() {
            return;
        }
        let new = widgets::icon_button(ui, Icon::Plus, "New forward", None);
        if std::mem::take(&mut self.wants_keyboard) {
            new.request_focus();
        }
        if new.clicked() {
            self.dialog = Some(Dialog::Edit(Box::new(Form::new(None))));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab) {
        self.menu_is_open = false;
        if tab.state != TabState::Open {
            self.leave();
            let description = "Forwards run on a connection. Start them once there is one again.";
            Empty::new()
                .icon(widgets::icon(ui, Icon::Forward))
                .title("Not connected")
                .description(description)
                .show(ui, |_| {});
            return;
        }
        self.connection = Some(tab.connection);
        let saved = scene.library.session(&tab.session.id).map(|session| &session.forwards[..]);
        let saved = saved.unwrap_or_default();
        let is_saved = |live: &&Live| saved.iter().any(|rule| rule.id == live.rule.id);
        let unsaved = self.live.iter().filter(|live| !is_saved(live) && live.is_running());
        let unsaved = unsaved.map(|live| live.rule.clone());
        let rules: Vec<_> = saved.iter().cloned().chain(unsaved).collect();
        if rules.is_empty() {
            return self.nothing(ui, scene, tab);
        }
        let mut chosen = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for rule in rules {
                let live = self.live.iter().find(|live| live.rule.id == rule.id);
                let shown = ui.push_id(rule.id.as_str(), |ui| show_rule(ui, &rule, live));
                let row = shown.inner;
                if row.has_new_focus {
                    shown.response.scroll_to_me(None);
                }
                self.menu_is_open |= row.menu_is_open;
                if let Some(choice) = row.choice {
                    chosen = Some((rule, choice));
                }
                ui.add_space(10.0);
            }
        });
        if let Some((rule, choice)) = chosen {
            self.choose(scene, tab, rule, choice);
        }
    }

    fn nothing(&mut self, ui: &mut Ui, scene: &Scene, tab: &Tab) {
        let can_add = scene.library.session(&tab.session.id).is_some();
        let description = if can_add {
            "A forward makes a port on one side lead to a service that the other side can reach."
        } else {
            "This session is no longer in the library, so there is nowhere to save one."
        };
        Empty::new()
            .icon(widgets::icon(ui, Icon::Forward))
            .title("No forwards yet")
            .description(description)
            .show(ui, |ui| {
                if can_add && ui.add(Button::new("Add a forward")).clicked() {
                    self.dialog = Some(Dialog::Edit(Box::new(Form::new(None))));
                }
            });
    }

    fn choose(&mut self, scene: &mut Scene, tab: &Tab, rule: ForwardRule, choice: Choice) {
        let order = match choice {
            Choice::Start => {
                self.live.retain(|live| live.rule.id != rule.id);
                self.live.push(Live { rule: rule.clone(), stage: Stage::Starting });
                Order::Start(rule)
            }
            Choice::Stop => {
                let live = self.live.iter_mut().find(|live| live.rule.id == rule.id);
                if let Some(live) = live {
                    live.stage = Stage::Stopping;
                }
                Order::Stop(rule.id)
            }
            Choice::Edit => {
                return self.dialog = Some(Dialog::Edit(Box::new(Form::new(Some(&rule)))));
            }
            Choice::Delete => return self.dialog = Some(Dialog::Delete(rule)),
        };
        scene.actions.push(Action::Send(tab.connection, Message::Forward(order)));
    }

    pub fn dialogs(&mut self, ctx: &Context, scene: &mut Scene, tab: &Tab) {
        let session = || tab.session.id.clone();
        let saved = scene.library.session(&tab.session.id);
        self.dialog.take_if(|dialog| {
            let Dialog::Edit(form) = dialog else { return false };
            let is_saved = |rule| saved.is_some_and(|session| session.forwards.contains(rule));
            form.saving.as_ref().is_some_and(is_saved)
        });
        let request = match &mut self.dialog {
            None => return,
            Some(Dialog::Edit(form)) => match form.show(ctx) {
                Wish::Stay => return,
                Wish::Close => None,
                Wish::Save(rule) => {
                    (form.saving, form.failure) = (Some(rule.clone()), None);
                    let request = Request::SaveForward(session(), rule);
                    return scene.actions.push(Action::Library(request));
                }
            },
            Some(Dialog::Delete(rule)) => match confirm_delete(ctx, rule) {
                None => return,
                Some(false) => None,
                Some(true) => Some(Request::DeleteForward(session(), rule.id.clone())),
            },
        };
        self.dialog = None;
        scene.actions.extend(request.map(Action::Library));
    }
}

impl Live {
    fn is_running(&self) -> bool {
        !matches!(self.stage, Stage::Failed(_))
    }
}

struct Row {
    choice: Option<Choice>,
    menu_is_open: bool,
    has_new_focus: bool,
}

/// One forward: what it is called, what it does and how it is doing.
fn show_rule(ui: &mut Ui, saved: &ForwardRule, live: Option<&Live>) -> Row {
    let running = live.filter(|live| live.is_running());
    let rule = running.map_or(saved, |live| &live.rule);
    let name = title(rule);
    let mut row = Row { choice: None, menu_is_open: false, has_new_focus: false };
    bar(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let more = widgets::icon_button(ui, Icon::More, &format!("More actions for {name}"), None);
        let menu = Menu::new().show(&more, |menu| {
            // It would not be what runs any more.
            let edit = MenuItem::new("Edit…").disabled(running.is_some());
            if menu.add(edit).clicked() {
                row.choice = Some(Choice::Edit);
            }
            let delete = MenuItem::new("Delete…").destructive().disabled(running.is_some());
            if menu.add(delete).clicked() {
                row.choice = Some(Choice::Delete);
            }
        });
        row.menu_is_open = menu.is_some();
        // Always one button in the same place, so it keeps the keyboard.
        let (text, choice) = match running {
            Some(_) => ("Stop", Choice::Stop),
            None => ("Start", Choice::Start),
        };
        let button = ui.add(Button::new(text).small());
        row.has_new_focus = more.gained_focus() || button.gained_focus();
        if widgets::named(button, &format!("{text} {name}")).clicked() {
            row.choice = Some(choice);
        }
        left(ui, |ui| ui.add(Label::new(RichText::new(&name).size(13.5).strong()).truncate()));
    });

    let theme = tokens(ui.ctx());
    let way = format!("{} → {}", rule.listens_at(), rule.leads_to());
    let way = RichText::new(way).font(FontId::monospace(12.0));
    ui.add(Label::new(way).truncate());
    let small = |text: String, color| RichText::new(text).size(12.0).color(color);
    let side = match rule.direction {
        ForwardDirection::Local => "this computer",
        ForwardDirection::Remote => "the server",
    };
    let (status, color) = match running.map(|live| &live.stage) {
        None | Some(Stage::Failed(_)) => {
            (format!("Not running · listens on {side}"), theme.muted_foreground)
        }
        Some(Stage::Starting) => (format!("Starting on {side}…"), theme.warning.background),
        Some(Stage::Stopping) => ("Stopping…".to_owned(), theme.warning.background),
        Some(Stage::Running { connections, .. }) => (
            format!("Running on {side} · {}", count(*connections, "connection")),
            theme.success.background,
        ),
    };
    ui.label(small(status, color));
    if running.is_some() && rule != saved {
        widgets::note(ui, "It was changed since. Stop it and start it again to use the change.");
    }
    if rule.is_exposed() {
        ui.label(small("Other computers can use it too.".to_owned(), theme.warning.background));
    }
    let stage = live.filter(|live| live.rule == *rule).map(|live| &live.stage);
    if let Some(Stage::Failed(reason) | Stage::Running { problem: Some(reason), .. }) = stage {
        widgets::error(ui, reason.as_str());
    }
    row
}

fn title(rule: &ForwardRule) -> String {
    rule.name.clone().unwrap_or_else(|| format!("Port {}", rule.bind_port))
}

/// Returns the answer once there is one.
fn confirm_delete(ctx: &Context, rule: &ForwardRule) -> Option<bool> {
    let mut open = true;
    let answer = AlertDialog::new("delete-forward")
        .title(format!("Delete {}?", title(rule)))
        .description("It is removed from this session. This cannot be undone.")
        .confirm()
        .destructive()
        .ok_text("Delete forward")
        .show(ctx, &mut open);
    match answer.action {
        Some(AlertDialogAction::Ok) => Some(true),
        _ if open => None,
        _ => Some(false),
    }
}

/// A forward that someone is writing down.
struct Form {
    id: ForwardId,
    is_new: bool,
    draft: ForwardDraft,
    problems: Vec<(ForwardField, &'static str)>,
    /// The field that gets the keyboard next.
    next: Option<ForwardField>,
    /// What the library was asked to save.
    saving: Option<ForwardRule>,
    failure: Option<String>,
}

enum Wish {
    Stay,
    Close,
    Save(ForwardRule),
}

impl Form {
    fn new(rule: Option<&ForwardRule>) -> Self {
        Self {
            id: rule.map_or_else(ForwardId::generate, |rule| rule.id.clone()),
            is_new: rule.is_none(),
            draft: rule.map(ForwardDraft::from).unwrap_or_default(),
            problems: Vec::new(),
            next: Some(ForwardField::BindPort),
            saving: None,
            failure: None,
        }
    }

    fn show(&mut self, ctx: &Context) -> Wish {
        let (mut open, mut save, mut cancel) = (true, false, false);
        let title = if self.is_new { "New forward" } else { "Edit forward" };
        let saving = self.saving.is_some();
        let buttons = |ui: &mut Ui| {
            // The footer runs from right to left.
            save = ui.add_enabled(!saving, Button::primary("Save")).clicked();
            cancel = ui.add(Button::new("Cancel")).clicked();
        };
        let window = Window::new("forward").title(title).width(460.0).footer(buttons);
        let mut entered = false;
        window.show(ctx, &mut open, |ui| {
            widgets::ignore_held_keys(ui);
            entered = self.fields(ui) && !saving;
            if let Some(reason) = &self.failure {
                widgets::error(ui, reason.as_str());
            }
        });
        if cancel || !open {
            return Wish::Close;
        }
        if !(save || entered) {
            return Wish::Stay;
        }
        match self.draft.finish(self.id.clone()) {
            Ok(rule) => Wish::Save(rule),
            Err(problems) => {
                self.next = problems.first().map(|(field, _)| *field);
                self.problems = problems;
                Wish::Stay
            }
        }
    }

    /// Returns whether someone pressed Enter in a field.
    fn fields(&mut self, ui: &mut Ui) -> bool {
        ui.spacing_mut().item_spacing.y = 12.0;
        let direction = &mut self.draft.direction;
        field(ui, "Listens on", None, |ui| {
            let options = [ForwardDirection::Local, ForwardDirection::Remote];
            widgets::choices(ui, direction, &options, |direction| match direction {
                ForwardDirection::Local => "This computer",
                ForwardDirection::Remote => "The server",
            });
        });
        let is_local = self.draft.direction == ForwardDirection::Local;
        let mut entered = false;
        self.pair(ui, [ForwardField::BindAddress, ForwardField::BindPort], &mut entered);
        if self.draft.is_exposed() {
            let color = tokens(ui.ctx()).warning.background;
            let warning = if is_local {
                "Other computers that can reach this one can use it too."
            } else {
                "Other computers that can reach the server can use it too, if the server allows \
                 that."
            };
            ui.label(RichText::new(warning).color(color).size(13.0));
        }
        self.pair(ui, [ForwardField::DestHost, ForwardField::DestPort], &mut entered);
        widgets::note(
            ui,
            if is_local {
                "The server looks for this host, so localhost is the server itself."
            } else {
                "This computer looks for this host, so localhost is this computer."
            },
        );
        field(ui, "Name (optional)", None, |ui| {
            let name = Input::new(&mut self.draft.name)
                .id(Id::unique(("forward", self.id.as_str(), "Name")))
                .accessibility_label("Name")
                .show(ui);
            entered |= name.response.lost_focus() && enter(ui);
        });
        entered
    }

    /// A host and its port, side by side.
    fn pair(&mut self, ui: &mut Ui, fields: [ForwardField; 2], entered: &mut bool) {
        const PORT: f32 = 96.0;
        ui.horizontal_top(|ui| {
            let host = ui.available_width() - PORT - ui.spacing().item_spacing.x;
            for (which, width) in fields.into_iter().zip([host, PORT]) {
                ui.scope(|ui| {
                    ui.set_width(width);
                    self.text(ui, which, entered);
                });
            }
        });
    }

    fn text(&mut self, ui: &mut Ui, which: ForwardField, entered: &mut bool) {
        let Self { draft, problems, next, .. } = self;
        let (label, text) = match which {
            ForwardField::BindAddress => ("Address", &mut draft.bind_address),
            ForwardField::BindPort => ("Port", &mut draft.bind_port),
            ForwardField::DestHost => ("Leads to", &mut draft.dest_host),
            ForwardField::DestPort => ("Its port", &mut draft.dest_port),
        };
        let problem = problems.iter().find(|(field, _)| *field == which).map(|(_, text)| *text);
        // Every forward has its own, so undo stays with the text of this one.
        let id = Id::unique(("forward", self.id.as_str(), label));
        let response = field(ui, label, problem, |ui| {
            Input::new(text)
                .id(id)
                .accessibility_label(label)
                .invalid(problem.is_some())
                .show(ui)
                .response
        });
        if *next == Some(which) {
            response.request_focus();
            next.take_if(|_| widgets::is_on_top(ui));
        }
        *entered |= response.lost_focus() && enter(ui);
        if response.changed() {
            problems.retain(|(field, _)| *field != which);
        }
    }
}

fn enter(ui: &Ui) -> bool {
    ui.input(|input| input.key_pressed(egui::Key::Enter))
}
