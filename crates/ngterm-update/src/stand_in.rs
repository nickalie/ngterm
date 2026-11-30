//! The e2e's stand-in for GitHub's releases API. Only an instrumented build has it: `cargo llvm-cov` sets
//! `cfg(coverage)`, a release build never does, so no release binary reads [`VARIABLE`]. The conformance suite's
//! coverage runs point [`Source::github`] at a local server with it, and the server sees each check as GitHub would.
use std::time::Duration;

use crate::Source;

/// The stand-in's API URL, for `http://127.0.0.1` too. Its downloads are under `download/` beside the URL's last
/// segment, as GitHub's `releases/latest` and `releases/download/` are.
pub(crate) const VARIABLE: &str = "NGTERM_TEST_RELEASES_API";

fn api() -> Option<String> {
    std::env::var(VARIABLE).ok()
}

pub(crate) fn source() -> Option<Source> {
    source_for(api())
}

fn source_for(api: Option<String>) -> Option<Source> {
    let api = api.filter(|api| !api.is_empty())?;
    let base = api.rsplit_once('/').map_or(api.as_str(), |(base, _)| base);
    let downloads = format!("{base}/download/");
    Some(Source {
        api,
        downloads,
        agent: ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_variable_points_the_check_at_the_stand_in_anonymously() {
        assert!(source_for(None).is_none());
        assert!(source_for(Some(String::new())).is_none());
        let server = crate::fakes::Server::start().unwrap();
        server.route("/latest", "403 Forbidden\r\nRetry-After: 5", "{}");
        let source = source_for(Some(server.source().api)).expect("a stand-in source");
        let install = crate::tests::installation(std::path::Path::new("/tmp/ngterm"));
        let error = source.check(&install, "0.1.0", &crate::Trust::default()).unwrap_err();
        assert_eq!(error.retry_after(), Some(Duration::from_secs(5)));
        assert_eq!(server.requests(), ["/latest"]);
    }

    #[test]
    fn the_stand_in_serves_downloads_beside_its_api() {
        let server = crate::fakes::Server::start().unwrap();
        let version = semver::Version::new(0, 2, 0);
        let asset = crate::Format::LinuxArchive
            .asset(&version, std::env::consts::ARCH)
            .unwrap();
        server.publish("0.2.0", &[(&asset, b"archive"), ("SHA256SUMS", b"sums")]);
        let source = source_for(Some(server.source().api)).expect("a stand-in source");
        let install = crate::tests::installation(std::path::Path::new("/tmp/ngterm"));
        let release = source.check(&install, "0.1.0", &crate::Trust::default());
        assert_eq!(release.unwrap().map(|release| release.version), Some(version));
    }
}
