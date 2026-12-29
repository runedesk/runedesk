//! One short look at account limits. Nothing runs between looks.

mod setup;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg};
use serde::de::IgnoredAny;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep_until, timeout_at};

use super::handler::Handler;
use super::tunnel::Sending;
use crate::attempt::Report;
use crate::files::is_misleading;
use crate::metrics::Report as Metrics;
use crate::metrics::limits::{Account, Claude, INTERVAL, Limit, Limits, Order, Reading};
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
    "{\"id\":1,\"method\":\"account/rateLimits/read\"}\n",
    "{\"id\":2,\"method\":\"account/read\",\"params\":{}}\n"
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
    let mut codex = (Limits::default(), None);
    loop {
        let order = tokio::select! {
            biased;
            order = orders.recv() => order,
            () = sleep_until(checks.next()), if wanted => {
                let which = checks.start(Instant::now());
                let deadline = Instant::now() + WAIT;
                let check = async {
                    // As for the other statistics, keep a late channel for the next look.
                    let open = opening.get_or_insert_with(|| Box::pin(connection.channel_open_session()));
                    let channel = open.await;
                    opening = None;
                    probe(channel.ok()?, which, deadline).await
                };
                // Leaving the terminal closes even a channel still waiting for Codex.
                tokio::select! {
                    biased;
                    order = orders.recv() => order,
                    answer = timeout_at(deadline, check) => {
                        if let Ok(Some(mut reading)) = answer {
                            checks.received(reading.claude, jiff::Timestamp::now().as_second());
                            match which {
                                Check::Both => codex = (reading.codex, reading.codex_account.clone()),
                                Check::Claude => (reading.codex, reading.codex_account) = codex.clone(),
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

fn script() -> String {
    // Only the probe needs strings. Setup must still recognise every byte
    // of the status line it installed, including the original JSON reader.
    let filter = FILTER
        .replace("s = string_value()", "s = string_value(); field(path, s)")
        .replace(r#"value("", 0)"#, "reply()");
    include_str!("probe.sh").replace("@limits@", &filter)
}

/// Only the numbers, accounts and acknowledgements cross the channel.
/// A failed look leaves the last numbers to age and expire.
async fn probe(channel: Channel<Msg>, which: Check, mut deadline: Instant) -> Option<Reading> {
    let (mut replies, send) = channel.split();
    let send = Sending::new(send);
    let command = match which {
        Check::Both => "sh -s",
        Check::Claude => "sh -s claude",
    };
    send.exec(true, command).await.ok()?;
    send.data_bytes(script()).await.ok()?;
    let mut claude = None;
    let mut codex = None;
    let mut claude_account = None;
    let mut codex_account = None;
    let mut waiting = "R";
    let mut pending = Vec::new();
    let mut left = 4096usize;
    'answers: loop {
        let message = match timeout_at(deadline, replies.wait()).await {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(_) if codex.is_some() => break,
            Err(_) => return None,
        };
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
            let mut parts = pending.trim_ascii().splitn(2, |&byte| byte == b' ');
            let now = jiff::Timestamp::now().as_second();
            match (parts.next()?, parts.next()) {
                (b"N", None) => claude = Some(Claude::Absent),
                (b"C", None) => claude = Some(Claude::Available),
                (b"A", None) => claude = Some(Claude::Installed(Limits::default())),
                (b"A", Some(numbers)) => {
                    let numbers = std::str::from_utf8(numbers).ok()?;
                    claude = Some(Claude::Installed(cached(numbers, now).unwrap_or_default()));
                }
                (b"Claude", Some(json)) => claude_account = account(json),
                (b"R", None) if which == Check::Both && claude.is_some() && waiting == "R" => {
                    send.data_bytes(INITIALIZE).await.ok()?;
                    waiting = "I";
                }
                (b"X", None) if waiting == "I" || waiting == "D" => break 'answers,
                (b"I", None) if waiting == "I" => {
                    send.data_bytes(READ).await.ok()?;
                    waiting = "D";
                }
                (b"Codex", Some(json)) if waiting == "D" => {
                    // Even a null or unreadable account is an answer.
                    codex_account = Some(account(json));
                }
                (b"D", Some(numbers)) if waiting == "D" => {
                    codex = Some(windows(std::str::from_utf8(numbers).ok()?, now)?);
                    // The account can arrive later, or never on an older Codex.
                    deadline = deadline.min(Instant::now() + Duration::from_secs(2));
                }
                _ => return None,
            }
            if codex.is_some() && codex_account.is_some() {
                break 'answers;
            }
            pending.clear();
        }
    }
    let _ = send.eof().await;
    Some(Reading {
        claude: claude?,
        claude_account,
        codex: codex.unwrap_or_default(),
        codex_account: codex_account.flatten(),
    })
}

fn account(json: &[u8]) -> Option<Arc<Account>> {
    let (email, workspace): (String, Option<String>) = match serde_json::from_slice(json) {
        Ok(pair) => pair,
        Err(_) => {
            // Even a workspace name that isn't UTF-8 can come with a good email.
            let (email, _): (String, IgnoredAny) = serde_json::from_slice(json).ok()?;
            (email, None)
        }
    };
    let unsafe_text = |c: char| c.is_control() || is_misleading(c);
    let (name, domain) = email.split_once('@')?;
    if email.len() > 254
        || name.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || email.contains(char::is_whitespace)
        || email.contains(unsafe_text)
    {
        return None;
    }
    let workspace = workspace
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 100 && !s.contains(unsafe_text));
    Some(Arc::new(Account { email, workspace }))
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
