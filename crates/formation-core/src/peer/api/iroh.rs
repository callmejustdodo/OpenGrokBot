//! The peer server over iroh (TASK-046): the same router and [`ApiState`] as
//! the TCP server, served over the QUIC connections of an iroh endpoint, with
//! the caller identified by the key the handshake proved instead of a
//! Tailscale address. Built only with the `iroh` feature; formationd does not
//! run it yet.
//!
//! Each bidirectional stream is one HTTP/1.1 connection, served by hyper with
//! upgrades, so `WS /v1/events` works as on TCP. Every request carries the
//! caller's identity ([`whois_for`] of its key) in a request extension that
//! only this module creates; the routes read it in place of WhoIs. The
//! server's [`CallerIdentity`] refuses every address, so a request without it
//! can never be identified.
//!
//! | Rule | Checked | The caller sees |
//! | --- | --- | --- |
//! | The address proves it receives what is sent to it | each incoming connection, before any state | a stateless QUIC retry |
//! | At most `max_handshakes` handshakes and admissions in progress | each incoming connection, before spawning | a QUIC refusal |
//! | Handshake done within `handshake_timeout` | each incoming connection | the attempt dropped |
//! | ALPN `formation-peer/1` | TLS, when the endpoint comes from [`endpoint_builder`](crate::peer::iroh::endpoint_builder); then here | a failed handshake, else [`CloseCode::UnexpectedProtocol`] |
//! | The key is a member and not this Mac's own | once, before any stream: an in-memory set of the roster's identities, then the policy | [`CloseCode::NotMember`]; [`CloseCode::MembershipUnchecked`] when the check itself failed |
//! | At most `max_connections` in all, `max_connections_per_key` per key | once, after membership | [`CloseCode::TooManyConnections`], [`CloseCode::TooManyConnectionsForKey`] |
//! | No unidirectional streams | each admitted connection | none can be opened |
//! | At most `max_streams_per_connection` streams served at once | each connection | the next stream waits, unaccepted, until one ends |
//! | Still a member | before each stream, and on every roster change or recheck | [`CloseCode::NotMember`]; [`CloseCode::MembershipUnchecked`] when the check itself failed |
//! | Request head within `header_read_timeout` | each stream | the stream ends without an answer |
//! | Call answered within `request_timeout` | each call | `408`, and the stream ends |
//! | Member and policy checks of each call | the routes, as on TCP | `403` with the contract's error body |
//! | A key that is not a member is a guest only while this Mac serves joins, its team was created over iroh with this endpoint's key (the stored creator key), and an invitation is open (unused, and not expired by the system clock) | once, before any stream, after the member check | otherwise [`CloseCode::NotMember`], as for any stranger; [`CloseCode::MembershipUnchecked`] when the store could not be read |
//! | One guest connection per key | once, for a guest | [`CloseCode::TooManyConnectionsForKey`] |
//! | At most `max_guests` guests at once, apart from members' connections. When all are taken, the oldest guest with no request in flight is closed to make room | once, for a guest | the oldest: [`CloseCode::TooManyGuests`]; the newcomer: [`CloseCode::TooManyGuests`] only when every guest has a request in flight |
//! | A guest starts its first request within `guest_first_request` | each guest connection | [`CloseCode::GuestIdle`] |
//! | A guest reaches only `POST /v1/team/join` | each guest request: a router with that route alone, for the connection's whole life | `403 not_member` for any other path or method, even after its key becomes a member |
//! | A guest's streams are served one at a time, one request each. The handshake advertised 16 open streams; no more are granted after it | each guest stream | the next waits, unread; a second request on one stream is never read |
//! | At most `guest_requests` requests per guest connection | each guest connection | [`CloseCode::GuestRequestsUsed`] after the last; the next request is not served |
//! | A guest connection lasts at most `guest_timeout` | each guest connection | [`CloseCode::GuestTimeout`], whatever it is doing |
//! | A guest that joined, or got the same answer to a retry, connects again as a member | once its reply is written | [`CloseCode::Joined`] |
//!
//! Joining (TASK-047): with a join handler in [`IrohApiDeps`], a key the
//! member check refuses is admitted as a guest while this Mac's team was
//! created over iroh with this endpoint's key and has an open invitation,
//! read through the team repo at admission. formationd gives every Mac the
//! join handler (it answers `not_found` on a Mac that is not the creator's),
//! so the handler's presence does not limit guests; the creator key does: a
//! member's Mac holds the creator's key, a Mac with no team holds none, and a
//! team created on the tailnet or with an earlier key holds another. A guest's
//! streams are served by a router that has only `POST /v1/team/join`, so no
//! other handler can run for it whatever routes exist later; the handler gets
//! the guest's key from the same private extension as a member's. After a
//! join the server asks the hub to recheck membership, so the in-memory set
//! takes the new member in before it connects again. A member may still call
//! `POST /v1/team/join`, which is how a retry of a join that succeeded gets the
//! same answer. Without a join handler there are no guests, and the call
//! answers `not_found`.
//!
//! A guest has a request in flight from the moment its request head is read
//! until its answer is written; a guest still sending its head has none, so a
//! newcomer may take its slot. If `guest_timeout` closes a guest while its
//! join is in the handler, the join may still finish (formationd runs it on
//! the blocking pool), and the invitee's retry with the same link then comes
//! as a member and gets the same answer. Whether an invitation has expired is
//! judged by the system clock, not the team service's clock, so tests with a
//! fake clock cannot move it.
//!
//! The in-memory set holds the roster's (`tailscale_login`, `tailscale_node`)
//! pairs, so the member check of a stranger's completed handshake costs no
//! store read; the guest check after it does read the store. The set is
//! rebuilt when the hub reports a roster event or a recheck; a member added
//! without one is refused until the next. The policy stays the authority: a
//! key in the set is still authenticated. The set refuses a key on its own
//! only while it is current: when the roster could not be read, or the hub
//! has reported a change the set has not been rebuilt for yet, the policy
//! decides. A policy that fails, rather than answering `not_member`, gets the
//! key [`CloseCode::MembershipUnchecked`], which tells the caller to try
//! again rather than that it is out of the team.
//!
//! An events socket stops counting toward `max_streams_per_connection` once it
//! is upgraded (axum runs it in its own task); it still counts toward the QUIC
//! limit of [`MAX_STREAMS_PER_CONNECTION`] open streams. It ends on roster
//! changes and on shutdown as on TCP, and when its connection closes.
//!
//! [`IrohPeerApi::shutdown`] stops accepting, gives the calls in progress
//! `shutdown_grace`, aborts what is left, and closes every connection it
//! accepted with [`CloseCode::Shutdown`]; it returns in bounded time whatever
//! a caller does. Dropping it without `shutdown` closes those connections the
//! same way and aborts its tasks at once; the events sockets axum runs on its
//! own end when their connection closes. Nothing is logged;
//! [`IrohPeerApi::stats`] counts what used to go unseen.
//!
//! Still open:
//!
//! - A stranger can use up the limit of bad invitation codes for all callers
//!   while an invitation is open, so a real invitee is told to try again
//!   later: there is no limit by source address yet, and the limit per caller
//!   holds nobody back over iroh, where keys are free.
//! - The guest check reads the store on the runtime: the creator key for
//!   every stranger's completed handshake, and on a team this Mac created
//!   over iroh the team, the open invitation and the member as well.
//! - A stranger who knows this Mac's key can tell whether an invitation is
//!   open: it is let in as a guest then, and closed as not a member
//!   otherwise.
//! - A guest that sends a request head and then dribbles its body has a
//!   request in flight, so it cannot be replaced, and holds its slot until
//!   `request_timeout` or `guest_timeout`; `max_guests` such keys keep an
//!   invitee out for that long.
//! - The link is a bearer token, and the joiner's name and GitHub login are
//!   self-asserted: anyone who holds a link within its 24 hours can join from
//!   anywhere. Before iroh is the default this needs the creator's approval of
//!   each join, or a strong secret in the link; both change the contract.
//! - Whose relays and address lookup production uses; where the limits should
//!   come from (settings, or the team). The client side is
//!   `peer/client/iroh.rs` (TASK-052), which keeps its own list.
//! - Capping events sockets per member, and the WebSocket message size: both
//!   live in code shared with the TCP server, whose behaviour this step does
//!   not change.
//! - A response the caller never reads holds its stream's slot until the
//!   connection ends or the server stops.
//! - The key: the file's creation race (see [`peer::iroh`](crate::peer::iroh)),
//!   keeping it in the Keychain, and a way to rotate it.
//! - Logging refusals.
//! - Building the spike module under a feature of its own.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, Request, Response, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Extension, Json, Router};
use hyper::body::Incoming as IncomingBody;
use hyper::service::{Service as _, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use iroh::endpoint::{Connection, Incoming, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointId};
use tokio::io::Join;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};

use formation_proto::common::{ApiError, ErrorCode};
use formation_proto::peer::{PATH_TEAM_JOIN, PeerErrorBody, PeerJoin, PeerJoinAccepted};
use formation_proto::team::WhoIs;

use super::caller::{CallerIdentity, not_member};
use super::error::PeerError;
use super::routes::Identified;
use super::{
    ApiState, AskEndpoints, JoinEndpoint, PeerApiDeps, PeerEventHub, RequestEndpoints, routes,
};
use crate::peer::iroh::{ALPN, CloseCode, MAX_STREAMS_PER_CONNECTION, PeerKey, whois_for};
use crate::peer::outbox::{lock, now, stopped};
use crate::ports::{Policy, Result, TeamRepo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrohApiConfig {
    /// How often each events connection is pinged, as on TCP.
    pub heartbeat: Duration,
    /// Admitted connections at once, from all keys.
    pub max_connections: usize,
    /// Admitted connections at once from one key.
    pub max_connections_per_key: usize,
    /// Streams served at once on one connection.
    pub max_streams_per_connection: usize,
    /// Incoming connections in their handshake or admission at once; more are
    /// refused.
    pub max_handshakes: usize,
    /// How long a stream may take to send a request head.
    pub header_read_timeout: Duration,
    /// How long an incoming connection may take to finish its handshake.
    pub handshake_timeout: Duration,
    /// How long one call may take, its body included.
    pub request_timeout: Duration,
    /// How long `shutdown` lets calls in progress finish.
    pub shutdown_grace: Duration,
    /// Guest connections at once, from all keys (TASK-047).
    pub max_guests: usize,
    /// Requests one guest connection may make.
    pub guest_requests: usize,
    /// How long one guest connection may last, whatever it is doing.
    pub guest_timeout: Duration,
    /// How long a guest connection may take to start its first request.
    pub guest_first_request: Duration,
}

impl Default for IrohApiConfig {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(15),
            max_connections: 64,
            max_connections_per_key: 4,
            max_streams_per_connection: MAX_STREAMS_PER_CONNECTION as usize,
            max_handshakes: 64,
            header_read_timeout: Duration::from_secs(10),
            handshake_timeout: Duration::from_secs(3),
            request_timeout: Duration::from_secs(60),
            shutdown_grace: Duration::from_secs(5),
            max_guests: 4,
            guest_requests: 3,
            guest_timeout: Duration::from_secs(15),
            guest_first_request: Duration::from_secs(2),
        }
    }
}

impl IrohApiConfig {
    /// Every limit and every timeout must be above zero.
    fn check(&self) -> io::Result<()> {
        let limits = [
            ("max_connections", self.max_connections),
            ("max_connections_per_key", self.max_connections_per_key),
            (
                "max_streams_per_connection",
                self.max_streams_per_connection,
            ),
            ("max_handshakes", self.max_handshakes),
            ("max_guests", self.max_guests),
            ("guest_requests", self.guest_requests),
        ];
        let timeouts = [
            ("heartbeat", self.heartbeat),
            ("header_read_timeout", self.header_read_timeout),
            ("handshake_timeout", self.handshake_timeout),
            ("request_timeout", self.request_timeout),
            ("shutdown_grace", self.shutdown_grace),
            ("guest_timeout", self.guest_timeout),
            ("guest_first_request", self.guest_first_request),
        ];
        let zero = limits
            .iter()
            .find(|(_, limit)| *limit == 0)
            .map(|(name, _)| *name)
            .or_else(|| {
                timeouts
                    .iter()
                    .find(|(_, timeout)| timeout.is_zero())
                    .map(|(name, _)| *name)
            });
        match zero {
            Some(name) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("IrohApiConfig::{name} must be above zero"),
            )),
            None => Ok(()),
        }
    }
}

/// [`PeerApiDeps`] without `identity`, since over iroh the caller is the key
/// the handshake proved.
pub struct IrohApiDeps {
    pub policy: Arc<dyn Policy>,
    /// This Mac's member and the roster (`GET /v1/team`), and the creator key
    /// and open invitation that let a guest in.
    pub team: Arc<dyn TeamRepo + Send + Sync>,
    /// `POST /v1/team/join`. `None` answers `not_found` to members and admits
    /// no guest. formationd gives every Mac one; the stored creator key
    /// decides which Mac takes guests.
    pub join: Option<Arc<dyn JoinEndpoint>>,
    pub ask: Option<Arc<dyn AskEndpoints>>,
    pub requests: Option<Arc<dyn RequestEndpoints>>,
    pub hub: PeerEventHub,
}

/// Counts since the server started.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IrohApiStats {
    /// Stateless retries sent to addresses not yet validated.
    pub address_retries: u64,
    /// Refused before the handshake: every handshake slot was taken.
    pub refused_handshake_limit: u64,
    /// Handshakes that failed, timed out, or negotiated another ALPN.
    pub handshake_failures: u64,
    /// Refused before any stream: not a member, or this Mac's own member.
    pub refused_not_member: u64,
    /// Refused before any stream: the membership check itself failed.
    pub refused_unchecked: u64,
    /// Refused before any stream: over `max_connections` or
    /// `max_connections_per_key`.
    pub refused_over_limit: u64,
    pub connections_admitted: u64,
    /// Admitted connections closed because the caller stopped being a member.
    pub closed_not_member: u64,
    /// Admitted connections closed because checking the caller again failed.
    pub closed_unchecked: u64,
    /// Streams handed to the HTTP server.
    pub streams_served: u64,
    /// Streams ended because no request head came within
    /// `header_read_timeout`.
    pub header_timeouts: u64,
    /// Calls answered `408` after `request_timeout`.
    pub request_timeouts: u64,
    /// Keys that are not members, admitted as guests while an invitation was
    /// open.
    pub guests_admitted: u64,
    /// Guests refused: every guest slot held by a guest with a request in
    /// flight, or a second guest from one key.
    pub refused_guest_limit: u64,
    /// Guests closed to make room for a newcomer: the oldest guest with no
    /// request in flight, while every slot was taken.
    pub guests_replaced: u64,
    /// Guest connections closed after `guest_timeout`.
    pub guest_timeouts: u64,
    /// Guest connections closed for starting no request within
    /// `guest_first_request`.
    pub guests_idle: u64,
    /// Guests that joined the team.
    pub guests_joined: u64,
    /// Guest connections that ended, however; each gave its slot back.
    pub guests_ended: u64,
}

/// The caller of a request on this server: the identity of the key its
/// connection's handshake proved. Only this module creates one, and only as a
/// request extension, so a request cannot bring its own.
#[derive(Clone)]
pub(super) struct IrohCaller(WhoIs);

/// What a guest connection's join handler reports back: whether the guest
/// joined. Only this module creates one, as a request extension of a guest's
/// stream.
#[derive(Clone, Default)]
struct GuestSession(Arc<GuestState>);

#[derive(Default)]
struct GuestState {
    /// The guest joined, or got the same answer to a retry.
    joined: AtomicBool,
    /// A request head has arrived on the connection.
    started: AtomicBool,
    /// A request is being handled now; a guest that is busy is never replaced.
    busy: AtomicBool,
}

impl GuestSession {
    fn joined(&self) -> bool {
        self.0.joined.load(Ordering::SeqCst)
    }

    fn started(&self) -> bool {
        self.0.started.load(Ordering::SeqCst)
    }

    fn busy(&self) -> bool {
        self.0.busy.load(Ordering::SeqCst)
    }

    /// A request head arrived: the request runs until `done`.
    fn begin(&self) {
        self.0.started.store(true, Ordering::SeqCst);
        self.0.busy.store(true, Ordering::SeqCst);
    }

    fn done(&self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

impl IrohCaller {
    pub(super) fn whois(&self) -> &WhoIs {
        &self.0
    }
}

/// A running peer server over iroh.
pub struct IrohPeerApi {
    endpoint_id: EndpointId,
    hub: PeerEventHub,
    server: Arc<Server>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl IrohPeerApi {
    /// Starts accepting on `endpoint`. Call inside the tokio runtime.
    ///
    /// Build the endpoint with
    /// [`endpoint_builder`](crate::peer::iroh::endpoint_builder): the ALPN and
    /// the QUIC limits (streams, receive windows, no datagrams, idle timeout)
    /// come from there, and the server cannot check how its endpoint was
    /// built. It does refuse a connection that negotiated another ALPN and
    /// lets no unidirectional stream be opened on what it admits. The
    /// endpoint stays the caller's, to dial teammates with too: the server
    /// never closes it, and one server at a time should accept on it.
    ///
    /// Refuses a config with a zero limit or timeout (`InvalidInput`).
    pub fn serve(endpoint: Endpoint, config: IrohApiConfig, deps: IrohApiDeps) -> io::Result<Self> {
        config.check()?;
        let (stop, stopped) = watch::channel(false);
        let hub = deps.hub.clone();
        let state = api_state(deps, config.heartbeat, stopped.clone());
        let router = TowerToHyperService::new(routes::router(state.clone()));
        let guest_router = TowerToHyperService::new(guest_router(state.clone()));
        let server = Arc::new(Server {
            state,
            router,
            guest_router,
            identity: whois_for(PeerKey(endpoint.id())).node,
            config,
            counters: Counters::default(),
            handshakes: Arc::new(Semaphore::new(config.max_handshakes)),
            members: Mutex::new(None),
            admissions: Mutex::default(),
            stop: stopped,
        });
        // Subscribe before reading the roster, so no change is missed.
        let mut membership = hub.membership_changes();
        server.refresh_members(*membership.borrow_and_update());
        let endpoint_id = endpoint.id();
        let task = tokio::spawn(accept_connections(endpoint, server.clone(), membership));
        Ok(Self {
            endpoint_id,
            hub,
            server,
            stop,
            task,
        })
    }

    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint_id
    }

    pub fn hub(&self) -> &PeerEventHub {
        &self.hub
    }

    pub fn stats(&self) -> IrohApiStats {
        self.server.counters.snapshot()
    }

    /// Stops accepting, ends every events connection, gives the calls in
    /// progress `shutdown_grace`, aborts the rest, and closes the connections
    /// it accepted. The endpoint stays open.
    pub async fn shutdown(mut self) {
        self.stop.send_replace(true);
        let _ = (&mut self.task).await;
    }
}

impl Drop for IrohPeerApi {
    /// Without `shutdown`: closes the accepted connections, which ends the
    /// events sockets axum runs on its own, and aborts every task at once.
    /// After `shutdown` there is nothing left to do.
    fn drop(&mut self) {
        let admissions = lock(&self.server.admissions);
        let guests = admissions.guests.values().map(|guest| &guest.connection);
        for connection in admissions.open.values().map(|(c, _)| c).chain(guests) {
            CloseCode::Shutdown.close(connection);
        }
        self.task.abort();
    }
}

/// The server's state: the shared constructor, with an identity that refuses
/// every address.
fn api_state(
    deps: IrohApiDeps,
    heartbeat: Duration,
    shutdown: watch::Receiver<bool>,
) -> Arc<ApiState> {
    let deps = PeerApiDeps {
        identity: Arc::new(NoAddress),
        policy: deps.policy,
        team: deps.team,
        join: deps.join,
        ask: deps.ask,
        requests: deps.requests,
        hub: deps.hub,
    };
    ApiState::new(deps, heartbeat, shutdown)
}

/// What a guest's streams are served by: `POST /v1/team/join` and nothing
/// else. Every other path and method answers as to an unknown caller, `403
/// not_member`, whatever routes the member router has, so no other handler
/// can run for a guest.
fn guest_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route(PATH_TEAM_JOIN, post(guest_join))
        .fallback(not_for_guests)
        .method_not_allowed_fallback(not_for_guests)
        .with_state(state)
}

/// The join handler, for a guest: the caller is the key the handshake proved,
/// from the same private extension as a member's. A join, or the same answer
/// to a retry, ends the guest connection once the reply is written, and asks
/// every connection and the in-memory set to catch up with the new roster, so
/// the new member is admitted as one when it connects again.
async fn guest_join(
    State(state): State<Arc<ApiState>>,
    Extension(session): Extension<GuestSession>,
    Identified(whois): Identified,
    routes::Body(join): routes::Body<PeerJoin>,
) -> std::result::Result<Json<PeerJoinAccepted>, PeerError> {
    let handler = state
        .join
        .clone()
        .ok_or_else(|| PeerError::new(ErrorCode::NotFound, "this Mac does not serve that call"))?;
    let accepted = handler.join(whois, join).await?;
    session.0.joined.store(true, Ordering::SeqCst);
    state.hub.recheck_members();
    Ok(Json(accepted))
}

async fn not_for_guests() -> PeerError {
    PeerError(not_member(
        "a caller who is not a member may only join the team",
    ))
}

/// No request on this server is identified by an address.
struct NoAddress;

#[async_trait]
impl CallerIdentity for NoAddress {
    async fn identify(&self, _addr: SocketAddr) -> Result<WhoIs> {
        Err(not_member(
            "the iroh peer server identifies callers by key only",
        ))
    }
}

struct Server {
    state: Arc<ApiState>,
    router: TowerToHyperService<Router>,
    /// What guests' streams are served by.
    guest_router: TowerToHyperService<Router>,
    /// This endpoint's iroh identity: guests come only to a team created
    /// with it.
    identity: String,
    config: IrohApiConfig,
    counters: Counters,
    handshakes: Arc<Semaphore>,
    /// The roster's pairs; `None` when the roster could not be read, and then
    /// every key goes to the policy.
    members: Mutex<Option<RosterSet>>,
    admissions: Mutex<Admissions>,
    stop: watch::Receiver<bool>,
}

/// The roster's (`tailscale_login`, `tailscale_node`) pairs, as read when the
/// hub's membership version was `version`.
struct RosterSet {
    version: u64,
    pairs: HashSet<(String, String)>,
}

/// What checking a caller's membership found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Member,
    /// Not a member, or this Mac's own member.
    NotMember,
    /// The check itself failed (a store error, say): no answer either way.
    Unchecked,
}

/// Whether a key that is not a member may be a guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestCheck {
    Guest,
    Stranger,
    /// The team or its invitation could not be read.
    Unchecked,
}

#[derive(Default)]
struct Admissions {
    per_key: HashMap<EndpointId, usize>,
    /// The admitted connections by `stable_id`, so a drop can close them.
    open: HashMap<usize, (Connection, EndpointId)>,
    /// The guest connections by `stable_id`, apart from members', so neither
    /// uses the other's slots.
    guests: HashMap<usize, GuestSlot>,
}

/// One guest connection's slot.
struct GuestSlot {
    connection: Connection,
    key: EndpointId,
    since: tokio::time::Instant,
    session: GuestSession,
}

/// One admitted connection, counted against the limits until dropped.
struct Admission {
    server: Arc<Server>,
    id: usize,
    guest: bool,
}

impl Server {
    /// Reads the roster into the in-memory set, as of membership `version`.
    fn refresh_members(&self, version: u64) {
        let members = self.state.team.members().ok().map(|members| RosterSet {
            version,
            pairs: members
                .into_iter()
                .map(|member| (member.tailscale_login, member.tailscale_node))
                .collect(),
        });
        *lock(&self.members) = members;
    }

    /// Whether the in-memory set rules `whois` out on its own: only a set
    /// read at the current membership `version` can, since one that could not
    /// be read, or that a change has made stale, may lack a new member.
    fn ruled_out(&self, whois: &WhoIs, version: u64) -> bool {
        match &*lock(&self.members) {
            Some(set) if set.version == version => !set
                .pairs
                .contains(&(whois.login.clone(), whois.node.clone())),
            _ => false,
        }
    }

    /// Admission: the in-memory set, then the policy.
    async fn admit_whois(&self, whois: &WhoIs, version: u64) -> Verdict {
        if self.ruled_out(whois, version) {
            return Verdict::NotMember;
        }
        self.check(whois).await
    }

    /// What the policy says about `whois`. Only its `not_member` refuses; any
    /// other error means it could not tell.
    async fn check(&self, whois: &WhoIs) -> Verdict {
        match self.state.authenticate(whois).await {
            Ok(_) => Verdict::Member,
            Err(error) if error.code == ErrorCode::NotMember => Verdict::NotMember,
            Err(_) => Verdict::Unchecked,
        }
    }

    /// Answers an incoming connection at once: a stateless retry to an
    /// address not yet validated, a refusal when every handshake slot is
    /// taken, else the connection with its slot.
    fn take(&self, incoming: Incoming) -> Option<(Incoming, OwnedSemaphorePermit)> {
        let incoming = if incoming.remote_addr_validated() {
            incoming
        } else {
            match incoming.retry() {
                Ok(()) => {
                    count(&self.counters.address_retries);
                    return None;
                }
                Err(validated) => validated.into_incoming(),
            }
        };
        match self.handshakes.clone().try_acquire_owned() {
            Ok(slot) => Some((incoming, slot)),
            Err(_) => {
                count(&self.counters.refused_handshake_limit);
                incoming.refuse();
                None
            }
        }
    }

    fn admit(
        self: &Arc<Self>,
        connection: &Connection,
    ) -> std::result::Result<Admission, CloseCode> {
        let key = connection.remote_id();
        let mut admissions = lock(&self.admissions);
        if admissions.open.len() >= self.config.max_connections {
            return Err(CloseCode::TooManyConnections);
        }
        let held = admissions.per_key.get(&key).copied().unwrap_or(0);
        if held >= self.config.max_connections_per_key {
            return Err(CloseCode::TooManyConnectionsForKey);
        }
        let id = connection.stable_id();
        admissions.per_key.insert(key, held + 1);
        admissions.open.insert(id, (connection.clone(), key));
        Ok(Admission {
            server: self.clone(),
            id,
            guest: false,
        })
    }

    /// Whether a key that is not a member may be a guest: this Mac serves
    /// joins, its team was created over iroh with this endpoint's identity
    /// (the stored creator key), the team has an invitation open now (unused,
    /// and not expired by the system clock), and the key is no current
    /// member's, this Mac's own included. Runs only for keys already refused
    /// as members. Each one costs a read of the creator key, and on a team
    /// this Mac created over iroh reads of the team, the invitation and the
    /// member too; a store that cannot be read is `Unchecked`, not a refusal.
    fn guest_check(&self, whois: &WhoIs) -> GuestCheck {
        if self.state.join.is_none() {
            return GuestCheck::Stranger;
        }
        let team = &self.state.team;
        let read = || -> Result<bool> {
            if team.creator_key()?.as_deref() != Some(self.identity.as_str()) {
                return Ok(false);
            }
            let Some(code) = team.team()?.and_then(|team| team.open_invitation) else {
                return Ok(false);
            };
            let now = now();
            let open = team.invitation_by_code(&code)?.is_some_and(|invitation| {
                invitation.used_by.is_none() && invitation.expires_at > now
            });
            Ok(open && team.member_by_tailscale(&whois.login)?.is_none())
        };
        match read() {
            Ok(true) => GuestCheck::Guest,
            Ok(false) => GuestCheck::Stranger,
            Err(_) => GuestCheck::Unchecked,
        }
    }

    /// A guest's slot, apart from the members' slots: one per key, and at
    /// most `max_guests` at once. When every slot is taken, the oldest guest
    /// with no request in flight gives its slot up and is closed
    /// ([`CloseCode::TooManyGuests`]); only when every guest has a request in
    /// flight is the newcomer refused.
    fn admit_guest(
        self: &Arc<Self>,
        connection: &Connection,
        session: &GuestSession,
    ) -> std::result::Result<Admission, CloseCode> {
        let key = connection.remote_id();
        let mut admissions = lock(&self.admissions);
        if admissions.guests.values().any(|guest| guest.key == key) {
            return Err(CloseCode::TooManyConnectionsForKey);
        }
        if admissions.guests.len() >= self.config.max_guests {
            let idle = admissions
                .guests
                .iter()
                .filter(|(_, guest)| !guest.session.busy())
                .min_by_key(|(_, guest)| guest.since)
                .map(|(id, _)| *id);
            let Some(replaced) = idle.and_then(|id| admissions.guests.remove(&id)) else {
                return Err(CloseCode::TooManyGuests);
            };
            count(&self.counters.guests_replaced);
            CloseCode::TooManyGuests.close(&replaced.connection);
        }
        let id = connection.stable_id();
        let slot = GuestSlot {
            connection: connection.clone(),
            key,
            since: tokio::time::Instant::now(),
            session: session.clone(),
        };
        admissions.guests.insert(id, slot);
        Ok(Admission {
            server: self.clone(),
            id,
            guest: true,
        })
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let mut admissions = lock(&self.server.admissions);
        if self.guest {
            // Gone already when a newcomer took the slot.
            admissions.guests.remove(&self.id);
            count(&self.server.counters.guests_ended);
            return;
        }
        let Some((_, key)) = admissions.open.remove(&self.id) else {
            return;
        };
        if let Some(held) = admissions.per_key.get_mut(&key) {
            *held -= 1;
            if *held == 0 {
                admissions.per_key.remove(&key);
            }
        }
    }
}

#[derive(Default)]
struct Counters {
    address_retries: AtomicU64,
    refused_handshake_limit: AtomicU64,
    handshake_failures: AtomicU64,
    refused_not_member: AtomicU64,
    refused_unchecked: AtomicU64,
    refused_over_limit: AtomicU64,
    connections_admitted: AtomicU64,
    closed_not_member: AtomicU64,
    closed_unchecked: AtomicU64,
    streams_served: AtomicU64,
    header_timeouts: AtomicU64,
    request_timeouts: AtomicU64,
    guests_admitted: AtomicU64,
    refused_guest_limit: AtomicU64,
    guests_replaced: AtomicU64,
    guest_timeouts: AtomicU64,
    guests_idle: AtomicU64,
    guests_joined: AtomicU64,
    guests_ended: AtomicU64,
}

impl Counters {
    fn snapshot(&self) -> IrohApiStats {
        let read = |counter: &AtomicU64| counter.load(Ordering::SeqCst);
        IrohApiStats {
            address_retries: read(&self.address_retries),
            refused_handshake_limit: read(&self.refused_handshake_limit),
            handshake_failures: read(&self.handshake_failures),
            refused_not_member: read(&self.refused_not_member),
            refused_unchecked: read(&self.refused_unchecked),
            refused_over_limit: read(&self.refused_over_limit),
            connections_admitted: read(&self.connections_admitted),
            closed_not_member: read(&self.closed_not_member),
            closed_unchecked: read(&self.closed_unchecked),
            streams_served: read(&self.streams_served),
            header_timeouts: read(&self.header_timeouts),
            request_timeouts: read(&self.request_timeouts),
            guests_admitted: read(&self.guests_admitted),
            refused_guest_limit: read(&self.refused_guest_limit),
            guests_replaced: read(&self.guests_replaced),
            guest_timeouts: read(&self.guest_timeouts),
            guests_idle: read(&self.guests_idle),
            guests_joined: read(&self.guests_joined),
            guests_ended: read(&self.guests_ended),
        }
    }
}

/// Counted before the caller can see the outcome, so a test that has seen it
/// reads the count.
fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::SeqCst);
}

async fn accept_connections(
    endpoint: Endpoint,
    server: Arc<Server>,
    mut membership: watch::Receiver<u64>,
) {
    let mut stop = server.stop.clone();
    let mut connections = JoinSet::new();
    // The hub's sender lives in the server's own state, so this stays true.
    let mut hub_open = true;
    loop {
        while connections.try_join_next().is_some() {}
        tokio::select! {
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                if let Some((incoming, slot)) = server.take(incoming) {
                    connections.spawn(serve_connection(incoming, server.clone(), slot));
                }
            }
            changed = membership.changed(), if hub_open => match changed {
                Ok(()) => server.refresh_members(*membership.borrow_and_update()),
                Err(_) => hub_open = false,
            },
            _ = stopped(&mut stop) => break,
        }
    }
    while connections.join_next().await.is_some() {}
}

/// Admission. Membership is checked once here, before any stream, so a
/// stranger holds no stream at all; then the connection limits. `handshake`
/// is the slot held until the decision.
///
/// Early data: iroh 1.4.1 has no setting to refuse 0-RTT on the server (its
/// TLS configuration sets `max_early_data_size`, and `ServerConfigBuilder`
/// exposes no TLS setting). It is safe here because:
///
/// - the application sees a connection only after its handshake has
///   completed, so a replayed flight, whose handshake cannot complete, is
///   never served;
/// - resumption is single-use: iroh leaves rustls' server defaults, a session
///   cache in memory and no ticketer, and rustls takes a session out of the
///   cache when it resumes it, so a replayed early-data flight finds nothing
///   and its early data is refused by TLS;
/// - our client connects with `Endpoint::connect`, which waits for the full
///   handshake and never takes the 0-RTT path.
///
/// This rests on there being no 0-RTT accept path (`Accepting::into_0rtt` is
/// never called) and no hook that acts before the handshake completes
/// (`EndpointHooks::after_handshake` runs after it, and the server installs
/// none).
async fn serve_connection(
    incoming: Incoming,
    server: Arc<Server>,
    handshake: OwnedSemaphorePermit,
) {
    let counters = &server.counters;
    let mut stop = server.stop.clone();
    // Subscribed before the admission check, so a change during it is seen.
    let mut membership = server.state.hub.membership_changes();
    let finished = tokio::time::timeout(server.config.handshake_timeout, incoming);
    let connection = tokio::select! {
        finished = finished => match finished {
            Ok(Ok(connection)) => connection,
            _ => {
                count(&counters.handshake_failures);
                return;
            }
        },
        _ = stopped(&mut stop) => return,
    };
    if connection.alpn() != ALPN {
        count(&counters.handshake_failures);
        CloseCode::UnexpectedProtocol.close(&connection);
        return;
    }
    let whois = whois_for(PeerKey(connection.remote_id()));
    let version = *membership.borrow();
    let verdict = tokio::select! {
        verdict = server.admit_whois(&whois, version) => verdict,
        _ = stopped(&mut stop) => {
            CloseCode::Shutdown.close(&connection);
            return;
        }
    };
    match verdict {
        Verdict::Member => {}
        Verdict::NotMember => {
            match server.guest_check(&whois) {
                GuestCheck::Guest => {
                    serve_guest(connection, IrohCaller(whois), &server, handshake, &mut stop).await;
                }
                GuestCheck::Stranger => {
                    count(&counters.refused_not_member);
                    CloseCode::NotMember.close(&connection);
                }
                GuestCheck::Unchecked => {
                    count(&counters.refused_unchecked);
                    CloseCode::MembershipUnchecked.close(&connection);
                }
            }
            return;
        }
        Verdict::Unchecked => {
            count(&counters.refused_unchecked);
            CloseCode::MembershipUnchecked.close(&connection);
            return;
        }
    }
    let admission = match server.admit(&connection) {
        Ok(admission) => admission,
        Err(limit) => {
            count(&counters.refused_over_limit);
            limit.close(&connection);
            return;
        }
    };
    drop(handshake);
    // The endpoint should already allow none; this holds whatever it allows.
    connection.set_max_concurrent_uni_streams(VarInt::from_u32(0));
    count(&counters.connections_admitted);
    let caller = IrohCaller(whois);
    serve_streams(&connection, caller, &server, &mut stop, &mut membership).await;
    drop(admission);
}

/// Serves the connection's streams until it closes, the server stops, or the
/// caller stops being a member, checked before each stream and on every
/// roster change or recheck.
///
/// A stream over the per-connection limit is not accepted until a served one
/// ends: it waits in QUIC, and the client's request waits with it, while the
/// QUIC limit on open streams bounds how many can wait.
async fn serve_streams(
    connection: &Connection,
    caller: IrohCaller,
    server: &Arc<Server>,
    stop: &mut watch::Receiver<bool>,
    membership: &mut watch::Receiver<u64>,
) {
    let slots = Arc::new(Semaphore::new(server.config.max_streams_per_connection));
    let mut streams = JoinSet::new();
    let mut hub_open = true;
    let ending = loop {
        while streams.try_join_next().is_some() {}
        tokio::select! {
            _ = stopped(stop) => break Ending::Shutdown,
            _ = connection.closed() => break Ending::Gone,
            changed = membership.changed(), if hub_open => {
                if changed.is_err() {
                    hub_open = false;
                } else if let Some(ending) = Ending::unless_member(server.check(caller.whois()).await) {
                    break ending;
                }
            }
            next = next_stream(&slots, connection) => {
                let Some((slot, send, recv)) = next else {
                    break Ending::Gone;
                };
                if let Some(ending) = Ending::unless_member(server.check(caller.whois()).await) {
                    break ending;
                }
                count(&server.counters.streams_served);
                let stream = tokio::io::join(recv, send);
                let router = server.router.clone();
                let served = serve_stream(stream, caller.clone(), router, server.clone(), Some(slot), None);
                streams.spawn(served);
            }
        }
    };
    match ending {
        Ending::Shutdown => {
            // Each stream task saw the stop too and lets its call finish.
            let drained = async { while streams.join_next().await.is_some() {} };
            if tokio::time::timeout(server.config.shutdown_grace, drained)
                .await
                .is_err()
            {
                streams.shutdown().await;
            }
            CloseCode::Shutdown.close(connection);
        }
        Ending::NotMember => {
            count(&server.counters.closed_not_member);
            CloseCode::NotMember.close(connection);
            streams.shutdown().await;
        }
        Ending::Unchecked => {
            count(&server.counters.closed_unchecked);
            CloseCode::MembershipUnchecked.close(connection);
            streams.shutdown().await;
        }
        Ending::Gone => streams.shutdown().await,
    }
}

enum Ending {
    Shutdown,
    NotMember,
    /// Checking the caller again failed.
    Unchecked,
    Gone,
}

impl Ending {
    /// How a connection whose caller was checked again ends, if it does.
    fn unless_member(verdict: Verdict) -> Option<Self> {
        match verdict {
            Verdict::Member => None,
            Verdict::NotMember => Some(Self::NotMember),
            Verdict::Unchecked => Some(Self::Unchecked),
        }
    }
}

/// How a guest connection ended.
enum GuestEnding {
    Joined,
    RequestsUsed,
    TimedOut,
    Idle,
    Shutdown,
    Gone,
}

/// A guest: a key that is not a member, admitted while an invitation is open,
/// to send `POST /v1/team/join` and nothing else. It holds a guest slot, which
/// a newcomer may take while it has no request in flight, and its streams
/// (up to the 16 the handshake advertised may be open) are served one at a
/// time by the guest router, for at most `guest_requests` requests. It must
/// start its first request within `guest_first_request`, and it lasts at most
/// `guest_timeout`. Shutdown gives its call in progress `shutdown_grace`, as
/// for members.
async fn serve_guest(
    connection: Connection,
    caller: IrohCaller,
    server: &Arc<Server>,
    handshake: OwnedSemaphorePermit,
    stop: &mut watch::Receiver<bool>,
) {
    let counters = &server.counters;
    let session = GuestSession::default();
    let admission = match server.admit_guest(&connection, &session) {
        Ok(admission) => admission,
        Err(limit) => {
            count(&counters.refused_guest_limit);
            limit.close(&connection);
            return;
        }
    };
    drop(handshake);
    connection.set_max_concurrent_uni_streams(VarInt::from_u32(0));
    // The handshake already advertised more; this only stops granting new ones.
    connection.set_max_concurrent_bi_streams(VarInt::from_u32(1));
    count(&counters.guests_admitted);
    let mut shutdown = stop.clone();
    let late = async {
        stopped(&mut shutdown).await;
        tokio::time::sleep(server.config.shutdown_grace).await;
    };
    let idle = async {
        tokio::time::sleep(server.config.guest_first_request).await;
        if session.started() {
            std::future::pending::<()>().await;
        }
    };
    let served = tokio::time::timeout(
        server.config.guest_timeout,
        guest_streams(&connection, caller, server, stop, &session),
    );
    let ending = tokio::select! {
        served = served => served.unwrap_or(GuestEnding::TimedOut),
        () = idle => GuestEnding::Idle,
        () = late => GuestEnding::Shutdown,
    };
    match ending {
        GuestEnding::Joined => {
            count(&counters.guests_joined);
            CloseCode::Joined.close(&connection);
        }
        GuestEnding::RequestsUsed => CloseCode::GuestRequestsUsed.close(&connection),
        GuestEnding::TimedOut => {
            count(&counters.guest_timeouts);
            CloseCode::GuestTimeout.close(&connection);
        }
        GuestEnding::Idle => {
            count(&counters.guests_idle);
            CloseCode::GuestIdle.close(&connection);
        }
        GuestEnding::Shutdown => CloseCode::Shutdown.close(&connection),
        GuestEnding::Gone => {}
    }
    drop(admission);
}

/// A guest's streams, one at a time: each is served to its end before the next
/// is taken, until the guest joins or has made `guest_requests` requests.
///
/// Closing a connection drops what it has not delivered, so before the last
/// reply's connection is closed the guest must have acknowledged the whole
/// reply; `guest_timeout` bounds the wait.
async fn guest_streams(
    connection: &Connection,
    caller: IrohCaller,
    server: &Arc<Server>,
    stop: &mut watch::Receiver<bool>,
    session: &GuestSession,
) -> GuestEnding {
    for served in 1..=server.config.guest_requests {
        let next = tokio::select! {
            _ = stopped(stop) => return GuestEnding::Shutdown,
            next = connection.accept_bi() => next,
        };
        let Ok((send, recv)) = next else {
            return GuestEnding::Gone;
        };
        let delivered = send.stopped();
        let stream = tokio::io::join(recv, send);
        let router = server.guest_router.clone();
        serve_stream(
            stream,
            caller.clone(),
            router,
            server.clone(),
            None,
            Some(session.clone()),
        )
        .await;
        let joined = session.joined();
        if joined || served == server.config.guest_requests {
            // Acknowledged, stopped, or lost: either way nothing is left to send.
            let _ = delivered.await;
        }
        if joined {
            return GuestEnding::Joined;
        }
    }
    GuestEnding::RequestsUsed
}

/// A free slot, then the next stream. Dropping it midway loses neither.
async fn next_stream(
    slots: &Arc<Semaphore>,
    connection: &Connection,
) -> Option<(OwnedSemaphorePermit, SendStream, RecvStream)> {
    let slot = slots.clone().acquire_owned().await.ok()?;
    let (send, recv) = connection.accept_bi().await.ok()?;
    Some((slot, send, recv))
}

/// One HTTP/1.1 connection on one stream, served by `router`. A member's
/// `_slot` frees the connection's slot when the stream ends, or when an events
/// socket takes it over; a guest's stream carries its `session`.
async fn serve_stream(
    stream: Join<RecvStream, SendStream>,
    caller: IrohCaller,
    router: TowerToHyperService<Router>,
    server: Arc<Server>,
    _slot: Option<OwnedSemaphorePermit>,
    session: Option<GuestSession>,
) {
    let limit = server.config.request_timeout;
    let calls = server.clone();
    // One request per guest stream, so counting streams counts requests.
    let keep_alive = session.is_none();
    let service = service_fn(move |mut request: Request<IncomingBody>| {
        request.extensions_mut().insert(caller.clone());
        if let Some(session) = &session {
            // The head arrived: the guest has started a request, which is in
            // flight until it is answered.
            session.begin();
            request.extensions_mut().insert(session.clone());
        }
        let session = session.clone();
        let call = router.call(request);
        let server = calls.clone();
        async move {
            let answer = match tokio::time::timeout(limit, call).await {
                Ok(answer) => answer,
                Err(_) => {
                    count(&server.counters.request_timeouts);
                    Ok(timed_out(limit))
                }
            };
            if let Some(session) = session {
                session.done();
            }
            answer
        }
    });
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(server.config.header_read_timeout)
        .keep_alive(keep_alive);
    let mut connection = pin!(
        http.serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
    );
    let mut stop = server.stop.clone();
    let mut stopping = false;
    loop {
        tokio::select! {
            finished = connection.as_mut() => {
                if finished.is_err_and(|error| error.is_timeout()) {
                    count(&server.counters.header_timeouts);
                }
                return;
            }
            _ = stopped(&mut stop), if !stopping => {
                stopping = true;
                connection.as_mut().graceful_shutdown();
            }
        }
    }
}

/// `408` with the contract's error body, and `Connection: close` so the
/// stream ends after it. The code is `peer_offline`: the call may not have
/// run, and a repeat with the same IDs is acted on once.
fn timed_out(limit: Duration) -> Response<Body> {
    let error = ApiError::new(
        ErrorCode::PeerOffline,
        format!("the call did not finish within {limit:?}; send it again"),
    );
    let mut response = (StatusCode::REQUEST_TIMEOUT, Json(PeerErrorBody { error })).into_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

#[cfg(test)]
mod tests;
