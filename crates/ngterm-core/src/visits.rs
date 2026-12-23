//! Which selections a window's Back and Forward history keeps: the ones a person makes at the window. The store
//! records none by itself, so a control command, a restore, auto-follow or a close adds nothing; the entry points of
//! the frontend's gestures run through [`Core::visiting`] instead (upstream's `recordsHistory` and `recordingVisit`).

use std::collections::HashMap;

use uuid::Uuid;

use crate::Core;

impl Core {
    /// Runs `body`, a person's gesture, and records where it took each window's selection: one visit, also when it
    /// selects several rows on the way.
    pub(crate) fn visiting<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.window_selections();
        let result = body(self);
        for (window, reached) in self.window_selections() {
            if let Some(&origin) = before.get(&window)
                && let Some(reached) = reached
                && let Some(store) = self.library_mut().store_mut(window)
            {
                store.record_visit(origin, reached);
            }
        }
        result
    }

    fn window_selections(&self) -> HashMap<Uuid, Option<Uuid>> {
        let library = self.library();
        library
            .open_ids()
            .into_iter()
            .filter_map(|window| Some((window, library.store(window)?.selected_session_id())))
            .collect()
    }
}
