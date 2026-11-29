//! What a remote window's connection strip says (upstream's `WindowContentView.remoteConnectionLayer`): the
//! connection's notice while the catalog stream is not up, and the count of actions with an unknown outcome.

use uuid::Uuid;

use crate::Core;

/// The strip's connection line (upstream's `windowNotice(host:)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionNotice {
    pub text: String,
    /// The server cannot serve the window, so nothing retries (upstream's `exclamationmark.icloud`).
    pub refused: bool,
}

/// A remote window's strip; nothing set hides it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteWindowStrip {
    pub connection: Option<ConnectionNotice>,
    pub unknown: Option<String>,
}

impl RemoteWindowStrip {
    #[must_use]
    pub const fn is_shown(&self) -> bool {
        self.connection.is_some() || self.unknown.is_some()
    }
}

impl Core {
    /// Window `window`'s strip: empty for a local window, or a connected one with every outcome known.
    #[must_use]
    pub fn remote_window_strip(&self, window: Uuid) -> RemoteWindowStrip {
        let Some(host) = self.library().remote_source(window).map(|source| source.host.as_str()) else {
            return RemoteWindowStrip::default();
        };
        let connection = self.remote_window_state(window).and_then(|state| {
            Some(ConnectionNotice {
                text: state.window_notice(host)?,
                refused: state.is_refused(),
            })
        });
        RemoteWindowStrip {
            connection,
            unknown: unknown_outcome_notice(self.remote_unknown_count(window), host),
        }
    }
}

/// The connection strip's line about `count` actions on `host` whose outcome is unknown (upstream's
/// `WindowContentView.remoteConnectionLayer`); `None` while there are none.
#[must_use]
pub(crate) fn unknown_outcome_notice(count: usize, host: &str) -> Option<String> {
    let plural = if count == 1 { "" } else { "s" };
    (count > 0).then(|| format!("{count} action{plural} on {host} with an unknown outcome"))
}
