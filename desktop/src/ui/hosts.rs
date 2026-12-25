//! Importing hosts from an OpenSSH configuration, after a look at what it holds.

use std::path::{Path, PathBuf};

use egui::{Context, ScrollArea, Ui};
use fastframe_ui::{Button, Dialog, Disclosure, Toggle};

use super::widgets::{self, count};
use super::{Action, Scene};
use crate::librarian::Request;
use crate::model::SessionFields;
use crate::platform::files::Pick;
use crate::ssh_config::{ConfigPreview, Skipped};

pub struct HostImport {
    path: PathBuf,
    state: State,
}

enum State {
    Reading,
    Failed(String),
    Ready { hosts: Vec<Host>, skipped: Vec<Skipped> },
}

struct Host {
    fields: SessionFields,
    chosen: bool,
    known: bool,
}

/// Reads the file without running or resolving anything in it.
pub fn read_config(path: &Path, home: &Path) -> Result<ConfigPreview, String> {
    let text = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(ConfigPreview::parse(&String::from_utf8_lossy(&text), home))
}

impl HostImport {
    pub fn new(path: PathBuf) -> Self {
        Self { path, state: State::Reading }
    }

    pub fn read(&mut self, result: Result<ConfigPreview, String>, scene: &Scene) {
        self.state = match result {
            Err(reason) => State::Failed(reason),
            Ok(ConfigPreview { hosts, skipped }) => {
                let hosts = hosts.into_iter().map(|host| Host::new(host.into_fields(), scene));
                State::Ready { hosts: hosts.collect(), skipped }
            }
        };
    }

    /// Returns whether it stays open.
    pub fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        let mut open = true;
        let mut done = false;
        let path = self.path.display().to_string();
        Dialog::new("import-hosts").title("Import SSH config").width(600.0).show(
            ctx,
            &mut open,
            |ui| {
                ui.horizontal(|ui| {
                    if ui.add(Button::new("Choose another file…").small()).clicked() {
                        scene.actions.push(Action::Pick(Pick::SshConfig));
                    }
                    widgets::note(ui, path);
                });
                ui.add_space(8.0);
                match &mut self.state {
                    State::Reading => _ = widgets::note(ui, "Reading…"),
                    State::Failed(reason) => _ = widgets::error(ui, reason.as_str()),
                    State::Ready { hosts, skipped } => done = preview(ui, scene, hosts, skipped),
                }
            },
        );
        open && !done
    }
}

impl Host {
    fn new(fields: SessionFields, scene: &Scene) -> Self {
        let known = scene.library.sessions.iter().any(|session| {
            let saved = &session.fields;
            (saved.protocol, &saved.host, saved.port, &saved.username)
                == (fields.protocol, &fields.host, fields.port, &fields.username)
        });
        Self { fields, chosen: !known, known }
    }
}

/// Returns whether the import was started.
fn preview(ui: &mut Ui, scene: &mut Scene, hosts: &mut [Host], skipped: &[Skipped]) -> bool {
    if hosts.is_empty() {
        widgets::note(ui, "This file has no plain Host entries to import.");
    }
    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
        for host in hosts.iter_mut() {
            let mut about = host.fields.target();
            if host.known {
                about += " · already saved";
            } else if host.fields.username.is_none() {
                about += " · needs a username before connecting";
            }
            let style = &fastframe_ui::toggle_styles::Checkbox;
            let name = host.fields.name.clone();
            let toggle = Toggle::new(&mut host.chosen, name).style(style);
            widgets::explained(ui, toggle, &about);
            ui.add_space(4.0);
        }
    });
    if !skipped.is_empty() {
        let title = format!("{} not imported", count(skipped.len(), "line"));
        Disclosure::new(title).id_salt("skipped-lines").show(ui, |ui| {
            ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                for Skipped { line, reason } in skipped {
                    widgets::note(ui, format!("Line {line}: {reason}"));
                }
            });
        });
    }
    ui.add_space(10.0);
    let chosen = hosts.iter().filter(|host| host.chosen).count();
    let label = format!("Import {}", count(chosen, "host"));
    let import = ui.add(Button::primary(label).disabled(chosen == 0)).clicked();
    if import {
        let fields = hosts.iter().filter(|host| host.chosen).map(|host| host.fields.clone());
        scene.actions.push(Action::Library(Request::ImportHosts(fields.collect())));
    }
    import
}
