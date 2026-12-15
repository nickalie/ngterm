//! The e2e suite's release feed and web engine fixture, behind the feature `e2e-feed`, which shipped builds never
//! enable: without it no environment variable can change where a build finds releases or whose signature it trusts.
//! The variables count together. A broken or partial set is an error, never GitHub and never an unsigned release.
//!
//! - [`FEED`] and [`KEY`]: releases from `http://127.0.0.1:<port>/` (the API is `latest`, the files are under
//!   `download/`), signed by the test key whose `minisign.pub` text [`KEY`] holds.
//! - [`WEB_ENGINE_PINS`] (Linux): `<size>:<sha256>:<key>` of a runtime at `NGTERM_WEB_ENGINE_URL`.

use std::time::Duration;

use crate::{Error, Source, Trust, error};

/// The feed's base URL, literally `http://127.0.0.1:<port>/`.
pub const FEED: &str = "NGTERM_E2E_UPDATE_FEED";
/// The text of the `minisign.pub` that the feed's releases are signed for.
pub const KEY: &str = "NGTERM_E2E_UPDATE_KEY";
/// The fixture runtime's `<size>:<sha256>:<key>`.
#[cfg(target_os = "linux")]
pub const WEB_ENGINE_PINS: &str = "NGTERM_E2E_WEB_ENGINE_PINS";

/// The feed that the environment names; `None` when it names none.
///
/// # Errors
/// Returns an explanation when a variable is missing, is not text, or names another host or no key.
pub fn source() -> Result<Option<Source>, Error> {
    Ok(feed(variable(FEED)?.as_deref(), variable(KEY)?.as_deref())?.map(|(source, _)| source))
}

/// The key that the feed's releases must be signed with.
///
/// # Errors
/// As [`source`], and when the environment names no feed.
pub fn trust() -> Result<Trust, Error> {
    feed(variable(FEED)?.as_deref(), variable(KEY)?.as_deref())?
        .map(|(_, trust)| trust)
        .ok_or_else(|| error("The e2e release feed is not set."))
}

fn variable(name: &str) -> Result<Option<String>, Error> {
    std::env::var_os(name)
        .map(|value| {
            value
                .into_string()
                .map_err(|_| error(format!("{name} is not valid text.")))
        })
        .transpose()
}

fn feed(url: Option<&str>, key: Option<&str>) -> Result<Option<(Source, Trust)>, Error> {
    let (url, key) = match (url, key) {
        (None, None) => return Ok(None),
        (Some(url), Some(key)) => (url, key),
        _ => return Err(error(format!("{FEED} and {KEY} must be set together."))),
    };
    if !is_loopback_base(url) {
        return Err(error(format!("{FEED} must be http://127.0.0.1:<port>/.")));
    }
    let trust = Trust::from_files(key)?;
    if trust.minisign.is_none() {
        return Err(error(format!("{KEY} holds no key.")));
    }
    let source = Source {
        api: format!("{url}latest"),
        downloads: format!("{url}download/"),
        agent: ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_mins(5)))
            .build()
            .into(),
    };
    Ok(Some((source, trust)))
}

fn is_loopback_base(url: &str) -> bool {
    url.strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.strip_suffix('/'))
        .is_some_and(|port| port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0))
}

/// The web engine runtime that the environment names; `None` when it names none.
///
/// # Errors
/// Returns an explanation for malformed pins or a missing URL.
#[cfg(all(target_os = "linux", feature = "e2e-feed"))]
pub(crate) fn web_engine_pins() -> Result<Option<crate::web_engine::Pins>, Error> {
    web_engine(
        variable(WEB_ENGINE_PINS)?.as_deref(),
        variable("NGTERM_WEB_ENGINE_URL")?.as_deref(),
    )
}

#[cfg(target_os = "linux")]
fn web_engine(pins: Option<&str>, url: Option<&str>) -> Result<Option<crate::web_engine::Pins>, Error> {
    let Some(pins) = pins else { return Ok(None) };
    let mut parts = pins.splitn(3, ':');
    let (Some(size), Some(hash), Some(key), Some(url)) = (parts.next(), parts.next(), parts.next(), url) else {
        return Err(error(format!(
            "{WEB_ENGINE_PINS} must be <size>:<sha256>:<key>, with NGTERM_WEB_ENGINE_URL."
        )));
    };
    crate::web_engine::Pins::fixture(url, size, hash, key).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TEST_KEY;

    fn refusal(url: Option<&str>, key: Option<&str>) -> String {
        feed(url, key)
            .err()
            .unwrap_or_else(|| panic!("{url:?} with {key:?} is accepted"))
            .to_string()
    }

    #[test]
    fn without_the_variables_there_is_no_feed_and_one_alone_is_refused() {
        assert!(feed(None, None).unwrap().is_none());
        let together = format!("{FEED} and {KEY} must be set together.");
        assert_eq!(refusal(Some("http://127.0.0.1:9/"), None), together);
        assert_eq!(refusal(None, Some(TEST_KEY)), together);
    }

    #[test]
    fn only_a_literal_loopback_base_is_a_feed() {
        assert!(feed(Some("http://127.0.0.1:8080/"), Some(TEST_KEY)).unwrap().is_some());
        for url in [
            "",
            "https://127.0.0.1:8080/",
            "http://localhost:8080/",
            "http://127.0.0.1/",
            "http://127.0.0.1:0/",
            "http://127.0.0.1:+80/",
            "http://127.0.0.1:/",
            "http://127.0.0.1:70000/",
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/releases/",
            "http://127.0.0.1:8080/?a=/",
            "http://127.0.0.1:8080/#/",
            "http://127.0.0.1:80@example.com/",
            "http://user@127.0.0.1:8080/",
            "http://127.0.0.1.example.com:8080/",
        ] {
            assert_eq!(
                refusal(Some(url), Some(TEST_KEY)),
                format!("{FEED} must be http://127.0.0.1:<port>/."),
                "{url}"
            );
        }
    }

    #[test]
    fn an_empty_or_malformed_key_never_turns_the_signature_off() {
        for key in ["", " \n"] {
            assert_eq!(
                refusal(Some("http://127.0.0.1:9/"), Some(key)),
                format!("{KEY} holds no key.")
            );
        }
        assert!(
            refusal(Some("http://127.0.0.1:9/"), Some("not a key")).starts_with("The release signing key is invalid")
        );
    }

    #[test]
    fn a_feed_serves_the_check_and_needs_a_signed_release() {
        let server = crate::fakes::Server::start().unwrap();
        let base = server.source().api;
        let base = base.strip_suffix("latest").expect("the fake API is <base>latest");
        let (source, trust) = feed(Some(base), Some(TEST_KEY)).unwrap().expect("a feed");
        let version = semver::Version::new(0, 2, 0);
        let asset = crate::Format::LinuxArchive
            .asset(&version, std::env::consts::ARCH)
            .unwrap();
        let install = crate::tests::installation(std::path::Path::new("/tmp/ngterm"));
        server.publish("0.2.0", &[(&asset, b"archive"), ("SHA256SUMS", b"sums")]);
        assert_eq!(
            source.check(&install, "0.1.0", &trust).unwrap_err().to_string(),
            "Release is missing a unique SHA256SUMS.minisig."
        );
        server.publish(
            "0.2.0",
            &[
                (&asset, b"archive"),
                ("SHA256SUMS", b"sums"),
                ("SHA256SUMS.minisig", b"signature"),
            ],
        );
        let release = source.check(&install, "0.1.0", &trust).unwrap();
        assert_eq!(release.map(|release| release.version), Some(version));
        assert_eq!(server.requests(), ["/latest", "/latest"]);
    }

    #[test]
    fn a_feed_never_follows_a_redirect() {
        let server = crate::fakes::Server::start().unwrap();
        let base = server.source().api;
        let base = base.strip_suffix("latest").unwrap();
        let (source, _) = feed(Some(base), Some(TEST_KEY)).unwrap().unwrap();
        server.route("/download/v0.2.0/SHA256SUMS", "302 Found\r\nLocation: /elsewhere", "");
        server.route("/elsewhere", "200 OK", "sums");
        let version = semver::Version::new(0, 2, 0);
        assert!(source.published_checksum(&version, "asset", &Trust::default()).is_err());
        assert_eq!(server.requests(), ["/download/v0.2.0/SHA256SUMS"]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn web_engine_pins_need_every_part_and_the_url() {
        let hash = "a".repeat(64);
        let pins = format!("12:{hash}:fixture-key");
        let url = Some("http://127.0.0.1:9/engine");
        assert!(
            web_engine(None, url).unwrap().is_none(),
            "a mirror alone is the shipped override"
        );
        assert!(web_engine(Some(&pins), url).unwrap().is_some());
        for (pins, url) in [
            (pins.as_str(), None),
            ("", url),
            ("12", url),
            (&format!("12:{hash}"), url),
            (&format!("0:{hash}:key"), url),
            (&format!("12:{hash}:../key"), url),
            ("12:hash:key", url),
        ] {
            assert!(web_engine(Some(pins), url).is_err(), "{pins} at {url:?}");
        }
    }
}
