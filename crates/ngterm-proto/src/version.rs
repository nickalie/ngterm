//! The `version` result: the serving app plus the Rust build's conformance profile.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::result::CatalogVersions;

/// The upstream version whose behavior this build claims.
pub const PARITY_LEVEL: &str = "0.45.0";

/// The catalog stream's version a headless server advertises in `versions.catalog` (upstream's `CatalogCodec.version`).
pub const CATALOG_VERSION: i64 = 1;

/// Which ngterm serves the control socket. `tree` carries the same value as `tree.app`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppIdentity {
    /// The comparable version number.
    pub version: String,
    /// The build's git commit, diagnostics only; absent for a build that recorded none.
    pub commit: Option<String>,
}

impl AppIdentity {
    /// Builds from raw build values, dropping a commit that is empty or the literal `unknown`.
    #[must_use]
    pub fn from_recorded(version: impl Into<String>, recorded_commit: Option<&str>) -> Self {
        let commit = recorded_commit
            .filter(|c| !c.is_empty() && *c != "unknown")
            .map(str::to_owned);
        Self {
            version: version.into(),
            commit,
        }
    }
}

/// The `conformance` block only the Rust build reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConformanceProfile {
    /// A dotted upstream version, see [`PARITY_LEVEL`].
    pub parity_level: String,
    /// Capability names from the suite's vocabulary (`conformance/docs/rust-build.md`).
    pub capabilities: Vec<String>,
}

/// The `version` result: `app`, the build on disk as `installed` when it can be read, and `conformance`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionResult {
    pub app: AppIdentity,
    /// The build metadata of the installed layout on disk, read at request time (upstream's `result.installed`): it
    /// differs from `app` once the install is replaced under a running app. Absent when it cannot be read, which means
    /// unknown, never "same as `app`". On `version` only, never on `tree`.
    pub installed: Option<AppIdentity>,
    /// True from a headless server, where a pane's own untargeted pick belongs to its session; absent from an app with
    /// windows.
    #[serde(default)]
    pub headless: Option<bool>,
    /// What a headless server advertises; absent from an app with windows.
    #[serde(default)]
    pub versions: Option<CatalogVersions>,
    /// What an app with windows serving remote windows advertises, apart from `versions`, so a viewer that predates
    /// such origins still reads it as one it cannot open. Upstream's key.
    #[serde(default, rename = "macCatalog")]
    pub mac_catalog: Option<CatalogVersions>,
    /// The update schedule; absent from a build with no update feed.
    #[serde(default)]
    pub updates: Option<ControlUpdateStatus>,
    pub conformance: ConformanceProfile,
}

/// The app's update schedule on `version` (upstream's `ControlUpdateStatus`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlUpdateStatus {
    /// Whether the app checks for updates on its own.
    pub automatic_checks: bool,
    /// When the last check ran, in seconds since the Unix epoch; absent before the first one.
    #[serde(default)]
    pub last_check: Option<f64>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::response::Response;

    fn sample() -> VersionResult {
        VersionResult {
            app: AppIdentity::from_recorded("0.1.0", Some("abc1234")),
            installed: None,
            headless: None,
            versions: None,
            mac_catalog: None,
            updates: None,
            conformance: ConformanceProfile {
                parity_level: PARITY_LEVEL.to_owned(),
                capabilities: vec!["posix-shell".to_owned(), "live-sessions".to_owned()],
            },
        }
    }

    #[test]
    fn serializes_to_the_documented_shape() {
        let json = serde_json::to_value(sample()).unwrap();
        assert_eq!(
            json,
            json!({"app": {"version": "0.1.0", "commit": "abc1234"},
                   "conformance": {"parityLevel": "0.45.0", "capabilities": ["posix-shell", "live-sessions"]}})
        );
    }

    #[test]
    fn round_trips_inside_a_response() {
        let response = Response::with_result(sample());
        let line = serde_json::to_string(&response).unwrap();
        let back: Response<VersionResult> = serde_json::from_str(&line).unwrap();
        assert_eq!(back, response);
    }

    #[test]
    fn installed_round_trips_beside_app_and_is_omitted_when_absent() {
        let installed = VersionResult {
            installed: Some(AppIdentity::from_recorded("0.2.0", Some("def5678"))),
            ..sample()
        };
        let json = serde_json::to_value(&installed).unwrap();
        assert_eq!(json["installed"], json!({"version": "0.2.0", "commit": "def5678"}));
        assert_eq!(serde_json::from_value::<VersionResult>(json).unwrap(), installed);

        let without = serde_json::to_string(&sample()).unwrap();
        assert!(!without.contains("installed"), "{without}");
        assert_eq!(serde_json::from_str::<VersionResult>(&without).unwrap().installed, None);
    }

    /// Upstream's order: `headless` and `versions` ride after `installed`; an app with windows sends neither.
    #[test]
    fn a_headless_servers_fields_ride_after_installed_and_are_omitted_when_absent() {
        let headless = VersionResult {
            installed: Some(AppIdentity::from_recorded("0.2.0", None)),
            headless: Some(true),
            versions: Some(CatalogVersions {
                live: None,
                status_since: None,
                windows: None,
                server: "0.2.0".to_owned(),
                protocol: 1,
                catalog: 1,
            }),
            ..sample()
        };
        let text = serde_json::to_string(&headless).unwrap();
        assert!(
            text.contains(
                r#""installed":{"version":"0.2.0"},"headless":true,"versions":{"server":"0.2.0","protocol":1,"catalog":1},"conformance""#
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<VersionResult>(&text).unwrap(), headless);

        let without = serde_json::to_string(&sample()).unwrap();
        assert!(
            !without.contains("headless") && !without.contains("versions"),
            "{without}"
        );
    }

    /// Upstream's order: `macCatalog` rides after `versions`, then `updates`; each is omitted while unset.
    #[test]
    fn mac_catalog_and_updates_ride_after_versions_and_are_omitted_when_absent() {
        let versions = CatalogVersions {
            live: None,
            status_since: None,
            windows: None,
            server: "0.2.0".to_owned(),
            protocol: 1,
            catalog: 1,
        };
        let served = VersionResult {
            versions: Some(versions.clone()),
            mac_catalog: Some(versions),
            updates: Some(ControlUpdateStatus {
                automatic_checks: true,
                last_check: Some(1_700_000_000.5),
            }),
            ..sample()
        };
        let text = serde_json::to_string(&served).unwrap();
        assert!(
            text.contains(
                r#""versions":{"server":"0.2.0","protocol":1,"catalog":1},"macCatalog":{"server":"0.2.0","protocol":1,"catalog":1},"updates":{"automaticChecks":true,"lastCheck":1700000000.5},"conformance""#
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<VersionResult>(&text).unwrap(), served);

        let never = ControlUpdateStatus {
            automatic_checks: false,
            last_check: None,
        };
        assert_eq!(serde_json::to_value(&never).unwrap(), json!({"automaticChecks": false}));
        let without = serde_json::to_string(&sample()).unwrap();
        assert!(
            !without.contains("macCatalog") && !without.contains("updates"),
            "{without}"
        );
    }

    #[test]
    fn commit_is_omitted_when_not_recorded() {
        for recorded in [None, Some(""), Some("unknown")] {
            let app = AppIdentity::from_recorded("0.1.0", recorded);
            assert_eq!(app.commit, None);
            assert_eq!(serde_json::to_value(&app).unwrap(), json!({"version": "0.1.0"}));
        }
    }
}
