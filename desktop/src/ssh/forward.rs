//! Port forwards over one connection. Each listens here or on the server, and
//! carries what comes in there to the other side.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use parking_lot::Mutex;
use russh::client::{ChannelOpenHandle, Handle, Msg};
use russh::{Channel, ChannelOpenFailure};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use super::handler::Handler;
use super::stream::Backlog;
use super::tunnel::carry;
use super::{GOODBYE, READY_WITHIN, describe};
use crate::attempt::Report;
use crate::dial::{self, dial};
use crate::forward::{Order, State};
use crate::model::{ForwardDirection, ForwardId, ForwardRule};
use crate::runtime::Progress;

/// How long this computer waits for what a remote forward leads to.
const CONNECT_WITHIN: Duration = Duration::from_secs(10);
/// How long to wait before listening again when the system could not take a
/// connection, for example because too many files are open.
pub const BREATHER: Duration = Duration::from_millis(200);

/// Where connections go that people make on the server, by where it listens.
#[derive(Clone, Default)]
pub struct Routes(Arc<Mutex<HashMap<Place, UnboundedSender<Arrival>>>>);

type Place = (String, u32);

/// A connection that someone made on the server. Dropping it refuses it.
pub struct Arrival {
    pub channel: Channel<Msg>,
    pub reply: ChannelOpenHandle,
}

impl Routes {
    /// Refuses a connection that no forward here asked for.
    pub fn deliver(&self, address: &str, port: u32, arrival: Arrival) {
        let routes = self.0.lock();
        let route = routes.get(&(address.to_owned(), port)).or_else(|| {
            // Some servers write the address in another way. If only one
            // forward has the port, there is no doubt which one it is.
            let mut at_port = routes.iter().filter(|((_, listens), _)| *listens == port);
            let only = at_port.next();
            only.filter(|_| at_port.next().is_none()).map(|(_, route)| route)
        });
        if let Some(route) = route {
            // Whatever is not taken is dropped, which refuses it.
            let _ = route.send(arrival);
        }
    }

    /// Takes a place for one forward, unless another one has it.
    fn open(&self, place: Place) -> Option<(Route<'_>, UnboundedReceiver<Arrival>)> {
        let mut routes = self.0.lock();
        if routes.contains_key(&place) {
            return None;
        }
        let (route, arrivals) = unbounded_channel();
        routes.insert(place.clone(), route);
        Some((Route { routes: self, place }, arrivals))
    }
}

/// Keeps a place in [`Routes`] until it is dropped.
struct Route<'a> {
    routes: &'a Routes,
    place: Place,
}

impl Drop for Route<'_> {
    fn drop(&mut self) {
        self.routes.0.lock().remove(&self.place);
    }
}

/// A channel the server was asked for, with who it is for.
type Opening<'a> =
    Pin<Box<dyn Future<Output = (SocketAddr, Result<Channel<Msg>, russh::Error>)> + Send + 'a>>;

/// Runs forwards until no more orders can come and all of them have stopped.
pub async fn serve(
    connection: &Handle<Handler>,
    routes: Routes,
    backlog: Backlog,
    mut orders: UnboundedReceiver<Order>,
    report: Report,
) {
    let mut running = FuturesUnordered::new();
    // Everything in `running`. Dropping the sender stops it.
    let mut stops: HashMap<ForwardId, Option<oneshot::Sender<()>>> = HashMap::new();
    // Channels that a stopped forward was still waiting for.
    let mut unwanted: FuturesUnordered<Opening> = FuturesUnordered::new();
    loop {
        tokio::select! {
            order = orders.recv() => match order {
                // One that is there, even if it is about to stop, stays as it is.
                Some(Order::Start(rule)) => if !stops.contains_key(&rule.id) {
                    let (stop, stopped) = oneshot::channel();
                    stops.insert(rule.id.clone(), Some(stop));
                    let carrying = JoinSet::new();
                    let traffic =
                        Traffic { rule, report: &report, backlog: &backlog, carrying, problem: None };
                    running.push(run(connection, &routes, traffic, stopped));
                },
                Some(Order::Stop(id)) => drop(stops.get_mut(&id).and_then(Option::take)),
                None => break,
            },
            Some((id, left)) = running.next() => {
                stops.remove(&id);
                unwanted.extend(left);
            }
            Some((_, opened)) = unwanted.next() => if let Ok(channel) = opened {
                // It fails only if the connection is over, and the channel too.
                let _ = channel.close().await;
            },
        }
    }
    drop(stops);
    while running.next().await.is_some() {}
}

/// Runs one forward until it is stopped. Returns the channels it asked for that
/// the server has not opened yet.
async fn run<'a>(
    connection: &'a Handle<Handler>,
    routes: &Routes,
    mut traffic: Traffic<'_>,
    stopped: oneshot::Receiver<()>,
) -> (ForwardId, FuturesUnordered<Opening<'a>>) {
    let mut opening = FuturesUnordered::new();
    let ended = match (bind_address(&traffic.rule), traffic.rule.direction) {
        (Err(reason), _) => Err(reason),
        (Ok(ip), ForwardDirection::Local) => {
            local(connection, ip, &mut traffic, stopped, &mut opening).await
        }
        (Ok(_), ForwardDirection::Remote) => {
            remote(connection, routes, &mut traffic, stopped).await
        }
    };
    traffic.carrying.shutdown().await;
    let id = traffic.rule.id;
    let state = ended.map_or_else(State::Failed, |()| State::Stopped);
    (traffic.report)(Progress::Forward(id.clone(), state));
    (id, opening)
}

/// Where a forward listens. A server takes other text, like `*`, for all of its
/// addresses.
fn bind_address(rule: &ForwardRule) -> Result<IpAddr, String> {
    let address = &rule.bind_address;
    address.parse().map_err(|_| {
        format!("{address} is not an IP address. Change the forward to one, such as 127.0.0.1.")
    })
}

/// What goes through one forward.
struct Traffic<'a> {
    rule: ForwardRule,
    report: &'a Report,
    backlog: &'a Backlog,
    carrying: JoinSet<()>,
    problem: Option<String>,
}

impl Traffic<'_> {
    /// Says how the forward is doing.
    fn tell(&self) {
        let (connections, problem) = (self.carrying.len(), self.problem.clone());
        let state = State::Running { connections, problem };
        (self.report)(Progress::Forward(self.rule.id.clone(), state));
    }

    fn carry(&mut self, socket: TcpStream, channel: Channel<Msg>) {
        self.carrying.spawn(carry(socket, channel, self.backlog.clone()));
        self.problem = None;
        self.tell();
    }

    fn failed(&mut self, reason: String) {
        self.problem = Some(reason);
        self.tell();
    }
}

async fn local<'a>(
    connection: &'a Handle<Handler>,
    ip: IpAddr,
    traffic: &mut Traffic<'_>,
    mut stopped: oneshot::Receiver<()>,
    opening: &mut FuturesUnordered<Opening<'a>>,
) -> Result<(), String> {
    let listener = listen(ip, &traffic.rule).await?;
    traffic.tell();
    let mut waiting: HashMap<SocketAddr, TcpStream> = HashMap::new();
    loop {
        tokio::select! {
            _ = &mut stopped => return Ok(()),
            accepted = listener.accept() => match accepted {
                Ok((socket, from)) => {
                    waiting.insert(from, socket);
                    let rule = &traffic.rule;
                    let (host, port) = (rule.dest_host.clone(), rule.dest_port.into());
                    opening.push(Box::pin(async move {
                        let (address, from_port) = (from.ip().to_string(), from.port().into());
                        let opened =
                            connection.channel_open_direct_tcpip(host, port, address, from_port);
                        (from, opened.await)
                    }));
                }
                Err(error) => {
                    traffic.failed(format!("A connection was not taken: {}", dial::reason(&error)));
                    sleep(BREATHER).await;
                }
            },
            Some((from, opened)) = opening.next() => {
                let socket = waiting.remove(&from);
                match (socket, opened) {
                    (Some(socket), Ok(channel)) => traffic.carry(socket, channel),
                    (_, Err(error)) => traffic.failed(cannot_reach(&traffic.rule, &error)),
                    (None, Ok(_)) => {}
                }
            }
            Some(_) = traffic.carrying.join_next() => traffic.tell(),
        }
    }
}

async fn remote(
    connection: &Handle<Handler>,
    routes: &Routes,
    traffic: &mut Traffic<'_>,
    mut stopped: oneshot::Receiver<()>,
) -> Result<(), String> {
    let place = (traffic.rule.bind_address.clone(), u32::from(traffic.rule.bind_port));
    let address = traffic.rule.listens_at();
    // Before the server listens, because someone may be waiting there already.
    let Some((_route, arrivals)) = routes.open(place.clone()) else {
        return Err(format!("Another forward of this session already listens at {address}."));
    };
    let asked = timeout(READY_WITHIN, connection.tcpip_forward(place.0.clone(), place.1));
    let mut has_run = false;
    let ended = tokio::select! {
        answer = asked => match answer {
            Ok(Ok(_)) => {
                has_run = true;
                traffic.tell();
                receive(traffic, arrivals, &mut stopped).await;
                Ok(())
            }
            Ok(Err(russh::Error::RequestDenied)) => {
                return Err(format!(
                    "The server refused to listen at {address}. Something may listen there \
                     already, or the server does not allow it."
                ));
            }
            Ok(Err(error)) => return Err(describe(&error)),
            Err(_) => {
                let seconds = READY_WITHIN.as_secs();
                Err(format!("The server did not start to listen within {seconds} seconds."))
            }
        },
        _ = &mut stopped => Ok(()),
    };
    // Also if it had not answered yet. It may do what it was asked for later, and
    // so it may with this.
    let cancelled = timeout(GOODBYE, connection.cancel_tcpip_forward(place.0, place.1)).await;
    match cancelled {
        Ok(Err(russh::Error::RequestDenied)) if has_run => Err(format!(
            "The server refused to stop. It listens at {address} until this session is closed."
        )),
        _ => ended,
    }
}

/// Takes connections from the server until the forward is stopped.
async fn receive(
    traffic: &mut Traffic<'_>,
    mut arrivals: UnboundedReceiver<Arrival>,
    stopped: &mut oneshot::Receiver<()>,
) {
    let rule = traffic.rule.clone();
    let mut connecting = FuturesUnordered::new();
    loop {
        tokio::select! {
            _ = &mut *stopped => return,
            Some(arrival) = arrivals.recv() => {
                connecting.push(async { (arrival, connect(&rule).await) });
            }
            Some((arrival, socket)) = connecting.next() => match socket {
                Ok(socket) => {
                    arrival.reply.accept().await;
                    traffic.carry(socket, arrival.channel);
                }
                Err(reason) => {
                    arrival.reply.reject(ChannelOpenFailure::ConnectFailed).await;
                    traffic.failed(reason);
                }
            },
            Some(_) = traffic.carrying.join_next() => traffic.tell(),
        }
    }
}

/// Reaches what a remote forward leads to, from this computer.
async fn connect(rule: &ForwardRule) -> Result<TcpStream, String> {
    let reach = async { dial(lookup_host((rule.dest_host.as_str(), rule.dest_port)).await?).await };
    let failed =
        |reason: &str| format!("This computer could not connect to {}: {reason}", rule.leads_to());
    match timeout(CONNECT_WITHIN, reach).await {
        Ok(reached) => reached.map_err(|error| failed(&dial::reason(&error))),
        Err(_) => Err(failed("nothing answered.")),
    }
}

async fn listen(ip: IpAddr, rule: &ForwardRule) -> Result<TcpListener, String> {
    let address = rule.listens_at();
    let bound = async {
        #[cfg(windows)]
        if is_shared(ip, rule.bind_port) {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        TcpListener::bind((ip, rule.bind_port)).await
    };
    bound.await.map_err(|error| match error.kind() {
        io::ErrorKind::AddrInUse => {
            format!("Something on this computer already listens at {address}. Choose another port.")
        }
        io::ErrorKind::PermissionDenied => format!(
            "This computer does not let RuneDesk listen at {address}. Choose another port, above \
             1023."
        ),
        io::ErrorKind::AddrNotAvailable => {
            format!("{} is not an address of this computer.", rule.bind_address)
        }
        _ => format!("RuneDesk could not listen at {address}: {}", dial::reason(&error)),
    })
}

/// Whether another program has the port at all addresses while this one wants a
/// single one, or the other way round. Windows lets both listen, and whoever has
/// the single address gets the connections there. Nobody who starts a forward
/// expects that.
#[cfg(windows)]
fn is_shared(ip: IpAddr, port: u16) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use socket2::{Domain, Socket, Type};

    // Taking the port is enough to find out. The firewall only asks about those
    // who also listen.
    let is_taken = |ip: IpAddr, both_versions: bool| {
        let take = || {
            let address = SocketAddr::from((ip, port));
            let socket = Socket::new(Domain::for_address(address), Type::STREAM, None)?;
            if both_versions {
                socket.set_only_v6(false)?;
            }
            socket.bind(&address.into())
        };
        take().is_err_and(|error: io::Error| error.kind() == io::ErrorKind::AddrInUse)
    };
    let other = match ip {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    // Many servers listen at all addresses of both versions with one socket,
    // which only another one of that kind notices.
    is_taken(other, false) || is_taken(Ipv6Addr::UNSPECIFIED.into(), true)
}

/// Why the server did not connect to what a local forward leads to.
fn cannot_reach(rule: &ForwardRule, error: &russh::Error) -> String {
    let destination = rule.leads_to();
    match error {
        russh::Error::ChannelOpenFailure(ChannelOpenFailure::AdministrativelyProhibited) => {
            format!("The server does not allow connections to {destination}.")
        }
        russh::Error::ChannelOpenFailure(_) => {
            format!("The server could not connect to {destination}.")
        }
        error => describe(error),
    }
}
