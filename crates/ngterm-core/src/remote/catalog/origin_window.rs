//! Which of a host's windows a remote window shows (upstream's `RemoteOriginWindow.swift` and `remoteOrigin` in
//! `ControlServer+RemoteCatalog.swift`): the host's `version` tells a desktop ngterm serving its windows from
//! `ngterm-headless`, and a desktop's `window list` offers its open windows of its own.

use std::sync::Arc;

use ngterm_proto::{ControlWindowNode, Response};
use uuid::Uuid;

use super::PROBE_DEADLINE;
use crate::catalog::origin::OriginRefusal;
use crate::remote::peer::{self, RemotePeer};
use crate::remote::ssh;
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use crate::remote::viewer::{Answer, run_off_thread, take_answer};
use crate::resolve::{TargetResolution, resolve, trimmed};

/// What a host serves remote windows from (upstream's `RemoteOrigin`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RemoteOrigin {
    /// A desktop ngterm in Live sessions mode, with its `window list`.
    Desktop(Vec<ControlWindowNode>),
    /// `ngterm-headless`, or an app that serves no window: its window opens and says why.
    Server,
    /// The host did not answer: its window opens and keeps trying.
    Unanswered,
    /// No window may open, for this reason.
    Failed(String),
}

/// Why no window was chosen (upstream's `RemoteOriginWindow.Refusal`); `Ambiguous` is the one a picker answers by
/// asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    Ambiguous(String),
    None(String),
    Unknown(String),
}

impl Refusal {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Ambiguous(text) | Self::None(text) | Self::Unknown(text) => text,
        }
    }
}

/// The windows a picker offers (upstream's `offered`): the host's own open ones, in its order.
pub(crate) fn offered(windows: &[ControlWindowNode]) -> Vec<ControlWindowNode> {
    windows
        .iter()
        .filter(|window| window.open && window.remote.is_none())
        .cloned()
        .collect()
}

/// Resolves `requested` (an id or unique prefix) among `windows`, or takes the one offered window when nothing was
/// requested (upstream's `choose`).
pub(crate) fn choose(
    host: &str,
    windows: &[ControlWindowNode],
    requested: Option<&str>,
) -> Result<ControlWindowNode, Refusal> {
    let Some(requested) = trimmed(requested) else {
        let offered = offered(windows);
        let Some(first) = offered.first() else {
            return Err(Refusal::None(format!("{host} has no open window")));
        };
        if offered.len() == 1 {
            return Ok(first.clone());
        }
        let names: Vec<String> = offered
            .iter()
            .map(|window| format!("{} {}", short_id(&window.id), window.name))
            .collect();
        return Err(Refusal::Ambiguous(format!(
            "{host} has {} open windows; name one with --origin-window: {}",
            offered.len(),
            names.join(", ")
        )));
    };
    let ids: Vec<Uuid> = windows
        .iter()
        .filter_map(|window| Uuid::parse_str(&window.id).ok())
        .collect();
    let unknown = || Refusal::Unknown(format!("{host} has no window {requested}"));
    let TargetResolution::Resolved(id) = resolve(requested, &ids, None) else {
        return Err(unknown());
    };
    let window = windows
        .iter()
        .find(|window| Uuid::parse_str(&window.id).ok() == Some(id))
        .ok_or_else(unknown)?;
    if window.remote.is_some() {
        return Err(Refusal::Unknown(
            OriginRefusal::Remote(window.name.clone()).message(host),
        ));
    }
    if !window.open {
        return Err(Refusal::Unknown(
            OriginRefusal::Closed(window.name.clone()).message(host),
        ));
    }
    Ok(window.clone())
}

/// An id's first eight characters, lowercased, as a picker and a refusal name a window.
fn short_id(id: &str) -> String {
    id.chars().take(8).collect::<String>().to_lowercase()
}

/// The refusal of `--origin-window` for a host whose server has no windows.
pub(crate) fn no_windows_to_name(host: &str) -> String {
    let server = match peer::window_peer(host) {
        RemotePeer::Ngterm => "ngterm-headless",
        RemotePeer::Agterm => peer::agterm::SERVER,
    };
    format!("{host} runs {server}, which has no windows to name")
}

/// What `version` says of a desktop app's catalog.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionAnswer {
    #[serde(default)]
    mac_catalog: Option<MacCatalog>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct MacCatalog {
    #[serde(default)]
    live: Option<bool>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct WindowsAnswer {
    #[serde(default)]
    windows: Option<Vec<ControlWindowNode>>,
}

/// One ask of a host's origin, off the main loop: its `version`, then a desktop's `window list`.
pub(crate) struct OriginProbe {
    host: String,
    /// What a host that does not answer is taken for.
    unanswered: RemoteOrigin,
    runner: Arc<dyn RemoteCommandRunner>,
    stage: Stage,
}

enum Stage {
    Version(Answer),
    Listing(Answer),
    Done(RemoteOrigin),
}

impl OriginProbe {
    /// Asks `host`'s `version`. A host that does not answer is opened as `ngterm-headless` is, so its window shows
    /// the connection and retries, unless `shows_desktop_window`: a window of it names a desktop's window, which an
    /// origin-less one could never show.
    pub(crate) fn start(host: &str, shows_desktop_window: bool, runner: &Arc<dyn RemoteCommandRunner>) -> Self {
        let unanswered = if shows_desktop_window {
            RemoteOrigin::Failed(format!("{host} did not answer"))
        } else {
            RemoteOrigin::Unanswered
        };
        let stage = ssh::control_command(host, peer::window_peer(host), &["version"])
            .ok()
            .and_then(|argv| run_off_thread(runner, argv, PROBE_DEADLINE))
            .map_or_else(|| Stage::Done(unanswered.clone()), Stage::Version);
        Self {
            host: host.to_owned(),
            unanswered,
            runner: Arc::clone(runner),
            stage,
        }
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    /// The origin once both asks answered; `None` while one is out.
    pub(crate) fn poll(&mut self) -> Option<RemoteOrigin> {
        match &self.stage {
            Stage::Done(origin) => return Some(origin.clone()),
            Stage::Version(answer) => {
                let result = take_answer(answer)?;
                self.stage = self.versioned(&result);
            }
            Stage::Listing(answer) => {
                let result = take_answer(answer)?;
                self.stage = Stage::Done(self.listed(&result));
            }
        }
        match &self.stage {
            Stage::Done(origin) => Some(origin.clone()),
            Stage::Version(_) | Stage::Listing(_) => None,
        }
    }

    fn versioned(&self, result: &RemoteCommandResult) -> Stage {
        let Some(answer) = reply::<VersionAnswer>(result) else {
            return Stage::Done(self.unanswered.clone());
        };
        let Some(mac) = answer.mac_catalog else {
            return Stage::Done(RemoteOrigin::Server);
        };
        if mac.live == Some(false) {
            return Stage::Done(RemoteOrigin::Failed(OriginRefusal::NotLive.message(&self.host)));
        }
        let listing = ssh::control_command(&self.host, peer::window_peer(&self.host), &["window", "list"])
            .ok()
            .and_then(|argv| run_off_thread(&self.runner, argv, PROBE_DEADLINE));
        listing.map_or_else(|| Stage::Done(self.not_listed()), Stage::Listing)
    }

    fn listed(&self, result: &RemoteCommandResult) -> RemoteOrigin {
        reply::<WindowsAnswer>(result)
            .and_then(|answer| answer.windows)
            .map_or_else(|| self.not_listed(), RemoteOrigin::Desktop)
    }

    fn not_listed(&self) -> RemoteOrigin {
        RemoteOrigin::Failed(format!("{} did not list its windows", self.host))
    }
}

/// The result of a successful reply on `result`'s stdout.
fn reply<T: serde::de::DeserializeOwned + Default>(result: &RemoteCommandResult) -> Option<T> {
    if result.status != 0 {
        return None;
    }
    let reply: Response<T> = serde_json::from_str(result.stdout.trim()).ok()?;
    reply.ok.then(|| reply.result.unwrap_or_default())
}

#[cfg(test)]
#[path = "origin_window_tests.rs"]
mod tests;
