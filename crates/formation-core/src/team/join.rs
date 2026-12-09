//! Joining: the invitee's `team_join` command and the creator's
//! `POST /v1/team/join` handler.
//!
//! Over iroh (TASK-047) the caller is the key the QUIC handshake proved, as the
//! identity `iroh:<key>` in both WhoIs fields, so the new member is recorded
//! with that identity and the peer server admits that key as a member from
//! then on. The rules are the tailnet's: the conflict check and the retry from
//! the same node read the identity as they read a Tailscale login and node,
//! and the code checks and limits are the same. One differs in effect: a
//! stranger makes new keys freely, so the limit on bad codes per caller holds
//! nobody back, and the limit for all callers together is what bounds
//! guessing.
//!
//! The invitee's Mac checks the reply before it stores anything: the team, a
//! roster version above 0 that the store can hold, at most
//! [`MAX_ROSTER_MEMBERS`] members, each with a GitHub login and display name
//! the creator's Mac would have taken, the roster's consistency, and over iroh
//! the identities of this Mac and the creator.
//!
//! Still open:
//!
//! - A stranger can use up that total limit while an invitation is open, so a
//!   real invitee is told to try again later (there is no limit by source
//!   address yet).
//! - The link is a bearer token, and the joiner's name and GitHub login are
//!   self-asserted: whoever holds a link within its 24 hours can join, from
//!   anywhere over iroh, where on the tailnet Tailscale stood between a leaked
//!   link and the team. Before iroh is the default this needs the creator's
//!   approval of each join, or a strong secret in the link; both change the
//!   contract.
//! - The invitee's writes after a valid reply (members, `me`, then the team)
//!   are not one transaction. A store error or crash between them leaves
//!   members and `me` without a team row: the Mac counts as not in a team, and
//!   a later join can then fail on the uniqueness of those leftover members'
//!   logins until they are cleared.

use formation_proto::common::{ApiError, ErrorCode, MemberId};
use formation_proto::peer::{PeerJoin, PeerJoinAccepted};
use formation_proto::team::{Invitation, Member, MemberRole, Team, TeamJoin, WhoIs};

use super::code;
use super::identity;
use super::link::{IROH_IDENTITY_PREFIX, InvitationLink};
use super::roster::{self, MAX_ROSTER_MEMBERS, RosterChange};
use super::service::{IROH_TEAM_PORT, IrohSelf, TeamService, conflict};
use crate::ports::{Result, TeamRecord, TeamRepo};

impl<S: TeamRepo + Send + Sync + ?Sized> TeamService<S> {
    /// `POST /v1/team/join` on the creator's Mac: the one peer call that skips the
    /// member check. `caller` is the connection's Tailscale WhoIs (`None` for a
    /// tagged or unknown node); the new member's Tailscale login and node come from
    /// it, never from the body.
    ///
    /// In order: `not_found` on a Mac that is not the creator's; `not_member` for a
    /// caller without a Tailscale user; `rate_limited` after too many bad codes;
    /// `invalid_params` for a malformed GitHub login; `conflict` when the caller's
    /// Tailscale or GitHub account is already a member; `not_found` for an unknown,
    /// used, or expired code, which counts as a bad attempt. A caller retrying its
    /// own successful join gets the same answer again.
    pub fn handle_join(&self, caller: Option<&WhoIs>, join: &PeerJoin) -> Result<PeerJoinAccepted> {
        let mut limiter = self.lock();
        if !self.is_creator()? {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "this Mac does not take joins; they go to the team creator's Mac",
            ));
        }
        let record = self.record()?;
        let whois = identity::person(caller)?;
        let now = self.now();
        limiter.check(&whois.login, now)?;
        let github_login = identity::github_login(&join.github_login)?;
        let display_name = identity::display_name(&join.display_name, &github_login);
        let invitation = match code::normalize(&join.code) {
            Some(code) => self.store.invitation_by_code(&code)?,
            None => None,
        };

        if let Some(member) = self.store.member_by_tailscale(&whois.login)? {
            let retry = member.tailscale_node == whois.node
                && invitation
                    .as_ref()
                    .is_some_and(|i| i.used_by == Some(member.id));
            if retry {
                return self.accepted(&record, member.id);
            }
            if whois.login.starts_with(IROH_IDENTITY_PREFIX) {
                return Err(conflict("this Mac's key is already a member of the team"));
            }
            return Err(conflict(
                "this Tailscale account is already a member of the team",
            ));
        }

        let invitation = match invitation {
            Some(i) if i.used_by.is_none() && i.expires_at > now => i,
            refused => {
                let message = match refused {
                    None => "no such invitation; check the link or ask for a new one",
                    Some(i) if i.used_by.is_some() => {
                        "this invitation was already used; ask for a new link"
                    }
                    Some(_) => "this invitation has expired; ask for a new link",
                };
                limiter.record_failure(&whois.login, now);
                return Err(ApiError::new(ErrorCode::NotFound, message));
            }
        };

        if self
            .store
            .members()?
            .iter()
            .any(|m| m.github_login.eq_ignore_ascii_case(&github_login))
        {
            return Err(conflict(
                "this GitHub account is already a member of the team",
            ));
        }
        let member = Member {
            id: MemberId::generate(),
            github_login,
            display_name,
            tailscale_login: whois.login.clone(),
            tailscale_node: whois.node.clone(),
            role: MemberRole::Member,
            joined_at: now,
            online: true,
            last_seen_at: Some(now),
        };
        self.store.put_member(&member)?;
        let mut record = record;
        if record.open_invitation.as_ref() == Some(&invitation.code) {
            record.open_invitation = None;
        }
        self.store.put_invitation(&Invitation {
            used_by: Some(member.id),
            used_at: Some(now),
            ..invitation
        })?;
        let record = self.commit_roster(record, vec![])?;
        self.changed(&record)?;
        self.accepted(&record, member.id)
    }

    fn accepted(&self, record: &TeamRecord, member_id: MemberId) -> Result<PeerJoinAccepted> {
        Ok(PeerJoinAccepted {
            member_id,
            members: self.store.members()?,
            team_id: Some(record.id),
            version: record.roster_version,
        })
    }

    /// `team_join` on the invitee's Mac: reads the pasted link, sends the code with
    /// this Mac's GitHub login to the creator's Mac, and stores the roster it gets
    /// back. `invalid_params` for a link that does not parse; `conflict` when this
    /// Mac is already in a team; the creator's errors (`not_found` for an expired
    /// link) and `peer_offline` come through unchanged.
    ///
    /// A link of the iroh form needs this Mac's iroh identity
    /// ([`LocalIdentity::iroh_self`](super::LocalIdentity::iroh_self)) and a build
    /// with the `iroh` feature (`invalid_params` otherwise). The reply must list
    /// this Mac under that identity and the creator under the link's key, so
    /// the creator's Mac admits this one as a member and this one dials the
    /// creator by its key; the team is stored with the creator's key.
    pub async fn join(&self, request: &TeamJoin) -> Result<Team> {
        if self.store.team()?.is_some() {
            return Err(conflict("this Mac is already in a team"));
        }
        let link = InvitationLink::parse(&request.code)?;
        let iroh = match link.key {
            Some(_) => Some(self.iroh_joiner()?),
            None => None,
        };
        let github_login = identity::github_login(&self.identity.github_login()?)?;
        let display_name =
            identity::display_name(request.display_name.as_deref().unwrap_or(""), &github_login);
        let join = PeerJoin {
            code: link.code.clone(),
            github_login,
            display_name,
        };
        let accepted = self.peers.join(&link.address(), join).await?;

        let bad_reply = |message: &str| {
            ApiError::new(
                ErrorCode::Internal,
                format!("the team creator's Mac sent a bad join reply: {message}"),
            )
        };
        if accepted.team_id.is_some_and(|id| id != link.team) {
            return Err(bad_reply("it is for another team"));
        }
        // Checked before anything is stored, so a bad reply leaves no trace.
        if let Some(problem) = reply_problem(&accepted) {
            return Err(bad_reply(problem));
        }
        let creator =
            roster::check(&accepted.members).map_err(|error| bad_reply(&error.message))?;
        let Some(joined) = accepted.members.iter().find(|m| m.id == accepted.member_id) else {
            return Err(bad_reply("the roster does not list the new member"));
        };
        let creator_key = link.key.as_ref().map(|_| link.address());
        if let (Some(me), Some(key)) = (&iroh, &creator_key) {
            if !holds(joined, &me.identity) {
                return Err(bad_reply("it records this Mac under another identity"));
            }
            if !holds(creator, key) {
                return Err(bad_reply("its creator is not the key the link names"));
            }
        }

        let _guard = self.lock();
        if self.store.team()?.is_some() {
            return Err(conflict("this Mac is already in a team"));
        }
        for member in &accepted.members {
            self.store.put_member(member)?;
        }
        self.store.set_me(accepted.member_id)?;
        let record = TeamRecord {
            id: link.team,
            creator_port: match creator_key {
                Some(_) => IROH_TEAM_PORT,
                None => link.port,
            },
            creator_host: link.host,
            roster_version: accepted.version,
            open_invitation: None,
        };
        match &creator_key {
            Some(key) => self.store.put_team_with_key(&record, key)?,
            None => self.store.put_team(Some(&record))?,
        }
        let team = self.changed(&record)?;
        // The joined roster is a roster change on this Mac like an applied one: it
        // is what tells `forward_roster`'s callback (the peer client) to open
        // links to the new teammates. Nothing else would, since the creator's
        // push travels over a link this Mac does not have yet. No receiver (no
        // peer server running) is fine.
        let _ = self.roster_tx.send(RosterChange {
            version: record.roster_version,
            members: self.store.members()?,
            removed: vec![],
        });
        Ok(team)
    }

    /// This Mac's iroh identity, to join with a link of the iroh form.
    fn iroh_joiner(&self) -> Result<IrohSelf> {
        let invalid = |message: &str| ApiError::new(ErrorCode::InvalidParams, message);
        if !cfg!(feature = "iroh") {
            return Err(invalid(
                "this build of Formation cannot join a team over iroh, and the link is for iroh",
            ));
        }
        self.identity.iroh_self()?.ok_or_else(|| {
            invalid(
                "this Mac reaches its team over the tailnet, so it cannot use a link for iroh; \
                 ask for a link with the creator's address",
            )
        })
    }
}

/// What is wrong with a join reply that `roster::check` does not look at: a
/// roster version of 0 or one the store cannot hold, more than
/// [`MAX_ROSTER_MEMBERS`] members, or a member whose GitHub login or display
/// name the creator's Mac would not have taken in a join request.
fn reply_problem(accepted: &PeerJoinAccepted) -> Option<&'static str> {
    if accepted.version == 0 || i64::try_from(accepted.version).is_err() {
        return Some("its roster version is not valid");
    }
    if accepted.members.len() > MAX_ROSTER_MEMBERS {
        return Some("its roster lists more members than any team has");
    }
    let well_formed = |member: &Member| {
        identity::github_login(&member.github_login).is_ok_and(|login| login == member.github_login)
            && identity::display_name(&member.display_name, &member.github_login)
                == member.display_name
    };
    if !accepted.members.iter().all(well_formed) {
        return Some("it lists a member whose GitHub login or name is not valid");
    }
    None
}

/// Whether `member` is recorded with `identity` in both fields, as the peer
/// server matches it.
fn holds(member: &Member, identity: &str) -> bool {
    member.tailscale_login == identity && member.tailscale_node == identity
}
