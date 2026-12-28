//! One short look at account limits. Nothing runs between looks.

mod setup;

#[cfg(test)]
mod tests;

use std::time::Duration;

use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep_until, timeout};

use super::handler::Handler;
use super::tunnel::Sending;
use crate::attempt::Report;
use crate::metrics::Report as Metrics;
use crate::metrics::limits::{Claude, INTERVAL, Limit, Limits, Order, Reading};
use crate::runtime::Progress;

const WAIT: Duration = Duration::from_secs(15);
const FILTER: &str = include_str!("limits.awk");
const INITIALIZE: &str = concat!(
    r#"{"id":0,"method":"initialize","params":{"clientInfo":{"name":"runedesk","title":"RuneDesk","version":""#,
    env!("CARGO_PKG_VERSION"),
    "\"}}}\n"
);
const READ: &str = concat!(
    "{\"method\":\"initialized\"}\n",
    "{\"id\":1,\"method\":\"account/rateLimits/read\"}\n"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Both,
    Claude,
}

struct Checks {
    both: Instant,
    /// The next extra look and when to give up waiting for the first reading.
    waiting: Option<(Instant, Instant)>,
}

impl Checks {
    const MINUTE: Duration = Duration::from_secs(60);

    fn changed(&mut self, installed: bool, now: Instant) {
        self.waiting = installed.then(|| (now + Self::MINUTE, now + Duration::from_secs(3600)));
    }

    fn next(&self) -> Instant {
        self.waiting.map_or(self.both, |(next, _)| self.both.min(next))
    }

    fn start(&mut self, now: Instant) -> Check {
        if let Some((_, end)) = self.waiting {
            let next = now + Self::MINUTE;
            self.waiting = (next < end).then_some((next, end));
        }
        if now < self.both {
            return Check::Claude;
        }
        self.both = now + INTERVAL;
        Check::Both
    }

    fn received(&mut self, claude: Claude, now: i64) {
        if !matches!(claude, Claude::Installed(limits) if limits.current(now).fullest().is_none()) {
            self.waiting = None;
        }
    }
}

pub async fn serve(
    connection: &Handle<Handler>,
    mut orders: UnboundedReceiver<Order>,
    report: Report,
) {
    let mut opening = None;
    let mut wanted = false;
    let mut checks = Checks { both: Instant::now(), waiting: None };
    let mut codex = Limits::default();
    loop {
        let order = tokio::select! {
            biased;
            order = orders.recv() => order,
            () = sleep_until(checks.next()), if wanted => {
                let which = checks.start(Instant::now());
                let check = async {
                    // As for the other statistics, keep a late channel for the next look.
                    let open = opening.get_or_insert_with(|| Box::pin(connection.channel_open_session()));
                    let channel = open.await;
                    opening = None;
                    probe(channel.ok()?, which).await
                };
                // Leaving the terminal closes even a channel still waiting for Codex.
                tokio::select! {
                    biased;
                    order = orders.recv() => order,
                    answer = timeout(WAIT, check) => {
                        if let Ok(Some(mut reading)) = answer {
                            checks.received(reading.claude, jiff::Timestamp::now().as_second());
                            match which {
                                Check::Both => codex = reading.codex,
                                Check::Claude => reading.codex = codex,
                            }
                            report(Progress::Metrics(Metrics::Limits(reading)));
                        }
                        continue;
                    }
                }
            }
        };
        match order {
            None => return,
            Some(Order::Stop) => wanted = false,
            Some(Order::Start) => {
                if !wanted {
                    checks.both = Instant::now();
                    wanted = true;
                }
            }
            Some(Order::Install | Order::Remove) if wanted => {
                // Finish a change that was agreed to even if the tab goes out of sight.
                let install = order == Some(Order::Install);
                let result = setup::change(connection, install).await;
                if result.is_ok() {
                    checks.changed(install, Instant::now());
                }
                report(Progress::Metrics(Metrics::Claude(result)));
            }
            _ => {}
        }
    }
}

/// Only short lines of numbers and the acknowledgements cross the channel.
/// A failed look leaves the last numbers to age and expire.
async fn probe(channel: Channel<Msg>, which: Check) -> Option<Reading> {
    let (mut replies, send) = channel.split();
    let send = Sending::new(send);
    let command = match which {
        Check::Both => "sh -s",
        Check::Claude => "sh -s claude",
    };
    send.exec(true, command).await.ok()?;
    send.data_bytes(include_str!("probe.sh").replace("@limits@", FILTER)).await.ok()?;
    let mut claude = None;
    let mut codex = Limits::default();
    let mut waiting = "R";
    let mut pending = Vec::new();
    let mut left = 4096usize;
    'answers: while let Some(message) = replies.wait().await {
        let data = match message {
            ChannelMsg::Data { data } => data,
            ChannelMsg::ExtendedData { data, .. } => {
                left = left.checked_sub(data.len())?;
                continue;
            }
            ChannelMsg::Failure | ChannelMsg::Eof | ChannelMsg::Close => break,
            // OpenSSH also makes room for more input before the first answer.
            _ => continue,
        };
        left = left.checked_sub(data.len())?;
        for byte in data.iter().copied() {
            if byte != b'\n' {
                pending.push(byte);
                continue;
            }
            let line = std::str::from_utf8(&pending).ok()?.trim();
            let now = jiff::Timestamp::now().as_second();
            match line {
                "N" => claude = Some(Claude::Absent),
                "C" => claude = Some(Claude::Available),
                "A" => claude = Some(Claude::Installed(Limits::default())),
                _ if line.starts_with("A ") => {
                    claude = Some(Claude::Installed(cached(&line[2..], now).unwrap_or_default()));
                }
                "R" if which == Check::Both && claude.is_some() && waiting == "R" => {
                    send.data_bytes(INITIALIZE).await.ok()?;
                    waiting = "I";
                }
                "X" if waiting == "I" || waiting == "D" => {
                    let _ = send.eof().await;
                    break 'answers;
                }
                "I" if waiting == "I" => {
                    send.data_bytes(READ).await.ok()?;
                    waiting = "D";
                }
                _ if line.starts_with("D ") && waiting == "D" => {
                    codex = windows(&line[2..], now)?;
                    let _ = send.eof().await;
                    break 'answers;
                }
                _ => return None,
            }
            pending.clear();
        }
    }
    Some(Reading { claude: claude?, codex })
}

fn limit(percent: &str, reset: &str, measured: i64, minutes: i64) -> Option<Limit> {
    let percent = percent.parse::<f64>().ok()?;
    let reset = reset.parse::<i64>().ok()?;
    // Give the two clocks five minutes to disagree.
    if !(0.0..=100.0).contains(&percent)
        || reset <= measured
        || reset > measured + minutes * 60 + 300
    {
        return None;
    }
    Some(Limit { percent: percent as f32, reset })
}

fn cached(line: &str, now: i64) -> Option<Limits> {
    let parts: Vec<_> = line.split_ascii_whitespace().collect();
    let [at, short, first, long, last] = parts.as_slice() else { return None };
    let measured = at.parse().ok()?;
    if !(now - 8 * 86400..=now + 300).contains(&measured) {
        return None;
    }
    Some(Limits {
        measured,
        five_hours: limit(short, first, measured, 300),
        week: limit(long, last, measured, 10080),
    })
}

/// Codex can call the weekly limit primary. Only the duration tells.
fn windows(line: &str, measured: i64) -> Option<Limits> {
    let parts: Vec<_> = line.split_ascii_whitespace().collect();
    if parts.len() != 6 {
        return None;
    }
    let mut limits = Limits { measured, ..Default::default() };
    for &[percent, reset, minutes] in parts.as_chunks::<3>().0 {
        match minutes {
            "300" => limits.five_hours = limit(percent, reset, measured, 300),
            "10080" => limits.week = limit(percent, reset, measured, 10080),
            _ => {}
        }
    }
    Some(limits)
}
