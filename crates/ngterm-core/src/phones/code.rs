//! What a phone scans from its host (upstream's `PairingCode`): `ngterm://host?h=&p=&u=&fp=` names the address the
//! phone dials, the port, the ssh user and the SHA-256 fingerprints of the host keys it accepts. `k=` adds the seed of a
//! throwaway login, which makes the code a short-lived credential for this account. `c=1` says that the host confirms
//! each phone; the invite's own row decides that, and the flag only tells the phone what to show.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::IpAddr;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};

use super::invite::Seed;

const SCHEME: &str = "ngterm";
/// The scheme of upstream agterm's codes, which have the same fields. Their login runs `agtermctl phone redeem`.
const AGTERM_SCHEME: &str = "agterm";
const DEFAULT_PORT: u16 = 22;

/// See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `SHA256:<base64>` values; the phone accepts any of them as the host's key.
    pub fingerprints: Vec<String>,
    pub invite_seed: Option<Seed>,
    pub confirm: bool,
}

impl PairingCode {
    /// The code's text; port 22 is left out.
    #[must_use]
    pub fn url(&self) -> String {
        let mut url = format!("{SCHEME}://host?h={}", encoded(&self.host));
        if self.port != DEFAULT_PORT {
            let _ = write!(url, "&p={}", self.port);
        }
        let _ = write!(
            url,
            "&u={}&fp={}",
            encoded(&self.user),
            encoded(&self.fingerprints.join(","))
        );
        if let Some(seed) = &self.invite_seed {
            let _ = write!(url, "&k={}", encoded(&STANDARD.encode(seed.bytes())));
        }
        if self.confirm {
            url.push_str("&c=1");
        }
        url
    }

    /// Reads a scanned or typed code; `None` unless it names one host to dial, a user, a port and at least one
    /// fingerprint, each field once.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::read(text, SCHEME)
    }

    fn read(text: &str, scheme: &str) -> Option<Self> {
        // a plus is itself here, never the space of a form
        let url = url::Url::parse(&text.trim().replace('+', "%2B")).ok()?;
        if url.scheme() != scheme || url.host_str() != Some("host") {
            return None;
        }
        let mut items = HashMap::new();
        for (name, value) in url.query_pairs() {
            if items.insert(name.into_owned(), value.into_owned()).is_some() {
                return None;
            }
        }
        let host = items.remove("h").filter(|host| is_dialable(host))?;
        let user = items.remove("u").filter(|user| is_user(user))?;
        let fingerprints: Vec<String> = items.remove("fp")?.split(',').map(str::to_owned).collect();
        if !fingerprints.iter().all(|text| is_fingerprint(text)) {
            return None;
        }
        let port = match items.remove("p") {
            Some(port) => port.parse().ok().filter(|&port| port != 0)?,
            None => DEFAULT_PORT,
        };
        let invite_seed = match items.remove("k") {
            Some(seed) => Some(Seed::new(STANDARD.decode(seed).ok()?.try_into().ok()?)),
            None => None,
        };
        let confirm = match items.remove("c").as_deref() {
            None => false,
            Some("1") => true,
            Some(_) => return None,
        };
        Some(Self {
            host,
            port,
            user,
            fingerprints,
            invite_seed,
            confirm,
        })
    }
}

/// If `text` is a pairing code of upstream agterm, which [`PairingCode::parse`] refuses.
#[must_use]
pub fn is_agterm_code(text: &str) -> bool {
    PairingCode::read(text, AGTERM_SCHEME).is_some()
}

/// If `address` is one IP address or one DNS name, the only things a code names and a probe dials.
#[must_use]
pub fn is_dialable(address: &str) -> bool {
    address.parse::<IpAddr>().is_ok()
        || address.len() <= 253
            && address.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
}

fn is_user(user: &str) -> bool {
    !user.is_empty() && !user.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `SHA256:` and an unpadded base64 SHA-256 digest, as ssh-keygen prints it.
fn is_fingerprint(text: &str) -> bool {
    text.strip_prefix("SHA256:")
        .and_then(|digest| STANDARD_NO_PAD.decode(digest).ok())
        .is_some_and(|digest| digest.len() == 32)
}

/// Every byte but the unreserved ones as an escape, which each URL parser reads back.
fn encoded(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP1: &str = "SHA256:v94tXtStsbw2dnShQc8XCBdfVUmaDNoJd/P2njZQCSM";
    const FP2: &str = "SHA256:dTEKDfmJZpthrLChtXnKhYI+2SfZtOdsqHwooHJMoTk";

    fn code(host: &str, port: u16, user: &str, fingerprints: &[&str], seed: Option<u8>, confirm: bool) -> PairingCode {
        PairingCode {
            host: host.to_owned(),
            port,
            user: user.to_owned(),
            fingerprints: fingerprints.iter().map(|&text| text.to_owned()).collect(),
            invite_seed: seed.map(|byte| Seed::new([byte; 32])),
            confirm,
        }
    }

    #[test]
    fn a_code_reads_back_as_itself() {
        for code in [
            code("box.tail1234.ts.net", 22, "umputun", &[FP1], None, false),
            code("fd7a:115c:a1e0::1", 2222, "umputun", &[FP1, FP2], None, false),
            code("192.168.1.20", 65535, "a.b-c_d", &[FP2], None, false),
            code("box.local", 2422, "me", &[FP1, FP2], Some(0xfb), false),
            code("srv", 22, r"CORP\me", &[FP1], Some(1), true),
        ] {
            assert_eq!(PairingCode::parse(&code.url()), Some(code));
        }
    }

    #[test]
    fn port_22_is_left_out_and_separators_are_escaped() {
        assert_eq!(
            code("fd7a::1", 22, "me", &[FP2], None, false).url(),
            "ngterm://host?h=fd7a%3A%3A1&u=me&fp=SHA256%3AdTEKDfmJZpthrLChtXnKhYI%2B2SfZtOdsqHwooHJMoTk"
        );
        assert!(code("h", 2222, "me", &[FP1], None, false).url().contains("&p=2222&"));
    }

    #[test]
    fn a_plus_that_is_not_escaped_stays_a_plus() {
        let parsed = PairingCode::parse(&format!(" ngterm://host?h=a&u=b&fp={FP2}\n"));
        assert_eq!(parsed, Some(code("a", 22, "b", &[FP2], None, false)));
    }

    #[test]
    fn an_incomplete_ambiguous_or_foreign_code_is_refused() {
        for text in [
            format!("https://host?h=a&u=b&fp={FP1}"),
            format!("agterm://host?h=a&u=b&fp={FP1}"),
            format!("ngterm://session?h=a&u=b&fp={FP1}"),
            format!("ngterm://host?u=b&fp={FP1}"),
            format!("ngterm://host?h=a&fp={FP1}"),
            "ngterm://host?h=a&u=b".to_owned(),
            "ngterm://host?h=a&u=b&fp=MD5:aa".to_owned(),
            "ngterm://host?h=a&u=b&fp=SHA256:".to_owned(),
            "ngterm://host?h=a&u=b&fp=SHA256:abc".to_owned(),
            format!("ngterm://host?h=a&p=0&u=b&fp={FP1}"),
            format!("ngterm://host?h=a&p=65536&u=b&fp={FP1}"),
            format!("ngterm://host?h=a&p=x&u=b&fp={FP1}"),
            format!("ngterm://host?h=a&h=evil&u=b&fp={FP1}"),
            format!("ngterm://host?h=a&u=b&fp={FP1}&fp={FP2}"),
            format!("ngterm://host?h=a&u=b&fp={FP1}%20trailing"),
            format!("ngterm://host?h=a&u=b&fp={FP1},"),
            format!("ngterm://host?h=-oProxyCommand%3Dx&u=b&fp={FP1}"),
            format!("ngterm://host?h=a%20b&u=b&fp={FP1}"),
            format!("ngterm://host?h=a&u=b&fp={FP1}&k=AAAA"),
            format!("ngterm://host?h=a&u=b&fp={FP1}&k=not-base64"),
            format!("ngterm://host?h=a&u=b%20c&fp={FP1}"),
            format!("ngterm://host?h=a&u=b&fp={FP1}&c=yes"),
        ] {
            assert_eq!(PairingCode::parse(&text), None, "{text}");
        }
    }

    #[test]
    fn a_code_of_agterm_is_known_and_never_read_as_ngterms() {
        // what upstream's `PairingCode.url` writes
        let theirs = format!("agterm://host?h=fd7a%3A%3A1&p=2222&u=me&fp={}&c=1", encoded(FP1));
        assert!(is_agterm_code(&theirs));
        assert_eq!(PairingCode::parse(&theirs), None);
        for text in [
            code("box", 22, "me", &[FP1], Some(1), true).url(),
            "agterm://session/3B334BAA-791C-478B-94E2-9A11F8E2DF85".to_owned(),
            "agterm://host?h=a&u=b".to_owned(),
            String::new(),
        ] {
            assert!(!is_agterm_code(&text), "{text}");
        }
    }

    #[test]
    fn only_one_address_or_name_is_dialable() {
        let label = "a".repeat(63);
        let longest = [label.as_str(), &label, &label, &label[..61]].join(".");
        for address in ["100.64.1.2", "fd7a::1", "box.tail1234.ts.net", "localhost", &longest] {
            assert!(is_dialable(address), "{address}");
        }
        let (long_label, long_name) = ("a".repeat(64), format!("{longest}a"));
        for address in [
            "",
            "-oProxyCommand=x",
            "a,b",
            "a b",
            "box.",
            "-box",
            "box-",
            "a..b",
            "user@box",
            "box:22",
            "bücher.de",
            &long_label,
            &long_name,
        ] {
            assert!(!is_dialable(address), "{address}");
        }
    }
}
