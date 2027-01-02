//! The persisted per-pane restore-command pin behind `session.restore` (upstream's `AppStore+Restore.swift`), and the
//! session's restore slots the relaunch reads and the captures fill (upstream's `Session.takePending*`,
//! `clearCapturedForegroundCommands`). The state lives on the session's [`PaneRestore`](super::PaneRestore) pair.

use uuid::Uuid;

use super::{AppStore, PaneLaunch, PaneRestore, Session, StatusPane};
use crate::command_restore::names_agent;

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

    /// Puts back what the pane of identity `pane` restored with before the change to `written`, whose write failed. A
    /// newer pin stays, and so does what else changed while the write waited. Whether anything changed.
    pub(crate) fn put_back_pane_restore(&mut self, written: &PaneRestore, previous: PaneRestore, pane: Uuid) -> bool {
        let restore = if self.pane_identity == pane {
            &mut self.restore
        } else if self.split_pane_identity == Some(pane) {
            &mut self.split_restore
        } else {
            return false;
        };
        if restore == written {
            *restore = previous;
        } else if restore.same_pin(written) {
            restore.command = previous.command;
            restore.agent_ended = previous.agent_ended;
        } else {
            return false;
        }
        true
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
        // a pin comes before the creation command, so the mark waits under it for the end of the pinned agent
        let agent_ended = restore.agent_ended && value.is_some();
        if restore.command == value && restore.agent_ended == agent_ended {
            return false;
        }
        restore.command = value;
        restore.agent_ended = agent_ended;
        self.save();
        true
    }

    /// Drops pane `pane`'s pin and keeps the mark of an agent that the user ended before: an agent's hook drops its own
    /// pin while the agent goes on. Whether there was a pin.
    pub fn drop_restore_pin(&mut self, pane: StatusPane, id: Uuid) -> bool {
        let pin = self
            .session_mut(id)
            .and_then(|session| session.pane_restore_mut(pane)?.command.take());
        if pin.is_some() {
            self.save();
        }
        pin.is_some()
    }

    /// Records that the user ended `agent` in pane `pane`: its pin goes, and so does its saved command, the armed ones
    /// included. If the creation command starts `agent`, the pane's next starts leave it out, until
    /// [`AppStore::set_restore_command`] removes the pin. A saved or creation command of another program stays. With no
    /// name, each saved command goes and the creation command stays. Whether anything changed, as there.
    pub fn end_pane_agent(&mut self, agent: Option<&str>, pane: StatusPane, id: Uuid) -> bool {
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        let creation = session.pane_launch(pane).and_then(|launch| launch.command.as_deref());
        let created = agent.is_some_and(|agent| creation.is_some_and(|line| names_agent(line, agent)));
        let Some(restore) = session.pane_restore_mut(pane) else {
            return false;
        };
        let another = |argv: &Vec<String>| agent.is_some_and(|agent| !argv.iter().any(|word| names_agent(word, agent)));
        let foreground = restore.foreground.clone().filter(another);
        let ended = PaneRestore {
            sampled_in: restore.sampled_in.clone().filter(|_| foreground.is_some()),
            sampled_line: restore.sampled_line.clone(),
            sampled_start: restore.sampled_start,
            foreground,
            pending_foreground: restore.pending_foreground.clone().filter(another),
            started: restore.started,
            agent_ended: restore.agent_ended || created,
            ..PaneRestore::default()
        };
        if *restore == ended {
            return false;
        }
        *restore = ended;
        self.save();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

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

    /// A pane made with `creation` that has a pin and `saved` as its saved command, armed and not.
    fn pane_with(store: &mut AppStore, id: Uuid, pane: StatusPane, creation: &str, saved: &str) {
        let session = store.session_mut(id).unwrap();
        match pane {
            StatusPane::Right => session.split_launch.command = Some(creation.to_owned()),
            _ => session.launch.command = Some(creation.to_owned()),
        }
        let saved = Some(saved.split(' ').map(str::to_owned).collect::<Vec<_>>());
        *session.pane_restore_mut(pane).unwrap() = PaneRestore {
            command: Some("claude --resume a".to_owned()),
            foreground: saved.clone(),
            sampled_in: Some("/tmp".to_owned()),
            pending_command: Some("claude --resume a".to_owned()),
            pending_foreground: saved,
            started: true,
            agent_ended: false,
            ..PaneRestore::default()
        };
    }

    #[test]
    fn an_ended_agent_leaves_its_pane_nothing_to_run_until_a_clear() {
        let (mut store, id) = store_with_session();
        for pane in [StatusPane::Left, StatusPane::Right] {
            pane_with(
                &mut store,
                id,
                pane,
                "env A=1 claude",
                "node /srv/@anthropic-ai/claude-code/cli.js",
            );
            let ended = PaneRestore {
                started: true,
                agent_ended: true,
                ..PaneRestore::default()
            };
            assert!(store.end_pane_agent(Some("claude"), pane, id));
            assert_eq!(store.take_outbox().save, SaveRequest::Now);
            assert_eq!(store.session(id).unwrap().pane_restore(pane), Some(&ended));
            assert!(!store.end_pane_agent(Some("claude"), pane, id), "nothing changed");
            assert_eq!(store.take_outbox().save, SaveRequest::None);

            assert!(store.set_restore_command(Some("codex resume b".to_owned()), pane, id));
            assert!(store.end_pane_agent(Some("codex"), pane, id));
            assert_eq!(
                store.session(id).unwrap().pane_restore(pane),
                Some(&ended),
                "the end of another agent does not bring the first one back"
            );
            assert!(store.set_restore_command(None, pane, id));
            assert!(!store.session(id).unwrap().pane_restore(pane).unwrap().agent_ended);
            let _ = store.take_outbox();
        }
        assert!(!store.end_pane_agent(Some("claude"), StatusPane::Scratch, id));
    }

    #[test]
    fn a_dropped_pin_leaves_the_mark_of_an_ended_agent() {
        let (mut store, id) = store_with_session();
        let ended = PaneRestore {
            agent_ended: true,
            ..PaneRestore::default()
        };
        store.session_mut(id).unwrap().restore = PaneRestore {
            command: Some("codex resume b".to_owned()),
            ..ended.clone()
        };
        assert!(store.drop_restore_pin(StatusPane::Left, id));
        assert_eq!(store.take_outbox().save, SaveRequest::Now);
        assert_eq!(store.session(id).unwrap().restore, ended);
        assert!(!store.drop_restore_pin(StatusPane::Left, id), "no pin");
        assert!(!store.drop_restore_pin(StatusPane::Scratch, id));
        assert_eq!(store.take_outbox().save, SaveRequest::None);
    }

    #[test]
    fn the_end_of_an_agent_keeps_the_commands_of_other_programs() {
        let (mut store, id) = store_with_session();
        for pane in [StatusPane::Left, StatusPane::Right] {
            pane_with(
                &mut store,
                id,
                pane,
                "cd ~/claude-projects && nix develop",
                "make deploy",
            );
            let restore = store.session_mut(id).unwrap().pane_restore_mut(pane).unwrap();
            restore.sampled_start = Some(Instant::now());
            let saved = restore.clone();
            assert!(store.end_pane_agent(Some("claude"), pane, id));
            let kept = PaneRestore {
                command: None,
                pending_command: None,
                ..saved
            };
            assert_eq!(store.session(id).unwrap().pane_restore(pane), Some(&kept));

            pane_with(&mut store, id, pane, "claude", "make deploy");
            assert!(store.end_pane_agent(None, pane, id));
            let unnamed = PaneRestore {
                started: true,
                ..PaneRestore::default()
            };
            assert_eq!(store.session(id).unwrap().pane_restore(pane), Some(&unnamed), "no name");
        }
    }

    #[test]
    fn a_pin_goes_back_to_its_own_pane_after_the_panes_moved() {
        type Move = fn(&mut AppStore, Uuid);
        // the pane that had the pin is on the right at first; what each pane has after the move
        let moves: [(Move, [Option<&str>; 2]); 4] = [
            (|_, _| {}, [None, Some("old")]),
            (AppStore::swap_panes_unrealized, [Some("old"), None]),
            (
                |store, id| {
                    store.promote_split(id);
                },
                [Some("old"), None],
            ),
            (AppStore::close_split, [None, None]),
        ];
        for (index, (moves, after)) in moves.into_iter().enumerate() {
            let (mut store, id) = store_with_session();
            store.set_split_visibility(id, true, None);
            let pane = store.session(id).unwrap().split_pane_identity.unwrap();
            moves(&mut store, id);
            let session = store.session_mut(id).unwrap();
            let old = PaneRestore {
                command: Some("old".to_owned()),
                ..PaneRestore::default()
            };
            let put_back = session.put_back_pane_restore(&PaneRestore::default(), old, pane);
            let pins = [&session.restore, &session.split_restore].map(|restore| restore.command.as_deref());
            assert_eq!((put_back, pins), (after != [None, None], after), "move {index}");
        }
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
