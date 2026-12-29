//! Account limits, measured in percent. All times here are Unix seconds.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

pub const INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Start,
    Stop,
    Install,
    Remove,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub claude: Claude,
    pub codex: Limits,
    pub claude_account: Option<Arc<Account>>,
    pub codex_account: Option<Arc<Account>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub email: String,
    pub workspace: Option<String>,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Account(hidden)")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Claude {
    #[default]
    Absent,
    Available,
    Installed(Limits),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Limits {
    pub measured: i64,
    pub five_hours: Option<Limit>,
    pub week: Option<Limit>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub percent: f32,
    pub reset: i64,
}

impl Limits {
    pub fn current(self, now: i64) -> Self {
        let counts = |limit: &Limit| limit.reset > now;
        Self { five_hours: self.five_hours.filter(counts), week: self.week.filter(counts), ..self }
    }

    pub fn fullest(self) -> Option<Limit> {
        self.five_hours
            .into_iter()
            .chain(self.week)
            .max_by(|left, right| left.percent.total_cmp(&right.percent))
    }
}
