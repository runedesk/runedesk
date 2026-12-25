//! What a screen with forwards asks of a connection, for tests.

use runedesk::forward::{Order, State};
use runedesk::model::{ForwardDirection, ForwardId, ForwardRule};
use runedesk::runtime::{Input, Progress};

use super::{Attempt, Client, until};
use crate::server::tunnels::{Service, free_port};

pub fn rule(direction: ForwardDirection, service: &Service) -> ForwardRule {
    ForwardRule {
        id: ForwardId::generate(),
        name: None,
        direction,
        bind_address: "127.0.0.1".into(),
        bind_port: free_port(),
        dest_host: "127.0.0.1".into(),
        dest_port: service.port(),
    }
}

pub fn start(client: &Client, attempt: &Attempt, rule: &ForwardRule) {
    client.send(attempt, Input::Forward(Order::Start(rule.clone())));
}

pub fn stop(client: &Client, attempt: &Attempt, rule: &ForwardRule) {
    client.send(attempt, Input::Forward(Order::Stop(rule.id.clone())));
}

/// Everything a forward said on this connection.
pub fn said(client: &Client, attempt: &Attempt, rule: &ForwardRule) -> Vec<State> {
    let reports = client.reports_of(attempt.connection).into_iter();
    let own = reports.filter_map(|report| match report {
        Progress::Forward(id, state) if id == rule.id => Some(state),
        _ => None,
    });
    own.collect()
}

pub fn wait_for(client: &Client, attempt: &Attempt, rule: &ForwardRule, state: &State) {
    until(&format!("the forward is {state:?}"), || {
        (said(client, attempt, rule).last() == Some(state)).then_some(())
    });
}

pub fn running(connections: usize) -> State {
    State::Running { connections, problem: None }
}

pub fn run(client: &Client, attempt: &Attempt, rule: &ForwardRule) {
    start(client, attempt, rule);
    wait_for(client, attempt, rule, &running(0));
}
