//! Importing hosts from an OpenSSH configuration, after a look at what it holds.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{Context, ScrollArea, Ui};
use fastframe_ui::{Button, Dialog, Disclosure, Toggle};

use super::widgets::{self, count};
use super::{Action, Scene};
use crate::librarian::Request;
use crate::model::{Session, SessionFields, SessionId};
use crate::platform::files::Pick;
use crate::ssh_config::{ConfigPreview, Skipped};
use crate::store::Library;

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
    id: SessionId,
    fields: SessionFields,
    chosen: bool,
    known: bool,
    /// What its jump host is called, if it has one.
    through: Option<String>,
}

/// Reads the file without running or resolving anything in it.
pub fn read_config(path: &Path, home: &Path) -> Result<ConfigPreview, String> {
    let text = std::fs::read(path).map_err(|error| format!("This file cannot be read: {error}"))?;
    Ok(ConfigPreview::parse(&String::from_utf8_lossy(&text), home))
}

impl HostImport {
    pub fn new(path: PathBuf) -> Self {
        Self { path, state: State::Reading }
    }

    pub fn read(&mut self, result: Result<ConfigPreview, String>, scene: &Scene) {
        self.state = match result {
            Err(reason) => State::Failed(reason),
            Ok(preview) => {
                let hosts = hosts(preview.sessions(), scene.library);
                State::Ready { hosts, skipped: preview.skipped }
            }
        };
    }

    /// Returns whether it stays open.
    pub fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        let mut open = true;
        let mut done = false;
        let path = match self.path.file_name() {
            // The rest is the folder of a copy, which nobody knows.
            Some(name) if scene.is_phone => Path::new(name).display(),
            _ => self.path.display(),
        };
        let path = path.to_string();
        Dialog::new("import-hosts").title("Import SSH config").width(600.0).show(
            ctx,
            &mut open,
            |ui| {
                widgets::note(ui, path);
                if ui.add(Button::new("Choose another file…").small()).clicked() {
                    scene.actions.push(Action::Pick(Pick::SshConfig));
                }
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

/// What the file has, with a choice for each. A jump host that is saved already stays the
/// one that others go through.
fn hosts(sessions: Vec<(SessionId, SessionFields)>, library: &Library) -> Vec<Host> {
    let saved = saved_already(&sessions, library);
    let jump_hosts: HashMap<_, _> = sessions
        .iter()
        .map(|(id, fields)| {
            let saved = saved.get(id).map(|saved| (saved.id.clone(), &saved.fields));
            let (new_id, fields) = saved.unwrap_or((id.clone(), fields));
            (id.clone(), (new_id, fields.name.clone()))
        })
        .collect();
    let host = |(id, mut fields): (SessionId, SessionFields)| {
        let known = saved.contains_key(&id);
        let jump_host = fields.through.take().and_then(|id| jump_hosts.get(&id).cloned());
        let (through, name) = jump_host.unzip();
        fields.through = through;
        Host { id, fields, chosen: !known, known, through: name }
    };
    sessions.into_iter().map(host).collect()
}

/// The saved session for each one that is there already. The same address behind another
/// jump host is another computer.
fn saved_already<'a>(
    sessions: &[(SessionId, SessionFields)],
    library: &'a Library,
) -> HashMap<SessionId, &'a Session> {
    fn place<'a>(fields: &'a SessionFields, through: Option<&'a SessionId>) -> impl PartialEq + 'a {
        (fields.protocol, &fields.host, fields.port, &fields.username, through)
    }
    let mut saved = HashMap::<SessionId, &Session>::new();
    // Each round finds the ones whose jump host was found before. Circles never are.
    loop {
        let find = |(id, fields): &(SessionId, SessionFields)| {
            let through = match &fields.through {
                Some(jump_host) => Some(&saved.get(jump_host).copied()?.id),
                None => None,
            };
            let is_same = |saved: &&Session| {
                place(&saved.fields, saved.fields.through.as_ref()) == place(fields, through)
            };
            Some((id.clone(), library.sessions.iter().find(is_same)?))
        };
        let missing = sessions.iter().filter(|(id, _)| !saved.contains_key(id));
        let found: Vec<(SessionId, &Session)> = missing.filter_map(find).collect();
        if found.is_empty() {
            return saved;
        }
        saved.extend(found);
    }
}

/// Nobody gets a session without its jump host, which would not connect.
fn choose_jump_hosts(hosts: &mut [Host]) {
    loop {
        let chosen = hosts.iter().filter(|host| host.chosen);
        let needed: Vec<_> = chosen.filter_map(|host| host.fields.through.clone()).collect();
        let is_missing = |host: &&mut Host| !host.chosen && needed.contains(&host.id);
        let Some(missing) = hosts.iter_mut().find(is_missing) else { return };
        missing.chosen = true;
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
            if let Some(jump_host) = &host.through {
                about += &format!(" · through {jump_host}");
            }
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
    choose_jump_hosts(hosts);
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
        let chosen = hosts.iter().filter(|host| host.chosen);
        let sessions = chosen.map(|host| (host.id.clone(), host.fields.clone())).collect();
        scene.actions.push(Action::Library(Request::ImportHosts(sessions)));
    }
    import
}
