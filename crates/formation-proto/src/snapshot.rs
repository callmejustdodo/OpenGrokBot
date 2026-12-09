//! Owner: C (app).
//!
//! The snapshot a client takes on connect, before applying events in order
//! (frontend architecture, "Data flow"), and the settings it shows.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agent::{Agent, Attention, HarnessStatus, Schedule};
use crate::ask::Question;
use crate::common::{RequestId, Seq, Timestamp, commands};
use crate::harness::Conversation;
use crate::peer::SharedAgentView;
use crate::policy::{Approval, Rule, ShareSettings};
use crate::request::WorkRequest;
use crate::team::{JoinAttempt, Team};

/// Everything the UI shows, as of event `seq`. Apply events with a higher `seq` in
/// order; on a gap, take a new snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Snapshot {
    pub seq: Seq,
    /// `None` until this Mac creates or joins a team (SC-001).
    pub team: Option<Team>,
    /// The join this Mac asked for that waits for the creator's approval or ended
    /// without one; `None` when there is none or once this Mac is a member.
    #[serde(default)]
    pub join: Option<JoinAttempt>,
    pub agents: Vec<Agent>,
    pub shares: Vec<ShareSettings>,
    pub schedules: Vec<Schedule>,
    /// The recent end of each of my agents' conversations.
    pub conversations: Vec<Conversation>,
    pub teammate_agents: Vec<SharedAgentView>,
    /// Unresolved needs-attention items.
    pub inbox: Vec<Attention>,
    /// Questions I asked and questions asked of me.
    pub questions: Vec<Question>,
    /// Requests I sent and requests to my agents.
    pub requests: Vec<WorkRequest>,
    pub approvals: Vec<Approval>,
    pub rules: Vec<Rule>,
    pub harnesses: Vec<HarnessStatus>,
    pub settings: Settings,
    /// The formationd that took this snapshot. The app compares `protocol` with its
    /// own [`PROTOCOL_VERSION`] on connect.
    pub daemon: DaemonInfo,
    /// Whether this Mac can reach the tailnet; kept current by `network.update`.
    pub network: NetworkStatus,
}

/// The contract version. Raise on any breaking contract change, so an app and a
/// formationd built from different contracts can tell (the app asks to restart
/// formationd).
pub const PROTOCOL_VERSION: u32 = 1;

/// The running formationd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DaemonInfo {
    /// formationd's package version, such as `0.1.0`.
    pub version: String,
    /// The [`PROTOCOL_VERSION`] formationd was built with.
    pub protocol: u32,
}

impl DaemonInfo {
    /// This build's formationd: the given package version and [`PROTOCOL_VERSION`].
    pub fn current(version: &str) -> Self {
        Self {
            version: version.to_owned(),
            protocol: PROTOCOL_VERSION,
        }
    }
}

/// This Mac's network, as far as collaboration needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NetworkStatus {
    /// `false` when Tailscale is off or this Mac is not on the tailnet; teammates
    /// are then unreachable (SC-002 offline).
    pub tailnet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Language {
    Ko,
    En,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NotificationSettings {
    pub enabled: bool,
    pub muted_until: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Settings {
    /// `None` follows the macOS language (D-033).
    pub language: Option<Language>,
    pub notifications: NotificationSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            notifications: NotificationSettings {
                enabled: true,
                muted_until: None,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Take a snapshot; events with a higher `seq` follow as `event` notifications.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SnapshotGet {}

/// Replaces all settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SettingsUpdate {
    pub settings: Settings,
}

commands! {
    SnapshotGet => "snapshot" -> Snapshot;
    SettingsUpdate => "settings_update" -> Settings;
}

/// `settings.update`: settings changed from any window or the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SettingsUpdateEvent {
    pub settings: Settings,
}

/// `network.update`: the tailnet became reachable or unreachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NetworkUpdateEvent {
    pub network: NetworkStatus,
}

/// `request.removed`: a request left the snapshot's `requests`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RequestRemovedEvent {
    pub request_id: RequestId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::roundtrip;
    use crate::{agent, ask, harness, peer, policy, request, team};

    #[test]
    fn a_full_snapshot_round_trips() {
        let team = team::samples::team();
        let (me, mate) = (team.members[0].id, team.members[1].id);
        let agent = agent::samples::agent();
        let snapshot = Snapshot {
            seq: Seq(42),
            agents: vec![agent.clone()],
            shares: vec![policy::ShareSettings::private(agent.id)],
            schedules: vec![agent::samples::schedule(agent.id)],
            conversations: vec![harness::samples::conversation(agent.id)],
            teammate_agents: vec![peer::samples::shared_agent(mate)],
            inbox: vec![agent::samples::attention(agent.id)],
            questions: vec![ask::samples::question(mate, me, agent.id)],
            requests: vec![request::samples::work_request(me, agent.id)],
            approvals: vec![policy::samples::approval(agent.id, mate)],
            rules: vec![policy::samples::rule(agent.id, mate)],
            harnesses: vec![agent::samples::harness_status()],
            settings: Settings {
                language: Some(Language::Ko),
                ..Settings::default()
            },
            team: Some(team),
            // A member has no join attempt.
            join: None,
            daemon: DaemonInfo::current("0.1.0"),
            network: NetworkStatus { tailnet: true },
        };
        let json = roundtrip(&snapshot);
        assert_eq!(json["seq"], 42);
        assert_eq!(json["settings"]["language"], "ko");
        assert_eq!(json["daemon"]["protocol"], PROTOCOL_VERSION);
        assert_eq!(json["network"]["tailnet"], true);
        assert!(json["join"].is_null());
    }

    #[test]
    fn an_empty_first_run_snapshot_round_trips() {
        let snapshot = Snapshot {
            seq: Seq(0),
            team: None,
            // Waiting for the creator's approval.
            join: Some(team::samples::join_attempt()),
            agents: vec![],
            shares: vec![],
            schedules: vec![],
            conversations: vec![],
            teammate_agents: vec![],
            inbox: vec![],
            questions: vec![],
            requests: vec![],
            approvals: vec![],
            rules: vec![],
            harnesses: vec![],
            settings: Settings::default(),
            daemon: DaemonInfo::current("0.1.0"),
            network: NetworkStatus { tailnet: false },
        };
        let json = roundtrip(&snapshot);
        assert!(json["team"].is_null());
        assert_eq!(json["join"]["state"], "waiting");

        // Additive field: JSON written before `join` existed still decodes.
        let mut old = json;
        old.as_object_mut().unwrap().remove("join");
        let read: Snapshot = serde_json::from_value(old).unwrap();
        assert_eq!(
            read,
            Snapshot {
                join: None,
                ..snapshot
            }
        );
    }
}
