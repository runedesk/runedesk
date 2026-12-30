//! Does what screens ask about files, while the rest of the connection goes on.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use russh::client::Handle;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::READY_WITHIN;
use super::folder;
use super::handler::Handler;
use super::sftp::Sftp;
use super::tunnel::Sending;
use crate::attempt::Report;
use crate::files::{Answer, Order, RemotePath, Ticket, Work};
use crate::runtime::Progress;

/// Works until no more orders can come and everything is cleaned up. The first
/// order opens a channel unless there is one, and the others share it.
pub async fn serve(
    connection: &Handle<Handler>,
    channel: Option<Sftp>,
    mut orders: UnboundedReceiver<Order>,
    report: Report,
) {
    let mut channel = channel.map(Arc::new);
    let mut working = JoinSet::new();
    // Dropping one of these stops the work.
    let mut stops: HashMap<Ticket, oneshot::Sender<()>> = HashMap::new();
    // Channels for work that also has to find out where a program runs.
    let mut opening = FuturesUnordered::new();
    loop {
        tokio::select! {
            order = orders.recv() => match order {
                Some(Order::Start(ticket, work)) => {
                    let sftp = match &channel {
                        Some(sftp) => sftp.clone(),
                        None => match open(connection).await {
                            Ok(sftp) => channel.insert(Arc::new(sftp)).clone(),
                            Err(reason) => {
                                report(Progress::Files(ticket, Answer::Failed(reason)));
                                continue;
                            }
                        },
                    };
                    let (stop, mut stopped) = oneshot::channel();
                    stops.insert(ticket, stop);
                    let report = report.clone();
                    let beside_program = match &work {
                        Work::Look { path, or, .. }
                            if !or.iter().chain([path]).all(|path| RemotePath::is_whole(path)) =>
                        {
                            let (sender, channel) = oneshot::channel();
                            opening.push(async move {
                                if let Ok(opened) = connection.channel_open_session().await {
                                    // It closes if nobody waits for it any more.
                                    let (answers, question) = opened.split();
                                    let _ = sender.send((answers, Sending::new(question)));
                                }
                            });
                            Some(channel)
                        }
                        _ => None,
                    };
                    working.spawn(async move {
                        let say = |answer| report(Progress::Files(ticket, answer));
                        let work = match (work, beside_program) {
                            (Work::Look { path, or, folder }, Some(channel)) => tokio::select! {
                                of_program = folder::of_program(channel) => {
                                    Work::Look { path, or, folder: of_program.or(folder) }
                                }
                                _ = &mut stopped => {
                                    say(Answer::Stopped);
                                    return None;
                                }
                            },
                            (work, _) => work,
                        };
                        let mut broken = None;
                        let answer = sftp.perform(work, stopped, &say).await;
                        say(answer.unwrap_or_else(|problem| {
                            broken = problem.is_broken.then_some(sftp);
                            Answer::Failed(problem.reason)
                        }));
                        broken
                    });
                }
                Some(Order::Stop(ticket)) => drop(stops.remove(&ticket)),
                None => break,
            },
            Some(()) = opening.next() => {}
            Some(done) = working.join_next() => {
                let broken = settle(done);
                // Its ticket may already belong to the next try.
                stops.retain(|_, stop| !stop.is_closed());
                // The next order gets a new one, if this is still the same.
                let is_current = |it: &mut Arc<Sftp>| {
                    broken.as_ref().is_some_and(|broken| Arc::ptr_eq(broken, it))
                };
                channel.take_if(is_current);
            }
        }
    }
    drop(stops);
    while let Some(done) = working.join_next().await {
        settle(done);
    }
}

/// A bug in one piece of work is one of the whole connection.
fn settle<T>(done: Result<T, tokio::task::JoinError>) -> T {
    done.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

async fn open(connection: &Handle<Handler>) -> Result<Sftp, String> {
    let opened = timeout(READY_WITHIN, Sftp::open(connection)).await;
    opened.unwrap_or_else(|_| {
        let seconds = READY_WITHIN.as_secs();
        Err(format!("The server did not open its files within {seconds} seconds."))
    })
}
