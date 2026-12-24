//! When the keyboard layout is switched to the one Settings ▸ Key Mapping ▸ "Layout in ngterm" names, and when the
//! earlier one comes back (upstream's `InputSourceLock.swift`). The frontend feeds it the system's state (whether ngterm
//! holds the keyboard, the layouts the system can select, the one selected) and performs the selection it
//! returns; the lock holds the layout that was selected when it engaged, so it can put it back.
//!
//! Layout ids are the platform's own: a Text Input Source id on macOS, the XKB layout name on Linux, a KLID on Windows.
//! The baseline lives in memory only: a crash leaves the current layout selected, and a baseline persisted for the next
//! launch would overwrite a choice made elsewhere since.

use std::collections::HashSet;

use crate::persist::settings::InputSourceMode;

/// The lock's state: the layout to return to while it holds an override.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputSourceLock {
    baseline: Option<String>,
    /// The target selected, or refused, since ngterm got the keyboard; `Some` only together with `baseline`.
    engaged_target: Option<String>,
    mode: InputSourceMode,
}

impl InputSourceLock {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a switch away from the target while ngterm has the keyboard is undone; applies at the next
    /// [`Self::reconcile`].
    pub fn set_mode(&mut self, mode: InputSourceMode) {
        self.mode = mode;
    }

    /// The layout to return to, `Some` exactly while one is owed, also after a refused selection in switch-on-focus
    /// mode.
    #[must_use]
    pub fn baseline(&self) -> Option<&str> {
        self.baseline.as_deref()
    }

    /// The next layout to select, `None` when no change is needed. A `target` outside `enabled` releases an override
    /// held and cannot engage a new one.
    pub fn reconcile(
        &mut self,
        terminal_focused: bool,
        target: Option<&str>,
        enabled: &HashSet<String>,
        current: &str,
    ) -> Option<String> {
        let Some(target) = target.filter(|target| terminal_focused && enabled.contains(*target)) else {
            return self.release(current);
        };
        if self.mode == InputSourceMode::SwitchOnFocus && self.engaged_target.as_deref() == Some(target) {
            return None;
        }
        if self.baseline.is_none() {
            self.baseline = Some(current.to_owned());
        }
        self.engaged_target = Some(target.to_owned());
        (current != target).then(|| target.to_owned())
    }

    /// Ends the override; the layout to restore, `None` when none is held or it is already selected.
    pub fn release(&mut self, current: &str) -> Option<String> {
        self.engaged_target = None;
        let held = self.baseline.take()?;
        (held != current).then_some(held)
    }

    /// The system refused a selection: lock mode drops the override, so the next evaluation starts from the current
    /// layout; switch on focus still owes the earlier layout and keeps it.
    pub fn selection_failed(&mut self) {
        if self.mode == InputSourceMode::Lock {
            self.baseline = None;
            self.engaged_target = None;
        }
    }
}

#[cfg(test)]
mod tests {
    //! Upstream's `InputSourceLockTests`.

    use super::*;

    const US: &str = "com.apple.keylayout.US";
    const RU: &str = "com.apple.keylayout.Russian-Phonetic";
    const DE: &str = "com.apple.keylayout.German";
    const FR: &str = "com.apple.keylayout.French";

    fn enabled(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn both() -> HashSet<String> {
        enabled(&[US, RU])
    }

    fn switch_on_focus() -> InputSourceLock {
        let mut lock = InputSourceLock::new();
        lock.set_mode(InputSourceMode::SwitchOnFocus);
        lock
    }

    #[test]
    fn engaging_selects_the_target_and_remembers_the_earlier_source() {
        let mut lock = InputSourceLock::new();
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
        assert_eq!(lock.baseline(), Some(RU));
    }

    #[test]
    fn a_manual_switch_while_engaged_is_switched_back_and_the_baseline_kept() {
        let mut lock = InputSourceLock::new();
        lock.reconcile(true, Some(US), &both(), RU);
        assert_eq!(lock.reconcile(true, Some(US), &both(), US), None);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
        assert_eq!(lock.baseline(), Some(RU));
    }

    #[test]
    fn losing_terminal_focus_restores_the_earlier_source_once() {
        let mut lock = InputSourceLock::new();
        lock.reconcile(true, Some(US), &both(), RU);
        assert_eq!(lock.reconcile(false, Some(US), &both(), US).as_deref(), Some(RU));
        assert_eq!(lock.baseline(), None);
        assert_eq!(lock.reconcile(false, Some(US), &both(), RU), None);
    }

    #[test]
    fn engaging_on_the_target_itself_selects_nothing_either_way() {
        let mut lock = InputSourceLock::new();
        assert_eq!(lock.reconcile(true, Some(US), &both(), US), None);
        assert_eq!(lock.baseline(), Some(US));
        assert_eq!(lock.reconcile(false, Some(US), &both(), US), None);
    }

    #[test]
    fn turning_the_setting_off_while_engaged_restores() {
        let mut lock = InputSourceLock::new();
        lock.reconcile(true, Some(US), &both(), RU);
        assert_eq!(lock.reconcile(true, None, &both(), US).as_deref(), Some(RU));
        assert_eq!(lock.baseline(), None);
    }

    #[test]
    fn changing_the_target_while_engaged_keeps_the_original_baseline() {
        let mut lock = InputSourceLock::new();
        let three = enabled(&[US, RU, DE]);
        lock.reconcile(true, Some(US), &three, RU);
        assert_eq!(lock.reconcile(true, Some(DE), &three, US).as_deref(), Some(DE));
        assert_eq!(lock.baseline(), Some(RU));
    }

    #[test]
    fn a_target_the_system_cannot_select_engages_nothing() {
        let mut lock = InputSourceLock::new();
        assert_eq!(lock.reconcile(true, Some(DE), &both(), RU), None);
        assert_eq!(lock.baseline(), None);
    }

    #[test]
    fn a_target_disabled_while_engaged_releases_the_override() {
        let mut lock = InputSourceLock::new();
        lock.reconcile(true, Some(US), &both(), RU);
        assert_eq!(lock.reconcile(true, Some(US), &enabled(&[RU]), US).as_deref(), Some(RU));
        assert_eq!(lock.baseline(), None);
    }

    #[test]
    fn a_refused_selection_leaves_nothing_to_restore() {
        let mut lock = InputSourceLock::new();
        lock.reconcile(true, Some(US), &both(), RU);
        lock.selection_failed();
        assert_eq!(lock.release(RU), None);
    }

    #[test]
    fn switch_on_focus_leaves_a_manual_switch_alone_and_restores_the_earlier_source_on_leave() {
        let mut lock = switch_on_focus();
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
        for current in [US, RU, US] {
            assert_eq!(lock.reconcile(true, Some(US), &both(), current), None);
        }
        assert_eq!(lock.reconcile(false, Some(US), &both(), US).as_deref(), Some(RU));
        assert_eq!(lock, switch_on_focus());
    }

    #[test]
    fn switch_on_focus_selects_the_target_again_on_the_next_entry() {
        let mut lock = switch_on_focus();
        lock.reconcile(true, Some(US), &both(), RU);
        lock.reconcile(false, Some(US), &both(), US);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
    }

    #[test]
    fn switch_on_focus_entering_on_the_target_restores_it_after_a_manual_switch() {
        let mut lock = switch_on_focus();
        assert_eq!(lock.reconcile(true, Some(US), &both(), US), None);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU), None);
        assert_eq!(lock.reconcile(false, Some(US), &both(), RU).as_deref(), Some(US));
    }

    #[test]
    fn switch_on_focus_applies_a_target_change_at_once_and_keeps_the_baseline() {
        let mut lock = switch_on_focus();
        let three = enabled(&[US, RU, DE]);
        lock.reconcile(true, Some(US), &three, RU);
        assert_eq!(lock.reconcile(true, Some(DE), &three, US).as_deref(), Some(DE));
        assert_eq!(lock.baseline(), Some(RU));
        assert_eq!(lock.reconcile(true, Some(DE), &three, US), None);
    }

    #[test]
    fn changing_the_mode_while_engaged_takes_effect_on_the_next_switch() {
        let mut lock = switch_on_focus();
        lock.reconcile(true, Some(US), &both(), RU);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU), None);
        lock.set_mode(InputSourceMode::Lock);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
        lock.set_mode(InputSourceMode::SwitchOnFocus);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU), None);
        assert_eq!(lock.baseline(), Some(RU));
    }

    #[test]
    fn switch_on_focus_turned_off_while_engaged_restores() {
        let mut lock = switch_on_focus();
        lock.reconcile(true, Some(US), &both(), RU);
        assert_eq!(lock.reconcile(true, None, &both(), US).as_deref(), Some(RU));
        assert_eq!(lock, switch_on_focus());
    }

    #[test]
    fn switch_on_focus_leaves_a_manual_switch_after_a_refused_selection_and_restores_on_leave() {
        let mut lock = switch_on_focus();
        lock.reconcile(true, Some(US), &both(), RU);
        lock.selection_failed();
        assert_eq!(lock.reconcile(true, Some(US), &both(), DE), None);
        assert_eq!(lock.reconcile(false, Some(US), &both(), DE).as_deref(), Some(RU));
    }

    #[test]
    fn switch_on_focus_refused_then_off_then_the_same_target_selects_it_again() {
        let mut lock = switch_on_focus();
        lock.reconcile(true, Some(US), &both(), RU);
        lock.selection_failed();
        assert_eq!(lock.reconcile(true, None, &both(), RU), None);
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
    }

    #[test]
    fn switch_on_focus_a_refused_retarget_keeps_the_earlier_source_owed() {
        let mut lock = switch_on_focus();
        let four = enabled(&[US, RU, DE, FR]);
        lock.reconcile(true, Some(US), &four, RU);
        lock.reconcile(true, Some(DE), &four, US);
        assert_eq!(lock.reconcile(true, Some(FR), &four, DE).as_deref(), Some(FR));
        lock.selection_failed();
        assert_eq!(lock.reconcile(false, Some(FR), &four, DE).as_deref(), Some(RU));
    }

    #[test]
    fn a_refused_selection_in_lock_mode_retries_on_the_next_change() {
        let mut lock = InputSourceLock::new();
        lock.reconcile(true, Some(US), &both(), RU);
        lock.selection_failed();
        assert_eq!(lock, InputSourceLock::new());
        assert_eq!(lock.reconcile(true, Some(US), &both(), RU).as_deref(), Some(US));
    }
}
