//! How busy a computer is: what its numbers mean, and the last minutes of them.

pub mod limits;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) mod local;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) const PACE: Duration = Duration::from_secs(1);
/// How many samples are kept. There is one a second.
pub const KEPT: usize = 300;
/// The longest line that can mean something. Anything longer is skipped.
const LINE_LIMIT: usize = 1024;

/// What a terminal says about the computer it runs on.
#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    /// What it runs, as `uname -sr` says it.
    System(String),
    Sample(Sample),
    Limits(limits::Reading),
    /// Whether the status line is now set up, or why it could not be changed.
    Claude(Result<bool, String>),
    /// There is nothing to see, for this reason.
    Unavailable(String),
}

/// A computer at one moment. What it could not say is missing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// How much of the time since the last sample it was busy, from 0 to 1.
    pub cpu: Option<f32>,
    pub memory: Option<Usage>,
    /// The file system that holds Windows or `/`.
    pub disk: Option<Usage>,
    /// Bytes per second in both directions together, without loopback.
    pub network: Option<f64>,
    /// Seconds since it started.
    pub uptime: Option<f64>,
}

/// In bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub used: u64,
    pub total: u64,
}

impl Usage {
    /// `total` comes in KiB, as Linux counts. Nothing has a size of zero.
    fn from_kib(used: u64, total: u64) -> Option<Self> {
        let total = total.checked_mul(1024).filter(|total| *total > 0)?;
        Some(Self { used: used.saturating_mul(1024).min(total), total })
    }

    /// From 0 to 1.
    pub fn share(self) -> f32 {
        self.used as f32 / self.total as f32
    }
}

/// One line of the script that runs on the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    System(String),
    /// It is not Linux but this.
    Unsupported(String),
    Sample(Sample),
}

/// Puts lines together from whatever pieces they arrive in, and turns counters
/// into rates.
#[derive(Default)]
pub struct Reader {
    line: Vec<u8>,
    /// Whether the rest of this line does not count.
    too_long: bool,
    last: Counters,
}

/// Numbers that only grow, until the server starts again.
#[derive(Clone, Copy, Default)]
struct Counters {
    /// Busy ticks and all ticks.
    cpu: Option<(u64, u64)>,
    network: Option<u64>,
    uptime: Option<f64>,
}

impl Reader {
    /// Skips every line that means nothing, such as a greeting.
    pub fn read(&mut self, data: &[u8]) -> Vec<Line> {
        let mut lines = Vec::new();
        for piece in data.split_inclusive(|byte| *byte == b'\n') {
            let (text, is_whole) = match piece.strip_suffix(b"\n") {
                Some(text) => (text, true),
                None => (piece, false),
            };
            if self.line.len() + text.len() > LINE_LIMIT {
                self.too_long = true;
                self.line.clear();
            } else if !self.too_long {
                self.line.extend_from_slice(text);
            }
            if is_whole {
                let line = std::mem::take(&mut self.line);
                if !std::mem::take(&mut self.too_long) {
                    lines.extend(self.understand(&String::from_utf8_lossy(&line)));
                }
            }
        }
        lines
    }

    fn understand(&mut self, line: &str) -> Option<Line> {
        let (kind, rest) = line.trim_end().split_once('|')?;
        let name = || rest.chars().filter(|it| !it.is_control()).collect();
        match kind {
            "O" => Some(Line::System(name())),
            "N" => Some(Line::Unsupported(name())),
            "M" => self.sample(rest).map(Line::Sample),
            _ => None,
        }
    }

    fn sample(&mut self, text: &str) -> Option<Sample> {
        let mut parts = text.split('|');
        let mut numbers = || Some(parts.next()?.split_whitespace().map(|it| it.parse().ok()));
        let cpu: Vec<Option<u64>> = numbers()?.collect();
        let mut pair = || {
            let mut numbers = numbers()?;
            Some((numbers.next().flatten(), numbers.next().flatten()))
        };
        let (memory, available) = pair()?;
        let (disk_used, disk) = pair()?;
        let network = pair()?.0;
        let uptime = parts.next()?.parse().ok().filter(|uptime: &f64| uptime.is_finite());

        let now = Counters { cpu: ticks(&cpu), network, uptime };
        let last = std::mem::replace(&mut self.last, now);
        Some(Sample {
            cpu: now.busy_since(last),
            memory: memory
                .zip(available)
                .and_then(|(all, free)| Usage::from_kib(all.saturating_sub(free), all)),
            disk: disk_used.zip(disk).and_then(|(used, all)| Usage::from_kib(used, all)),
            network: now.rate_since(last),
            uptime,
        })
    }
}

/// Busy and all ticks, from the first line of `/proc/stat`: user, nice, system,
/// idle, iowait, irq and softirq.
fn ticks(cpu: &[Option<u64>]) -> Option<(u64, u64)> {
    let ticks: Vec<u64> = cpu.iter().take(7).copied().collect::<Option<_>>()?;
    let idle = *ticks.get(3)?;
    let all = ticks.iter().try_fold(0_u64, |sum, ticks| sum.checked_add(*ticks))?;
    Some((all - idle, all))
}

impl Counters {
    fn busy_since(self, last: Self) -> Option<f32> {
        let ((busy, all), (last_busy, last_all)) = self.cpu.zip(last.cpu)?;
        // A counter that went back started again, and says nothing this time.
        let (busy, all) = (busy.checked_sub(last_busy)?, all.checked_sub(last_all)?);
        (all > 0).then(|| (busy as f32 / all as f32).min(1.0))
    }

    /// By the clock of the server, because the network delays some answers
    /// more than others.
    fn rate_since(self, last: Self) -> Option<f64> {
        let (uptime, last_uptime) = self.uptime.zip(last.uptime)?;
        let bytes = self.network?.checked_sub(last.network?)?;
        let seconds = uptime - last_uptime;
        (seconds > 0.0).then(|| bytes as f64 / seconds)
    }
}

/// The samples of the last minutes, the oldest first.
#[derive(Default)]
pub struct History(VecDeque<(Instant, Sample)>);

impl History {
    pub fn add(&mut self, now: Instant, sample: Sample) {
        if self.0.len() == KEPT {
            self.0.pop_front();
        }
        self.0.push_back((now, sample));
    }

    pub fn latest(&self) -> Option<&Sample> {
        self.0.back().map(|(_, sample)| sample)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &(Instant, Sample)> {
        self.0.iter()
    }
}

/// Such as "3d 4h", "4h 5m" or "5m".
pub fn uptime(seconds: f64) -> String {
    let minutes = (seconds / 60.0) as u64;
    let (days, hours, minutes) = (minutes / (24 * 60), minutes / 60 % 24, minutes % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes}m"),
        (0, _) => format!("{hours}h {minutes}m"),
        _ => format!("{days}d {hours}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(reader: &mut Reader, text: &str) -> Vec<Sample> {
        let lines = reader.read(text.as_bytes()).into_iter();
        let samples = lines.map(|line| match line {
            Line::Sample(sample) => sample,
            other => panic!("{other:?}"),
        });
        samples.collect()
    }

    /// What the script prints, with these ticks, bytes and seconds.
    fn line(busy: u64, idle: u64, bytes: u64, uptime: f64) -> String {
        format!("M|{busy} 0 0 {idle} 0 0 0 9 9 9|2000 500|30 40|{bytes}|{uptime}\n")
    }

    #[test]
    fn numbers_mean_the_same_in_whatever_pieces_they_arrive() {
        let text = format!(
            "Welcome!\r\nO|Linux 6.1\x1b[0m\n{}{}",
            line(100, 300, 5_000, 10.0),
            line(130, 370, 8_000, 12.0)
        );
        let whole = Reader::default().read(text.as_bytes());
        let kib = |used: u64, total: u64| Some(Usage { used: used * 1024, total: total * 1024 });
        let first = Sample {
            cpu: None,
            memory: kib(1500, 2000),
            disk: kib(30, 40),
            network: None,
            uptime: Some(10.0),
        };
        let second = Sample { cpu: Some(0.3), network: Some(1500.0), uptime: Some(12.0), ..first };
        let system = Line::System("Linux 6.1[0m".into());
        assert_eq!(whole, [system, Line::Sample(first), Line::Sample(second)]);
        for size in 1..20 {
            let mut reader = Reader::default();
            let pieces = text.as_bytes().chunks(size);
            assert_eq!(pieces.flat_map(|piece| reader.read(piece)).collect::<Vec<_>>(), whole);
        }
    }

    #[test]
    fn a_line_without_an_end_takes_no_memory_and_the_next_one_counts() {
        let mut reader = Reader::default();
        for _ in 0..1000 {
            assert_eq!(reader.read(&[b'M'; 1000]), []);
            assert!(reader.line.capacity() <= 2 * LINE_LIMIT);
        }
        assert_eq!(reader.read(b"|\n"), []);
        assert_eq!(samples(&mut reader, &line(1, 1, 1, 1.0)).len(), 1);
    }

    #[test]
    fn what_a_server_does_not_say_is_missing_and_the_rest_counts() {
        let reader = &mut Reader::default();
        assert_eq!(samples(reader, "M|| | |0|\n"), [Sample { ..Sample::default() }]);
        let old = "M|5 0 0 5|2000 |0 0|x|nan\n";
        assert_eq!(samples(reader, old), [Sample::default()], "nothing is made up");
        assert_eq!(reader.read(b"M|1 2 3\nX|1|2\nM\n\n"), [], "these are something else");
        let share = Usage::from_kib(50, 40).unwrap().share();
        assert_eq!(share, 1.0, "never more than all of it");
    }

    #[test]
    fn a_counter_that_starts_again_says_nothing_once() {
        let reader = &mut Reader::default();
        let text = [
            line(100, 100, 9_000, 50.0),
            line(10, 10, 100, 1.0),
            line(20, 10, 300, 2.0),
            line(20, 10, 300, 2.0),
        ];
        let found: Vec<_> = samples(reader, &text.concat())
            .into_iter()
            .map(|sample| (sample.cpu, sample.network))
            .collect();
        let rates = [(None, None), (None, None), (Some(1.0), Some(200.0)), (None, None)];
        assert_eq!(found, rates, "and neither does a clock that stands still");
    }

    #[test]
    fn only_the_last_minutes_are_kept() {
        let mut history = History::default();
        let start = Instant::now();
        for second in 0..10_000 {
            let sample = Sample { uptime: Some(second as f64), ..Sample::default() };
            history.add(start + Duration::from_secs(second), sample);
        }
        let kept: Vec<_> = history.iter().filter_map(|(_, sample)| sample.uptime).collect();
        assert_eq!((kept.len(), kept[0], kept[KEPT - 1]), (KEPT, 9_700.0, 9_999.0));
        assert!(history.0.capacity() < 2 * KEPT);
    }

    #[test]
    fn uptime_is_short() {
        let texts = [59.0, 3_599.0, 14_700.0, 273_900.0].map(uptime);
        assert_eq!(texts, ["0m", "59m", "4h 5m", "3d 4h"]);
    }
}
