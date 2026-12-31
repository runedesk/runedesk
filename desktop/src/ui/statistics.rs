//! How busy the computer is: a bar below its terminal, and charts
//! above that bar for whoever wants more.

mod limits;

use std::f32::consts::TAU;
use std::time::Instant;

use egui::{
    Align, Color32, Label, Layout, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, UiBuilder, Vec2,
    vec2,
};
use fastframe_ui::{Button, Tokens, tokens};

use super::icons::Icon;
use super::widgets::{self, count};
use super::{Action, Scene};
use crate::files::size;
use crate::metrics::{self, History, KEPT, Report, Sample, Usage};
use crate::runtime::Input;
use crate::workspace::{ConnectionId, Tab, TabState};

/// As high as the buttons above a terminal.
pub const BAR: f32 = 34.0;
/// The charts with their names.
pub const CHARTS: f32 = 84.0;
/// A lower pane keeps all of its room for the terminal and the buttons above it.
pub const ROOM_FOR_BAR: f32 = 150.0;
/// The same for the charts, which need the bar too.
pub const ROOM_FOR_CHARTS: f32 = ROOM_FOR_BAR + CHARTS;
/// In a narrower pane, the numbers above the charts would be cut off.
pub const WIDTH_FOR_CHARTS: f32 = 4.0 * 62.0 + 3.0 * BETWEEN_CHARTS + 8.0;
const BETWEEN_CHARTS: f32 = 16.0;
const CHART: f32 = 44.0;
/// A narrower chart has its number below its name, and gives up height for that line.
const NAME_AND_NUMBER: f32 = 236.0;
const LOW_CHART: f32 = 28.0;
const RING: f32 = 15.0;
/// From here on, a bar has room for more than shares.
const WIDE: f32 = 1000.0;
/// Below this, the network does not fit beside the shares, or beside the limits of accounts.
const NETWORK: f32 = 578.0;
const NETWORK_AND_LIMITS: f32 = 960.0;
/// Below this, the names have to go above the shares, without and with the limits of accounts.
const ONE_LINE: f32 = 296.0;
const ONE_LINE_AND_LIMITS: f32 = 640.0;
/// Below this, nothing that someone could read fits beside the numbers.
const NARROW: f32 = 60.0;
/// What the start of a reason needs beside the numbers.
const REASON: f32 = 160.0;
/// Lines do not cross a longer pause than this, in seconds.
const PAUSE: f32 = 5.0;
/// The top of the network chart if there was hardly any traffic, in bytes per
/// second.
const QUIET: f32 = 1024.0;

/// What a server says about itself, in the order in which it is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Measure {
    Cpu,
    Memory,
    Disk,
    Network,
}

impl Measure {
    const ALL: [Self; 4] = [Self::Cpu, Self::Memory, Self::Disk, Self::Network];

    fn name(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Disk => "Disk",
            Self::Network => "Network",
        }
    }

    /// A share from 0 to 1, or bytes per second for the network.
    fn value(self, sample: &Sample) -> Option<f32> {
        match self {
            Self::Cpu => sample.cpu,
            Self::Memory | Self::Disk => self.usage(sample).map(Usage::share),
            Self::Network => sample.network.map(|rate| rate as f32),
        }
    }

    fn usage(self, sample: &Sample) -> Option<Usage> {
        match self {
            Self::Memory => sample.memory,
            Self::Disk => sample.disk,
            Self::Cpu | Self::Network => None,
        }
    }

    fn written(self, value: f32) -> String {
        match self {
            Self::Network => format!("{}/s", size(value as u64)),
            _ => format!("{:.0}%", value * 100.0),
        }
    }

    /// Something that the longest value fits into, so nothing moves when a number
    /// gets another digit.
    fn longest(self) -> &'static str {
        match self {
            Self::Network => "1023 KB/s",
            _ => "100%",
        }
    }

    fn color(self, theme: &Tokens, value: Option<f32>) -> Color32 {
        let (much, too_much) = match self {
            Self::Cpu => (0.7, 0.9),
            Self::Memory => (0.8, 0.95),
            Self::Disk => (0.85, 0.95),
            // There is no telling how much a server can take.
            Self::Network => return theme.primary.background,
        };
        match value {
            Some(value) if value >= too_much => theme.danger.background,
            Some(value) if value >= much => theme.warning.background,
            _ => theme.success.background,
        }
    }
}

/// Reserve the room even while connecting, so the terminal starts at its final size.
pub fn has_statistics(scene: &Scene, tab: &Tab) -> bool {
    tab.session.fields.protocol.has_terminal() && scene.library.settings.show_statistics
}

/// The statistics of one tab.
#[derive(Default)]
pub struct Statistics {
    /// The attempt that all of this is from.
    connection: Option<ConnectionId>,
    /// Whether the connection was asked to collect them.
    asked: bool,
    system: Option<String>,
    history: History,
    pub(super) limits: limits::Bar,
    problem: Option<String>,
}

impl Statistics {
    /// Drops what belongs to a connection that is over.
    pub fn keep_up(&mut self, tab: &Tab) {
        let is_over = tab.state != TabState::Open || self.connection != Some(tab.connection);
        if is_over && self.connection.is_some() {
            *self = Self::default();
        }
    }

    /// Someone can see them from now on.
    pub fn enter(&mut self, scene: &mut Scene, tab: &Tab) {
        if tab.state != TabState::Open {
            return;
        }
        if !self.asked {
            self.connection = Some(tab.connection);
            self.ask(scene, tab.connection);
        }
        self.limits.show(scene, tab, scene.library.settings.show_usage);
    }

    /// Nobody looks any more, so nobody has to count.
    pub fn leave(&mut self, scene: &mut Scene) {
        if let Some(connection) = self.connection.filter(|_| std::mem::take(&mut self.asked)) {
            self.limits.hide(scene, connection);
            scene.actions.push(Action::Send(connection, Input::Metrics(false)));
        }
    }

    fn ask(&mut self, scene: &mut Scene, connection: ConnectionId) {
        self.asked = true;
        self.problem = None;
        scene.actions.push(Action::Send(connection, Input::Metrics(true)));
    }

    pub fn receive(&mut self, now: Instant, report: Report) {
        match report {
            Report::Limits(reading) => self.limits.receive(reading),
            Report::Claude(result) => self.limits.changed(result),
            Report::System(name) => self.system = Some(name),
            Report::Sample(sample) => {
                self.problem = None;
                self.history.add(now, sample);
            }
            Report::Unavailable(reason) => self.problem = Some(reason),
        }
    }

    /// Whether there never were any numbers and none will come.
    fn has_nothing(&self) -> bool {
        self.problem.is_some() && self.history.latest().is_none()
    }

    pub fn can_chart(&self) -> bool {
        !self.has_nothing()
    }

    /// Shows the latest numbers in one line. `charts` says whether they are shown, or
    /// nothing if they cannot be. Returns whether someone wants to see or hide them.
    pub fn bar(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab, charts: Option<bool>) -> bool {
        let tools = self.limits.tools(scene, tab);
        let has_tools = !tools.is_empty();
        // The reason needs room beside the numbers.
        let reason = if self.problem.is_some() { REASON } else { 0.0 };
        let width = ui.available_width() - reason;
        let is_wide = width >= WIDE + if has_tools { 400.0 } else { 0.0 };
        let is_narrow = width < if has_tools { NETWORK_AND_LIMITS } else { NETWORK };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let has_nothing = self.has_nothing();
            let mut toggle = false;
            if let Some(is_shown) = charts {
                let (icon, name) = match is_shown {
                    true => (Icon::ChevronDown, "Hide charts"),
                    false => (Icon::ChevronUp, "Show charts"),
                };
                toggle = widgets::icon_button(ui, icon, name, None).clicked();
            }
            if self.problem.is_some() && ui.add(Button::new("Try again").small()).clicked() {
                self.ask(scene, tab.connection);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let one_line = match has_tools {
                    // There are no shares that need room.
                    _ if has_nothing => limits::BOTH * tools.len() as f32,
                    true => ONE_LINE_AND_LIMITS,
                    false => ONE_LINE,
                };
                if self.problem.is_some() && ui.available_width() < one_line + reason {
                    // The reason matters more than shares that are missing or old.
                    let width = limits::COLUMN * tools.len() as f32;
                    let room = vec2(width.min(ui.available_width()), ui.available_height());
                    ui.allocate_ui(room, |ui| self.limits.small(ui, scene, tab, None, &tools));
                    self.about(ui, has_nothing);
                    return;
                }
                if ui.available_width() < one_line {
                    toggle |= self.limits.small(ui, scene, tab, self.history.latest(), &tools);
                    return;
                }
                if !has_nothing {
                    let sense = if charts.is_some() { Sense::CLICK } else { Sense::hover() };
                    toggle |= self.gauges(ui, sense, is_wide, is_narrow);
                    ui.add_space(6.0);
                }
                if has_tools {
                    let room = ui.available_size() - vec2(reason, 0.0);
                    ui.allocate_ui(room, |ui| self.limits.gauges(ui, scene, tab, &tools));
                }
                if ui.available_width() >= NARROW {
                    self.about(ui, has_nothing);
                }
            });
            toggle && charts.is_some()
        })
        .inner
    }

    /// Returns whether someone clicked them, which is easier than the button.
    fn gauges(&self, ui: &mut Ui, sense: Sense, is_wide: bool, is_narrow: bool) -> bool {
        // Not for the keyboard, because the button already is.
        let builder = UiBuilder::new().sense(sense);
        let gauges = ui.scope_builder(builder, |ui| {
            let background = ui.painter().add(Shape::Noop);
            ui.spacing_mut().item_spacing.x = 5.0;
            // The charts have the network too.
            let has_room = |measure: &Measure| !is_narrow || *measure != Measure::Network;
            for measure in Measure::ALL.into_iter().filter(has_room) {
                gauge(ui, measure, self.history.latest(), is_wide);
                ui.add_space(13.0);
            }
            if sense.senses_click() && ui.response().hovered() {
                let area = ui.min_rect().expand2(vec2(4.0, 3.0));
                let color = tokens(ui.ctx()).secondary.background;
                ui.painter().set(background, Shape::rect_filled(area, 5.0, color));
            }
        });
        gauges.response.clicked()
    }

    /// Why there is nothing new, or else what kind of server it is.
    fn about(&self, ui: &mut Ui, has_nothing: bool) {
        let quiet = |text: String| {
            let color = tokens(ui.ctx()).muted_foreground;
            Label::new(RichText::new(text).size(12.5).color(color)).truncate()
        };
        if let Some(reason) = &self.problem {
            let text =
                if has_nothing { format!("No statistics. {reason}") } else { reason.clone() };
            ui.add(quiet(text));
            return;
        }
        let uptime = self.history.latest().and_then(|sample| sample.uptime);
        let uptime = uptime.map(|seconds| format!("Up {}", metrics::uptime(seconds)));
        let about: Vec<_> = uptime.into_iter().chain(self.system.clone()).collect();
        if !about.is_empty() {
            ui.add(quiet(about.join("  ·  ")));
        }
    }

    /// Shows the last minutes, one chart beside the other.
    pub fn charts(&self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(BETWEEN_CHARTS, 2.0);
        ui.columns(Measure::ALL.len(), |columns| {
            for (column, measure) in columns.iter_mut().zip(Measure::ALL) {
                self.chart(column, measure);
            }
        });
    }

    fn chart(&self, ui: &mut Ui, measure: Measure) {
        let theme = tokens(ui.ctx());
        let mut values: Vec<_> =
            self.history.iter().map(|(at, sample)| (*at, measure.value(sample))).collect();
        if let Some((latest, _)) = values.last().copied() {
            values.retain(|(at, _)| (latest - *at).as_secs() <= KEPT as u64);
        }
        let now = values.last().and_then(|(_, value)| *value);
        let highest = values.iter().filter_map(|(_, value)| *value).fold(0.0, f32::max);
        let top = if measure == Measure::Network { highest.max(QUIET) } else { 1.0 };

        let is_narrow = ui.available_width() < NAME_AND_NUMBER;
        let usage = self.history.latest().and_then(|sample| measure.usage(sample));
        let text = match (now, usage) {
            (None, _) if values.is_empty() => String::new(),
            (None, _) => "Not known".to_owned(),
            (Some(now), _) if is_narrow => measure.written(now),
            (Some(_), Some(usage)) => used(usage),
            (Some(now), None) if measure == Measure::Network => {
                format!("{} · at most {}", measure.written(now), measure.written(highest))
            }
            (Some(now), None) => measure.written(now),
        };
        let name = Label::new(RichText::new(measure.name()).size(12.5).strong());
        let number = RichText::new(text).size(12.5).color(theme.muted_foreground);
        let number = Label::new(number).truncate();
        if is_narrow {
            ui.add(name);
            ui.add(number);
        } else {
            ui.horizontal(|ui| {
                ui.add(name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(number));
            });
        }
        let size = vec2(ui.available_width(), if is_narrow { LOW_CHART } else { CHART });
        let (area, response) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().rect_filled(area, 4.0, theme.secondary.background);
        for line in lines(&values, area.shrink(2.0), top) {
            draw(ui, line, area, measure.color(&theme, now));
        }

        let (Some(pointer), Some((latest, _))) = (response.hover_pos(), values.last().copied())
        else {
            return;
        };
        let ago = (area.right() - pointer.x) / area.width() * KEPT as f32;
        let age = |at: Instant| (latest - at).as_secs_f32();
        let known = values.iter().filter_map(|(at, value)| Some((age(*at), (*value)?)));
        let nearest = known.min_by(|a, b| (a.0 - ago).abs().total_cmp(&(b.0 - ago).abs()));
        if let Some((age, value)) = nearest.filter(|(age, _)| (age - ago).abs() <= PAUSE) {
            let line = Stroke::new(1.0, theme.muted_foreground);
            ui.painter().vline(pointer.x, area.y_range(), line);
            let earlier = count(age.round() as usize, "second");
            let text = format!("{} · {earlier} earlier", measure.written(value));
            response.on_hover_text_at_pointer(text);
        }
    }
}

fn used(usage: Usage) -> String {
    format!("{} of {}", size(usage.used), size(usage.total))
}

/// One number of the bar, with a ring for what can be full.
fn gauge(ui: &mut Ui, measure: Measure, sample: Option<&Sample>, is_wide: bool) {
    let theme = tokens(ui.ctx());
    let value = sample.and_then(|sample| measure.value(sample));
    // A label that can be selected would take the click.
    let text = |text: RichText, color| Label::new(text.size(12.5).color(color)).selectable(false);
    if measure == Measure::Network {
        ui.add(widgets::icon(ui, Icon::Activity));
    } else {
        let (area, _) = ui.allocate_exact_size(Vec2::splat(RING), Sense::hover());
        ring(ui, area, value.unwrap_or(0.0), measure.color(&theme, value));
    }
    ui.add(text(RichText::new(measure.name()), theme.muted_foreground));
    let number = |text: String| RichText::new(text).monospace();
    let galley = |text| {
        let font = egui::FontId::monospace(12.5);
        ui.painter().layout_no_wrap(text, font, theme.foreground)
    };
    let width = galley(measure.longest().to_owned()).size().x;
    let written = value.map_or_else(|| "–".to_owned(), |value| measure.written(value));
    ui.scope(|ui| {
        ui.set_min_width(width);
        ui.add(text(number(written), theme.foreground));
    });
    if let Some(usage) = sample.and_then(|sample| measure.usage(sample)).filter(|_| is_wide) {
        ui.add(text(RichText::new(used(usage)), theme.muted_foreground));
    }
}

/// A circle that is closed as far as something is full, from the top.
fn ring(ui: &Ui, area: Rect, share: f32, color: Color32) {
    const POINTS: usize = 48;
    let radius = RING / 2.0 - 1.5;
    let track = tokens(ui.ctx()).border;
    ui.painter().circle_stroke(area.center(), radius, Stroke::new(2.5, track));
    let last = (share.clamp(0.0, 1.0) * POINTS as f32).ceil() as usize;
    if last == 0 {
        return;
    }
    let point = |index: usize| {
        let angle = (index as f32 / POINTS as f32).min(share) * TAU;
        area.center() + radius * vec2(angle.sin(), -angle.cos())
    };
    let arc = (0..=last).map(point).collect();
    ui.painter().add(Shape::line(arc, Stroke::new(2.5, color)));
}

/// Where the lines of a chart go. The latest value is at its right edge. There
/// is a gap where a value is missing.
fn lines(values: &[(Instant, Option<f32>)], area: Rect, top: f32) -> Vec<Vec<Pos2>> {
    let Some((latest, _)) = values.last() else { return Vec::new() };
    let mut lines: Vec<Vec<Pos2>> = Vec::new();
    let mut last: Option<Instant> = None;
    for (at, value) in values {
        let Some(value) = value else {
            last = None;
            continue;
        };
        if last.is_none_or(|last| (*at - last).as_secs_f32() > PAUSE) {
            lines.push(Vec::new());
        }
        last = Some(*at);
        let ago = (*latest - *at).as_secs_f32();
        let x = area.right() - ago / KEPT as f32 * area.width();
        let y = area.bottom() - (value / top).clamp(0.0, 1.0) * area.height();
        if let Some(line) = lines.last_mut().filter(|_| x >= area.left()) {
            line.push(Pos2::new(x, y));
        }
    }
    lines
}

fn draw(ui: &Ui, line: Vec<Pos2>, area: Rect, color: Color32) {
    let painter = ui.painter().with_clip_rect(area);
    if let [only] = line[..] {
        painter.circle_filled(only, 1.5, color);
        return;
    }
    painter.add(Shape::line(line, Stroke::new(1.5, color)));
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_line_has_gaps_where_nothing_is_known_and_ends_at_the_right() {
        let start = Instant::now();
        let at = |second, value| (start + Duration::from_secs(second), value);
        let values = [
            at(0, Some(1.0)),
            at(100, Some(0.0)),
            at(101, Some(0.5)),
            at(102, None),
            at(103, Some(1.0)),
            at(120, Some(1.0)),
            at(400, Some(2.0)),
        ];
        let area = Rect::from_min_size(Pos2::ZERO, vec2(300.0, 100.0));
        let lines = lines(&values, area, 1.0);
        let expected = [
            vec![],
            vec![Pos2::new(0.0, 100.0), Pos2::new(1.0, 50.0)],
            vec![Pos2::new(3.0, 0.0)],
            vec![Pos2::new(20.0, 0.0)],
            vec![Pos2::new(300.0, 0.0)],
        ];
        assert_eq!(lines, expected, "what is older than the chart is left out");
    }
}
