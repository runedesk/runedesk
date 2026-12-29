//! Invented samples and accounts for either kind of terminal.

use egui::Vec2;
use runedesk::metrics::limits::{Account, Claude, Limit, Limits, Reading};
use runedesk::metrics::{Sample, Usage};

use super::Options;

pub fn with_usage() -> Options {
    Options {
        size: Vec2::new(1440.0, 900.0),
        prepare: Box::new(|store| {
            let mut settings = store.load().unwrap().settings;
            settings.show_usage = true;
            store.save_settings(&settings).unwrap();
        }),
        ..Options::default()
    }
}

fn gib(tenths: u64) -> u64 {
    tenths * (1 << 30) / 10
}

pub fn sample(second: u32) -> Sample {
    let wave = |length: f32| (second as f32 / length).sin() * 0.5 + 0.5;
    let burst = if second % 90 > 70 { 6_000_000.0 } else { 90_000.0 };
    Sample {
        cpu: (second > 0).then(|| 0.12 + 0.2 * wave(9.0) * wave(2.3) + 0.4 * wave(40.0)),
        memory: Some(Usage { used: gib(52 + u64::from(second / 40)), total: gib(156) }),
        disk: Some(Usage { used: gib(870), total: gib(1000) }),
        network: Some(f64::from(burst * (0.4 + wave(3.0)))),
        uptime: Some(f64::from(1_234_567 + second)),
    }
}

pub fn reading(is_set_up: bool) -> Reading {
    let now = super::NOW / 1000 + 240;
    let limits = |five_hours, week| Limits {
        measured: now - 60,
        five_hours: Some(Limit { percent: five_hours, reset: now + 9_000 }),
        week: Some(Limit { percent: week, reset: now + 300_000 }),
    };
    let claude = if is_set_up { Claude::Installed(limits(62.0, 31.0)) } else { Claude::Available };
    let account = Some(Account { email: "dev@example.com".into(), workspace: None }.into());
    Reading {
        claude,
        codex: limits(18.0, 93.0),
        claude_account: account.clone(),
        codex_account: account,
    }
}
