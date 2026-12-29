//! What both kinds of terminal ask the tools, and which answers count.

pub mod setup;

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::files::is_misleading;
use crate::metrics::limits::{Account, Claude, INTERVAL, Limit, Limits};

pub const WAIT: Duration = Duration::from_secs(15);
pub const ACCOUNT_WAIT: Duration = Duration::from_secs(2);
pub const FILTER: &str = include_str!("usage/limits.awk");
pub const INITIALIZE: &str = concat!(
    r#"{"id":0,"method":"initialize","params":{"clientInfo":{"name":"runedesk","title":"RuneDesk","version":""#,
    env!("CARGO_PKG_VERSION"),
    "\"}}}\n"
);
pub const READ: &str = concat!(
    "{\"method\":\"initialized\"}\n",
    "{\"id\":1,\"method\":\"account/rateLimits/read\"}\n",
    "{\"id\":2,\"method\":\"account/read\",\"params\":{}}\n"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Both,
    Claude,
}

pub struct Checks {
    both: Instant,
    /// The next extra look and when to give up waiting for the first reading.
    waiting: Option<(Instant, Instant)>,
}

impl Checks {
    pub const MINUTE: Duration = Duration::from_secs(60);

    pub fn new(now: Instant) -> Self {
        Self { both: now, waiting: None }
    }

    pub fn restart(&mut self) {
        self.both = Instant::now();
    }

    pub fn changed(&mut self, installed: bool, now: Instant) {
        self.waiting = installed.then(|| (now + Self::MINUTE, now + Duration::from_secs(3600)));
    }

    pub fn next(&self) -> Instant {
        self.waiting.map_or(self.both, |(next, _)| self.both.min(next))
    }

    pub fn start(&mut self, now: Instant) -> Check {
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

    pub fn received(&mut self, claude: Claude, now: i64) {
        if !matches!(claude, Claude::Installed(limits) if limits.current(now).fullest().is_none()) {
            self.waiting = None;
        }
    }
}

pub fn checked_account(email: String, workspace: Option<String>) -> Option<Arc<Account>> {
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

fn limit(percent: f64, reset: i64, measured: i64, minutes: i64) -> Option<Limit> {
    // Give the two clocks five minutes to disagree.
    if !(0.0..=100.0).contains(&percent)
        || reset <= measured
        || reset > measured + minutes * 60 + 300
    {
        return None;
    }
    Some(Limit { percent: percent as f32, reset })
}

pub fn cached(line: &str, now: i64) -> Option<Limits> {
    let parts: Vec<_> = line.split_ascii_whitespace().collect();
    let [at, short, first, long, last] = parts.as_slice() else { return None };
    let measured = at.parse().ok()?;
    if !(now - 8 * 86400..=now + 300).contains(&measured) {
        return None;
    }
    let window = |percent: &str, reset: &str, minutes| {
        limit(percent.parse().ok()?, reset.parse().ok()?, measured, minutes)
    };
    Some(Limits {
        measured,
        five_hours: window(short, first, 300),
        week: window(long, last, 10080),
    })
}

/// Codex can call the weekly limit primary. Only the duration tells.
pub fn add_window(limits: &mut Limits, percent: f64, reset: i64, minutes: i64) {
    let window = match minutes {
        300 => &mut limits.five_hours,
        10080 => &mut limits.week,
        _ => return,
    };
    *window = limit(percent, reset, limits.measured, minutes);
}
