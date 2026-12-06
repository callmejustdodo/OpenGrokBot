//! Two peer instances over loopback with a stub WhoIs (TASK-018 verification;
//! backend architecture, "Tests"): asks flow from A to B and back as events, the
//! outbox holds calls while B is down and delivers them once when it returns,
//! strangers get `403`, and a removed member is disconnected.
//!
//! Both instances run in this process on `127.0.0.1` with different ports. Every
//! connection comes from `127.0.0.1`, so each instance's stub WhoIs maps that
//! address to the other instance's member. The policy, roster, and ask and
//! request handlers are small doubles here; the real ones come with TASK-017,
//! TASK-019, and TASK-023.
//!
//! Each scenario in `scenarios` is written once and runs over TCP as the test
//! of its name and, with the `iroh` feature, over iroh as the test of that
//! name in `over_iroh` (TASK-052). There each instance is an iroh endpoint on
//! loopback serving `IrohPeerApi` and dialing with `PeerClient::new_iroh`,
//! the members' identities are their keys, and the endpoints find each other
//! through an in-memory lookup. A Mac that is down keeps its endpoint and
//! serves nothing on it, so a dial to it times out. The stranger and join
//! test stays TCP-only (see it); `iroh_only` tests what only the iroh
//! client has.

use std::collections::HashMap;
#[cfg(feature = "iroh")]
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::broadcast;

use formation_proto::agent::{AgentState, Avatar, HarnessKind};
use formation_proto::ask::{Answer, AskTarget, Question, QuestionStatus};
use formation_proto::common::{
    AgentId, AnswerId, ApiError, ChainId, ErrorCode, MemberId, QuestionId, RequestId, Timestamp,
};
use formation_proto::peer::{
    PATH_ASK, PeerAsk, PeerAskAccepted, PeerErrorBody, PeerEvent, PeerJoin, PeerJoinAccepted,
    PeerQuestionAction, PeerRequestCreate, SharedAgentView,
};
use formation_proto::policy::{Caller, Chain, PolicyVerdict, ToolCall, Visibility};
use formation_proto::request::{RequestStatus, WorkRequest};
use formation_proto::team::{Invitation, Member, MemberRole, WhoIs};

use super::api::{
    AskEndpoints, CallerIdentity, JoinEndpoint, PeerApi, PeerApiConfig, PeerApiDeps, PeerEventHub,
    RequestEndpoints, not_member,
};
#[cfg(feature = "iroh")]
use super::api::{IrohApiConfig, IrohApiDeps, IrohPeerApi};
use super::client::{PeerClient, PeerClientConfig, PeerDirectory};
use super::outbox::{MemoryOutboxStore, RetryPolicy, lock, now};
use crate::ports::{Peers, Policy, Result, TeamRepo, ToolContext};
#[cfg(feature = "iroh")]
use iroh::Endpoint;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const WAIT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Doubles
// ---------------------------------------------------------------------------

/// WhoIs answers by caller IP; an unknown IP is not a tailnet user.
#[derive(Default)]
struct StubWhoIs {
    answers: Mutex<HashMap<IpAddr, WhoIs>>,
}

impl StubWhoIs {
    fn set(&self, ip: IpAddr, whois: Option<WhoIs>) {
        let mut answers = lock(&self.answers);
        match whois {
            Some(whois) => answers.insert(ip, whois),
            None => answers.remove(&ip),
        };
    }
}

#[async_trait]
impl CallerIdentity for StubWhoIs {
    async fn identify(&self, addr: SocketAddr) -> Result<WhoIs> {
        lock(&self.answers)
            .get(&addr.ip())
            .cloned()
            .ok_or_else(|| not_member(format!("no tailnet user at {addr}")))
    }
}

/// One Mac's roster and the teammates' addresses.
pub(crate) struct Roster {
    pub(crate) me: MemberId,
    pub(crate) members: Mutex<Vec<Member>>,
    pub(crate) addresses: Mutex<HashMap<MemberId, String>>,
}

impl TeamRepo for Roster {
    fn me(&self) -> Result<Option<MemberId>> {
        Ok(Some(self.me))
    }
    fn set_me(&self, _id: MemberId) -> Result<()> {
        Ok(())
    }
    fn team(&self) -> Result<Option<crate::ports::TeamRecord>> {
        Ok(None)
    }
    fn put_team(&self, _team: Option<&crate::ports::TeamRecord>) -> Result<()> {
        Ok(())
    }
    fn members(&self) -> Result<Vec<Member>> {
        Ok(lock(&self.members).clone())
    }
    fn member(&self, id: MemberId) -> Result<Option<Member>> {
        Ok(lock(&self.members).iter().find(|m| m.id == id).cloned())
    }
    fn member_by_tailscale(&self, login: &str) -> Result<Option<Member>> {
        Ok(lock(&self.members)
            .iter()
            .find(|m| m.tailscale_login == login)
            .cloned())
    }
    fn put_member(&self, member: &Member) -> Result<()> {
        let mut members = lock(&self.members);
        members.retain(|m| m.id != member.id);
        members.push(member.clone());
        Ok(())
    }
    fn remove_member(&self, id: MemberId, _at: Timestamp) -> Result<()> {
        lock(&self.members).retain(|m| m.id != id);
        Ok(())
    }
    fn put_invitation(&self, _invitation: &Invitation) -> Result<()> {
        Ok(())
    }
    fn invitation_by_code(&self, _code: &str) -> Result<Option<Invitation>> {
        Ok(None)
    }
}

impl PeerDirectory for Roster {
    fn me(&self) -> Option<MemberId> {
        Some(self.me)
    }
    fn members(&self) -> Vec<Member> {
        lock(&self.members).clone()
    }
    fn address(&self, member: MemberId) -> Option<String> {
        lock(&self.addresses).get(&member).cloned()
    }
}

/// Members by Tailscale login; one shared agent (accepts requests) and one
/// private agent.
pub(crate) struct TestPolicy {
    pub(crate) roster: Arc<Roster>,
    pub(crate) shared: SharedAgentView,
    pub(crate) private: AgentId,
}

#[async_trait]
impl Policy for TestPolicy {
    async fn authenticate(&self, whois: &WhoIs) -> Result<MemberId> {
        self.roster
            .member_by_tailscale(&whois.login)?
            .map(|m| m.id)
            .ok_or_else(|| not_member(format!("{} is not a member", whois.login)))
    }
    async fn visible_agents(&self, _caller: &Caller) -> Result<Vec<SharedAgentView>> {
        Ok(vec![self.shared.clone()])
    }
    async fn check_ask(&self, _caller: &Caller, target: &AskTarget) -> Result<()> {
        match target {
            AskTarget::Agent { agent_id, .. } if *agent_id != self.shared.agent_id => Err(
                ApiError::new(ErrorCode::AgentNotShared, "this agent is not shared"),
            ),
            _ => Ok(()),
        }
    }
    async fn check_request(&self, _caller: &Caller, agent_id: AgentId) -> Result<()> {
        if agent_id == self.shared.agent_id {
            Ok(())
        } else {
            Err(ApiError::new(ErrorCode::AgentNotShared, "not shared"))
        }
    }
    async fn visibility(&self, _agent_id: AgentId) -> Result<Visibility> {
        Ok(Visibility::AnswerExcerpts)
    }
    async fn evaluate(&self, _context: &ToolContext, _call: &ToolCall) -> Result<PolicyVerdict> {
        Err(ApiError::new(ErrorCode::Internal, "not used here"))
    }
}

/// Answers every question at once and publishes it to the asker; replays return
/// the original.
pub(crate) struct TestAsk {
    pub(crate) hub: PeerEventHub,
    pub(crate) questions: Mutex<HashMap<QuestionId, Question>>,
    pub(crate) calls: Mutex<u32>,
}

impl TestAsk {
    fn unique(&self) -> usize {
        lock(&self.questions).len()
    }
}

#[async_trait]
impl AskEndpoints for TestAsk {
    async fn ask(&self, caller: Caller, ask: PeerAsk) -> Result<PeerAskAccepted> {
        *lock(&self.calls) += 1;
        let Caller::Member { member_id, .. } = caller else {
            panic!("peer callers are members");
        };
        let accepted = PeerAskAccepted {
            question_id: ask.question_id,
        };
        if lock(&self.questions).contains_key(&ask.question_id) {
            return Ok(accepted);
        }
        let at = now();
        let agent_id = match ask.target {
            AskTarget::Agent { agent_id, .. } => Some(agent_id),
            AskTarget::Person { .. } => None,
        };
        let question = Question {
            id: ask.question_id,
            thread_id: ask.thread_id.unwrap_or(ask.question_id),
            asker: member_id,
            target: ask.target,
            text: ask.text.clone(),
            status: QuestionStatus::Answered,
            candidates: Vec::new(),
            agent_id,
            answer: Some(Answer {
                id: AnswerId::generate(),
                agent_id,
                text: "Yes, the login API merged this morning.".into(),
                excerpts: Vec::new(),
                as_of: at,
                possibly_stale: false,
                answered_at: at,
            }),
            error: None,
            created_at: at,
            updated_at: at,
        };
        lock(&self.questions).insert(question.id, question.clone());
        self.hub.publish_to(
            member_id,
            PeerEvent::QuestionUpdate {
                question: Box::new(question),
            },
        );
        Ok(accepted)
    }

    async fn question_action(
        &self,
        member: MemberId,
        question_id: QuestionId,
        action: PeerQuestionAction,
    ) -> Result<Question> {
        let mut questions = lock(&self.questions);
        let question = questions
            .get_mut(&question_id)
            .filter(|q| q.asker == member)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such question"))?;
        if action == PeerQuestionAction::Cancel {
            question.status = QuestionStatus::Canceled;
        }
        Ok(question.clone())
    }

    async fn questions_to_resend(&self, member: MemberId) -> Result<Vec<Question>> {
        Ok(lock(&self.questions)
            .values()
            .filter(|q| q.asker == member)
            .cloned()
            .collect())
    }
}

/// Insert-or-return by (requester, idempotency key); publishes to the requester.
struct TestRequests {
    me: MemberId,
    hub: PeerEventHub,
    requests: Mutex<Vec<WorkRequest>>,
}

impl TestRequests {
    fn unique(&self) -> usize {
        lock(&self.requests).len()
    }

    fn update(
        &self,
        member: MemberId,
        id: RequestId,
        status: Option<RequestStatus>,
    ) -> Result<WorkRequest> {
        let mut requests = lock(&self.requests);
        let request = requests
            .iter_mut()
            .find(|r| r.id == id && r.requester == member)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such request"))?;
        if let Some(status) = status {
            request.status = status;
            request.updated_at = now();
        }
        Ok(request.clone())
    }
}

#[async_trait]
impl RequestEndpoints for TestRequests {
    async fn create(&self, caller: Caller, request: PeerRequestCreate) -> Result<WorkRequest> {
        let Caller::Member {
            member_id,
            via_agent,
            chain,
        } = caller
        else {
            panic!("peer callers are members");
        };
        let mut requests = lock(&self.requests);
        if let Some(existing) = requests
            .iter()
            .find(|r| r.requester == member_id && r.idempotency_key == request.idempotency_key)
        {
            return Ok(existing.clone());
        }
        let at = now();
        let created = WorkRequest {
            id: request.request_id,
            requester: member_id,
            requester_agent: via_agent,
            chain,
            owner: self.me,
            agent_id: request.agent_id,
            prompt: request.prompt,
            idempotency_key: request.idempotency_key,
            status: RequestStatus::Queued,
            result: None,
            error: None,
            created_at: at,
            updated_at: at,
        };
        requests.push(created.clone());
        self.hub.publish_to(
            member_id,
            PeerEvent::RequestUpdate {
                request: Box::new(created.clone()),
            },
        );
        Ok(created)
    }

    async fn get(&self, member: MemberId, id: RequestId) -> Result<WorkRequest> {
        self.update(member, id, None)
    }

    async fn cancel(&self, member: MemberId, id: RequestId) -> Result<WorkRequest> {
        self.update(member, id, Some(RequestStatus::Canceled))
    }
}

/// Accepts the code `fmn1-ok` and records the joiner from their WhoIs.
struct TestJoin {
    roster: Arc<Roster>,
}

#[async_trait]
impl JoinEndpoint for TestJoin {
    async fn join(&self, whois: WhoIs, join: PeerJoin) -> Result<PeerJoinAccepted> {
        if join.code != "fmn1-ok" {
            return Err(ApiError::new(ErrorCode::NotFound, "no such invitation"));
        }
        let mut member = member(&join.github_login, MemberRole::Member);
        member.tailscale_login = whois.login;
        member.tailscale_node = whois.node;
        self.roster.put_member(&member)?;
        Ok(PeerJoinAccepted {
            member_id: member.id,
            members: TeamRepo::members(self.roster.as_ref())?,
            team_id: None,
            version: 0,
        })
    }
}

// ---------------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------------

pub(crate) fn member(login: &str, role: MemberRole) -> Member {
    Member {
        id: MemberId::generate(),
        github_login: login.into(),
        display_name: login.into(),
        tailscale_login: format!("{login}@github"),
        tailscale_node: format!("n{login}"),
        role,
        joined_at: now(),
        online: false,
        last_seen_at: None,
    }
}

fn whois_of(member: &Member) -> WhoIs {
    WhoIs {
        login: member.tailscale_login.clone(),
        node: member.tailscale_node.clone(),
    }
}

pub(crate) fn agent(owner: MemberId, slug: &str) -> SharedAgentView {
    SharedAgentView {
        owner,
        agent_id: AgentId::generate(),
        slug: slug.into(),
        name: slug.into(),
        role: "Backend developer".into(),
        harness: HarnessKind::ClaudeCode,
        avatar: Avatar {
            shape: "square".into(),
            color: "green".into(),
        },
        state: AgentState::Idle,
        last_activity_at: None,
        accepts_requests: true,
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind((LOOPBACK, 0))
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port()
}

fn fast() -> RetryPolicy {
    RetryPolicy {
        initial: Duration::from_millis(50),
        max: Duration::from_millis(200),
        max_age: None,
    }
}

/// How the two Macs reach each other.
#[derive(Clone, Copy)]
enum Via {
    /// TCP on `127.0.0.1`, each caller named by a stub WhoIs.
    Tcp,
    /// iroh endpoints on loopback, each caller named by its key.
    #[cfg(feature = "iroh")]
    Iroh,
}

/// One Mac's peer server, running or not.
enum Server {
    Tcp {
        port: u16,
        whois: Arc<StubWhoIs>,
        api: Option<PeerApi>,
    },
    /// The endpoint is the Mac's for its whole life: the server comes and
    /// goes on it, and the client dials from it.
    #[cfg(feature = "iroh")]
    Iroh {
        endpoint: Endpoint,
        api: Option<IrohPeerApi>,
        /// What the next `serve` starts with.
        config: IrohApiConfig,
    },
}

/// One Mac: its peer server (when running) and its client.
struct Instance {
    me: Member,
    roster: Arc<Roster>,
    policy: Arc<TestPolicy>,
    ask: Arc<TestAsk>,
    requests: Arc<TestRequests>,
    /// What the server authenticates with: `policy` unless a test swaps it.
    authority: Arc<dyn Policy>,
    /// What the server answers asks with: `ask` unless a test swaps it.
    asks: Arc<dyn AskEndpoints>,
    hub: PeerEventHub,
    server: Server,
    client: PeerClient,
    /// Subscribed before the client starts, so no event is missed.
    events: Option<broadcast::Receiver<PeerEvent>>,
}

fn client_config() -> PeerClientConfig {
    PeerClientConfig {
        connect_timeout: Duration::from_secs(1),
        request_timeout: Duration::from_secs(5),
        retry: fast(),
        reconnect: fast(),
        idle_timeout: Duration::from_secs(5),
    }
}

impl Instance {
    /// `addresses` are the teammates' TCP addresses; over iroh the client
    /// reads keys from the roster instead.
    fn new(
        me: &Member,
        mate: &Member,
        addresses: HashMap<MemberId, String>,
        server: Server,
        config: PeerClientConfig,
    ) -> Self {
        let roster = Arc::new(Roster {
            me: me.id,
            members: Mutex::new(vec![me.clone(), mate.clone()]),
            addresses: Mutex::new(addresses),
        });
        let policy = Arc::new(TestPolicy {
            roster: roster.clone(),
            shared: agent(me.id, "api"),
            private: AgentId::generate(),
        });
        let hub = PeerEventHub::new();
        let ask = Arc::new(TestAsk {
            hub: hub.clone(),
            questions: Mutex::new(HashMap::new()),
            calls: Mutex::new(0),
        });
        let requests = Arc::new(TestRequests {
            me: me.id,
            hub: hub.clone(),
            requests: Mutex::new(Vec::new()),
        });
        let store = Arc::new(MemoryOutboxStore::default());
        let client = match &server {
            Server::Tcp { whois, .. } => {
                whois.set(LOOPBACK, Some(whois_of(mate)));
                PeerClient::new(roster.clone(), store, config).expect("client")
            }
            #[cfg(feature = "iroh")]
            Server::Iroh { endpoint, .. } => {
                PeerClient::new_iroh(endpoint.clone(), roster.clone(), store, config)
            }
        };
        let events = Some(client.subscribe());
        Self {
            me: me.clone(),
            roster,
            authority: policy.clone(),
            policy,
            asks: ask.clone(),
            ask,
            requests,
            hub,
            server,
            client,
            events,
        }
    }

    fn id(&self) -> MemberId {
        self.me.id
    }

    /// Every event the client published since it was made. Take it once.
    fn events(&mut self) -> broadcast::Receiver<PeerEvent> {
        self.events.take().expect("the events are taken once")
    }

    /// The TCP server's address and its stub WhoIs, for what only TCP has.
    fn tcp(&self) -> (String, &StubWhoIs) {
        match &self.server {
            Server::Tcp { port, whois, .. } => (format!("127.0.0.1:{port}"), whois),
            #[cfg(feature = "iroh")]
            Server::Iroh { .. } => panic!("a TCP-only step on an iroh Mac"),
        }
    }

    async fn serve(&mut self) {
        let ask = self.asks.clone();
        let requests = self.requests.clone();
        match &mut self.server {
            Server::Tcp { port, whois, api } => {
                let deps = PeerApiDeps {
                    identity: whois.clone(),
                    policy: self.authority.clone(),
                    team: self.roster.clone(),
                    join: Some(Arc::new(TestJoin {
                        roster: self.roster.clone(),
                    })),
                    ask: Some(ask),
                    requests: Some(requests),
                    hub: self.hub.clone(),
                };
                let config = PeerApiConfig {
                    bind: SocketAddr::new(LOOPBACK, *port),
                    heartbeat: Duration::from_millis(200),
                };
                *api = Some(PeerApi::bind(config, deps).await.expect("bind"));
            }
            #[cfg(feature = "iroh")]
            Server::Iroh {
                endpoint,
                api,
                config,
            } => {
                let deps = IrohApiDeps {
                    policy: self.authority.clone(),
                    team: self.roster.clone(),
                    join: None,
                    ask: Some(ask),
                    requests: Some(requests),
                    hub: self.hub.clone(),
                };
                let served = IrohPeerApi::serve(endpoint.clone(), *config, deps);
                *api = Some(served.expect("serve"));
            }
        }
    }

    async fn stop(&mut self) {
        match &mut self.server {
            Server::Tcp { api, .. } => {
                if let Some(api) = api.take() {
                    api.shutdown().await.expect("shutdown");
                }
            }
            #[cfg(feature = "iroh")]
            Server::Iroh { api, .. } => {
                if let Some(api) = api.take() {
                    within("shutdown", api.shutdown()).await;
                }
            }
        }
    }

    /// A body `from`'s Mac sends straight to this Mac's server, not through
    /// its client: the status and error code of the answer.
    async fn post_raw(&self, from: &Instance, path: &str, body: &str) -> (u16, ErrorCode) {
        match (&from.server, &self.server) {
            (_, Server::Tcp { port, .. }) => {
                let response = raw_client()
                    .post(format!("http://127.0.0.1:{port}{path}"))
                    .header("content-type", "application/json")
                    .body(body.to_owned())
                    .send()
                    .await
                    .unwrap();
                error_of(response).await
            }
            #[cfg(feature = "iroh")]
            (Server::Iroh { endpoint: from, .. }, Server::Iroh { endpoint: to, .. }) => {
                iroh_only::post_raw(from, to, path, body).await
            }
            #[cfg(feature = "iroh")]
            (Server::Tcp { .. }, Server::Iroh { .. }) => panic!("both Macs use one transport"),
        }
    }

    /// Stops the client and, over iroh, the server, and closes the endpoint.
    async fn close(self) {
        self.client.shutdown();
        #[cfg(feature = "iroh")]
        if let Server::Iroh { endpoint, api, .. } = self.server {
            if let Some(api) = api {
                within("shutdown", api.shutdown()).await;
            }
            within("close", endpoint.close()).await;
        }
    }
}

/// A (creator) and B, neither serving nor started.
async fn instances(via: Via) -> (Instance, Instance) {
    match via {
        Via::Tcp => {
            let a_member = member("dohyeon", MemberRole::Creator);
            let b_member = member("minsu", MemberRole::Member);
            let (a_port, b_port) = (free_port(), free_port());
            let tcp = |port| Server::Tcp {
                port,
                whois: Arc::new(StubWhoIs::default()),
                api: None,
            };
            let at =
                |member: &Member, port| HashMap::from([(member.id, format!("127.0.0.1:{port}"))]);
            let config = client_config();
            let a = Instance::new(
                &a_member,
                &b_member,
                at(&b_member, b_port),
                tcp(a_port),
                config,
            );
            let b = Instance::new(
                &b_member,
                &a_member,
                at(&a_member, a_port),
                tcp(b_port),
                config,
            );
            (a, b)
        }
        #[cfg(feature = "iroh")]
        Via::Iroh => iroh_only::iroh_instances(client_config()).await,
    }
}

/// A (creator) and B, both clients started; B's server only if `b_up`.
async fn pair(via: Via, b_up: bool) -> (Instance, Instance) {
    let (mut a, mut b) = instances(via).await;
    a.serve().await;
    if b_up {
        b.serve().await;
    }
    a.client.start().expect("start a");
    b.client.start().expect("start b");
    (a, b)
}

async fn close(a: Instance, b: Instance) {
    a.close().await;
    b.close().await;
}

pub(crate) fn peer_ask(owner: MemberId, agent_id: AgentId) -> PeerAsk {
    PeerAsk {
        question_id: QuestionId::generate(),
        thread_id: None,
        target: AskTarget::Agent {
            member_id: owner,
            agent_id,
        },
        text: "Is the login API done?".into(),
        via_agent: None,
        chain: Chain {
            id: ChainId::generate(),
            depth: 0,
        },
    }
}

fn peer_request(agent_id: AgentId) -> PeerRequestCreate {
    PeerRequestCreate {
        request_id: RequestId::generate(),
        agent_id,
        prompt: "Add a health endpoint".into(),
        idempotency_key: format!("k-{}", RequestId::generate()),
        via_agent: Some("web".into()),
        chain: Chain {
            id: ChainId::generate(),
            depth: 1,
        },
    }
}

/// The next event matching `wanted`, skipping others.
async fn expect_event(
    events: &mut broadcast::Receiver<PeerEvent>,
    what: &str,
    wanted: impl Fn(&PeerEvent) -> bool,
) -> PeerEvent {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
            .expect("event");
        if wanted(&event) {
            return event;
        }
    }
}

fn is_presence(event: &PeerEvent, member: MemberId, online: bool) -> bool {
    matches!(event, PeerEvent::Presence { presence }
        if presence.member_id == member && presence.online == online)
}

fn is_question(event: &PeerEvent, id: QuestionId, status: QuestionStatus) -> bool {
    matches!(event, PeerEvent::QuestionUpdate { question }
        if question.id == id && question.status == status)
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !done() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(feature = "iroh")]
async fn within<F: Future>(step: &str, future: F) -> F::Output {
    tokio::time::timeout(WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("{step} did not finish within {WAIT:?}"))
}

fn raw_client() -> reqwest::Client {
    #[cfg(feature = "iroh")]
    super::iroh::install_crypto_provider();
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn error_of(response: reqwest::Response) -> (u16, ErrorCode) {
    let status = response.status().as_u16();
    let body: PeerErrorBody = response.json().await.expect("error body");
    (status, body.error.code)
}

// ---------------------------------------------------------------------------
// Scenarios on both transports
// ---------------------------------------------------------------------------

/// Each scenario as a test of its name over TCP and, with the `iroh`
/// feature, as a test of the same name in `over_iroh`.
macro_rules! on_both_transports {
    ($($scenario:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $scenario() {
                scenarios::$scenario(Via::Tcp).await;
            }
        )*

        #[cfg(feature = "iroh")]
        mod over_iroh {
            $(
                #[tokio::test(flavor = "multi_thread")]
                async fn $scenario() {
                    super::scenarios::$scenario(super::Via::Iroh).await;
                }
            )*
        }
    };
}

on_both_transports!(
    ask_flows_from_a_to_b_and_the_answer_comes_back_as_an_event,
    the_outbox_holds_calls_while_b_is_down_and_delivers_them_once_when_b_returns,
    calls_made_while_b_restarts_wait_and_arrive_after,
    a_removed_member_is_disconnected_and_refused,
    roster_events_count_only_from_the_creator,
);

mod scenarios {
    use super::*;

    pub(super) async fn ask_flows_from_a_to_b_and_the_answer_comes_back_as_an_event(via: Via) {
        let (mut a, b) = pair(via, true).await;
        let mut events = a.events();

        let hello = expect_event(&mut events, "B online", |e| is_presence(e, b.id(), true)).await;
        let PeerEvent::Presence { presence } = hello else {
            unreachable!()
        };
        assert_eq!(
            presence.agents,
            vec![b.policy.shared.clone()],
            "private agents never appear"
        );
        assert!(a.client.is_online(b.id()));

        let agents = a.client.agents(b.id()).await.unwrap();
        assert_eq!(agents, vec![b.policy.shared.clone()]);
        assert_eq!(a.client.roster(b.id()).await.unwrap().len(), 2);

        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let accepted = a.client.ask(b.id(), ask.clone()).await.unwrap();
        assert_eq!(accepted.question_id, ask.question_id);
        let answered = expect_event(&mut events, "the answer", |e| {
            is_question(e, ask.question_id, QuestionStatus::Answered)
        })
        .await;
        let PeerEvent::QuestionUpdate { question } = answered else {
            unreachable!()
        };
        assert_eq!(question.asker, a.id());
        assert!(question.answer.is_some());

        // A retry with the same ID returns the same question; B asked once.
        let again = a.client.ask(b.id(), ask.clone()).await.unwrap();
        assert_eq!(again.question_id, ask.question_id);
        assert_eq!(b.ask.unique(), 1);
        assert_eq!(*lock(&b.ask.calls), 2);

        // A private agent is refused, and a refusal is final: nothing is queued.
        let private = peer_ask(b.id(), b.policy.private);
        let refused = a.client.ask(b.id(), private).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::AgentNotShared);
        // A question for another member's agent does not belong on B.
        let misrouted = a
            .client
            .ask(b.id(), peer_ask(a.id(), AgentId::generate()))
            .await;
        assert_eq!(misrouted.unwrap_err().code, ErrorCode::NotFound);
        assert!(a.client.outbox().pending(None).is_empty());

        let canceled = a
            .client
            .question_action(b.id(), ask.question_id, PeerQuestionAction::Cancel)
            .await
            .unwrap();
        assert_eq!(canceled.status, QuestionStatus::Canceled);

        // Work requests: create (a repeated key returns the original), read, cancel.
        let request = peer_request(b.policy.shared.agent_id);
        let created = a
            .client
            .create_request(b.id(), request.clone())
            .await
            .unwrap();
        assert_eq!(
            (created.id, created.requester),
            (request.request_id, a.id())
        );
        let repeat = PeerRequestCreate {
            request_id: RequestId::generate(),
            ..request.clone()
        };
        assert_eq!(
            a.client.create_request(b.id(), repeat).await.unwrap().id,
            request.request_id
        );
        assert_eq!(b.requests.unique(), 1);
        expect_event(
            &mut events,
            "the request update",
            |e| matches!(e, PeerEvent::RequestUpdate { request: r } if r.id == request.request_id),
        )
        .await;
        assert_eq!(
            a.client.request(b.id(), created.id).await.unwrap().status,
            RequestStatus::Queued
        );
        let canceled = a.client.cancel_request(b.id(), created.id).await.unwrap();
        assert_eq!(canceled.status, RequestStatus::Canceled);

        // The other direction works the same way.
        let agents = b.client.agents(a.id()).await.unwrap();
        assert_eq!(agents, vec![a.policy.shared.clone()]);

        // A member's malformed body is invalid_params, not a crash.
        let answer = b.post_raw(&a, PATH_ASK, "{\"question_id\": 7}").await;
        assert_eq!(answer, (400, ErrorCode::InvalidParams));
        close(a, b).await;
    }

    pub(super) async fn the_outbox_holds_calls_while_b_is_down_and_delivers_them_once_when_b_returns(
        via: Via,
    ) {
        let (mut a, mut b) = pair(via, false).await;
        let mut events = a.events();
        expect_event(&mut events, "B offline", |e| is_presence(e, b.id(), false)).await;

        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let waiting = a.client.ask(b.id(), ask.clone()).await.unwrap_err();
        assert_eq!(waiting.code, ErrorCode::PeerOffline);
        let request = peer_request(b.policy.shared.agent_id);
        let waiting = a
            .client
            .create_request(b.id(), request.clone())
            .await
            .unwrap_err();
        assert_eq!(waiting.code, ErrorCode::PeerOffline);
        // Asking again while it waits keeps one entry.
        assert!(a.client.ask(b.id(), ask.clone()).await.is_err());
        assert_eq!(a.client.outbox().pending(Some(b.id())).len(), 2);
        assert_eq!(
            a.client
                .request(b.id(), request.request_id)
                .await
                .unwrap_err()
                .code,
            ErrorCode::PeerOffline
        );

        // Retries keep failing while B is down.
        until("a failed retry", || {
            a.client.outbox().pending(Some(b.id()))[0].attempts >= 1
        })
        .await;
        assert_eq!(*lock(&b.ask.calls), 0);

        b.serve().await;
        expect_event(&mut events, "B back online", |e| {
            is_presence(e, b.id(), true)
        })
        .await;
        expect_event(&mut events, "the answer to the waiting question", |e| {
            is_question(e, ask.question_id, QuestionStatus::Answered)
        })
        .await;
        until("the outbox to empty", || {
            a.client.outbox().pending(None).is_empty()
        })
        .await;
        assert_eq!(b.ask.unique(), 1, "delivered once");
        assert_eq!(b.requests.unique(), 1, "delivered once");
        let delivered = lock(&b.requests.requests)[0].clone();
        assert_eq!(delivered.id, request.request_id);
        assert_eq!(delivered.chain, request.chain);
        close(a, b).await;
    }

    pub(super) async fn calls_made_while_b_restarts_wait_and_arrive_after(via: Via) {
        let (mut a, mut b) = pair(via, true).await;
        let mut events = a.events();
        expect_event(&mut events, "B online", |e| is_presence(e, b.id(), true)).await;

        b.stop().await;
        let gone = expect_event(&mut events, "B offline", |e| is_presence(e, b.id(), false)).await;
        let PeerEvent::Presence { presence } = gone else {
            unreachable!()
        };
        assert!(presence.last_seen_at.is_some());
        assert_eq!(presence.agents.len(), 1, "last seen agents stay");

        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        assert_eq!(
            a.client.ask(b.id(), ask.clone()).await.unwrap_err().code,
            ErrorCode::PeerOffline
        );
        // A waiting call can be canceled locally; B never sees it.
        let dropped = peer_ask(b.id(), b.policy.shared.agent_id);
        assert!(a.client.ask(b.id(), dropped.clone()).await.is_err());
        let canceled = a
            .client
            .question_action(b.id(), dropped.question_id, PeerQuestionAction::Cancel)
            .await
            .unwrap();
        assert_eq!(canceled.status, QuestionStatus::Canceled);

        b.serve().await;
        expect_event(&mut events, "B online again", |e| {
            is_presence(e, b.id(), true)
        })
        .await;
        expect_event(&mut events, "the answer", |e| {
            is_question(e, ask.question_id, QuestionStatus::Answered)
        })
        .await;
        until("the outbox to empty", || {
            a.client.outbox().pending(None).is_empty()
        })
        .await;
        assert_eq!(b.ask.unique(), 1);
        assert!(!lock(&b.ask.questions).contains_key(&dropped.question_id));
        close(a, b).await;
    }

    pub(super) async fn a_removed_member_is_disconnected_and_refused(via: Via) {
        let (mut a, b) = pair(via, true).await;
        let mut events = a.events();
        expect_event(&mut events, "B online", |e| is_presence(e, b.id(), true)).await;
        until("A's events connection on B", || b.hub.connections() >= 1).await;

        b.roster.remove_member(a.id(), now()).unwrap();
        b.hub.publish_all(PeerEvent::Roster {
            members: TeamRepo::members(b.roster.as_ref()).unwrap(),
            version: 0,
        });

        expect_event(&mut events, "B closing A's connection", |e| {
            is_presence(e, b.id(), false)
        })
        .await;
        assert_eq!(
            a.client.agents(b.id()).await.unwrap_err().code,
            ErrorCode::NotMember
        );
        // Reconnects are refused too, so A stays offline.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!a.client.is_online(b.id()));
        close(a, b).await;
    }

    pub(super) async fn roster_events_count_only_from_the_creator(via: Via) {
        let (mut a, mut b) = pair(via, true).await;
        let mut a_events = a.events();
        let mut b_events = b.events();
        expect_event(&mut a_events, "B online", |e| is_presence(e, b.id(), true)).await;
        expect_event(&mut b_events, "A online", |e| is_presence(e, a.id(), true)).await;

        // B is not the creator: A drops B's roster event.
        b.hub.publish_all(PeerEvent::Roster {
            members: Vec::new(),
            version: 0,
        });
        // A is: B takes A's.
        a.hub.publish_all(PeerEvent::Roster {
            members: TeamRepo::members(a.roster.as_ref()).unwrap(),
            version: 0,
        });
        let roster = expect_event(&mut b_events, "A's roster", |e| {
            matches!(e, PeerEvent::Roster { .. })
        })
        .await;
        assert!(matches!(roster, PeerEvent::Roster { members, .. } if members.len() == 2));

        // B's connection to A carries events in order: once an answer B published
        // after its roster event reaches A, the roster event would have come first.
        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        a.client.ask(b.id(), ask.clone()).await.unwrap();
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let event = tokio::time::timeout_at(deadline, a_events.recv())
                .await
                .expect("the answer in time")
                .expect("event");
            assert!(
                !matches!(event, PeerEvent::Roster { .. }),
                "B's roster must be dropped"
            );
            if is_question(&event, ask.question_id, QuestionStatus::Answered) {
                break;
            }
        }
        close(a, b).await;
    }
}

// ---------------------------------------------------------------------------
// Only over TCP
// ---------------------------------------------------------------------------

/// TCP only: the stranger here is a WhoIs answer for an address, and joining
/// is not possible over iroh (TASK-047). Over iroh a stranger is closed out
/// before any stream (`api/iroh/tests.rs`), and the client's side of that is
/// in `iroh_only`.
#[tokio::test]
async fn strangers_get_403_on_every_endpoint_except_join() {
    let (a, b) = pair(Via::Tcp, true).await;
    let (b_addr, b_whois) = b.tcp();
    // B no longer recognizes the caller at 127.0.0.1 as a member.
    let stranger = WhoIs {
        login: "eve@github".into(),
        node: "neve".into(),
    };
    b_whois.set(LOOPBACK, Some(stranger));

    let http = raw_client();
    let base = format!("http://{b_addr}");
    let ask = serde_json::to_value(peer_ask(b.id(), b.policy.shared.agent_id)).unwrap();
    let request = serde_json::to_value(peer_request(b.policy.shared.agent_id)).unwrap();
    let id = RequestId::generate();
    let calls = [
        http.get(format!("{base}/v1/agents")),
        http.post(format!("{base}/v1/ask")).json(&ask),
        http.post(format!("{base}/v1/ask")).body("not json"),
        http.post(format!(
            "{base}/v1/questions/{}/action",
            QuestionId::generate()
        ))
        .json(&serde_json::json!({"action": "cancel"})),
        http.post(format!("{base}/v1/requests")).json(&request),
        http.get(format!("{base}/v1/requests/{id}")),
        http.post(format!("{base}/v1/requests/{id}/cancel")),
        http.get(format!("{base}/v1/team")),
        http.get(format!("{base}/v1/events")),
        http.get(format!("{base}/v1/no-such-endpoint")),
        http.delete(format!("{base}/v1/agents")),
    ];
    for call in calls {
        let response = call.send().await.unwrap();
        let url = response.url().to_string();
        assert_eq!(
            error_of(response).await,
            (403, ErrorCode::NotMember),
            "{url}"
        );
    }
    let refused = tokio_tungstenite::connect_async(format!("ws://{b_addr}/v1/events")).await;
    match refused {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status().as_u16(), 403)
        }
        other => panic!("expected 403, got {other:?}"),
    }

    // Through the client: refused at once, and not queued.
    let ask = peer_ask(b.id(), b.policy.shared.agent_id);
    assert_eq!(
        a.client.ask(b.id(), ask).await.unwrap_err().code,
        ErrorCode::NotMember
    );
    assert!(a.client.outbox().pending(None).is_empty());

    // A caller Tailscale cannot identify, and this Mac's own member, are refused too.
    b_whois.set(LOOPBACK, None);
    let response = http.get(format!("{base}/v1/agents")).send().await.unwrap();
    assert_eq!(error_of(response).await, (403, ErrorCode::NotMember));
    b_whois.set(LOOPBACK, Some(whois_of(&b.me)));
    let response = http.get(format!("{base}/v1/agents")).send().await.unwrap();
    assert_eq!(error_of(response).await, (403, ErrorCode::NotMember));

    // Join is the one call a non-member may make; the code is the check. B is not
    // the creator here, but the double serves join on every Mac.
    b_whois.set(
        LOOPBACK,
        Some(WhoIs {
            login: "jisoo@github".into(),
            node: "njisoo".into(),
        }),
    );
    let join = PeerJoin {
        code: "fmn1-ok".into(),
        github_login: "jisoo".into(),
        display_name: "Jisoo".into(),
    };
    let accepted = a.client.join(&b_addr, join.clone()).await.unwrap();
    assert_eq!(accepted.members.len(), 3);
    let joined = b.roster.member(accepted.member_id).unwrap().unwrap();
    assert_eq!(
        joined.tailscale_login, "jisoo@github",
        "recorded from WhoIs"
    );
    let wrong = PeerJoin {
        code: "fmn1-nope".into(),
        ..join
    };
    assert_eq!(
        a.client.join(&b_addr, wrong).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    // Now a member, the joiner reaches the other endpoints.
    let response = http.get(format!("{base}/v1/team")).send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
}

// ---------------------------------------------------------------------------
// Only over iroh
// ---------------------------------------------------------------------------

/// What only the iroh transport has: endpoints on loopback that find each
/// other through an in-memory lookup (no relay, no address lookup), members
/// whose identity is their key, and the client's connection handling.
#[cfg(feature = "iroh")]
mod iroh_only {
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Instant;

    use axum::http::Method;
    use formation_proto::peer::PATH_AGENTS;
    use iroh::SecretKey;
    use iroh::address_lookup::memory::MemoryLookup;
    use iroh::endpoint::VarInt;
    use tokio::sync::mpsc;

    use super::*;
    use crate::peer::api::IrohApiStats;
    use crate::peer::iroh::{ALPN, Discovery, PeerKey, endpoint_builder, whois_for};
    use crate::peer::iroh_spike::request;

    /// An endpoint on loopback that `lookup` lists, so a key alone dials it.
    async fn endpoint(lookup: &MemoryLookup) -> Endpoint {
        let builder = endpoint_builder(SecretKey::generate(), Discovery::None)
            .address_lookup(lookup.clone())
            .clear_ip_transports()
            .bind_addr((Ipv4Addr::LOCALHOST, 0))
            .expect("loopback address");
        let endpoint = within("bind", builder.bind()).await.expect("bind");
        lookup.add_endpoint_info(endpoint.addr());
        endpoint
    }

    /// A member whose identity is `endpoint`'s key.
    fn member_of(endpoint: &Endpoint, login: &str, role: MemberRole) -> Member {
        let whois = whois_for(PeerKey(endpoint.id()));
        Member {
            tailscale_login: whois.login,
            tailscale_node: whois.node,
            ..member(login, role)
        }
    }

    /// A short grace on shutdown, so a handler a test leaves waiting does not
    /// hold the test's end for the default 5 s.
    fn server_config() -> IrohApiConfig {
        IrohApiConfig {
            heartbeat: Duration::from_millis(200),
            shutdown_grace: Duration::from_millis(300),
            ..IrohApiConfig::default()
        }
    }

    pub(super) async fn iroh_instances(config: PeerClientConfig) -> (Instance, Instance) {
        let lookup = MemoryLookup::new();
        let (a_endpoint, b_endpoint) = (endpoint(&lookup).await, endpoint(&lookup).await);
        let a_member = member_of(&a_endpoint, "dohyeon", MemberRole::Creator);
        let b_member = member_of(&b_endpoint, "minsu", MemberRole::Member);
        let iroh = |endpoint| Server::Iroh {
            endpoint,
            api: None,
            config: server_config(),
        };
        let a = Instance::new(
            &a_member,
            &b_member,
            HashMap::new(),
            iroh(a_endpoint),
            config,
        );
        let b = Instance::new(
            &b_member,
            &a_member,
            HashMap::new(),
            iroh(b_endpoint),
            config,
        );
        (a, b)
    }

    pub(super) async fn post_raw(
        from: &Endpoint,
        to: &Endpoint,
        path: &str,
        body: &str,
    ) -> (u16, ErrorCode) {
        let connection = within("connect", from.connect(to.addr(), ALPN))
            .await
            .expect("connect");
        let body: serde_json::Value = serde_json::from_str(body).expect("JSON");
        let call = request(&connection, Method::POST, path, Some(&body));
        let (status, reply) = within("the call", call).await.expect("an answer");
        let error: PeerErrorBody = serde_json::from_slice(&reply).expect("error body");
        (status.as_u16(), error.error.code)
    }

    impl Instance {
        fn stats(&self) -> IrohApiStats {
            match &self.server {
                Server::Iroh { api: Some(api), .. } => api.stats(),
                _ => panic!("an iroh server that is serving"),
            }
        }

        fn endpoint(&self) -> &Endpoint {
            match &self.server {
                Server::Iroh { endpoint, .. } => endpoint,
                Server::Tcp { .. } => panic!("an iroh Mac"),
            }
        }

        /// What the next `serve` starts with.
        fn server_config(&mut self) -> &mut IrohApiConfig {
            match &mut self.server {
                Server::Iroh { config, .. } => config,
                Server::Tcp { .. } => panic!("an iroh Mac"),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Doubles
    // -----------------------------------------------------------------------

    /// Asks and question actions that wait for good while `hold` is set, and
    /// otherwise answer as [`TestAsk`]. Counts every call and tells the test
    /// when one arrives.
    struct HeldAsk {
        answers: Arc<TestAsk>,
        hold: AtomicBool,
        calls: AtomicUsize,
        arrived: mpsc::UnboundedSender<()>,
    }

    impl HeldAsk {
        fn new(answers: Arc<TestAsk>) -> (Arc<Self>, mpsc::UnboundedReceiver<()>) {
            let (arrived, arrivals) = mpsc::unbounded_channel();
            let held = Arc::new(Self {
                answers,
                hold: AtomicBool::new(true),
                calls: AtomicUsize::new(0),
                arrived,
            });
            (held, arrivals)
        }

        /// Calls from now on are answered; one already waiting keeps waiting.
        fn release(&self) {
            self.hold.store(false, Ordering::SeqCst);
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        async fn enter(&self) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.arrived.send(());
            if self.hold.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
        }
    }

    #[async_trait]
    impl AskEndpoints for HeldAsk {
        async fn ask(&self, caller: Caller, ask: PeerAsk) -> Result<PeerAskAccepted> {
            self.enter().await;
            self.answers.ask(caller, ask).await
        }

        async fn question_action(
            &self,
            member: MemberId,
            question_id: QuestionId,
            action: PeerQuestionAction,
        ) -> Result<Question> {
            self.enter().await;
            self.answers
                .question_action(member, question_id, action)
                .await
        }
    }

    /// [`TestPolicy`], whose `authenticate` fails with an internal error, as a
    /// store that cannot be read does, for its next `failures` calls.
    struct FlakyPolicy {
        inner: Arc<TestPolicy>,
        failures: Mutex<u32>,
    }

    impl FlakyPolicy {
        fn new(inner: Arc<TestPolicy>) -> Arc<Self> {
            Arc::new(Self {
                inner,
                failures: Mutex::new(0),
            })
        }

        fn fail_next(&self, calls: u32) {
            *lock(&self.failures) = calls;
        }
    }

    #[async_trait]
    impl Policy for FlakyPolicy {
        async fn authenticate(&self, whois: &WhoIs) -> Result<MemberId> {
            let fails = {
                let mut left = lock(&self.failures);
                let fails = *left > 0;
                *left = left.saturating_sub(1);
                fails
            };
            if fails {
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
        async fn check_ask(&self, caller: &Caller, target: &AskTarget) -> Result<()> {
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

    /// A and B over iroh. A's client is not started, so nothing but the test
    /// dials for it; B serves asks through [`HeldAsk`] and authenticates
    /// through [`FlakyPolicy`]. A has called B once, so its connection is
    /// kept.
    async fn kept_connection() -> (
        Instance,
        Instance,
        Arc<HeldAsk>,
        mpsc::UnboundedReceiver<()>,
        Arc<FlakyPolicy>,
    ) {
        let (a, mut b) = iroh_instances(client_config()).await;
        let (held, arrivals) = HeldAsk::new(b.ask.clone());
        let flaky = FlakyPolicy::new(b.policy.clone());
        b.asks = held.clone();
        b.authority = flaky.clone();
        b.serve().await;
        a.client.agents(b.id()).await.unwrap();
        assert_eq!(a.client.kept_connections(), 1);
        (a, b, held, arrivals, flaky)
    }

    /// Once a call is in B's handler, runs `meanwhile`, then makes B close
    /// the connection the call came on: B's recheck of A fails, and B closes
    /// the connection before it ends any stream, so A sees the close rather
    /// than its stream ending. To A that is a call on a kept connection that
    /// closed after the request was sent. Later calls are answered.
    async fn close_mid_call(
        b: &Instance,
        held: &HeldAsk,
        arrivals: &mut mpsc::UnboundedReceiver<()>,
        flaky: &FlakyPolicy,
        meanwhile: impl FnOnce(),
    ) {
        within("the call in B's handler", arrivals.recv()).await;
        meanwhile();
        held.release();
        flaky.fail_next(1);
        b.hub.recheck_members();
    }

    fn waiting_attempts(client: &PeerClient, member: MemberId) -> Option<u32> {
        client
            .outbox()
            .pending(Some(member))
            .first()
            .map(|entry| entry.attempts)
    }

    // -----------------------------------------------------------------------
    // One connection per teammate
    // -----------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread")]
    async fn one_connection_carries_the_events_connection_and_every_call() {
        let (mut a, b) = pair(Via::Iroh, true).await;
        let mut events = a.events();
        expect_event(&mut events, "B online", |e| is_presence(e, b.id(), true)).await;

        a.client.agents(b.id()).await.unwrap();
        a.client.roster(b.id()).await.unwrap();
        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        a.client.ask(b.id(), ask.clone()).await.unwrap();
        let request = peer_request(b.policy.shared.agent_id);
        a.client.create_request(b.id(), request).await.unwrap();
        expect_event(&mut events, "the answer", |e| {
            is_question(e, ask.question_id, QuestionStatus::Answered)
        })
        .await;

        let stats = b.stats();
        assert_eq!(stats.connections_admitted, 1);
        assert_eq!(stats.streams_served, 5, "the events connection and 4 calls");
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn calls_at_once_share_one_dial() {
        let (a, mut b) = iroh_instances(client_config()).await;
        b.serve().await;
        let id = b.id();

        let (one, two, three, four) = tokio::join!(
            a.client.agents(id),
            a.client.agents(id),
            a.client.agents(id),
            a.client.agents(id),
        );

        for reply in [one, two, three, four] {
            assert_eq!(reply.unwrap(), vec![b.policy.shared.clone()]);
        }
        assert_eq!(b.stats().connections_admitted, 1);
        close(a, b).await;
    }

    /// B's endpoint is up but serves nothing, so a dial to it waits out the
    /// connect timeout. Four dials in turn would take four times as long.
    #[tokio::test(flavor = "multi_thread")]
    async fn calls_at_once_share_one_failed_dial() {
        let (a, b) = iroh_instances(client_config()).await;
        let id = b.id();
        let connect = client_config().connect_timeout;

        let started = Instant::now();
        let (one, two, three, four) = tokio::join!(
            a.client.agents(id),
            a.client.agents(id),
            a.client.agents(id),
            a.client.agents(id),
        );
        let took = started.elapsed();

        for reply in [one, two, three, four] {
            assert_eq!(reply.unwrap_err().code, ErrorCode::PeerOffline);
        }
        assert!(took >= connect, "they waited for the dial: {took:?}");
        assert!(took < connect * 2, "one dial, not four in turn: {took:?}");
        close(a, b).await;
    }

    /// A's client is not started, so no events connection dials for it: the
    /// call itself finds the connection closed (or fails on it and is sent
    /// once more) and dials again.
    #[tokio::test(flavor = "multi_thread")]
    async fn after_the_server_closes_the_connection_the_next_call_dials_again() {
        let (a, mut b) = instances(Via::Iroh).await;
        b.serve().await;
        a.client.agents(b.id()).await.unwrap();
        a.client.agents(b.id()).await.unwrap();
        assert_eq!(b.stats().connections_admitted, 1);

        // Shutting the server down closes A's connection; a new one serves.
        b.stop().await;
        b.serve().await;

        let agents = a.client.agents(b.id()).await.unwrap();
        assert_eq!(agents, vec![b.policy.shared.clone()]);
        let stats = b.stats();
        assert_eq!((stats.connections_admitted, stats.streams_served), (1, 1));
        close(a, b).await;
    }

    // -----------------------------------------------------------------------
    // Sending a call once more
    // -----------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread")]
    async fn a_safe_call_on_a_kept_connection_closed_under_it_is_sent_once_more() {
        let (a, b, held, mut arrivals, flaky) = kept_connection().await;
        let ask = peer_ask(b.id(), b.policy.shared.agent_id);

        let (answer, ()) = tokio::join!(
            a.client.ask(b.id(), ask.clone()),
            close_mid_call(&b, &held, &mut arrivals, &flaky, || {}),
        );

        let accepted = answer.expect("answered on a fresh connection");
        assert_eq!(accepted.question_id, ask.question_id);
        assert_eq!(held.calls(), 2, "cut off once, then sent once more");
        let stats = b.stats();
        assert_eq!(stats.closed_unchecked, 1);
        assert_eq!(stats.connections_admitted, 2);
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unsafe_call_on_a_kept_connection_closed_under_it_is_offline_and_not_sent_again() {
        let (a, b, held, mut arrivals, flaky) = kept_connection().await;
        let question_id = QuestionId::generate();

        let (answer, ()) = tokio::join!(
            a.client
                .question_action(b.id(), question_id, PeerQuestionAction::Refresh),
            close_mid_call(&b, &held, &mut arrivals, &flaky, || {}),
        );

        assert_eq!(answer.unwrap_err().code, ErrorCode::PeerOffline);
        assert_eq!(held.calls(), 1, "B saw the refresh once");
        assert_eq!(
            b.stats().connections_admitted,
            1,
            "nothing was dialed for it"
        );
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_under_way_dials_nothing_once_the_client_stopped() {
        let (a, b, held, mut arrivals, flaky) = kept_connection().await;
        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let stop = || {
            a.client.shutdown();
            assert_eq!(a.client.kept_connections(), 0);
        };

        let (answer, ()) = tokio::join!(
            a.client.ask(b.id(), ask),
            close_mid_call(&b, &held, &mut arrivals, &flaky, stop),
        );

        assert_eq!(answer.unwrap_err().code, ErrorCode::PeerOffline);
        assert_eq!(a.client.kept_connections(), 0);
        assert_eq!(held.calls(), 1);
        assert_eq!(b.stats().connections_admitted, 1, "no dial after the stop");
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_under_way_dials_nothing_once_its_member_left_the_roster() {
        let (a, b, held, mut arrivals, flaky) = kept_connection().await;
        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let b_id = b.id();
        let leave = || {
            a.roster.remove_member(b_id, now()).unwrap();
            a.client.sync_members();
            assert_eq!(a.client.kept_connections(), 0);
        };

        let (answer, ()) = tokio::join!(
            a.client.ask(b_id, ask),
            close_mid_call(&b, &held, &mut arrivals, &flaky, leave),
        );

        assert_eq!(answer.unwrap_err().code, ErrorCode::PeerOffline);
        // The ask waits in the outbox, whose attempts find no key to dial.
        until("an attempt from the outbox", || {
            waiting_attempts(&a.client, b_id).is_some_and(|attempts| attempts >= 1)
        })
        .await;
        assert_eq!(a.client.kept_connections(), 0);
        assert_eq!(held.calls(), 1);
        assert_eq!(b.stats().connections_admitted, 1, "no dial after it left");
        close(a, b).await;
    }

    // -----------------------------------------------------------------------
    // What a failure means
    // -----------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread")]
    async fn a_close_for_the_servers_limits_is_offline_and_the_call_waits() {
        let (a, mut b) = iroh_instances(client_config()).await;
        b.server_config().max_connections_per_key = 1;
        b.serve().await;
        // A's endpoint already holds the one connection its key may have.
        let held = within("connect", a.endpoint().connect(b.endpoint().addr(), ALPN))
            .await
            .expect("connect");
        let call = request(&held, Method::GET, PATH_AGENTS, None);
        let (status, _) = within("a call on it", call).await.expect("an answer");
        assert_eq!(status.as_u16(), 200);

        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let waiting = a.client.ask(b.id(), ask).await.unwrap_err();

        assert_eq!(waiting.code, ErrorCode::PeerOffline);
        until("a failed attempt from the outbox", || {
            waiting_attempts(&a.client, b.id()).is_some_and(|attempts| attempts >= 1)
        })
        .await;
        assert_eq!(a.client.outbox().pending(Some(b.id())).len(), 1, "it waits");
        assert!(b.stats().refused_over_limit >= 1);
        drop(held);
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_membership_check_is_offline_and_the_call_waits_for_one_that_succeeds() {
        let (a, mut b) = iroh_instances(client_config()).await;
        let flaky = FlakyPolicy::new(b.policy.clone());
        flaky.fail_next(u32::MAX);
        b.authority = flaky.clone();
        b.serve().await;

        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let waiting = a.client.ask(b.id(), ask).await.unwrap_err();

        assert_eq!(waiting.code, ErrorCode::PeerOffline);
        until("a failed attempt from the outbox", || {
            waiting_attempts(&a.client, b.id()).is_some_and(|attempts| attempts >= 1)
        })
        .await;
        assert_eq!(a.client.outbox().pending(Some(b.id())).len(), 1, "it waits");
        let stats = b.stats();
        assert!(stats.refused_unchecked >= 1);
        assert_eq!(stats.refused_not_member, 0);

        flaky.fail_next(0);
        until("the outbox to empty", || {
            a.client.outbox().pending(None).is_empty()
        })
        .await;
        assert_eq!(b.ask.unique(), 1, "delivered once");
        close(a, b).await;
    }

    /// A call with no answer ends at the request timeout, past which it is
    /// not sent again, and its connection is not reused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_with_no_answer_ends_at_the_request_timeout_and_the_next_dials_again() {
        let timeout = Duration::from_millis(500);
        let config = PeerClientConfig {
            request_timeout: timeout,
            ..client_config()
        };
        let (a, mut b) = iroh_instances(config).await;
        let (held, _arrivals) = HeldAsk::new(b.ask.clone());
        b.asks = held.clone();
        b.serve().await;
        a.client.agents(b.id()).await.unwrap();

        let started = Instant::now();
        let cancel = PeerQuestionAction::Cancel;
        let stuck = a
            .client
            .question_action(b.id(), QuestionId::generate(), cancel)
            .await;
        let took = started.elapsed();

        assert_eq!(stuck.unwrap_err().code, ErrorCode::PeerOffline);
        assert!(took >= timeout && took < timeout * 4, "{took:?}");
        assert_eq!(held.calls(), 1, "not sent again");
        a.client.agents(b.id()).await.unwrap();
        assert_eq!(b.stats().connections_admitted, 2, "a new connection");
        close(a, b).await;
    }

    /// B's endpoint here is a bare acceptor, not the peer server: it reads
    /// the request head, sends the start of a reply, and resets the stream.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_reset_partway_through_a_reply_is_offline() {
        let (a, b) = iroh_instances(client_config()).await;
        let endpoint = b.endpoint().clone();
        let acceptor = tokio::spawn(async move {
            let incoming = endpoint.accept().await.expect("a connection");
            let connection = incoming.await.expect("a handshake");
            let (mut send, mut recv) = connection.accept_bi().await.expect("a stream");
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0; 1];
                recv.read_exact(&mut byte).await.expect("the request head");
                head.push(byte[0]);
            }
            let start = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                          content-length: 64\r\n\r\n{\"agents\":[";
            send.write_all(start).await.expect("the start of a reply");
            send.reset(VarInt::from_u32(7)).expect("reset");
            connection
        });

        let cut = a.client.agents(b.id()).await.unwrap_err();

        assert_eq!(cut.code, ErrorCode::PeerOffline);
        assert_eq!(a.client.kept_connections(), 0, "not reused");
        drop(within("the acceptor", acceptor).await.expect("acceptor"));
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_member_missing_from_the_roster_is_not_found() {
        let (a, mut b) = iroh_instances(client_config()).await;
        b.serve().await;
        let stranger = MemberId::generate();

        let refused = a.client.agents(stranger).await.unwrap_err();
        let ask = peer_ask(stranger, AgentId::generate());
        let not_queued = a.client.ask(stranger, ask).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::NotFound);
        assert_eq!(not_queued.code, ErrorCode::NotFound);
        assert!(a.client.outbox().pending(None).is_empty());
        assert_eq!(b.stats().connections_admitted, 0);
        close(a, b).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_member_without_an_iroh_identity_is_offline_and_calls_wait() {
        let (mut a, mut b) = instances(Via::Iroh).await;
        let tailnet = Member {
            tailscale_login: "minsu@github".into(),
            tailscale_node: "nminsu".into(),
            ..b.me.clone()
        };
        a.roster.put_member(&tailnet).unwrap();
        b.serve().await;
        a.client.start().unwrap();
        let mut events = a.events();
        expect_event(&mut events, "B offline", |e| is_presence(e, b.id(), false)).await;

        let refused = a.client.agents(b.id()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::PeerOffline);
        assert!(refused.message.contains("no iroh identity"), "{refused:?}");
        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        let waiting = a.client.ask(b.id(), ask).await.unwrap_err();
        assert_eq!(waiting.code, ErrorCode::PeerOffline);
        until("a failed retry", || {
            waiting_attempts(&a.client, b.id()).is_some_and(|attempts| attempts >= 1)
        })
        .await;
        assert_eq!(b.stats().connections_admitted, 0, "B was never dialed");
        close(a, b).await;
    }

    /// The server matches the pair, so an entry with an iroh identity in one
    /// field only, or a different one in each, is not dialed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_member_whose_two_fields_disagree_has_no_iroh_identity() {
        let (a, mut b) = iroh_instances(client_config()).await;
        b.serve().await;
        let other = whois_for(PeerKey(SecretKey::generate().public())).login;
        let identity = b.me.tailscale_node.clone();
        for (login, node) in [
            ("minsu@github".to_owned(), identity.clone()),
            (identity.clone(), "nminsu".to_owned()),
            (other, identity),
        ] {
            let entry = Member {
                tailscale_login: login,
                tailscale_node: node,
                ..b.me.clone()
            };
            a.roster.put_member(&entry).unwrap();

            let refused = a.client.agents(b.id()).await.unwrap_err();

            assert_eq!(refused.code, ErrorCode::PeerOffline, "{entry:?}");
            assert!(refused.message.contains("no iroh identity"), "{refused:?}");
        }
        assert_eq!(b.stats().connections_admitted, 0, "B was never dialed");
        close(a, b).await;
    }

    /// As on TCP, where B answers `403 not_member`: refused at once, and not
    /// queued.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_strangers_client_is_refused_as_not_member_and_nothing_waits() {
        let (mut a, mut b) = instances(Via::Iroh).await;
        b.roster.remove_member(a.id(), now()).unwrap();
        b.serve().await;
        a.client.start().unwrap();
        let mut events = a.events();
        expect_event(&mut events, "B offline", |e| is_presence(e, b.id(), false)).await;

        let ask = peer_ask(b.id(), b.policy.shared.agent_id);
        assert_eq!(
            a.client.ask(b.id(), ask).await.unwrap_err().code,
            ErrorCode::NotMember
        );
        let request = peer_request(b.policy.shared.agent_id);
        assert_eq!(
            a.client
                .create_request(b.id(), request)
                .await
                .unwrap_err()
                .code,
            ErrorCode::NotMember
        );
        assert_eq!(
            a.client.agents(b.id()).await.unwrap_err().code,
            ErrorCode::NotMember
        );
        assert!(a.client.outbox().pending(None).is_empty());
        let stats = b.stats();
        assert!(stats.refused_not_member >= 1);
        assert_eq!(stats.connections_admitted, 0);
        close(a, b).await;
    }

    fn peer_join() -> PeerJoin {
        PeerJoin {
            code: "7F3K-Q9PX".into(),
            github_login: "jisoo".into(),
            display_name: "Jisoo".into(),
        }
    }

    /// Over iroh the creator is reached by the key a link carries; a tailnet
    /// address is not dialed at all.
    #[tokio::test(flavor = "multi_thread")]
    async fn joining_with_a_tailnet_address_over_iroh_is_invalid_params() {
        let (a, mut b) = instances(Via::Iroh).await;
        b.serve().await;

        let refused = a.client.join("127.0.0.1", peer_join()).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::InvalidParams);
        assert!(refused.message.contains("over iroh"), "{refused:?}");
        assert_eq!(b.stats().connections_admitted, 0, "nothing was dialed");
        assert_eq!(b.stats().guests_admitted, 0);
        close(a, b).await;
    }

    /// B serves no joins and has no invitation open, so A's key, which B does
    /// not hold as a member, is closed out as a stranger.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_to_a_creator_with_no_open_invitation_is_not_found() {
        let (a, mut b) = instances(Via::Iroh).await;
        b.roster.remove_member(a.id(), now()).unwrap();
        b.serve().await;
        let creator = b.me.tailscale_node.clone();

        let refused = a.client.join(&creator, peer_join()).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::NotFound);
        assert!(
            refused.message.contains("no open invitation"),
            "{refused:?}"
        );
        let stats = b.stats();
        assert!(stats.refused_not_member >= 1);
        assert_eq!(stats.guests_admitted, 0);
        close(a, b).await;
    }

    /// B's endpoint is up but serves nothing, so the dial waits out the
    /// connect timeout.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_to_a_creator_that_cannot_be_reached_is_offline() {
        let (a, b) = instances(Via::Iroh).await;
        let creator = b.me.tailscale_node.clone();

        let refused = a.client.join(&creator, peer_join()).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::PeerOffline);
        close(a, b).await;
    }
}
