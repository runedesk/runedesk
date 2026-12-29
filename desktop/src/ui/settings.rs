//! Preferences, all of them applied as soon as they change.

use std::path::Path;

use egui::{Align, Context, RichText, ScrollArea, Ui};
use fastframe_ui::{AlertDialog, AlertDialogAction, Button, Kbd, Link, Toggle};

use super::keys::{self, Place};
use super::logins::Logins;
use super::phone;
use super::widgets::{self, select};
use super::{Action, Scene};
use crate::identity;
use crate::librarian::Request;
use crate::model::{Accent, Settings, Theme, host_port};
use crate::platform::files::Pick;
use crate::platform::security_key;
use crate::ssh::KnownHostsFile;
use crate::store::HostTrust;
use crate::trust;
use crate::updates;

#[derive(Default)]
pub struct SettingsPage {
    confirm_defaults: bool,
    /// Whether what there is about a new version comes into view.
    shows_update: bool,
    /// The handle of the passkey that someone wants to remove.
    removing: Option<Vec<u8>>,
}

impl SettingsPage {
    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene, logins: &mut Logins) {
        let mut settings = scene.library.settings.clone();
        egui::CentralPanel::default().show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                widgets::column(ui, 620.0, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.add_space(20.0);
                    section(ui, "Appearance", |ui| appearance(ui, &mut settings));
                    section(ui, "Terminal", |ui| terminal(ui, &mut settings, scene));
                    section(ui, "Security", |ui| security(ui, &mut settings, scene));
                    if security_key::ARE_SUPPORTED {
                        self.passkeys(ui, scene);
                    }
                    logins.show(ui, scene);
                    known_hosts(ui, scene);
                    section(ui, "About", |ui| self.about(ui, scene, &mut settings));
                });
            });
        });
        if scene.library.settings.require_os_auth && !settings.require_os_auth {
            // Turning a protection off is protected too.
            settings.require_os_auth = true;
            scene.actions.push(Action::StopVerifying);
        }
        if settings.show_usage && !scene.library.settings.show_usage {
            settings.declined_claude.clear();
        }
        if settings != scene.library.settings {
            change(scene, settings);
        }
    }

    pub fn has_dialog(&self) -> bool {
        self.confirm_defaults || self.removing.is_some()
    }

    pub fn show_update(&mut self) {
        self.shows_update = true;
    }

    pub fn dialogs(&mut self, ctx: &Context, scene: &mut Scene) {
        let answer = AlertDialog::new("restore-defaults")
            .title("Restore the default settings?")
            .description("Your sessions and credentials are not affected.")
            .confirm()
            .ok_text("Restore defaults")
            .show(ctx, &mut self.confirm_defaults);
        if answer.action == Some(AlertDialogAction::Ok) {
            change(scene, Settings::default());
        }
        self.confirm_removal(ctx, scene);
    }

    fn confirm_removal(&mut self, ctx: &Context, scene: &mut Scene) {
        let Some(handle) = &self.removing else { return };
        let passkeys = &scene.library.passkeys;
        let passkey = passkeys.iter().find(|passkey| passkey.handle == *handle);
        let Some(passkey) = passkey.filter(|_| can_remove(scene)) else {
            self.removing = None;
            return;
        };
        let description = if is_only_way(scene) {
            "Nothing else can show that it is you for now."
        } else {
            "It no longer unlocks anything here. To use it again, add it again."
        };
        let mut open = true;
        let answer = AlertDialog::new("remove-passkey")
            .title(format!("Remove {}?", passkey.name))
            .description(description)
            .confirm()
            .destructive()
            .ok_text("Remove passkey")
            .show(ctx, &mut open);
        if answer.action == Some(AlertDialogAction::Ok) {
            scene.actions.push(Action::RemovePasskey(handle.clone()));
        }
        if !open {
            self.removing = None;
        }
    }

    fn passkeys(&mut self, ui: &mut Ui, scene: &mut Scene) {
        widgets::subheading(ui, "Passkeys and security keys");
        let hint = match (scene.library.passkeys.is_empty(), can_remove(scene)) {
            (true, _) => Some("None yet. Add one to unlock with a YubiKey or another passkey."),
            (false, false) => Some(
                "Nothing else can unlock RuneDesk for now, so this one stays until you turn its \
                 lock off.",
            ),
            (_, true) => None,
        };
        if let Some(hint) = hint {
            widgets::note(ui, hint);
        }
        for passkey in &scene.library.passkeys {
            let about = format!("added {}", widgets::ago(passkey.created_at, scene.now));
            let (_, remove) = widgets::entry(
                ui,
                passkey.name.as_str().into(),
                about,
                "Remove",
                can_remove(scene),
            );
            if remove {
                self.removing = Some(passkey.handle.clone());
            }
        }
        if ui.add(Button::new("Add a passkey or security key…").small()).clicked() {
            scene.actions.push(Action::AddPasskey);
        }
        ui.add_space(14.0);
    }

    fn about(&mut self, ui: &mut Ui, scene: &mut Scene, settings: &mut Settings) {
        let build = identity::COMMIT.map(|commit| format!(" (build {commit:.7})"));
        let build = build.unwrap_or_default();
        let version = ui.label(format!("{} {}{build}", identity::PRODUCT, identity::VERSION));
        if std::mem::take(&mut self.shows_update) {
            version.scroll_to_me(Some(Align::Min));
        }
        scene.updating.show(ui, &mut scene.actions);
        let what_happens = if scene.is_phone {
            "It says when there is a new version, and how to install it."
        } else {
            "It downloads a new version by itself and then asks for a restart."
        };
        widgets::explained(
            ui,
            Toggle::new(&mut settings.look_for_updates, "Keep RuneDesk up to date"),
            &format!(
                "RuneDesk asks GitHub once a day, which sees your IP address and the version of \
                 RuneDesk. {what_happens}"
            ),
        );
        let place = format!(
            "Your sessions and secrets are stored on this computer and nowhere else. The sessions \
             are in {}.",
            scene.data.display()
        );
        widgets::note(ui, place);
        ui.horizontal_wrapped(|ui| {
            if ui.add(Button::new("Keyboard shortcuts").small()).clicked() {
                scene.actions.push(Action::ShowShortcuts);
            }
            if ui.add(Button::new("Restore default settings").small()).clicked() {
                self.confirm_defaults = true;
            }
        });
        ui.add(Link::new("All versions").href(updates::page()));
        ui.add_space(24.0);
    }
}

/// Whether there is one passkey, and the system cannot verify anyone instead.
fn is_only_way(scene: &Scene) -> bool {
    scene.library.passkeys.len() == 1 && scene.system_problem.is_some()
}

/// Whether passkeys can go. The only way into RuneDesk stays.
fn can_remove(scene: &Scene) -> bool {
    !(scene.vault.locks_app && is_only_way(scene))
}

pub fn change(scene: &mut Scene, after: Settings) {
    let before = scene.library.settings.clone();
    scene.actions.push(Action::Library(Request::ChangeSettings { before, after }));
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    widgets::heading(ui, title);
    add(ui);
    ui.add_space(14.0);
}

fn appearance(ui: &mut Ui, settings: &mut Settings) {
    let theme = |theme: &Theme| match theme {
        Theme::Dark => "Dark",
        Theme::Light => "Light",
        Theme::System => "Same as the system",
    };
    let accent = |accent: &Accent| match accent {
        Accent::Purple => "Electric purple",
        Accent::Violet => "Blue-violet",
        Accent::Cyan => "Cyan",
        Accent::Ember => "Ember",
    };
    select(ui, "Theme", &mut settings.theme, Theme::ALL.iter().map(|it| (*it, theme(it))));
    select(
        ui,
        "Accent color",
        &mut settings.accent,
        Accent::ALL.iter().map(|it| (*it, accent(it))),
    );
    widgets::explained(
        ui,
        Toggle::new(&mut settings.show_sidebar, "Show your sessions in a sidebar"),
        "On the left of an open session, if there is room. One click goes to another one.",
    );
}

fn terminal(ui: &mut Ui, settings: &mut Settings, scene: &Scene) {
    scene.fonts.show(ui, &mut settings.terminal_font);
    let mut sizes: Vec<f32> = (10..=20).map(|size| size as f32).collect();
    // An imported size that is not in the list stays selectable.
    if !sizes.contains(&settings.terminal_font_size) {
        sizes.insert(0, settings.terminal_font_size);
    }
    let sizes = sizes.into_iter().map(|size| (size, size.to_string()));
    select(ui, "Text size", &mut settings.terminal_font_size, sizes);
    // Nobody could copy from a terminal there without it.
    if !phone::is_phone(ui.ctx()) {
        ui.add(Toggle::new(&mut settings.copy_on_select, "Copy text as soon as it is selected"));
    }
    let confirm = "Ask before pasting more than one line";
    widgets::explained(
        ui,
        Toggle::new(&mut settings.paste_newline_confirm, confirm),
        "A line end can run what was pasted before you have read it.",
    );
    widgets::explained(
        ui,
        Toggle::new(&mut settings.show_statistics, "Show how busy a server is"),
        if scene.is_phone {
            "In a bar below its terminal. RuneDesk runs a small command on the server for that, \
             only while you look at the terminal. It needs Linux."
        } else {
            "A bar below the terminal on this computer or a Linux server. \
             On a server RuneDesk runs a short command while you look."
        },
    );
    ui.add_enabled_ui(settings.show_statistics, |ui| {
        widgets::explained(
            ui,
            Toggle::new(&mut settings.show_usage, "Show Claude and Codex usage"),
            if scene.is_phone {
                "Every five minutes while the bar is in sight. Codex uses its own login. \
                 Point at a gauge or tap it to see the account on the server. \
                 Turn this off and on again to offer Claude Code setup in all sessions."
            } else {
                "On this computer or a server, every five minutes while the bar is in sight. \
                 Codex uses its own login. Turn this off and on again to offer Claude Code setup in all sessions."
            },
        );
    });
}

fn security(ui: &mut Ui, settings: &mut Settings, scene: &mut Scene) {
    if let Some(problem) = &scene.vault.unavailable {
        widgets::error(ui, problem.as_str());
        widgets::note(
            ui,
            "Sessions still work, and ask for their passwords. RuneDesk tries again the next \
             time a secret is needed.",
        );
    }
    app_lock(ui, scene);
    if scene.vault.locks_app {
        lock_after(ui, &mut settings.auto_lock_minutes, scene.cannot_lock);
    }
    widgets::explained(
        ui,
        Toggle::new(&mut settings.require_os_auth, "Verify it is you before each reveal"),
        "Before RuneDesk shows the secret of a shared login. Turning this off needs it too.",
    );
}

/// Changes only once someone was verified, so nobody locks themselves out.
fn app_lock(ui: &mut Ui, scene: &mut Scene) {
    let is_on = scene.vault.locks_app;
    let mut wanted = is_on;
    let cannot_start = !is_on && scene.cannot_lock.is_some();
    let ways = if cfg!(windows) {
        "Windows Hello (your fingerprint, face or PIN)"
    } else if cfg!(target_os = "macos") {
        "Touch ID or the password of your Mac"
    } else {
        "the password of your system"
    };
    let or_passkey =
        if security_key::ARE_SUPPORTED { " or a passkey from the list below" } else { "" };
    let about = format!(
        "It then opens with {ways}{or_passkey}, and shows nothing before \
         that. This hides your sessions. It does not encrypt them."
    );
    let toggle = Toggle::new(&mut wanted, "Lock RuneDesk").disabled(cannot_start);
    widgets::explained(ui, toggle, &about);
    if let Some(reason) = scene.cannot_lock.filter(|_| cannot_start) {
        widgets::note(ui, format!("Nothing could unlock it for now. {reason}"));
    }
    if wanted != is_on {
        scene.actions.push(Action::LockApp(wanted));
    }
}

fn lock_after(ui: &mut Ui, minutes: &mut u32, cannot_lock: Option<&str>) {
    let mut choices = vec![5, 15, 30, 60, 0];
    // An imported value that is not in the list stays selectable.
    if !choices.contains(minutes) {
        choices.insert(0, *minutes);
    }
    let label = |minutes: u32| match minutes {
        0 => "Only when RuneDesk opens".to_owned(),
        60 => "After 1 hour without input".to_owned(),
        minutes => format!("After {minutes} minutes without input"),
    };
    let choices = choices.into_iter().map(|minutes| (minutes, label(minutes)));
    select(ui, "Lock it by itself", minutes, choices);
    if let Some(reason) = cannot_lock {
        widgets::note(
            ui,
            format!("For now it does not, because nothing could unlock it. {reason}"),
        );
    }
}

fn known_hosts(ui: &mut Ui, scene: &mut Scene) {
    widgets::subheading(ui, "Known hosts");
    if scene.library.known_hosts.is_empty() {
        widgets::note(ui, "None yet. RuneDesk asks before trusting a server for the first time.");
    }
    for host in &scene.library.known_hosts {
        let address = host_port(&host.host, host.port);
        let (trust, detail) = match &host.trust {
            HostTrust::Trusted { public_key } => {
                ("trusted", trust::fingerprint(&host.algorithm, public_key))
            }
            HostTrust::Unverified { .. } => (
                "from the old app, not trusted yet",
                "RuneDesk asks again before it connects".to_owned(),
            ),
        };
        let about = format!("{} · {trust}", host.algorithm);
        let name = RichText::new(address).monospace();
        let (about, forget) = widgets::entry(ui, name, about, "Forget", true);
        fastframe_ui::Tooltip::new(detail).show(about);
        if forget {
            let (host, port) = (host.host.clone(), host.port);
            scene.actions.push(Action::Library(Request::ForgetHost { host, port }));
        }
    }
    if ui.add(Button::new("Import known_hosts…").small()).clicked() {
        scene.actions.push(Action::Pick(Pick::KnownHosts));
    }
    ui.add_space(14.0);
}

/// Reads the keys OpenSSH trusts. The file is never changed.
pub fn read_keys(path: &Path) -> Result<KnownHostsFile, String> {
    let text = std::fs::read(path)
        .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
    let file = KnownHostsFile::parse(&String::from_utf8_lossy(&text));
    if file.keys.is_empty() && file.skipped.is_empty() {
        return Err(format!("{} holds no keys.", path.display()));
    }
    Ok(file)
}

/// The shortcuts, read from the same table the app obeys.
pub fn shortcuts(ctx: &Context, open: &mut bool) {
    fastframe_ui::Dialog::new("shortcuts").title("Keyboard shortcuts").width(560.0).show(
        ctx,
        open,
        |ui| {
            ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                for place in Place::ALL {
                    widgets::subheading(ui, place.title());
                    for binding in keys::help(place) {
                        ui.horizontal(|ui| {
                            ui.label(binding.help);
                            let right = egui::Layout::right_to_left(egui::Align::Center);
                            ui.with_layout(right, |ui| ui.add(Kbd::shortcut(binding.shortcut)));
                        });
                    }
                    if place == Place::Terminal {
                        let keys = if ctx.os().is_mac() {
                            "⌘C copies the selection, and Ctrl+C interrupts the program. ⌘V and \
                             the right button paste. ⌘ and a click open a link."
                        } else {
                            "Ctrl+C copies the selection, or interrupts the program when nothing \
                             is selected. Ctrl+V and the right button paste. Ctrl and a click \
                             open a link."
                        };
                        let mouse = "Shift selects text while a program uses the mouse.";
                        widgets::note(ui, format!("{keys} {mouse}"));
                    }
                    ui.add_space(10.0);
                }
            });
        },
    );
}
