//! What the settings say about new versions, and where an update stands.

use std::time::{Duration, Instant};

use egui::{OpenUrl, Ui};
use fastframe_ui::{Button, Progress};

use super::{Action, widgets};
use crate::identity;
use crate::updates::{Job, Update, Way};

/// How long after the last look RuneDesk looks again by itself.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Something that the updater reports from its own thread.
#[derive(Debug)]
pub enum News {
    Looked {
        result: Result<Option<Update>, String>,
        /// Whether someone asked for it, and waits for the answer.
        asked: bool,
    },
    /// In percent.
    Received(u8),
    Downloaded(Result<Job, String>),
    /// The new version replaces this one as soon as RuneDesk has ended.
    Installing(Result<(), String>),
    /// This version stays, after an update to it.
    Kept(Result<(), String>),
}

/// What people hear about a new version, wherever they are in RuneDesk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    pub version: String,
    /// Whether only a restart is missing. Otherwise the settings say how to get it.
    pub is_ready: bool,
}

/// Where the next version is.
#[derive(Debug, Default)]
enum Step {
    #[default]
    Elsewhere,
    Looking,
    /// How much of it is here, in percent.
    Arriving(u8),
    Ready(Job),
    Installing,
}

#[derive(Debug, Default)]
pub struct Updating {
    step: Step,
    /// The newest version, if it is newer than this one.
    found: Option<Update>,
    /// What people have heard last.
    announced: Option<Announcement>,
    looked_at: Option<Instant>,
    /// Why the last step failed. What was there before it still counts.
    problem: Option<String>,
}

impl Updating {
    /// When RuneDesk looks for a new version by itself. Never while one is on its way.
    pub fn next_look(&self, now: Instant) -> Option<Instant> {
        let is_idle = matches!(self.step, Step::Elsewhere);
        is_idle.then(|| self.looked_at.map_or(now, |looked_at| looked_at + EVERY))
    }

    pub fn look(&mut self, now: Instant) {
        self.step = Step::Looking;
        self.looked_at = Some(now);
    }

    /// Whoever asked for it sees the answer in the settings, so that needs no message.
    pub fn looked(&mut self, result: Result<Option<Update>, String>, asked: bool) {
        self.step = Step::Elsewhere;
        match result {
            Ok(found) => {
                self.problem = None;
                self.found = found;
                if asked {
                    self.announce();
                }
            }
            Err(reason) => {
                self.problem = Some(format!("RuneDesk could not look for a new version. {reason}"));
            }
        }
    }

    /// Returns what people have not heard yet. It is quiet while the version is on its way.
    pub fn announce(&mut self) -> Option<Announcement> {
        let is_ready = match self.step {
            Step::Elsewhere => false,
            Step::Ready(_) => true,
            Step::Looking | Step::Arriving(_) | Step::Installing => return None,
        };
        let version = self.found.as_ref()?.version.clone();
        let news = Some(Announcement { version, is_ready });
        if self.announced == news {
            return None;
        }
        self.announced.clone_from(&news);
        news
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.step, Step::Ready(_))
    }

    /// The version to download, if RuneDesk can install it.
    pub fn download(&mut self) -> Option<String> {
        let is_here = |found: &&Update| found.way == Way::Here;
        let version = self.found.as_ref().filter(is_here)?.version.clone();
        self.step = Step::Arriving(0);
        self.problem = None;
        Some(version)
    }

    pub fn received(&mut self, percent: u8) {
        self.step = Step::Arriving(percent);
    }

    pub fn downloaded(&mut self, result: Result<Job, String>) {
        match result {
            Ok(install) => self.step = Step::Ready(install),
            Err(reason) => self.failed(format!("The download failed. {reason}")),
        }
    }

    pub fn install(&mut self) -> Option<Job> {
        match std::mem::replace(&mut self.step, Step::Installing) {
            Step::Ready(install) => Some(install),
            step => {
                self.step = step;
                None
            }
        }
    }

    pub fn install_failed(&mut self, reason: &str) {
        self.failed(format!("The update did not start. {reason}"));
    }

    fn failed(&mut self, problem: String) {
        self.step = Step::Elsewhere;
        self.problem = Some(problem);
    }

    pub fn show(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        if let Some(problem) = &self.problem {
            widgets::error(ui, problem);
        }
        let version = self.found.as_ref().map_or("", |found| &found.version);
        let name = format!("{} {version}", identity::PRODUCT);
        let look = |ui: &mut Ui, actions: &mut Vec<Action>| {
            if ui.add(Button::new("Look for a new version").small()).clicked() {
                actions.push(Action::LookForUpdates);
            }
        };
        match (&self.step, &self.found) {
            (Step::Looking, _) => _ = widgets::note(ui, "Looking for a new version…"),
            (Step::Installing, _) => _ = widgets::note(ui, "Restarting…"),
            (Step::Elsewhere, None) => {
                if self.looked_at.is_some() && self.problem.is_none() {
                    widgets::note(ui, "This is the newest version.");
                }
                look(ui, actions);
            }
            (Step::Elsewhere, Some(found)) => {
                ui.label(format!("{name} is out."));
                if let Way::ByHand(advice) = &found.way {
                    widgets::note(ui, advice);
                }
                ui.horizontal(|ui| {
                    let is_here = found.way == Way::Here;
                    let get = if is_here { "Download" } else { "Open the download page" };
                    let wants_it = ui.add(Button::primary(get).small()).clicked();
                    if wants_it && is_here {
                        actions.push(Action::DownloadUpdate);
                    } else if wants_it {
                        ui.ctx().open_url(OpenUrl::new_tab(found.page()));
                    }
                    look(ui, actions);
                });
            }
            (Step::Arriving(percent), _) => {
                let text = format!("Downloading {name}, {percent} %");
                widgets::note(ui, &text);
                ui.add(Progress::new().value(f32::from(*percent)).small().label(text));
            }
            (Step::Ready(_), _) => {
                ui.label(format!("{name} is ready."));
                widgets::note(ui, "RuneDesk closes, installs it and opens again.");
                if ui.add(Button::primary("Restart and install").small()).clicked() {
                    actions.push(Action::RestartToUpdate);
                }
            }
        }
    }
}
