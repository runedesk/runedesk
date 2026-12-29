//! Every local terminal sees the same accounts, even across tabs and windows.

mod claude;
mod codex;
mod paths;

#[cfg(test)]
mod tests;

pub use paths::LocalPaths;

use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

use super::Computer;
use crate::attempt::Report;
use crate::metrics::Report as Metrics;
use crate::metrics::limits::{Claude, Order, Reading};
use crate::runtime::Progress;
use crate::usage::{Check, Checks};

enum Request {
    Wake,
    Change(bool, oneshot::Sender<Result<bool, String>>),
}

pub(super) struct Shared {
    requests: UnboundedSender<Request>,
    latest: watch::Sender<Option<Reading>>,
    worker: JoinHandle<()>,
}

impl Shared {
    fn start(paths: Arc<LocalPaths>) -> Self {
        let (requests, inbox) = unbounded_channel();
        let (latest, _) = watch::channel(None);
        let worker = tokio::spawn(checks(paths, inbox, latest.clone()));
        Self { requests, latest, worker }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // When RuneDesk closes, end even a Codex that has yet to answer.
        self.worker.abort();
    }
}

/// One subscription per visible terminal. Dropping the last one stops the clock.
pub(super) async fn serve(
    computer: &Computer,
    mut orders: UnboundedReceiver<Order>,
    report: Report,
) {
    while let Some(order) = orders.recv().await {
        if order != Order::Start {
            continue;
        }
        let shared = computer.usage.get_or_init(|| Shared::start(computer.paths.clone()));
        let mut readings = shared.latest.subscribe();
        readings.mark_changed();
        shared.requests.send(Request::Wake).unwrap();
        loop {
            tokio::select! {
                biased;
                order = orders.recv() => match order {
                    None => return,
                    Some(Order::Stop) => break,
                    Some(Order::Start) => {}
                    Some(order) => {
                        let (reply, answer) = oneshot::channel();
                        shared.requests.send(Request::Change(order == Order::Install, reply)).unwrap();
                        let result = answer.await.unwrap();
                        report(Progress::Metrics(Metrics::Claude(result)));
                    }
                },
                Ok(()) = readings.changed() => {
                    let reading = readings.borrow_and_update().clone();
                    if let Some(reading) = reading {
                        report(Progress::Metrics(Metrics::Limits(reading)));
                    }
                }
            }
        }
    }
}

async fn checks(
    paths: Arc<LocalPaths>,
    mut requests: UnboundedReceiver<Request>,
    latest: watch::Sender<Option<Reading>>,
) {
    let mut checks = Checks::new(Instant::now());
    loop {
        let request = tokio::select! {
            biased;
            request = requests.recv() => request,
            () = sleep_until(checks.next()), if latest.receiver_count() > 0 => {
                if latest.receiver_count() == 0 {
                    continue;
                }
                let which = checks.start(Instant::now());
                let before = latest.borrow().clone().unwrap_or_default();
                // Keep the answer even if everyone changes tabs while we wait.
                let reading = probe(paths.clone(), which, before).await;
                checks.received(reading.claude, jiff::Timestamp::now().as_second());
                latest.send_replace(Some(reading));
                continue;
            }
        };
        match request {
            None => return,
            Some(Request::Wake) => {}
            Some(Request::Change(install, reply)) => {
                // Finish an agreed change even if the terminal goes out of sight.
                let result = claude::change(paths.clone(), install).await;
                if result.is_ok() {
                    checks.changed(install, Instant::now());
                    latest.send_modify(|current| {
                        current.get_or_insert_default().claude = if install {
                            Claude::Installed(Default::default())
                        } else {
                            Claude::Available
                        };
                    });
                }
                let _ = reply.send(result);
            }
        }
    }
}

async fn probe(paths: Arc<LocalPaths>, which: Check, mut reading: Reading) -> Reading {
    let (claude, account, command) = tokio::task::spawn_blocking(move || {
        let search = paths.folders();
        let (claude, account) = claude::read(&paths, &search);
        let codex = if which == Check::Both { paths.codex(&search) } else { None };
        (claude, account, codex)
    })
    .await
    .expect("looking for the tools");
    (reading.claude, reading.claude_account) = (claude, account);
    if which == Check::Both {
        // A failed check leaves the previous numbers to age and expire.
        if let Some(command) = command {
            if let Some(answer) = codex::ask(command).await {
                (reading.codex, reading.codex_account) = answer;
            }
        } else {
            reading.codex = Default::default();
            reading.codex_account = None;
        }
    }
    reading
}
