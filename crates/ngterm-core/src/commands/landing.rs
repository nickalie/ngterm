//! Commands whose answer promises a saved state: each waits for the disk in steps of the main loop, so a slow or dead
//! disk holds neither the windows nor a quit. A quit ends the wait with no answer, and the caller sees its connection
//! close.

use std::time::Duration;

use ngterm_proto::Response;

use crate::Core;
use crate::dispatch::Dispatched;
use crate::persist::writer::Landing;

const FIRST_PAUSE: Duration = Duration::from_millis(2);
const LONGEST_PAUSE: Duration = Duration::from_millis(50);

type Refused = Box<dyn FnOnce(&Core) -> Response + Send>;

/// Gives `answer` when all of `saves` are on the disk, and `refused` when the disk refused one; at once for `None`, a
/// save that was not taken.
pub(crate) fn after_landing(
    core: &mut Core,
    saves: Option<Vec<Landing>>,
    answer: Response,
    refused: impl FnOnce(&Core) -> Response + Send + 'static,
) -> Dispatched {
    match saves {
        Some(saves) => look(core, saves, FIRST_PAUSE, answer, Box::new(refused)),
        None => Dispatched::Done(refused(core)),
    }
}

fn look(core: &mut Core, saves: Vec<Landing>, after: Duration, answer: Response, refused: Refused) -> Dispatched {
    match landed(&saves) {
        Some(true) => Dispatched::Done(answer),
        Some(false) => {
            core.mark_late_failures();
            Dispatched::Done(refused(core))
        }
        None => {
            if after != FIRST_PAUSE {
                core.live.listings.wait_on();
            }
            let next = (after * 2).min(LONGEST_PAUSE);
            let resume = Box::new(move |core: &mut Core| look(core, saves, next, answer, refused));
            Dispatched::Pending { after, resume }
        }
    }
}

/// Whether all of `saves` landed; `None` while the disk works on one.
fn landed(saves: &[Landing]) -> Option<bool> {
    let ended: Option<Vec<bool>> = saves.iter().map(Landing::landed).collect();
    Some(ended?.into_iter().all(|landed| landed))
}

struct Change<T> {
    before: T,
    written: T,
    saves: Vec<Landing>,
}

/// The changes of one value that wait for the disk, the oldest first. A refused change goes back to the value that the
/// disk has, which can be older than the one that the change found.
pub(crate) struct Unlanded<T>(Vec<Change<T>>);

impl<T> Default for Unlanded<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Unlanded<T> {
    pub(crate) fn push(&mut self, before: T, written: T, saves: Vec<Landing>) {
        self.0.push(Change { before, written, saves });
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Forgets the changes that landed and the ones that they replaced. When the disk refused the newest change, gives
    /// what it wrote and the value to put back. A value that came in another way, which no change here wrote as `same`
    /// tells, is not passed over.
    pub(crate) fn settle(&mut self, same: impl Fn(&T, &T) -> bool) -> Option<(T, T)> {
        let newest_landed = self.0.iter().rposition(|change| landed(&change.saves) == Some(true));
        self.0.drain(..newest_landed.map_or(0, |index| index + 1));
        if landed(&self.0.last()?.saves) != Some(false) {
            return None;
        }
        let mut refused = std::mem::take(&mut self.0).into_iter().rev();
        let Change {
            mut before, written, ..
        } = refused.next()?;
        for older in refused {
            if !same(&older.written, &before) {
                break;
            }
            before = older.before;
        }
        Some((written, before))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The changes as (before, written, whether it landed), and what is put back.
    fn settled(changes: &[(u8, u8, Option<bool>)]) -> (Option<(u8, u8)>, usize) {
        let mut unlanded = Unlanded::default();
        for (before, written, landed) in changes {
            let save = landed.map_or_else(Landing::default, Landing::ended);
            unlanded.push(*before, *written, vec![save]);
        }
        (unlanded.settle(|a, b| a == b), unlanded.0.len())
    }

    #[test]
    fn a_refused_change_goes_back_to_the_value_on_the_disk() {
        let (no, yes) = (Some(false), Some(true));
        assert_eq!(settled(&[(0, 1, no)]), (Some((1, 0)), 0));
        assert_eq!(settled(&[(0, 1, no), (1, 2, no)]), (Some((2, 0)), 0));
        assert_eq!(settled(&[(0, 1, yes), (1, 2, no)]), (Some((2, 1)), 0));
        assert_eq!(settled(&[(0, 1, no), (1, 2, yes)]), (None, 0));
        assert_eq!(settled(&[(0, 1, no), (1, 2, None)]), (None, 2));
        // 7 came in another way
        assert_eq!(settled(&[(0, 1, no), (7, 2, no)]), (Some((2, 7)), 0));
    }
}
