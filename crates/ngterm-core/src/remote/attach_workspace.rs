//! The workspace `live.attach` and `live.attach.group` put a row that stands alone into (upstream's
//! `ControlAttachWorkspace`, `ControlDispatcher.attachWorkspace` and `ControlServer.attachWorkspace`): `session.new`'s
//! `--workspace`, `--workspace-name` and `--create-workspace`, read with its rules and wording. A named workspace that
//! is missing is created only when the row is placed, so an attach refused before that adds none.

use ngterm_proto::Args;
use uuid::Uuid;

use crate::Core;
use crate::error::ControlError;
use crate::model::AppStore;

/// Why a named destination could not be added: its name sanitizes to blank.
pub(crate) const NOT_CREATED: &str = "the workspace to attach into could not be created";
const NO_WINDOW: &str = "no window to attach into";

/// The workspace an attach asked for instead of the window's current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttachWorkspace {
    /// An id, unique prefix, `active` or `root`.
    Id(String),
    /// An exact sidebar name, added when `create` is set.
    Name { name: String, create: bool },
}

/// The workspace an attach resolved: one that exists, or a name to add when the row is placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Destination {
    Existing(Uuid),
    Create(String),
}

impl Destination {
    /// The destination's id in `store`, adding a named one now (revealed when the row is selected).
    pub(crate) fn workspace(&self, store: &mut AppStore, reveal: bool) -> Result<Uuid, ControlError> {
        match self {
            Self::Existing(id) => Ok(*id),
            Self::Create(name) => store
                .ensure_workspace(name, reveal)
                .ok_or_else(|| ControlError::rejected(NOT_CREATED)),
        }
    }
}

/// Reads an attach's workspace fields before the host is asked; `None` keeps the window's current workspace.
///
/// # Errors
///
/// `session.new`'s refusal of contradictory fields or a blank name.
pub(crate) fn parse(args: Option<&Args>) -> Result<Option<AttachWorkspace>, ControlError> {
    let Some(args) = args else {
        return Ok(None);
    };
    if args.workspace.is_some() && args.workspace_name.is_some() {
        return Err(ControlError::rejected(
            "use either --workspace or --workspace-name, not both",
        ));
    }
    if let Some(raw) = args.workspace_name.as_deref() {
        let name = raw.trim();
        if name.is_empty() {
            return Err(ControlError::rejected("workspace name must not be blank"));
        }
        return Ok(Some(AttachWorkspace::Name {
            name: name.to_owned(),
            create: args.create_workspace == Some(true),
        }));
    }
    if args.create_workspace == Some(true) {
        return Err(ControlError::rejected("--create-workspace requires --workspace-name"));
    }
    // kept as given, so a blank id fails to resolve as on `session.new` instead of reading as omitted
    Ok(args.workspace.clone().map(AttachWorkspace::Id))
}

impl Core {
    /// Where a row that stands alone lands in `window`: `target`, else the window's current workspace.
    pub(crate) fn attach_destination(
        &self,
        window: Uuid,
        target: Option<&AttachWorkspace>,
    ) -> Result<Destination, ControlError> {
        let store = self
            .library()
            .store(window)
            .ok_or_else(|| ControlError::rejected(NO_WINDOW))?;
        match target {
            None => store
                .current_workspace_id()
                .map(Destination::Existing)
                .ok_or_else(|| ControlError::rejected(NO_WINDOW)),
            Some(AttachWorkspace::Id(raw)) => {
                crate::commands::session::workspace_in(store, raw).map(Destination::Existing)
            }
            Some(AttachWorkspace::Name { name, create }) => match store.workspace_named(name) {
                Some(found) => Ok(Destination::Existing(found.id())),
                None if *create => Ok(Destination::Create(name.clone())),
                None => Err(ControlError::rejected(format!(
                    "no workspace named \"{name}\" (pass --create-workspace to add it)"
                ))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(workspace: Option<&str>, name: Option<&str>, create: bool) -> Args {
        Args {
            workspace: workspace.map(str::to_owned),
            workspace_name: name.map(str::to_owned),
            create_workspace: create.then_some(true),
            ..Args::default()
        }
    }

    #[test]
    fn an_attach_workspace_reads_an_id_or_a_trimmed_name() {
        let named = |name: &str, create| {
            Some(AttachWorkspace::Name {
                name: name.to_owned(),
                create,
            })
        };
        let cases = [
            (
                fields(Some("1a2b"), None, false),
                Some(AttachWorkspace::Id("1a2b".to_owned())),
            ),
            (fields(None, Some(" api "), false), named("api", false)),
            (fields(None, Some("api"), true), named("api", true)),
            (
                fields(Some("  "), None, false),
                Some(AttachWorkspace::Id("  ".to_owned())),
            ),
            (fields(None, None, false), None),
        ];
        for (args, expected) in cases {
            assert_eq!(parse(Some(&args)).unwrap(), expected, "{args:?}");
        }
        assert_eq!(parse(None).unwrap(), None);
    }

    #[test]
    fn an_attach_workspace_refuses_contradictory_fields() {
        let cases = [
            (
                Some("w"),
                Some("api"),
                false,
                "use either --workspace or --workspace-name, not both",
            ),
            (None, None, true, "--create-workspace requires --workspace-name"),
            (Some("w"), None, true, "--create-workspace requires --workspace-name"),
            (None, Some(" "), false, "workspace name must not be blank"),
        ];
        for (workspace, name, create, error) in cases {
            assert_eq!(
                parse(Some(&fields(workspace, name, create))).unwrap_err().to_string(),
                error
            );
        }
    }
}
