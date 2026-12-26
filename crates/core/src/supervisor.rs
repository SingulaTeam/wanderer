//! Keeping the tunnel up.
//!
//! The supervisor is one task that owns the [`Engine`] and the session. From
//! "connect" until "disconnect" the guard holds: nothing leaves outside the
//! tunnel, through every failure and reconnect in between.
//!
//! ```text
//! Disconnected ──connect──▶ Connecting ──▶ Connected
//!                               │  ▲            │ tunnel lost
//!                               ▼  │            ▼
//!                             Holding ◀─────────┘   (the guard blocks; retrying)
//!                               │
//!          a lasting refusal ───┴──▶ Failed       (the guard is removed)
//! ```
//!
//! "Disconnect" shows as `Disconnecting` at once, from any of the live
//! states, and the guard comes down once the supervisor gets to it: at
//! once, unless a session is being asked for, which is not dropped midway.
//!
//! The wallet signs before the guard goes up, never under it: a wallet may
//! need the network to sign.
//!
//! A node serves a session in several ways: under several covers, over raw TCP
//! and over xHTTP. Which of them gets through is found before the tunnel goes
//! up, trying them overlapping (see [`trial`](crate::trial)).
//!
//! A lost tunnel is first retried on the same session — another transport,
//! another cover — since that needs nothing from the Control Plane. Only
//! when none carries traffic is the session given up and a new one opened,
//! on another node.
//!
//! Every ping goes through the tunnel, the first of each session included:
//! while it is up the guard lets the app reach nothing beside it, and while
//! it is down the pings are paused. A session lives a minute without one, so
//! the ways to a node are tried for a little less than that; those that did
//! not get through are tried last the next time.
//!
//! Every hop's node is chosen with its Control Plane, from the lists of all
//! of them: a session on a right opens only at the Control Plane its node is
//! connected to.
//!
//! A route of several hops is opened one hop at a time, each session asked
//! for through the hops already up: the Control Plane of a hop sees the hop
//! before it, never the person. Its pings keep to that path: traffic to a
//! hop's Control Plane leaves the chain at that hop. If any hop is lost, the
//! whole chain is rebuilt. Each hop holds one of the subscription's slots,
//! so a route has at most as many hops as the subscription has slots.
//!
//! A session is ended the moment the connection is: its Control Plane is
//! told, and its slot is free for the next, on this device or another. The
//! hops after the entry are ended through the chain while it is up, last hop
//! first, and with no message once it is down: their Control Planes never
//! hear from this device directly.
//!
//! The network may close a session itself: its pings lost, or another device
//! first on its slot. Wanderer reconnects as for a lost tunnel and says what
//! happened once connected again. A slot carries one session at a time, so
//! while the person's other devices are on every slot no session opens; a
//! device that vanished — this one, before a restart — leaves its slot in
//! about a minute, so Wanderer keeps asking for a little longer than that
//! before it says so and stops.
//!
//! A connection can be shared: [`Handle::share`] is a link to the running
//! chain, and another device brings it up with [`Handle::join`]. That device
//! opens no session and pings nothing; the chain is this one's, and ends when
//! it does.
//!
//! "Carries traffic" is checked, not assumed: once Xray is up, the Control
//! Plane is asked for its health through the tunnel, and the RPC node for
//! more than a frozen connection lets through (see [`load`](crate::load)).
//! Both answers have crossed the node, so the tunnel works end to end. While
//! connected, the first is asked again every so often, since a node can stop
//! forwarding without closing anything; the second only when much is sent and
//! little comes back, since it costs traffic.
//!
//! A node that carries nothing is remembered for some hours, on the network
//! it was tried from (see [`failures`](crate::failures)), and so is one the
//! person asked to leave for another ([`Handle::another`]): the next route is
//! chosen around it.

use std::future::Future as _;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use serde::Serialize;
use singula::StarId;
use singula::chain::{Clock, HttpRpc};
use singula::client::store::Store;
use singula::client::wallet::Wallet;
use singula::client::{
    ClientError, ConnectOptions, Connection, Country, EndReason, Event, Singula,
};
use singula::journal::CloseReason;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;
use wanderer_tunnel::ipc;
use wanderer_tunnel::{EarlyExit, GuardPolicy, Hop, LanProxy, Resolver, TunnelPlan};

use crate::daemon::DaemonError;
use crate::engine::Engine;
use crate::failures::{self, Failures};
use crate::load::{self, Load};
use crate::names::Names;
use crate::problem::{self, Notice, Problem};
use crate::reach::Reach;
use crate::route::{self, Avoid, Owners, Pick, Wanted};
use crate::share;
use crate::transport::{Blocked, Candidate, Choice, Kind, Offer};
use crate::trial::{self, Runner, Trial};

/// How long the Control Plane has to answer through a new tunnel.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(8);
/// How often the daemon is asked whether Xray still runs, and for traffic.
const POLL_EVERY: Duration = Duration::from_secs(2);
/// How often a running tunnel is checked end to end.
const CHECK_EVERY: Duration = Duration::from_secs(20);
/// Failed end-to-end checks in a row that count as a lost tunnel.
const CHECKS_TO_LOSE: u32 = 2;
/// Less than this sent between two checks is the app's own and what a device
/// says when nobody uses it.
const SENT_TO_DOUBT: u64 = 8 << 10;
/// As much as this received between two checks is a tunnel that works.
const RECEIVED_TO_TRUST: u64 = 1 << 20;
/// How soon a load is asked for again, at first; twice as long each time it
/// gets through, up to the last.
const LOAD_AGAIN: Duration = Duration::from_secs(2 * 60);
const LOAD_AGAIN_MOST: Duration = Duration::from_secs(16 * 60);
/// The most Control Planes asked whether a shared chain works.
const ASKED_AT_ONCE: usize = 3;
/// Failed pings in a row that call for an end-to-end check now.
const PINGS_TO_CHECK: u32 = 2;
/// How long the ways to a node are tried on one session: the network closes
/// it a minute after its last ping, and none is sent meanwhile.
const TRY_WAYS_FOR: Duration = Duration::from_secs(50);
/// How many ways are tried when the route could begin at another node: a node
/// the network blocks altogether is not worth every way to it.
const WAYS_BEFORE_ANOTHER: usize = 4;
/// How long a lost tunnel's ways are tried again before its session is given
/// up: a phone takes some seconds to change from one network to another.
const HOLD_ON_FOR: Duration = Duration::from_secs(20);
/// How long every slot may be in use before Wanderer stops asking: the
/// network frees the slot of a device that vanished after a minute.
const IN_USE_FOR: Duration = Duration::from_secs(90);
/// How long a hop's Control Plane may take to hear, through the chain, that
/// its session is over: the person's network waits for it.
const HOP_END_TIMEOUT: Duration = Duration::from_secs(2);
/// Waits between attempts to open a session, growing to the last.
const BACKOFF: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
    Duration::from_secs(30),
];

/// Bytes through the tunnel, as the daemon counts them on its interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Traffic {
    /// Bytes sent.
    pub up: u64,
    /// Bytes received.
    pub down: u64,
}

/// What the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// A country for each hop, entry first; `None` for any. Empty is one hop
    /// anywhere.
    pub route: Vec<Option<Country>>,
    /// Whether the hops of a route may share an operator.
    pub same_operator: bool,
    /// A cover preset to ask the node for, such as `RU`; none for its own
    /// choice.
    pub cover: Option<String>,
    /// Which transport.
    pub transport: Choice,
    /// Whether the local network stays reachable.
    pub allow_lan: bool,
    /// Where DNS is asked, through the tunnel.
    pub resolver: Resolver,
    /// A proxy into the tunnel for other devices on the local network. The
    /// local network must then stay reachable: `allow_lan` is set with it.
    pub lan_proxy: Option<LanProxy>,
}

/// Where the connection is, for the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum State {
    /// No tunnel and no guard: traffic flows as without Wanderer.
    Disconnected,
    /// Opening the first session; the guard already holds.
    Connecting {
        /// What is under way.
        step: Step,
    },
    /// The tunnel carries traffic, checked end to end.
    Connected {
        /// The nodes' Star ids, entry first.
        nodes: Vec<u64>,
        /// How the entry is reached.
        transport: Kind,
        /// Under which cover.
        cover: String,
        /// What the network did that the app dealt with on the way here,
        /// for the person to see once.
        #[serde(skip_serializing_if = "Option::is_none")]
        notice: Option<Noticed>,
    },
    /// The tunnel is down and the guard holds: nothing leaves while the
    /// supervisor reconnects.
    Holding {
        /// What went wrong.
        problem: Problem,
        /// What is under way; none while waiting to try again.
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<Step>,
    },
    /// Asked to disconnect: the guard holds until what is under way ends —
    /// a session being asked for is not dropped midway.
    Disconnecting,
    /// Stopped trying for a reason retrying will not fix; the guard is
    /// removed, so the machine is not left offline.
    Failed {
        /// What went wrong.
        problem: Problem,
    },
}

/// What a connection is waiting for, so that the person sees it move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "at")]
pub enum Step {
    /// The wallet's signature, if one is needed, and the guard.
    Preparing,
    /// Asking the Control Planes for their nodes, to choose from.
    Choosing,
    /// Opening a session at a node.
    Opening {
        /// The node's Star id.
        node: u64,
        /// Which hop of the route it is, counting from 1.
        hop: usize,
        /// How many the route has.
        hops: usize,
    },
    /// Looking for a way through to the entry.
    Trying {
        /// The node's Star id.
        node: u64,
        /// The way begun last, counting from 1.
        way: usize,
        /// How many are to be tried.
        ways: usize,
    },
    /// Seeing whether the tunnel carries traffic.
    Checking {
        /// The last hop the tunnel now has, counting from 1.
        hop: usize,
        /// How many the route has.
        hops: usize,
    },
}

/// A [`Notice`], and when it happened: the UI shows each one once, until
/// dismissed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Noticed {
    /// What happened.
    pub kind: Notice,
    /// When, in unix seconds.
    pub at: i64,
}

enum Command {
    Connect(Settings),
    /// Connect through other nodes than now.
    Another(Settings),
    /// Bring up a chain another device shared.
    Join(Box<TunnelPlan>, Settings),
    Disconnect,
}

/// The app's handle on the supervisor.
#[derive(Clone)]
pub struct Handle {
    commands: mpsc::Sender<Command>,
    /// The supervisor's, for `Disconnecting` the moment it is asked for.
    states: watch::Sender<State>,
    state: watch::Receiver<State>,
    traffic: watch::Receiver<Traffic>,
    shared: watch::Receiver<Option<TunnelPlan>>,
    ends: Ends,
}

/// Sessions whose Control Planes are being told, in the background, that they
/// are over.
#[derive(Clone)]
struct Ends(Arc<watch::Sender<usize>>);

impl Ends {
    fn new() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }

    /// Ends the session of `connection`, already closed to this device.
    fn tell(&self, connection: Connection) {
        let told = connection.close();
        self.0.send_modify(|n| *n += 1);
        let ends = self.clone();
        tokio::spawn(async move {
            told.await;
            ends.0.send_modify(|n| *n -= 1);
        });
    }

    async fn all_told(&self) {
        let _ = self.0.subscribe().wait_for(|n| *n == 0).await;
    }
}

impl Handle {
    /// Connects with `settings`, or reconnects with them if connected.
    pub async fn connect(&self, settings: Settings) {
        let _ = self.commands.send(Command::Connect(settings)).await;
    }

    /// Connects with `settings` through other nodes than now, if any fit.
    pub async fn another(&self, settings: Settings) {
        let _ = self.commands.send(Command::Another(settings)).await;
    }

    /// Brings up the chain a shared link names, with `settings`' DNS and
    /// local network; its route and transport are the sharer's.
    ///
    /// # Errors
    ///
    /// Returns the link's [`share::ShareError`] if it cannot be read.
    pub async fn join(&self, link: &str, settings: Settings) -> Result<(), share::ShareError> {
        let plan = share::read(link, settings.resolver.clone())?;
        let _ = self
            .commands
            .send(Command::Join(Box::new(plan), settings))
            .await;
        Ok(())
    }

    /// A link to the running chain for another device, while connected on
    /// this device's own sessions; `None` otherwise.
    #[must_use]
    pub fn share(&self) -> Option<String> {
        let plan = self.shared.borrow().clone()?;
        share::link(&plan)
            .inspect_err(|e| tracing::warn!("cannot share the chain: {e}"))
            .ok()
    }

    /// Disconnects, removing the guard. The state is `Disconnecting` until
    /// the supervisor has.
    pub async fn disconnect(&self) {
        self.states
            .send_if_modified(|state| replace(state, State::Disconnecting));
        let _ = self.commands.send(Command::Disconnect).await;
    }

    /// Waits until the Control Planes have heard of every session that ended,
    /// or could not be told: some seconds at most. An app about to exit waits
    /// for this, or the network finds its session gone only a minute later.
    pub async fn sessions_ended(&self) {
        self.ends.all_told().await;
    }

    /// The state, as it changes.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<State> {
        self.state.clone()
    }

    /// Bytes through the tunnel since connecting, as they change.
    #[must_use]
    pub fn traffic(&self) -> watch::Receiver<Traffic> {
        self.traffic.clone()
    }
}

/// Starts the supervisor; it runs until every [`Handle`] is dropped, and
/// disconnects then. Tunnels are tried with `load`, if there is one to ask
/// for, the ways to a node in an Xray `runner` starts, and routes chosen
/// around `failures`.
pub fn spawn<S, W, E, R>(
    singula: Singula<HttpRpc, S>,
    wallet: Arc<W>,
    reach: Reach,
    daemon: E,
    load: Option<Load>,
    failures: Failures,
    runner: R,
) -> Handle
where
    R: Runner,
    S: Store + 'static,
    W: Wallet + 'static,
    E: Engine,
{
    let (commands, rx) = mpsc::channel(8);
    let (state_tx, state) = watch::channel(State::Disconnected);
    let (traffic_tx, traffic) = watch::channel(Traffic { up: 0, down: 0 });
    let (shared_tx, shared) = watch::channel(None);
    let ends = Ends::new();
    let supervisor = Supervisor {
        singula,
        wallet,
        reach,
        daemon,
        state: state_tx.clone(),
        traffic: traffic_tx,
        shared: shared_tx,
        worked: None,
        blocked: Blocked::default(),
        load,
        runner,
        failures,
        network: String::new(),
        owners: Owners::default(),
        notice: None,
        ends: ends.clone(),
    };
    tokio::spawn(supervisor.run(rx));
    Handle {
        commands,
        states: state_tx,
        state,
        traffic,
        shared,
        ends,
    }
}

struct Supervisor<S, W, E, R> {
    singula: Singula<HttpRpc, S>,
    wallet: Arc<W>,
    reach: Reach,
    daemon: E,
    state: watch::Sender<State>,
    traffic: watch::Sender<Traffic>,
    /// The running chain, while it is this device's own and up: what a
    /// shared link names.
    shared: watch::Sender<Option<TunnelPlan>>,
    /// The transport that carried traffic last.
    worked: Option<Kind>,
    /// The ways that got nothing through lately.
    blocked: Blocked,
    /// What a tunnel is tried with.
    load: Option<Load>,
    /// Where the ways to a node are tried.
    runner: R,
    /// The nodes that did not work lately.
    failures: Failures,
    /// The network this device was on when it last chose a route.
    network: String,
    /// Stars' owners, for routes.
    owners: Owners,
    /// What to show once connected again.
    notice: Option<Noticed>,
    /// The sessions being ended.
    ends: Ends,
}

/// Sessions with a tunnel that carries their traffic.
struct Live {
    /// One per hop, entry first.
    connections: Vec<Connection>,
    /// How the entry can be reached.
    offer: Offer,
    /// The entry's address.
    node: Ipv4Addr,
    /// How many hops the route has, those still to open included.
    hops: usize,
    /// The hops after the entry.
    onward: Vec<Hop>,
    /// The way to the entry that carried traffic last, without the hops
    /// after it, and its cover.
    entry: Option<(TunnelPlan, String)>,
}

impl Live {
    /// The step of seeing whether the hops opened so far carry traffic.
    fn checking(&self) -> Step {
        Step::Checking {
            hop: self.connections.len(),
            hops: self.hops,
        }
    }

    /// The Control Plane of the last hop: asked through the whole chain, it
    /// answers only if every hop carries traffic.
    fn exit_control_plane(&self) -> StarId {
        self.connections
            .last()
            .map_or(StarId(0), Connection::control_plane)
    }

    /// Stops every session's pings: the tunnel they travel through is about
    /// to go.
    fn pause_pings(&self) {
        self.connections.iter().for_each(Connection::pause_pings);
    }

    /// Lets every session ping, through the tunnel that is up.
    fn resume_pings(&self) {
        self.connections.iter().for_each(Connection::resume_pings);
    }

    fn nodes(&self) -> Vec<StarId> {
        self.connections.iter().map(Connection::node).collect()
    }

    /// `entry` with the hops after it, and what `settings` asks of this
    /// device: its DNS and its proxy for the local network.
    fn device_plan(&self, entry: TunnelPlan, reach: &Reach, settings: &Settings) -> TunnelPlan {
        let mut plan = self.plan(entry, reach);
        plan.resolver.clone_from(&settings.resolver);
        plan.lan_proxy.clone_from(&settings.lan_proxy);
        plan
    }

    /// `entry` with the hops after it.
    fn plan(&self, mut entry: TunnelPlan, reach: &Reach) -> TunnelPlan {
        let cps: Vec<StarId> = self
            .connections
            .iter()
            .map(Connection::control_plane)
            .collect();
        entry.onward.clone_from(&self.onward);
        entry.early_exits = early_exits(&cps, reach);
        entry
    }

    /// Ends the sessions of the hops after the entry, last first: each one's
    /// Control Plane is reached through the hops before it. `up` says whether
    /// the chain is; if not, they are left without a word, which would come
    /// from this device's own address.
    async fn end_onward(&mut self, up: bool) {
        let limit = if up { HOP_END_TIMEOUT } else { Duration::ZERO };
        while self.connections.len() > 1 {
            if let Some(last) = self.connections.pop() {
                last.close_within(limit).await;
            }
        }
    }
}

/// Traffic to each hop's Control Plane leaves the chain at that hop. An
/// address that a later hop's Control Plane shares — one operator running
/// both, which only a route allowed to share operators has — leaves at the
/// later one.
fn early_exits(cps: &[StarId], reach: &Reach) -> Vec<EarlyExit> {
    let Some((_, before_last)) = cps.split_last() else {
        return Vec::new();
    };
    let mut exits = Vec::new();
    for (hop, &cp) in before_last.iter().enumerate() {
        for &address in reach.addresses(cp) {
            let later = cps[hop + 1..]
                .iter()
                .any(|&l| reach.addresses(l).contains(&address));
            if !later {
                exits.push(EarlyExit {
                    hop: u8::try_from(hop).unwrap_or(u8::MAX),
                    address,
                });
            }
        }
    }
    exits.truncate(wanderer_tunnel::plan::MAX_EARLY_EXITS);
    exits
}

/// What trying the ways to a node came to.
enum Reached {
    /// The tunnel is up and carries traffic.
    Yes,
    /// No way got anything through.
    No,
    /// None of those tried did; some are left.
    OutOfTime,
}

/// Why keeping a session stopped.
enum Exit {
    Command(Option<Command>),
    Lost(String),
    /// The network closed a session, for this reason.
    Closed(CloseReason),
    /// The session's Control Plane stopped acknowledging its pings.
    Unacknowledged(StarId),
    Daemon(DaemonError),
}

/// Why opening a session did not work.
enum Refusal {
    /// Worth retrying, avoiding the node or Control Plane `avoid` names.
    Transient {
        problem: Problem,
        avoid: Option<StarId>,
    },
    /// Not worth retrying.
    Lasting(Problem),
}

impl<S: Store + 'static, W: Wallet + 'static, E: Engine, R: Runner> Supervisor<S, W, E, R> {
    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut next = commands.recv().await;
        while let Some(command) = next.take() {
            next = match command {
                Command::Connect(settings) | Command::Another(settings) => {
                    self.session(settings, &mut commands).await
                }
                Command::Join(plan, settings) => self.join(*plan, &settings, &mut commands).await,
                Command::Disconnect => {
                    self.off(State::Disconnected).await;
                    commands.recv().await
                }
            };
        }
        // Every handle is gone: the app is closing.
        self.off(State::Disconnected).await;
    }

    /// Connects and keeps the connection until a command ends it; returns
    /// that command.
    async fn session(
        &mut self,
        settings: Settings,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Option<Command> {
        let guard = self.reach.guard(settings.allow_lan);
        self.notice = None;
        self.set(State::Connecting {
            step: Step::Preparing,
        });

        if let Err(problem) = self.prepare(&guard).await {
            self.off(State::Failed { problem }).await;
            return commands.recv().await;
        }

        let mut avoid = Avoid::default();
        let mut attempt = 0;
        let mut connected_before = false;
        // Since when every slot has been in use by other devices.
        let mut in_use_since = None;
        loop {
            let opened = match self.attempt(&settings, &guard, &avoid, commands).await {
                Ok(opened) => opened,
                Err(command) => return *command,
            };
            // Opening is not cancelled midway — a session half opened would
            // be left for its Control Plane to sweep — so a command waits.
            if let Ok(command) = commands.try_recv() {
                if let Ok(live) = opened {
                    self.leave(live, Some(&command), &guard).await;
                }
                return Some(command);
            }
            match opened {
                Ok(mut live) => {
                    attempt = 0;
                    connected_before = true;
                    in_use_since = None;
                    match self.keep(&mut live, &settings, &guard, commands).await {
                        Exit::Command(command) => {
                            self.leave(live, command.as_ref(), &guard).await;
                            return command;
                        }
                        Exit::Lost(reason) => {
                            tracing::warn!("tunnel lost: {reason}");
                            avoid.extend(live.nodes());
                            self.give_up(live, false, &guard).await;
                            self.hold_for(Problem::new(problem::Kind::Lost, reason));
                        }
                        ended @ (Exit::Unacknowledged(_) | Exit::Closed(_)) => {
                            self.ended(&ended, &mut avoid);
                            self.give_up(live, true, &guard).await;
                        }
                        Exit::Daemon(e) => {
                            self.give_up(live, false, &guard).await;
                            self.off(State::Failed {
                                problem: Problem::of_daemon(&e),
                            })
                            .await;
                            return commands.recv().await;
                        }
                    }
                }
                // Nodes come and go: a route that fitted a moment ago may
                // fit again, and the guard keeps holding meanwhile.
                Err(Refusal::Lasting(problem))
                    if problem.kind == problem::Kind::Route && connected_before =>
                {
                    tracing::warn!("no route now: {}", problem.detail);
                    self.hold_for(problem);
                    let wait = BACKOFF[attempt.min(BACKOFF.len() - 1)];
                    attempt += 1;
                    tokio::select! {
                        command = commands.recv() => return command,
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                Err(Refusal::Lasting(problem)) => {
                    self.off(State::Failed { problem }).await;
                    return commands.recv().await;
                }
                Err(Refusal::Transient {
                    problem,
                    avoid: star,
                }) => {
                    tracing::warn!("no session: {}", problem.detail);
                    if problem.kind == problem::Kind::AllSessionsInUse {
                        let since = in_use_since.get_or_insert_with(tokio::time::Instant::now);
                        if since.elapsed() >= IN_USE_FOR {
                            self.off(State::Failed { problem }).await;
                            return commands.recv().await;
                        }
                    } else {
                        in_use_since = None;
                    }
                    avoid.extend(star);
                    self.hold_for(problem);
                    let wait = BACKOFF[attempt.min(BACKOFF.len() - 1)];
                    attempt += 1;
                    tokio::select! {
                        command = commands.recv() => return command,
                        () = tokio::time::sleep(wait) => {}
                    }
                }
            }
        }
    }

    /// Signs what the sessions need signed, then puts the guard up.
    ///
    /// Signing may need the network — an in-app wallet signs on its
    /// provider's servers — and the guard would block that, so it comes
    /// first. The anonymous identity is kept once derived, so this asks the
    /// wallet only the first time.
    async fn prepare(&mut self, guard: &GuardPolicy) -> Result<(), Problem> {
        if let Err(e) = self.singula.identity(&*self.wallet).await {
            let (Refusal::Lasting(problem) | Refusal::Transient { problem, .. }) =
                refusal(&e, &self.clock());
            return Err(problem);
        }
        self.daemon
            .hold(guard)
            .await
            .map(drop)
            .map_err(|e| Problem::of_daemon(&e))
    }

    /// Notes why a live session ended without the person's say: what to tell
    /// them once connected again, and what the next attempt goes around.
    fn ended(&mut self, ended: &Exit, avoid: &mut Avoid) {
        let problem = match ended {
            Exit::Closed(reason) => {
                tracing::warn!("the network closed a session: {reason}");
                self.notice = Notice::of_close(reason).map(|kind| Noticed {
                    kind,
                    at: singula::UnixTime::now().0,
                });
                Problem::new(problem::Kind::Lost, reason.to_string())
            }
            // It would soon cost the node its pay and the session its node:
            // the next attempt goes through another Control Plane, and the
            // person sees only a reconnect.
            Exit::Unacknowledged(cp) => {
                tracing::warn!(%cp, "the Control Plane stopped acknowledging");
                avoid.add(*cp);
                Problem::new(
                    problem::Kind::Rerouting,
                    format!("Control Plane {cp} stopped acknowledging"),
                )
            }
            _ => return,
        };
        self.hold_for(problem);
    }

    /// Ends the sessions of a chain this device moves on from, with the guard
    /// holding. `up` says whether the chain may still carry traffic.
    async fn give_up(&mut self, mut live: Live, up: bool, guard: &GuardPolicy) {
        live.end_onward(up).await;
        live.pause_pings();
        // Down before the entry's session: its node stops serving it the
        // moment it ends, and what goes through the tunnel then, the answer
        // included, is lost.
        if let Err(e) = self.daemon.hold(guard).await {
            tracing::warn!("holding: {e}");
        }
        self.end_entry(live);
    }

    /// Ends what is left of `live`, its entry's session, in the background.
    fn end_entry(&self, live: Live) {
        for connection in live.connections {
            self.ends.tell(connection);
        }
    }

    /// Leaves a live session because `command` arrived, or no more will. A
    /// disconnect takes the tunnel and the guard down before the entry's
    /// session ends — the person gets their network back at once — and its
    /// Control Plane hears of it in the background.
    async fn leave(&mut self, mut live: Live, command: Option<&Command>, guard: &GuardPolicy) {
        if matches!(command, Some(Command::Another(_))) {
            self.failed(&live.nodes());
        }
        if matches!(command, Some(Command::Disconnect) | None) {
            live.end_onward(true).await;
            live.pause_pings();
            self.off(State::Disconnected).await;
            self.end_entry(live);
        } else {
            self.give_up(live, true, guard).await;
        }
    }

    /// Has the next routes on this network go around `nodes`.
    fn failed(&mut self, nodes: &[StarId]) {
        self.failures
            .add(&self.network, nodes, singula::UnixTime::now());
    }

    /// Chooses the route and opens it. Choosing asks the Control Planes for
    /// nothing yet, so a command that arrives meanwhile cuts it short and
    /// comes back as `Err`.
    async fn attempt(
        &mut self,
        settings: &Settings,
        guard: &GuardPolicy,
        avoid: &Avoid,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Result<Result<Live, Refusal>, Box<Option<Command>>> {
        // The tunnel is down here, so this is the network under it.
        if let Some(network) = failures::network() {
            self.network = network;
        }
        self.step(Step::Choosing);
        let mut around: Avoid = self
            .failures
            .on(&self.network, singula::UnixTime::now())
            .collect();
        around.extend(avoid.iter());
        let route = tokio::select! {
            command = commands.recv() => return Err(Box::new(command)),
            route = self.route(settings, &around) => route,
        };
        Ok(match route {
            Ok((route, elsewhere)) => self.open(route, elsewhere, settings, guard).await,
            Err(refused) => Err(refused),
        })
    }

    /// Opens the route's sessions and brings up a tunnel that carries
    /// their traffic; `elsewhere` says the route could begin at another node.
    async fn open(
        &mut self,
        route: Vec<Pick>,
        elsewhere: bool,
        settings: &Settings,
        guard: &GuardPolicy,
    ) -> Result<Live, Refusal> {
        let entry_cp = route.first().map(|entry| entry.cp);
        // Its first ping waits for the tunnel.
        let mut options = ConnectOptions::new().pings_paused();
        if let Some(cover) = &settings.cover {
            options = options.cover(cover.clone());
        }
        if let Some(entry) = route.first() {
            options = options.control_plane(entry.cp).node(entry.node);
            self.step(Step::Opening {
                node: entry.node.0,
                hop: 1,
                hops: route.len(),
            });
        }

        let connection = self
            .singula
            .connect(&*self.wallet, options)
            .await
            .map_err(|e| match entry_cp {
                Some(cp) => refusal_at(&e, &self.clock(), cp),
                None => refusal(&e, &self.clock()),
            })?;
        let node = connection.node();
        let tunnel = connection.tunnel();
        let Ok(address) = tunnel.address.parse::<Ipv4Addr>() else {
            self.ends.tell(connection);
            return Err(no_address(node));
        };
        let mut live = Live {
            offer: Offer::from(tunnel),
            connections: vec![connection],
            node: address,
            hops: route.len(),
            onward: Vec::new(),
            entry: None,
        };
        let some = if elsewhere {
            WAYS_BEFORE_ANOTHER
        } else {
            usize::MAX
        };
        match self.bring_up(&mut live, some, settings, guard).await {
            Ok(Reached::Yes) => self.failures.clear(&self.network, node),
            Ok(Reached::No) => {
                self.end_entry(live);
                self.failed(&[node]);
                return Err(silent(node));
            }
            // The node may be fine, and the ways left are tried first next
            // time; but on another node, if there is one.
            Ok(Reached::OutOfTime) => {
                self.end_entry(live);
                self.failed(&[node]);
                return Err(Refusal::Transient {
                    problem: Problem::new(
                        problem::Kind::Node,
                        "no way tried so far carries traffic",
                    ),
                    avoid: None,
                });
            }
            Err(e) => {
                self.end_entry(live);
                return Err(Refusal::Lasting(Problem::of_daemon(&e)));
            }
        }
        for &pick in route.iter().skip(1) {
            if let Err(refused) = self.extend(&mut live, settings, guard, pick).await {
                self.give_up(live, true, guard).await;
                return Err(refused);
            }
        }
        self.announce(&live);
        Ok(live)
    }

    /// The nodes for the route the person asked for, and whether it could
    /// begin at another.
    ///
    /// Every hop is placed here, a single one too: a session on a right
    /// opens only at the Control Plane its node is connected to, so the node
    /// and its Control Plane are chosen together, from every Control Plane's
    /// list. Asking one Control Plane for a country fails whenever the
    /// country's nodes are connected to another.
    async fn route(
        &self,
        settings: &Settings,
        avoid: &Avoid,
    ) -> Result<(Vec<Pick>, bool), Refusal> {
        // Each hop holds one of the subscription's slots. That there is one at
        // all, opening the session says.
        let hops = settings.route.len();
        if hops > 1 && hops > self.slots().await {
            return Err(Refusal::Lasting(Problem::new(
                problem::Kind::NoFreeSlot,
                "the route has more hops than the subscription has slots",
            )));
        }
        // Who runs a node matters only to hops that must not share an operator.
        let owners = (hops > 1 && !settings.same_operator).then_some(&self.owners);
        let offered = route::survey(&self.singula, owners, &self.reach.stars()).await;
        if offered.is_empty() {
            return Err(Refusal::Transient {
                problem: Problem::new(problem::Kind::Offline, "no Control Plane listed its nodes"),
                avoid: None,
            });
        }
        let wanted = Wanted {
            hops: settings.route.clone(),
            same_operator: settings.same_operator,
        };
        let picks = route::choose(&wanted, &offered, avoid)
            .map_err(|gap| Refusal::Lasting(Problem::route(gap)))?;
        let elsewhere = picks
            .first()
            .is_some_and(|entry| route::begins_elsewhere(&wanted, &offered, avoid, entry.node));
        Ok((picks, elsewhere))
    }

    /// Adds the hop `pick` to the end of the chain, asking for its session
    /// through the hops already up.
    async fn extend(
        &mut self,
        live: &mut Live,
        settings: &Settings,
        guard: &GuardPolicy,
        pick: Pick,
    ) -> Result<(), Refusal> {
        self.step(Step::Opening {
            node: pick.node.0,
            hop: live.connections.len() + 1,
            hops: live.hops,
        });
        let options = ConnectOptions::new()
            .control_plane(pick.cp)
            .node(pick.node)
            .exit_leg();
        let connection = self
            .singula
            .connect(&*self.wallet, options)
            .await
            .map_err(|e| match refusal_at(&e, &self.clock(), pick.cp) {
                // The node has no part in what the slots refuse.
                Refusal::Transient {
                    problem,
                    avoid: None,
                } if !matches!(
                    problem.kind,
                    problem::Kind::AllSessionsInUse | problem::Kind::TooManyInARow
                ) =>
                {
                    Refusal::Transient {
                        problem,
                        avoid: Some(pick.node),
                    }
                }
                other => other,
            })?;
        let tunnel = connection.tunnel();
        let address = tunnel.address.parse::<Ipv4Addr>().ok();
        let Some(hop) = address.and_then(|ip| Offer::from(tunnel).hop(ip)) else {
            connection.close_within(HOP_END_TIMEOUT).await;
            return Err(no_address(pick.node));
        };
        live.onward.push(hop);
        live.connections.push(connection);

        let Some((entry, _)) = live.entry.clone() else {
            return Err(silent(pick.node));
        };
        self.step(live.checking());
        let plan = live.device_plan(entry, &self.reach, settings);
        if let Err(e) = self.daemon.connect(&plan, &guard.tunnel_only()).await {
            return Err(Refusal::Lasting(Problem::of_daemon(&e)));
        }
        if self
            .carries(&[live.exit_control_plane()], &settings.resolver)
            .await
        {
            tracing::info!(node = %pick.node, hops = live.connections.len(), "hop added");
            Ok(())
        } else {
            Err(silent(pick.node))
        }
    }

    /// Brings a lost tunnel up again on the same sessions, trying for a while.
    /// Only the entry may be reached meanwhile: what was on its way through
    /// the tunnel waits rather than leaving this device directly.
    async fn bring_back(
        &mut self,
        live: &mut Live,
        settings: &Settings,
        guard: &GuardPolicy,
    ) -> Result<Reached, DaemonError> {
        let began = tokio::time::Instant::now();
        let guard = guard.tunnel_only();
        loop {
            let reached = self.bring_up(live, usize::MAX, settings, &guard).await?;
            if matches!(reached, Reached::Yes) || began.elapsed() >= HOLD_ON_FOR {
                return Ok(reached);
            }
            tokio::time::sleep(BACKOFF[0]).await;
        }
    }

    /// Finds a way to reach the entry, of the `some` likeliest, and brings up
    /// the tunnel on it, with the hops after it; the guard holds if there is
    /// none. No session pings until there is.
    async fn bring_up(
        &mut self,
        live: &mut Live,
        some: usize,
        settings: &Settings,
        guard: &GuardPolicy,
    ) -> Result<Reached, DaemonError> {
        live.pause_pings();
        let began = tokio::time::Instant::now();
        let mut candidates = live.offer.plans(live.node, settings.transport, self.worked);
        self.blocked.last(&mut candidates);
        let mut reached = Reached::No;
        if candidates.len() > some {
            candidates.truncate(some);
            reached = Reached::OutOfTime;
        }
        let entry = live.connections.first().map_or(0, |c| c.node().0);
        match self.trial(entry, &candidates, guard).await? {
            Some(Trial::Carries(way)) => candidates = vec![candidates.swap_remove(way)],
            Some(Trial::Nothing { .. }) => {
                for way in &candidates {
                    self.blocked.add(way);
                }
                self.daemon.hold(guard).await?;
                return Ok(reached);
            }
            None => {}
        }
        let ways = candidates.len();
        for (way, candidate) in (1..).zip(candidates) {
            if began.elapsed() >= TRY_WAYS_FOR {
                reached = Reached::OutOfTime;
                break;
            }
            self.step(if ways == 1 {
                live.checking()
            } else {
                Step::Trying {
                    node: entry,
                    way,
                    ways,
                }
            });
            let Candidate { cover, plan } = &candidate;
            let whole = live.device_plan(plan.clone(), &self.reach, settings);
            match self.daemon.connect(&whole, &guard.tunnel_only()).await {
                Ok(_) => {}
                Err(DaemonError::Refused { message, .. }) => {
                    tracing::warn!("the daemon refused a plan: {message}");
                    continue;
                }
                Err(e) => return Err(e),
            }
            let transport = Kind::from(&plan.transport);
            if self
                .carries(&[live.exit_control_plane()], &settings.resolver)
                .await
            {
                tracing::info!(nodes = ?live.nodes(), ?transport, cover, "carries traffic");
                self.worked = Some(transport);
                self.blocked.clear(&candidate);
                live.entry = Some((plan.clone(), cover.clone()));
                live.resume_pings();
                return Ok(Reached::Yes);
            }
            self.blocked.add(&candidate);
            tracing::info!(?transport, cover, "no traffic through this way; next");
        }
        self.daemon.hold(guard).await?;
        Ok(reached)
    }

    /// Which of `ways` to `node` carries traffic, found without the tunnel. `None` if
    /// that cannot be told, and they have to be tried in it, one by one.
    async fn trial(
        &mut self,
        node: u64,
        ways: &[Candidate],
        guard: &GuardPolicy,
    ) -> Result<Option<Trial>, DaemonError> {
        let (Some(load), true) = (self.load.clone(), ways.len() > 1) else {
            return Ok(None);
        };
        let nodes = ways.iter().map(|way| way.plan.node);
        self.daemon.hold(&guard.admitting(nodes)).await?;
        let began = tokio::time::Instant::now();
        let next = |way| {
            self.step(Step::Trying {
                node,
                way: way + 1,
                ways: ways.len(),
            });
        };
        let found = match trial::hold(&self.runner, &load, ways, next).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!("cannot try the ways together: {e}");
                return Ok(None);
            }
        };
        let took = began.elapsed().as_millis();
        tracing::info!(?found, ways = ways.len(), took, "ways tried");
        // Not a word from any: the node's fault, or the RPC node's. Where the
        // guard admits the RPC node, it is asked directly. Where it does not,
        // a tunnel was lost, and the RPC node answered through it before.
        if found == (Trial::Nothing { heard: false })
            && !guard.allowed.is_empty()
            && load.ask_twice(None).await == load::Outcome::Silent
        {
            tracing::warn!("the RPC node does not answer directly either");
            return Ok(None);
        }
        Ok(Some(found))
    }

    /// Tells the UI the chain is up.
    fn announce(&self, live: &Live) {
        let Some((plan, cover)) = &live.entry else {
            return;
        };
        self.shared
            .send_replace(Some(live.plan(plan.clone(), &self.reach)));
        self.set(State::Connected {
            nodes: live.nodes().iter().map(|n| n.0).collect(),
            transport: Kind::from(&plan.transport),
            cover: cover.clone(),
            notice: self.notice,
        });
    }

    /// Watches a live session until it ends, the tunnel is lost for good,
    /// or a command arrives.
    async fn keep(
        &mut self,
        live: &mut Live,
        settings: &Settings,
        guard: &GuardPolicy,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Exit {
        let mut poll = tokio::time::interval(POLL_EVERY);
        let mut check = tokio::time::interval(CHECK_EVERY);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        check.reset(); // just verified
        let mut failed_checks = 0;
        let mut doubt = Doubt::new(*self.traffic.borrow());

        loop {
            let mut frozen = false;
            let lost = tokio::select! {
                command = commands.recv() => return Exit::Command(command),
                event = next_event(&mut live.connections) => match event {
                    Some(Event::Ended(EndReason::ClosedByNetwork(reason))) => return Exit::Closed(reason),
                    Some(Event::Ended(EndReason::Unacknowledged { control_plane })) => {
                        return Exit::Unacknowledged(control_plane);
                    }
                    None | Some(Event::Ended(_)) => return Exit::Lost("a session ended".into()),
                    Some(Event::PingFailed { in_a_row, .. }) if in_a_row >= PINGS_TO_CHECK => {
                        (!self.answers(&[live.exit_control_plane()]).await)
                            .then(|| "pings stopped getting through".to_owned())
                    }
                    Some(event) => {
                        tracing::debug!(?event);
                        None
                    }
                },
                _ = poll.tick() => match self.daemon.status().await {
                    Ok(status) if status.state == ipc::State::Up => {
                        self.count(status.traffic);
                        None
                    }
                    Ok(status) => Some(status.xray_exit.unwrap_or_else(|| "the tunnel stopped".into())),
                    Err(e) => return Exit::Daemon(e),
                },
                _ = check.tick() => {
                    if self.answers(&[live.exit_control_plane()]).await {
                        failed_checks = 0;
                        frozen = self.frozen(&mut doubt).await;
                        frozen.then(|| "connections through the tunnel freeze".to_owned())
                    } else {
                        failed_checks += 1;
                        (failed_checks >= CHECKS_TO_LOSE)
                            .then(|| "no traffic gets through the tunnel".to_owned())
                    }
                }
            };
            let Some(reason) = lost else { continue };

            // The session may be fine and only this way blocked: try the
            // others before giving the session up.
            tracing::warn!("{reason}; trying the session's other ways");
            self.hold_for(Problem::new(problem::Kind::Lost, reason.clone()));
            match self.bring_back(live, settings, guard).await {
                Ok(Reached::Yes) => {
                    self.announce(live);
                    failed_checks = 0;
                    check.reset();
                    doubt = Doubt::new(*self.traffic.borrow());
                }
                Ok(Reached::No | Reached::OutOfTime) => {
                    // A network that merely went away is no fault of the
                    // node; one that freezes its connections will again.
                    if frozen {
                        self.failed(&live.nodes());
                    }
                    return Exit::Lost(reason);
                }
                Err(e) => return Exit::Daemon(e),
            }
        }
    }

    /// Brings up a chain another device shared and keeps it until a command
    /// ends it or it stops carrying traffic; returns that command, or the
    /// next one once it has stopped. Nothing is retried: the sessions are
    /// the sharer's, and only the sharer can open new ones.
    async fn join(
        &mut self,
        mut plan: TunnelPlan,
        settings: &Settings,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Option<Command> {
        let guard = self.reach.guard(settings.allow_lan);
        self.notice = None;
        self.set(State::Connecting {
            step: Step::Preparing,
        });
        plan.resolver.clone_from(&settings.resolver);
        plan.lan_proxy.clone_from(&settings.lan_proxy);
        if let Err(e) = self.daemon.connect(&plan, &guard.tunnel_only()).await {
            self.off(State::Failed {
                problem: Problem::of_daemon(&e),
            })
            .await;
            return commands.recv().await;
        }
        self.step(Step::Checking { hop: 1, hops: 1 });
        let cps = self.reach.stars();
        if !self.carries(&cps, &settings.resolver).await {
            return self
                .shared_ended("the shared connection carries no traffic", commands)
                .await;
        }
        tracing::info!(hops = 1 + plan.onward.len(), "joined a shared connection");
        let connected = State::Connected {
            nodes: Vec::new(),
            transport: Kind::from(&plan.transport),
            cover: plan.reality.server_name.clone(),
            notice: None,
        };
        self.set(connected);
        // Not this device's sessions: nothing to share on.
        self.shared.send_replace(None);

        let mut poll = tokio::time::interval(POLL_EVERY);
        let mut check = tokio::time::interval(CHECK_EVERY);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        check.reset();
        let mut failed_checks = 0;
        let mut doubt = Doubt::new(*self.traffic.borrow());
        let lost = loop {
            tokio::select! {
                command = commands.recv() => {
                    if matches!(command, Some(Command::Disconnect) | None) {
                        self.off(State::Disconnected).await;
                    }
                    return command;
                }
                _ = poll.tick() => match self.daemon.status().await {
                    Ok(status) if status.state == ipc::State::Up => self.count(status.traffic),
                    Ok(status) => break status.xray_exit.unwrap_or_else(|| "the tunnel stopped".into()),
                    Err(e) => {
                        self.off(State::Failed { problem: Problem::of_daemon(&e) }).await;
                        return commands.recv().await;
                    }
                },
                _ = check.tick() => {
                    if self.answers(&cps).await {
                        failed_checks = 0;
                        if self.frozen(&mut doubt).await {
                            break "connections through it freeze".to_owned();
                        }
                    } else {
                        failed_checks += 1;
                        if failed_checks >= CHECKS_TO_LOSE {
                            break "no traffic gets through the shared connection".to_owned();
                        }
                    }
                }
            }
        };
        self.shared_ended(&lost, commands).await
    }

    /// Stops a shared connection that no longer carries traffic, removing
    /// the guard, and waits for the next command.
    async fn shared_ended(
        &mut self,
        why: &str,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Option<Command> {
        tracing::warn!("the shared connection ended: {why}");
        self.off(State::Failed {
            problem: Problem::new(problem::Kind::SharedEnded, why),
        })
        .await;
        commands.recv().await
    }

    /// How many slots the subscription has: how many sessions it can hold at
    /// once. Without an answer, as many as a route can have, and the Control
    /// Planes decide.
    async fn slots(&self) -> usize {
        self.singula
            .slots(&*self.wallet)
            .await
            .unwrap_or(usize::MAX)
    }

    fn clock(&self) -> Clock {
        self.singula.chain().deployment().clock
    }

    /// Whether the tunnel that has just come up carries traffic: one of `cps`
    /// answers through it, and a load gets through.
    async fn carries(&self, cps: &[StarId], resolver: &Resolver) -> bool {
        let (answered, crossed) = tokio::join!(self.answers(cps), self.crosses(resolver));
        // A connection to a Control Plane opened before the tunnel came up
        // dies when the routes move under it; the second attempt opens a
        // fresh one.
        crossed && (answered || self.answers(cps).await)
    }

    /// Whether one of `cps` says through the tunnel that it is healthy. Of a
    /// shared chain, which one serves the last hop is not known: a few are
    /// asked.
    async fn answers(&self, cps: &[StarId]) -> bool {
        let mut asked = JoinSet::new();
        for &cp in cps.iter().take(ASKED_AT_ONCE) {
            let singula = self.singula.clone();
            asked.spawn(async move {
                let Ok(client) = singula.control_plane(cp).await else {
                    return false;
                };
                let answer = tokio::time::timeout(VERIFY_TIMEOUT, client.health()).await;
                matches!(answer, Ok(Ok(h)) if h.healthy)
            });
        }
        while let Some(answer) = asked.join_next().await {
            if matches!(answer, Ok(true)) {
                return true;
            }
        }
        false
    }

    /// Whether a new connection through the tunnel carries a load. When the
    /// RPC node sends none, that may be its own fault: the tunnel then passes
    /// if anyone else, the DNS resolver, answers over a new connection.
    async fn crosses(&self, resolver: &Resolver) -> bool {
        let Some(load) = &self.load else { return true };
        match load.ask_twice(None).await {
            load::Outcome::Through => true,
            load::Outcome::Frozen => false,
            load::Outcome::Short => {
                tracing::warn!("the RPC node sent too little to try the tunnel with");
                true
            }
            load::Outcome::Silent => {
                let answered = Names::new(resolver).answers(load.host()).await;
                tracing::warn!(resolver = answered, "no answer from the RPC node");
                answered
            }
        }
    }

    /// Whether the tunnel, up for a while, has begun to freeze connections.
    /// Asked only when `doubt` calls for it.
    async fn frozen(&self, doubt: &mut Doubt) -> bool {
        let due = doubt.due(*self.traffic.borrow(), tokio::time::Instant::now());
        let (true, Some(load)) = (due, &self.load) else {
            return false;
        };
        load.ask_twice(None).await == load::Outcome::Frozen
    }

    fn count(&self, traffic: ipc::Traffic) {
        self.traffic.send_replace(Traffic {
            up: traffic.up,
            down: traffic.down,
        });
    }

    /// Removes the guard and the tunnel, and says why.
    async fn off(&mut self, state: State) {
        if let Err(e) = self.daemon.disconnect().await {
            tracing::warn!("disconnecting: {e}");
        }
        self.set(state);
    }

    /// Says that the guard holds because of `problem`.
    fn hold_for(&self, problem: Problem) {
        self.set(State::Holding {
            problem,
            step: None,
        });
    }

    /// Says what the connection under way is waiting for.
    fn step(&self, step: Step) {
        self.state
            .send_if_modified(|current| advance(current, step));
    }

    /// Sets the state; while `Disconnecting`, only to where the disconnect
    /// ends.
    fn set(&self, state: State) {
        if !matches!(state, State::Connected { .. }) {
            self.shared.send_replace(None);
        }
        self.state
            .send_if_modified(|current| replace(current, state));
    }
}

/// When a running tunnel is worth asking for a load again: much was sent
/// since the last check and little came back, and the last load was a while
/// ago.
struct Doubt {
    /// The traffic at the last check.
    seen: Traffic,
    next: tokio::time::Instant,
    again: Duration,
}

impl Doubt {
    /// For a tunnel a load has just got through.
    fn new(seen: Traffic) -> Self {
        Self {
            seen,
            next: tokio::time::Instant::now() + LOAD_AGAIN,
            again: LOAD_AGAIN,
        }
    }

    /// Whether to ask at `now`, with `traffic` so far. The next time is then
    /// later: it is told only of loads that got through, since the tunnel
    /// does not outlive one that did not.
    fn due(&mut self, traffic: Traffic, now: tokio::time::Instant) -> bool {
        let sent = traffic.up.saturating_sub(self.seen.up);
        let received = traffic.down.saturating_sub(self.seen.down);
        self.seen = traffic;
        let due = now >= self.next && sent >= SENT_TO_DOUBT && received < RECEIVED_TO_TRUST;
        if due {
            self.again = (self.again * 2).min(LOAD_AGAIN_MOST);
            self.next = now + self.again;
        }
        due
    }
}

/// Moves `current` to `next` if that is a move the states make; whether it
/// changed. `Disconnecting` comes only from a live state, and leads only to
/// where a disconnect ends.
fn replace(current: &mut State, next: State) -> bool {
    let allowed = match (&*current, &next) {
        (_, State::Disconnecting) => matches!(
            current,
            State::Connecting { .. } | State::Connected { .. } | State::Holding { .. }
        ),
        (State::Disconnecting, next) => {
            matches!(next, State::Disconnected | State::Failed { .. })
        }
        _ => true,
    };
    if !allowed || *current == next {
        return false;
    }
    *current = next;
    true
}

/// Notes `step` in `state`, if a connection is under way in it; whether it
/// changed.
fn advance(state: &mut State, step: Step) -> bool {
    match state {
        State::Connecting { step: current } if *current != step => *current = step,
        State::Holding { step: current, .. } if *current != Some(step) => *current = Some(step),
        _ => return false,
    }
    true
}

/// Whether an SDK error is worth retrying.
fn refusal(e: &ClientError, clock: &Clock) -> Refusal {
    let problem = Problem::of_client(e, clock);
    match e {
        ClientError::NotRegistered
        | ClientError::NoFreeSlot
        | ClientError::Wallet(_)
        | ClientError::Store(_) => Refusal::Lasting(problem),
        // The node, or a Control Plane relaying for it, does not answer as
        // the protocol requires; another node may.
        ClientError::NodeAnswer { node, .. } => Refusal::Transient {
            problem,
            avoid: Some(*node),
        },
        _ => Refusal::Transient {
            problem,
            avoid: None,
        },
    }
}

/// [`refusal`] for a session asked of Control Plane `cp`, which is avoided
/// next time if it admits no new sessions: it closes admission while its
/// own settlement is behind, and another Control Plane's node will do.
fn refusal_at(e: &ClientError, clock: &Clock, cp: StarId) -> Refusal {
    match e {
        ClientError::NotAdmitting => Refusal::Transient {
            problem: Problem::of_client(e, clock),
            avoid: Some(cp),
        },
        _ => refusal(e, clock),
    }
}

/// The node gave no address this device can reach it at. A name is none: to
/// look it up here would tell the local network which node comes next.
fn no_address(node: StarId) -> Refusal {
    Refusal::Transient {
        problem: Problem::new(problem::Kind::Node, "the node gave no IPv4 address"),
        avoid: Some(node),
    }
}

/// Nothing got through the node.
fn silent(node: StarId) -> Refusal {
    Refusal::Transient {
        problem: Problem::new(problem::Kind::Node, "the node does not carry traffic"),
        avoid: Some(node),
    }
}

/// The next event of any of `connections`.
async fn next_event(connections: &mut [Connection]) -> Option<Event> {
    std::future::poll_fn(|cx| {
        for connection in connections.iter_mut() {
            // Receiving is cancel-safe: an event not yet taken stays queued.
            let next = std::pin::pin!(connection.next_event());
            if let Poll::Ready(event) = next.poll(cx) {
                return Poll::Ready(event);
            }
        }
        Poll::Pending
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach::{ControlPlaneReach, Resolved};

    fn reach(cps: &[(u64, &[u8])]) -> Reach {
        Reach {
            rpc: Resolved::default(),
            control_planes: cps
                .iter()
                .map(|(star, last)| ControlPlaneReach {
                    star: StarId(*star),
                    host: String::new(),
                    at: Resolved {
                        addresses: last
                            .iter()
                            .map(|&l| Ipv4Addr::new(203, 0, 113, l))
                            .collect(),
                        port: 443,
                    },
                    front_key: None,
                })
                .collect(),
        }
    }

    fn exits(cps: &[u64], reach: &Reach) -> Vec<(u8, u8)> {
        let cps: Vec<StarId> = cps.iter().copied().map(StarId).collect();
        early_exits(&cps, reach)
            .iter()
            .map(|e| (e.hop, e.address.octets()[3]))
            .collect()
    }

    #[test]
    fn a_disconnect_shows_at_once_and_is_not_undone_by_an_attempt_ending() {
        let holding = || State::Holding {
            problem: Problem::new(problem::Kind::Offline, "x"),
            step: None,
        };
        let connecting = State::Connecting {
            step: Step::Preparing,
        };
        let mut state = holding();
        assert!(advance(&mut state, Step::Choosing));
        assert!(!advance(&mut state, Step::Choosing), "said already");
        assert!(replace(&mut state, State::Disconnecting));
        // The attempt under way ends, in success or not: still disconnecting.
        assert!(!replace(&mut state, connecting));
        assert!(!advance(&mut state, Step::Choosing));
        assert!(!replace(&mut state, holding()));
        assert_eq!(state, State::Disconnecting);
        assert!(replace(&mut state, State::Disconnected));

        // Nothing to disconnect: the state stays as it is.
        assert!(!replace(&mut state, State::Disconnecting));
        assert_eq!(state, State::Disconnected);
        let mut failed = State::Failed {
            problem: Problem::new(problem::Kind::Offline, "x"),
        };
        assert!(!replace(&mut failed, State::Disconnecting));
    }

    #[tokio::test(start_paused = true)]
    async fn a_load_is_asked_for_only_when_much_is_sent_and_little_comes_back() {
        const KB: u64 = 1 << 10;
        let start = tokio::time::Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let mut traffic = Traffic { up: 0, down: 0 };
        let mut doubt = Doubt::new(traffic);
        let mut then = |up: u64, down: u64, minutes: u64| {
            traffic.up += up;
            traffic.down += down;
            doubt.due(traffic, at(minutes))
        };
        assert!(!then(50 * KB, 90 * KB, 1), "a load has just got through");
        assert!(!then(KB, KB, 3), "nobody uses the device");
        assert!(!then(50 * KB, 5000 * KB, 4), "traffic flows");
        assert!(then(50 * KB, 90 * KB, 5));
        assert!(!then(50 * KB, 90 * KB, 8), "it got through: later");
        assert!(then(50 * KB, 90 * KB, 9));
    }

    #[test]
    fn each_control_plane_is_reached_from_its_own_hop() {
        let reach = reach(&[(1, &[1, 2]), (2, &[3]), (3, &[4])]);
        assert_eq!(exits(&[1, 2, 3], &reach), [(0, 1), (0, 2), (1, 3)]);
        assert!(
            exits(&[3], &reach).is_empty(),
            "one hop leaves at its only hop"
        );
    }

    #[test]
    fn a_control_plane_serving_a_later_hop_is_reached_from_that_one() {
        let reach = reach(&[(1, &[1]), (2, &[2])]);
        assert_eq!(exits(&[1, 2, 1], &reach), [(1, 2)]);
    }
}
