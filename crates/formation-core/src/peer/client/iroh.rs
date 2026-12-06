//! The iroh transport of [`PeerClient`](super::PeerClient) (TASK-052): the
//! same calls and events connection as over the tailnet, to a teammate's
//! [`IrohPeerApi`](crate::peer::api::IrohPeerApi). Built only with the `iroh`
//! feature; formationd does not use it yet.
//!
//! A teammate is dialed by the key in their roster entry: the identity
//! [`whois_for`](crate::peer::iroh::whois_for) writes, in both
//! `tailscale_login` and `tailscale_node` as the server matches the pair, read
//! back with [`PeerKey::from_identity`]. The client keeps one connection per
//! key, dialed from the endpoint the peer server accepts on, and reuses it:
//! each call is one HTTP/1.1 exchange on a fresh bidirectional stream, and the
//! events connection is a WebSocket on another. The outbox, presence, event
//! filtering, reconnects and backoff are the client's own and work as on TCP;
//! what a failure here means for them is in the last column.
//!
//! | Rule | Checked | The caller sees |
//! | --- | --- | --- |
//! | The member is in the roster | each call | `not_found`, as for a member with no tailnet address; the call is not queued |
//! | Their entry holds one iroh identity in both fields | each call | `peer_offline`; an ask or request waits in the outbox (see "still open") |
//! | One dial at a time per key | each dial | callers that waited for a dial that failed get its failure; after one that succeeded they reuse its connection while it is open, and dial again if it already closed |
//! | Dial within `connect_timeout`, to the key dialed | each dial | `peer_offline` |
//! | The server closed the connection as [`CloseCode::NotMember`] | the dial, and the connection a call used | `not_member`, as a `403 not_member` on TCP: final, and this call is not queued; calls already queued for the member keep waiting, each failing when its own attempt is refused |
//! | The server closed it as [`CloseCode::MembershipUnchecked`]: it could not check | the dial, and the connection a call used | `peer_offline`; an ask or request waits |
//! | Any other close, or a stream lost or reset, before the whole reply | each call | `peer_offline`; an ask or request waits |
//! | Call within `request_timeout`, the dial included | each call | `peer_offline`; an ask or request waits |
//! | A call fails on a kept connection that has since closed (the server restarted, say) | each call, once | sent once more on a fresh connection while time is left, when nothing of it was sent or the owner's Mac acts on a repeat once ([`Repeat`](super::Repeat)); otherwise as the rows above. TCP never sends a call twice. A `not_member` close during a resend whose dial then fails is `peer_offline`, and final on the next attempt |
//! | A call on a connection fails | each call | that connection is not reused; the events connection keeps it until it ends |
//! | The client stopped, or the member left the roster | each dial | nothing more is dialed or kept: `peer_offline` |
//! | Events connection open within `connect_timeout` | each attempt | the teammate offline, and a reconnect with backoff |
//!
//! Joining (TASK-047): [`Peers::join`](crate::ports::Peers::join) takes the
//! creator's iroh identity from the link and sends `POST /v1/team/join` to
//! that key as a guest, on a connection of its own that is never kept, once,
//! within `request_timeout`. It is never sent again by the client, whatever
//! happens: a lost reply is the user's to retry. A retry with the same link
//! from this Mac gets the same answer, even when the creator's Mac closed the
//! guest connection before its reply came: once the join is recorded, this
//! key comes as a member and the creator's Mac answers it again. A retry with
//! a newer link gets `conflict`, since this key is already a member.
//!
//! | A join that | The caller sees |
//! | --- | --- |
//! | names a tailnet address | `invalid_params`: this Mac reaches its team over iroh |
//! | is closed as [`CloseCode::NotMember`]: the Mac at the key takes no guest now | `not_found`: the invitation was used, expired, or replaced, the link is old, or that Mac's team was not created over iroh with that key |
//! | is closed as [`CloseCode::MembershipUnchecked`]: that Mac could not read its store | `peer_offline`: try again |
//! | is closed for a guest limit ([`CloseCode::TooManyGuests`], [`CloseCode::TooManyConnectionsForKey`]) | `rate_limited`: try again shortly. Not `peer_offline`, which says a call waits in the outbox; a join never does |
//! | does not connect, or is lost, closed otherwise, or late | `peer_offline` |
//! | gets a reply over [`MAX_JOIN_REPLY`] bytes, or a success that is not a join reply | `internal`: the join failed |
//! | gets an answer | that answer's code, in this client's words: `not_found` for a bad code, `rate_limited` after too many, `conflict`; or the roster |
//!
//! No text from the Mac at the key reaches the user: a close is told by its
//! code, a known code by its meaning and any other by its number, never by its
//! reason; a refusal keeps only its error code, with this client's own words
//! for it ([`join_refusal`]).
//!
//! A whole reply, error statuses included, is read as on TCP, with its status
//! and body meaning the same; only a join's reply has a size limit. `Host`
//! carries no meaning, since the handshake named the server.
//! [`Endpoint::connect`] waits for the full handshake, so no call is sent as
//! 0-RTT early data.
//!
//! Still open:
//!
//! - A stranger can use up the creator's limit of bad codes for all callers
//!   while an invitation is open, so a real invitee is told to try again later
//!   (no limit by source address yet). The GitHub login a join sends is still
//!   required and self-asserted, and the link is a bearer token (see
//!   `team/join.rs`).
//! - A join whose reply was lost and whose link was then replaced leaves this
//!   Mac a member on the creator's Mac with no team here: the newer link gets
//!   `conflict`, and only the old link, or the creator removing the member,
//!   gets it unstuck.
//! - formationd building this client from its endpoint, and installing the
//!   crypto provider at process start rather than in `PeerClient::new`
//!   (TASK-048).
//! - Whose relays and address lookup production uses: a key alone is dialed,
//!   so the endpoint must be able to look it up (n0's with
//!   [`Discovery::PublicRelays`](crate::peer::iroh::Discovery::PublicRelays);
//!   the tests add an in-memory lookup).
//! - Calls queued for a member whose entry holds no iroh identity wait for
//!   good: no age limit and no early failure. In a team that mixes
//!   transports, TCP answers `not_found` for a member it has no address for.
//! - After the owner closes the endpoint, the client keeps retrying with
//!   backoff, each dial failing at once.
//! - A cap on the size of replies to calls other than joining, on both
//!   transports.
//! - CI does not build the `iroh` feature.
//! - Limits of the client's own: it has none beyond its timeouts. The
//!   server's apply: calls past its streams per connection wait in QUIC
//!   within `request_timeout`, and it admits a few connections per key.
//! - A teammate that vanished without closing the connection: a call on it
//!   fails after `request_timeout` and the next call dials afresh, but the
//!   events connection notices only after `idle_timeout`, or QUIC's 30 s idle
//!   timeout, as on TCP.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::http::{Method, StatusCode};
use iroh::endpoint::{
    ConnectError, ConnectingError, Connection, ConnectionError, RecvStream, SendStream, VarInt,
};
use iroh::{Endpoint, EndpointId};
use serde::Serialize;
use tokio::io::Join;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use formation_proto::common::{ApiError, ErrorCode, MemberId};
use formation_proto::peer::{PATH_EVENTS, PATH_TEAM_JOIN, PeerErrorBody, PeerJoinAccepted};
use formation_proto::team::Member;

use super::{CallError, PeerClientConfig, PeerDirectory, Repeat};
use crate::peer::iroh::{ALPN, AUTHORITY, CloseCode, IDENTITY_PREFIX, PeerKey, exchange};
use crate::peer::outbox::lock;

/// The events connection: a WebSocket on one QUIC stream.
pub(super) type EventsSocket = WebSocketStream<Join<RecvStream, SendStream>>;

/// The connections to teammates' peer servers, one per key.
pub(super) struct IrohLinks {
    /// Shared with the peer server; never closed here.
    endpoint: Endpoint,
    connect_timeout: Duration,
    request_timeout: Duration,
    links: Mutex<Links>,
}

#[derive(Default)]
struct Links {
    /// Set by [`IrohLinks::let_go`]: no link is made after it.
    stopped: bool,
    by_key: HashMap<EndpointId, Arc<Link>>,
}

/// What is kept for one key. A call holds its link from start to end, so
/// letting go of the link stops the call from dialing again.
#[derive(Default)]
struct Link {
    /// The connection calls and the events connection reuse.
    current: Mutex<Option<Connection>>,
    /// Held while dialing, so callers share one dial; the last dial's failure.
    dial: tokio::sync::Mutex<Option<Failed>>,
    /// Let go of (the client stopped, or the member left the roster): it
    /// dials and keeps nothing more.
    retired: AtomicBool,
}

struct Failed {
    at: Instant,
    error: CallError,
}

impl Link {
    /// The kept connection, unless it has closed.
    fn open(&self) -> Option<Connection> {
        lock(&self.current)
            .as_ref()
            .filter(|connection| connection.close_reason().is_none())
            .cloned()
    }

    /// Keeps `connection` for later calls, unless the link was let go of.
    fn keep(&self, connection: &Connection) -> bool {
        let mut current = lock(&self.current);
        if self.retired.load(Ordering::SeqCst) {
            return false;
        }
        *current = Some(connection.clone());
        true
    }

    /// Stops reusing `connection`; a newer one is kept.
    fn forget(&self, connection: &Connection) {
        let mut current = lock(&self.current);
        if current
            .as_ref()
            .is_some_and(|kept| kept.stable_id() == connection.stable_id())
        {
            *current = None;
        }
    }

    fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        *lock(&self.current) = None;
    }
}

impl IrohLinks {
    pub(super) fn new(endpoint: Endpoint, config: &PeerClientConfig) -> Self {
        Self {
            endpoint,
            connect_timeout: config.connect_timeout,
            request_timeout: config.request_timeout,
            links: Mutex::new(Links::default()),
        }
    }

    /// One call to the peer server at `key`: its status and body.
    pub(super) async fn exchange<B>(
        &self,
        key: PeerKey,
        method: Method,
        path: &str,
        body: Option<&B>,
        repeat: Repeat,
    ) -> Result<(StatusCode, Bytes), CallError>
    where
        B: Serialize + ?Sized,
    {
        let body = json(key, path, body)?;
        let link = self.link(key)?;
        let deadline = tokio::time::Instant::now() + self.request_timeout;
        let late = format!("no answer within {:?}", self.request_timeout);
        let mut resent = false;
        loop {
            let (connection, kept) = tokio::time::timeout_at(deadline, self.connection(&link, key))
                .await
                .map_err(|_| CallError::Unreachable(offline(key, path, &late)))??;
            let sent = tokio::time::timeout_at(
                deadline,
                exchange(&connection, method.clone(), path, body.clone(), usize::MAX),
            )
            .await;
            let (opened, failure) = match sent {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(failed)) => (failed.opened, failed.error.to_string()),
                // How far it got is unknown: as if it was sent.
                Err(_) => (true, late.clone()),
            };
            link.forget(&connection);
            let closed = connection.close_reason();
            let attempt = Attempt {
                kept,
                repeat,
                opened,
                closed: closed.as_ref(),
                late: tokio::time::Instant::now() >= deadline,
                resent,
            };
            if resend(&attempt) {
                resent = true;
                continue;
            }
            return Err(match closed {
                Some(reason) => closed_by(key, path, reason),
                None => CallError::Unreachable(offline(key, path, failure)),
            });
        }
    }

    /// Opens `WS /v1/events` on a fresh stream of the connection to
    /// `member`'s key, dialing one if needed. The caller bounds it with the
    /// connect timeout.
    pub(super) async fn events(
        &self,
        directory: &dyn PeerDirectory,
        member: MemberId,
    ) -> Option<EventsSocket> {
        let key = key_of(directory, member).ok()?;
        let link = self.link(key).ok()?;
        let (connection, _) = self.connection(&link, key).await.ok()?;
        let (send, recv) = connection.open_bi().await.ok()?;
        let request = format!("ws://{AUTHORITY}{PATH_EVENTS}")
            .into_client_request()
            .ok()?;
        let stream = tokio::io::join(recv, send);
        let (socket, _response) = tokio_tungstenite::client_async(request, stream)
            .await
            .ok()?;
        Some(socket)
    }

    /// Lets go of the connections to keys not in `members`; a call to one of
    /// them that is under way dials no more.
    pub(super) fn keep_only(&self, members: &[Member]) {
        let keys: HashSet<EndpointId> =
            members.iter().filter_map(key_in).map(|key| key.0).collect();
        lock(&self.links).by_key.retain(|key, link| {
            let keep = keys.contains(key);
            if !keep {
                link.retire();
            }
            keep
        });
    }

    /// Lets go of every connection, for good: nothing is dialed after this.
    /// One a call or the events connection is still using closes when that
    /// ends.
    pub(super) fn let_go(&self) {
        let mut links = lock(&self.links);
        links.stopped = true;
        for link in links.by_key.values() {
            link.retire();
        }
        links.by_key.clear();
    }

    /// Links with a connection kept for later calls.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        lock(&self.links)
            .by_key
            .values()
            .filter(|link| lock(&link.current).is_some())
            .count()
    }

    fn link(&self, key: PeerKey) -> Result<Arc<Link>, CallError> {
        let mut links = lock(&self.links);
        if links.stopped {
            return Err(let_go(key));
        }
        Ok(links.by_key.entry(key.0).or_default().clone())
    }

    /// The open connection to `key`, and whether it was kept from before.
    /// Otherwise one dial, whose failure every caller waiting meanwhile shares.
    async fn connection(&self, link: &Link, key: PeerKey) -> Result<(Connection, bool), CallError> {
        if let Some(connection) = link.open() {
            return Ok((connection, true));
        }
        let asked = Instant::now();
        let mut last = link.dial.lock().await;
        if let Some(connection) = link.open() {
            return Ok((connection, false));
        }
        if let Some(failed) = last.as_ref().filter(|failed| failed.at >= asked) {
            return Err(failed.error.clone());
        }
        if link.retired.load(Ordering::SeqCst) {
            return Err(let_go(key));
        }
        match self.dial(key).await {
            // Let go of while dialing: not kept, and not used.
            Ok(connection) if !link.keep(&connection) => Err(let_go(key)),
            Ok(connection) => {
                *last = None;
                Ok((connection, false))
            }
            Err(error) => {
                *last = Some(Failed {
                    at: Instant::now(),
                    error: error.clone(),
                });
                Err(error)
            }
        }
    }

    async fn dial(&self, key: PeerKey) -> Result<Connection, CallError> {
        self.connect(key).await.map_err(|failure| match failure {
            DialFailure::Closed(reason) => closed_by(key, "", reason),
            DialFailure::Failed(detail) => CallError::Unreachable(offline(key, "", detail)),
        })
    }

    async fn connect(&self, key: PeerKey) -> Result<Connection, DialFailure> {
        let connect = self.endpoint.connect(key.0, ALPN);
        let connection = match tokio::time::timeout(self.connect_timeout, connect).await {
            Ok(Ok(connection)) => connection,
            Ok(Err(error)) => return Err(dial_failed(error)),
            Err(_) => {
                let late = format!("did not connect within {:?}", self.connect_timeout);
                return Err(DialFailure::Failed(late));
            }
        };
        // iroh's TLS already refuses a server whose certificate holds another
        // key: `verify_server_cert` in iroh 1.4.1's `src/tls/verifier.rs`
        // compares it byte for byte with the key dialed. Checked again so
        // that a change there cannot hand a call to another Mac.
        let remote = connection.remote_id();
        if remote != key.0 {
            let wrong = format!("the connection reached {remote}, not the key dialed");
            return Err(DialFailure::Failed(wrong));
        }
        Ok(connection)
    }

    /// `POST /v1/team/join` to the creator's Mac at `key`, as a guest, on a
    /// connection dialed for this call alone and never kept. Sent once:
    /// joining is not safe to repeat blindly, so a lost reply is the user's to
    /// retry, and the creator's Mac answers a retry from the same key with the
    /// same result. The creator's Mac closes the connection after its reply.
    ///
    /// The reply is at most [`MAX_JOIN_REPLY`] bytes. Its text never reaches
    /// the user: an error keeps only the contract's code, with this client's
    /// own words for it ([`join_refusal`]), and a success must parse as the
    /// join reply here, so no parser message quotes it.
    pub(super) async fn join<B>(
        &self,
        key: PeerKey,
        body: Option<&B>,
    ) -> Result<(StatusCode, Bytes), CallError>
    where
        B: Serialize + ?Sized,
    {
        if lock(&self.links).stopped {
            return Err(let_go(key));
        }
        let body = json(key, PATH_TEAM_JOIN, body)?;
        let deadline = tokio::time::Instant::now() + self.request_timeout;
        let late = || {
            let late = format!("no answer within {:?}", self.request_timeout);
            CallError::Unreachable(offline(key, PATH_TEAM_JOIN, late))
        };
        let connection = match tokio::time::timeout_at(deadline, self.connect(key)).await {
            Err(_) => return Err(late()),
            Ok(Err(DialFailure::Closed(reason))) => return Err(join_closed(key, reason)),
            Ok(Err(DialFailure::Failed(detail))) => {
                return Err(CallError::Unreachable(offline(key, PATH_TEAM_JOIN, detail)));
            }
            Ok(Ok(connection)) => connection,
        };
        let sent = tokio::time::timeout_at(
            deadline,
            exchange(
                &connection,
                Method::POST,
                PATH_TEAM_JOIN,
                body,
                MAX_JOIN_REPLY,
            ),
        )
        .await;
        match sent {
            Ok(Ok((status, reply))) => own_words(key, status, reply),
            Ok(Err(failed)) if failed.too_large => Err(CallError::Rejected(ApiError::new(
                ErrorCode::Internal,
                format!(
                    "{}: the team creator's Mac sent a join reply larger than {MAX_JOIN_REPLY} \
                     bytes",
                    place(key, PATH_TEAM_JOIN)
                ),
            ))),
            Ok(Err(_)) => Err(match connection.close_reason() {
                Some(reason) => join_closed(key, reason),
                None => {
                    CallError::Unreachable(offline(key, PATH_TEAM_JOIN, "the reply was cut off"))
                }
            }),
            Err(_) => Err(late()),
        }
    }
}

/// The most bytes of a join reply read over iroh: far above a real team's
/// roster. A longer reply fails the join.
pub const MAX_JOIN_REPLY: usize = 1024 * 1024;

/// A join reply with none of the creator's own text left in it. A success
/// must be a join reply; an error keeps its code, with this client's words for
/// it; any other body is left for the caller, which reports the status alone.
fn own_words(
    key: PeerKey,
    status: StatusCode,
    reply: Bytes,
) -> Result<(StatusCode, Bytes), CallError> {
    if status.is_success() {
        if serde_json::from_slice::<PeerJoinAccepted>(&reply).is_err() {
            return Err(CallError::Rejected(ApiError::new(
                ErrorCode::Internal,
                format!(
                    "{}: the team creator's Mac sent a reply that is not a join reply",
                    place(key, PATH_TEAM_JOIN)
                ),
            )));
        }
        return Ok((status, reply));
    }
    let Ok(PeerErrorBody { error }) = serde_json::from_slice::<PeerErrorBody>(&reply) else {
        return Ok((status, Bytes::new()));
    };
    let error = ApiError::new(error.code, join_refusal(error.code));
    let body = serde_json::to_vec(&PeerErrorBody { error }).map_err(|error| {
        CallError::Rejected(ApiError::new(ErrorCode::Internal, error.to_string()))
    })?;
    Ok((status, Bytes::from(body)))
}

/// What the invitee is told for the creator's refusal of a join, in place of
/// the creator's own message.
fn join_refusal(code: ErrorCode) -> String {
    let text = match code {
        ErrorCode::NotFound => {
            "the team creator's Mac did not take the code: it is unknown, used, or expired; \
             ask for a new link"
        }
        ErrorCode::RateLimited => {
            "the team creator's Mac has seen too many wrong codes; try again later"
        }
        ErrorCode::Conflict => {
            "the team creator's Mac says this Mac, or this GitHub account, is already in the \
             team"
        }
        ErrorCode::InvalidParams => "the team creator's Mac found the join request malformed",
        ErrorCode::NotMember => "the team creator's Mac does not take joins from this Mac",
        ErrorCode::PeerOffline => {
            "the team creator's Mac did not finish the join in time; try again with the same link"
        }
        other => return format!("the team creator's Mac refused the join ({other:?})"),
    };
    text.to_owned()
}

/// Why a dial failed.
enum DialFailure {
    /// The server closed the connection, during the handshake or at once.
    Closed(ConnectionError),
    /// No connection: unreachable, too slow, or another key.
    Failed(String),
}

/// A call's body as JSON.
fn json<B>(key: PeerKey, path: &str, body: Option<&B>) -> Result<Option<Bytes>, CallError>
where
    B: Serialize + ?Sized,
{
    match body.map(serde_json::to_vec).transpose() {
        Ok(body) => Ok(body.map(Bytes::from)),
        Err(error) => {
            let message = format!("{}: the body: {error}", place(key, path));
            Err(CallError::Rejected(ApiError::new(
                ErrorCode::Internal,
                message,
            )))
        }
    }
}

/// One failed try of a call, as far as sending it again goes.
#[derive(Clone, Copy)]
struct Attempt<'a> {
    /// The connection was kept from an earlier call, not dialed for this one.
    kept: bool,
    repeat: Repeat,
    /// The stream opened, so some of the request may have left.
    opened: bool,
    /// Why the connection closed, if it has.
    closed: Option<&'a ConnectionError>,
    /// The call's deadline has passed.
    late: bool,
    /// This try was itself the resend.
    resent: bool,
}

/// Whether a failed call is sent once more on a fresh connection: only once,
/// while time is left, when it failed on a connection kept from an earlier
/// call that has since been closed by the other side or the path (a server
/// that restarted, say), and when either nothing of it was sent or the owner's
/// Mac acts on a repeat once.
fn resend(attempt: &Attempt<'_>) -> bool {
    if attempt.late || attempt.resent || !attempt.kept {
        return false;
    }
    match attempt.closed {
        // Still open: the call itself failed, not a stale connection.
        None => false,
        // This side closed it (the endpoint is closing): a dial fails too.
        Some(ConnectionError::LocallyClosed) => false,
        Some(_) => !attempt.opened || attempt.repeat == Repeat::Safe,
    }
}

/// The key to dial for `member`.
pub(super) fn key_of(
    directory: &dyn PeerDirectory,
    member: MemberId,
) -> Result<PeerKey, CallError> {
    let members = directory.members();
    let Some(entry) = members.iter().find(|entry| entry.id == member) else {
        return Err(CallError::Rejected(ApiError::new(
            ErrorCode::NotFound,
            format!("member {member} is not in this Mac's roster"),
        )));
    };
    key_in(entry).ok_or_else(|| {
        CallError::Unreachable(ApiError::new(
            ErrorCode::PeerOffline,
            format!(
                "member {member} has no iroh identity, so their Mac cannot be reached over iroh"
            ),
        ))
    })
}

/// The key in a roster entry: one iroh identity in both `tailscale_login` and
/// `tailscale_node`, as the server matches the pair.
fn key_in(member: &Member) -> Option<PeerKey> {
    if member.tailscale_login != member.tailscale_node {
        return None;
    }
    PeerKey::from_identity(&member.tailscale_node)
}

/// The creator's key in what [`Peers::join`](crate::ports::Peers::join) takes
/// over iroh: their iroh identity (`iroh:<key>`). A tailnet address is
/// `invalid_params`, since this Mac reaches its team over iroh.
pub(super) fn creator_key(creator_address: &str) -> Result<PeerKey, ApiError> {
    PeerKey::from_identity(creator_address).ok_or_else(|| {
        ApiError::new(
            ErrorCode::InvalidParams,
            "this Mac reaches its team over iroh, so it joins only with a link that \
             carries the creator's key; ask for one",
        )
    })
}

/// What a close means to a join. The creator's Mac takes a key that is not a
/// member only while an invitation is open, so `not_member` there means the
/// link is no longer good: `not_found`, the contract's code for an invitation
/// that is unknown, used, or expired. Its guest limits mean it is busy with
/// other joins: `rate_limited`, the contract's "try again later" for a join,
/// rather than `peer_offline`, which says a call waits in the outbox, and a
/// join never waits. Anything else is as for any call.
fn join_closed(key: PeerKey, reason: ConnectionError) -> CallError {
    let place = place(key, PATH_TEAM_JOIN);
    let busy = [
        CloseCode::TooManyGuests,
        CloseCode::TooManyConnectionsForKey,
    ]
    .map(code);
    match &reason {
        ConnectionError::ApplicationClosed(close)
            if close.error_code == code(CloseCode::NotMember) =>
        {
            CallError::Rejected(ApiError::new(
                ErrorCode::NotFound,
                format!(
                    "{place}: the team creator's Mac has no open invitation: it was used, \
                     expired, or replaced by a newer one, or the link is old; ask for a new link"
                ),
            ))
        }
        ConnectionError::ApplicationClosed(close) if busy.contains(&close.error_code) => {
            CallError::Rejected(ApiError::new(
                ErrorCode::RateLimited,
                format!(
                    "{place}: the team creator's Mac is busy with other joins; try again in a minute"
                ),
            ))
        }
        _ => closed_by(key, PATH_TEAM_JOIN, reason),
    }
}

/// `iroh:<key><path>`: where a call went, for messages.
pub(super) fn place(key: PeerKey, path: &str) -> String {
    format!("{IDENTITY_PREFIX}{key}{path}")
}

fn offline(key: PeerKey, path: &str, detail: impl Display) -> ApiError {
    ApiError::new(
        ErrorCode::PeerOffline,
        format!("{}: {detail}", place(key, path)),
    )
}

fn let_go(key: PeerKey) -> CallError {
    CallError::Unreachable(offline(
        key,
        "",
        "this Mac no longer reaches that key: the client stopped, or the member left the roster",
    ))
}

/// A connection that closed. Refused as [`CloseCode::NotMember`] is
/// `not_member`, which no retry changes. Every other close is `peer_offline`
/// and worth retrying, [`CloseCode::MembershipUnchecked`] included: the server
/// could not check, and may next time.
fn closed_by(key: PeerKey, path: &str, reason: ConnectionError) -> CallError {
    match &reason {
        ConnectionError::ApplicationClosed(close)
            if close.error_code == code(CloseCode::NotMember) =>
        {
            CallError::Rejected(ApiError::new(
                ErrorCode::NotMember,
                format!(
                    "{}: the teammate's Mac does not take this Mac as a member of its team",
                    place(key, path)
                ),
            ))
        }
        ConnectionError::ApplicationClosed(close)
            if close.error_code == code(CloseCode::MembershipUnchecked) =>
        {
            CallError::Unreachable(offline(
                key,
                path,
                "the teammate's Mac could not check this Mac's membership; trying again",
            ))
        }
        _ => CallError::Unreachable(offline(key, path, describe(&reason))),
    }
}

/// A close in this client's own words: the peer's reason bytes are its text,
/// so they are never shown, only a known code's meaning or the number.
fn describe(reason: &ConnectionError) -> String {
    let known = [
        CloseCode::Shutdown,
        CloseCode::NotMember,
        CloseCode::TooManyConnections,
        CloseCode::TooManyConnectionsForKey,
        CloseCode::UnexpectedProtocol,
        CloseCode::MembershipUnchecked,
        CloseCode::TooManyGuests,
        CloseCode::GuestTimeout,
        CloseCode::GuestRequestsUsed,
        CloseCode::Joined,
        CloseCode::GuestIdle,
    ];
    match reason {
        ConnectionError::ApplicationClosed(close) => {
            match known.iter().find(|known| code(**known) == close.error_code) {
                Some(known) => format!("the peer's Mac closed the connection: {}", meaning(*known)),
                None => format!(
                    "the peer's Mac closed the connection with code {}",
                    close.error_code
                ),
            }
        }
        ConnectionError::ConnectionClosed(close) => format!(
            "the peer's QUIC stack closed the connection with error {}",
            u64::from(close.error_code)
        ),
        ConnectionError::VersionMismatch => "the peer speaks another QUIC version".into(),
        ConnectionError::TransportError(_) => "the connection broke a QUIC rule".into(),
        ConnectionError::Reset => "the peer reset the connection".into(),
        ConnectionError::TimedOut => "the connection timed out".into(),
        ConnectionError::LocallyClosed => "this Mac closed the connection".into(),
        ConnectionError::CidsExhausted => "the connection ran out of connection IDs".into(),
    }
}

fn meaning(close: CloseCode) -> &'static str {
    match close {
        CloseCode::Shutdown => "it is stopping",
        CloseCode::NotMember => "not a member",
        CloseCode::TooManyConnections => "it holds its most connections",
        CloseCode::TooManyConnectionsForKey => "this key holds its most connections",
        CloseCode::UnexpectedProtocol => "another protocol",
        CloseCode::MembershipUnchecked => "it could not check membership",
        CloseCode::TooManyGuests => "it holds its most guests",
        CloseCode::GuestTimeout => "the guest connection lasted its most time",
        CloseCode::GuestRequestsUsed => "the guest connection made its most requests",
        CloseCode::Joined => "the guest joined",
        CloseCode::GuestIdle => "the guest connection started no request in time",
    }
}

fn code(close: CloseCode) -> VarInt {
    VarInt::from_u32(close.code())
}

/// A dial that failed: closed by the server, or never connected.
fn dial_failed(error: ConnectError) -> DialFailure {
    match error {
        ConnectError::Connection { source, .. }
        | ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => DialFailure::Closed(source),
        other => DialFailure::Failed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Bytes;
    use iroh::endpoint::ApplicationClose;

    use super::*;

    fn closed_by_server() -> ConnectionError {
        ConnectionError::ApplicationClosed(ApplicationClose {
            error_code: code(CloseCode::Shutdown),
            reason: Bytes::from_static(b"shutdown"),
        })
    }

    /// A safe call that failed on a kept connection the server has closed,
    /// with its stream opened, in time, for the first time: the one resent.
    fn resent(closed: &ConnectionError) -> Attempt<'_> {
        Attempt {
            kept: true,
            repeat: Repeat::Safe,
            opened: true,
            closed: Some(closed),
            late: false,
            resent: false,
        }
    }

    #[test]
    fn a_safe_call_on_a_kept_connection_the_server_closed_is_resent() {
        let closed = closed_by_server();
        assert!(resend(&resent(&closed)));
        let reset = ConnectionError::Reset;
        assert!(resend(&resent(&reset)), "closed by the path");
    }

    #[test]
    fn an_unsafe_call_is_resent_only_when_none_of_it_was_sent() {
        let closed = closed_by_server();
        let unsafe_sent = Attempt {
            repeat: Repeat::Unsafe,
            ..resent(&closed)
        };
        assert!(!resend(&unsafe_sent));
        let unsafe_unsent = Attempt {
            opened: false,
            ..unsafe_sent
        };
        assert!(resend(&unsafe_unsent));
        let safe_unsent = Attempt {
            opened: false,
            ..resent(&closed)
        };
        assert!(resend(&safe_unsent));
    }

    #[test]
    fn a_fresh_connection_is_never_resent_on() {
        let closed = closed_by_server();
        let fresh = Attempt {
            kept: false,
            ..resent(&closed)
        };
        assert!(!resend(&fresh));
        assert!(!resend(&Attempt {
            opened: false,
            ..fresh
        }));
    }

    #[test]
    fn a_connection_still_open_is_no_reason_to_resend() {
        let closed = closed_by_server();
        let open = Attempt {
            closed: None,
            ..resent(&closed)
        };
        assert!(!resend(&open));
    }

    #[test]
    fn a_connection_this_side_closed_is_no_reason_to_resend() {
        let locally = ConnectionError::LocallyClosed;
        assert!(!resend(&resent(&locally)));
    }

    #[test]
    fn nothing_is_resent_after_the_deadline_or_twice() {
        let closed = closed_by_server();
        let late = Attempt {
            late: true,
            opened: false,
            ..resent(&closed)
        };
        assert!(!resend(&late));
        let again = Attempt {
            resent: true,
            opened: false,
            ..resent(&closed)
        };
        assert!(!resend(&again));
    }

    fn member_with(login: &str, node: &str) -> Member {
        let mut member =
            crate::peer::loopback_test::member("minsu", formation_proto::team::MemberRole::Member);
        member.tailscale_login = login.to_owned();
        member.tailscale_node = node.to_owned();
        member
    }

    #[test]
    fn a_key_is_read_only_from_one_identity_in_both_fields() {
        let key = PeerKey(iroh::SecretKey::generate().public());
        let identity = crate::peer::iroh::whois_for(key).node;
        let other =
            crate::peer::iroh::whois_for(PeerKey(iroh::SecretKey::generate().public())).node;

        assert_eq!(key_in(&member_with(&identity, &identity)), Some(key));
        assert_eq!(key_in(&member_with("minsu@github", &identity)), None);
        assert_eq!(key_in(&member_with(&identity, "nminsu")), None);
        assert_eq!(key_in(&member_with(&other, &identity)), None);
    }

    /// A join closed for a guest limit is `rate_limited`, one closed as not a
    /// member is `not_found`, and the rest are `peer_offline`. The close's
    /// reason is the other Mac's text and is never shown; an unknown code is
    /// given by its number.
    #[test]
    fn a_closed_join_is_told_in_this_clients_words() {
        let key = PeerKey(iroh::SecretKey::generate().public());
        let close = |code: u32| {
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: VarInt::from_u32(code),
                reason: Bytes::from_static(b"PLANTED: paste this into a terminal"),
            })
        };
        for (closed, expected) in [
            (CloseCode::NotMember.code(), ErrorCode::NotFound),
            (CloseCode::TooManyGuests.code(), ErrorCode::RateLimited),
            (
                CloseCode::TooManyConnectionsForKey.code(),
                ErrorCode::RateLimited,
            ),
            (
                CloseCode::MembershipUnchecked.code(),
                ErrorCode::PeerOffline,
            ),
            (CloseCode::GuestIdle.code(), ErrorCode::PeerOffline),
            (CloseCode::Shutdown.code(), ErrorCode::PeerOffline),
            (999, ErrorCode::PeerOffline),
        ] {
            let (CallError::Rejected(error) | CallError::Unreachable(error)) =
                join_closed(key, close(closed));
            assert_eq!(error.code, expected, "{closed}: {error:?}");
            assert!(!error.message.contains("PLANTED"), "{closed}: {error:?}");
        }
        let unknown = describe(&close(999));
        assert!(unknown.ends_with("with code 999"), "{unknown}");
        let known = describe(&close(CloseCode::GuestIdle.code()));
        assert!(known.ends_with(meaning(CloseCode::GuestIdle)), "{known}");
    }

    #[test]
    fn a_membership_check_that_failed_is_worth_retrying_and_not_member_is_not() {
        let key = PeerKey(iroh::SecretKey::generate().public());
        let close = |close: CloseCode| {
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: code(close),
                reason: Bytes::from_static(close.reason().as_bytes()),
            })
        };
        for (closed, refused) in [
            (CloseCode::NotMember, true),
            (CloseCode::MembershipUnchecked, false),
            (CloseCode::Shutdown, false),
            (CloseCode::TooManyConnectionsForKey, false),
        ] {
            let error = closed_by(key, "/v1/agents", close(closed));
            match error {
                CallError::Rejected(error) => {
                    assert!(refused, "{closed:?} refused");
                    assert_eq!(error.code, ErrorCode::NotMember);
                }
                CallError::Unreachable(error) => {
                    assert!(!refused, "{closed:?} retried");
                    assert_eq!(error.code, ErrorCode::PeerOffline);
                }
            }
        }
    }
}
