//! Counts only while the terminal is in sight. A new look starts with fresh counters.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep_until};

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

use super::{PACE, Report, Sample, Usage};
use crate::attempt::Report as Tell;
use crate::runtime::Progress;

fn used(total: u64, free: u64) -> Option<Usage> {
    (total > 0).then_some(Usage { used: total.saturating_sub(free), total })
}

pub async fn serve(mut wanted: UnboundedReceiver<bool>, report: Tell) {
    while let Some(start) = wanted.recv().await {
        if !start {
            continue;
        }
        let stop = async { while wanted.recv().await == Some(true) {} };
        tokio::select! {
            biased;
            () = stop => {}
            () = collect(&report) => {}
        }
    }
}

async fn collect(report: &Tell) {
    let mut meter: Option<system::Meter> = None;
    loop {
        let next = Instant::now() + PACE;
        let work = tokio::task::spawn_blocking(move || {
            let name = if meter.is_none() { system::name() } else { None };
            let mut meter = meter.unwrap_or_default();
            let sample = meter.sample();
            (meter, name, sample)
        });
        let (again, name, sample) = work.await.expect("measuring this computer");
        if let Some(name) = name {
            report(Progress::Metrics(Report::System(name)));
        }
        if sample == Sample::default() {
            let reason = "Could not read how busy this computer is.";
            report(Progress::Metrics(Report::Unavailable(reason.into())));
            return;
        }
        report(Progress::Metrics(Report::Sample(sample)));
        meter = Some(again);
        sleep_until(next).await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_first_look_at_this_computer_has_no_rates() {
        let name = system::name().unwrap();
        assert!(name.contains(' '), "{name}");
        let mut meter = system::Meter::default();
        let first = meter.sample();
        assert!(first.cpu.is_none() && first.network.is_none());
        std::thread::sleep(Duration::from_millis(1100));
        let next = meter.sample();
        assert!(next.uptime.unwrap() > first.uptime.unwrap());
        assert!((0.0..=1.0).contains(&next.cpu.unwrap()));
        assert!(next.network.unwrap() >= 0.0);
        for usage in [next.memory.unwrap(), next.disk.unwrap()] {
            assert!(usage.total > 0);
            assert!((0.0..=1.0).contains(&usage.share()));
        }
    }
}
