//! The main window owns RuneDesk. Each other window draws independently, even
//! when the system has stopped asking the main one to paint.

use std::sync::Arc;

use egui::{Context, Pos2, Ui, UiBuilder, ViewportBuilder, ViewportCommand, ViewportId, vec2};
use fastframe_ui::Button;
use parking_lot::Mutex;

use super::{
    Action, Event, News, Scene, Screens, Services, Shelf, Windows, phone, startup, strip, widgets,
};
use crate::identity;
use crate::platform::keyboard::Claim;
use crate::platform::window::{ParentWindow, raise};
use crate::runtime::Progress;
use crate::workspace::{TabId, Window};

pub struct App {
    windows: Arc<Mutex<Windows>>,
    /// How much input eframe has saved for a main window that did not paint.
    pending: usize,
}

/// Where the tab was let go. Keep the builder's position fixed, or a
/// later pass could move the window back after someone moved it.
pub(super) struct Placement {
    initial: Pos2,
    pointer_pixels: Pos2,
}

impl Placement {
    /// Leave the pointer near the left end of the title bar.
    const TITLE_BAR: egui::Vec2 = vec2(48.0, 14.0);

    fn at(ctx: &Context, pointer: Pos2) -> Option<Self> {
        // On Wayland only the compositor knows where the window is.
        let origin = ctx.input(|input| input.viewport().inner_rect)?.min;
        let point = origin + pointer.to_vec2();
        Some(Self {
            initial: point - Self::TITLE_BAR,
            pointer_pixels: point * ctx.pixels_per_point(),
        })
    }

    /// Only the new window knows its scale. Windows and X11 measure the
    /// desktop in pixels. A Mac uses the same points across all screens.
    fn adjust(&self, ctx: &Context) {
        if cfg!(target_os = "macos") {
            return;
        }
        let position = self.pointer_pixels / ctx.pixels_per_point() - Self::TITLE_BAR;
        let current = ctx.input(|input| input.viewport().outer_rect);
        if current.is_none_or(|rect| rect.min.distance(position) > 1.0) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
        }
    }
}

pub(super) fn viewport(window: Window) -> ViewportId {
    match window {
        Window::Main => ViewportId::ROOT,
        Window::Detached(_) => ViewportId::from_hash_of(window),
    }
}

impl App {
    pub fn new(ctx: &Context, services: Services) -> Self {
        Self { windows: Arc::new(Mutex::new(Windows::new(ctx, services))), pending: 0 }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &Context, input: &mut egui::RawInput) {
        // After a logic-only pass eframe appends the next window's input to
        // the main window's. Its keys must never go to a child.
        if input.viewport_id == ViewportId::ROOT {
            self.pending = input.events.len();
        } else {
            input.events.drain(..std::mem::take(&mut self.pending));
        }
    }

    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.windows.lock().logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.pending = 0;
        let mut app = self.windows.lock();
        ui.painter().rect_filled(ui.max_rect(), 0.0, ui.visuals().panel_fill);
        // Without the edges that a phone or its keyboard covers.
        let clear = UiBuilder::new().max_rect(ui.ctx().content_rect());
        ui.scope_builder(clear, |ui| app.show(ui, Window::Main, Some(frame)));

        // A deferred viewport gets its own redraws and clipboard requests. eframe
        // can run just logic here when the compositor withholds a redraw.
        let children: Vec<_> = app
            .core
            .workspace
            .detached()
            .map(|tab| {
                let window = tab.window;
                let title = if app.core.lock.is_locked() {
                    "RuneDesk".to_owned()
                } else {
                    format!("{} · RuneDesk", tab.title())
                };
                // eframe inherits the icon from the parent. All windows share the theme.
                let mut builder = ViewportBuilder::default()
                    .with_app_id(identity::NAME)
                    .with_title(title)
                    .with_inner_size([960.0, 640.0])
                    .with_min_inner_size([480.0, 320.0]);
                if let Some(place) = app.placements.get(&window) {
                    builder = builder.with_position(place.initial);
                }
                (window, builder)
            })
            .collect();
        drop(app);
        for (window, builder) in children {
            // The context holds the callback. It must not keep the app alive.
            let app = Arc::downgrade(&self.windows);
            ui.ctx().show_viewport_deferred(viewport(window), builder, move |ui, _| {
                if let Some(app) = app.upgrade() {
                    app.lock().child(ui, window);
                }
            });
        }
    }
}

impl Windows {
    fn logic(&mut self, ctx: &Context, frame: &eframe::Frame) {
        self.core.window = ParentWindow::of(frame);
        let is_phone = phone::is_phone(ctx);
        if std::mem::replace(&mut self.core.is_phone, is_phone) != is_phone {
            phone::expect_fingers(ctx);
        }
        self.core.is_narrow = phone::is_narrow(ctx);
        self.check_windows(ctx);
        let mut copied = Vec::new();
        while let Ok(event) = self.core.services.inbox.try_recv() {
            match &event {
                Event::Connection(connection, _) | Event::PickedFor(connection, ..) => {
                    if let Some(tab) = self
                        .core
                        .workspace
                        .owner(*connection)
                        .and_then(|id| self.core.workspace.grid(id))
                        && tab.window != Window::Main
                    {
                        ctx.request_repaint_of(viewport(tab.window));
                    }
                }
                Event::Library(_) | Event::Fonts(..) | Event::Verified(..) => {
                    for tab in self.core.workspace.detached() {
                        ctx.request_repaint_of(viewport(tab.window));
                    }
                }
                _ => {}
            }
            match event {
                // Comes last, or a server that copies all the time could go on here.
                Event::Connection(connection, Progress::Copied) => copied.push(connection),
                event => self.receive(ctx, event),
            }
        }
        // A new timeout in the inbox already applies to this pass.
        self.lock_in_time(ctx);
        for connection in copied {
            // A visible child uses its own clipboard. A hidden one has no
            // callback to pick up a last copy that was still on its way.
            let owner = self.core.workspace.owner(connection);
            if let Some(id) = owner
                && let Some(grid) = self.core.workspace.grid(id)
                && (grid.window == Window::Main || !self.core.workspace.is_visible(id))
            {
                self.copied_there(ctx, connection);
            }
        }
        self.ask_at_start();
        self.look_in_time(ctx);
        self.keep_unsaved_text(ctx);
    }

    /// A hidden child has no callback at all. The parent still hears about
    /// its visibility and close button, even in a logic-only pass.
    pub(super) fn check_windows(&mut self, ctx: &Context) {
        let windows: Vec<_> = self.core.workspace.detached().map(|tab| tab.window).collect();
        for window in windows {
            let info = ctx.input(|input| input.raw.viewports.get(&viewport(window)).cloned());
            let Some(info) = info else { continue };
            if info.close_requested() {
                self.bring_back(ctx, window);
                continue;
            }
            self.visibility(ctx, window, info.visible() != Some(false));
            if info.focused == Some(false) && self.focused == Some(window) {
                self.leave(ctx, window);
            }
        }
        let (visible, focused) =
            ctx.input(|input| (input.viewport().visible() != Some(false), input.raw.focused));
        self.visibility(ctx, Window::Main, visible);
        self.focus(ctx, Window::Main, focused && visible);
    }

    fn visibility(&mut self, ctx: &Context, window: Window, visible: bool) {
        let visible = visible && !self.core.lock.is_locked();
        if self.core.workspace.set_visible(window, visible) && !visible {
            self.leave(ctx, window);
            if let Some(mut scene) = self.core.scene() {
                scene.window = window;
                self.screens.panes.tidy(ctx, &mut scene);
                for action in scene.actions {
                    self.perform(ctx, action, None);
                }
            }
        }
    }

    fn focus(&mut self, ctx: &Context, window: Window, focused: bool) {
        if focused {
            if let Some(previous) = self.focused
                && previous != window
            {
                self.leave(ctx, previous);
            }
            self.focused = Some(window);
        } else if self.focused == Some(window) {
            self.leave(ctx, window);
        }
    }

    fn leave(&mut self, ctx: &Context, window: Window) {
        if self.focused == Some(window) {
            self.focused = None;
            self.screens.mask_secrets();
        }
        self.core.services.raw_keys.claim_for(viewport(window), Claim::Nothing);
        let Some(mut scene) = self.core.scene() else { return };
        scene.window = window;
        self.screens.panes.leave_window(&mut scene);
        for action in scene.actions {
            self.perform(ctx, action, None);
        }
        if window != Window::Main {
            self.copy_from_child(ctx, window);
        }
    }

    fn copy_from_child(&mut self, ctx: &Context, window: Window) {
        // A copy may still be on its way from the desktop just left.
        let desktops: Vec<_> = self
            .core
            .workspace
            .in_window(window)
            .filter(|tab| tab.session.fields.protocol == crate::model::Protocol::Rdp)
            .map(|tab| tab.connection)
            .collect();
        for connection in desktops {
            self.copied_there(ctx, connection);
        }
    }

    pub(super) fn cover_windows(&mut self, ctx: &Context) {
        let windows: Vec<_> = self.core.workspace.detached().map(|tab| tab.window).collect();
        for window in windows {
            self.visibility(ctx, window, false);
            ctx.send_viewport_cmd_to(
                viewport(window),
                ViewportCommand::Title("RuneDesk".to_owned()),
            );
            ctx.send_viewport_cmd_to(viewport(window), ViewportCommand::RequestPaintWhileHidden);
        }
        self.visibility(ctx, Window::Main, false);
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
    }

    pub(super) fn detach(&mut self, ctx: &Context, tab: TabId, at: Option<Pos2>) {
        if self.core.workspace.is_visible(tab) {
            self.leave(ctx, Window::Main);
        }
        let had_tab = self.core.workspace.focused().is_some();
        let Some(window) = self.core.workspace.detach(tab) else { return };
        if let Some(place) = at.and_then(|pointer| Placement::at(ctx, pointer)) {
            self.placements.insert(window, place);
        }
        self.screens.panes.moved(&self.core.workspace, window);
        if had_tab && self.core.workspace.focused().is_none() {
            self.core.show(super::Page::Sessions);
        }
        ctx.request_repaint();
    }

    pub(super) fn bring_back(&mut self, ctx: &Context, window: Window) {
        self.leave(ctx, window);
        self.screens.panes.moved(&self.core.workspace, window);
        self.core.workspace.bring_back(window);
        self.retire(ctx, window);
        if self.core.lock.is_locked() {
            self.core.behind_lock = self.core.workspace.focused().map(|tab| tab.id);
            self.core.workspace.show_sessions();
        }
        raise(ctx, ViewportId::ROOT);
    }

    fn retire(&mut self, ctx: &Context, window: Window) {
        self.screens.palettes.remove(&window);
        self.placements.remove(&window);
        self.core.clipboard_for.remove(&viewport(window));
        ctx.send_viewport_cmd_to(viewport(window), ViewportCommand::Visible(false));
    }

    fn child(&mut self, ui: &mut Ui, window: Window) {
        let ctx = ui.ctx();
        // A final redraw can arrive before the parent removes this viewport.
        if self.core.workspace.front(window).is_none() {
            return;
        }
        if ctx.cumulative_pass_nr() == 0
            && let Some(place) = self.placements.get(&window)
        {
            place.adjust(ctx);
        }
        self.lock_in_time(ctx);
        if ctx.input(|input| input.viewport().close_requested()) {
            self.bring_back(ctx, window);
            return;
        }
        let visible = ctx.input(|input| input.viewport().visible() != Some(false));
        self.visibility(ctx, window, visible);
        self.focus(ctx, window, visible && ctx.input(|input| input.focused));
        self.copy_from_child(ctx, window);
        self.show(ui, window, None);
    }

    pub(super) fn close(&mut self, ctx: &Context, tab: TabId) {
        let Some(window) = self.core.workspace.grid(tab).map(|grid| grid.window) else { return };
        self.core.close(tab);
        if window != Window::Main && self.core.workspace.front(window).is_none() {
            self.leave(ctx, window);
            self.retire(ctx, window);
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
        }
        ctx.request_repaint();
    }

    fn show(&mut self, ui: &mut Ui, window: Window, frame: Option<&eframe::Frame>) {
        let ctx = ui.ctx();
        let raw_keys = self.core.services.raw_keys.take_for(viewport(window));
        self.clipboard_read(ctx, window);
        self.notice_activity(ctx, &raw_keys);
        let Some(mut scene) = self.core.scene() else {
            match &self.core.shelf {
                Shelf::Unavailable { reason, backups } => {
                    let now = self.core.now().millis;
                    startup::unavailable(ui, &self.core.services.desk, reason, backups, now);
                }
                Shelf::Loading | Shelf::Open(_) => startup::loading(ui),
            }
            return;
        };
        scene.window = window;
        scene.raw_keys = raw_keys;
        let main = window == Window::Main;
        if self.core.lock.is_locked() {
            if main {
                self.screens.show_locked(ui, &mut scene);
            } else {
                egui::CentralPanel::default().show(ui, |ui| {
                    widgets::message(ui, |ui| {
                        widgets::heading(ui, "RuneDesk is locked");
                        if ui.add(Button::new("Show the main window")).clicked() {
                            raise(ui.ctx(), ViewportId::ROOT);
                        }
                    });
                });
            }
        } else if ctx.input(|input| input.viewport().visible() == Some(false)) {
            return;
        } else if main {
            self.screens.show(ui, &mut scene);
        } else {
            scene.is_narrow = phone::is_narrow(ctx);
            self.screens.detached(ui, &mut scene);
        }
        let full = ui.input(|input| input.viewport().fullscreen == Some(true));
        let desktop = scene.on_desktop;
        let previous = scene.front().map(|tab| tab.id);
        for action in scene.actions {
            let locks = matches!(action, Action::Lock);
            self.perform(ui.ctx(), action, frame);
            if locks {
                break;
            }
        }
        // Even in one viewport, the rest of a held key belongs to the old desktop.
        let current = self.core.workspace.front(window).map(|tab| tab.id);
        let keys = &self.core.services.raw_keys;
        if current != previous {
            keys.claim_for(viewport(window), Claim::Nothing);
        }
        let claim = match (desktop, full) {
            (Some(id), _) if Some(id) != current => Claim::Nothing,
            (Some(_), true) => Claim::FullScreen,
            (Some(_), false) => Claim::InWindow,
            (None, _) => Claim::Nothing,
        };
        keys.claim_for(viewport(window), claim);
        self.screens
            .palettes
            .retain(|window, palette| palette.belongs_to(&self.core.workspace, *window));
        if !main {
            return;
        }
        // The library is open and on the screen, so this version works.
        if let Some(keep) = self.core.keep.take() {
            self.core.in_background(move || Event::Update(News::Kept(keep.run())));
        }
    }
}

impl Screens {
    fn detached(&mut self, ui: &mut Ui, scene: &mut Scene) {
        scene.dialog = self.panes.has_dialog(scene) || self.palettes.contains_key(&scene.window);
        if !scene.dialog {
            self.shortcuts(ui.ctx(), scene);
        }
        self.panes.tidy(ui.ctx(), scene);
        let bar = egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(egui::Margin::symmetric(8, 0));
        egui::Panel::top("back").exact_size(strip::HEIGHT).frame(bar).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                if ui.add(Button::ghost("Back to main window").small()).clicked() {
                    scene.actions.push(Action::BringBack(scene.window));
                }
                self.panes.message(ui, scene);
            });
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ui.visuals().panel_fill))
            .show(ui, |ui| self.panes.show(ui, scene));
        self.panes.dialogs(ui.ctx(), scene);
        self.show_picker(ui.ctx(), scene);
    }
}
