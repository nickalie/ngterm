//! Whether an update can move the running live sessions to the new release, asked before it is installed: once it is, the
//! running server either hands its sessions over or refuses the new build ([`crate::protocol`]), and then only a reset
//! brings their panes back, which ends their programs.

use std::fmt;

use crate::client::{Client, ClientError};
use crate::protocol::{ApiRequest, ApiResponse, ErrorCode, PROTOCOL_VERSION};
use crate::server::spawn::{StartError, takes_handoff};

/// What stands between the running server's sessions and a new release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Obstacle {
    /// The server already kept its sessions from this build.
    Predates,
    /// The server takes no handoff requests.
    NoHandoff,
    /// The server could not be asked.
    Unknown(String),
}

impl fmt::Display for Obstacle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Predates => f.write_str("their session server is from an older version and could not hand them over"),
            Self::NoHandoff => f.write_str("their session server cannot hand them over on this system"),
            Self::Unknown(reason) => write!(f, "their session server did not answer ({reason})"),
        }
    }
}

/// Why the sessions of `client`'s server cannot continue in a release of `protocol`, `None` when the release does not
/// say; `None` when they can, or none runs. `build` is the build this app expects its server to be of.
#[must_use]
pub fn obstacle(client: &Client, build: Option<&str>, protocol: Option<u32>) -> Option<Obstacle> {
    find(client, build, protocol).unwrap_or_else(|error| Some(Obstacle::Unknown(error.to_string())))
}

fn find(client: &Client, build: Option<&str>, protocol: Option<u32>) -> Result<Option<Obstacle>, ClientError> {
    let mut api = match client.api() {
        Ok(Some(api)) => api,
        Ok(None) => return Ok(None),
        Err(ClientError::Start(StartError::Refused { error, .. })) if error.code == ErrorCode::ProtocolMismatch => {
            let empty =
                matches!(client.call(ApiRequest::List)?, Some(ApiResponse::Sessions(sessions)) if sessions.is_empty());
            return Ok((!empty).then_some(Obstacle::Predates));
        }
        Err(error) => return Err(error),
    };
    // a release of the same protocol attaches even to a server that keeps its sessions
    if protocol == Some(PROTOCOL_VERSION) {
        return Ok(None);
    }
    if api.list()?.is_empty() {
        return Ok(None);
    }
    if !takes_handoff(&api.welcome) {
        return Ok(Some(Obstacle::NoHandoff));
    }
    let kept = build.is_some_and(|build| build != api.welcome.build);
    Ok(kept.then_some(Obstacle::Predates))
}
