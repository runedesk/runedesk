//! The two account gauges and the question about changing Claude Code.

use std::sync::Arc;
use std::time::Duration;

use egui::{
    Align2, Context, FontId, Label, Rect, Response, RichText, Role, Sense, Ui, UiBuilder, Vec2,
    WidgetInfo, vec2,
};
use fastframe_ui::{Button, Dialog, tokens};

use super::{Measure, RING, ring};
use crate::metrics::Sample;
use crate::metrics::limits::{Account, Claude, INTERVAL, Limit, Limits, Order, Reading};
use crate::model::{Protocol, SessionId, THIS_COMPUTER};
use crate::runtime::Input;
use crate::ui::{Action, Scene, settings, widgets};
use crate::workspace::{ConnectionId, Tab};

/// What the longest number of a column needs when its name is above it.
pub(super) const COLUMN: f32 = 48.0;
/// What a tool needs to show both of its limits in one line.
pub(super) const BOTH: f32 = 222.0;
const PLANS: &str = "Claude Code reports limits only on paid Claude plans such as Pro and Max, \
                     and only after its first answer.";

#[derive(Default)]
pub(crate) struct Bar {
    watching: bool,
    reading: Reading,
    page: Option<Page>,
    waiting: bool,
    problem: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Claude,
    Codex,
}

#[derive(Clone, Copy)]
enum Page {
    Details(Tool),
    Install,
    Remove,
}

pub(super) struct Gauge {
    tool: Tool,
    limits: Limits,
    account: Option<Arc<Account>>,
    offer: bool,
}

fn signed_in(account: &Account) -> String {
    let mut line = format!("Signed in as {}", account.email);
    if let Some(name) = &account.workspace {
        line.push_str(" · ");
        line.push_str(name);
    }
    line
}

fn setup_id(tab: &Tab) -> SessionId {
    if tab.session.fields.protocol == Protocol::Local {
        THIS_COMPUTER.into()
    } else {
        tab.session.id.clone()
    }
}

impl Bar {
    pub(super) fn show(&mut self, scene: &mut Scene, tab: &Tab, wanted: bool) {
        if wanted && !self.watching {
            self.watching = true;
            scene.actions.push(Action::Send(tab.connection, Input::Usage(Order::Start)));
        } else if !wanted {
            self.hide(scene, tab.connection);
        }
    }

    pub(super) fn hide(&mut self, scene: &mut Scene, connection: ConnectionId) {
        if std::mem::take(&mut self.watching) {
            scene.actions.push(Action::Send(connection, Input::Usage(Order::Stop)));
        }
        self.page = None;
    }

    pub(super) fn receive(&mut self, reading: Reading) {
        if self.watching {
            self.reading = reading;
        }
    }

    pub(super) fn changed(&mut self, result: Result<bool, String>) {
        self.waiting = false;
        match result {
            Ok(true) => self.reading.claude = Claude::Installed(Limits::default()),
            Ok(false) => self.reading.claude = Claude::Available,
            Err(reason) => self.problem = Some(reason),
        }
    }

    pub(super) fn tools(&self, scene: &Scene, tab: &Tab) -> Vec<Gauge> {
        let mut tools = Vec::new();
        if !self.watching {
            return tools;
        }
        let now = scene.now / 1000;
        let settings = &scene.library.settings;
        let claude = match self.reading.claude {
            Claude::Installed(limits) => Some(limits.current(now)),
            Claude::Available if !settings.declined_claude.contains(&setup_id(tab)) => {
                Some(Limits::default())
            }
            _ => None,
        };
        if let Some(limits) = claude {
            tools.push(Gauge {
                tool: Tool::Claude,
                limits,
                account: self.reading.claude_account.clone(),
                offer: self.reading.claude == Claude::Available,
            });
        }
        let limits = self.reading.codex.current(now);
        if limits.fullest().is_some() {
            tools.push(Gauge {
                tool: Tool::Codex,
                limits,
                account: self.reading.codex_account.clone(),
                offer: false,
            });
        }
        tools
    }

    pub fn has_dialog(&self) -> bool {
        self.watching && (self.page.is_some() || self.problem.is_some())
    }

    pub fn dialog(&mut self, ctx: &Context, scene: &mut Scene, tab: &Tab) {
        if !self.has_dialog() {
            return;
        }
        let mut open = true;
        if let Some(reason) = &self.problem {
            let mut close = false;
            Dialog::new("usage-error")
                .title("Claude Code usage")
                .width(430.0)
                .footer(|ui| close = ui.add(Button::new("Close")).clicked())
                .show(ctx, &mut open, |ui| {
                    widgets::error(ui, reason);
                });
            if close || !open {
                self.problem = None;
            }
            return;
        }
        let Some(page) = self.page else { return };
        if let Page::Details(tool) = page {
            // Use the latest reading even if it changed while the window was open.
            self.page = self
                .tools(scene, tab)
                .into_iter()
                .find(|gauge| gauge.tool == tool && !gauge.offer)
                .and_then(|gauge| gauge.window(ctx, scene));
            return;
        }
        let local = tab.session.fields.protocol == Protocol::Local;
        let install = matches!(page, Page::Install);
        let (title, yes) = if install {
            ("Set up Claude Code usage?", "Set up")
        } else {
            ("Remove Claude Code usage?", "Remove")
        };
        let (mut agree, mut decline, mut cancel) = (false, false, false);
        let buttons = |ui: &mut Ui| {
            agree = ui.add(Button::primary(yes)).clicked();
            cancel = ui.add(Button::new("Cancel")).clicked();
        };
        Dialog::new("usage").title(title).width(470.0).footer(buttons).show(ctx, &mut open, |ui| {
            widgets::ignore_held_keys(ui);
            if install && let Some(account) = &self.reading.claude_account {
                ui.add(Label::new(signed_in(account)).wrap());
            }
            if local {
                ui.label("On this computer, in your ~/.claude folder");
            } else {
                ui.label(format!("On {} for this SSH account, in ~/.claude", tab.session.fields.host));
            }
            if install {
                ui.label(PLANS);
                ui.label("RuneDesk writes runedesk-usage.sh and sets statusLine in settings.json to run it. It creates the folder and settings file if needed.");
                ui.label("The script keeps a copy of the old status line. It passes the same input to the old command and shows its output.");
                ui.label("After an answer it saves only percentages, reset times and the time of the reading in runedesk-usage. Only this account can read it.");
                ui.label("Open Claude in the bar to undo this. Turning off the bar stops checks but leaves these files in place.");
                let choice = if local { "Don't ask again on this computer" } else { "Don't ask again for this session" };
                decline = ui.add(Button::ghost(choice)).clicked();
            } else {
                ui.label("RuneDesk restores the old statusLine in settings.json, or removes the one it added. If you replaced it, your new status line stays. RuneDesk deletes its own runedesk-usage.sh and runedesk-usage.");
            }
        });
        if decline {
            let mut settings = scene.library.settings.clone();
            settings.declined_claude.insert(setup_id(tab));
            settings::change(scene, settings);
        } else if agree && !local && !tab.session.fields.offers_files() {
            self.problem = Some("SFTP is off for this session. RuneDesk needs it to change the Claude Code status line.".into());
        } else if agree {
            self.waiting = true;
            let order = if install { Order::Install } else { Order::Remove };
            scene.actions.push(Action::Send(tab.connection, Input::Usage(order)));
        }
        if agree || decline || cancel || !open {
            self.page = None;
        }
    }

    /// Only the pane in front shows its window. A screen reader clicks without the press
    /// that brings a pane to the front.
    fn open(&mut self, scene: &mut Scene, tab: &Tab, gauge: &Gauge) {
        self.page = Some(gauge.open());
        scene.actions.push(Action::Focus(tab.id));
    }

    pub(super) fn gauges(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab, tools: &[Gauge]) {
        let both = ui.available_width() >= BOTH * tools.len() as f32;
        for gauge in tools {
            let theme = tokens(ui.ctx());
            let now = scene.now / 1000;
            let enabled = gauge.enabled(self.waiting);
            let group = ui.scope_builder(UiBuilder::new().sense(Sense::CLICK), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let text = |s: &str| RichText::new(s).size(12.5).color(theme.muted_foreground);
                let label = if !enabled {
                    "Claude…"
                } else if gauge.offer {
                    "Set up Claude"
                } else {
                    gauge.name()
                };
                let clicked = ui.add_enabled(enabled, Button::ghost(label).small()).clicked();
                for (name, limit) in gauge.windows() {
                    if !both && Some(limit) != gauge.limits.fullest() {
                        continue;
                    }
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(RING), Sense::hover());
                    let share = limit.percent / 100.0;
                    ring(ui, rect, share, Measure::Memory.color(&theme, Some(share)));
                    if both {
                        ui.add(Label::new(text(name)).selectable(false));
                    }
                    let percent =
                        RichText::new(format!("{:.0}%", limit.percent)).size(12.5).monospace();
                    ui.add(Label::new(percent).selectable(false));
                    if !both {
                        break;
                    }
                    ui.add_space(5.0);
                }
                if gauge.old(now) {
                    ui.add(Label::new(text("old")).selectable(false));
                }
                clicked
            });
            if enabled && (group.inner || group.response.clicked()) {
                self.open(scene, tab, gauge);
            }
            gauge.tooltip(group.response, scene);
            ui.add_space(6.0);
        }
    }

    /// Two short lines leave room for all five shares, even on a phone. In a narrower pane
    /// the limits come first.
    pub(super) fn small(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        tab: &Tab,
        sample: Option<&Sample>,
        tools: &[Gauge],
    ) -> bool {
        let theme = tokens(ui.ctx());
        ui.spacing_mut().item_spacing.x = 0.0;
        let columns = (ui.available_width() / COLUMN) as usize;
        let measures = [Measure::Cpu, Measure::Memory, Measure::Disk]
            .into_iter()
            .take(columns.saturating_sub(tools.len()));
        let width = ui.available_width() / (measures.len() + tools.len()).max(1) as f32;
        let now = scene.now / 1000;
        let waiting = self.waiting;
        let mut paint =
            |name: &str, share: Option<f32>, measure: Measure, old: bool, tool: Option<&Gauge>| {
                let sense = if tool.is_some() { Sense::click() } else { Sense::CLICK };
                let (area, response) = ui.allocate_exact_size(vec2(width, 32.0), sense);
                let value = share.map_or_else(|| "–".to_owned(), |v| format!("{:.0}%", v * 100.0));
                let label = if old { format!("{value} old") } else { value };
                let role = if tool.is_some() { Role::Button } else { Role::Label };
                let bottom = match tool {
                    Some(gauge) if !gauge.enabled(waiting) => "…",
                    Some(gauge) if gauge.offer => "Set up",
                    _ => &label,
                };
                response
                    .widget_info(|| WidgetInfo::labeled(role, true, format!("{name} {bottom}")));
                let font = FontId::proportional(11.0);
                ui.painter().text(
                    area.center_top(),
                    Align2::CENTER_TOP,
                    name,
                    font.clone(),
                    theme.muted_foreground,
                );
                let color = measure.color(&theme, share);
                let center = area.center_bottom() - vec2(0.0, 8.0);
                if let Some(value) = share.filter(|_| !old) {
                    let rect = Rect::from_center_size(center - vec2(17.0, 0.0), Vec2::splat(13.0));
                    ring(ui, rect, value, color);
                }
                let offset = if old || share.is_none() { 0.0 } else { 7.0 };
                ui.painter().text(
                    center + vec2(offset, 0.0),
                    Align2::CENTER_CENTER,
                    bottom,
                    font,
                    if old { color } else { theme.foreground },
                );
                response
            };
        let mut toggle = false;
        for measure in measures {
            let share = sample.and_then(|s| measure.value(s));
            toggle |= paint(measure.name(), share, measure, false, None).clicked();
        }
        for gauge in tools {
            let share = gauge.limits.fullest().map(|limit| limit.percent / 100.0);
            let response = paint(gauge.name(), share, Measure::Memory, gauge.old(now), Some(gauge));
            if response.clicked() && gauge.enabled(waiting) {
                self.open(scene, tab, gauge);
            }
            gauge.tooltip(response, scene);
        }
        toggle
    }
}

impl Gauge {
    fn name(&self) -> &'static str {
        match self.tool {
            Tool::Claude => "Claude",
            Tool::Codex => "Codex",
        }
    }

    fn enabled(&self, waiting: bool) -> bool {
        self.tool == Tool::Codex || !waiting
    }

    fn window(&self, ctx: &Context, scene: &Scene) -> Option<Page> {
        let mut open = true;
        let (mut close, mut remove) = (false, false);
        Dialog::new("usage-details")
            .title(format!("{} usage", self.name()))
            .width(390.0)
            .footer(|ui| {
                close = ui.add(Button::new("Close")).clicked();
                if self.tool == Tool::Claude {
                    remove = ui.add(Button::ghost("Remove setup…")).clicked();
                }
            })
            .show(ctx, &mut open, |ui| {
                widgets::ignore_held_keys(ui);
                ui.add(Label::new(self.details(ctx, scene)).wrap());
            });
        if remove {
            Some(Page::Remove)
        } else if close || !open {
            None
        } else {
            Some(Page::Details(self.tool))
        }
    }

    fn open(&self) -> Page {
        if self.offer { Page::Install } else { Page::Details(self.tool) }
    }

    fn old(&self, now: i64) -> bool {
        let age = match self.tool {
            Tool::Claude => 30 * 60,
            Tool::Codex => 2 * INTERVAL.as_secs() as i64,
        };
        self.limits.fullest().is_some() && now.saturating_sub(self.limits.measured) >= age
    }

    fn windows(&self) -> impl Iterator<Item = (&'static str, Limit)> {
        [("5h", self.limits.five_hours), ("7d", self.limits.week)]
            .into_iter()
            .filter_map(|(name, limit)| Some((name, limit?)))
    }

    fn tooltip(&self, response: Response, scene: &Scene) {
        let details = self.details(&response.ctx, scene);
        // The usual tooltip can be wider than a phone. Leave room for its frame.
        let width = response.ctx.content_rect().width() - 32.0;
        response.on_hover_ui(|ui| {
            ui.set_max_width(ui.spacing().tooltip_width.min(width));
            ui.add(Label::new(details).wrap());
        });
    }

    fn details(&self, ctx: &Context, scene: &Scene) -> String {
        let usage = self.usage(ctx, scene);
        match &self.account {
            Some(account) => format!("{}\n{usage}", signed_in(account)),
            None => usage,
        }
    }

    fn usage(&self, ctx: &Context, scene: &Scene) -> String {
        let now = scene.now / 1000;
        if self.offer {
            return "Set up Claude Code usage".into();
        }
        if self.limits.fullest().is_none() {
            return PLANS.into();
        }
        let mut lines = Vec::new();
        for (name, limit) in self.windows() {
            let Ok(time) = jiff::Timestamp::from_second(limit.reset) else { continue };
            let local =
                time.to_zoned_datetime(scene.zone.clone()).strftime("%Y-%m-%d %H:%M").to_string();
            let window = if name == "5h" { "5 hours" } else { "Week" };
            lines.push(format!("{window} · {:.1}% used · resets {local}", limit.percent));
            ctx.request_repaint_after(Duration::from_secs((limit.reset - now) as u64));
        }
        let minutes = now.saturating_sub(self.limits.measured).max(0) / 60;
        let age = if minutes == 0 {
            "Just now".to_owned()
        } else {
            format!("{} ago", widgets::count(minutes as usize, "minute"))
        };
        let old = if self.old(now) { "Old · " } else { "" };
        lines.push(format!("{old}{age}"));
        ctx.request_repaint_after(Duration::from_secs(60));
        lines.join("\n")
    }
}
