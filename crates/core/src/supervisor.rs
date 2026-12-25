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
//! Plane is asked for its health through the tunnel. That answer has crossed
//! the node, so the tunnel works end to end; and while connected, it is asked
//! again every so often, since a node can stop forwarding without closing
//! anything.

use std::collections::HashSet;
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
use tokio::time::MissedTickBehavior;
use wanderer_tunnel::ipc;
use wanderer_tunnel::plan::MAX_ALLOWED_ENDPOINTS;
use wanderer_tunnel::{EarlyExit, GuardPolicy, Hop, LanProxy, Resolver, TunnelPlan};

use crate::daemon::DaemonError;
use crate::engine::Engine;
use crate::names::{self, Names};
use crate::problem::{self, Notice, Problem};
use crate::reach::Reach;
use crate::route::{self, Owners, Pick, Wanted};
use crate::share;
use crate::transport::{Blocked, Candidate, Choice, Kind, Offer};

/// How long the Control Plane has to answer through a new tunnel.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(8);
/// How often the daemon is asked whether Xray still runs, and for traffic.
const POLL_EVERY: Duration = Duration::from_secs(2);
/// How often a running tunnel is checked end to end.
const CHECK_EVERY: Duration = Duration::from_secs(20);
/// Failed end-to-end checks in a row that count as a lost tunnel.
const CHECKS_TO_LOSE: u32 = 2;
/// Failed pings in a row that call for an end-to-end check now.
const PINGS_TO_CHECK: u32 = 2;
/// How long the ways to a node are tried on one session: the network closes
/// it a minute after its last ping, and none is sent meanwhile.
const TRY_WAYS_FOR: Duration = Duration::from_secs(50);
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
    Connecting,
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
/// disconnects then.
pub fn spawn<S, W, E>(
    singula: Singula<HttpRpc, S>,
    wallet: Arc<W>,
    reach: Reach,
    daemon: E,
) -> Handle
where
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

struct Supervisor<S, W, E> {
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
    /// The hops after the entry.
    onward: Vec<Hop>,
    /// The way to the entry that carried traffic last, without the hops
    /// after it, and its cover.
    entry: Option<(TunnelPlan, String)>,
}

impl Live {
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
    /// None did in the time the session has without a ping; some are left.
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

impl<S: Store + 'static, W: Wallet + 'static, E: Engine> Supervisor<S, W, E> {
    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut next = commands.recv().await;
        while let Some(command) = next.take() {
            next = match command {
                Command::Connect(settings) => self.session(settings, &mut commands).await,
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
        self.set(State::Connecting);

        if let Err(problem) = self.prepare(&guard).await {
            self.off(State::Failed { problem }).await;
            return commands.recv().await;
        }

        let mut avoid = HashSet::new();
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
                            self.set(State::Holding {
                                problem: Problem::new(problem::Kind::Lost, reason),
                            });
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
                    self.set(State::Holding { problem });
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
                    self.set(State::Holding { problem });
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
    fn ended(&mut self, ended: &Exit, avoid: &mut HashSet<StarId>) {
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
                avoid.insert(*cp);
                Problem::new(
                    problem::Kind::Rerouting,
                    format!("Control Plane {cp} stopped acknowledging"),
                )
            }
            _ => return,
        };
        self.set(State::Holding { problem });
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
        if matches!(command, Some(Command::Disconnect) | None) {
            live.end_onward(true).await;
            live.pause_pings();
            self.off(State::Disconnected).await;
            self.end_entry(live);
        } else {
            self.give_up(live, true, guard).await;
        }
    }

    /// Chooses the route and opens it. Choosing asks the Control Planes for
    /// nothing yet, so a command that arrives meanwhile cuts it short and
    /// comes back as `Err`.
    async fn attempt(
        &mut self,
        settings: &Settings,
        guard: &GuardPolicy,
        avoid: &HashSet<StarId>,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Result<Result<Live, Refusal>, Box<Option<Command>>> {
        let route = tokio::select! {
            command = commands.recv() => return Err(Box::new(command)),
            route = self.route(settings, avoid) => route,
        };
        Ok(match route {
            Ok(route) => self.open(route, settings, guard).await,
            Err(refused) => Err(refused),
        })
    }

    /// Opens the route's sessions and brings up a tunnel that carries
    /// their traffic.
    async fn open(
        &mut self,
        route: Vec<Pick>,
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
        let address = match tunnel.address.parse::<Ipv4Addr>() {
            Ok(ip) => Some(ip),
            Err(_) => self.resolve_node(&tunnel.address, settings, guard).await,
        };
        let Some(address) = address else {
            self.ends.tell(connection);
            return Err(unresolved(node));
        };
        let mut live = Live {
            offer: Offer::from(tunnel),
            connections: vec![connection],
            node: address,
            onward: Vec::new(),
            entry: None,
        };
        match self.bring_up(&mut live, settings, guard).await {
            Ok(Reached::Yes) => {}
            Ok(Reached::No) => {
                self.end_entry(live);
                return Err(silent(node));
            }
            // The node may be fine: the ways left are tried first next time.
            Ok(Reached::OutOfTime) => {
                self.end_entry(live);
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

    /// The address of a node published by the name `host`, asked beside the
    /// tunnel, which is not up yet: over DNS-over-HTTPS, with the guard
    /// letting out its resolver for just this query, or else by the daemon,
    /// whose own plain queries pass the guard.
    async fn resolve_node(
        &mut self,
        host: &str,
        settings: &Settings,
        guard: &GuardPolicy,
    ) -> Option<Ipv4Addr> {
        let names = Names::new(&settings.resolver);
        let mut with_resolver = guard.clone();
        with_resolver.allowed.truncate(MAX_ALLOWED_ENDPOINTS - 1);
        with_resolver.allowed.push(names.endpoint());
        let mut answered = None;
        if self.daemon.hold(&with_resolver).await.is_ok() {
            answered = names.over_https(host).await;
        }
        if let Err(e) = self.daemon.hold(guard).await {
            tracing::warn!("holding: {e}");
        }
        let addresses = match answered {
            Some(answered) => answered.map_err(|e| e.to_string()),
            None => self.daemon.resolve(host).await.map_err(|e| e.to_string()),
        };
        addresses
            .inspect_err(|e| tracing::warn!(host, "{e}"))
            .ok()?
            .first()
            .copied()
    }

    /// The nodes for the route the person asked for.
    ///
    /// Every hop is placed here, a single one too: a session on a right
    /// opens only at the Control Plane its node is connected to, so the node
    /// and its Control Plane are chosen together, from every Control Plane's
    /// list. Asking one Control Plane for a country fails whenever the
    /// country's nodes are connected to another.
    async fn route(
        &self,
        settings: &Settings,
        avoid: &HashSet<StarId>,
    ) -> Result<Vec<Pick>, Refusal> {
        // Each hop holds one of the subscription's slots.
        if settings.route.len() > self.slots().await {
            return Err(Refusal::Lasting(Problem::new(
                problem::Kind::NoFreeSlot,
                "the route has more hops than the subscription has slots",
            )));
        }
        let offered = route::survey(&self.singula, &self.owners, &self.reach.stars()).await;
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
        route::choose(&wanted, &offered, avoid).map_err(|gap| Refusal::Lasting(Problem::route(gap)))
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
        let address = match tunnel.address.parse::<Ipv4Addr>() {
            Ok(ip) => Some(ip),
            // The tunnel is up, so the system resolver asks through it.
            // The daemon's resolver would ask beside the tunnel, in the
            // clear, and name the hop to the local network.
            Err(_) => resolve_through_tunnel(&tunnel.address).await,
        };
        let Some(hop) = address.and_then(|ip| Offer::from(tunnel).hop(ip)) else {
            connection.close_within(HOP_END_TIMEOUT).await;
            return Err(unresolved(pick.node));
        };
        live.onward.push(hop);
        live.connections.push(connection);

        let Some((entry, _)) = live.entry.clone() else {
            return Err(silent(pick.node));
        };
        let plan = live.device_plan(entry, &self.reach, settings);
        if let Err(e) = self.daemon.connect(&plan, &guard.tunnel_only()).await {
            return Err(Refusal::Lasting(Problem::of_daemon(&e)));
        }
        if self.verify(live.exit_control_plane()).await {
            tracing::info!(node = %pick.node, hops = live.connections.len(), "hop added");
            Ok(())
        } else {
            Err(silent(pick.node))
        }
    }

    /// Tries every way to reach the entry, with the hops after it, until one
    /// carries traffic, or the session has no time left; the guard holds if
    /// none does. No session pings until one does.
    async fn bring_up(
        &mut self,
        live: &mut Live,
        settings: &Settings,
        guard: &GuardPolicy,
    ) -> Result<Reached, DaemonError> {
        live.pause_pings();
        let began = tokio::time::Instant::now();
        let mut candidates = live.offer.plans(live.node, settings.transport, self.worked);
        self.blocked.last(&mut candidates);
        let mut reached = Reached::No;
        for candidate in candidates {
            if began.elapsed() >= TRY_WAYS_FOR {
                reached = Reached::OutOfTime;
                break;
            }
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
            if self.verify(live.exit_control_plane()).await {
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

        loop {
            let lost = tokio::select! {
                command = commands.recv() => return Exit::Command(command),
                event = next_event(&mut live.connections) => match event {
                    Some(Event::Ended(EndReason::ClosedByNetwork(reason))) => return Exit::Closed(reason),
                    Some(Event::Ended(EndReason::Unacknowledged { control_plane })) => {
                        return Exit::Unacknowledged(control_plane);
                    }
                    None | Some(Event::Ended(_)) => return Exit::Lost("a session ended".into()),
                    Some(Event::PingFailed { in_a_row, .. }) if in_a_row >= PINGS_TO_CHECK => {
                        (!self.verify(live.exit_control_plane()).await)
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
                    if self.verify(live.exit_control_plane()).await {
                        failed_checks = 0;
                        None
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
            self.set(State::Holding {
                problem: Problem::new(problem::Kind::Lost, reason.clone()),
            });
            match self.bring_up(live, settings, guard).await {
                Ok(Reached::Yes) => {
                    self.announce(live);
                    failed_checks = 0;
                    check.reset();
                }
                Ok(Reached::No | Reached::OutOfTime) => return Exit::Lost(reason),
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
        self.set(State::Connecting);
        plan.resolver.clone_from(&settings.resolver);
        plan.lan_proxy.clone_from(&settings.lan_proxy);
        if let Err(e) = self.daemon.connect(&plan, &guard.tunnel_only()).await {
            self.off(State::Failed {
                problem: Problem::of_daemon(&e),
            })
            .await;
            return commands.recv().await;
        }
        if !self.verify_any().await {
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
                    if self.verify_any().await {
                        failed_checks = 0;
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

    /// Whether any Control Plane answers through the tunnel: the chain is
    /// someone else's, so which one serves its last hop is not known here.
    async fn verify_any(&self) -> bool {
        for cp in self.reach.stars().into_iter().take(3) {
            if self.verify(cp).await {
                return true;
            }
        }
        false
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

    /// Whether the Control Plane answers through the tunnel.
    fn clock(&self) -> Clock {
        self.singula.chain().deployment().clock
    }

    async fn verify(&self, cp: StarId) -> bool {
        let Ok(client) = self.singula.control_plane(cp).await else {
            return false;
        };
        // A connection to it opened before the tunnel came up dies when the
        // routes move under it; the second attempt opens a fresh one.
        for _ in 0..2 {
            let answer = tokio::time::timeout(VERIFY_TIMEOUT, client.health()).await;
            if matches!(answer, Ok(Ok(h)) if h.healthy) {
                return true;
            }
        }
        false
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

/// Moves `current` to `next` if that is a move the states make; whether it
/// changed. `Disconnecting` comes only from a live state, and leads only to
/// where a disconnect ends.
fn replace(current: &mut State, next: State) -> bool {
    let allowed = match (&*current, &next) {
        (_, State::Disconnecting) => matches!(
            current,
            State::Connecting | State::Connected { .. } | State::Holding { .. }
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

/// The node's address did not resolve.
fn unresolved(node: StarId) -> Refusal {
    Refusal::Transient {
        problem: Problem::new(problem::Kind::Node, "the node's address does not resolve"),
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

/// `host`'s first IPv4 address, by the system's resolver.
async fn resolve_through_tunnel(host: &str) -> Option<Ipv4Addr> {
    let addresses = tokio::time::timeout(VERIFY_TIMEOUT, names::system(host))
        .await
        .ok()?
        .ok()?;
    addresses.first().copied()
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
        };
        let mut state = holding();
        assert!(replace(&mut state, State::Disconnecting));
        // The attempt under way ends, in success or not: still disconnecting.
        assert!(!replace(&mut state, State::Connecting));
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
