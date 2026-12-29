//! Which worker serves which protocol.

use std::sync::Arc;

use crate::librarian::Desk;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use crate::local::LocalPaths;
use crate::model::Protocol;
use crate::platform::keyboard;
use crate::platform::security_key::Sign;
use crate::runtime::{Connector, Progress};
use crate::workspace::ConnectionId;
use crate::{crash, rdp, ssh};

const CRASHED: &str =
    "RuneDesk had an internal error in this session. Your other sessions are not affected.";

/// Starts the right kind of worker for each session. `report` delivers what it
/// has to say to the window.
pub fn connector(
    desk: Desk,
    sign: Sign,
    #[cfg(not(any(target_os = "android", target_os = "ios")))] paths: LocalPaths,
    report: impl Fn(ConnectionId, Progress) + Send + Sync + 'static,
) -> Connector {
    let report = Arc::new(report);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let local = crate::local::Computer::new(paths);
    Box::new(move |connect, inbox| {
        let (report, connection) = (report.clone(), connect.connection);
        let report = move |progress| report(connection, progress);
        let crashed = report.clone();
        let service = match connect.target.session.fields.protocol {
            Protocol::Ssh => ssh::Service::Shell,
            Protocol::Sftp => ssh::Service::Files,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            Protocol::Local => {
                let work = crate::local::run(connect, inbox, local.clone(), report);
                return tokio::spawn(watch(work, crashed));
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            Protocol::Local => {
                return tokio::spawn(async move {
                    report(Progress::Failed("This device has no local terminal.".into()));
                });
            }
            Protocol::Rdp => {
                let layout = keyboard::layout();
                let work = rdp::run(connect, inbox, desk.clone(), sign.clone(), layout, report);
                return tokio::spawn(watch(work, crashed));
            }
        };
        let work = ssh::run(service, connect, inbox, desk.clone(), sign.clone(), report);
        tokio::spawn(watch(work, crashed))
    })
}

/// A worker that panicked cannot say so itself, and its tab would wait for it forever.
async fn watch(work: impl Future<Output = ()>, report: impl Fn(Progress)) {
    if crash::contain_task(work).await.is_none() {
        report(Progress::Ended(Some(CRASHED.to_owned())));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[tokio::test]
    async fn a_worker_that_panics_ends_its_session() {
        let (report, reports) = mpsc::channel();
        let report = |progress| report.send(progress).unwrap();
        watch(async { report(Progress::Opened) }, report).await;
        assert_eq!(reports.try_iter().collect::<Vec<_>>(), [Progress::Opened]);

        // The session beside it goes on.
        let other = watch(
            async {
                tokio::task::yield_now().await;
                report(Progress::Output);
            },
            report,
        );
        tokio::join!(watch(async { panic!("synthetic") }, report), other);
        let ended = Progress::Ended(Some(CRASHED.to_owned()));
        assert_eq!(reports.try_iter().collect::<Vec<_>>(), [ended, Progress::Output]);
    }
}
