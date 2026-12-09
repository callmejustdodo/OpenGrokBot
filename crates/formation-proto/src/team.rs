//! Owner: B (collaboration core).
//!
//! Team members, invitations, and identity (FR-008, D-046). The creator's Mac holds
//! the authoritative, versioned roster (tech spec, "Team and roster").

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::common::{InvitationId, MemberId, Timestamp, commands};

/// The team, chosen by the creator's Mac when the team is created. Invitation links
/// carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamId(pub Uuid);

impl TeamId {
    /// A new time-ordered ID (UUIDv7, as the data model requires).
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for TeamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for TeamId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemberRole {
    /// Created the team; manages the roster.
    Creator,
    Member,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Member {
    pub id: MemberId,
    /// Unique per team.
    pub github_login: String,
    pub display_name: String,
    /// Must match Tailscale WhoIs on every peer request, with `tailscale_node`.
    pub tailscale_login: String,
    /// The node's Tailscale `StableID` (see [`WhoIs::node`]).
    pub tailscale_node: String,
    pub role: MemberRole,
    pub joined_at: Timestamp,
    pub online: bool,
    pub last_seen_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Invitation {
    pub id: InvitationId,
    /// The short code, such as `7F3K-Q9PX`. Works once, until `expires_at`.
    pub code: String,
    pub created_by: MemberId,
    /// 24 hours after the invitation is made.
    pub expires_at: Timestamp,
    pub used_by: Option<MemberId>,
    pub used_at: Option<Timestamp>,
    /// What the invitee pastes: `formation://join/<code>?host=<host>&port=<port>&team=<team id>`,
    /// carrying the creator's tailnet address (tech spec, "Team and roster").
    #[serde(default)]
    pub link: String,
}

/// A [`JoinRequest`], chosen by the creator's Mac when the request arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct JoinRequestId(pub Uuid);

impl JoinRequestId {
    /// A new time-ordered ID (UUIDv7, as the data model requires).
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for JoinRequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for JoinRequestId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

/// A request to join that waits for the creator's decision. The name and the GitHub
/// login are what the caller's Mac sent; nothing proves them. The first call fixes
/// the name and the login; later calls from the same key cannot change them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct JoinRequest {
    pub id: JoinRequestId,
    pub display_name: String,
    /// What the caller's Mac sent, unproven; `None` when it sent none (a GitHub
    /// account becomes optional with TASK-053).
    pub github_login: Option<String>,
    /// Six digits, chosen by the creator's Mac for this request. Both people see it,
    /// and the creator approves the request whose code the invitee reads out.
    pub check_code: String,
    pub requested_at: Timestamp,
    /// The request ends with its invitation.
    pub expires_at: Timestamp,
}

/// The single team this Mac belongs to (one team in the first version).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Team {
    pub me: MemberId,
    pub members: Vec<Member>,
    /// The open invitation, shown to the creator.
    pub invitation: Option<Invitation>,
    /// Requests that wait for this Mac's owner to decide; empty on every Mac but the
    /// creator's.
    #[serde(default)]
    pub join_requests: Vec<JoinRequest>,
}

/// The join this Mac asked for over a link that needs the creator's approval. It
/// stays, with its last state, until this Mac's owner clears it with
/// `team_join_cancel` or starts another join, so the app can still say how it ended
/// after a restart. When the creator approves, this Mac is a member: the attempt
/// goes away and `team` appears (the `team.update` event is sent first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct JoinAttempt {
    pub team_id: TeamId,
    /// As [`JoinRequest::check_code`]: the code this Mac's owner reads out to the
    /// creator.
    pub check_code: String,
    pub state: JoinAttemptState,
    pub requested_at: Timestamp,
    /// The request ends with its invitation.
    pub expires_at: Timestamp,
}

/// Where a [`JoinAttempt`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum JoinAttemptState {
    /// The creator has not decided.
    Waiting,
    /// The creator refused.
    Denied,
    /// The invitation expired or the creator replaced it.
    Expired,
    /// The creator approved another request with this invitation.
    Taken,
    /// The join could not finish (for example the creator's reply did not pass this
    /// Mac's checks). Also what an older build reads for a state it does not know
    /// yet.
    #[serde(other)]
    Failed,
}

/// What `team_join_start` did: joined at once, or waits for the creator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum TeamJoinOutcome {
    Joined { team: Team },
    Waiting { join: JoinAttempt },
}

/// The creator's answer to a [`JoinRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum JoinDecision {
    Approve,
    Deny,
}

/// Tailscale WhoIs on a peer connection. A tagged node has no user, so it has no
/// `WhoIs` and is never a member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WhoIs {
    /// `UserProfile.LoginName`.
    pub login: String,
    /// `Node.StableID`, which survives a rename, unlike the node's name.
    pub node: String,
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Creates the team with me as creator. My GitHub login comes from the `gh` session
/// in the MVP (backend architecture, "Identity and team").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamCreate {
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamInvite {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoin {
    /// What the invitee pasted: the invitation link ([`Invitation::link`]). A bare
    /// code has no address, so it is refused.
    pub code: String,
    pub display_name: Option<String>,
}

/// Joins with an invitation link of either form. A tailnet link joins at once; a
/// link with the creator's key waits for the creator's approval. `team_join` keeps
/// its present behavior until the creator's approval is served; after that it
/// refuses a link that needs approval with `invalid_params` and sends nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoinStart {
    /// What the invitee pasted: the invitation link ([`Invitation::link`]). A bare
    /// code has no address, so it is refused.
    pub code: String,
    pub display_name: Option<String>,
}

/// Stops waiting for the creator's approval, or clears a join that ended. The
/// creator's Mac is not told; the request stays there until the invitation ends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoinCancel {}

/// Creator only. Approving adds the member and uses the invitation; denying refuses
/// that key for the rest of the invitation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoinDecide {
    pub request_id: JoinRequestId,
    pub decision: JoinDecision,
    /// The code the creator typed in, when the app asks for it. When present,
    /// approving succeeds only if it equals the request's check code.
    #[serde(default)]
    pub check_code: Option<String>,
}

/// Creator only. Ends the member's access at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamRemove {
    pub member_id: MemberId,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamLeave {}

commands! {
    TeamCreate => "team_create" -> Team;
    TeamInvite => "team_invite" -> Invitation;
    TeamJoin => "team_join" -> Team;
    TeamRemove => "team_remove" -> Team;
    TeamLeave => "team_leave" -> ();
    TeamJoinStart => "team_join_start" -> TeamJoinOutcome;
    TeamJoinCancel => "team_join_cancel" -> ();
    TeamJoinDecide => "team_join_decide" -> Team;
}

/// `team.update`: a member joined, left, was removed, or the invitation changed. Also
/// sent when a join request arrives or ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamUpdateEvent {
    pub team: Team,
}

/// `join.update`: the snapshot's `join` changed; `None` when it was cleared or this
/// Mac became a member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct JoinUpdateEvent {
    pub join: Option<JoinAttempt>,
}

#[cfg(test)]
pub(crate) mod samples {
    use super::*;
    use crate::testutil::t0;

    pub fn member(login: &str, role: MemberRole) -> Member {
        Member {
            id: MemberId::generate(),
            github_login: login.into(),
            display_name: login.into(),
            tailscale_login: format!("{login}@github"),
            tailscale_node: format!("{login}-mbp"),
            role,
            joined_at: t0(),
            online: true,
            last_seen_at: Some(t0()),
        }
    }

    pub fn team() -> Team {
        let me = member("dohyeon", MemberRole::Creator);
        let mate = member("baekdusan", MemberRole::Member);
        Team {
            me: me.id,
            invitation: Some(Invitation {
                id: InvitationId::generate(),
                code: "7F3K-Q9PX".into(),
                created_by: me.id,
                expires_at: t0(),
                used_by: None,
                used_at: None,
                link: format!(
                    "formation://join/7F3K-Q9PX?host=dohyeon-mbp.tail0000.ts.net&port=7413&team={}",
                    TeamId::generate()
                ),
            }),
            members: vec![me, mate],
            join_requests: vec![join_request()],
        }
    }

    pub fn join_request() -> JoinRequest {
        JoinRequest {
            id: JoinRequestId::generate(),
            display_name: "Minsu".into(),
            github_login: Some("minsu".into()),
            check_code: "482913".into(),
            requested_at: t0(),
            expires_at: t0(),
        }
    }

    /// A join that waits for the creator; this Mac has no team yet.
    pub fn join_attempt() -> JoinAttempt {
        JoinAttempt {
            team_id: TeamId::generate(),
            check_code: "482913".into(),
            state: JoinAttemptState::Waiting,
            requested_at: t0(),
            expires_at: t0(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::samples::{join_attempt, team};
    use super::*;
    use crate::common::Command;
    use crate::testutil::roundtrip;

    #[test]
    fn team_round_trips() {
        let team = team();
        let json = roundtrip(&TeamUpdateEvent { team: team.clone() });
        assert_eq!(json["team"]["members"][0]["role"], "creator");
        assert!(
            json["team"]["invitation"]["link"]
                .as_str()
                .is_some_and(|link| link.starts_with("formation://join/7F3K-Q9PX?"))
        );
        roundtrip(&TeamJoin {
            code: "formation://join/7F3K-Q9PX?host=100.64.0.1&port=7413&team=x".into(),
            display_name: None,
        });
        roundtrip(&TeamRemove {
            member_id: team.members[1].id,
        });
        roundtrip(&WhoIs {
            login: "baekdusan@github".into(),
            node: "nV3Ak1gn8j11CNTRL".into(),
        });
        let id = TeamId::generate();
        assert_eq!(roundtrip(&id), serde_json::json!(id.to_string()));
        assert_eq!(id.to_string().parse::<TeamId>().unwrap(), id);
    }

    #[test]
    fn an_invitation_without_a_link_still_reads() {
        // Additive field: JSON written before `link` existed still decodes.
        let mut json = serde_json::to_value(team().invitation.unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("link");
        let invitation: Invitation = serde_json::from_value(json).unwrap();
        assert_eq!(invitation.link, "");
    }

    #[test]
    fn join_approval_payloads_round_trip() {
        let team = team();
        let request = &team.join_requests[0];
        let json = roundtrip(&team);
        assert_eq!(json["join_requests"][0]["check_code"], "482913");
        assert_eq!(json["join_requests"][0]["github_login"], "minsu");
        // A GitHub account is optional (TASK-053).
        let json = roundtrip(&JoinRequest {
            github_login: None,
            ..request.clone()
        });
        assert!(json["github_login"].is_null());

        let id = JoinRequestId::generate();
        assert_eq!(roundtrip(&id), serde_json::json!(id.to_string()));
        assert_eq!(id.to_string().parse::<JoinRequestId>().unwrap(), id);

        assert_eq!(TeamJoinStart::METHOD, "team_join_start");
        roundtrip(&TeamJoinStart {
            code: "formation://join/7F3K-Q9PX?team=x".into(),
            display_name: Some("Minsu".into()),
        });
        assert_eq!(roundtrip(&TeamJoinCancel {}), serde_json::json!({}));
        let json = roundtrip(&TeamJoinDecide {
            request_id: request.id,
            decision: JoinDecision::Approve,
            check_code: Some("482913".into()),
        });
        assert_eq!(json["decision"], "approve");
        assert_eq!(json["check_code"], "482913");
        assert_eq!(roundtrip(&JoinDecision::Deny), "deny");
        // Additive field: a decision without `check_code` still reads.
        let decide: TeamJoinDecide = serde_json::from_value(serde_json::json!({
            "request_id": request.id,
            "decision": "deny",
        }))
        .unwrap();
        assert_eq!(decide.check_code, None);

        let json = roundtrip(&TeamJoinOutcome::Joined { team: team.clone() });
        assert_eq!(json["state"], "joined");
        assert_eq!(json["team"]["me"], serde_json::json!(team.me));
        let json = roundtrip(&TeamJoinOutcome::Waiting {
            join: join_attempt(),
        });
        assert_eq!(json["state"], "waiting");
        assert_eq!(json["join"]["state"], "waiting");
        assert_eq!(json["join"]["check_code"], "482913");

        let json = roundtrip(&JoinUpdateEvent {
            join: Some(join_attempt()),
        });
        assert_eq!(json["join"]["state"], "waiting");
        assert!(roundtrip(&JoinUpdateEvent { join: None })["join"].is_null());
    }

    #[test]
    fn join_attempt_states_have_their_wire_names() {
        for (state, name) in [
            (JoinAttemptState::Waiting, "waiting"),
            (JoinAttemptState::Denied, "denied"),
            (JoinAttemptState::Expired, "expired"),
            (JoinAttemptState::Taken, "taken"),
            (JoinAttemptState::Failed, "failed"),
        ] {
            assert_eq!(roundtrip(&state), name);
            let attempt = JoinAttempt {
                state,
                ..join_attempt()
            };
            assert_eq!(roundtrip(&attempt)["state"], name);
        }
        // A state from a newer build reads as `failed`.
        let state: JoinAttemptState = serde_json::from_value(serde_json::json!("paused")).unwrap();
        assert_eq!(state, JoinAttemptState::Failed);
    }

    #[test]
    fn a_team_without_join_requests_still_reads() {
        // Additive field: JSON written before `join_requests` existed still decodes.
        let mut json = serde_json::to_value(team()).unwrap();
        json.as_object_mut().unwrap().remove("join_requests");
        let team: Team = serde_json::from_value(json).unwrap();
        assert!(team.join_requests.is_empty());
    }
}
