//! The team over iroh (TASK-047), against the testkit's in-memory store and
//! fake peers: creating a team and inviting with an iroh identity, the
//! creator's join handler with a caller named by its key, and the invitee's
//! checks of the reply. The two services talking over real iroh endpoints are
//! in `peer/iroh_join_test.rs`.

use std::sync::{Arc, Mutex};

use formation_proto::common::{ApiError, ErrorCode, MemberId};
use formation_proto::peer::PeerJoin;
use formation_proto::team::{MemberRole, TeamJoin, WhoIs};

use super::*;
use crate::ports::{Peers, Result, TeamRepo};
use crate::testkit::RecordingEventSink;
use crate::testkit::collab::{FakePeers, MemoryCollabStore};

/// RFC 8032's first and second test keys: ed25519 keys this build can name
/// without the `iroh` feature.
const CREATOR_KEY: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
const JOINER_KEY: &str = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c";

fn identity(key: &str) -> String {
    format!("iroh:{key}")
}

fn whois(key: &str) -> WhoIs {
    IrohSelf {
        identity: identity(key),
    }
    .whois()
}

const TAILNET_HOST: &str = "dohyeon-mbp.tail0000.ts.net";

/// This Mac, reached over iroh as `iroh` when set (it may change, as a key
/// file recreated would change it), and on the tailnet only when `tailnet`.
struct Me {
    iroh: Mutex<Option<String>>,
    tailnet: bool,
    github_login: String,
}

impl Me {
    fn set_iroh(&self, key: Option<&str>) {
        *self.iroh.lock().unwrap() = key.map(identity);
    }
}

impl LocalIdentity for Me {
    fn tailnet_self(&self) -> Result<TailnetSelf> {
        if !self.tailnet {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "Tailscale is not running",
            ));
        }
        Ok(TailnetSelf {
            whois: WhoIs {
                login: format!("{}@example.com", self.github_login),
                node: "nDOHYEON".into(),
            },
            host: TAILNET_HOST.into(),
        })
    }

    fn github_login(&self) -> Result<String> {
        Ok(self.github_login.clone())
    }

    fn iroh_self(&self) -> Result<Option<IrohSelf>> {
        let identity = self.iroh.lock().unwrap().clone();
        Ok(identity.map(|identity| IrohSelf { identity }))
    }
}

fn service(
    iroh: Option<&str>,
    github_login: &str,
    peers: Arc<dyn Peers>,
) -> (Arc<MemoryCollabStore>, TeamService<MemoryCollabStore>) {
    let (store, team, _) = service_with(iroh, false, github_login, peers);
    (store, team)
}

fn service_with(
    iroh: Option<&str>,
    tailnet: bool,
    github_login: &str,
    peers: Arc<dyn Peers>,
) -> (
    Arc<MemoryCollabStore>,
    TeamService<MemoryCollabStore>,
    Arc<Me>,
) {
    let store = Arc::new(MemoryCollabStore::new());
    let me = Arc::new(Me {
        iroh: Mutex::new(iroh.map(identity)),
        tailnet,
        github_login: github_login.into(),
    });
    let team = TeamService::new(
        store.clone(),
        me.clone(),
        peers,
        Arc::new(RecordingEventSink::default()),
        system_clock(),
        TeamConfig::default(),
    );
    (store, team, me)
}

fn creator() -> (Arc<MemoryCollabStore>, TeamService<MemoryCollabStore>) {
    let (store, team) = service(
        Some(CREATOR_KEY),
        "dohyeon",
        Arc::new(FakePeers::new(MemberId::generate())),
    );
    team.create(Some("Dohyeon")).expect("create");
    (store, team)
}

fn peer_join(code: &str, github_login: &str) -> PeerJoin {
    PeerJoin {
        code: code.into(),
        github_login: github_login.into(),
        display_name: github_login.into(),
    }
}

#[test]
fn creating_a_team_over_iroh_records_the_creator_by_its_key() {
    let (store, team) = creator();

    let me = store.member(store.me().unwrap().unwrap()).unwrap().unwrap();
    assert_eq!(me.role, MemberRole::Creator);
    assert_eq!(me.tailscale_login, identity(CREATOR_KEY));
    assert_eq!(me.tailscale_node, identity(CREATOR_KEY));
    let record = store.team().unwrap().expect("a team");
    assert_eq!(record.creator_host, "");
    assert_eq!(record.creator_port, IROH_TEAM_PORT);
    assert_eq!(record.roster_version, 1);
    assert_eq!(store.creator_key().unwrap(), Some(identity(CREATOR_KEY)));
    assert_eq!(team.creator_address().unwrap(), Some(identity(CREATOR_KEY)));
}

#[test]
fn an_invitation_over_iroh_carries_the_creators_key_and_the_key_stays_through_joins() {
    let (store, team) = creator();

    let invitation = team.invite().unwrap();

    let link = InvitationLink::parse(&invitation.link).unwrap();
    assert_eq!(link.key.as_deref(), Some(CREATOR_KEY));
    assert_eq!(link.address(), identity(CREATOR_KEY));
    assert!(!invitation.link.contains("host="), "{}", invitation.link);
    let record = store.team().unwrap().unwrap();
    assert_eq!(
        record.open_invitation.as_deref(),
        Some(invitation.code.as_str())
    );
    assert_eq!(record.creator_host, "", "the invitation names no host");

    team.handle_join(
        Some(&whois(JOINER_KEY)),
        &peer_join(&invitation.code, "minsu"),
    )
    .unwrap();
    assert_eq!(store.team().unwrap().unwrap().roster_version, 2);
    assert_eq!(store.creator_key().unwrap(), Some(identity(CREATOR_KEY)));
}

/// A link names the key teammates will dial, so it is printed only while this
/// Mac still has the key the team was created with, and its creator entry
/// names that key: a recreated key, no key at all, or an entry for another
/// key would send the invitee to a Mac that is not this one's team.
#[test]
fn an_invitation_needs_this_macs_key_to_be_the_one_the_team_was_created_with() {
    let (store, team, me) = service_with(
        Some(CREATOR_KEY),
        false,
        "dohyeon",
        Arc::new(FakePeers::new(MemberId::generate())),
    );
    team.create(Some("Dohyeon")).expect("create");
    let refused = |team: &TeamService<MemoryCollabStore>| {
        let error = team.invite().unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.message,
            "this Mac's iroh key is not the one its team was created with"
        );
        assert_eq!(store.team().unwrap().unwrap().open_invitation, None);
    };

    me.set_iroh(Some(JOINER_KEY));
    refused(&team);
    me.set_iroh(None);
    refused(&team);

    // The key is back, but the creator's entry names another.
    me.set_iroh(Some(CREATOR_KEY));
    let mut creator = store.member(store.me().unwrap().unwrap()).unwrap().unwrap();
    creator.tailscale_node = identity(JOINER_KEY);
    store.put_member(&creator).unwrap();
    refused(&team);

    creator.tailscale_node = identity(CREATOR_KEY);
    store.put_member(&creator).unwrap();
    let link = InvitationLink::parse(&team.invite().unwrap().link).unwrap();
    assert_eq!(link.key.as_deref(), Some(CREATOR_KEY));
}

/// A team created on the tailnet stays there: an iroh key this Mac gained
/// later does not change its links.
#[test]
fn a_tailnet_team_invites_with_a_tailnet_link_even_when_this_mac_has_an_iroh_key() {
    let (store, team, me) = service_with(
        None,
        true,
        "dohyeon",
        Arc::new(FakePeers::new(MemberId::generate())),
    );
    team.create(Some("Dohyeon")).expect("create");
    me.set_iroh(Some(CREATOR_KEY));

    let invitation = team.invite().unwrap();

    let link = InvitationLink::parse(&invitation.link).unwrap();
    assert_eq!(link.key, None, "{}", invitation.link);
    assert_eq!(link.host, TAILNET_HOST);
    assert_eq!(store.creator_key().unwrap(), None);
}

/// The tailnet rules read a key's identity as they read a Tailscale login and
/// node.
#[test]
fn the_join_handler_records_a_caller_by_its_iroh_identity() {
    let (store, team) = creator();
    let code = team.invite().unwrap().code;

    let accepted = team
        .handle_join(Some(&whois(JOINER_KEY)), &peer_join(&code, "minsu"))
        .unwrap();

    let minsu = store.member(accepted.member_id).unwrap().unwrap();
    assert_eq!(minsu.tailscale_login, identity(JOINER_KEY));
    assert_eq!(minsu.tailscale_node, identity(JOINER_KEY));
    assert_eq!(
        team.authenticate(Some(&whois(JOINER_KEY))).unwrap().id,
        accepted.member_id
    );
    // A retry of the join from the same key gets the same answer.
    let again = team
        .handle_join(Some(&whois(JOINER_KEY)), &peer_join(&code, "minsu"))
        .unwrap();
    assert_eq!(again.member_id, accepted.member_id);
    // Another key with the same GitHub login is a conflict, whatever the code.
    let code = team.invite().unwrap().code;
    let other = "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025";
    let refused = team
        .handle_join(Some(&whois(other)), &peer_join(&code, "minsu"))
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    // The joined key retrying with a code that is not its own is told it is in.
    let refused = team
        .handle_join(Some(&whois(JOINER_KEY)), &peer_join(&code, "minsu"))
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("key"), "{refused:?}");
}

#[cfg(not(feature = "iroh"))]
#[tokio::test]
async fn joining_with_a_link_for_iroh_needs_a_build_with_the_feature() {
    let peers = Arc::new(FakePeers::new(MemberId::generate()));
    let (store, team) = service(Some(JOINER_KEY), "minsu", peers.clone());
    let link = format!(
        "formation://join/7F3K-Q9PX?key={CREATOR_KEY}&team=0196f3b0-0000-7000-8000-000000000001"
    );

    let refused = team
        .join(&TeamJoin {
            code: link,
            display_name: None,
        })
        .await
        .unwrap_err();

    assert_eq!(refused.code, ErrorCode::InvalidParams);
    assert!(refused.message.contains("this build"), "{refused:?}");
    assert!(peers.calls().is_empty(), "nothing was sent");
    assert_eq!(store.team().unwrap(), None);
}

#[cfg(feature = "iroh")]
mod with_the_feature {
    use super::*;
    use crate::testkit::collab::PeersCall;

    /// The creator's Mac as `FakePeers` plays it: the roster holds the creator
    /// under `creator`, and a join at the creator's key records the joiner as
    /// `joiner`.
    fn creator_at(creator: &str, joiner: &str, code: &str) -> Arc<FakePeers> {
        let joiner_id = MemberId::generate();
        let peers = Arc::new(FakePeers::new(joiner_id));
        let mut founder = crate::testkit::collab::samples::member("dohyeon", MemberRole::Creator);
        founder.tailscale_login = identity(creator);
        founder.tailscale_node = identity(creator);
        peers.set_roster(vec![founder]);
        peers.expect_join(&identity(CREATOR_KEY), code, whois(joiner));
        peers
    }

    fn link(code: &str) -> TeamJoin {
        TeamJoin {
            code: format!(
                "formation://join/{code}?key={CREATOR_KEY}&team=0196f3b0-0000-7000-8000-000000000001"
            ),
            display_name: None,
        }
    }

    #[tokio::test]
    async fn a_join_over_iroh_keeps_the_creators_key_and_this_mac_as_me() {
        let peers = creator_at(CREATOR_KEY, JOINER_KEY, "7F3K-Q9PX");
        let (store, team) = service(Some(JOINER_KEY), "minsu", peers.clone());

        let joined = team.join(&link("7F3K-Q9PX")).await.unwrap();

        assert_eq!(store.me().unwrap(), Some(joined.me));
        assert_eq!(store.creator_key().unwrap(), Some(identity(CREATOR_KEY)));
        let record = store.team().unwrap().unwrap();
        assert_eq!(
            (record.creator_host.as_str(), record.creator_port),
            ("", IROH_TEAM_PORT)
        );
        match peers.calls().as_slice() {
            [
                PeersCall::Join {
                    creator_address, ..
                },
            ] => {
                assert_eq!(creator_address, &identity(CREATOR_KEY));
            }
            calls => panic!("expected one join, got {calls:?}"),
        }
    }

    #[tokio::test]
    async fn a_reply_that_records_this_mac_under_another_identity_fails_the_join() {
        let other = "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025";
        let peers = creator_at(CREATOR_KEY, other, "7F3K-Q9PX");
        let (store, team) = service(Some(JOINER_KEY), "minsu", peers);

        let refused = team.join(&link("7F3K-Q9PX")).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::Internal);
        assert!(refused.message.contains("another identity"), "{refused:?}");
        assert_eq!(store.team().unwrap(), None);
    }

    #[tokio::test]
    async fn a_reply_whose_creator_is_not_the_links_key_fails_the_join() {
        let other = "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025";
        let peers = creator_at(other, JOINER_KEY, "7F3K-Q9PX");
        let (store, team) = service(Some(JOINER_KEY), "minsu", peers);

        let refused = team.join(&link("7F3K-Q9PX")).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::Internal);
        assert!(refused.message.contains("not the key"), "{refused:?}");
        assert_eq!(store.team().unwrap(), None);
    }

    #[tokio::test]
    async fn a_reply_for_another_team_fails_the_join_over_iroh() {
        let peers = creator_at(CREATOR_KEY, JOINER_KEY, "7F3K-Q9PX");
        peers.reply_for_team(formation_proto::team::TeamId::generate());
        let (store, team) = service(Some(JOINER_KEY), "minsu", peers);

        let refused = team.join(&link("7F3K-Q9PX")).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::Internal);
        assert!(refused.message.contains("another team"), "{refused:?}");
        assert_eq!(store.team().unwrap(), None);
        assert_eq!(store.me().unwrap(), None);
        assert_eq!(store.creator_key().unwrap(), None);
    }

    #[tokio::test]
    async fn joining_with_a_link_for_iroh_needs_this_macs_iroh_identity() {
        let peers = creator_at(CREATOR_KEY, JOINER_KEY, "7F3K-Q9PX");
        let (_, team) = service(None, "minsu", peers.clone());

        let refused = team.join(&link("7F3K-Q9PX")).await.unwrap_err();

        assert_eq!(refused.code, ErrorCode::InvalidParams);
        assert!(peers.calls().is_empty(), "nothing was sent");
    }
}
