//! Invitation links, in two forms:
//!
//! - Over the tailnet: `formation://join/<code>?host=<host>&port=<port>&team=<team id>`.
//!   The link carries everything the invitee's formationd needs to reach the
//!   creator's Mac over the tailnet: the creator's MagicDNS name or tailnet IP, the
//!   peer port, the team, and the code (tech spec, "Team and roster").
//! - Over iroh (TASK-047): `formation://join/<code>?key=<key>&team=<team id>`, with
//!   the creator's endpoint key as 64 lowercase hex digits in place of a host and
//!   port. The invitee's Mac dials that key.
//!
//! The code stays in the path, where the mockup shows it. A link with a `key` is
//! of the iroh form and must not also name a `host` or `port` (`invalid_params`,
//! whether or not the key is valid), so a pasted link never reaches a different
//! Mac than the one its maker meant; a link without one follows the tailnet
//! form's rules, with the same errors as before the iroh form existed. With the
//! `iroh` feature a key must also be an ed25519 key
//! (`PeerKey`); without it a key is checked for its shape only, and joining with
//! such a link is refused later (`TeamService::join`), since that build cannot
//! dial a key.
//!
//! Still open: a link carries no relay, so the creator's key must be found
//! through the endpoint's address lookup; what production uses for that is not
//! settled.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use formation_proto::common::{ApiError, ErrorCode};
use formation_proto::team::TeamId;

use super::code;
use crate::ports::Result;

pub const SCHEME_AND_PATH: &str = "formation://join/";

/// What an iroh identity starts with: `iroh:` and the key in 64 lowercase hex
/// digits, the text `peer::iroh::whois_for` writes. The team module names it
/// itself, since it is built without the `iroh` feature too.
pub const IROH_IDENTITY_PREFIX: &str = "iroh:";

/// A parsed invitation link. Parsing validates every part, so its `Display` (the
/// link itself) needs no escaping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationLink {
    /// Canonical, such as `7F3K-Q9PX`.
    pub code: String,
    /// A MagicDNS name (lowercase, no trailing dot) or a tailnet IP. Empty in the
    /// iroh form.
    pub host: String,
    /// The creator's peer port; 0 in the iroh form.
    pub port: u16,
    pub team: TeamId,
    /// The creator's endpoint key in 64 lowercase hex digits, in the iroh form;
    /// `None` in the tailnet form.
    pub key: Option<String>,
}

impl InvitationLink {
    /// Builds a link from parts that may come from outside (the host from Tailscale),
    /// so they are checked the same way as a pasted link.
    pub fn new(code: &str, host: &str, port: u16, team: TeamId) -> Result<Self> {
        Ok(Self {
            code: code::normalize(code).ok_or_else(|| invalid("not an invitation code"))?,
            host: parse_host(host)?,
            port: Some(port)
                .filter(|&port| port != 0)
                .ok_or_else(|| invalid("the peer port is not valid"))?,
            team,
            key: None,
        })
    }

    /// A link of the iroh form, for a creator whose iroh identity is `identity`
    /// (`iroh:<key>`).
    pub fn over_iroh(code: &str, identity: &str, team: TeamId) -> Result<Self> {
        Ok(Self {
            code: code::normalize(code).ok_or_else(|| invalid("not an invitation code"))?,
            host: String::new(),
            port: 0,
            team,
            key: Some(identity_key(identity)?),
        })
    }

    /// Reads a pasted link. Surrounding spaces, letter case in the scheme, and
    /// percent-encoding are tolerated; unknown query parameters are ignored, so a
    /// later version can add some. Every failure is `invalid_params`.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let rest = text
            .get(..SCHEME_AND_PATH.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(SCHEME_AND_PATH))
            .map(|_| &text[SCHEME_AND_PATH.len()..])
            .ok_or_else(|| invalid("not a Formation invitation link"))?;
        let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
        let (path, query) = rest.split_once('?').ok_or_else(|| {
            invalid("the link has no address of the team creator's Mac; ask for a new link")
        })?;
        let code = code::normalize(&decode(path.trim_end_matches('/'))?)
            .ok_or_else(|| invalid("the link's invitation code is not valid"))?;

        let (mut host, mut port, mut team, mut key) = (None, None, None, None);
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let slot = match name {
                "host" => &mut host,
                "port" => &mut port,
                "team" => &mut team,
                "key" => &mut key,
                _ => continue,
            };
            if slot.replace(decode(value)?).is_some() {
                return Err(invalid(format!("the link names `{name}` twice")));
            }
        }
        let missing = |key: &str| invalid(format!("the link has no `{key}`"));
        let team = team.ok_or_else(|| missing("team"))?;
        if let Some(key) = key {
            // Neither form wins: a link that mixes them was not made by Formation.
            if host.is_some() || port.is_some() {
                return Err(invalid("the link names both a key and a host"));
            }
            let key = valid_key(&key)
                .ok_or_else(|| invalid("the link's key is not valid; ask for a new link"))?;
            return Ok(Self {
                code,
                host: String::new(),
                port: 0,
                team: parse_team(&team)?,
                key: Some(key),
            });
        }
        Ok(Self {
            code,
            host: parse_host(&host.ok_or_else(|| missing("host"))?)?,
            port: parse_port(&port.ok_or_else(|| missing("port"))?)?,
            team: parse_team(&team)?,
            key: None,
        })
    }

    /// Where [`crate::ports::Peers::join`] reaches the creator: `host:port`, IPv6
    /// hosts in brackets, over the tailnet; the creator's iroh identity
    /// (`iroh:<key>`) over iroh.
    pub fn address(&self) -> String {
        match &self.key {
            Some(key) => format!("{IROH_IDENTITY_PREFIX}{key}"),
            None => address(&self.host, self.port),
        }
    }
}

impl fmt::Display for InvitationLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.key {
            Some(key) => write!(
                f,
                "{SCHEME_AND_PATH}{}?key={key}&team={}",
                self.code, self.team
            ),
            None => write!(
                f,
                "{SCHEME_AND_PATH}{}?host={}&port={}&team={}",
                self.code, self.host, self.port, self.team
            ),
        }
    }
}

fn parse_team(team: &str) -> Result<TeamId> {
    team.parse()
        .map_err(|_| invalid("the link's team is not valid"))
}

/// The key of an iroh identity (`iroh:<key>`), checked as a link's key is.
pub(crate) fn identity_key(identity: &str) -> Result<String> {
    identity
        .strip_prefix(IROH_IDENTITY_PREFIX)
        .and_then(valid_key)
        .ok_or_else(|| invalid("not an iroh identity"))
}

/// A link's key: 64 lowercase hex digits and, with the `iroh` feature, an
/// ed25519 key.
fn valid_key(key: &str) -> Option<String> {
    let shaped = key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !shaped {
        return None;
    }
    #[cfg(feature = "iroh")]
    crate::peer::iroh::PeerKey::from_identity(&format!("{IROH_IDENTITY_PREFIX}{key}"))?;
    Some(key.to_owned())
}

/// `host:port`, with an IPv6 host in brackets.
pub fn address(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidParams, message)
}

/// Percent-decoding for the few characters a chat app might encode. Anything that
/// does not decode to ASCII is refused; valid parts are ASCII only.
fn decode(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = if bytes[i] == b'%' {
            let hex = value
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .ok_or_else(|| invalid("the link has a broken %-escape"))?;
            i += 3;
            hex
        } else {
            i += 1;
            bytes[i - 1]
        };
        if !byte.is_ascii() || byte.is_ascii_control() {
            return Err(invalid("the link has characters a link cannot have"));
        }
        out.push(char::from(byte));
    }
    Ok(out)
}

/// Tailscale's address ranges: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
pub fn is_tailnet_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_tailnet_v4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            [s[0], s[1], s[2]] == [0xfd7a, 0x115c, 0xa1e0]
        }
    }
}

fn is_tailnet_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// A tailnet IP, or a DNS name such as a MagicDNS name (`macmini` or
/// `macmini.tail1ae7fe.ts.net`). An IP outside the tailnet is refused, so a link
/// cannot send the joiner's identity to an arbitrary address; a name is checked
/// for shape only, so the peer client must still connect over the tailnet.
pub(crate) fn parse_host(host: &str) -> Result<String> {
    let host = host.trim();
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return if is_tailnet_ip(ip) {
            Ok(ip.to_string())
        } else {
            Err(invalid("the link's address is not on a tailnet"))
        };
    }
    if bare.contains(':') {
        return Err(invalid("the link's address is not valid"));
    }
    let name = bare.strip_suffix('.').unwrap_or(bare).to_ascii_lowercase();
    let label_ok = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let all_digits_and_dots = name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if name.is_empty() || name.len() > 253 || all_digits_and_dots || !name.split('.').all(label_ok)
    {
        return Err(invalid("the link's address is not valid"));
    }
    Ok(name)
}

fn parse_port(port: &str) -> Result<u16> {
    port.parse::<u16>()
        .ok()
        .filter(|&port| port != 0)
        .ok_or_else(|| invalid("the link's port is not valid"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team() -> TeamId {
        TeamId("0196f3b0-0000-7000-8000-000000000001".parse().unwrap())
    }

    #[test]
    fn a_built_link_parses_back() {
        let link =
            InvitationLink::new("7f3k q9px", "MacMini.tail1ae7fe.ts.net.", 7413, team()).unwrap();
        let text = link.to_string();
        assert_eq!(
            text,
            "formation://join/7F3K-Q9PX?host=macmini.tail1ae7fe.ts.net&port=7413\
             &team=0196f3b0-0000-7000-8000-000000000001"
        );
        assert_eq!(InvitationLink::parse(&text).unwrap(), link);
        assert_eq!(link.address(), "macmini.tail1ae7fe.ts.net:7413");
    }

    #[test]
    fn tailnet_ips_work_and_ipv6_gets_brackets() {
        let v4 = InvitationLink::new("7F3K-Q9PX", "100.66.100.62", 7413, team()).unwrap();
        assert_eq!(v4.address(), "100.66.100.62:7413");
        let v6 =
            InvitationLink::new("7F3K-Q9PX", "[fd7a:115c:a1e0::4101:3b8d]", 7413, team()).unwrap();
        assert_eq!(v6.host, "fd7a:115c:a1e0::4101:3b8d");
        assert_eq!(v6.address(), "[fd7a:115c:a1e0::4101:3b8d]:7413");
        assert_eq!(InvitationLink::parse(&v6.to_string()).unwrap(), v6);
    }

    #[test]
    fn pasted_links_are_forgiving() {
        let pasted = "  FORMATION://JOIN/7f3k-q9px/?team=0196f3b0-0000-7000-8000-000000000001\
                      &port=7413&host=fd7a%3A115c%3Aa1e0%3A%3A1&utm=chat#frag \n";
        let link = InvitationLink::parse(pasted).unwrap();
        assert_eq!(link.code, "7F3K-Q9PX");
        assert_eq!(link.host, "fd7a:115c:a1e0::1");
        assert_eq!(link.port, 7413);
        assert_eq!(link.team, team());
    }

    #[test]
    fn bad_links_are_invalid_params() {
        let team = "team=0196f3b0-0000-7000-8000-000000000001";
        for (text, why) in [
            ("7F3K-Q9PX", "a bare code has no address"),
            (
                "formation://join/7F3K-Q9PX",
                "the mockup's short form has no address",
            ),
            (
                "https://join/7F3K-Q9PX?host=a&port=1&team=x",
                "another scheme",
            ),
            (
                "formation://join/NOPE?host=macmini&port=7413&team=x",
                "bad code",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?port=7413&{team}"),
                "no host",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=macmini&{team}"),
                "no port",
            ),
            (
                "formation://join/7F3K-Q9PX?host=macmini&port=7413",
                "no team",
            ),
            (
                "formation://join/7F3K-Q9PX?host=macmini&port=7413&team=x",
                "bad team",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=macmini&port=0&{team}"),
                "port 0",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=macmini&port=70000&{team}"),
                "port",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=8.8.8.8&port=7413&{team}"),
                "public IP",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=::1&port=7413&{team}"),
                "loopback",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=a_b&port=7413&{team}"),
                "bad name",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=a%2Fb&port=7413&{team}"),
                "slash",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=a&host=b&port=7413&{team}"),
                "twice",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=a%0A&port=7413&{team}"),
                "control",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=a%2&port=7413&{team}"),
                "escape",
            ),
            (
                &format!("formation://join/7F3K-Q9PX?host=1.2.3&port=7413&{team}"),
                "digits",
            ),
        ] {
            let error = InvitationLink::parse(text).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidParams, "{why}: {text}");
        }
    }

    /// An ed25519 public key: RFC 8032's first test vector.
    const KEY: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const TEAM: &str = "team=0196f3b0-0000-7000-8000-000000000001";

    #[test]
    fn an_iroh_link_parses_back_and_names_the_creators_identity() {
        let link = InvitationLink::over_iroh("7f3k q9px", &format!("iroh:{KEY}"), team()).unwrap();
        let text = link.to_string();
        assert_eq!(text, format!("formation://join/7F3K-Q9PX?key={KEY}&{TEAM}"));
        assert_eq!(InvitationLink::parse(&text).unwrap(), link);
        assert_eq!(link.key.as_deref(), Some(KEY));
        assert_eq!(link.address(), format!("iroh:{KEY}"));
        assert_eq!((link.host.as_str(), link.port), ("", 0));
    }

    #[test]
    fn a_key_beside_a_host_or_port_is_invalid_params() {
        let upper = KEY.to_uppercase();
        for key in [KEY, &upper, ""] {
            for beside in ["host=macmini&port=7413", "host=macmini", "port=7413"] {
                let text = format!("formation://join/7F3K-Q9PX?{beside}&key={key}&{TEAM}&x=1");
                let error = InvitationLink::parse(&text).unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidParams, "{text}");
                assert_eq!(
                    error.message, "the link names both a key and a host",
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn a_bad_key_is_invalid_params() {
        let upper = KEY.to_uppercase();
        let long = format!("{KEY}0");
        let not_hex = format!("{}g", &KEY[..63]);
        for bad in [&KEY[..63], &long, &upper, &not_hex, ""] {
            let alone = format!("formation://join/7F3K-Q9PX?key={bad}&{TEAM}");
            let error = InvitationLink::parse(&alone).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidParams, "{alone}");
            assert!(error.message.contains("key"), "{alone}: {error:?}");
        }
        let twice = format!("formation://join/7F3K-Q9PX?key={KEY}&key={KEY}&{TEAM}");
        let error = InvitationLink::parse(&twice).unwrap_err();
        assert!(error.message.contains("`key` twice"), "{error:?}");
        let no_team = format!("formation://join/7F3K-Q9PX?key={KEY}");
        assert_eq!(
            InvitationLink::parse(&no_team).unwrap_err().message,
            "the link has no `team`"
        );
    }

    #[test]
    fn an_identity_gives_its_key_only_with_the_prefix() {
        assert_eq!(identity_key(&format!("iroh:{KEY}")).unwrap(), KEY);
        for bad in [KEY.to_owned(), "iroh:".to_owned(), format!("IROH:{KEY}")] {
            assert_eq!(
                identity_key(&bad).unwrap_err().code,
                ErrorCode::InvalidParams
            );
        }
    }

    /// Without the feature this build cannot tell whether 32 bytes are a key;
    /// joining with such a link is refused later.
    #[cfg(not(feature = "iroh"))]
    #[test]
    fn without_the_iroh_feature_a_key_is_checked_for_its_shape_only() {
        let any = "ff".repeat(32);
        let link = InvitationLink::parse(&format!("formation://join/7F3K-Q9PX?key={any}&{TEAM}"));
        assert_eq!(link.unwrap().key, Some(any));
    }

    #[cfg(feature = "iroh")]
    #[test]
    fn with_the_iroh_feature_a_key_must_be_an_ed25519_key() {
        let not_a_key: String = (0..=u8::MAX)
            .map(|first| {
                let mut bytes = [0; 32];
                bytes[0] = first;
                bytes
            })
            .find(|bytes| iroh::EndpointId::from_bytes(bytes).is_err())
            .expect("some 32 bytes are no ed25519 key")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let text = format!("formation://join/7F3K-Q9PX?key={not_a_key}&{TEAM}");
        assert_eq!(
            InvitationLink::parse(&text).unwrap_err().code,
            ErrorCode::InvalidParams
        );
    }

    #[test]
    fn tailnet_ranges() {
        for ip in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1"] {
            assert!(is_tailnet_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "100.63.255.255",
            "100.128.0.1",
            "127.0.0.1",
            "fd7a:115c:a1e1::1",
        ] {
            assert!(!is_tailnet_ip(ip.parse().unwrap()), "{ip}");
        }
    }
}
