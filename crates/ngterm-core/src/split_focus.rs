//! Ghostty's `goto_split` over a session's two panes, an ngterm extension (upstream has no such binding).
//!
//! Where it goes is Ghostty's at `LIBGHOSTTY_VT_REV`: `previous` and `next` wrap around everywhere. A direction finds
//! the pane lying that way. With none there, GTK wraps around the window (`nearestWrapped` in
//! `src/datastruct/split_tree.zig`), which with two panes always reaches the other one, while macOS does not perform
//! the action (`SplitTree.focusTarget`). Windows follows GTK, as ngterm's built-in binds do.
//!
//! The move itself is the Focus Left Pane and Focus Right Pane actions', with their conditions.

use uuid::Uuid;

use crate::Core;
use crate::app_actions::ActionOrigin;
use crate::ghostty_config::binds::SplitFocus;
use crate::keymap::BuiltinAction;
use crate::model::{SplitAxis, StatusPane};
use crate::palette_catalog::PaletteCommand;

const WRAPS: bool = !cfg!(target_os = "macos");

/// Where a pane lies in its session's split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitPlace {
    pub axis: SplitAxis,
    /// The right or bottom pane.
    pub second: bool,
}

impl SplitPlace {
    /// Whether `goto_split` finds another pane from here.
    #[must_use]
    pub fn reaches(self, focus: SplitFocus) -> bool {
        self.finds(focus, WRAPS)
    }

    fn finds(self, focus: SplitFocus, wraps: bool) -> bool {
        let toward = match focus {
            SplitFocus::Previous | SplitFocus::Next => return true,
            SplitFocus::Left => (SplitAxis::LeftRight, false),
            SplitFocus::Right => (SplitAxis::LeftRight, true),
            SplitFocus::Up => (SplitAxis::TopBottom, false),
            SplitFocus::Down => (SplitAxis::TopBottom, true),
        };
        wraps || toward == (self.axis, !self.second)
    }
}

impl Core {
    /// Where the pane carrying `token` lies in the split of `session`, while `goto_split` can leave it: the session is
    /// window `window`'s active one and the pane focus actions are enabled there.
    #[must_use]
    pub fn split_place(&self, window: Uuid, session: Uuid, token: &str) -> Option<SplitPlace> {
        let store = self.library().store(window)?;
        if store.selected_session_id() != Some(session) {
            return None;
        }
        let found = store.session(session).filter(|found| found.split.exists)?;
        let second = match found.pane_role_for_token(token)? {
            StatusPane::Left => false,
            StatusPane::Right => true,
            StatusPane::Scratch => return None,
        };
        PaletteCommand::FocusLeftPane
            .is_enabled(&self.palette_context(window))
            .then_some(SplitPlace {
                axis: found.split.axis,
                second,
            })
    }

    /// Runs `goto_split` from the pane carrying `token` of `session` in window `window`. Whether there was a pane to
    /// go to; commit afterwards when there was.
    pub fn goto_split(&mut self, window: Uuid, session: Uuid, token: &str, focus: SplitFocus) -> bool {
        let Some(place) = self
            .split_place(window, session, token)
            .filter(|place| place.reaches(focus))
        else {
            return false;
        };
        let action = if place.second {
            BuiltinAction::FocusLeftPane
        } else {
            BuiltinAction::FocusRightPane
        };
        self.perform_builtin(ActionOrigin { window, quick: false }, action);
        true
    }
}

#[cfg(test)]
mod tests {
    use SplitAxis::{LeftRight, TopBottom};
    use SplitFocus::{Down, Left, Next, Previous, Right, Up};

    use super::*;

    #[test]
    fn a_direction_finds_the_pane_lying_that_way_and_previous_and_next_always_the_other() {
        for (axis, second, found) in [
            (LeftRight, false, Right),
            (LeftRight, true, Left),
            (TopBottom, false, Down),
            (TopBottom, true, Up),
        ] {
            let place = SplitPlace { axis, second };
            for focus in [Left, Right, Up, Down] {
                assert_eq!(place.finds(focus, false), focus == found, "{place:?} {focus:?}");
                assert!(place.finds(focus, true), "{place:?} {focus:?} wraps");
            }
            for focus in [Previous, Next] {
                assert!(place.finds(focus, false), "{place:?} {focus:?}");
            }
        }
    }
}
