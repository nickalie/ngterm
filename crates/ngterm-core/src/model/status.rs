//! The agent-status glyph's vocabulary around [`AgentStatus`](super::AgentStatus) and the store's control-channel
//! status writes (upstream's `AgentStatus.swift` and `AppStore+Status.swift`, plus the sound names of the app's
//! `StatusSoundPlayer.swift` and the color check of `WatermarkConfig.isValidColorHex`).

use ngterm_proto::PickItem;
use uuid::Uuid;

use super::pane::StatusPane;
use super::session::{AgentIndicator, AgentStatus, Session};
use super::store::AppStore;
use crate::interrupt;
use crate::remote::frames::{Body, PresentationPane};
use crate::remote::status_clear::{PresentationClearReason, PresentationSeen, PresentationStatusClear};

/// The silhouette a status glyph draws, per status in the settings or per call with `session.status --shape`;
/// `circle` is what an unset one draws (upstream's `StatusShape`). The wire name is the public name the CLI, the
/// settings and `tree` carry, so it never changes once released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusShape {
    Circle,
    Square,
    Triangle,
    TriangleDown,
    Play,
    Diamond,
    Capsule,
    Seal,
    Star,
    Bolt,
    Bell,
    /// A check, drawn as a heavy stroke rather than a filled area ([`Self::is_stroke`]).
    Checkmark,
}

impl StatusShape {
    /// Every shape, in upstream's declaration order (the order of the accepted-names lists and the Settings picker).
    pub const ALL: [Self; 12] = [
        Self::Circle,
        Self::Square,
        Self::Triangle,
        Self::TriangleDown,
        Self::Play,
        Self::Diamond,
        Self::Capsule,
        Self::Seal,
        Self::Star,
        Self::Bolt,
        Self::Bell,
        Self::Checkmark,
    ];

    /// The shapes a viewer that does not list `status.shapes` decodes (upstream's `StatusShape.original`): v0.40.0's
    /// set, which such a viewer parses strictly, so the origin clears any other shape before it reaches one.
    pub const ORIGINAL: [Self; 6] = [
        Self::Circle,
        Self::Square,
        Self::Triangle,
        Self::Diamond,
        Self::Capsule,
        Self::Star,
    ];

    /// The shapes a viewer that lists `status.shapes` but not `status.checkmark` decodes (upstream's
    /// `StatusShape.expanded`): every shape but [`Self::Checkmark`], which came after `status.shapes` shipped.
    pub const EXPANDED: [Self; 11] = [
        Self::Circle,
        Self::Square,
        Self::Triangle,
        Self::TriangleDown,
        Self::Play,
        Self::Diamond,
        Self::Capsule,
        Self::Seal,
        Self::Star,
        Self::Bolt,
        Self::Bell,
    ];

    /// The wire, settings and read-back spelling.
    #[must_use]
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Circle => "circle",
            Self::Square => "square",
            Self::Triangle => "triangle",
            Self::TriangleDown => "triangle-down",
            Self::Play => "play",
            Self::Diamond => "diamond",
            Self::Capsule => "capsule",
            Self::Seal => "seal",
            Self::Star => "star",
            Self::Bolt => "bolt",
            Self::Bell => "bell",
            Self::Checkmark => "checkmark",
        }
    }

    /// The Settings picker's label for the shape (upstream's `displayName`): `Down Triangle` for `triangle-down`, the
    /// capitalized wire name otherwise.
    #[must_use]
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Circle => "Circle",
            Self::Square => "Square",
            Self::Triangle => "Triangle",
            Self::TriangleDown => "Down Triangle",
            Self::Play => "Play",
            Self::Diamond => "Diamond",
            Self::Capsule => "Capsule",
            Self::Seal => "Seal",
            Self::Star => "Star",
            Self::Bolt => "Bolt",
            Self::Bell => "Bell",
            Self::Checkmark => "Checkmark",
        }
    }

    /// Whether a viewer that predates `status.shapes` decodes the shape ([`Self::ORIGINAL`]).
    #[must_use]
    pub fn is_original(self) -> bool {
        Self::ORIGINAL.contains(&self)
    }

    /// Whether the glyph is a line and not a filled area (upstream's `isStroke`): SF Symbols has no filled checkmark, and
    /// at regular weight its stroke paints about a third of the lightest filled shape, so every renderer draws it
    /// heavy.
    #[must_use]
    pub fn is_stroke(self) -> bool {
        self == Self::Checkmark
    }

    /// Parses the wire spelling; `None` for anything else.
    #[must_use]
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shape| shape.wire_name() == name)
    }

    /// The accepted names pipe-joined, as the control server's rejection names them (upstream's `validNamesList`).
    #[must_use]
    pub fn valid_names_list() -> String {
        Self::ALL.map(Self::wire_name).join("|")
    }
}

/// The key that clears a status glyph or an unseen badge (upstream `StatusReset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum StatusReset {
    /// Any key.
    #[default]
    FirstKey,
    /// A submit (Return) only.
    Enter,
    /// None.
    Never,
}

impl StatusReset {
    /// If this key clears the unseen badge under the selected mode.
    #[must_use]
    pub fn clears_badge(self, keystroke: StatusKeystroke) -> bool {
        match self {
            Self::FirstKey => true,
            Self::Enter => keystroke == StatusKeystroke::Submit,
            Self::Never => false,
        }
    }

    /// The settings spelling.
    #[must_use]
    pub fn raw(self) -> &'static str {
        match self {
            Self::FirstKey => "firstKey",
            Self::Enter => "enter",
            Self::Never => "never",
        }
    }

    /// Parses the settings spelling; `None` for anything else.
    #[must_use]
    pub fn from_raw(raw: &str) -> Option<Self> {
        [Self::FirstKey, Self::Enter, Self::Never]
            .into_iter()
            .find(|reset| reset.raw() == raw)
    }
}

/// What one keystroke means to a status glyph (upstream's `StatusKeystroke`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusKeystroke {
    /// Escape or a bare Ctrl-C.
    Interrupt,
    /// Return with no modifier, or injected text carrying a newline.
    Submit,
    /// Plain typing.
    Other,
}

/// The outcome of a control-channel status write (upstream's `StatusWriteResult`, less its retired `refused`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusWriteResult {
    /// An accepted pane report, even when another pane's status keeps the row unchanged.
    Applied,
    /// An `ifIdle` write that met a non-idle row, dropped whole: no change, stamp or event.
    Skipped,
}

/// The last `active` each pane reported and has not ended (upstream's `Session.paneActivity`), so one pane's turn end
/// shows another pane's work instead of idling the row.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PaneActivity {
    left: Option<AgentIndicator>,
    right: Option<AgentIndicator>,
    scratch: Option<AgentIndicator>,
}

impl PaneActivity {
    fn slot(&mut self, pane: StatusPane) -> &mut Option<AgentIndicator> {
        match pane {
            StatusPane::Left => &mut self.left,
            StatusPane::Right => &mut self.right,
            StatusPane::Scratch => &mut self.scratch,
        }
    }

    fn get(&self, pane: StatusPane) -> Option<&AgentIndicator> {
        match pane {
            StatusPane::Left => self.left.as_ref(),
            StatusPane::Right => self.right.as_ref(),
            StatusPane::Scratch => self.scratch.as_ref(),
        }
    }

    pub(crate) fn set(&mut self, pane: StatusPane, activity: Option<AgentIndicator>) {
        *self.slot(pane) = activity;
    }

    /// Ends `pane`'s work, returning whether it had any.
    pub(crate) fn end(&mut self, pane: StatusPane) -> bool {
        self.slot(pane).take().is_some()
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn contains(&self, pane: StatusPane) -> bool {
        self.get(pane).is_some()
    }

    /// The working panes in fallback order.
    pub(crate) fn panes(&self) -> impl Iterator<Item = StatusPane> + '_ {
        StatusPane::ALL.into_iter().filter(|pane| self.contains(*pane))
    }

    /// The first working pane's report, tagged with its pane: what the row shows when the pane it showed ends.
    fn first(&self) -> Option<AgentIndicator> {
        let pane = self.panes().next()?;
        self.get(pane).map(|activity| AgentIndicator {
            status_pane: Some(pane),
            ..activity.clone()
        })
    }

    /// The split's work moves to the primary slot, and the primary's goes with it into the split's on a swap.
    pub(crate) fn swap_split(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
    }

    /// The survivor's work moves left on a promotion; the exited primary's ends.
    pub(crate) fn promote_split(&mut self) {
        self.left = self.right.take();
    }
}

/// The standard sound names `session.status --sound` accepts besides `default` and `beep`, in the order the
/// `unknown sound` error lists them (upstream's `StatusSoundPlayer.standardNames`).
pub const STANDARD_SOUND_NAMES: [&str; 14] = [
    "Basso",
    "Blow",
    "Bottle",
    "Frog",
    "Funk",
    "Hero",
    "Morse",
    "Ping",
    "Pop",
    "Purr",
    "Sosumi",
    "Submarine",
    "Tink",
    "Glass",
];

/// Whether `name` is a status sound the app knows: `default` or `beep` (the alert sound) or a standard name.
#[must_use]
pub fn is_known_sound(name: &str) -> bool {
    name == "default" || name == "beep" || STANDARD_SOUND_NAMES.contains(&name)
}

/// Whether `hex` is a six-digit hex color, the leading `#` optional (upstream's `WatermarkConfig.isValidColorHex`).
#[must_use]
pub fn is_valid_color_hex(hex: &str) -> bool {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl AgentIndicator {
    /// The glyph a picker row draws for `item` (upstream's `ControlPickItem.indicator`): an absent, unknown or `idle`
    /// status is the default (no glyph), and an unknown shape falls back to the configured one. App-built items skip
    /// `pick.open`'s check, so whatever cannot render is dropped rather than refused.
    #[must_use]
    pub fn of_pick_item(item: &PickItem) -> Self {
        match item.status.as_deref().and_then(AgentStatus::from_wire) {
            None | Some(AgentStatus::Idle) => Self::default(),
            Some(status) => Self {
                status,
                color: item.status_color.clone(),
                shape: item.status_shape.as_deref().and_then(StatusShape::from_wire),
                ..Self::default()
            },
        }
    }
}

impl AppStore {
    /// Applies a control-channel `session.status` write (upstream's `applyControlStatus`). The writing pane's work is
    /// recorded first, then the row shows what the panes say together: a block holds against another pane's writes
    /// (`idle` too, which the bundled hooks emit unprompted from their own pane), and a pane's completed or idle shows
    /// another pane's retained `active` while one still works. On an attached row a local pane's end leaves the
    /// origin's `active` shown. Every write but an `if_idle` skip is accepted, so the caller plays its sound. Panes
    /// compare after [`AgentIndicator::normalized_pane`], an untagged write counting as the main pane.
    pub fn apply_control_status(&mut self, indicator: AgentIndicator, id: Uuid, if_idle: bool) -> StatusWriteResult {
        let Some(session) = self.session_mut(id) else {
            return StatusWriteResult::Applied;
        };
        let shown = &session.agent_indicator;
        if if_idle && shown.status != AgentStatus::Idle {
            return StatusWriteResult::Skipped;
        }
        let has_split = session.split.exists;
        let writer = indicator.normalized_pane(has_split).unwrap_or(StatusPane::Left);
        let ending = matches!(indicator.status, AgentStatus::Completed | AgentStatus::Idle);
        let bridged = session.remote_presentation().is_some_and(|state| state.status_bridged);
        let origin_works = ending && shown.status == AgentStatus::Active && bridged;
        let holds = (shown.status == AgentStatus::Blocked && indicator.status != AgentStatus::Blocked) || origin_works;
        let other_owner = shown.normalized_pane(has_split).unwrap_or(StatusPane::Left) != writer;
        let working = indicator.status == AgentStatus::Active;
        session.pane_activity.set(writer, working.then(|| indicator.clone()));
        if holds && other_owner {
            session.note_mirrored_activity(working, writer);
            return StatusWriteResult::Applied;
        }
        let shown = if ending {
            session.pane_activity.first().unwrap_or(indicator)
        } else {
            indicator
        };
        self.set_agent_indicator(shown, id);
        StatusWriteResult::Applied
    }

    /// The row menu's Mark for Attention (upstream's `markForAttention`): each idle session in `ids` gets a plain
    /// `completed` so it rejoins the attention list until the usual keystroke, Clear Status or hook write clears it.
    /// No auto-reset, or merely visiting the session would undo the mark; untagged, so it reads as the main pane's
    /// and only typing there clears it. A non-idle session is skipped so a live `active` or `blocked` is never
    /// overwritten, and an unknown id is ignored. Returns how many sessions it marked.
    pub fn mark_for_attention(&mut self, ids: &[Uuid]) -> usize {
        let mut marked = 0;
        for &id in ids {
            if self
                .session(id)
                .is_some_and(|session| session.agent_indicator.status == AgentStatus::Idle)
            {
                let indicator = AgentIndicator {
                    status: AgentStatus::Completed,
                    ..AgentIndicator::default()
                };
                self.set_agent_indicator(indicator, id);
                marked += 1;
            }
        }
        marked
    }

    /// A keystroke in `pane` of session `id` (upstream's `wireStatusClear` closure): nothing on an attached row whose
    /// status stands for a pane this machine has no counterpart for, else [`AppStore::clear_status_by`]. Returns
    /// whether the status or a pane's work changed.
    pub fn clear_status_on_input(
        &mut self,
        id: Uuid,
        pane: StatusPane,
        keystroke: StatusKeystroke,
        reset: StatusReset,
    ) -> bool {
        let allowed = self.session(id).is_some_and(|session| {
            session
                .remote_presentation()
                .is_none_or(super::RemotePresentationState::allows_keystroke_status_clear)
        });
        allowed && self.clear_status_by(id, pane, keystroke, reset)
    }

    /// Applies typing in `pane` (upstream's `clearStatus(by:)`). An interrupt ends that pane's work whether or not the
    /// row shows it, or a cancelled turn would come back when the shown pane finishes. The shown status clears when
    /// `pane` owns it and `reset` allows, leaving what the other panes still run. Whether anything changed.
    fn clear_status_by(&mut self, id: Uuid, pane: StatusPane, keystroke: StatusKeystroke, reset: StatusReset) -> bool {
        let dropped = keystroke == StatusKeystroke::Interrupt
            && self
                .session_mut(id)
                .is_some_and(|session| session.pane_activity.end(pane));
        let cleared = self
            .session(id)
            .is_some_and(|session| session.agent_indicator.cleared_by(pane, keystroke, reset));
        if cleared {
            self.show_remaining_activity(id);
        }
        cleared || dropped
    }

    /// Ends what `pane` of session `id` reported when it goes away (upstream's `clearPaneStatus`): its work, and the
    /// shown status when it owns that, leaving what the other panes still run. Without it a pane-tagged block would
    /// outlive the only surface that could keystroke-clear it. An untagged status is the main pane's.
    pub(crate) fn clear_pane_status(&mut self, id: Uuid, pane: StatusPane) {
        let owned = self.session_mut(id).is_some_and(|session| {
            session.pane_activity.end(pane);
            let indicator = &session.agent_indicator;
            indicator.status != AgentStatus::Idle && indicator.status_pane.unwrap_or(StatusPane::Left) == pane
        });
        if owned {
            self.show_remaining_activity(id);
        }
    }

    /// Shows the first pane still working, or idle when none is (upstream's `showRemainingActivity`).
    pub(crate) fn show_remaining_activity(&mut self, id: Uuid) {
        let remaining = self
            .session(id)
            .and_then(|session| session.pane_activity.first())
            .unwrap_or_default();
        self.set_agent_indicator(remaining, id);
    }

    /// Ends a session's status by hand or by selection (upstream's `clearStatus`). By hand ends every pane's work; a
    /// selection ends only the shown pane's, so another pane still working stays on the row. An attached row also asks
    /// its origin, whose answer is the same, so the glyph does not come back with the next snapshot.
    pub fn clear_status(&mut self, id: Uuid, reason: PresentationClearReason) {
        if self
            .session(id)
            .and_then(Session::remote_presentation)
            .is_some_and(|state| state.status_bridged)
        {
            let clear = PresentationStatusClear {
                reason: Some(reason),
                pane: None,
            };
            self.queue_origin_frame(id, Body::StatusClear(clear));
        }
        self.end_status(id, reason);
    }

    fn end_status(&mut self, id: Uuid, reason: PresentationClearReason) {
        let Some(session) = self.session_mut(id) else {
            return;
        };
        if reason == PresentationClearReason::Select {
            let shown = session.agent_indicator.status_pane.unwrap_or(StatusPane::Left);
            session.pane_activity.end(shown);
            self.show_remaining_activity(id);
        } else {
            self.set_agent_indicator(AgentIndicator::default(), id);
        }
    }

    /// The origin's side of `status.clear` (upstream's `applyPresenterClear`): a keystroke applies in its pane under
    /// this origin's `reset` ([`AppStore::clear_status_by`]), a selection ends an auto-reset status, a manual clear
    /// always clears. A clear naming no pane of the session, or a reason this build does not know, changes nothing.
    pub fn apply_presenter_clear(&mut self, clear: PresentationStatusClear, id: Uuid, reset: StatusReset) {
        let Some(session) = self
            .session(id)
            .filter(|session| session.agent_indicator.status != AgentStatus::Idle)
        else {
            return;
        };
        match clear.reason {
            None | Some(PresentationClearReason::Viewed) => {}
            Some(PresentationClearReason::Manual) => self.end_status(id, PresentationClearReason::Manual),
            Some(PresentationClearReason::Select) => {
                if session.agent_indicator.auto_reset {
                    self.end_status(id, PresentationClearReason::Select);
                }
            }
            Some(reason) => {
                let pane = clear.pane.and_then(|pane| session.status_pane_named(pane));
                if let (Some(keystroke), Some(pane)) = (reason.keystroke(), pane) {
                    self.clear_status_by(id, pane, keystroke, reset);
                }
            }
        }
    }

    /// The origin's side of `status.seen` (upstream's `applyPresenterSeen`): a viewed session loses its badge, and
    /// typing does when this origin's `badge_reset` says it does.
    pub fn apply_presenter_seen(&mut self, seen: PresentationSeen, id: Uuid, badge_reset: StatusReset) {
        let clears = match seen.reason {
            Some(PresentationClearReason::Viewed) => true,
            Some(reason) => reason
                .keystroke()
                .is_some_and(|keystroke| badge_reset.clears_badge(keystroke)),
            None => false,
        };
        if clears {
            self.clear_unseen(id);
        }
    }

    /// Text typed into `pane` of session `id` by `session.type`: the input a blocked agent waited for has arrived, so
    /// the pane-scoped clear runs with the text classified as a submit when it carries a newline and plain typing
    /// otherwise (upstream's `injectAsUserInput`). Empty text clears nothing.
    pub fn note_typed_input(&mut self, id: Uuid, pane: StatusPane, text: &str, reset: StatusReset) {
        if !text.is_empty() {
            self.clear_status_on_input(id, pane, interrupt::classify_text(text), reset);
        }
    }
}

impl Session {
    /// This session's pane that `pane` names on the wire (upstream's `originPane(_:in:)`): the primary, the split while
    /// it exists, or the scratch; `None` for an identity of no pane here.
    fn status_pane_named(&self, pane: PresentationPane) -> Option<StatusPane> {
        match pane {
            PresentationPane::Scratch => Some(StatusPane::Scratch),
            PresentationPane::Identity(identity) if identity == self.pane_identity => Some(StatusPane::Left),
            PresentationPane::Identity(identity) if self.split.exists && self.split_pane_identity == Some(identity) => {
                Some(StatusPane::Right)
            }
            PresentationPane::Identity(_) => None,
        }
    }
}
