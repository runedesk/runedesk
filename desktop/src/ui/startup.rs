//! What the window shows before there is a library to work with: loading, a
//! library that will not open, and the first run.

use std::path::{Path, PathBuf};

use egui::Ui;
use fastframe_ui::{Button, Tag};

use super::icons::Icon;
use super::widgets::{self, count};
use super::{Action, Scene};
use crate::librarian::{Desk, Request};
use crate::model::Millis;
use crate::platform::files::Pick;
use crate::store::{Backup, ImportPlan, ImportSummary};

pub fn loading(ui: &mut Ui) {
    egui::CentralPanel::default().show(ui, |ui| {
        ui.centered_and_justified(|ui| widgets::note(ui, "Opening your sessions…"));
    });
}

/// The library exists but cannot be read. Nothing here changes it without a click.
pub fn unavailable(ui: &mut Ui, desk: &Desk, reason: &str, backups: &[Backup], now: Millis) {
    egui::CentralPanel::default().show(ui, |ui| {
        widgets::column(ui, 560.0, |ui| {
            ui.add_space(72.0);
            widgets::heading(ui, "Your sessions could not be opened");
            ui.add_space(6.0);
            widgets::error(ui, reason);
            widgets::note(ui, "Nothing was changed.");
            ui.add_space(12.0);
            if ui.add(Button::primary("Try again")).clicked() {
                desk.reopen(None);
            }
            if backups.is_empty() {
                return;
            }
            ui.add_space(20.0);
            widgets::subheading(ui, "Restore a backup");
            widgets::note(
                ui,
                "The file that does not open is kept beside it under a new name, and the backup \
                 stays too.",
            );
            ui.add_space(6.0);
            for backup in backups {
                ui.horizontal(|ui| {
                    let label =
                        format!("Restore the copy from {}", widgets::ago(backup.taken_at, now));
                    if ui.add(Button::new(label).small()).clicked() {
                        desk.reopen(Some(backup.clone()));
                    }
                });
            }
        });
    });
}

/// The first run, and the import of a RuneDesk 0.1 profile.
#[derive(Default)]
pub struct Welcome {
    /// Electron profiles found on this computer.
    found: Vec<PathBuf>,
    step: Step,
}

#[derive(Default)]
enum Step {
    #[default]
    Choose,
    Reading,
    Refused(String),
    Preview(Box<Preview>),
    Importing,
}

struct Preview {
    path: PathBuf,
    plan: ImportPlan,
    summary: ImportSummary,
}

impl Welcome {
    pub fn new(found: Vec<PathBuf>) -> Self {
        Self { found, step: Step::Choose }
    }

    pub fn reading(&mut self) {
        self.step = Step::Reading;
    }

    pub fn read(&mut self, path: PathBuf, plan: Result<ImportPlan, String>) {
        self.step = match plan {
            Ok(plan) => {
                let summary = plan.summary();
                Step::Preview(Box::new(Preview { path, plan, summary }))
            }
            Err(reason) => Step::Refused(reason),
        };
    }

    /// The library refused the import. It is unchanged, so another try is fine.
    pub fn import_failed(&mut self, reason: String) {
        self.step = Step::Refused(reason);
    }

    pub fn is_importing(&self) -> bool {
        matches!(self.step, Step::Importing)
    }

    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                widgets::column(ui, 560.0, |ui| {
                    ui.add_space(56.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    match &self.step {
                        Step::Choose => self.choose(ui, scene, None),
                        Step::Refused(reason) => self.choose(ui, scene, Some(reason)),
                        Step::Reading => _ = widgets::note(ui, "Reading the profile…"),
                        Step::Importing => _ = widgets::note(ui, "Importing…"),
                        Step::Preview(preview) => {
                            let next = show_preview(ui, preview, scene);
                            self.step = next.unwrap_or_else(|| std::mem::take(&mut self.step));
                        }
                    }
                });
            });
        });
    }

    fn choose(&self, ui: &mut Ui, scene: &mut Scene, problem: Option<&str>) {
        widgets::heading(ui, "Welcome to RuneDesk");
        if let Some(problem) = problem {
            widgets::error(ui, problem);
            widgets::note(ui, "Nothing was imported or changed.");
        }
        widgets::note(
            ui,
            "Already used RuneDesk 0.1? Bring your sessions over. Close the old app first. \
             Your old data stays where it is, so you can go back to it. It does not get what \
             you change here.",
        );
        widgets::note(
            ui,
            "Saved passwords and keys do not come along. RuneDesk asks for each one the first \
             time it is needed, and a shared login only once.",
        );
        ui.add_space(8.0);
        for path in &self.found {
            let color = fastframe_ui::tokens(ui.ctx()).primary.foreground;
            let import = Button::primary("Import existing RuneDesk data")
                .icon(Icon::Folder.image(color, 16.0));
            let import =
                fastframe_ui::Tooltip::new(path.display().to_string()).show(ui.add(import));
            if import.clicked() {
                scene.actions.push(Action::ReadProfile(path.clone()));
            }
            widgets::note(ui, path.display().to_string());
        }
        ui.horizontal(|ui| {
            if ui.add(Button::new("Choose file…")).clicked() {
                scene.actions.push(Action::Pick(Pick::LegacyProfile));
            }
            if ui.add(Button::new("Start empty")).clicked() {
                scene.actions.push(Action::StartEmpty);
            }
        });
    }
}

/// Returns the step to continue with once someone decides.
fn show_preview(ui: &mut Ui, preview: &Preview, scene: &mut Scene) -> Option<Step> {
    let Preview { path, plan, summary } = preview;
    widgets::heading(ui, "Ready to import");
    widgets::note(ui, path.display().to_string());
    ui.horizontal_wrapped(|ui| {
        for (count, name) in [(summary.ssh, "SSH"), (summary.rdp, "RDP"), (summary.sftp, "SFTP")] {
            ui.add(Tag::new(format!("{count} {name}")));
        }
        ui.add(Tag::new(count(summary.credentials, "shared login")));
        ui.add(Tag::new(count(summary.known_hosts, "known host")));
    });
    if summary.needs_input > 0 {
        let secrets = count(summary.needs_input, "saved secret");
        widgets::note(ui, format!("{secrets} will be asked for again when first needed."));
    }
    if summary.orphaned_secrets > 0 {
        let leftovers = count(summary.orphaned_secrets, "leftover secret");
        widgets::note(ui, format!("{leftovers} belonged to nothing and will be left behind."));
    }
    if !summary.reset_preferences.is_empty() {
        let names = summary.reset_preferences.join(", ");
        widgets::note(ui, format!("Unreadable preferences start at their defaults: {names}."));
    }
    if summary.known_hosts > 0 {
        widgets::note(ui, "Known hosts are listed but not trusted. You confirm each server once.");
    }
    if summary.needs_repair > 0 {
        ui.add_space(6.0);
        widgets::subheading(ui, "These import, but need a detail before they can connect");
        for (session, problem) in plan.needs_repair() {
            widgets::note(ui, format!("{}: {problem}", session.fields.name));
        }
    }
    ui.add_space(10.0);
    let mut next = None;
    ui.horizontal(|ui| {
        if ui.add(Button::primary("Import")).clicked() {
            let request = Request::ImportProfile(Box::new(plan.clone()));
            scene.actions.push(Action::Library(request));
            next = Some(Step::Importing);
        }
        if ui.add(Button::new("Cancel")).clicked() {
            next = Some(Step::Choose);
        }
    });
    next
}

/// Reads and checks a profile. It is only opened for reading.
pub fn read_profile(path: &Path) -> Result<ImportPlan, String> {
    ImportPlan::read(path).map_err(|error| error.to_string())
}
