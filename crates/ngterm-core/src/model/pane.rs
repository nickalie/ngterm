//! A session's panes: the split layout (`isSplit`, `hasSplit`, `splitFocused`, `splitAxis`, `splitRatio` on
//! upstream's `Session`), each pane's creation command, the live terminal slots and the pane roles.
//!
//! The split commands that mutate these (`session.split`, swap, close, promotion) come with the split group; this
//! module holds the state they act on and the bounds they share.

use std::fmt;
use std::time::Instant;

use ngterm_host::{CommandLine, Surface};

use super::progress::ProgressTracker;

pub use crate::pane_env::StatusPane;

/// The physical arrangement of a session's two panes, by its wire name: the user-facing divider direction, so a
/// vertical divider makes left/right panes and a horizontal one top/bottom panes (upstream's `SplitAxis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum SplitAxis {
    /// Left and right panes (`vertical`). A fresh or legacy session starts here.
    #[default]
    LeftRight,
    /// Top and bottom panes (`horizontal`).
    TopBottom,
}

impl SplitAxis {
    /// The wire and snapshot spelling.
    #[must_use]
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::LeftRight => "vertical",
            Self::TopBottom => "horizontal",
        }
    }

    /// Parses the wire spelling; `None` for anything else.
    #[must_use]
    pub fn from_wire(name: &str) -> Option<Self> {
        match name {
            "vertical" => Some(Self::LeftRight),
            "horizontal" => Some(Self::TopBottom),
            _ => None,
        }
    }
}

/// The persisted split-divider primary-pane fraction bounds: a live capture skips values outside them and a restore
/// clamps into them, so the stored ratio is always within (upstream's `AppStore.splitRatioMin`/`splitRatioMax`).
pub const SPLIT_RATIO_MIN: f64 = 0.05;
/// See [`SPLIT_RATIO_MIN`].
pub const SPLIT_RATIO_MAX: f64 = 0.95;
/// The even split a never-moved divider renders at, and the base of a relative `session.resize` while the ratio is
/// unset.
pub const SPLIT_RATIO_DEFAULT: f64 = 0.5;

/// Clamps a primary-pane fraction into [`SPLIT_RATIO_MIN`]`..=`[`SPLIT_RATIO_MAX`] (upstream's `clampSplitRatio`).
#[must_use]
pub fn clamp_split_ratio(ratio: f64) -> f64 {
    ratio.clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX)
}

/// A session's one-level split, upstream's split fields on `Session` grouped.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SplitLayout {
    /// Whether the split is SHOWN (upstream's `isSplit`); the detail pane shows or hides the second pane.
    pub shown: bool,
    /// Whether the session HAS a split pane at all, shown or hidden (upstream's `hasSplit`). Stays set across a hide,
    /// so the sidebar and title-bar indicators persist while hidden; only closing the split clears it.
    pub exists: bool,
    /// While split, whether the second pane holds focus rather than the primary (upstream's `splitFocused`).
    /// Meaningless without a split.
    pub focused: bool,
    /// The panes' arrangement; changing it while both panes exist transposes them without replacing either terminal.
    pub axis: SplitAxis,
    /// The divider's primary-pane fraction, within the split ratio bounds; `None` is even.
    pub ratio: Option<f64>,
}

/// What a pane runs instead of the login shell, set by `session.new --command` (upstream's `initialCommand` and
/// `commandWait`, and their `split` twins).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaneLaunch {
    /// Transient nonce for the exact capability-gated attach command; never persisted as launch metadata.
    pub attach_bridge: Option<String>,
    /// The command line the pane's process runs; the pane closes when it exits. Persisted, so a restored command
    /// session re-runs it in `rerun` launch mode.
    pub command: Option<String>,
    /// Whether the pane HOLDS after the command exits (libghostty's "press any key to close" prompt) instead of
    /// closing. Meaningful only with `command`.
    pub wait: bool,
    /// The program `command` starts, word by word, when the pane is a Duplicate as Companion copy: a launch quotes it
    /// for the shell that runs it ([`crate::restore::spawn_plan`]), so the copy survives a change of restore mode or
    /// login shell. `command` holds it as `/bin/sh -c` (`cmd.exe` on Windows) reads it. A user's `--command` line has
    /// none. Persisted alongside `command`.
    pub argv: Option<Vec<String>>,
}

impl PaneLaunch {
    /// Whether the pane holds after its command exits: a hold set without a command means nothing, which is what
    /// the `commandWait` read-back reports.
    #[must_use]
    pub fn holds(&self) -> bool {
        self.command.is_some() && self.wait
    }
}

/// A pane's restore state across an app restart (upstream's `restoreCommand`, `foregroundCommand` and their
/// `pending` twins on `Session`, one set per pane).
///
/// The persisted fields round-trip through the snapshot; the pending ones are what an app-bootstrap restore armed
/// for the surface factory to consume, never serialized, so no save before the surfaces spawn can write a consumed
/// capture back.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PaneRestore {
    /// The sticky `session.restore` override: `None` is no override, `""` a plain shell, else that shell line.
    pub command: Option<String>,
    /// The pane's last captured foreground argv: the quit's, `restore.capture`'s or a sample's.
    pub foreground: Option<Vec<String>>,
    /// The directory `foreground` ran in when a sample filled it ([`Session::record_foreground_sample`]); `None` for
    /// any other capture.
    ///
    /// [`Session::record_foreground_sample`]: super::Session::record_foreground_sample
    pub(crate) sampled_in: Option<String>,
    /// The last command line that the shell had reported when a sample found `foreground`.
    pub(crate) sampled_line: CommandLine,
    /// When the process that the sample found started.
    pub(crate) sampled_start: Option<Instant>,
    /// The override an app-bootstrap restore armed.
    pub pending_command: Option<String>,
    /// The captured argv an app-bootstrap restore armed, or what the waiting pane's live session answered since.
    pub pending_foreground: Option<Vec<String>>,
    /// The pane took what it waited with ([`Session::take_pending_foreground`]), so nothing arms it again: its terminal
    /// can still be on its way, or be replaced later.
    ///
    /// [`Session::take_pending_foreground`]: super::Session::take_pending_foreground
    pub(crate) started: bool,
    /// The user ended the agent that the creation command starts ([`AppStore::end_pane_agent`]): the next start leaves
    /// that command out.
    ///
    /// [`AppStore::end_pane_agent`]: super::AppStore::end_pane_agent
    pub agent_ended: bool,
}

impl PaneRestore {
    /// Whether the pins say the same; the captured commands can differ.
    pub(crate) fn same_pin(&self, other: &Self) -> bool {
        self.command == other.command && self.agent_ended == other.agent_ended
    }

    /// Fills the captured argv from anything but a sample.
    pub(crate) fn set_foreground(&mut self, argv: Option<Vec<String>>) {
        self.foreground = argv;
        self.sampled_in = None;
    }

    /// Drops the armed one-shot capture, keeping the sticky override armed.
    pub fn disarm_foreground(&mut self) {
        self.pending_foreground = None;
    }
}

/// A live terminal slot of a session: empty until the frontend creates the pane's surface, freed exactly once. The
/// terminal's progress report lives with it, and goes when the terminal leaves the slot.
#[derive(Default)]
pub struct SurfaceSlot {
    surface: Option<Box<dyn Surface>>,
    progress: ProgressTracker,
    exit_held: bool,
    replacing: bool,
}

impl SurfaceSlot {
    /// Whether the slot holds a surface.
    #[must_use]
    pub fn is_present(&self) -> bool {
        self.surface.is_some()
    }

    /// The surface, when present.
    #[must_use]
    pub fn get(&self) -> Option<&dyn Surface> {
        self.surface.as_deref()
    }

    /// The surface for mutation, when present.
    pub fn get_mut(&mut self) -> Option<&mut (dyn Surface + 'static)> {
        self.surface.as_deref_mut()
    }

    /// Puts `surface` in the slot, returning the one it held so the caller decides its fate. A report made before the
    /// slot had a terminal, or since its replacement was asked for, is the new terminal's.
    pub fn replace(&mut self, surface: Box<dyn Surface>) -> Option<Box<dyn Surface>> {
        if self.surface.is_some() && !self.replacing {
            self.progress.clear();
        }
        self.exit_held = false;
        self.replacing = false;
        self.surface.replace(surface)
    }

    /// Empties the slot without freeing the surface, for a move into another slot.
    pub fn take(&mut self) -> Option<Box<dyn Surface>> {
        self.progress.clear();
        self.exit_held = false;
        self.replacing = false;
        self.surface.take()
    }

    /// Frees the surface the slot holds, if any, and empties the slot.
    pub fn teardown(&mut self) {
        if let Some(surface) = self.take() {
            surface.teardown();
        }
    }

    /// The progress report of the terminal the slot holds.
    #[must_use]
    pub fn progress(&self) -> &ProgressTracker {
        &self.progress
    }

    pub(crate) fn progress_mut(&mut self) -> &mut ProgressTracker {
        &mut self.progress
    }

    /// The program ended and its terminal stays on screen, until another terminal takes the slot.
    pub(crate) fn hold_exit(&mut self) {
        self.exit_held = self.surface.is_some();
    }

    /// Whether the slot shows a program that ended, with no replacement on its way.
    #[must_use]
    pub fn holds_exit(&self) -> bool {
        self.exit_held && !self.replacing
    }

    /// The frontend was asked for a terminal to replace the one here (`true`), or could not make it (`false`).
    pub(crate) fn set_replacing(&mut self, replacing: bool) {
        self.replacing = replacing && self.surface.is_some();
    }

    pub(crate) fn is_replacing(&self) -> bool {
        self.replacing
    }
}

impl fmt::Debug for SurfaceSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.get() {
            Some(surface) => f
                .debug_struct("SurfaceSlot")
                .field("pane_token", &surface.pane_token())
                .field("realized", &surface.is_realized())
                .finish(),
            None => f.write_str("SurfaceSlot(empty)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use ngterm_host::fakes::FakeSurface;

    use super::*;

    #[test]
    fn split_axis_round_trips_its_wire_names() {
        for axis in [SplitAxis::LeftRight, SplitAxis::TopBottom] {
            assert_eq!(SplitAxis::from_wire(axis.wire_name()), Some(axis));
        }
        assert_eq!(SplitAxis::from_wire("leftRight"), None);
        assert_eq!(SplitAxis::default(), SplitAxis::LeftRight);
    }

    #[test]
    fn split_ratio_clamps_to_the_persisted_bounds() {
        assert!((clamp_split_ratio(0.0) - SPLIT_RATIO_MIN).abs() < f64::EPSILON);
        assert!((clamp_split_ratio(1.0) - SPLIT_RATIO_MAX).abs() < f64::EPSILON);
        assert!((clamp_split_ratio(0.3) - 0.3).abs() < f64::EPSILON);
    }

    #[test]
    fn a_hold_needs_a_command() {
        let mut launch = PaneLaunch {
            attach_bridge: None,
            command: None,
            wait: true,
            argv: None,
        };
        assert!(!launch.holds());
        launch.command = Some("htop".to_owned());
        assert!(launch.holds());
    }

    #[test]
    fn a_slot_tears_its_surface_down_once() {
        let surface = FakeSurface::new("pane");
        let probe = surface.probe();
        let mut slot = SurfaceSlot::default();
        assert!(!slot.is_present());
        assert!(slot.replace(Box::new(surface)).is_none());
        assert!(slot.is_present());
        assert_eq!(slot.get().map(Surface::pane_token), Some("pane"));
        slot.teardown();
        slot.teardown();
        assert!(!slot.is_present());
        assert_eq!(probe.teardowns(), 1);
    }

    #[test]
    fn replacing_and_moving_a_surface_leaves_teardown_to_its_owner() {
        let first = FakeSurface::new("first");
        let first_probe = first.probe();
        let second = FakeSurface::new("second");
        let second_probe = second.probe();
        let mut slot = SurfaceSlot::default();
        assert_eq!(format!("{slot:?}"), "SurfaceSlot(empty)");
        slot.replace(Box::new(first));
        let previous = slot.replace(Box::new(second)).unwrap();
        assert_eq!(previous.pane_token(), "first");
        assert_eq!(first_probe.teardowns(), 0);
        assert!(format!("{slot:?}").contains("second"));
        let moved = slot.take().unwrap();
        assert!(!slot.is_present());
        slot.teardown();
        assert_eq!(second_probe.teardowns(), 0);
        previous.teardown();
        moved.teardown();
        assert_eq!(first_probe.teardowns(), 1);
        assert_eq!(second_probe.teardowns(), 1);
    }
}
