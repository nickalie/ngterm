//! The marks of the panes that the phone shows ([`crate::questions`]), on the machines that hold questions. A chat is
//! open only over a shown pane, so the pane's mark covers it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ngterm_core::pane_env::uuid_string;
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use super::{State, catalogs, window_feeds};
use crate::api::MobileEvent;
use crate::pane::PaneRef;
use crate::questions::{self, CLEAR_LIMIT, DEADLINE, RENEWAL, RETRY};
use crate::sessions;
use crate::transport::{Connection, Transport};

pub(super) struct Marks<C> {
    shown: HashMap<PaneRef, Mark<C>>,
    clears: Vec<JoinHandle<()>>,
    /// A suspend runs: the tick marks no pane again before the connections close.
    paused: bool,
}

impl<C> Default for Marks<C> {
    fn default() -> Self {
        Self {
            shown: HashMap::new(),
            clears: Vec::new(),
            paused: false,
        }
    }
}

struct Mark<C> {
    viewer: String,
    connection: Rc<C>,
    renewal: AbortHandle,
}

impl<C> Drop for Mark<C> {
    fn drop(&mut self) {
        self.renewal.abort();
    }
}

/// Marks the panes shown now, and clears the marks of the others.
pub(super) fn sync<T: Transport>(state: &Rc<State<T>>) {
    if state.marks.borrow().paused {
        return;
    }
    let connections = state.connections.borrow();
    let wanted: HashSet<PaneRef> = state
        .panes
        .borrow()
        .references()
        .filter(|pane| connections.contains_key(&pane.machine_id) && holds_questions(state, &pane.machine_id))
        .cloned()
        .collect();
    let mut marks = state.marks.borrow_mut();
    let gone: Vec<PaneRef> = marks
        .shown
        .iter()
        .filter(|(pane, mark)| {
            let current = connections.get(&pane.machine_id);
            !wanted.contains(*pane) || current.is_none_or(|link| !Rc::ptr_eq(&link.connection, &mark.connection))
        })
        .map(|(pane, _)| pane.clone())
        .collect();
    for pane in gone {
        clear(&mut marks, &pane);
    }
    for pane in wanted {
        let Some(link) = connections
            .get(&pane.machine_id)
            .filter(|_| !marks.shown.contains_key(&pane))
        else {
            continue;
        };
        let viewer = uuid_string(Uuid::new_v4());
        let connection = Rc::clone(&link.connection);
        let renewal = renew(
            Rc::downgrade(state),
            Rc::clone(&connection),
            pane.clone(),
            viewer.clone(),
        );
        let mark = Mark {
            viewer,
            connection,
            renewal: tokio::task::spawn_local(renewal).abort_handle(),
        };
        marks.shown.insert(pane, mark);
    }
}

fn holds_questions<T: Transport>(state: &State<T>, machine_id: &str) -> bool {
    catalogs::holds_questions(state, machine_id) || window_feeds::holds_questions(state, machine_id)
}

fn clear<C: Connection>(marks: &mut Marks<C>, pane: &PaneRef) {
    let Some(mark) = marks.shown.remove(pane) else { return };
    mark.renewal.abort();
    let line = questions::presence_line(mark.connection.origin_form(), &pane.pane_id, &mark.viewer, true);
    let connection = Rc::clone(&mark.connection);
    marks.clears.retain(|clear| !clear.is_finished());
    marks.clears.push(tokio::task::spawn_local(async move {
        // a clear that never arrives lapses there
        let _ = sessions::run(&*connection, &line, DEADLINE).await;
    }));
}

/// Clears every mark, and waits a short time for the machines to take it: the connections close next, and then
/// [`suspended`] is due.
pub(super) async fn suspend<T: Transport>(state: &State<T>) {
    let clears = {
        let mut marks = state.marks.borrow_mut();
        marks.paused = true;
        let shown: Vec<PaneRef> = marks.shown.keys().cloned().collect();
        for pane in shown {
            clear(&mut marks, &pane);
        }
        std::mem::take(&mut marks.clears)
    };
    let all = async {
        for clear in clears {
            let _ = clear.await;
        }
    };
    let _ = tokio::time::timeout(CLEAR_LIMIT, all).await;
}

/// The connections are closed.
pub(super) fn suspended<T: Transport>(state: &State<T>) {
    state.marks.borrow_mut().paused = false;
}

async fn renew<T: Transport>(
    state: std::rc::Weak<State<T>>,
    connection: Rc<T::Connection>,
    pane: PaneRef,
    viewer: String,
) {
    let mut reported = None;
    loop {
        let line = questions::presence_line(connection.origin_form(), &pane.pane_id, &viewer, false);
        let kept = sessions::run(&*connection, &line, DEADLINE)
            .await
            .is_ok_and(|result| questions::kept(&result));
        if reported != Some(kept) {
            reported = Some(kept);
            let Some(state) = state.upgrade() else { return };
            state.emit(MobileEvent::QuestionPresence {
                pane: pane.clone(),
                kept,
            });
        }
        tokio::time::sleep(if kept { RENEWAL } else { RETRY }).await;
    }
}
