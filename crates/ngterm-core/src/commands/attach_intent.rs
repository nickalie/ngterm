//! `ngterm-headless`'s attach intent (upstream's `AttachIntent` over `ControlArgs.attachPending`, `ServerPanes.swift`):
//! a request whose caller attaches the pane it creates next (`--attach-pending`) holds the program that pane starts
//! until a viewer leads it, at most [`crate::live::support::ATTACH_HOLD`], so the program's startup queries reach the
//! viewer's terminal. A desktop ngterm ignores it: its own panes create their live sessions.
//!
//! The request runs as any other; the sessions it made and the scratches it asked to start a command are marked
//! after it ([`Session::attach_hold`], [`Session::split_attach_hold`] for a pane it split,
//! [`Session::scratch_attach_hold`]), and a restart reads the intent from its
//! request into its job ([`Core::attach_intent`]). The seed that starts the pane takes the mark and holds only a
//! program, never a plain login shell.

use std::collections::HashSet;

use ngterm_proto::Request;
use uuid::Uuid;

use crate::Core;
use crate::dispatch::Dispatched;
use crate::model::Session;

/// The sessions there were, and those that had a scratch command waiting, before the request.
struct Before {
    sessions: HashSet<Uuid>,
    scratches: HashSet<Uuid>,
}

impl Core {
    /// Whether `request` carries the attach intent on `ngterm-headless`.
    #[must_use]
    pub(crate) fn attach_intent(&self, request: &Request) -> bool {
        request.args.as_ref().and_then(|args| args.attach_pending) == Some(true) && self.presenter_only()
    }

    /// [`Core::begin`] of `request` under its attach intent: `run` as it is, then the sessions it made and the scratch
    /// commands it set marked to hold their programs.
    pub(crate) fn with_attach_intent(
        &mut self,
        request: &Request,
        run: impl FnOnce(&mut Self) -> Dispatched,
    ) -> Dispatched {
        if !self.attach_intent(request) {
            return run(self);
        }
        let before = self.before_intent();
        let dispatched = run(self);
        self.mark_attach_holds(&before);
        dispatched
    }

    fn before_intent(&self) -> Before {
        let mut before = Before {
            sessions: HashSet::new(),
            scratches: HashSet::new(),
        };
        for window in self.library.windows() {
            let Some(store) = self.library.store(window.id) else {
                continue;
            };
            for session in store.sessions() {
                before.sessions.insert(session.id());
                if session.scratch_command.is_some() {
                    before.scratches.insert(session.id());
                }
            }
        }
        before
    }

    fn mark_attach_holds(&mut self, before: &Before) {
        let windows: Vec<Uuid> = self.library.windows().iter().map(|window| window.id).collect();
        for window in windows {
            let Some(store) = self.library.store_mut(window) else {
                continue;
            };
            let ids: Vec<Uuid> = store.sessions().map(Session::id).collect();
            for id in ids {
                let Some(session) = store.session_mut(id) else {
                    continue;
                };
                if !before.sessions.contains(&id) {
                    session.attach_hold = true;
                    session.split_attach_hold = session.split.exists;
                }
                if session.scratch_command.is_some() && !before.scratches.contains(&id) {
                    session.scratch_attach_hold = true;
                }
            }
        }
    }
}
