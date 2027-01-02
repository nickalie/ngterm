//! The command groups' handlers, one module per group: argument validation as upstream's `ControlDispatcher.swift`
//! does it, then the effect as upstream's app-side `agterm/Control/ControlServer+*.swift` performs it on the model.
//! Effects that need the frontend (focusing a terminal, revealing a directory) go through [`crate::Core`]'s hooks.

pub(crate) mod agent;
pub(crate) mod ask;
pub(crate) mod attach_intent;
pub(crate) mod background;
pub(crate) mod browser;
pub(crate) mod catalog;
pub(crate) mod companion_duplicate;
pub(crate) mod companion_page;
pub(crate) mod companions;
pub(crate) mod config;
pub(crate) mod dashboard;
pub(crate) mod debug;
pub(crate) mod detach;
pub(crate) mod font;
pub(crate) mod foreground_autosave;
pub(crate) mod headless;
pub(crate) mod hooks;
pub(crate) mod hud;
pub(crate) mod keymap;
#[expect(dead_code, reason = "the commands that wait for the disk use it in the next change")]
pub(crate) mod landing;
pub(crate) mod live;
pub(crate) mod messages;
pub(crate) mod metadata;
pub(crate) mod notify;
pub(crate) mod overlay;
pub(crate) mod overlay_page;
pub(crate) mod overlay_text;
pub(crate) mod panes;
pub(crate) mod phone_alerts;
pub(crate) mod pick;
pub(crate) mod process;
pub(crate) mod progress;
pub(crate) mod question;
pub(crate) mod quick;
pub(crate) mod recent;
pub(crate) mod relaunch;
pub(crate) mod remote_window;
pub(crate) mod remotes;
pub(crate) mod restart;
pub(crate) mod restart_follow;
pub(crate) mod restart_live;
pub(crate) mod restore;
pub(crate) mod search;
pub(crate) mod session;
pub(crate) mod sidebar;
pub(crate) mod surface;
pub(crate) mod surface_target;
pub(crate) mod theme;
pub(crate) mod tint;
pub(crate) mod typing;
pub(crate) mod update;
pub(crate) mod window;
pub(crate) mod workspace;

pub use panes::PaneReport;
pub(crate) use surface::deferred;

#[cfg(test)]
mod tests;

use ngterm_proto::{Args, ControlResult, Request};
use uuid::Uuid;

use crate::Core;
use crate::error::{ControlError, Noun};
use crate::model::{AppStore, StatusPane};
use crate::pane_env::uuid_string;
use crate::resolve::{ACTIVE, Resolver, resolve_id, session_ids};

/// What a handler answers: a result object, or the wire error.
pub(crate) type Outcome = Result<ControlResult, ControlError>;

/// The request's args, absent ones read as all unset.
pub(crate) fn args_of(request: &Request) -> &Args {
    static NONE: std::sync::LazyLock<Args> = std::sync::LazyLock::new(Args::default);
    request.args.as_ref().unwrap_or(&NONE)
}

/// `{"id": id}`.
pub(crate) fn with_id(id: Uuid) -> ControlResult {
    ControlResult::id(uuid_string(id))
}

/// `{"affected": count}`.
fn with_affected(count: usize) -> ControlResult {
    ControlResult::affected(i64::try_from(count).unwrap_or(i64::MAX))
}

/// Runs `body` on the store a placement command acts on: the `--window` one, else the frontmost. With every window
/// closed that is an empty throwaway store, as upstream's `ControlTargetResolver.emptyStore`, so a command answers as
/// it would against an empty window and changes nothing.
fn in_placement_store<T>(
    core: &mut Core,
    window: Option<&str>,
    body: impl FnOnce(&mut AppStore) -> Result<T, ControlError>,
) -> Result<T, ControlError> {
    let scoped = Resolver::new(core.library()).placement_window(window)?;
    let mut empty = AppStore::new();
    let store = match scoped.and_then(|id| core.library_mut().store_mut(id)) {
        Some(store) => store,
        None => &mut empty,
    };
    body(store)
}

/// The session target (default `active`) and the store owning it.
fn session_store<'a>(
    core: &'a mut Core,
    target: Option<&str>,
    window: Option<&str>,
) -> Result<(&'a mut AppStore, Uuid), ControlError> {
    let resolved = Resolver::new(core.library()).session(target, window)?;
    let store = core
        .library_mut()
        .store_mut(resolved.window)
        .ok_or_else(|| not_found(Noun::Session, target.unwrap_or(ACTIVE)))?;
    Ok((store, resolved.session))
}

/// [`session_store`] read-only: the store of the window the target resolves in, not the first window that holds the
/// session.
fn session_store_ref<'a>(
    core: &'a Core,
    target: Option<&str>,
    window: Option<&str>,
) -> Result<(&'a AppStore, Uuid), ControlError> {
    let resolved = Resolver::new(core.library()).session(target, window)?;
    let store = core
        .library()
        .store(resolved.window)
        .ok_or_else(|| not_found(Noun::Session, target.unwrap_or(ACTIVE)))?;
    Ok((store, resolved.session))
}

/// The workspace target (default `active`, the current workspace) and the store owning it.
fn workspace_store<'a>(
    core: &'a mut Core,
    target: Option<&str>,
    window: Option<&str>,
) -> Result<(&'a mut AppStore, Uuid), ControlError> {
    let resolved = Resolver::new(core.library()).workspace(target, window)?;
    let store = core
        .library_mut()
        .store_mut(resolved.window)
        .ok_or_else(|| not_found(Noun::Workspace, target.unwrap_or(ACTIVE)))?;
    Ok((store, resolved.workspace))
}

/// [`workspace_store`] for a workspace-only command, which refuses the root container (upstream's
/// `resolveNamedWorkspace`).
fn named_workspace_store<'a>(
    core: &'a mut Core,
    target: Option<&str>,
    window: Option<&str>,
) -> Result<(&'a mut AppStore, Uuid), ControlError> {
    let (store, id) = workspace_store(core, target, window)?;
    if store.is_root_workspace(id) {
        return Err(ControlError::rejected(crate::model::ROOT_REFUSAL));
    }
    Ok((store, id))
}

/// A batch of session targets (repeated `--target`) resolved in the first one's window, and that window's store.
fn session_batch_store<'a>(
    core: &'a mut Core,
    targets: &[String],
    window: Option<&str>,
) -> Result<(&'a mut AppStore, Vec<Uuid>), ControlError> {
    let (owner, ids) = Resolver::new(core.library()).session_batch(targets, window)?;
    let first = targets.first().map_or(ACTIVE, String::as_str);
    let store = core
        .library_mut()
        .store_mut(owner)
        .ok_or_else(|| not_found(Noun::Session, first))?;
    Ok((store, ids))
}

/// A session id or prefix resolved inside `store` (`active` is its selection).
pub(crate) fn session_in(store: &AppStore, target: &str) -> Result<Uuid, ControlError> {
    resolve_id(Noun::Session, target, &session_ids(store), store.selected_session_id())
}

fn not_found(noun: Noun, target: &str) -> ControlError {
    ControlError::NotFound {
        noun,
        target: target.to_owned(),
    }
}

/// The role selector of `session.status`, `session.restore` and `session.paste` (upstream's `parsePane`): the role and
/// position aliases, absent as `None`, anything else refused naming the canonical spellings.
pub(crate) fn parse_pane(raw: Option<&str>) -> Result<Option<StatusPane>, ControlError> {
    raw.map(|raw| {
        StatusPane::from_control_name(raw)
            .ok_or_else(|| ControlError::rejected("--pane must be left, right, or scratch"))
    })
    .transpose()
}

/// The surface I/O selector of `session.type`, `session.text` and `font.*` (upstream's `parseSurfacePane`): the same
/// vocabulary as [`parse_pane`], refused as `invalid pane: <value>`.
pub(crate) fn parse_surface_pane(raw: Option<&str>) -> Result<Option<StatusPane>, ControlError> {
    raw.map(|raw| {
        StatusPane::from_control_name(raw).ok_or_else(|| ControlError::rejected(format!("invalid pane: {raw}")))
    })
    .transpose()
}

/// `unknown pane id: <token>`.
pub(crate) fn unknown_pane_id(token: &str) -> ControlError {
    ControlError::rejected(format!("unknown pane id: {token}"))
}

/// An on/off/toggle mode argument, `toggle` when absent (upstream's `ControlToggleMode`). Each command keeps its own
/// refusal message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleMode {
    On,
    Off,
    Toggle,
}

impl ToggleMode {
    /// Parses `on`, `off` or `toggle`; an absent mode is `toggle`.
    pub(crate) fn parse(mode: Option<&str>) -> Option<Self> {
        Self::parse_with(mode, "on", "off")
    }

    /// Parses a mode whose command spells on and off its own way (`surface.zoom`'s `show`/`hide`), or `toggle`; an
    /// absent mode is `toggle`.
    pub(crate) fn parse_with(mode: Option<&str>, on: &str, off: &str) -> Option<Self> {
        match mode.unwrap_or("toggle") {
            value if value == on => Some(Self::On),
            value if value == off => Some(Self::Off),
            "toggle" => Some(Self::Toggle),
            _ => None,
        }
    }

    /// The value the mode asks for, given the `current` one.
    #[must_use]
    pub fn desired_value(self, current: bool) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Toggle => !current,
        }
    }
}
