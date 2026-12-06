//! The peer server over iroh, on loopback with no relay and no address lookup:
//! admission, limits, revocation, timeouts and shutdown.

use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::atomic::AtomicUsize;
use std::time::{Instant, SystemTime};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::Method;
use futures_util::StreamExt;
use iroh::SecretKey;
use iroh::endpoint::{ApplicationClose, ConnectError, ConnectingError, ConnectionError};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use formation_proto::ask::Question;
use formation_proto::common::{AgentId, MemberId, QuestionId, Timestamp};
use formation_proto::peer::{
    AgentsResponse, PATH_AGENTS, PATH_ASK, PATH_EVENTS, PATH_REQUESTS, PATH_TEAM, PATH_TEAM_JOIN,
    PeerAsk, PeerAskAccepted, PeerEvent, PeerJoin, PeerQuestionAction, RosterResponse,
    SharedAgentView,
};
use formation_proto::policy::{Caller, PolicyVerdict, ToolCall, Visibility};
use formation_proto::team::{Invitation, Member, MemberRole};

use super::super::routes::Identified;
use super::*;
use crate::peer::iroh::{Discovery, endpoint_builder};
use crate::peer::iroh_spike::{request, websocket};
use crate::peer::loopback_test::{Roster, TestAsk, TestPolicy, agent, member, peer_ask};
use crate::peer::outbox::now;
use crate::policy::TeamPolicy;
use crate::ports::{TeamRecord, ToolContext};
use crate::team::{
    IrohSelf, JoinLimit, LocalIdentity, TailnetSelf, TeamConfig, TeamJoinEndpoint, TeamService,
    forward_roster, system_clock,
};
use crate::testkit::collab::{FakePeers, MemoryCollabStore, samples};
use crate::testkit::{MemoryStore, RecordingEventSink};

const WAIT: Duration = Duration::from_secs(20);

type Reply = io::Result<(StatusCode, Bytes)>;

async fn within<F: Future>(step: &str, future: F) -> F::Output {
    tokio::time::timeout(WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("{step} did not finish within {WAIT:?}"))
}

/// An endpoint on loopback only, with no relay and no address lookup.
async fn endpoint() -> Endpoint {
    bind(endpoint_builder(SecretKey::generate(), Discovery::None)).await
}

async fn bind(builder: iroh::endpoint::Builder) -> Endpoint {
    let builder = builder
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .expect("loopback address");
    within("bind", builder.bind()).await.expect("bind")
}

/// A member whose identity is `endpoint`'s key.
fn member_of(endpoint: &Endpoint, login: &str) -> Member {
    let whois = whois_for(PeerKey(endpoint.id()));
    Member {
        tailscale_login: whois.login,
        tailscale_node: whois.node,
        ..member(login, MemberRole::Member)
    }
}

/// This Mac: its endpoint, roster, doubles, and server. Change the doubles
/// before [`Mac::serve`]; the server reads the roster when it starts.
struct Mac {
    endpoint: Endpoint,
    me: Member,
    roster: Arc<Roster>,
    policy: Arc<TestPolicy>,
    /// What the server authenticates with; `policy` unless a test swaps it.
    authority: Arc<dyn Policy>,
    asked: Arc<TestAsk>,
    ask: Arc<dyn AskEndpoints>,
    hub: PeerEventHub,
    api: Option<IrohPeerApi>,
}

impl Mac {
    async fn start(config: IrohApiConfig, teammates: &[&Member]) -> Self {
        let mut mac = Self::new(teammates).await;
        mac.serve(config);
        mac
    }

    async fn new(teammates: &[&Member]) -> Self {
        Self::on(endpoint().await, teammates)
    }

    fn on(endpoint: Endpoint, teammates: &[&Member]) -> Self {
        let me = member_of(&endpoint, "dohyeon");
        let mut members = vec![me.clone()];
        members.extend(teammates.iter().map(|member| (*member).clone()));
        let roster = Arc::new(Roster {
            me: me.id,
            members: Mutex::new(members),
            addresses: Mutex::new(HashMap::new()),
        });
        let policy = Arc::new(TestPolicy {
            roster: roster.clone(),
            shared: agent(me.id, "api"),
            private: AgentId::generate(),
        });
        let hub = PeerEventHub::new();
        let asked = Arc::new(TestAsk {
            hub: hub.clone(),
            questions: Mutex::new(HashMap::new()),
            calls: Mutex::new(0),
        });
        Self {
            endpoint,
            me,
            roster,
            authority: policy.clone(),
            policy,
            ask: asked.clone(),
            asked,
            hub,
            api: None,
        }
    }

    fn deps(&self) -> IrohApiDeps {
        IrohApiDeps {
            policy: self.authority.clone(),
            team: self.roster.clone(),
            join: None,
            ask: Some(self.ask.clone()),
            requests: None,
            hub: self.hub.clone(),
        }
    }

    fn serve(&mut self, config: IrohApiConfig) {
        let api = IrohPeerApi::serve(self.endpoint.clone(), config, self.deps()).expect("serve");
        self.api = Some(api);
    }

    fn stats(&self) -> IrohApiStats {
        self.api.as_ref().expect("serving").stats()
    }

    async fn connect(&self, client: &Endpoint) -> Connection {
        within("connect", client.connect(self.endpoint.addr(), ALPN))
            .await
            .expect("connect")
    }

    /// Removes `member` and tells the hub, as the team module does.
    fn remove(&self, member: &Member) {
        self.roster.remove_member(member.id, now()).expect("remove");
        self.hub.publish_all(PeerEvent::Roster {
            members: TeamRepo::members(self.roster.as_ref()).expect("members"),
            version: 0,
        });
    }

    /// Shuts the server down and closes every endpoint.
    async fn stop(mut self, clients: impl IntoIterator<Item = Endpoint>) {
        if let Some(api) = self.api.take() {
            within("shutdown", api.shutdown()).await;
        }
        for client in clients {
            within("client close", client.close()).await;
        }
        within("close", self.endpoint.close()).await;
    }
}

/// How the server closed a connection `client` opened to it, at once or
/// right after the handshake.
async fn refusal(client: &Endpoint, server: &Endpoint) -> ApplicationClose {
    let error = match within("connect", client.connect(server.addr(), ALPN)).await {
        Ok(connection) => within("the close", connection.closed()).await,
        Err(error) => connect_error(error),
    };
    application_close(error)
}

fn connect_error(error: ConnectError) -> ConnectionError {
    match error {
        ConnectError::Connection { source, .. } => source,
        ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => source,
        other => panic!("the connection failed otherwise: {other}"),
    }
}

fn application_close(error: ConnectionError) -> ApplicationClose {
    match error {
        ConnectionError::ApplicationClosed(close) => close,
        other => panic!("expected the server to close the connection, got {other}"),
    }
}

async fn closed_with(connection: &Connection) -> ApplicationClose {
    application_close(within("the connection's close", connection.closed()).await)
}

fn assert_closed_with(close: &ApplicationClose, code: CloseCode) {
    assert_eq!(close.error_code, VarInt::from_u32(code.code()), "{close}");
    assert_eq!(close.reason.as_ref(), code.reason().as_bytes(), "{close}");
}

async fn agents(connection: &Connection) -> Reply {
    let call = request(connection, Method::GET, PATH_AGENTS, None);
    within("GET /v1/agents", call).await
}

async fn ask(connection: &Connection, ask: &PeerAsk) -> Reply {
    let body = serde_json::to_value(ask).expect("JSON");
    let call = request(connection, Method::POST, PATH_ASK, Some(&body));
    within("POST /v1/ask", call).await
}

fn status(reply: Reply) -> StatusCode {
    reply.expect("an answer").0
}

fn error_code(body: &[u8]) -> ErrorCode {
    let body: PeerErrorBody = serde_json::from_slice(body).expect("an error body");
    body.error.code
}

// ---------------------------------------------------------------------------
// Doubles
// ---------------------------------------------------------------------------

/// Takes every question, tells the test, and answers only when released.
struct HeldAsk {
    arrived: mpsc::UnboundedSender<QuestionId>,
    release: Semaphore,
}

impl HeldAsk {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<QuestionId>) {
        let (arrived, arrivals) = mpsc::unbounded_channel();
        let held = Arc::new(Self {
            arrived,
            release: Semaphore::new(0),
        });
        (held, arrivals)
    }
}

#[async_trait]
impl AskEndpoints for HeldAsk {
    async fn ask(&self, _caller: Caller, ask: PeerAsk) -> Result<PeerAskAccepted> {
        let _ = self.arrived.send(ask.question_id);
        self.release.acquire().await.expect("open").forget();
        Ok(PeerAskAccepted {
            question_id: ask.question_id,
        })
    }

    async fn question_action(
        &self,
        _member: MemberId,
        _question_id: QuestionId,
        _action: PeerQuestionAction,
    ) -> Result<Question> {
        Err(ApiError::new(ErrorCode::NotFound, "not used here"))
    }
}

/// [`TestPolicy`], whose `authenticate` tells the test it was entered and
/// waits until the gate opens; once open it stays open.
struct GatedPolicy {
    inner: Arc<TestPolicy>,
    entered: mpsc::UnboundedSender<()>,
    gate: Semaphore,
}

#[async_trait]
impl Policy for GatedPolicy {
    async fn authenticate(&self, whois: &WhoIs) -> Result<MemberId> {
        let _ = self.entered.send(());
        drop(self.gate.acquire().await.expect("open"));
        self.inner.authenticate(whois).await
    }
    async fn visible_agents(&self, caller: &Caller) -> Result<Vec<SharedAgentView>> {
        self.inner.visible_agents(caller).await
    }
    async fn check_ask(
        &self,
        caller: &Caller,
        target: &formation_proto::ask::AskTarget,
    ) -> Result<()> {
        self.inner.check_ask(caller, target).await
    }
    async fn check_request(&self, caller: &Caller, agent_id: AgentId) -> Result<()> {
        self.inner.check_request(caller, agent_id).await
    }
    async fn visibility(&self, agent_id: AgentId) -> Result<Visibility> {
        self.inner.visibility(agent_id).await
    }
    async fn evaluate(&self, context: &ToolContext, call: &ToolCall) -> Result<PolicyVerdict> {
        self.inner.evaluate(context, call).await
    }
}

/// [`TestPolicy`], whose `authenticate` fails with an internal error, as a
/// store that cannot be read does, while `failing` is set.
struct FailingPolicy {
    inner: Arc<TestPolicy>,
    failing: std::sync::atomic::AtomicBool,
}

impl FailingPolicy {
    fn new(inner: Arc<TestPolicy>, failing: bool) -> Arc<Self> {
        Arc::new(Self {
            inner,
            failing: std::sync::atomic::AtomicBool::new(failing),
        })
    }

    fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }
}

#[async_trait]
impl Policy for FailingPolicy {
    async fn authenticate(&self, whois: &WhoIs) -> Result<MemberId> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "the store is unreadable",
            ));
        }
        self.inner.authenticate(whois).await
    }
    async fn visible_agents(&self, caller: &Caller) -> Result<Vec<SharedAgentView>> {
        self.inner.visible_agents(caller).await
    }
    async fn check_ask(
        &self,
        caller: &Caller,
        target: &formation_proto::ask::AskTarget,
    ) -> Result<()> {
        self.inner.check_ask(caller, target).await
    }
    async fn check_request(&self, caller: &Caller, agent_id: AgentId) -> Result<()> {
        self.inner.check_request(caller, agent_id).await
    }
    async fn visibility(&self, agent_id: AgentId) -> Result<Visibility> {
        self.inner.visibility(agent_id).await
    }
    async fn evaluate(&self, context: &ToolContext, call: &ToolCall) -> Result<PolicyVerdict> {
        self.inner.evaluate(context, call).await
    }
}

// ---------------------------------------------------------------------------
// Calls from members
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_member_lists_the_agents_the_policy_gives_them() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;

    let (status, body) = agents(&connection).await.expect("an answer");

    assert_eq!(status, StatusCode::OK);
    let agents: AgentsResponse = serde_json::from_slice(&body).expect("agents");
    assert_eq!(agents.agents, vec![mac.policy.shared.clone()]);
    let stats = mac.stats();
    assert_eq!((stats.connections_admitted, stats.streams_served), (1, 1));
    assert!(stats.address_retries >= 1, "the first address was retried");
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_members_question_reaches_the_handler_as_that_member() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;
    let question = peer_ask(mac.me.id, mac.policy.shared.agent_id);

    let (status, body) = ask(&connection, &question).await.expect("an answer");

    assert_eq!(status, StatusCode::ACCEPTED);
    let accepted: PeerAskAccepted = serde_json::from_slice(&body).expect("accepted");
    assert_eq!(accepted.question_id, question.question_id);
    let asked = lock(&mac.asked.questions)
        .get(&question.question_id)
        .cloned()
        .expect("the handler saw the question");
    assert_eq!(asked.asker, minsu.id, "Caller::Member with minsu's ID");
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_members_at_once_each_reach_the_handler_as_themselves() {
    let (a, b) = (endpoint().await, endpoint().await);
    let (minsu, jisoo) = (member_of(&a, "minsu"), member_of(&b, "jisoo"));
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu, &jisoo]).await;
    let (to_a, to_b) = tokio::join!(mac.connect(&a), mac.connect(&b));

    let mut sent = Vec::new();
    for _ in 0..3 {
        let from_a = peer_ask(mac.me.id, mac.policy.shared.agent_id);
        let from_b = peer_ask(mac.me.id, mac.policy.shared.agent_id);
        let (a_reply, b_reply) = tokio::join!(ask(&to_a, &from_a), ask(&to_b, &from_b));
        assert_eq!(status(a_reply), StatusCode::ACCEPTED);
        assert_eq!(status(b_reply), StatusCode::ACCEPTED);
        sent.push((from_a.question_id, minsu.id));
        sent.push((from_b.question_id, jisoo.id));
    }

    let questions = lock(&mac.asked.questions).clone();
    for (question_id, asker) in sent {
        assert_eq!(questions[&question_id].asker, asker);
    }
    mac.stop([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_events_socket_opens_with_the_presence_hello() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;

    let mut socket = within("WS /v1/events", websocket(&connection, PATH_EVENTS))
        .await
        .expect("upgrade");
    let first = within("the hello", socket.next()).await;

    let Some(Ok(Message::Text(text))) = first else {
        panic!("expected a text message, got {first:?}");
    };
    let event: PeerEvent = serde_json::from_str(text.as_str()).expect("an event");
    let PeerEvent::Presence { presence } = event else {
        panic!("expected the presence hello, got {event:?}");
    };
    assert_eq!(presence.member_id, mac.me.id);
    assert!(presence.online);
    assert_eq!(presence.agents, vec![mac.policy.shared.clone()]);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_over_iroh_answers_not_found() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;
    let join = serde_json::to_value(PeerJoin {
        code: "fmn1-ok".into(),
        github_login: "jisoo".into(),
        display_name: "Jisoo".into(),
    })
    .expect("JSON");

    let call = request(&connection, Method::POST, PATH_TEAM_JOIN, Some(&join));
    let (status, body) = within("POST /v1/team/join", call).await.expect("an answer");

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), ErrorCode::NotFound);
    mac.stop([client]).await;
}

/// The real policy and the in-memory collaboration store from the testkit: a
/// member recorded with the `iroh:` identity in both Tailscale fields is
/// served, and a key the store does not hold is refused.
#[tokio::test(flavor = "multi_thread")]
async fn the_team_policy_serves_a_member_recorded_with_the_iroh_identity() {
    let server = endpoint().await;
    let client = endpoint().await;
    let stranger = endpoint().await;
    let collab = Arc::new(MemoryCollabStore::new());
    let mut me = samples::member("dohyeon", MemberRole::Creator);
    let whois = whois_for(PeerKey(server.id()));
    (me.tailscale_login, me.tailscale_node) = (whois.login, whois.node);
    let mut minsu = samples::member("minsu", MemberRole::Member);
    let whois = whois_for(PeerKey(client.id()));
    (minsu.tailscale_login, minsu.tailscale_node) = (whois.login, whois.node);
    collab.put_member(&me).expect("put");
    collab.put_member(&minsu).expect("put");
    collab.set_me(me.id).expect("me");
    let deps = IrohApiDeps {
        policy: Arc::new(TeamPolicy::new(
            collab.clone(),
            Arc::new(MemoryStore::default()),
        )),
        team: collab.clone(),
        join: None,
        ask: None,
        requests: None,
        hub: PeerEventHub::new(),
    };
    let api = IrohPeerApi::serve(server.clone(), IrohApiConfig::default(), deps).expect("serve");

    let connection = within("connect", client.connect(server.addr(), ALPN))
        .await
        .expect("connect");
    let call = request(&connection, Method::GET, PATH_TEAM, None);
    let (status, body) = within("GET /v1/team", call).await.expect("an answer");
    assert_eq!(status, StatusCode::OK);
    let roster: RosterResponse = serde_json::from_slice(&body).expect("roster");
    assert_eq!(roster.members.len(), 2);

    let close = refusal(&stranger, &server).await;
    assert_closed_with(&close, CloseCode::NotMember);

    within("shutdown", api.shutdown()).await;
    for endpoint in [client, stranger, server] {
        within("close", endpoint.close()).await;
    }
}

// ---------------------------------------------------------------------------
// Admission
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_is_closed_out_before_any_stream() {
    let stranger = endpoint().await;
    let mac = Mac::start(IrohApiConfig::default(), &[]).await;

    let close = refusal(&stranger, &mac.endpoint).await;

    assert_closed_with(&close, CloseCode::NotMember);
    let stats = mac.stats();
    assert_eq!(stats.refused_not_member, 1);
    assert_eq!(stats.connections_admitted, 0);
    assert_eq!(stats.streams_served, 0);
    mac.stop([stranger]).await;
}

/// The policy here blocks every call until its gate opens, which it never
/// does: the stranger is refused by the in-memory roster set alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_is_refused_without_a_policy_call() {
    let stranger = endpoint().await;
    let mut mac = Mac::new(&[]).await;
    let (entered, mut entries) = mpsc::unbounded_channel();
    mac.authority = Arc::new(GatedPolicy {
        inner: mac.policy.clone(),
        entered,
        gate: Semaphore::new(0),
    });
    mac.serve(IrohApiConfig::default());

    let close = refusal(&stranger, &mac.endpoint).await;

    assert_closed_with(&close, CloseCode::NotMember);
    assert!(entries.try_recv().is_err(), "the policy was asked");
    mac.stop([stranger]).await;
}

/// A member in the roster set whose check fails is not told it is out of
/// the team: the close says to try again.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_whose_membership_cannot_be_checked_is_closed_as_unchecked() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mut mac = Mac::new(&[&minsu]).await;
    mac.authority = FailingPolicy::new(mac.policy.clone(), true);
    mac.serve(IrohApiConfig::default());

    let close = refusal(&client, &mac.endpoint).await;

    assert_closed_with(&close, CloseCode::MembershipUnchecked);
    let stats = mac.stats();
    assert_eq!(stats.refused_unchecked, 1);
    assert_eq!(stats.refused_not_member, 0);
    assert_eq!(stats.connections_admitted, 0);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_whose_recheck_fails_is_closed_as_unchecked() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mut mac = Mac::new(&[&minsu]).await;
    let policy = FailingPolicy::new(mac.policy.clone(), false);
    mac.authority = policy.clone();
    mac.serve(IrohApiConfig::default());
    let connection = mac.connect(&client).await;
    assert_eq!(status(agents(&connection).await), StatusCode::OK);

    policy.fail(true);
    mac.hub.recheck_members();

    assert_closed_with(
        &closed_with(&connection).await,
        CloseCode::MembershipUnchecked,
    );
    let stats = mac.stats();
    assert_eq!(stats.closed_unchecked, 1);
    assert_eq!(stats.closed_not_member, 0);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn this_macs_own_member_is_refused_at_admission() {
    let client = endpoint().await;
    let mut mac = Mac::new(&[]).await;
    let whois = whois_for(PeerKey(client.id()));
    let own = Member {
        tailscale_login: whois.login,
        tailscale_node: whois.node,
        ..mac.me.clone()
    };
    mac.roster.put_member(&own).expect("put");
    mac.serve(IrohApiConfig::default());

    let close = refusal(&client, &mac.endpoint).await;

    assert_closed_with(&close, CloseCode::NotMember);
    assert_eq!(mac.stats().streams_served, 0);
    mac.stop([client]).await;
}

/// With [`endpoint_builder`] the server offers only [`ALPN`], so TLS refuses
/// another ALPN before the server sees the connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_with_another_alpn_fails_and_the_server_keeps_accepting() {
    let stranger = endpoint().await;
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;

    let other = within(
        "connect with another ALPN",
        stranger.connect(mac.endpoint.addr(), b"another-protocol/0"),
    )
    .await;
    assert!(other.is_err(), "a connection with another ALPN succeeded");

    let connection = mac.connect(&client).await;
    assert_eq!(status(agents(&connection).await), StatusCode::OK);
    mac.stop([stranger, client]).await;
}

/// An endpoint that offers another ALPN as well, against `serve`'s advice:
/// the server closes such a connection itself.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_closes_a_connection_that_negotiated_another_alpn() {
    let other_alpn = b"another-protocol/0";
    let builder = endpoint_builder(SecretKey::generate(), Discovery::None)
        .alpns(vec![ALPN.to_vec(), other_alpn.to_vec()]);
    let mut mac = Mac::on(bind(builder).await, &[]);
    mac.serve(IrohApiConfig::default());
    let client = endpoint().await;

    let error = match within("connect", client.connect(mac.endpoint.addr(), other_alpn)).await {
        Ok(connection) => within("the close", connection.closed()).await,
        Err(error) => connect_error(error),
    };

    assert_closed_with(&application_close(error), CloseCode::UnexpectedProtocol);
    assert_eq!(mac.stats().handshake_failures, 1);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn handshakes_over_their_limit_are_refused() {
    let held = endpoint().await;
    let late = endpoint().await;
    let (minsu, jisoo) = (member_of(&held, "minsu"), member_of(&late, "jisoo"));
    let mut mac = Mac::new(&[&minsu, &jisoo]).await;
    let (entered, mut entries) = mpsc::unbounded_channel();
    let gated = Arc::new(GatedPolicy {
        inner: mac.policy.clone(),
        entered,
        gate: Semaphore::new(0),
    });
    mac.authority = gated.clone();
    mac.serve(IrohApiConfig {
        max_handshakes: 1,
        ..IrohApiConfig::default()
    });

    // The first connection holds the only slot while its admission waits.
    let first = mac.connect(&held).await;
    within("the first admission", entries.recv()).await;
    let refused = within("connect", late.connect(mac.endpoint.addr(), ALPN)).await;
    let error = match refused {
        Ok(connection) => within("the refusal", connection.closed()).await,
        Err(error) => connect_error(error),
    };
    assert!(
        matches!(error, ConnectionError::ConnectionClosed(_)),
        "expected a QUIC refusal, got {error}"
    );
    assert_eq!(mac.stats().refused_handshake_limit, 1);

    gated.gate.add_permits(1);
    assert_eq!(status(agents(&first).await), StatusCode::OK);
    let second = mac.connect(&late).await;
    assert_eq!(status(agents(&second).await), StatusCode::OK);
    mac.stop([held, late]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_connection_from_one_key_over_its_limit_is_closed() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let config = IrohApiConfig {
        max_connections_per_key: 1,
        ..IrohApiConfig::default()
    };
    let mac = Mac::start(config, &[&minsu]).await;
    let first = mac.connect(&client).await;
    assert_eq!(status(agents(&first).await), StatusCode::OK);

    let close = refusal(&client, &mac.endpoint).await;

    assert_closed_with(&close, CloseCode::TooManyConnectionsForKey);
    assert_eq!(status(agents(&first).await), StatusCode::OK);
    assert_eq!(mac.stats().refused_over_limit, 1);
    mac.stop([client]).await;
}

/// The first connection's slot comes back once it closes. The server learns of
/// the close on its own time, so attempts in between may still be refused;
/// the test retries until one is admitted, and would time out if the slot
/// never came back.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_connection_gives_its_slot_back() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let config = IrohApiConfig {
        max_connections_per_key: 1,
        ..IrohApiConfig::default()
    };
    let mac = Mac::start(config, &[&minsu]).await;
    let first = mac.connect(&client).await;
    assert_eq!(status(agents(&first).await), StatusCode::OK);

    first.close(VarInt::from_u32(0), b"done");
    let answered = within("a second admission", async {
        loop {
            let Ok(connection) = client.connect(mac.endpoint.addr(), ALPN).await else {
                continue;
            };
            let call = request(&connection, Method::GET, PATH_AGENTS, None);
            if let Ok((status, _)) = call.await {
                break status;
            }
        }
    })
    .await;

    assert_eq!(answered, StatusCode::OK);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_over_the_servers_limit_is_closed() {
    let (a, b) = (endpoint().await, endpoint().await);
    let (minsu, jisoo) = (member_of(&a, "minsu"), member_of(&b, "jisoo"));
    let config = IrohApiConfig {
        max_connections: 1,
        ..IrohApiConfig::default()
    };
    let mac = Mac::start(config, &[&minsu, &jisoo]).await;
    let first = mac.connect(&a).await;
    assert_eq!(status(agents(&first).await), StatusCode::OK);

    let close = refusal(&b, &mac.endpoint).await;

    assert_closed_with(&close, CloseCode::TooManyConnections);
    assert_eq!(status(agents(&first).await), StatusCode::OK);
    mac.stop([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_with_a_zero_limit_or_timeout_is_refused() {
    let mac = Mac::new(&[]).await;
    for (config, field) in [
        (
            IrohApiConfig {
                max_connections: 0,
                ..IrohApiConfig::default()
            },
            "max_connections",
        ),
        (
            IrohApiConfig {
                request_timeout: Duration::ZERO,
                ..IrohApiConfig::default()
            },
            "request_timeout",
        ),
        (
            IrohApiConfig {
                guest_first_request: Duration::ZERO,
                ..IrohApiConfig::default()
            },
            "guest_first_request",
        ),
    ] {
        let Err(error) = IrohPeerApi::serve(mac.endpoint.clone(), config, mac.deps()) else {
            panic!("a zero {field} was accepted");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains(field), "{error}");
    }
    mac.stop([]).await;
}

// ---------------------------------------------------------------------------
// Revocation
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_members_idle_connection_is_closed_on_the_roster_change() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;
    assert_eq!(status(agents(&connection).await), StatusCode::OK);

    mac.remove(&minsu);

    assert_closed_with(&closed_with(&connection).await, CloseCode::NotMember);
    assert_eq!(mac.stats().closed_not_member, 1);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_member_loses_the_events_socket_and_the_connection() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;
    let mut socket = within("WS /v1/events", websocket(&connection, PATH_EVENTS))
        .await
        .expect("upgrade");
    within("the hello", socket.next()).await;

    mac.remove(&minsu);

    // The socket ends with its close frame or with its connection, whichever
    // reaches the client first.
    loop {
        match within("the socket's end", socket.next()).await {
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            Some(Ok(_)) => {}
        }
    }
    assert_closed_with(&closed_with(&connection).await, CloseCode::NotMember);
    assert!(agents(&connection).await.is_err(), "a later call failed");
    mac.stop([client]).await;
}

// ---------------------------------------------------------------------------
// Streams and calls
// ---------------------------------------------------------------------------

/// No API tells when a stream the peer opened has reached the server before
/// the server accepts it, so the second request is given a round trip on
/// another connection to arrive; a server that took it would have its handler
/// entered by then. Lifting the limit makes this test fail.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_over_the_connections_limit_waits_for_a_free_slot() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let (held, mut arrivals) = HeldAsk::new();
    let mut mac = Mac::new(&[&minsu]).await;
    mac.ask = held.clone();
    mac.serve(IrohApiConfig {
        max_streams_per_connection: 1,
        ..IrohApiConfig::default()
    });
    let connection = mac.connect(&client).await;
    let first = peer_ask(mac.me.id, mac.policy.shared.agent_id);
    let second = peer_ask(mac.me.id, mac.policy.shared.agent_id);

    let first_call = tokio::spawn({
        let (connection, first) = (connection.clone(), first.clone());
        async move { ask(&connection, &first).await }
    });
    let reached = within("the first question", arrivals.recv()).await;
    assert_eq!(reached, Some(first.question_id));
    let second_call = tokio::spawn({
        let (connection, second) = (connection.clone(), second.clone());
        async move { ask(&connection, &second).await }
    });
    let other = mac.connect(&client).await;
    assert_eq!(status(agents(&other).await), StatusCode::OK);
    assert!(arrivals.try_recv().is_err(), "the second question got in");
    assert_eq!(
        mac.stats().streams_served,
        2,
        "the first call and the probe"
    );

    held.release.add_permits(1);
    let answered = within("the first call", first_call).await.expect("task");
    assert_eq!(status(answered), StatusCode::ACCEPTED);
    let reached = within("the second question", arrivals.recv()).await;
    assert_eq!(reached, Some(second.question_id));
    held.release.add_permits(1);
    let answered = within("the second call", second_call).await.expect("task");
    assert_eq!(status(answered), StatusCode::ACCEPTED);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_without_a_request_head_ends_after_the_timeout() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let timeout = Duration::from_millis(500);
    let config = IrohApiConfig {
        header_read_timeout: timeout,
        ..IrohApiConfig::default()
    };
    let mac = Mac::start(config, &[&minsu]).await;
    let connection = mac.connect(&client).await;

    // QUIC shows the server a stream only once data arrives, so this one
    // sends the start of a head and stops.
    let (mut send, mut recv) = within("open", connection.open_bi()).await.expect("open");
    let started = Instant::now();
    within("write", send.write_all(b"GET /v1/agents HTTP/1.1\r\n"))
        .await
        .expect("write");
    assert_eq!(status(agents(&connection).await), StatusCode::OK);
    let rest = within("the stalled stream's end", recv.read_to_end(1024))
        .await
        .expect("a clean end");

    assert!(rest.is_empty(), "no answer");
    assert!(started.elapsed() >= timeout);
    assert_eq!(mac.stats().header_timeouts, 1);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_whose_body_never_comes_gets_408_and_shutdown_stays_short() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let limit = Duration::from_millis(500);
    let grace = Duration::from_secs(2);
    let mut mac = Mac::start(
        IrohApiConfig {
            request_timeout: limit,
            shutdown_grace: grace,
            ..IrohApiConfig::default()
        },
        &[&minsu],
    )
    .await;
    let connection = mac.connect(&client).await;

    let (mut send, mut recv) = within("open", connection.open_bi()).await.expect("open");
    let started = Instant::now();
    let head = "POST /v1/ask HTTP/1.1\r\nhost: formation-peer\r\n\
                content-type: application/json\r\ncontent-length: 100\r\n\r\n";
    within("write", send.write_all(head.as_bytes()))
        .await
        .expect("write");
    let answer = within("the answer", recv.read_to_end(64 * 1024))
        .await
        .expect("an answer, then the end");

    assert!(started.elapsed() >= limit);
    let answer = String::from_utf8_lossy(&answer);
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert!(answer.contains("peer_offline"), "{answer}");
    assert_eq!(mac.stats().request_timeouts, 1);
    let api = mac.api.take().expect("serving");
    tokio::time::timeout(grace, api.shutdown())
        .await
        .expect("shutdown within the grace period");
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_with_a_call_stuck_in_a_handler_returns_after_the_grace_period() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let (held, mut arrivals) = HeldAsk::new();
    let grace = Duration::from_millis(300);
    let mut mac = Mac::new(&[&minsu]).await;
    mac.ask = held;
    mac.serve(IrohApiConfig {
        shutdown_grace: grace,
        ..IrohApiConfig::default()
    });
    let connection = mac.connect(&client).await;
    let question = peer_ask(mac.me.id, mac.policy.shared.agent_id);
    let stuck = tokio::spawn({
        let connection = connection.clone();
        async move { ask(&connection, &question).await }
    });
    within("the question", arrivals.recv()).await;

    let started = Instant::now();
    let api = mac.api.take().expect("serving");
    within("shutdown", api.shutdown()).await;

    assert!(started.elapsed() >= grace);
    assert_closed_with(&closed_with(&connection).await, CloseCode::Shutdown);
    let call = within("the stuck call", stuck).await.expect("task");
    assert!(call.is_err(), "the stuck call failed");
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_closes_the_connections_and_leaves_the_endpoint_open() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mut mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;
    assert_eq!(status(agents(&connection).await), StatusCode::OK);

    let api = mac.api.take().expect("serving");
    within("shutdown", api.shutdown()).await;

    assert_closed_with(&closed_with(&connection).await, CloseCode::Shutdown);
    assert!(!mac.endpoint.is_closed());
    mac.serve(IrohApiConfig::default());
    let again = mac.connect(&client).await;
    assert_eq!(status(agents(&again).await), StatusCode::OK);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_server_closes_its_connections() {
    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mut mac = Mac::start(IrohApiConfig::default(), &[&minsu]).await;
    let connection = mac.connect(&client).await;
    assert_eq!(status(agents(&connection).await), StatusCode::OK);

    drop(mac.api.take());

    assert_closed_with(&closed_with(&connection).await, CloseCode::Shutdown);
    mac.stop([client]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_the_iroh_caller_is_not_identified_by_its_address() {
    let mac = Mac::new(&[]).await;
    let (_stop, stopped) = watch::channel(false);
    let state = api_state(mac.deps(), Duration::from_secs(15), stopped);
    let parts = |caller: Option<IrohCaller>| {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 7413));
        let mut request = Request::builder()
            .uri(PATH_AGENTS)
            .extension(ConnectInfo(address));
        if let Some(caller) = caller {
            request = request.extension(caller);
        }
        request.body(()).expect("request").into_parts().0
    };

    let refused = Identified::from_request_parts(&mut parts(None), &state).await;
    let Err(error) = refused else {
        panic!("an address identified a caller on the iroh server");
    };
    assert_eq!(error.0.code, ErrorCode::NotMember);

    let whois = whois_for(PeerKey(mac.endpoint.id()));
    let caller = Some(IrohCaller(whois.clone()));
    let identified = Identified::from_request_parts(&mut parts(caller), &state).await;
    assert_eq!(identified.ok().map(|identified| identified.0), Some(whois));
    mac.stop([]).await;
}

// ---------------------------------------------------------------------------
// Guests (TASK-047)
// ---------------------------------------------------------------------------

/// The guest router has only the join route, so even a member's identity
/// reaches nothing else through it, while the member router serves it. A
/// stranger alone could not show the difference: the member router refuses a
/// stranger too.
#[tokio::test(flavor = "multi_thread")]
async fn the_guest_router_serves_nothing_but_joining_whoever_calls() {
    use hyper::service::Service as _;

    let client = endpoint().await;
    let minsu = member_of(&client, "minsu");
    let mac = Mac::new(&[&minsu]).await;
    let (_stop, stopped) = watch::channel(false);
    let state = api_state(mac.deps(), Duration::from_secs(15), stopped);
    let caller = IrohCaller(whois_for(PeerKey(client.id())));
    let answer = |router: Router, method: Method, path: &str| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .extension(caller.clone())
            .body(Body::empty())
            .expect("request");
        TowerToHyperService::new(router).call(request)
    };

    let member = answer(routes::router(state.clone()), Method::GET, PATH_AGENTS)
        .await
        .expect("an answer");
    assert_eq!(member.status(), StatusCode::OK, "a member's own router");
    for (method, path) in [
        (Method::GET, PATH_AGENTS),
        (Method::GET, PATH_TEAM),
        (Method::GET, PATH_EVENTS),
        (Method::GET, PATH_TEAM_JOIN),
    ] {
        let reply = answer(guest_router(state.clone()), method.clone(), path)
            .await
            .expect("an answer");
        assert_eq!(reply.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
    mac.stop([client]).await;
}

/// This Mac over iroh, for the team service.
struct IrohMe {
    identity: String,
}

impl LocalIdentity for IrohMe {
    fn tailnet_self(&self) -> Result<TailnetSelf> {
        Err(ApiError::new(
            ErrorCode::Internal,
            "Tailscale is not running",
        ))
    }

    fn github_login(&self) -> Result<String> {
        Ok("dohyeon".into())
    }

    fn iroh_self(&self) -> Result<Option<IrohSelf>> {
        Ok(Some(IrohSelf {
            identity: self.identity.clone(),
        }))
    }
}

/// This Mac on the tailnet, with no iroh key.
struct TailnetMe;

impl LocalIdentity for TailnetMe {
    fn tailnet_self(&self) -> Result<TailnetSelf> {
        Ok(TailnetSelf {
            whois: WhoIs {
                login: "dohyeon@example.com".into(),
                node: "nDOHYEON".into(),
            },
            host: "dohyeon-mbp.tail0000.ts.net".into(),
        })
    }

    fn github_login(&self) -> Result<String> {
        Ok("dohyeon".into())
    }

    fn iroh_self(&self) -> Result<Option<IrohSelf>> {
        Ok(None)
    }
}

/// [`TeamJoinEndpoint`], counting the calls that reach it and holding each
/// at a gate while the gate is shut. The join runs in a task of its own, as
/// the blocking pool runs it in formationd, so a caller that goes away does
/// not stop it.
struct CountedJoin {
    inner: Arc<TeamJoinEndpoint<MemoryCollabStore>>,
    calls: AtomicUsize,
    open: watch::Sender<bool>,
    entered: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl JoinEndpoint for CountedJoin {
    async fn join(&self, whois: WhoIs, join: PeerJoin) -> Result<PeerJoinAccepted> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.entered.send(());
        let mut open = self.open.subscribe();
        let inner = self.inner.clone();
        let task = tokio::spawn(async move {
            let _ = open.wait_for(|open| *open).await;
            inner.join(whois, join).await
        });
        task.await.expect("the join's task")
    }
}

/// The team repo the server reads, failing one named read while told to.
struct FlakyTeam {
    inner: Arc<MemoryCollabStore>,
    failing: Mutex<Option<&'static str>>,
}

impl FlakyTeam {
    fn fail(&self, read: Option<&'static str>) {
        *lock(&self.failing) = read;
    }

    fn check(&self, read: &str) -> Result<()> {
        match *lock(&self.failing) {
            Some(failing) if failing == read => {
                Err(ApiError::new(ErrorCode::Internal, "the database is locked"))
            }
            _ => Ok(()),
        }
    }
}

impl TeamRepo for FlakyTeam {
    fn me(&self) -> Result<Option<MemberId>> {
        self.inner.me()
    }

    fn set_me(&self, id: MemberId) -> Result<()> {
        self.inner.set_me(id)
    }

    fn team(&self) -> Result<Option<TeamRecord>> {
        self.check("team")?;
        self.inner.team()
    }

    fn put_team(&self, team: Option<&TeamRecord>) -> Result<()> {
        self.inner.put_team(team)
    }

    fn members(&self) -> Result<Vec<Member>> {
        self.inner.members()
    }

    fn member(&self, id: MemberId) -> Result<Option<Member>> {
        self.inner.member(id)
    }

    fn member_by_tailscale(&self, login: &str) -> Result<Option<Member>> {
        self.check("member_by_tailscale")?;
        self.inner.member_by_tailscale(login)
    }

    fn put_member(&self, member: &Member) -> Result<()> {
        self.inner.put_member(member)
    }

    fn remove_member(&self, id: MemberId, at: Timestamp) -> Result<()> {
        self.inner.remove_member(id, at)
    }

    fn put_invitation(&self, invitation: &Invitation) -> Result<()> {
        self.inner.put_invitation(invitation)
    }

    fn invitation_by_code(&self, code: &str) -> Result<Option<Invitation>> {
        self.check("invitation_by_code")?;
        self.inner.invitation_by_code(code)
    }

    fn creator_key(&self) -> Result<Option<String>> {
        self.check("creator_key")?;
        self.inner.creator_key()
    }

    fn put_team_with_key(&self, team: &TeamRecord, creator_key: &str) -> Result<()> {
        self.inner.put_team_with_key(team, creator_key)
    }
}

/// How the creator's team was made, as the server sees it.
#[derive(Clone, Copy)]
enum Founded {
    /// Over iroh with this endpoint's key: the one case guests come in.
    HereOverIroh,
    /// Over iroh with another key, as before this Mac's key was recreated.
    WithAnotherKey,
    OnTheTailnet,
}

struct Setup {
    config: IrohApiConfig,
    join_limit: JoinLimit,
    founded: Founded,
    serves_joins: bool,
}

impl Setup {
    fn new(config: IrohApiConfig) -> Self {
        Self {
            config,
            join_limit: JoinLimit::default(),
            founded: Founded::HereOverIroh,
            serves_joins: true,
        }
    }
}

/// The creator's Mac as formationd runs it over iroh: the team service, the
/// real policy, in-memory stores, `forward_roster` into the hub, and join and
/// ask handlers that count their calls.
struct Creator {
    endpoint: Endpoint,
    team: Arc<TeamService<MemoryCollabStore>>,
    collab: Arc<MemoryCollabStore>,
    /// What the server reads the team through.
    store: Arc<FlakyTeam>,
    joins: Arc<CountedJoin>,
    /// One message each time a join reaches the handler.
    entered: tokio::sync::Mutex<mpsc::UnboundedReceiver<()>>,
    /// One message after each roster change has reached the hub.
    rosters: tokio::sync::Mutex<mpsc::UnboundedReceiver<()>>,
    asked: Arc<TestAsk>,
    hub: PeerEventHub,
    forward: tokio::task::JoinHandle<()>,
    api: Option<IrohPeerApi>,
}

impl Creator {
    async fn start(config: IrohApiConfig) -> Self {
        Self::with(Setup::new(config)).await
    }

    async fn with_limit(config: IrohApiConfig, join_limit: JoinLimit) -> Self {
        Self::with(Setup {
            join_limit,
            ..Setup::new(config)
        })
        .await
    }

    async fn with(setup: Setup) -> Self {
        let endpoint = endpoint().await;
        let collab = Arc::new(MemoryCollabStore::new());
        let identity: Arc<dyn LocalIdentity> = match setup.founded {
            Founded::HereOverIroh => Arc::new(IrohMe {
                identity: whois_for(PeerKey(endpoint.id())).node,
            }),
            Founded::WithAnotherKey => Arc::new(IrohMe {
                identity: whois_for(PeerKey(SecretKey::generate().public())).node,
            }),
            Founded::OnTheTailnet => Arc::new(TailnetMe),
        };
        let team = Arc::new(TeamService::new(
            collab.clone(),
            identity,
            Arc::new(FakePeers::new(MemberId::generate())),
            Arc::new(RecordingEventSink::default()),
            system_clock(),
            TeamConfig {
                join_limit: setup.join_limit,
                ..TeamConfig::default()
            },
        ));
        team.create(Some("Dohyeon")).expect("create");
        let hub = PeerEventHub::new();
        let (roster_tx, rosters) = mpsc::unbounded_channel();
        let forward = forward_roster(team.clone(), hub.clone(), move || {
            let _ = roster_tx.send(());
        });
        let asked = Arc::new(TestAsk {
            hub: hub.clone(),
            questions: Mutex::new(HashMap::new()),
            calls: Mutex::new(0),
        });
        let (entered_tx, entered) = mpsc::unbounded_channel();
        let joins = Arc::new(CountedJoin {
            inner: Arc::new(TeamJoinEndpoint::new(team.clone())),
            calls: AtomicUsize::new(0),
            open: watch::Sender::new(true),
            entered: entered_tx,
        });
        let store = Arc::new(FlakyTeam {
            inner: collab.clone(),
            failing: Mutex::new(None),
        });
        let join: Option<Arc<dyn JoinEndpoint>> = if setup.serves_joins {
            Some(joins.clone())
        } else {
            None
        };
        let deps = IrohApiDeps {
            policy: Arc::new(TeamPolicy::new(
                collab.clone(),
                Arc::new(MemoryStore::default()),
            )),
            team: store.clone(),
            join,
            ask: Some(asked.clone()),
            requests: None,
            hub: hub.clone(),
        };
        let api = IrohPeerApi::serve(endpoint.clone(), setup.config, deps).expect("serve");
        Self {
            endpoint,
            team,
            collab,
            store,
            joins,
            entered: tokio::sync::Mutex::new(entered),
            rosters: tokio::sync::Mutex::new(rosters),
            asked,
            hub,
            forward,
            api: Some(api),
        }
    }

    /// A new invitation's code.
    fn invite(&self) -> String {
        self.team.invite().expect("invite").code
    }

    fn stats(&self) -> IrohApiStats {
        self.api.as_ref().expect("serving").stats()
    }

    fn joins(&self) -> usize {
        self.joins.calls.load(Ordering::SeqCst)
    }

    /// Joins that reach the handler wait until [`Creator::release_joins`].
    fn hold_joins(&self) {
        self.joins.open.send_replace(false);
    }

    fn release_joins(&self) {
        self.joins.open.send_replace(true);
    }

    /// Until the next join reaches the handler.
    async fn join_entered(&self) {
        let mut entered = self.entered.lock().await;
        within("a join reaching the handler", entered.recv())
            .await
            .expect("the join handler");
    }

    /// Until the next roster change has reached the hub.
    async fn roster_changed(&self) {
        let mut rosters = self.rosters.lock().await;
        within("a roster change", rosters.recv())
            .await
            .expect("forward_roster");
    }

    /// Until `ended` guest connections in all have given their slots back.
    async fn guests_ended(&self, ended: u64) {
        within("the guest slot given back", async {
            while self.stats().guests_ended < ended {
                tokio::task::yield_now().await;
            }
        })
        .await;
    }

    /// A member whose key is `client`'s, put straight into the roster.
    fn add_member(&self, client: &Endpoint, login: &str) {
        self.collab
            .put_member(&member_of(client, login))
            .expect("put");
        self.hub.recheck_members();
    }

    async fn connect(&self, client: &Endpoint) -> Connection {
        within("connect", client.connect(self.endpoint.addr(), ALPN))
            .await
            .expect("connect")
    }

    async fn stop(mut self, clients: impl IntoIterator<Item = Endpoint>) {
        self.forward.abort();
        if let Some(api) = self.api.take() {
            within("shutdown", api.shutdown()).await;
        }
        for client in clients {
            within("client close", client.close()).await;
        }
        within("close", self.endpoint.close()).await;
    }
}

async fn join(connection: &Connection, code: &str, github_login: &str) -> Reply {
    let body = serde_json::to_value(PeerJoin {
        code: code.into(),
        github_login: github_login.into(),
        display_name: github_login.into(),
    })
    .expect("JSON");
    let call = request(connection, Method::POST, PATH_TEAM_JOIN, Some(&body));
    within("POST /v1/team/join", call).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_is_a_guest_only_while_an_invitation_is_open() {
    let stranger = endpoint().await;
    let creator = Creator::start(IrohApiConfig::default()).await;

    assert_closed_with(
        &refusal(&stranger, &creator.endpoint).await,
        CloseCode::NotMember,
    );
    assert_eq!(creator.stats().guests_admitted, 0);

    creator.invite();
    let guest = creator.connect(&stranger).await;
    let (status, body) = join(&guest, "0000-0000", "eve").await.expect("an answer");

    assert_eq!(status, StatusCode::NOT_FOUND, "the join handler answered");
    assert_eq!(error_code(&body), ErrorCode::NotFound);
    let stats = creator.stats();
    assert_eq!((stats.guests_admitted, stats.connections_admitted), (1, 0));
    assert_eq!(stats.refused_not_member, 1);
    assert_eq!(creator.joins(), 1);
    creator.stop([stranger]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_reaches_nothing_but_the_join_endpoint() {
    let stranger = endpoint().await;
    let config = IrohApiConfig {
        guest_requests: 16,
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.invite();
    let guest = creator.connect(&stranger).await;
    let me = creator.team.team().expect("team").expect("a team").me;
    let ask = serde_json::to_value(peer_ask(me, AgentId::generate())).expect("JSON");
    let action = serde_json::json!({"action": "cancel"});
    let question = format!("/v1/questions/{}/action", QuestionId::generate());
    let calls = [
        (Method::GET, PATH_AGENTS, None),
        (Method::POST, PATH_ASK, Some(&ask)),
        (Method::GET, PATH_TEAM, None),
        (Method::GET, PATH_EVENTS, None),
        (Method::POST, question.as_str(), Some(&action)),
        (Method::POST, PATH_REQUESTS, Some(&ask)),
        (Method::GET, PATH_TEAM_JOIN, None),
        (Method::DELETE, PATH_AGENTS, None),
        (Method::GET, "/v1/no-such-endpoint", None),
    ];

    for (method, path, body) in calls {
        let reply = within(path, request(&guest, method.clone(), path, body)).await;
        let (status, reply) = reply.expect("an answer");
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(error_code(&reply), ErrorCode::NotMember, "{method} {path}");
    }
    match within("WS /v1/events", websocket(&guest, PATH_EVENTS)).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        other => panic!("expected 403, got {other:?}"),
    }

    assert_eq!(creator.joins(), 0, "the join handler saw nothing");
    assert_eq!(
        *lock(&creator.asked.calls),
        0,
        "the ask handler saw nothing"
    );
    assert_eq!(creator.stats().streams_served, 0, "no member stream");
    creator.stop([stranger]).await;
}

/// Each stranger has a key of its own, so only the limit for all callers
/// together counts them.
#[tokio::test(flavor = "multi_thread")]
async fn wrong_codes_count_against_the_limit_for_all_callers_and_then_a_right_code_is_rate_limited()
{
    let limit = JoinLimit {
        per_caller: 100,
        total: 2,
        window: Duration::from_secs(600),
    };
    let creator = Creator::with_limit(IrohApiConfig::default(), limit).await;
    let code = creator.invite();
    let mut clients = Vec::new();
    for login in ["eve", "mallory"] {
        let stranger = endpoint().await;
        let guest = creator.connect(&stranger).await;
        let (status, body) = join(&guest, "0000-0000", login).await.expect("an answer");
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error_code(&body), ErrorCode::NotFound);
        clients.push(stranger);
    }
    let invitee = endpoint().await;
    let guest = creator.connect(&invitee).await;

    let (status, body) = join(&guest, &code, "minsu").await.expect("an answer");

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&body), ErrorCode::RateLimited);
    clients.push(invitee);
    creator.stop(clients).await;
}

/// Every guest slot is taken, none by a guest with a request in flight: the
/// newcomer takes the oldest guest's slot, and the oldest is closed. A
/// member's connection is no guest's to take.
#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_replaces_the_oldest_guest_with_no_request_in_flight() {
    let (member, first, second, third) = (
        endpoint().await,
        endpoint().await,
        endpoint().await,
        endpoint().await,
    );
    let config = IrohApiConfig {
        max_guests: 2,
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.add_member(&member, "minsu");
    let to_member = creator.connect(&member).await;
    assert_eq!(status(agents(&to_member).await), StatusCode::OK);
    creator.invite();
    // Each answered, so each holds its slot before the next arrives.
    let oldest = creator.connect(&first).await;
    assert_eq!(status(agents(&oldest).await), StatusCode::FORBIDDEN);
    let newer = creator.connect(&second).await;
    assert_eq!(status(agents(&newer).await), StatusCode::FORBIDDEN);

    let newest = creator.connect(&third).await;

    assert_eq!(status(agents(&newest).await), StatusCode::FORBIDDEN);
    assert_closed_with(&closed_with(&oldest).await, CloseCode::TooManyGuests);
    let still = status(agents(&newer).await);
    assert_eq!(still, StatusCode::FORBIDDEN, "the newer guest stays");
    let stats = creator.stats();
    assert_eq!((stats.guests_admitted, stats.guests_replaced), (3, 1));
    assert_eq!(stats.refused_guest_limit, 0);
    assert_eq!(status(agents(&to_member).await), StatusCode::OK);
    assert_eq!(creator.stats().connections_admitted, 1);
    creator.stop([member, first, second, third]).await;
}

/// A guest whose join is being handled keeps its slot: with every slot held
/// so, the newcomer is refused, and the join still gets its answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_is_refused_while_every_guest_has_a_request_in_flight() {
    let (member, invitee, stranger) = (endpoint().await, endpoint().await, endpoint().await);
    let config = IrohApiConfig {
        max_guests: 1,
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.add_member(&member, "minsu");
    let to_member = creator.connect(&member).await;
    let code = creator.invite();
    creator.hold_joins();
    let busy = creator.connect(&invitee).await;
    let call = {
        let busy = busy.clone();
        tokio::spawn(async move { join(&busy, &code, "jiwoo").await })
    };
    creator.join_entered().await;

    let close = refusal(&stranger, &creator.endpoint).await;

    assert_closed_with(&close, CloseCode::TooManyGuests);
    let stats = creator.stats();
    assert_eq!((stats.refused_guest_limit, stats.guests_replaced), (1, 0));
    assert_eq!(status(agents(&to_member).await), StatusCode::OK);
    creator.release_joins();
    let (status_code, _) = within("the held join", call)
        .await
        .expect("the call's task")
        .expect("an answer");
    assert_eq!(status_code, StatusCode::OK);
    assert_closed_with(&closed_with(&busy).await, CloseCode::Joined);
    creator.stop([member, invitee, stranger]).await;
}

/// A guest has `guest_first_request` to start a request. The one admitted
/// later is closed later, so when it is closed the other's time has passed
/// too, and the other, which started one, is still served.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_starts_no_request_in_time_is_closed_and_one_that_did_stays() {
    let (member, busy, idle) = (endpoint().await, endpoint().await, endpoint().await);
    let config = IrohApiConfig {
        guest_first_request: Duration::from_millis(300),
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.add_member(&member, "minsu");
    let to_member = creator.connect(&member).await;
    creator.invite();
    let started = creator.connect(&busy).await;
    assert_eq!(status(agents(&started).await), StatusCode::FORBIDDEN);
    let doing_nothing = creator.connect(&idle).await;

    assert_closed_with(&closed_with(&doing_nothing).await, CloseCode::GuestIdle);

    let again = status(agents(&started).await);
    assert_eq!(again, StatusCode::FORBIDDEN, "the guest that started stays");
    let stats = creator.stats();
    assert_eq!((stats.guests_idle, stats.guest_timeouts), (1, 0));
    assert_eq!(status(agents(&to_member).await), StatusCode::OK);
    creator.stop([member, busy, idle]).await;
}

/// With one guest slot, each way a guest ends gives the slot back: the next
/// guest is admitted without replacing anyone. The server counts an ending
/// after closing, so the test waits for the count before the next guest.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_slot_is_free_again_after_every_way_a_guest_ends() {
    let config = IrohApiConfig {
        max_guests: 1,
        guest_requests: 2,
        guest_first_request: Duration::from_secs(1),
        guest_timeout: Duration::from_secs(3),
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    let code = creator.invite();
    let mut clients = Vec::new();
    let mut ended = 0;

    // Starting no request in time.
    let client = endpoint().await;
    let guest = creator.connect(&client).await;
    assert_closed_with(&closed_with(&guest).await, CloseCode::GuestIdle);
    ended += 1;
    creator.guests_ended(ended).await;
    clients.push(client);

    // Lasting `guest_timeout`.
    let client = endpoint().await;
    let guest = creator.connect(&client).await;
    assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);
    assert_closed_with(&closed_with(&guest).await, CloseCode::GuestTimeout);
    ended += 1;
    creator.guests_ended(ended).await;
    clients.push(client);

    // Making its last request.
    let client = endpoint().await;
    let guest = creator.connect(&client).await;
    for _ in 0..2 {
        assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);
    }
    assert_closed_with(&closed_with(&guest).await, CloseCode::GuestRequestsUsed);
    ended += 1;
    creator.guests_ended(ended).await;
    clients.push(client);

    // Going away.
    let client = endpoint().await;
    let guest = creator.connect(&client).await;
    assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);
    guest.close(VarInt::from_u32(0), b"bye");
    ended += 1;
    creator.guests_ended(ended).await;
    clients.push(client);

    // Joining.
    let client = endpoint().await;
    let guest = creator.connect(&client).await;
    let (status_code, _) = join(&guest, &code, "minsu").await.expect("an answer");
    assert_eq!(status_code, StatusCode::OK);
    assert_closed_with(&closed_with(&guest).await, CloseCode::Joined);
    ended += 1;
    creator.guests_ended(ended).await;
    clients.push(client);

    creator.invite();
    let client = endpoint().await;
    let guest = creator.connect(&client).await;
    assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);
    let stats = creator.stats();
    assert_eq!(stats.guests_admitted, 6);
    assert_eq!((stats.guests_replaced, stats.refused_guest_limit), (0, 0));
    clients.push(client);
    creator.stop(clients).await;
}

/// Guests come only to a team this Mac created over iroh with the key it
/// serves with: an open invitation on a team created with another key, or on
/// the tailnet, lets no stranger in.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_team_created_over_iroh_with_this_key_takes_guests() {
    for founded in [Founded::WithAnotherKey, Founded::OnTheTailnet] {
        let stranger = endpoint().await;
        let creator = Creator::with(Setup {
            founded,
            ..Setup::new(IrohApiConfig::default())
        })
        .await;
        creator.invite();

        let close = refusal(&stranger, &creator.endpoint).await;

        assert_closed_with(&close, CloseCode::NotMember);
        let stats = creator.stats();
        assert_eq!((stats.guests_admitted, stats.refused_not_member), (0, 1));
        assert_eq!(creator.joins(), 0);
        creator.stop([stranger]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_join_handler_an_open_invitation_admits_no_guest() {
    let stranger = endpoint().await;
    let creator = Creator::with(Setup {
        serves_joins: false,
        ..Setup::new(IrohApiConfig::default())
    })
    .await;
    creator.invite();

    let close = refusal(&stranger, &creator.endpoint).await;

    assert_closed_with(&close, CloseCode::NotMember);
    assert_eq!(creator.stats().guests_admitted, 0);
    creator.stop([stranger]).await;
}

/// A store that cannot be read is no answer: the stranger is told to try
/// again, not that there is no invitation.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_check_that_cannot_read_the_store_closes_as_unchecked() {
    let stranger = endpoint().await;
    let creator = Creator::start(IrohApiConfig::default()).await;
    creator.invite();

    for read in [
        "creator_key",
        "team",
        "invitation_by_code",
        "member_by_tailscale",
    ] {
        creator.store.fail(Some(read));
        let close = refusal(&stranger, &creator.endpoint).await;
        assert_closed_with(&close, CloseCode::MembershipUnchecked);
    }
    let stats = creator.stats();
    assert_eq!((stats.refused_unchecked, stats.refused_not_member), (4, 0));
    assert_eq!(stats.guests_admitted, 0);

    creator.store.fail(None);
    let guest = creator.connect(&stranger).await;
    assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);
    assert_eq!(creator.stats().guests_admitted, 1);
    creator.stop([stranger]).await;
}

/// The server reads the invitation itself, not only whether the team names
/// one: an expired one (by the system clock) or a used one lets no stranger
/// in. A code replaced by a newer invitation is refused by the handler.
#[tokio::test(flavor = "multi_thread")]
async fn expired_used_and_replaced_invitations_admit_no_guest() {
    let (stranger, other) = (endpoint().await, endpoint().await);
    let creator = Creator::start(IrohApiConfig::default()).await;
    let invitation = |code: &str| {
        creator
            .collab
            .invitation_by_code(code)
            .expect("read")
            .expect("an invitation")
    };
    let past = Timestamp::from(SystemTime::from(now()) - Duration::from_secs(1));

    let first = creator.invite();
    creator
        .collab
        .put_invitation(&Invitation {
            expires_at: past,
            ..invitation(&first)
        })
        .expect("put");
    assert_closed_with(
        &refusal(&stranger, &creator.endpoint).await,
        CloseCode::NotMember,
    );

    let second = creator.invite();
    let guest = creator.connect(&stranger).await;
    let (status_code, body) = join(&guest, &first, "eve").await.expect("an answer");
    assert_eq!(status_code, StatusCode::NOT_FOUND, "the replaced code");
    assert_eq!(error_code(&body), ErrorCode::NotFound);

    creator
        .collab
        .put_invitation(&Invitation {
            used_by: Some(MemberId::generate()),
            used_at: Some(now()),
            ..invitation(&second)
        })
        .expect("put");
    let record = creator.collab.team().expect("read").expect("a team");
    assert_eq!(record.open_invitation.as_deref(), Some(second.as_str()));
    assert_closed_with(
        &refusal(&other, &creator.endpoint).await,
        CloseCode::NotMember,
    );
    assert_eq!(creator.stats().guests_admitted, 1);
    creator.stop([stranger, other]).await;
}

/// A removed member's key is a stranger's again: while an invitation is open
/// it may come in as a guest, and the code it joined with is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_member_is_a_guest_while_an_invitation_is_open_and_its_old_code_is_refused() {
    let minsu = endpoint().await;
    let creator = Creator::start(IrohApiConfig::default()).await;
    let first = creator.invite();
    let guest = creator.connect(&minsu).await;
    let (status_code, body) = join(&guest, &first, "minsu").await.expect("an answer");
    assert_eq!(status_code, StatusCode::OK);
    let accepted: PeerJoinAccepted = serde_json::from_slice(&body).expect("accepted");
    creator.roster_changed().await;
    creator.team.remove(accepted.member_id).expect("remove");
    creator.roster_changed().await;
    creator.invite();

    let guest = creator.connect(&minsu).await;
    let (status_code, body) = join(&guest, &first, "minsu").await.expect("an answer");

    assert_eq!(status_code, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), ErrorCode::NotFound);
    let stats = creator.stats();
    assert_eq!((stats.guests_admitted, stats.connections_admitted), (2, 0));
    creator.stop([minsu]).await;
}

/// A guest's connection is served by the guest router for its whole life: a
/// key that becomes a member another way meanwhile reaches nothing else on
/// it, while a new connection from that key is a member's.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_becomes_a_member_meanwhile_reaches_only_joining_on_that_connection() {
    let stranger = endpoint().await;
    let creator = Creator::start(IrohApiConfig::default()).await;
    creator.invite();
    let guest = creator.connect(&stranger).await;
    assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);

    creator.add_member(&stranger, "jiwoo");

    let (status_code, body) = agents(&guest).await.expect("an answer");
    assert_eq!(status_code, StatusCode::FORBIDDEN, "still a guest's router");
    assert_eq!(error_code(&body), ErrorCode::NotMember);
    let member = creator.connect(&stranger).await;
    assert_eq!(status(agents(&member).await), StatusCode::OK);
    assert_eq!(creator.stats().connections_admitted, 1);
    creator.stop([stranger]).await;
}

/// `guest_timeout` closes the guest while its join is in the handler. The
/// join still finishes, as the blocking pool runs it in formationd, so the
/// invitee's retry with the same link, from the same key, now comes as a
/// member and gets the same answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_join_cut_off_by_guest_timeout_still_finishes_and_the_retry_gets_the_same_answer() {
    let invitee = endpoint().await;
    let config = IrohApiConfig {
        guest_timeout: Duration::from_millis(500),
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    let code = creator.invite();
    creator.hold_joins();
    let guest = creator.connect(&invitee).await;
    let call = {
        let guest = guest.clone();
        let code = code.clone();
        tokio::spawn(async move { join(&guest, &code, "minsu").await })
    };
    creator.join_entered().await;

    assert_closed_with(&closed_with(&guest).await, CloseCode::GuestTimeout);
    let cut_off = within("the cut-off join", call)
        .await
        .expect("the call's task");
    assert!(cut_off.is_err(), "no answer: {cut_off:?}");
    creator.release_joins();
    creator.roster_changed().await;

    let member = creator.connect(&invitee).await;
    let (status_code, body) = join(&member, &code, "minsu").await.expect("an answer");

    assert_eq!(status_code, StatusCode::OK);
    let accepted: PeerJoinAccepted = serde_json::from_slice(&body).expect("accepted");
    let recorded = creator
        .collab
        .member_by_tailscale(&whois_for(PeerKey(invitee.id())).login)
        .expect("read")
        .expect("the invitee is a member");
    assert_eq!(accepted.member_id, recorded.id);
    let stats = creator.stats();
    assert_eq!((stats.guest_timeouts, stats.guests_joined), (1, 0));
    assert_eq!(stats.connections_admitted, 1);
    creator.stop([invitee]).await;
}

/// One request per guest stream: a second request sent on the same stream
/// behind the first is never read, so the handler sees one.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_request_pipelined_on_a_guest_stream_is_not_served() {
    let stranger = endpoint().await;
    let creator = Creator::start(IrohApiConfig::default()).await;
    creator.invite();
    let guest = creator.connect(&stranger).await;
    let body = serde_json::to_vec(&PeerJoin {
        code: "0000-0000".into(),
        github_login: "eve".into(),
        display_name: "eve".into(),
    })
    .expect("JSON");
    let mut one = format!(
        "POST {PATH_TEAM_JOIN} HTTP/1.1\r\nhost: formation\r\ncontent-type: application/json\r\n\
         content-length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    one.extend_from_slice(&body);
    let (mut send, mut recv) = within("open", guest.open_bi()).await.expect("open");

    within("write", send.write_all(&[one.as_slice(), &one].concat()))
        .await
        .expect("write");
    send.finish().expect("finish");
    let reply = within("the reply", recv.read_to_end(1 << 20))
        .await
        .expect("read");

    let text = String::from_utf8_lossy(&reply);
    assert_eq!(text.matches("HTTP/1.1 ").count(), 1, "{text}");
    assert!(text.starts_with("HTTP/1.1 404"), "{text}");
    assert_eq!(creator.joins(), 1);
    creator.stop([stranger]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_guest_connection_from_one_key_is_refused() {
    let stranger = endpoint().await;
    let creator = Creator::start(IrohApiConfig::default()).await;
    creator.invite();
    let first = creator.connect(&stranger).await;
    assert_eq!(status(agents(&first).await), StatusCode::FORBIDDEN);

    let close = refusal(&stranger, &creator.endpoint).await;

    assert_closed_with(&close, CloseCode::TooManyConnectionsForKey);
    assert_eq!(creator.stats().refused_guest_limit, 1);
    let again = status(agents(&first).await);
    assert_eq!(again, StatusCode::FORBIDDEN, "the first stays");
    creator.stop([stranger]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_request_after_guest_requests_is_not_served() {
    let stranger = endpoint().await;
    let config = IrohApiConfig {
        guest_requests: 2,
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.invite();
    let guest = creator.connect(&stranger).await;
    for _ in 0..2 {
        assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);
    }

    assert_closed_with(&closed_with(&guest).await, CloseCode::GuestRequestsUsed);
    assert!(
        agents(&guest).await.is_err(),
        "the third request is not served"
    );
    assert_eq!(creator.joins(), 0);
    creator.stop([stranger]).await;
}

/// Only a lower bound on the time is asserted, so a slow run cannot fail it;
/// `guest_first_request` is set far above `guest_timeout`, so neither guest
/// can be closed as idle first, however slow the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_is_closed_after_guest_timeout_whatever_it_is_doing() {
    let (member, idle, stalled) = (endpoint().await, endpoint().await, endpoint().await);
    let timeout = Duration::from_millis(400);
    let config = IrohApiConfig {
        guest_timeout: timeout,
        guest_first_request: Duration::from_secs(600),
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.add_member(&member, "minsu");
    let to_member = creator.connect(&member).await;
    creator.invite();
    let started = Instant::now();
    let doing_nothing = creator.connect(&idle).await;
    let stalling = creator.connect(&stalled).await;
    // The start of a request head, never finished.
    let (mut send, _recv) = within("open", stalling.open_bi()).await.expect("open");
    within("write", send.write_all(b"POST /v1/team/join HTTP/1.1\r\n"))
        .await
        .expect("write");

    for connection in [&doing_nothing, &stalling] {
        assert_closed_with(&closed_with(connection).await, CloseCode::GuestTimeout);
    }

    assert!(started.elapsed() >= timeout);
    assert_eq!(creator.stats().guest_timeouts, 2);
    let after = status(agents(&to_member).await);
    assert_eq!(after, StatusCode::OK, "a member stays");
    creator.stop([member, idle, stalled]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_takes_no_guest_slot_and_a_guest_takes_no_member_slot() {
    let (member, stranger) = (endpoint().await, endpoint().await);
    let config = IrohApiConfig {
        max_connections: 1,
        max_guests: 1,
        ..IrohApiConfig::default()
    };
    let creator = Creator::start(config).await;
    creator.add_member(&member, "minsu");
    creator.invite();
    let guest = creator.connect(&stranger).await;
    assert_eq!(status(agents(&guest).await), StatusCode::FORBIDDEN);

    let to_member = creator.connect(&member).await;

    assert_eq!(status(agents(&to_member).await), StatusCode::OK);
    let still = status(agents(&guest).await);
    assert_eq!(still, StatusCode::FORBIDDEN, "both stay");
    let stats = creator.stats();
    assert_eq!((stats.guests_admitted, stats.connections_admitted), (1, 1));
    assert_eq!(
        (stats.refused_over_limit, stats.refused_guest_limit),
        (0, 0)
    );
    creator.stop([member, stranger]).await;
}

/// The join's reply comes back, then the guest connection closes; the same
/// key connects again as a member, which is how a retry of the join gets the
/// same answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_joins_comes_back_as_a_member_and_its_retry_gets_the_same_answer() {
    let (invitee, impostor) = (endpoint().await, endpoint().await);
    let creator = Creator::start(IrohApiConfig::default()).await;
    let code = creator.invite();
    let guest = creator.connect(&invitee).await;

    let (status_code, body) = join(&guest, &code, "minsu").await.expect("an answer");

    assert_eq!(status_code, StatusCode::OK);
    let accepted: PeerJoinAccepted = serde_json::from_slice(&body).expect("accepted");
    assert_closed_with(&closed_with(&guest).await, CloseCode::Joined);
    assert_eq!(creator.stats().guests_joined, 1);
    let minsu = creator.collab.member(accepted.member_id).expect("read");
    let identity = whois_for(PeerKey(invitee.id()));
    assert_eq!(
        minsu.map(|m| (m.tailscale_login, m.tailscale_node)),
        Some((identity.login, identity.node))
    );

    let member = creator.connect(&invitee).await;
    let (status_code, body) = join(&member, &code, "minsu").await.expect("an answer");
    assert_eq!(status_code, StatusCode::OK);
    let again: PeerJoinAccepted = serde_json::from_slice(&body).expect("accepted");
    assert_eq!(again.member_id, accepted.member_id);
    assert_eq!(status(agents(&member).await), StatusCode::OK);
    assert_eq!(creator.stats().connections_admitted, 1);

    // Another key with the same GitHub login is a conflict, as on TCP.
    let code = creator.invite();
    let guest = creator.connect(&impostor).await;
    let (status_code, body) = join(&guest, &code, "minsu").await.expect("an answer");
    assert_eq!(status_code, StatusCode::CONFLICT);
    assert_eq!(error_code(&body), ErrorCode::Conflict);
    creator.stop([invitee, impostor]).await;
}
