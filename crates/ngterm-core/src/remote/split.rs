//! The panes of a row attached from another machine come from its origin. A split asked here is made there (see
//! [`super::attached_route`]) and its pane attaches when the origin's layout shows it ([`Core::add_origin_split`]);
//! an explicit page request shows a hidden split the origin's layout shows. A remote pane with nothing to attach never
//! falls back to a local shell.

use uuid::Uuid;

use super::frames::PresentationPane;
use crate::Core;
use crate::command_restore::shell_quoted_line;
use crate::model::{PaneLaunch, Session, SplitAxis, StatusPane};

const NOT_FROM_ORIGIN: &str = "a split of a session attached from another machine opens on that machine";

impl Core {
    /// An explicit page request on a pane hidden here shows the split when the origin's latest layout shows it.
    pub(super) fn ensure_replica_page_pane(&mut self, id: Uuid, remote: &PresentationPane) -> Result<(), &'static str> {
        let missing = crate::commands::hud::PANE_NOT_VISIBLE;
        let session = self.library().held_session(id).ok_or(missing)?;
        let state = session.remote_presentation().ok_or(missing)?;
        let reveal =
            session.split.exists && !session.split.shown && state.layout.as_ref().is_some_and(|layout| layout.shown);
        if session
            .local_pane(Some(remote))
            .is_some_and(|pane| session.renders_overlay_pane(pane))
            && !reveal
        {
            return Ok(());
        }
        let PresentationPane::Identity(identity) = remote else {
            return Err(missing);
        };
        let layout = state
            .layout
            .as_ref()
            .filter(|layout| layout.shown && layout.panes.len() == 2 && layout.panes.contains(identity))
            .ok_or(missing)?;
        let axis = layout.axis.as_deref().and_then(SplitAxis::from_wire);
        if session.local_pane(Some(remote)).is_none() {
            return Err(missing);
        }
        self.library_mut()
            .store_for_session_mut(id)
            .ok_or(missing)?
            .set_split_visibility(id, true, axis);
        Ok(())
    }

    /// Gives a remote pane with no origin daemon to attach an error receipt in place of a local shell. Existing
    /// attached panes keep their commands, including reconnect's replacement attachments.
    pub(crate) fn prepare_remote_pane(&mut self, id: Uuid, pane: Uuid) -> bool {
        let Some(session) = self.library().held_session(id) else {
            return false;
        };
        if session.remote_host().is_none() {
            return false;
        }
        let Some(role) = role_of(session, pane) else {
            return false;
        };
        if session.pane_launch(role).is_some_and(|launch| launch.command.is_some()) {
            return false;
        }
        self.fail_remote_split(id, pane, NOT_FROM_ORIGIN);
        true
    }

    /// The origin may have reordered the panes while their attach was pending. Its unchanged layout will not be
    /// published again, so apply it once all surviving terminals are realized, including after a soft-close undo.
    pub(super) fn reconcile_split_layouts(&mut self) {
        for (pane, id) in std::mem::take(&mut self.remote.viewer.split_layouts) {
            let Some(session) = self.library().held_session(id) else {
                continue;
            };
            if role_of(session, pane).is_none() {
                continue;
            }
            let realized = |slot: &crate::model::SurfaceSlot| slot.get().is_some_and(ngterm_host::Surface::is_realized);
            if self.library().store_for_session(id).is_none()
                || !realized(&session.surface)
                || (session.split.exists && !realized(&session.split_surface))
            {
                self.remote.viewer.split_layouts.insert(pane, id);
                continue;
            }
            let layout = session.remote_presentation().and_then(|state| {
                let layout = state.layout.as_ref()?;
                layout
                    .panes
                    .contains(&state.binding.remote_pane(pane)?)
                    .then(|| layout.clone())
            });
            if let Some(layout) = layout {
                self.apply_cached_layout(&layout, id);
            }
        }
        let marks = std::mem::take(&mut self.remote.viewer.swapped_here);
        self.remote.viewer.swapped_here = marks.into_iter().filter(|id| self.cached_layout_pending(*id)).collect();
    }

    fn fail_remote_split(&mut self, id: Uuid, pane: Uuid, reason: &str) {
        let message = format!("Could not open the remote pane: {reason}");
        if let Some(session) = self.library_mut().held_session_mut(id)
            && let Some(role) = role_of(session, pane)
        {
            // Keep the terminal useful as an error receipt; it must never fall back to a local login shell.
            let command = if cfg!(windows) {
                "echo Could not open remote pane. See notification for details. & exit /b 1".to_owned()
            } else {
                format!("printf '%s\\n' {}; exit 1", shell_quoted_line(&[message.as_str()]))
            };
            set_launch(
                session,
                role,
                PaneLaunch {
                    command: Some(command),
                    wait: true,
                    ..PaneLaunch::default()
                },
            );
            self.grant_remote_pane_spawn(pane);
            self.post_app_banner(format!("remote-split-{pane}"), "Remote Split", message);
        }
    }
}

fn role_of(session: &Session, pane: Uuid) -> Option<StatusPane> {
    if session.pane_identity == pane {
        Some(StatusPane::Left)
    } else if session.split_pane_identity == Some(pane) {
        Some(StatusPane::Right)
    } else {
        None
    }
}

fn set_launch(session: &mut Session, role: StatusPane, launch: PaneLaunch) {
    if role == StatusPane::Left {
        session.launch = launch;
    } else {
        session.split_launch = launch;
    }
}
