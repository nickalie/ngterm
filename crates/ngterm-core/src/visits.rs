//! Which selections a window's Back and Forward history keeps: the ones a person makes at the window. The store
//! records none by itself, so a control command, a restore, auto-follow or a close adds nothing; the entry points of
//! the frontend's gestures run through [`Core::visiting`] instead (upstream's `recordsHistory` and `recordingVisit`).

use std::collections::HashMap;

use uuid::Uuid;

use crate::Core;
use crate::model::AppStore;

/// The selections one gesture moved, by window: where each window was, and where the gesture left it. A gesture that
/// selects several rows, or goes on over several ticks, is one visit.
#[derive(Debug, Default)]
pub(crate) struct VisitTrace(HashMap<Uuid, Moved>);

#[derive(Debug, Clone, Copy)]
struct Moved {
    origin: Option<Uuid>,
    reached: Option<Uuid>,
}

impl Core {
    /// Runs `body`, a person's gesture, and records the selections it moved in their windows' histories.
    pub(crate) fn visiting<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let mut trace = VisitTrace::default();
        let result = self.tracing_visits(&mut trace, body);
        self.record_visits(&trace);
        result
    }

    /// Runs `body`, one step of a gesture that goes on, and notes in `trace` the selections it moved.
    pub(crate) fn tracing_visits<T>(&mut self, trace: &mut VisitTrace, body: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.window_selections();
        let result = body(self);
        for (window, reached) in self.window_selections() {
            let Some(&origin) = before.get(&window) else { continue };
            if origin == reached {
                continue;
            }
            // a person may have moved on between two steps, which starts the visit again from there
            let origin = match trace.0.get(&window) {
                Some(moved) if moved.reached == origin => moved.origin,
                _ => origin,
            };
            trace.0.insert(window, Moved { origin, reached });
        }
        result
    }

    /// Records what `trace` noted, in each window that is still where the gesture left it.
    pub(crate) fn record_visits(&mut self, trace: &VisitTrace) {
        for (window, moved) in &trace.0 {
            if let Some(store) = self.library_mut().store_mut(*window)
                && let Some(reached) = moved.reached
                && store.selected_session_id() == Some(reached)
            {
                store.record_visit(moved.origin, reached);
            }
        }
    }

    fn window_selections(&self) -> HashMap<Uuid, Option<Uuid>> {
        let library = self.library();
        library
            .open_ids()
            .into_iter()
            .filter_map(|window| Some((window, library.store(window)?)))
            .map(|(window, store): (Uuid, &AppStore)| (window, store.selected_session_id()))
            .collect()
    }
}
