//! The whole app without a window: a temporary library, secrets in memory, a
//! clock the test moves, and connections that are recorded but not made, unless
//! a test has a server for them.

// Every test file uses a part of this.
#![allow(dead_code)]

pub mod statistics;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::os::OperatingSystem;
use egui::{Key, Modifiers, SafeAreaInsets, Vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{By, NodeT, Queryable};
use runedesk::connector::connector;
use runedesk::librarian::{self, Desk, OpenVault};
use runedesk::model::{Session, SessionDraft};
use runedesk::platform::files::{Answer, Local, Pick};
use runedesk::platform::fonts::{FindFonts, Found};
use runedesk::platform::keyboard::{LockKeys, RawKeys};
use runedesk::platform::paths::AppPaths;
use runedesk::platform::security_key::{SecurityKeyError, SecurityKeys};
use runedesk::platform::verify::{CanVerify, Verify, VerifyError};
use runedesk::platform::window::ParentWindow;
use runedesk::rdp::Operation;
use runedesk::runtime::{Connect, Connections, Connector, Input, Mailbox, Progress};
use runedesk::store::{ImportPlan, Library, SecretOwner, SecretRef, Store};
use runedesk::ui::{App, Event, Now, OpenViewer, Services};
use runedesk::updates::{Aftermath, Job, Update, Updates};
use runedesk::vault::{Secret, SecretError, SecretStore};
use runedesk::workspace::ConnectionId;
use tokio::sync::mpsc::UnboundedReceiver;

/// 12 July 2026, a little after the times in the fixtures.
pub const NOW: i64 = 1_783_850_000_000;
/// egui-winit reports both on Windows and Linux.
pub const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);

/// What it says while it is locked.
pub const LOCKED: &str = "RuneDesk is locked";

const PATIENCE: Duration = Duration::from_secs(30);

pub struct Options {
    /// Imported before the app starts. Without one, the library is empty.
    pub fixture: Option<&'static str>,
    /// Changes the library before the app starts.
    pub prepare: Box<dyn FnOnce(&mut Store)>,
    /// Whether the app finds something in place of the library that is none.
    pub is_damaged: bool,
    /// Whose keys the app expects.
    pub os: OperatingSystem,
    pub size: Vec2,
    pub scale: f32,
    /// The edges that a phone covers with its own things.
    pub covered: SafeAreaInsets,
    /// Whether the test takes pictures, which needs a graphics device.
    pub draws: bool,
    pub verify: Verify,
    pub can_verify: CanVerify,
    pub open_vault: OpenVault,
    pub security_keys: SecurityKeys,
    /// An Electron profile that the first run finds.
    pub found: Option<&'static str>,
    /// Whether sessions connect as they do in the program.
    pub real: bool,
    /// Opens a desktop in another program.
    pub viewer: OpenViewer,
    pub updates: Arc<dyn Updates>,
    pub aftermath: Aftermath,
    pub find_fonts: FindFonts,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            fixture: Some("mixed-protocols.json"),
            prepare: Box::new(|_| {}),
            is_damaged: false,
            os: OperatingSystem::Windows,
            size: Vec2::new(1024.0, 640.0),
            scale: 1.0,
            covered: SafeAreaInsets::default(),
            draws: false,
            verify: |_, _| Ok(()),
            can_verify: || Ok(()),
            open_vault: |_| Ok(Box::<Memory>::default()),
            security_keys: no_security_keys(),
            found: None,
            real: false,
            viewer: Box::new(|_, _| panic!("nobody asked for another program")),
            updates: Arc::new(NothingNew),
            aftermath: Aftermath::default(),
            find_fonts: |_| Found::default(),
        }
    }
}

impl Options {
    /// The same, for someone who has RuneDesk open locked.
    pub fn locked(self) -> Self {
        let Self { prepare, .. } = self;
        let prepare = Box::new(|store: &mut Store| {
            prepare(store);
            store.set_locks_app(true).unwrap();
        });
        Self { prepare, ..self }
    }
}

/// What a worker would read, for each connection that a test answers for.
type Inboxes = Arc<Mutex<Vec<(ConnectionId, UnboundedReceiver<Input>)>>>;

/// The open file pickers: what each is for, and who waits for the choice.
type Pickers<T> = Arc<Mutex<Vec<(T, Answer)>>>;

pub struct Desktop {
    pub window: Harness<'static, App>,
    connects: Arc<Mutex<Vec<Connect>>>,
    inboxes: Inboxes,
    pickers: Pickers<Local>,
    own_pickers: Pickers<Pick>,
    /// How far the test moved the clock, in milliseconds.
    skipped: Arc<AtomicU64>,
    pub raw_keys: RawKeys,
    pub mailbox: Mailbox<Event>,
    desk: Desk,
    directory: Option<tempfile::TempDir>,
    // Dropped after the window, which uses it.
    runtime: tokio::runtime::Runtime,
}

impl Desktop {
    /// RuneDesk once someone has unlocked it, which the prompt of a test does at once.
    pub fn unlocked(options: Options) -> Self {
        let mut desktop = Self::new(options.locked());
        desktop.wait_gone(LOCKED);
        desktop
    }

    pub fn new(mut options: Options) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = AppPaths::at(directory.path().to_owned()).database();
        let mut store = Store::open(&database, NOW).unwrap();
        if let Some(fixture) = options.fixture {
            let plan = ImportPlan::read(&fixture_path(fixture)).unwrap();
            store.import(&plan, NOW).unwrap();
        }
        let prepare = std::mem::replace(&mut options.prepare, Box::new(|_| {}));
        prepare(&mut store);
        drop(store);
        if options.is_damaged {
            std::fs::write(&database, "no library").unwrap();
        }
        Self::start(directory, options)
    }

    fn start(directory: tempfile::TempDir, options: Options) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let parts = Parts {
            home: directory.path().to_owned(),
            runtime: runtime.handle().clone(),
            verify: options.verify,
            can_verify: options.can_verify,
            open_vault: options.open_vault,
            security_keys: options.security_keys,
            legacy_profiles: options.found.map(fixture_path).into_iter().collect(),
            real: options.real,
            connects: Arc::default(),
            inboxes: Arc::default(),
            pickers: Arc::default(),
            own_pickers: Arc::default(),
            skipped: Arc::default(),
            raw_keys: RawKeys::default(),
            viewer: options.viewer,
            updates: options.updates,
            aftermath: options.aftermath,
            find_fonts: options.find_fonts,
        };
        let (connects, skipped) = (parts.connects.clone(), parts.skipped.clone());
        let (inboxes, pickers) = (parts.inboxes.clone(), parts.pickers.clone());
        let own_pickers = parts.own_pickers.clone();
        let raw_keys = parts.raw_keys.clone();
        let (hand_over, handed_over) = std::sync::mpsc::channel();
        let mut builder = Harness::builder()
            .with_size(options.size)
            .with_pixels_per_point(options.scale)
            .with_os(options.os)
            // Which characters can be drawn depends on the fonts of the machine.
            .allow_missing_glyphs();
        if options.draws {
            builder = builder.wgpu();
        }
        let mut window = builder.build_eframe(move |context| {
            context.egui_ctx.set_embed_viewports(false);
            let services = parts.services(context.egui_ctx.clone());
            hand_over.send((services.mailbox.clone(), services.desk.clone())).unwrap();
            App::new(&context.egui_ctx, services)
        });
        window.input_mut().safe_area_insets = Some(options.covered);
        window.run_ok();
        let (mailbox, desk) = handed_over.recv().unwrap();
        let mut desktop = Self {
            window,
            connects,
            inboxes,
            pickers,
            own_pickers,
            skipped,
            raw_keys,
            mailbox,
            desk,
            directory: Some(directory),
            runtime,
        };
        desktop.wait_until("the library opens", |window| {
            window.query_by_label_contains("Opening your sessions").is_none()
        });
        desktop
    }

    /// Closes the app and opens it again on the same files.
    pub fn restart(self) -> Self {
        self.restart_with(Options::default())
    }

    /// The same, on a computer that differs. What is saved stays as it is.
    pub fn restart_with(mut self, options: Options) -> Self {
        let directory = self.directory.take().unwrap();
        drop(self);
        Self::start(directory, options)
    }

    /// Draws until `done`, because the library answers from its own thread.
    pub fn wait_until(&mut self, what: &str, done: impl Fn(&Harness<'static, App>) -> bool) {
        let started = Instant::now();
        loop {
            self.window.run_ok();
            if done(&self.window) {
                return;
            }
            assert!(started.elapsed() < PATIENCE, "waited too long until {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn wait_for(&mut self, label: &str) {
        self.wait_until(&format!("“{label}” shows"), |window| {
            window.query_all_by_label_contains(label).next().is_some()
        });
    }

    pub fn wait_gone(&mut self, label: &str) {
        self.wait_until(&format!("“{label}” is gone"), |window| {
            window.query_all_by_label_contains(label).next().is_none()
        });
    }

    /// Whether a control or a text says this, or what screen readers add to one.
    pub fn shows(&self, text: &str) -> bool {
        let adds = By::new()
            .predicate(|node| node.description().is_some_and(|added| added.contains(text)));
        self.window.query_all_by_label_contains(text).next().is_some()
            || self.window.query_all(adds).next().is_some()
    }

    /// Whether the checkbox with this name has its tick.
    pub fn is_checked(&self, label: &str) -> bool {
        self.control(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    }

    /// Opens another connection to the same session.
    pub fn split(&mut self) {
        self.click("Split");
        self.press(egui::Key::Enter);
    }

    /// Clicks the control with this name.
    pub fn click(&mut self, label: &str) {
        self.control(label).scroll_to_me();
        self.window.run_ok();
        self.control(label).click();
        self.window.run_ok();
    }

    /// Clicks the control with this name, and returns the address that opens in the browser.
    pub fn opens(&mut self, label: &str) -> Option<String> {
        self.control(label).click();
        self.opened()
    }

    /// Draws a few times and returns the address that opens in the browser meanwhile.
    pub fn opened(&mut self) -> Option<String> {
        (0..4).find_map(|_| {
            self.window.step();
            let commands = &self.window.output().platform_output.commands;
            commands.iter().find_map(|command| match command {
                egui::OutputCommand::OpenUrl(page) => Some(page.url.clone()),
                _ => None,
            })
        })
    }

    fn control<'a>(&'a self, label: &'a str) -> egui_kittest::Node<'a> {
        let text = [egui::Role::Label, egui::Role::ListBox];
        let mut nodes = self.window.query_all_by_label(label);
        let control = nodes.find(|node| !text.contains(&node.accesskit_node().role()));
        control.unwrap_or_else(|| panic!("nothing named “{label}” to click"))
    }

    pub fn focus_list(&mut self) {
        self.window.get_by_role_and_label(egui::Role::ListBox, "Sessions").focus();
        self.window.run_ok();
    }

    fn field<'a>(&'a self, label: &'a str) -> egui_kittest::Node<'a> {
        let mut nodes = self.window.query_all_by_label(label);
        let field = nodes.find(|node| node.accesskit_node().is_text_input());
        field.unwrap_or_else(|| panic!("no field named “{label}”"))
    }

    /// Opens the menu of a listed session with the other mouse button.
    pub fn right_click(&mut self, name: &str) {
        self.row(name).click_secondary();
        self.window.run_ok();
    }

    /// The row of a listed session.
    pub fn row(&self, name: &str) -> egui_kittest::Node<'_> {
        let mut rows = self.window.query_all_by_role(egui::Role::ListBoxOption);
        let row = rows.find(|row| {
            let label = row.accesskit_node().label().unwrap_or_default();
            label.split(", ").next() == Some(name)
        });
        row.unwrap_or_else(|| panic!("“{name}” is not listed"))
    }

    /// Whether the control with this name takes clicks.
    pub fn is_enabled(&self, label: &str) -> bool {
        !self.control(label).accesskit_node().is_disabled()
    }

    /// Where the control with this name is.
    pub fn place(&self, label: &str) -> egui::Rect {
        self.control(label).rect()
    }

    /// Gives the control with this name the keyboard.
    pub fn focus(&mut self, label: &str) {
        self.control(label).focus();
        self.window.run_ok();
    }

    /// Types into the field with this name.
    pub fn fill(&mut self, label: &str, text: &str) {
        self.field(label).focus();
        self.window.run_ok();
        self.type_text(text);
    }

    /// Types over what the field with this name holds.
    pub fn replace(&mut self, label: &str, text: &str) {
        self.field(label).focus();
        self.window.run_ok();
        self.press_with(CTRL, Key::A);
        self.type_text(text);
    }

    /// Empties the field with this name.
    pub fn clear(&mut self, label: &str) {
        self.replace(label, "");
        self.press(Key::Backspace);
    }

    pub fn value(&self, label: &str) -> Option<String> {
        self.field(label).value()
    }

    /// Saves a secret in a shared login of its own, then asks to see it.
    pub fn reveal(&mut self) {
        self.save_login();
        self.click("Reveal");
    }

    /// Opens the settings and waits until they know what can unlock RuneDesk. The note
    /// about it moves everything below.
    pub fn open_settings(&mut self) {
        self.click("Settings");
        self.settle();
    }

    /// Saves a shared login named “revealed”.
    pub fn save_login(&mut self) {
        self.open_settings();
        self.click("Add a shared login…");
        self.fill("Login name", "revealed");
        self.fill("Password", "synthetic-reveal-me");
        self.click("Save login");
        self.wait_for("Reveal");
    }

    /// The folder that stands in for the person's own.
    pub fn home(&self) -> &Path {
        self.directory.as_ref().unwrap().path()
    }

    /// Types into whatever has the keyboard.
    pub fn type_text(&mut self, text: &str) {
        self.window.event(egui::Event::Text(text.to_owned()));
        self.window.run_ok();
    }

    pub fn press(&mut self, key: Key) {
        self.press_with(Modifiers::NONE, key);
    }

    pub fn press_with(&mut self, modifiers: Modifiers, key: Key) {
        self.window.key_press_modifiers(modifiers, key);
        self.window.run_ok();
    }

    /// Presses a key within one pass, so its effect can be seen right after it.
    pub fn strike(&mut self, modifiers: Modifiers, key: Key) {
        self.window.event(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
    }

    /// The names of the listed sessions, from top to bottom.
    pub fn listed(&self) -> Vec<String> {
        listed(&self.window)
    }

    /// The session the list has selected.
    pub fn selected(&self) -> Option<String> {
        let mut rows = self.window.query_all_by_role(egui::Role::ListBoxOption);
        let row = rows.find(|row| row.accesskit_node().is_selected() == Some(true))?;
        row.accesskit_node().label()?.split(", ").next().map(str::to_owned)
    }

    /// Answers for a connection, as its worker would.
    pub fn report(&mut self, connect: &Connect, progress: Progress) {
        self.mailbox.send(Event::Connection(connect.connection, progress));
        self.window.run_ok();
    }

    pub fn connects(&self) -> Vec<Connect> {
        self.connects.lock().unwrap().clone()
    }

    /// Opens a listed session and says that it is connected.
    pub fn open(&mut self, name: &str) -> Connect {
        self.press_with(CTRL, Key::K);
        self.type_text(name);
        self.press(Key::Enter);
        let connect = self.connects().pop().unwrap();
        assert_eq!(connect.target.session.fields.name, name);
        self.report(&connect, Progress::Opened);
        connect
    }

    /// Prints something in a terminal, as the server would.
    pub fn print(&mut self, connect: &Connect, text: &str) {
        connect.terminal.lock().feed(text.as_bytes());
        self.report(connect, Progress::Output);
    }

    /// What was passed to a connection since the last time.
    pub fn inputs(&self, connect: &Connect) -> Vec<Input> {
        let mut inboxes = self.inboxes.lock().unwrap();
        let own = inboxes.iter_mut().find(|(id, _)| *id == connect.connection);
        let (_, inbox) = own.expect("this connection was started");
        std::iter::from_fn(|| inbox.try_recv().ok()).collect()
    }

    /// The keys among those.
    pub fn typed(&self, connect: &Connect) -> String {
        let keys = self.inputs(connect).into_iter().filter_map(|input| match input {
            Input::Keys(bytes) => Some(String::from_utf8(bytes).unwrap()),
            _ => None,
        });
        keys.collect()
    }

    /// What the terminals of a session show, from left to right.
    pub fn terminals(&self, name: &str) -> Vec<String> {
        let label = format!("Terminal, {name}");
        let nodes = self.window.query_all_by_role_and_label(egui::Role::Terminal, &label);
        let mut nodes: Vec<_> = nodes.collect();
        nodes.sort_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
        nodes.iter().map(|node| node.value().unwrap_or_default()).collect()
    }

    /// How large one character of a terminal is on the screen, about.
    pub fn cell(&self, connect: &Connect) -> Vec2 {
        let pane = self.window.get_by_role(egui::Role::Terminal).rect().size();
        let size = connect.terminal.lock().size();
        let room = pane - Vec2::new(22.0, 16.0);
        room / Vec2::new(size.columns.into(), size.lines.into())
    }

    /// Presses the main mouse button, moves and lets go. The last step waits
    /// for the next pass, because a test may want to see what it leads to.
    pub fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
        self.window.drag_at(from);
        self.window.hover_at(from.lerp(to, 0.5));
        self.window.run_ok();
        self.window.event(egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
    }

    /// Clicks this often for the next pass. One pass has to see all of it, because it
    /// takes as long as someone may wait between two clicks.
    pub fn click_at(&mut self, pos: egui::Pos2, times: usize) {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let clicks = [true, false].repeat(times).into_iter().map(press);
        self.window.input_mut().events.extend(clicks);
    }

    /// Whether this is painted somewhere, also where no control says it.
    pub fn paints(&self, text: &str) -> bool {
        paints(self.window.output(), text)
    }

    /// Whether a text that contains this is painted, but not all of it.
    pub fn cuts_off(&self, text: &str) -> bool {
        any_text(self.window.output(), |galley| galley.elided && galley.text().contains(text))
    }

    /// Where the pictures of a terminal are painted, and which part of each that is.
    pub fn painted_pictures(&self) -> Vec<(egui::Rect, egui::Rect)> {
        let shapes = self.window.output().shapes.iter();
        let meshes = shapes.filter_map(|clipped| match &clipped.shape {
            egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => Some(mesh),
            _ => None,
        });
        let part = |mesh: &egui::Mesh| {
            egui::Rect::from_points(&mesh.vertices.iter().map(|it| it.uv).collect::<Vec<_>>())
        };
        meshes.map(|mesh| (mesh.calc_bounds(), part(mesh))).collect()
    }

    /// Clicks the control with this name and draws until the app closes its window.
    pub fn click_and_close(&mut self, label: &str) {
        self.control(label).click();
        let started = Instant::now();
        loop {
            // Only the output of the last pass is there to look at.
            self.window.step();
            let output = &self.window.output().viewport_output[&egui::ViewportId::ROOT];
            if output.commands.contains(&egui::ViewportCommand::Close) {
                return;
            }
            assert!(started.elapsed() < PATIENCE, "waited too long until the window closed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Closes the window as its title bar does. Returns whether it goes away.
    pub fn close_window(&mut self) -> bool {
        let viewports = &mut self.window.input_mut().viewports;
        let events = &mut viewports.entry(egui::ViewportId::ROOT).or_default().events;
        events.push(egui::ViewportEvent::Close);
        self.window.step();
        let output = &self.window.output().viewport_output[&egui::ViewportId::ROOT];
        let stays = output.commands.contains(&egui::ViewportCommand::CancelClose);
        self.window.run_ok();
        !stays
    }

    /// Whether pressing this switches full screen on or off.
    pub fn switches_fullscreen(&mut self, modifiers: Modifiers, key: Key) -> bool {
        // One step draws once for each event and only shows what came of the last.
        let press = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        let mut asked = false;
        for event in [press(true), press(false)] {
            self.window.event(event);
            self.window.step();
            let output = &self.window.output().viewport_output[&egui::ViewportId::ROOT];
            let is_fullscreen = |it: &_| matches!(it, egui::ViewportCommand::Fullscreen(_));
            asked |= output.commands.iter().any(is_fullscreen);
        }
        asked
    }

    /// Keeps these keys down until the next call.
    pub fn hold(&mut self, modifiers: Modifiers) {
        self.window.event(egui::Event::ModifiersChanged(modifiers));
        self.window.step();
    }

    /// Whether what is typed into the field with this name can be read.
    pub fn is_readable(&self, label: &str) -> bool {
        self.field(label).accesskit_node().role() != egui::Role::PasswordInput
    }

    /// Whether the field with this name has the keyboard.
    pub fn is_focused(&self, label: &str) -> bool {
        self.window.query_all_by_label(label).any(|node| node.is_focused())
    }

    /// Draws a few times and returns what was put on the clipboard meanwhile.
    pub fn copied(&mut self) -> Option<String> {
        let mut copied = None;
        for _ in 0..5 {
            self.window.step();
            for command in &self.window.output().platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = Some(text.clone());
                }
            }
        }
        copied
    }

    /// Draws a few times and returns the picture that is on the clipboard then, if it is
    /// new.
    pub fn copied_picture(&mut self) -> Option<egui::ColorImage> {
        (0..5).fold(None, |copied, _| {
            self.window.step();
            let commands = &self.window.output().platform_output.commands;
            let picture = commands.iter().find_map(|command| match command {
                egui::OutputCommand::CopyImage(picture) => Some(picture.clone()),
                _ => None,
            });
            picture.or(copied)
        })
    }

    /// Draws a few times and returns what the middle button would paste after this.
    pub fn settled(&mut self) -> Option<String> {
        (0..5).fold(None, |settled, _| {
            self.window.step();
            let commands = &self.window.output().platform_output.commands;
            let last = commands.iter().rev().find_map(|command| match command {
                egui::OutputCommand::TextSelectionSettled(text) => Some(text.clone()),
                _ => None,
            });
            last.or(settled)
        })
    }

    /// Draws a few times while this is on the clipboard. Returns whether the window
    /// had a look at it.
    pub fn reads_clipboard(&mut self, text: &str) -> bool {
        self.reads(&egui::Event::Paste(text.to_owned()))
    }

    /// The same for whatever is on the clipboard.
    pub fn reads(&mut self, clip: &egui::Event) -> bool {
        let (mut has_read, mut is_asked) = (false, false);
        for _ in 0..5 {
            self.window.step();
            // eframe only looks at the end of the next frame.
            if is_asked {
                has_read = true;
                self.window.event(clip.clone());
            }
            let output = &self.window.output().viewport_output[&egui::ViewportId::ROOT];
            is_asked = output.commands.contains(&egui::ViewportCommand::RequestPaste);
        }
        has_read
    }

    /// Delivers what a file picker or another background job found.
    pub fn deliver(&mut self, event: Event) {
        self.mailbox.send(event);
        self.window.run_ok();
    }

    /// Chooses a file in the only open picker for one that a server gets or has. Returns
    /// what it asked for.
    pub fn choose(&mut self, path: Option<&Path>) -> Local {
        let which = answer_picker(&self.pickers, path);
        self.window.run_ok();
        which
    }

    /// The same for a file that RuneDesk itself reads or uses.
    pub fn choose_own(&mut self, path: Option<&Path>) -> Pick {
        let what = answer_picker(&self.own_pickers, path);
        self.window.run_ok();
        what
    }

    /// How much is going on in the background.
    pub fn tasks(&self) -> usize {
        self.runtime.metrics().num_alive_tasks()
    }

    /// Waits until nothing goes on in the background.
    pub fn wait_until_idle(&self) {
        let started = Instant::now();
        while self.tasks() > 0 {
            assert!(started.elapsed() < PATIENCE, "a closed tab leaves nothing running");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The connections that were told to stop.
    pub fn ended(&self) -> Vec<ConnectionId> {
        let inboxes = self.inboxes.lock().unwrap();
        inboxes.iter().filter(|(_, inbox)| inbox.is_closed()).map(|(id, _)| *id).collect()
    }

    pub fn detach(&mut self, name: &str) -> Child {
        self.window
            .query_all_by_role(egui::Role::Tab)
            .find(|tab| tab.accesskit_node().label().unwrap().starts_with(&format!("{name}, ")))
            .unwrap()
            .click_secondary();
        self.window.run_ok();
        self.click("Detach");
        self.child(name)
    }

    /// egui_kittest drives only the main window. Run a deferred callback as eframe
    /// would, with input and a scale of its own.
    pub fn child(&mut self, name: &str) -> Child {
        let title = format!("{name} · RuneDesk");
        let (&id, output) = self
            .window
            .output()
            .viewport_output
            .iter()
            .find(|(_, output)| output.builder.title.as_ref() == Some(&title))
            .unwrap();
        let draw = output.viewport_ui_cb.clone().unwrap();
        let mut input = egui::RawInput {
            viewport_id: id,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(960.0, 640.0))),
            ..Default::default()
        };
        input.viewports.entry(id).or_default().parent = Some(egui::ViewportId::ROOT);
        self.window.input_mut().focused = false;
        Child { id, ctx: self.window.ctx.clone(), draw, input, output: Default::default() }
    }

    /// Another window is in front for a moment.
    pub fn look_elsewhere(&mut self) {
        for focused in [false, true] {
            self.window.input_mut().focused = focused;
            self.window.event(egui::Event::WindowFocused(focused));
            self.window.run_ok();
        }
    }

    /// What eframe does after a while with a window that is minimized: `logic` runs,
    /// `ui` does not. Returns what it puts on the clipboard.
    pub fn runs_hidden(&mut self, after: Duration) -> Option<String> {
        self.skipped.fetch_add(after.as_millis() as u64, Ordering::Relaxed);
        let ctx = self.window.ctx.clone();
        let input = egui::RawInput { focused: false, ..Default::default() };
        let app = self.window.state_mut();
        let output = ctx.run_logic(&input, |ctx| {
            eframe::App::logic(app, ctx, &mut eframe::Frame::_new_kittest());
        });
        output.platform_output.commands.into_iter().find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
    }

    /// Lets everything that is on its way arrive.
    pub fn settle(&mut self) {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            self.window.run_ok();
        }
    }

    pub fn skip(&mut self, time: Duration) {
        self.skipped.fetch_add(time.as_millis() as u64, Ordering::Relaxed);
        self.window.run_ok();
    }

    /// Lets two seconds pass for the widgets, after which a field remembers
    /// what was typed for its undo.
    pub fn rest(&mut self) {
        self.window.run_steps(8);
    }

    /// Connects to a real server that nobody has seen before.
    pub fn sign_in(&mut self, name: &str, password: &str) {
        self.type_text(name);
        self.press(Key::Enter);
        self.wait_for("Is this really");
        self.click("Trust and connect");
        self.wait_for("Password for");
        self.type_text(password);
        self.click("Continue");
    }

    /// Waits until the library has done everything that it was asked, and the window knows.
    /// It works in order, so the answer to one more question comes last.
    pub fn catch_up(&mut self) {
        let nobody = Session {
            id: "nobody".into(),
            fields: SessionDraft::new().fields,
            forwards: Vec::new(),
            last_used_at: None,
            created_at: NOW,
            updated_at: NOW,
            missing_credential: None,
        };
        let owner = SecretOwner::SessionPassword(nobody.id.clone());
        assert!(self.runtime.block_on(self.desk.secret(nobody, owner)).is_err());
        self.window.run_ok();
    }

    /// Draws until the file says what `done` looks for and the window knows it too. Returns
    /// all that is saved.
    pub fn wait_until_saved(&mut self, what: &str, done: impl Fn(&Library) -> bool) -> Library {
        let started = Instant::now();
        loop {
            self.window.run_ok();
            let saved = self.saved();
            if done(&saved) {
                self.catch_up();
                return saved;
            }
            assert!(started.elapsed() < PATIENCE, "waited too long until {what} was saved");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What is saved on disk right now.
    pub fn saved(&self) -> Library {
        let paths = AppPaths::at(self.directory.as_ref().unwrap().path().to_owned());
        Store::open(&paths.database(), NOW).unwrap().load().unwrap()
    }
}

/// The name of a picture, and how to get to what it shows.
pub type Scene = (&'static str, fn() -> Options, fn(&mut Desktop));

/// What a remote desktop hears, in a few letters.
pub fn described(operation: Operation) -> String {
    let code = |key: ironrdp_input::Scancode| {
        let (extended, code) = key.as_u8();
        format!("{}{code:02X}", if extended { "E0 " } else { "" })
    };
    match operation {
        Operation::KeyPressed(key) => format!("{} down", code(key)),
        Operation::KeyReleased(key) => format!("{} up", code(key)),
        Operation::MouseMove(at) => format!("at {},{}", at.x, at.y),
        Operation::MouseButtonPressed(button) => format!("{button:?} down"),
        Operation::MouseButtonReleased(button) => format!("{button:?} up"),
        Operation::WheelRotations(turn) if turn.is_vertical => {
            format!("wheel {}", turn.rotation_units)
        }
        Operation::WheelRotations(turn) => format!("tilt {}", turn.rotation_units),
        Operation::UnicodeKeyPressed(letter) => format!("{letter} down"),
        Operation::UnicodeKeyReleased(letter) => format!("{letter} up"),
    }
}

fn answer_picker<T>(pickers: &Pickers<T>, path: Option<&Path>) -> T {
    let mut open = std::mem::take(&mut *pickers.lock().unwrap());
    assert_eq!(open.len(), 1, "open pickers");
    let (which, answer) = open.remove(0);
    answer(path.map(Path::to_owned));
    which
}

/// Draws each scene into a file for people to look at.
pub fn draw(scenes: Vec<Scene>) {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pictures");
    std::fs::create_dir_all(&folder).unwrap();
    std::thread::scope(|scope| {
        for (name, options, act) in scenes {
            let folder = &folder;
            scope.spawn(move || {
                let mut desktop = Desktop::new(Options { draws: true, ..options() });
                act(&mut desktop);
                desktop.window.run_ok();
                let picture = desktop.window.render().unwrap();
                picture.save(folder.join(format!("{name}.png"))).unwrap();
            });
        }
    });
}

/// The file of a picture with a frame, so that people see whether all of it is there.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(width, height, |x, y| {
        let is_frame = x < 4 || y < 4 || x + 4 >= width || y + 4 >= height;
        let [red, green] = [x * 255 / width, y * 255 / height].map(|part| part as u8);
        image::Rgb(if is_frame { [240, 240, 240] } else { [red, green, 160] })
    });
    let mut file = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut file, image::ImageFormat::Png).unwrap();
    file.into_inner()
}

/// What the list says about each of its rows, from top to bottom.
pub fn rows(window: &Harness<'static, App>) -> Vec<String> {
    let rows = window.query_all_by_role(egui::Role::ListBoxOption);
    let mut rows: Vec<_> = rows
        .map(|row| (row.rect().top(), row.accesskit_node().label().unwrap_or_default()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, label)| label).collect()
}

/// The names in the list from top to bottom, without the folders for sessions.
pub fn listed(window: &Harness<'static, App>) -> Vec<String> {
    let is_folder = |label: &str| label.ends_with(", open") || label.ends_with(", closed");
    let sessions = rows(window).into_iter().filter(|label| !is_folder(label));
    let name = |label: String| label.split(", ").next().unwrap_or_default().to_owned();
    sessions.map(name).collect()
}

pub fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1").join(name)
}

/// The v1 profile `mixed-protocols.json`, with one of its sessions at the
/// address of a server that runs in this test.
pub fn at_server(name: &str, address: SocketAddr, user: &str) -> Options {
    at_servers(&[(name, address, user)])
}

/// The same with several of its sessions.
pub fn at_servers(servers: &[(&str, SocketAddr, &str)]) -> Options {
    let text = std::fs::read_to_string(fixture_path("mixed-protocols.json")).unwrap();
    let mut profile: serde_json::Value = serde_json::from_str(&text).unwrap();
    let sessions = profile["sessions"].as_array_mut().unwrap();
    for (name, address, user) in servers {
        let session = sessions.iter_mut().find(|session| session["name"] == *name).unwrap();
        session["host"] = address.ip().to_string().into();
        session["port"] = address.port().into();
        session["username"] = (*user).into();
        session["authMethod"] = "password".into();
    }
    let prepare = move |store: &mut Store| {
        let file = tempfile::NamedTempFile::with_suffix(".json").unwrap();
        std::fs::write(file.path(), profile.to_string()).unwrap();
        store.import(&ImportPlan::read(file.path()).unwrap(), NOW).unwrap();
    };
    Options { fixture: None, prepare: Box::new(prepare), real: true, ..Options::default() }
}

/// A system prompt that someone dismisses.
pub fn canceled(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
    Err(VerifyError::Canceled)
}

/// What the test and the app's services share.
struct Parts {
    home: PathBuf,
    runtime: tokio::runtime::Handle,
    verify: Verify,
    can_verify: CanVerify,
    open_vault: OpenVault,
    security_keys: SecurityKeys,
    legacy_profiles: Vec<PathBuf>,
    real: bool,
    connects: Arc<Mutex<Vec<Connect>>>,
    inboxes: Inboxes,
    pickers: Pickers<Local>,
    own_pickers: Pickers<Pick>,
    skipped: Arc<AtomicU64>,
    raw_keys: RawKeys,
    viewer: OpenViewer,
    updates: Arc<dyn Updates>,
    aftermath: Aftermath,
    find_fonts: FindFonts,
}

impl Parts {
    fn services(self, ctx: egui::Context) -> Services {
        let Self {
            home,
            runtime,
            verify,
            can_verify,
            open_vault,
            security_keys,
            legacy_profiles,
            real,
            connects,
            inboxes,
            pickers,
            own_pickers,
            skipped,
            raw_keys,
            viewer,
            updates,
            aftermath,
            find_fonts,
        } = self;
        let (mailbox, inbox) = Mailbox::new(ctx);
        let notify = {
            let mailbox = mailbox.clone();
            move |notice| mailbox.send(Event::Library(notice))
        };
        let paths = AppPaths::at(home.clone());
        let (desk, _) = librarian::start(paths, open_vault, || NOW, notify).unwrap();
        let record = move |connect: Connect, inbox| {
            inboxes.lock().unwrap().push((connect.connection, inbox));
            connects.lock().unwrap().push(connect);
            tokio::spawn(async {})
        };
        let connector: Connector = if real {
            let mailbox = mailbox.clone();
            connector(
                desk.clone(),
                security_keys.sign.clone(),
                runedesk::connector::LocalPaths::new(Some(home.clone())),
                move |connection, progress| {
                    mailbox.send(Event::Connection(connection, progress));
                },
            )
        } else {
            Box::new(record)
        };
        let started = Instant::now();
        Services {
            desk,
            connections: Connections::new(runtime.clone(), connector),
            runtime,
            mailbox,
            inbox,
            clock: Box::new(move || {
                let skipped = skipped.load(Ordering::Relaxed);
                Now {
                    instant: started + Duration::from_millis(skipped),
                    millis: NOW + skipped as i64,
                }
            }),
            zone: jiff::tz::TimeZone::UTC,
            verify,
            can_verify,
            security_keys,
            pick: Box::new(move |_, what, answer| {
                own_pickers.lock().unwrap().push((what, answer));
            }),
            pick_local: Box::new(move |_, which, answer| {
                pickers.lock().unwrap().push((which, answer));
            }),
            raw_keys,
            lock_keys: || Some(LockKeys { num: true, ..LockKeys::default() }),
            open_viewer: viewer,
            updates,
            aftermath,
            find_fonts,
            home,
            data: "/home/dev/.local/share/runedesk/native".into(),
            legacy_profiles,
        }
    }
}

/// This is always the newest version.
struct NothingNew;

impl Updates for NothingNew {
    fn look(&self) -> Result<Option<Update>, String> {
        Ok(None)
    }

    fn download(&self, version: &str, _: &dyn Fn(u8)) -> Result<Job, String> {
        panic!("nobody offered {version}")
    }
}

fn no_security_keys() -> SecurityKeys {
    SecurityKeys {
        sign: Arc::new(|_, _| Box::pin(async { Err(SecurityKeyError::NotFound) })),
        create: Arc::new(|_, _| Box::pin(async { Err(SecurityKeyError::NotFound) })),
    }
}

/// Secrets that last as long as the app does.
#[derive(Default)]
pub struct Memory(Mutex<HashMap<String, Secret>>);

impl SecretStore for Memory {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.0.lock().unwrap().insert(reference.as_str().to_owned(), secret.clone());
        Ok(())
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        self.0.lock().unwrap().get(reference.as_str()).cloned().ok_or(SecretError::Missing)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.0.lock().unwrap().remove(reference.as_str());
        Ok(())
    }
}

/// A door that holds something up until a test opens it.
pub struct Gate(Mutex<Option<std::sync::mpsc::Receiver<()>>>);

impl Gate {
    pub const fn open() -> Self {
        Self(Mutex::new(None))
    }

    /// Nothing passes from now on. Sending opens it for one visitor, dropping the key for all.
    pub fn close(&self) -> std::sync::mpsc::Sender<()> {
        let (key, closed) = std::sync::mpsc::channel();
        *self.0.lock().unwrap() = Some(closed);
        key
    }

    pub fn pass(&self) {
        if let Some(closed) = &*self.0.lock().unwrap() {
            // Opened for everyone once the test is done with it.
            let _ = closed.recv();
        }
    }
}

/// Memory behind a gate, like a keyring that asks to be unlocked first.
pub struct Slow(pub Memory, pub &'static Gate);

impl SecretStore for Slow {
    fn put(&self, reference: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.1.pass();
        self.0.put(reference, secret)
    }

    fn read(&self, reference: &SecretRef) -> Result<Secret, SecretError> {
        self.1.pass();
        self.0.read(reference)
    }

    fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        self.1.pass();
        self.0.delete(reference)
    }
}

pub struct Child {
    pub id: egui::ViewportId,
    ctx: egui::Context,
    draw: Arc<egui::DeferredViewportUiCallback>,
    pub input: egui::RawInput,
    pub output: egui::FullOutput,
}

impl Child {
    pub fn step(&mut self) {
        self.output = self.ctx.run_ui(self.input.take(), |ui| (self.draw)(ui));
        self.output.textures_delta.clear();
    }

    pub fn send(&mut self, event: egui::Event) {
        self.input.events.push(event);
        self.step();
    }

    pub fn press(&mut self, modifiers: Modifiers, key: Key) {
        self.send(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
    }

    pub fn click(&mut self, label: &str) {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
                _ => None,
            }
        }
        let pos = self.output.shapes.iter().find_map(|shape| find(&shape.shape, label)).unwrap();
        self.click_at(pos);
    }

    pub fn click_at(&mut self, pos: egui::Pos2) {
        self.send(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            self.send(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
    }

    pub fn close(&mut self) {
        self.input.viewports.get_mut(&self.id).unwrap().events.push(egui::ViewportEvent::Close);
        self.step();
    }

    pub fn paints(&self, text: &str) -> bool {
        paints(&self.output, text)
    }
}

fn paints(output: &egui::FullOutput, text: &str) -> bool {
    any_text(output, |galley| galley.text().contains(text))
}

fn any_text(output: &egui::FullOutput, is_it: impl Fn(&egui::Galley) -> bool) -> bool {
    fn holds(shape: &egui::Shape, is_it: &impl Fn(&egui::Galley) -> bool) -> bool {
        match shape {
            egui::Shape::Text(shape) => is_it(&shape.galley),
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| holds(shape, is_it)),
            _ => false,
        }
    }
    output.shapes.iter().any(|clipped| holds(&clipped.shape, &is_it))
}
