//! `session.remote.new`'s host-free rules (upstream's `RemoteSessionCreate.swift` and `RemoteOriginWindow.swift`): the
//! request it takes, what a host's `version` says it is, which of a desktop origin's windows the session goes to, and
//! the origin's `ngtermctl` command line. The run that asks the host and attaches the result is
//! [`super::session_new_run`].

use ngterm_proto::{ControlWindowNode, ControlWorkspaceNode, Request};
use serde::Deserialize;
use uuid::Uuid;

use super::origin_replies::option_argument;
use super::peer::{self, RemotePeer};
use crate::error::ControlError;
use crate::resolve::{TargetResolution, resolve, trimmed};

/// A validated `session.remote.new`: a session created on `host` and attached into a local window's current workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteSessionCreate {
    pub host: String,
    /// The desktop origin's window to create in; `None` takes its one open window. Refused for `ngterm-headless`.
    pub origin_window: Option<String>,
    /// The origin's workspace, reused or created; `None` takes the local workspace's name.
    pub workspace_name: Option<String>,
    /// An existing workspace of the origin by id, or `root`: it replaces `workspace_name` and creates nothing.
    pub workspace: Option<String>,
    pub cwd: Option<String>,
    pub command: Option<String>,
    /// The local window whose current workspace receives the row.
    pub window: Option<String>,
    /// The row lands without the selection.
    pub no_select: bool,
}

/// Where on the host the session is created: a desktop's window, or `ngterm-headless`, which has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Desktop { window: String },
    Server,
}

/// What a host's `version` says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginKind {
    /// A desktop that says it runs Live sessions.
    Desktop,
    Server,
}

const REQUIRES_HOST: &str = "session.remote.new requires a host";
const NOT_A_HOST: &str = "session.remote.new: not a host ssh can be given";
const PLACEMENT: &str = "a remote session takes no target or placement: it lands in the window's current workspace";
const CREATION: &str = "a remote session takes no --wait, --name or tint";
const OPERATION: &str = "a remote session takes no operation id";
const BLANK_WORKSPACE: &str = "workspace name must not be blank";
const TWO_WORKSPACES: &str = "use either --workspace or --workspace-name, not both";
const NOT_A_WORKSPACE: &str = "--workspace must be a workspace id or root";

/// Why `host`'s app cannot create a session for this machine.
#[must_use]
pub fn too_old(host: &str, peer: RemotePeer) -> String {
    peer::too_old(peer, host, "to create sessions for another machine")
}

/// The refusal of a named window on a host that has none.
#[must_use]
pub fn server_has_no_windows(host: &str) -> String {
    format!("{host} runs ngterm-headless, which has no windows to name")
}

impl RemoteSessionCreate {
    /// Reads `request`: the row always lands appended, so any other placement or creation field is refused,
    /// not dropped.
    ///
    /// # Errors
    ///
    /// Upstream's refusal of the first field the row cannot carry, or of a missing or unusable host.
    pub fn parse(request: &Request) -> Result<Self, ControlError> {
        let rejected = |message: &str| Err(ControlError::rejected(message));
        let args = request.args.clone().unwrap_or_default();
        let Some(host) = trimmed(args.host.as_deref()) else {
            return rejected(REQUIRES_HOST);
        };
        if super::tree::validate(host).is_err() {
            return rejected(NOT_A_HOST);
        }
        if request.target.is_some()
            || args.targets.is_some()
            || args.create_workspace.is_some()
            || args.after.is_some()
            || args.before.is_some()
            || args.parent.is_some()
        {
            return rejected(PLACEMENT);
        }
        if args.wait.is_some() || args.name.is_some() || args.tint.is_some() || args.tint_on.is_some() {
            return rejected(CREATION);
        }
        if args.op_id.is_some() {
            return rejected(OPERATION);
        }
        // blank is refused, not read as omitted: omitted takes the local workspace's name, a different destination
        if args
            .workspace_name
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return rejected(BLANK_WORKSPACE);
        }
        if let Some(workspace) = &args.workspace {
            if args.workspace_name.is_some() {
                return rejected(TWO_WORKSPACES);
            }
            if !super::tree::is_plain(workspace) {
                return rejected(NOT_A_WORKSPACE);
            }
        }
        Ok(Self {
            host: host.to_owned(),
            origin_window: trimmed(args.origin_window.as_deref()).map(str::to_owned),
            workspace_name: trimmed(args.workspace_name.as_deref()).map(str::to_owned),
            workspace: args.workspace,
            cwd: args.cwd,
            command: args.command,
            window: trimmed(args.window.as_deref()).map(str::to_owned),
            no_select: args.no_select == Some(true),
        })
    }

    /// The origin's command line, in the workspace the request names by id, else in the workspace `workspace_name`, or
    /// in the origin's top-level sessions when it is `None`. The origin keeps its own selection: the session is wanted
    /// here, not there.
    #[must_use]
    pub fn arguments(&self, origin: &Origin, workspace_name: Option<&str>) -> Vec<String> {
        let mut arguments = vec!["session".to_owned(), "new".to_owned()];
        if let Origin::Desktop { window } = origin {
            arguments.push(format!("--window={window}"));
        }
        match (&self.workspace, workspace_name) {
            (Some(workspace), _) => arguments.push(format!("--workspace={workspace}")),
            (None, Some(name)) => {
                arguments.push(format!("--workspace-name={name}"));
                arguments.push("--create-workspace".to_owned());
            }
            (None, None) => arguments.push(format!("--workspace={}", ControlWorkspaceNode::ROOT_TARGET)),
        }
        arguments.push("--no-select".to_owned());
        arguments.extend(option_argument("--cwd", self.cwd.as_deref()));
        arguments.extend(option_argument("--command", self.command.as_deref()));
        arguments
    }
}

#[derive(Deserialize)]
struct VersionReply {
    #[serde(default)]
    ok: bool,
    result: Option<VersionFields>,
}

#[derive(Deserialize)]
struct VersionFields {
    headless: Option<bool>,
    #[serde(rename = "macCatalog")]
    mac_catalog: Option<MacCatalog>,
}

#[derive(Deserialize)]
struct MacCatalog {
    live: Option<bool>,
}

/// What `host`'s `version` reply (`stdout` of a call that exited 0) says it is, read strictly: only a desktop
/// running Live sessions or `ngterm-headless` counts, as any other host gives no proof the session it creates could be
/// attached.
///
/// # Errors
///
/// Why nothing is created there; `None` when the reply is no answer at all.
pub fn origin_kind(stdout: &str, host: &str, peer: RemotePeer) -> Result<OriginKind, Option<String>> {
    let reply: VersionReply = serde_json::from_str(stdout.trim()).map_err(|_| None)?;
    let fields = reply.result.filter(|_| reply.ok);
    let Some(fields) = fields else {
        return Err(Some(too_old(host, peer)));
    };
    if let Some(catalog) = fields.mac_catalog {
        return if catalog.live == Some(true) {
            Ok(OriginKind::Desktop)
        } else {
            Err(Some(format!(
                "{host} does not run Live sessions, which a remote session needs"
            )))
        };
    }
    if fields.headless == Some(true) {
        return Ok(OriginKind::Server);
    }
    Err(Some(too_old(host, peer)))
}

/// The windows a picker lists: open and the host's own, in its order.
#[must_use]
pub fn offered(windows: &[ControlWindowNode]) -> Vec<&ControlWindowNode> {
    windows
        .iter()
        .filter(|window| window.open && window.remote.is_none())
        .collect()
}

/// Resolves `requested` (an id or unique prefix) among `windows`, or takes the one offered window when nothing was
/// requested (upstream's `RemoteOriginWindow.choose`).
///
/// # Errors
///
/// No window, several with none named, or a named one that is unknown, closed or a remote window itself.
pub fn choose_window<'a>(
    host: &str,
    windows: &'a [ControlWindowNode],
    requested: Option<&str>,
) -> Result<&'a ControlWindowNode, String> {
    let Some(requested) = trimmed(requested) else {
        let offered = offered(windows);
        return match offered.as_slice() {
            [] => Err(format!("{host} has no open window")),
            [only] => Ok(only),
            several => {
                let names = several
                    .iter()
                    .map(|window| format!("{} {}", short_id(&window.id), window.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(format!(
                    "{host} has {} open windows; name one with --origin-window: {names}",
                    several.len()
                ))
            }
        };
    };
    let ids: Vec<Uuid> = windows
        .iter()
        .filter_map(|window| Uuid::parse_str(&window.id).ok())
        .collect();
    let window = match resolve(requested, &ids, None) {
        TargetResolution::Resolved(id) => windows
            .iter()
            .find(|window| Uuid::parse_str(&window.id).ok() == Some(id)),
        TargetResolution::NotFound | TargetResolution::Ambiguous(_) => None,
    };
    let Some(window) = window else {
        return Err(format!("{host} has no window {requested}"));
    };
    if window.remote.is_some() {
        return Err(format!("window {} on {host} is a remote window itself", window.name));
    }
    if !window.open {
        return Err(format!("window {} is closed on {host}", window.name));
    }
    Ok(window)
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect::<String>().to_lowercase()
}

#[cfg(test)]
#[path = "session_new_tests.rs"]
mod tests;
