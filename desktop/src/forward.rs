//! What the window and a connection say to each other about port forwards.

use crate::model::{ForwardId, ForwardRule};

/// What a screen asks of a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    Start(ForwardRule),
    Stop(ForwardId),
}

/// How a forward is doing on one connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Running {
        /// How many connections go through it right now.
        connections: usize,
        /// Why the last connection that failed did.
        problem: Option<String>,
    },
    Stopped,
    /// It never ran, for this reason.
    Failed(String),
}
