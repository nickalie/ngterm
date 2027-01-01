//! What a row attached from another machine sends to its origin (upstream's `AttachedForward.swift`): each action as the
//! origin's own `ngtermctl` words, and how that machine's answer reads. A reply the origin did not finish sending is
//! unknown, never a refusal: the request may have run there, so it is reported and never sent again.

use ngterm_proto::command::{LiveCmd, SessionCmd};
use ngterm_proto::{Command, ControlLiveEndpoint, ControlResult, Response};
use uuid::Uuid;

use super::origin_replies::{no_answer, reply_of};
use super::peer::{self, RemotePeer};
use super::tree::RemoteCommandResult;
use crate::live::inventory::PaneRole;
use crate::model::{CompanionPromotionRefusal, Session};
use crate::pane_env::uuid_string;

/// Where a row attached from another machine runs: the host, the live endpoint there and the origin's own session id.
/// Rows share an origin when host and endpoint match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedOrigin {
    pub host: String,
    pub endpoint: ControlLiveEndpoint,
    pub session: String,
    pub headless: bool,
}

impl AttachedOrigin {
    /// `row`'s origin; `None` for a local row, a remote window's row or a binding that cannot reach its origin.
    #[must_use]
    pub fn of(row: &Session) -> Option<Self> {
        let host = row.remote_host()?;
        let binding = &row.remote_presentation()?.binding;
        if binding.catalog_owned {
            return None;
        }
        let origin = binding.origin.as_ref()?;
        debug_assert_eq!(origin.host, host);
        Some(Self {
            host: origin.host.clone(),
            endpoint: origin.endpoint.clone(),
            session: binding.remote_session_id.clone(),
            headless: binding.origin_headless,
        })
    }

    /// The daemon the origin's scratch `identity` runs under there (upstream's `RemoteBinding.scratchDaemon(for:)`).
    #[must_use]
    pub fn scratch_daemon(&self, identity: Uuid) -> String {
        let peer = self.endpoint.peer();
        if self.headless {
            super::peer::scratch_daemon_name(peer, identity)
        } else {
            super::peer::daemon_name(peer, identity)
        }
    }

    #[must_use]
    pub fn shares(&self, other: &Self) -> bool {
        self.host == other.host && self.endpoint == other.endpoint
    }

    /// The origin's token for `row`'s local pane `identity`, the value its `NGTERM_PANE_ID` carries there.
    #[must_use]
    pub fn origin_pane_id(row: &Session, local: Uuid) -> Option<String> {
        let remote = row.remote_presentation()?.binding.remote_pane(local)?;
        Some(uuid_string(remote))
    }
}

/// The restore command a forwarded `session.restore` sets on the origin's pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestorePin {
    Set(String),
    None,
    Clear,
    /// The agent that the user ended, when the caller named it.
    Ended(Option<String>),
}

/// An action on a row attached from another machine, as the origin's own `ngtermctl` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachedForward {
    Terminate {
        sessions: Vec<String>,
        undoable: bool,
    },
    Restart {
        session: String,
        pane_id: String,
        command: Option<String>,
    },
    KillPane {
        session: String,
        pane: PaneRole,
        pane_id: String,
    },
    Convert {
        session: String,
    },
    /// Puts the origin's session `session` under its session `parent`, at the end of that group: this machine places
    /// its own row at the asked slot afterwards.
    MoveCompanion {
        session: String,
        parent: String,
    },
    /// Makes the origin's companion `session` top-level after its group there: this machine places its own row
    /// afterwards.
    PromoteCompanion {
        session: String,
    },
    /// A shell after the origin's session, without moving the origin's own selection.
    Duplicate {
        after: String,
        cwd: Option<String>,
    },
    Split {
        session: String,
        mode: String,
        axis: Option<String>,
    },
    CloseSplit {
        session: String,
    },
    /// Exchanges the origin's two panes, so a swap made only here holds there too.
    Swap {
        session: String,
    },
    Scratch {
        session: String,
        mode: String,
        command: Option<String>,
    },
    Restore {
        session: String,
        pane_id: String,
        pin: RestorePin,
        /// The condition of the change (`--if-pin`), which the origin checks.
        if_pin: Option<String>,
    },
}

/// What became of a request sent to an attached row's origin.
#[derive(Debug, Clone, PartialEq)]
pub enum AttachedOutcome {
    /// The origin's ok reply, or its refusal of a promotion the session already satisfies there.
    Done(Box<Response<ControlResult>>),
    /// The origin did not do it, with the reason to show.
    Refused(String),
    /// The origin may have done it; the reason says so.
    Unknown(String),
}

fn pane_word(pane: PaneRole) -> &'static str {
    pane.into()
}

impl AttachedForward {
    /// Each free value is joined to its flag, so a value starting with `-` is never read as an option.
    #[must_use]
    pub fn words(&self) -> Vec<String> {
        match self {
            Self::Terminate { sessions, undoable } => ["session", "close"]
                .iter()
                .map(|word| (*word).to_owned())
                .chain(
                    sessions
                        .iter()
                        .flat_map(|session| ["--target".to_owned(), session.clone()]),
                )
                .chain(undoable.then(|| "--undoable".to_owned()))
                .collect(),
            Self::Restart {
                session,
                pane_id,
                command,
            } => owned(&["session", "restart", "--target", session, "--pane-id", pane_id])
                .into_iter()
                .chain(command.as_ref().map(|command| format!("--command={command}")))
                .collect(),
            Self::KillPane { session, pane, pane_id } => owned(&[
                "live",
                "kill",
                "--target",
                session,
                "--pane",
                pane_word(*pane),
                "--pane-id",
                pane_id,
                "--force",
            ]),
            Self::Convert { session } => owned(&["session", "convert", "--companion", "--target", session]),
            Self::MoveCompanion { session, parent } => {
                owned(&["session", "move", "--target", session, "--parent", parent])
            }
            Self::PromoteCompanion { session } => owned(&["session", "move", "--target", session, "--top-level"]),
            Self::Duplicate { after, cwd } => owned(&["session", "new", "--after", after, "--no-select"])
                .into_iter()
                .chain(cwd.as_ref().map(|cwd| format!("--cwd={cwd}")))
                .collect(),
            Self::Split { session, mode, axis } => {
                owned(&["session", "split", "visibility", mode, "--target", session])
                    .into_iter()
                    .chain(axis.iter().flat_map(|axis| ["--axis".to_owned(), axis.clone()]))
                    .collect()
            }
            Self::CloseSplit { session } => owned(&["session", "split", "close", "--target", session]),
            Self::Swap { session } => owned(&["session", "swap", "--target", session]),
            Self::Scratch { session, mode, command } => owned(&["session", "scratch", mode, "--target", session])
                .into_iter()
                .chain(command.as_ref().map(|command| format!("--command={command}")))
                .collect(),
            Self::Restore {
                session,
                pane_id,
                pin,
                if_pin,
            } => {
                let mut words = owned(&["session", "restore", "--target", session, "--pane-id", pane_id]);
                match pin {
                    RestorePin::Set(_) => {}
                    RestorePin::None => words.push("--none".to_owned()),
                    RestorePin::Clear => words.push("--clear".to_owned()),
                    RestorePin::Ended(None) => words.push("--ended".to_owned()),
                    RestorePin::Ended(Some(agent)) => words.push(format!("--ended={agent}")),
                }
                words.extend(if_pin.as_ref().map(|text| format!("--if-pin={text}")));
                words
            }
        }
    }

    /// What follows a `--`, so a restore line starting with `-` stays the line.
    #[must_use]
    pub fn operands(&self) -> Vec<String> {
        match self {
            Self::Restore {
                pin: RestorePin::Set(command),
                ..
            } => vec![command.clone()],
            _ => Vec::new(),
        }
    }

    /// Whether the forward can start a program in an origin pane this machine attaches, so the origin holds it; a
    /// forward that starts only a plain shell needs no hold.
    #[must_use]
    pub fn attaches_pane(&self) -> bool {
        match self {
            Self::Restart { .. } => true,
            Self::Scratch { mode, command, .. } => mode != "off" && command.is_some(),
            _ => false,
        }
    }

    /// The wire command the origin's `ngtermctl` sends for [`AttachedForward::words`], which an origin too old for it
    /// names.
    #[must_use]
    pub fn command(&self) -> Command {
        Command::Session(match self {
            Self::KillPane { .. } => return Command::Live(LiveCmd::KillPane),
            Self::Terminate { .. } => SessionCmd::Close,
            Self::Restart { .. } => SessionCmd::Restart,
            Self::Convert { .. } => SessionCmd::CompanionConvert,
            Self::MoveCompanion { .. } => SessionCmd::CompanionMove,
            Self::PromoteCompanion { .. } => SessionCmd::CompanionPromote,
            Self::Duplicate { .. } => SessionCmd::New,
            Self::Split { .. } => SessionCmd::Split,
            Self::CloseSplit { .. } => SessionCmd::SplitClose,
            Self::Swap { .. } => SessionCmd::Swap,
            Self::Scratch { .. } => SessionCmd::Scratch,
            Self::Restore { .. } => SessionCmd::Restore,
        })
    }

    /// Reads what the origin's `ngtermctl` printed.
    #[must_use]
    pub fn outcome(&self, result: &RemoteCommandResult, host: &str, peer: RemotePeer) -> AttachedOutcome {
        let too_old = peer::too_old(peer, host, "for this");
        if result.refused_arguments() {
            return AttachedOutcome::Refused(too_old);
        }
        let Some(reply) = reply_of(result) else {
            return AttachedOutcome::Unknown(no_answer(
                result,
                host,
                &format!("whether {} there is unknown", self.what()),
            ));
        };
        // an origin where it is top-level already: still not ok, so this machine places its row
        if reply.ok
            || matches!(self, Self::PromoteCompanion { .. })
                && reply.error.as_deref() == Some(CompanionPromotionRefusal::NotCompanion.message())
        {
            return AttachedOutcome::Done(Box::new(reply));
        }
        let unsupported = format!("{} is not supported by this host", self.command().wire_name());
        if reply.refuses_unknown(self.command()) || reply.error.as_deref() == Some(unsupported.as_str()) {
            return AttachedOutcome::Refused(too_old);
        }
        AttachedOutcome::Refused(reply.error.unwrap_or_else(|| format!("the command failed on {host}")))
    }

    /// Names the action in an unknown-outcome error.
    #[must_use]
    pub fn what(&self) -> &'static str {
        match self {
            Self::Terminate { .. } => "the session was ended",
            Self::Restart { .. } => "the pane was restarted",
            Self::KillPane { .. } => "the pane was killed",
            Self::Convert { .. } => "the session was converted",
            Self::MoveCompanion { .. } => "the companion was moved",
            Self::PromoteCompanion { .. } => "the companion became a top-level session",
            Self::Duplicate { .. } => "a session was created",
            Self::Split { .. } | Self::CloseSplit { .. } | Self::Swap { .. } => "the split changed",
            Self::Scratch { .. } => "the scratch changed",
            Self::Restore { .. } => "the restore command was set",
        }
    }
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

#[cfg(test)]
#[path = "attached_tests.rs"]
mod tests;
