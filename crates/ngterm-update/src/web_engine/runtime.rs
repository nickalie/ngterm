//! Which downloadable runtime this process uses: the one compiled into the build, or the e2e suite's fixture. The page
//! host, the cache's cleanup and the offline install ask here, so that they agree on the key.

use std::path::Path;

use super::{KEY, Pins, Resolution, resolve};
use crate::Error;

/// The runtime a process downloads, resolves and keeps.
#[derive(Debug)]
pub struct Runtime {
    key: Option<String>,
    pins: Result<Option<Pins>, Error>,
    /// Whether an installed system engine comes first; the fixture replaces it.
    system: bool,
}

impl Runtime {
    /// The build's runtime; under the feature `e2e-feed`, the fixture that the environment names instead.
    #[must_use]
    pub fn configured() -> Self {
        #[cfg(feature = "e2e-feed")]
        if let Some(fixture) = Self::fixture(crate::e2e_feed::web_engine_pins()) {
            return fixture;
        }
        Self {
            key: KEY.map(str::to_owned),
            pins: Pins::compiled(),
            system: true,
        }
    }

    /// The fixture of `pins`; broken pins are a fixture that cannot download, never the build's runtime.
    #[cfg(any(test, feature = "e2e-feed"))]
    fn fixture(pins: Result<Option<Pins>, Error>) -> Option<Self> {
        let pins = pins.transpose()?;
        Some(Self {
            key: pins.as_ref().ok().map(|pins| pins.key.clone()),
            pins: pins.map(Some),
            system: false,
        })
    }

    /// The cache key that this process uses; `None` in a build with no downloadable runtime.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The engine to start, as [`resolve`] finds it.
    #[must_use]
    pub fn resolve(&self, state_dir: &Path, probe: impl FnOnce() -> Option<String>) -> Resolution {
        resolve(state_dir, self.key(), || self.system.then(probe).flatten())
    }

    /// The pins to download or install by; `None` in a build with no downloadable runtime.
    ///
    /// # Errors
    /// Returns an explanation for incomplete or malformed pins.
    pub fn pins(self) -> Result<Option<Pins>, Error> {
        self.pins
    }
}

#[cfg(test)]
mod tests {
    use super::super::MIN_VERSION;
    use super::*;

    fn resolved(runtime: &Runtime, state: &Path) -> Resolution {
        runtime.resolve(state, || Some(MIN_VERSION.to_owned()))
    }

    #[test]
    fn a_build_without_a_fixture_prefers_the_system_engine() {
        let state = tempfile::tempdir().unwrap();
        assert!(Runtime::fixture(Ok(None)).is_none());
        let build = Runtime::configured();
        assert_eq!(build.key(), KEY);
        assert_eq!(resolved(&build, state.path()), Resolution::System);
    }

    #[test]
    fn a_fixture_replaces_the_system_engine_and_names_its_own_key() {
        let state = tempfile::tempdir().unwrap();
        let pins = Pins::fixture("http://127.0.0.1:9/engine", "12", &"a".repeat(64), "fixture-key");
        let fixture = Runtime::fixture(pins.map(Some)).expect("a fixture");
        assert_eq!(fixture.key(), Some("fixture-key"));
        assert_eq!(resolved(&fixture, state.path()), Resolution::NeedsDownload);
        assert!(fixture.pins().unwrap().is_some());
    }

    #[test]
    fn broken_fixture_pins_are_an_error_and_never_the_system_engine() {
        let state = tempfile::tempdir().unwrap();
        let broken = Pins::fixture("http://127.0.0.1:9/engine", "12", "no hash", "fixture-key");
        let fixture = Runtime::fixture(broken.map(Some)).expect("a fixture");
        assert_eq!(fixture.key(), None);
        assert_eq!(resolved(&fixture, state.path()), Resolution::NeedsDownload);
        assert_eq!(
            fixture.pins().unwrap_err().to_string(),
            "Invalid web engine integrity pins."
        );
    }
}
