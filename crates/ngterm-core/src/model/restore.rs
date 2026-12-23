//! The persisted per-pane restore-command pin behind `session.restore` (upstream's `AppStore+Restore.swift`), and the
//! session's restore slots the relaunch reads and the captures fill (upstream's `Session.takePending*`,
//! `clearCapturedForegroundCommands`). The state lives on the session's [`PaneRestore`](super::PaneRestore) pair.

use uuid::Uuid;

use super::{AppStore, PaneLaunch, PaneRestore, Session, StatusPane};

impl Session {
    /// Pane `pane`'s restore slots; `None` for the scratch, which is never restored.
    #[must_use]
    pub fn pane_restore(&self, pane: StatusPane) -> Option<&PaneRestore> {
        match pane {
            StatusPane::Left => Some(&self.restore),
            StatusPane::Right => Some(&self.split_restore),
            StatusPane::Scratch => None,
        }
    }

    pub(crate) fn pane_restore_mut(&mut self, pane: StatusPane) -> Option<&mut PaneRestore> {
        match pane {
            StatusPane::Left => Some(&mut self.restore),
            StatusPane::Right => Some(&mut self.split_restore),
            StatusPane::Scratch => None,
        }
    }

    /// Pane `pane`'s creation command (`session.new --command` and its split twin); `None` for the scratch.
    #[must_use]
    pub fn pane_launch(&self, pane: StatusPane) -> Option<&PaneLaunch> {
        match pane {
            StatusPane::Left => Some(&self.launch),
            StatusPane::Right => Some(&self.split_launch),
            StatusPane::Scratch => None,
        }
    }

    /// Takes pane `pane`'s mark that its next live seed holds its program ([`Session::attach_hold`]).
    pub fn take_attach_hold(&mut self, pane: StatusPane) -> bool {
        match pane {
            StatusPane::Left => std::mem::take(&mut self.attach_hold),
            StatusPane::Right => std::mem::take(&mut self.split_attach_hold),
            StatusPane::Scratch => std::mem::take(&mut self.scratch_attach_hold),
        }
    }

    /// Takes the captured argv a launch restore armed for pane `pane`: the relaunch consumes it once, so the slot that
    /// kept it saved while the pane waited lets it go too. The caller saves.
    pub fn take_pending_foreground(&mut self, pane: StatusPane) -> Option<Vec<String>> {
        let restore = self.pane_restore_mut(pane)?;
        restore.started = true;
        let taken = restore.pending_foreground.take()?;
        if restore.sampled_in.is_none() && restore.foreground.as_ref() == Some(&taken) {
            restore.set_foreground(None);
        }
        Some(taken)
    }

    /// Takes the `session.restore` pin a launch restore armed for pane `pane`.
    pub fn take_pending_restore_override(&mut self, pane: StatusPane) -> Option<String> {
        self.pane_restore_mut(pane)?.pending_command.take()
    }

    /// Drops both panes' captured argv, persisted and armed alike (upstream's `clearCapturedForegroundCommands`); the
    /// sticky pins stay. The caller saves.
    pub fn clear_captured_foreground_commands(&mut self) {
        for restore in [&mut self.restore, &mut self.split_restore] {
            restore.set_foreground(None);
            restore.disarm_foreground();
        }
    }
}

impl AppStore {
    /// Sets pane `pane`'s persisted restore pin: `None` is no pin (auto-capture), `""` pinned to nothing (a plain
    /// shell), else the shell line the next launch runs. Saves at once on a change, so a pin survives a crash; an
    /// unchanged value writes nothing. The pending slots stay untouched: a write during this run must not execute
    /// during this run, only an app-bootstrap restore arms the pin.
    ///
    /// Whether the value changed: false when it was already in place, for an unknown session and for the scratch
    /// pane, which is never restored (the command refuses both first). A caller that must know the change reached
    /// disk writes the window at once and sets the previous value back when that fails, as `session.restore` does
    /// (upstream's `saveChecked` and rollback).
    pub fn set_restore_command(&mut self, value: Option<String>, pane: StatusPane, id: Uuid) -> bool {
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        let Some(restore) = session.pane_restore_mut(pane) else {
            return false;
        };
        if restore.command == value && !restore.agent_ended {
            return false;
        }
        restore.command = value;
        restore.agent_ended = false;
        self.save();
        true
    }

    /// Records that the user ended the agent of pane `pane`: its pin and its saved command go, the armed ones included,
    /// and the pane's next start leaves its creation command out. A command captured later still runs. The mark stays
    /// until the next [`AppStore::set_restore_command`]. Whether anything changed, as there.
    pub fn end_pane_agent(&mut self, pane: StatusPane, id: Uuid) -> bool {
        let Some(restore) = self.session_mut(id).and_then(|session| session.pane_restore_mut(pane)) else {
            return false;
        };
        let ended = PaneRestore {
            started: restore.started,
            agent_ended: true,
            ..PaneRestore::default()
        };
        if *restore == ended {
            return false;
        }
        *restore = ended;
        self.save();
        true
    }

    /// Puts back what pane `pane` restored with before a change whose write failed.
    pub(crate) fn put_back_pane_restore(&mut self, previous: PaneRestore, pane: StatusPane, id: Uuid) {
        if let Some(restore) = self.session_mut(id).and_then(|session| session.pane_restore_mut(pane)) {
            *restore = previous;
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{NewSession, SaveRequest};

    fn store_with_session() -> (AppStore, Uuid) {
        let mut store = AppStore::new();
        let workspace = store.add_workspace("work");
        let id = store
            .add_session(workspace, NewSession::at_cwd("/tmp"))
            .expect("a session");
        let _ = store.take_outbox();
        (store, id)
    }

    #[test]
    fn a_pin_lands_on_its_pane_and_saves_only_on_a_change() {
        let (mut store, id) = store_with_session();
        assert!(store.set_restore_command(Some("echo hi".to_owned()), StatusPane::Left, id));
        assert_eq!(store.take_outbox().save, SaveRequest::Now);
        assert!(!store.set_restore_command(Some("echo hi".to_owned()), StatusPane::Left, id));
        assert_eq!(store.take_outbox().save, SaveRequest::None);
        assert!(store.set_restore_command(Some(String::new()), StatusPane::Right, id));
        let session = store.session(id).expect("the session");
        assert_eq!(session.restore.command.as_deref(), Some("echo hi"));
        assert_eq!(session.split_restore.command.as_deref(), Some(""));
        assert_eq!(session.restore.pending_command, None);
        assert!(store.set_restore_command(None, StatusPane::Left, id));
        assert_eq!(store.session(id).and_then(|s| s.restore.command.clone()), None);
    }

    #[test]
    fn an_ended_agent_leaves_its_pane_nothing_to_run_until_the_next_pin() {
        let (mut store, id) = store_with_session();
        for pane in [StatusPane::Left, StatusPane::Right] {
            let restore = store.session_mut(id).unwrap().pane_restore_mut(pane).unwrap();
            *restore = PaneRestore {
                command: Some("claude --resume a".to_owned()),
                foreground: Some(vec!["claude".to_owned()]),
                sampled_in: Some("/tmp".to_owned()),
                pending_command: Some("claude --resume a".to_owned()),
                pending_foreground: Some(vec!["claude".to_owned()]),
                started: true,
                agent_ended: false,
            };
            let ended = PaneRestore {
                started: true,
                agent_ended: true,
                ..PaneRestore::default()
            };
            assert!(store.end_pane_agent(pane, id));
            assert_eq!(store.take_outbox().save, SaveRequest::Now);
            assert_eq!(store.session(id).unwrap().pane_restore(pane), Some(&ended));
            assert!(!store.end_pane_agent(pane, id), "nothing changed");
            assert_eq!(store.take_outbox().save, SaveRequest::None);
            for pin in [None, Some("claude --resume b".to_owned())] {
                assert!(store.set_restore_command(pin, pane, id));
                assert!(!store.session(id).unwrap().pane_restore(pane).unwrap().agent_ended);
                let _ = store.end_pane_agent(pane, id);
            }
            let _ = store.take_outbox();
        }
        assert!(!store.end_pane_agent(StatusPane::Scratch, id));
    }

    #[test]
    fn the_scratch_and_an_unknown_session_are_refused() {
        let (mut store, id) = store_with_session();
        assert!(!store.set_restore_command(Some("x".to_owned()), StatusPane::Scratch, id));
        assert!(!store.set_restore_command(Some("x".to_owned()), StatusPane::Left, Uuid::new_v4()));
        assert_eq!(store.take_outbox().save, SaveRequest::None);
    }

    #[test]
    fn restore_slots_are_consumed_per_pane_and_never_for_scratch() {
        let (mut store, id) = store_with_session();
        let session = store.session_mut(id).unwrap();
        session.launch.command = Some("left launch".to_owned());
        session.split_launch.command = Some("right launch".to_owned());
        session.restore.pending_command = Some("left".to_owned());
        session.split_restore.pending_command = Some("right".to_owned());
        session.restore.pending_foreground = Some(vec!["vim".to_owned()]);
        session.split_restore.pending_foreground = Some(vec!["top".to_owned()]);
        assert!(session.pane_restore(StatusPane::Scratch).is_none());
        assert!(session.pane_launch(StatusPane::Scratch).is_none());
        assert_eq!(session.pane_launch(StatusPane::Left), Some(&session.launch));
        assert_eq!(session.pane_launch(StatusPane::Right), Some(&session.split_launch));
        assert_eq!(session.take_pending_foreground(StatusPane::Scratch), None);
        assert_eq!(session.take_pending_restore_override(StatusPane::Scratch), None);
        for (pane, command, program) in [(StatusPane::Left, "left", "vim"), (StatusPane::Right, "right", "top")] {
            assert_eq!(
                session.pane_restore(pane).unwrap().pending_command.as_deref(),
                Some(command)
            );
            assert_eq!(session.take_pending_restore_override(pane).as_deref(), Some(command));
            assert_eq!(session.take_pending_restore_override(pane), None);
            assert_eq!(session.take_pending_foreground(pane), Some(vec![program.to_owned()]));
            assert_eq!(session.take_pending_foreground(pane), None);
        }
    }
}
