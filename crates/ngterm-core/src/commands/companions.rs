//! `session.companion.new`, `session.companion.convert`, `session.companion.move`, `session.companion.promote`,
//! `session.collapse` and `session.expand`: a companion session under a parent, a running session nested under a fresh
//! one, a session moved under another parent, a companion made top-level again, and folding a parent's companions.
//! Validation and its messages follow upstream's `ControlDispatcher+Companions.swift`; the effects follow
//! `createCompanion`, `createLocalCompanion`, `setSessionExpansion`, `convertToCompanion`, `moveCompanion` and
//! `promoteCompanion` in `agterm/Control/ControlServer+Companions.swift`.
//!
//! Upstream's `ControlActions` default that refuses companions on an older host has no target here: one dispatcher
//! serves the app and `ngterm-headless`. A remote row's companion is its origin's to create ([`begin_remote`]); the
//! store's remote-parent refusal stays as upstream's local-path one. The page forms are [`super::companion_page`]'s,
//! the duplicate form [`super::companion_duplicate`]'s.

use std::time::Duration;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{Args, Command, Request};

use super::{Outcome, args_of, not_found, session_store, with_id};
use crate::Core;
use crate::dispatch::Dispatched;
use crate::error::{ControlError, Noun};
use crate::model::{AppStore, CompanionOptions, CompanionPromotion, CompanionRefusal};
use crate::pane_env::uuid_string;
use crate::remote::companions::RemoteCompanionRequest;
use crate::resolve::{ACTIVE, Resolver};

/// The refusal of a session move that would take a companion out of its group.
pub(crate) const COMPANION_MOVE_ERROR: &str = "a companion moves only among its siblings; use --parent to move it under \
     another session, or --top-level to make it a top-level session";

/// Answers the companion commands.
pub(crate) fn dispatch(core: &mut Core, cmd: SessionCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    let target = request.target.as_deref();
    match cmd {
        SessionCmd::CompanionNew => new(core, target, args),
        SessionCmd::Collapse => set_expanded(core, target, args, false),
        SessionCmd::Expand => set_expanded(core, target, args, true),
        SessionCmd::CompanionPage => super::companion_page::page(core, target, args),
        SessionCmd::Page => super::companion_page::page_session(core, target, args),
        SessionCmd::CompanionPageAttach => super::companion_page::attach(core, target, args.window.as_deref()),
        SessionCmd::CompanionDuplicate => super::companion_duplicate::duplicate(core, request),
        SessionCmd::CompanionConvert => convert(core, target, args),
        SessionCmd::CompanionMove => move_under(core, target, args),
        SessionCmd::CompanionPromote => promote(core, target, args),
        other => Err(ControlError::NotSupported(Command::Session(other))),
    }
}

/// Starts a companion command whose target is a row attached from another machine (upstream's
/// `createRemoteCompanion` branches of `createCompanion`, `createPageCompanion` and `duplicateAsCompanion`): the
/// command's own checks first, then the origin creates it ([`crate::remote::companions`]). `None` for any other target,
/// which the command answers at once.
pub(crate) fn begin_remote(core: &mut Core, request: &Request) -> Option<Dispatched> {
    let Command::Session(cmd @ (SessionCmd::CompanionNew | SessionCmd::CompanionPage | SessionCmd::CompanionDuplicate)) =
        request.cmd
    else {
        return None;
    };
    let args = args_of(request);
    let resolved = Resolver::new(core.library())
        .session(request.target.as_deref(), args.window.as_deref())
        .ok()?;
    core.library()
        .store(resolved.window)?
        .session(resolved.session)?
        .remote_host()?;
    let remote = match cmd {
        SessionCmd::CompanionNew => validated_options(args).map(|options| {
            let select = options.select;
            (RemoteCompanionRequest::Terminal(options), select)
        }),
        SessionCmd::CompanionPage => super::companion_page::remote_page(core, args),
        _ => Ok((RemoteCompanionRequest::Duplicate, args.no_select != Some(true))),
    };
    let started = remote.and_then(|(remote, select)| {
        core.start_remote_companion(remote, resolved.session, select)
            .map_err(ControlError::rejected)
    });
    Some(match started {
        Ok(flow) => crate::remote::companions::drive(flow, Duration::ZERO),
        Err(error) => Dispatched::done(Err(error)),
    })
}

/// What `session.companion.new` asks for, once its own checks passed.
fn validated_options(args: &Args) -> Result<CompanionOptions, ControlError> {
    if args.workspace.is_some()
        || args.workspace_name.is_some()
        || args.create_workspace == Some(true)
        || args.after.is_some()
        || args.before.is_some()
    {
        return Err(ControlError::rejected(
            "a companion takes no workspace or placement: it lands under its parent",
        ));
    }
    if args.wait == Some(true) && args.command.is_none() {
        return Err(ControlError::rejected("--wait requires --command"));
    }
    let tint = super::tint::creation_tint(args)?;
    Ok(CompanionOptions {
        cwd: args.cwd.clone(),
        command: args.command.clone(),
        name: args.name.clone(),
        wait: args.wait == Some(true),
        select: args.no_select != Some(true),
        tint,
    })
}

/// `session.companion.new`: a companion lands under its parent, so a raw client's workspace or placement field is
/// refused, not dropped; the target's parent stands in for a companion target.
fn new(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let options = validated_options(args)?;
    // upstream refuses an ended parent before a headless --wait
    let wait = super::headless::refuse_wait(core, SessionCmd::CompanionNew, args.wait);
    let home = core.library().home().to_owned();
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    super::headless::refuse_ended(store.session(id))?;
    wait?;
    let companion = store
        .add_companion(id, options, &home)
        .map_err(|refusal| match refusal {
            CompanionRefusal::RemoteParent => {
                ControlError::rejected("companions of a remote session are not supported yet")
            }
            CompanionRefusal::NoSuchSession | CompanionRefusal::PageNotOpened(_) => {
                ControlError::rejected("could not create companion")
            }
        })?;
    let mut result = with_id(companion);
    result.parent = store
        .session(companion)
        .and_then(crate::model::Session::parent_id)
        .map(uuid_string);
    Ok(result)
}

/// `session.companion.convert` (upstream's `ControlServer.convertToCompanion`): `{id, parent}`, the converted session
/// and its fresh parent. A row attached from another machine is refused, never forwarded to its origin; the converted
/// session takes the keyboard when its window is the active one.
fn convert(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let resolved = Resolver::new(core.library()).session(target, args.window.as_deref())?;
    let id = resolved.session;
    let parent = core
        .library_mut()
        .store_mut(resolved.window)
        .ok_or_else(|| not_found(Noun::Session, target.unwrap_or(ACTIVE)))?
        .convert_to_companion(id)
        .map_err(|refusal| ControlError::rejected(refusal.message()))?;
    if core.library().active_window_id() == Some(resolved.window) {
        core.request_pane_focus(id);
    }
    let mut result = with_id(id);
    result.parent = Some(uuid_string(parent));
    Ok(result)
}

/// A validated `session.companion.move` (upstream's `CompanionMove`): the new parent and the slot in its group,
/// `None` appending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompanionMove {
    pub(crate) parent: String,
    pub(crate) index: Option<usize>,
}

/// `session.companion.move`'s own checks (upstream's `companionMoveArguments`): the move lands under `parent`, so a raw
/// client's workspace, placement or batch field is refused, not dropped.
pub(crate) fn companion_move_arguments(args: &Args) -> Result<CompanionMove, ControlError> {
    let parent = args
        .parent
        .as_deref()
        .map(str::trim)
        .filter(|parent| !parent.is_empty())
        .ok_or_else(|| ControlError::rejected("session.companion.move needs a parent"))?;
    if args.workspace.is_some() || args.to.is_some() || args.after.is_some() || args.before.is_some() {
        return Err(ControlError::rejected(
            "session.companion.move takes no workspace, --to, --after or --before",
        ));
    }
    if args.targets.is_some() {
        return Err(ControlError::rejected(
            "session.companion.move moves one session, named by target",
        ));
    }
    let index = match args.index {
        Some(index) => Some(usize::try_from(index).map_err(|_| ControlError::rejected("index must be 0 or more"))?),
        None => None,
    };
    Ok(CompanionMove {
        parent: parent.to_owned(),
        index,
    })
}

/// `session.companion.move` (upstream's `ControlServer.moveCompanion`): `{id, parent}`. The parent resolves in the
/// companion's own window only, as `session.move` resolves its anchor, so a parent in another window reads as no such
/// session.
fn move_under(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let movement = companion_move_arguments(args)?;
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let parent = super::session_in(store, &movement.parent)?;
    store
        .move_companion(id, parent, movement.index)
        .map_err(|refusal| ControlError::rejected(refusal.message()))?;
    let mut result = with_id(id);
    result.parent = Some(uuid_string(parent));
    Ok(result)
}

/// A validated `session.companion.promote` placement (upstream's `ControlCompanionPromotion`), its workspace or anchor
/// not resolved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlPromotion {
    AfterOwnGroup,
    Workspace(String),
    /// The anchor, and whether the companion lands after its group.
    Beside(String, bool),
}

/// `session.companion.promote`'s own checks (upstream's `companionPromoteArguments`): one session takes at most one
/// placement, and a field another form uses is refused, not dropped.
pub(crate) fn companion_promote_arguments(args: &Args) -> Result<ControlPromotion, ControlError> {
    if args.parent.is_some() || args.index.is_some() || args.to.is_some() {
        return Err(ControlError::rejected(
            "session.companion.promote takes no --parent, --index or --to",
        ));
    }
    if args.targets.is_some() {
        return Err(ControlError::rejected(
            "session.companion.promote moves one session, named by target",
        ));
    }
    match (&args.workspace, &args.after, &args.before) {
        (None, None, None) => Ok(ControlPromotion::AfterOwnGroup),
        (Some(workspace), None, None) => Ok(ControlPromotion::Workspace(workspace.clone())),
        (None, Some(anchor), None) => Ok(ControlPromotion::Beside(anchor.clone(), true)),
        (None, None, Some(anchor)) => Ok(ControlPromotion::Beside(anchor.clone(), false)),
        _ => Err(ControlError::rejected(
            "session.companion.promote takes one of a workspace, --after or --before",
        )),
    }
}

/// A promotion's workspace or anchor resolved in `store` (upstream's `promotionTarget`), for the command and the
/// attached route.
pub(crate) fn promotion_target(
    store: &AppStore,
    placement: &ControlPromotion,
) -> Result<CompanionPromotion, ControlError> {
    Ok(match placement {
        ControlPromotion::AfterOwnGroup => CompanionPromotion::AfterOwnGroup,
        ControlPromotion::Workspace(target) => {
            CompanionPromotion::Workspace(super::session::workspace_in(store, target)?, None)
        }
        ControlPromotion::Beside(anchor, after) => {
            CompanionPromotion::Beside(super::session_in(store, anchor)?, *after)
        }
    })
}

/// `session.companion.promote` (upstream's `ControlServer.promoteCompanion`): `{id}`. The workspace or anchor resolves
/// in the companion's own window only, as `session.companion.move`'s parent does.
fn promote(core: &mut Core, target: Option<&str>, args: &Args) -> Outcome {
    let placement = companion_promote_arguments(args)?;
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    let promotion = promotion_target(store, &placement)?;
    store
        .promote_companion(id, promotion)
        .map_err(|refusal| ControlError::rejected(refusal.message()))?;
    Ok(with_id(id))
}

/// `session.collapse`/`session.expand`: folds or unfolds a parent's companions, the sidebar row following even on an
/// unchanged value; a session without any is refused.
fn set_expanded(core: &mut Core, target: Option<&str>, args: &Args, expanded: bool) -> Outcome {
    let (store, id) = session_store(core, target, args.window.as_deref())?;
    if !store.set_session_expanded_in_outline(id, expanded) {
        return Err(ControlError::rejected("session has no companions"));
    }
    Ok(with_id(id))
}
