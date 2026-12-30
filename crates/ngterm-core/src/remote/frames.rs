//! The presentation stream's frames (upstream's `PresentationFrames.swift` and `PresentationLayout.swift`): one JSON
//! object per line, `{"kind", "gen", "rev", <payload>}`, carried between an origin session and the viewers attached to
//! it.
//!
//! `gen` is the connection generation and `rev` a revision monotonic within it, so a receiver drops whatever is left
//! over from an earlier connection. A kind this build does not speak decodes to [`Body::Unknown`], keeping its place
//! in the order, so a newer peer does not break the stream.

use std::collections::BTreeMap;
use std::fmt;

use base64::Engine as _;
use ngterm_proto::{AskButton, AskChoice};
use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use uuid::Uuid;

pub use super::device::PresentationLeadDevices;
pub use super::pick::{PresentationPick, PresentationPickAnswer, PresentationPickRef};
pub use super::presentation_link::{PresentationLinkClick, PresentationLinkRefusal, PresentationLinkSnapshot};
use crate::html::HtmlLoadState;
use crate::html::text_page::{self, TextChanges, TextFiles, TextLog, TextLogReport};
use crate::hud::{HudPosition, HudSpec, HudSpinner};
use crate::model::{
    AgentStatus, AskAlignment, AskChoiceForm, AskForm, AskInputForm, AskInputMode, AskStyle, PendingAsk,
    StatusKeystroke, StatusShape,
};
use crate::pane_env::uuid_string;

/// The presentation protocol version this build speaks.
pub const VERSION: i64 = 1;
/// A HUD body is the largest legitimate frame; this leaves it room and still bounds a hostile line.
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
/// Frames a subscriber may have queued before it counts as stalled.
pub const MAX_PENDING_FRAMES: usize = 256;

/// A UUID as Foundation reads one: the hyphenated form, either case.
#[must_use]
pub fn parse_uuid(raw: &str) -> Option<Uuid> {
    (raw.len() == 36).then(|| Uuid::parse_str(raw).ok()).flatten()
}

/// A UUID as Foundation encodes one: hyphenated, upper case.
fn serialize_uuid<S: Serializer>(id: &Uuid, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&uuid_string(*id))
}

/// A pane of the origin session on the wire (upstream's `PresentationPane`). A main or split pane travels as its stable
/// identity, never as a left/right role, so a swap or promotion on either side cannot misroute it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresentationPane {
    Identity(Uuid),
    Scratch,
}

const SCRATCH: &str = "scratch";

impl Serialize for PresentationPane {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Identity(id) => serializer.serialize_str(&uuid_string(*id)),
            Self::Scratch => serializer.serialize_str(SCRATCH),
        }
    }
}

impl<'de> Deserialize<'de> for PresentationPane {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        if raw == SCRATCH {
            return Ok(Self::Scratch);
        }
        parse_uuid(&raw)
            .map(Self::Identity)
            .ok_or_else(|| de::Error::custom("pane is neither scratch nor a uuid"))
    }
}

/// What a viewer asks to be: a mirror beside the origin, or the session's sole presenter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresentationMode {
    Mirror,
    Presenter,
}

/// Opens a stream in both directions and carries what each side can speak.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationHello {
    pub version: i64,
    pub kinds: Vec<String>,
    pub mode: PresentationMode,
    /// What the viewer runs on ([`super::device::PresentationDevice`]), for display only; `None` from a desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// Serde for a status by its wire spelling.
pub(crate) mod status_wire {
    use super::{AgentStatus, Deserialize, Deserializer, Serializer, de};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` hands the field by reference"
    )]
    pub(crate) fn serialize<S: Serializer>(status: &AgentStatus, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(status.wire_name())
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AgentStatus, D::Error> {
        let raw = String::deserialize(deserializer)?;
        AgentStatus::from_wire(&raw).ok_or_else(|| de::Error::custom(format!("unknown status: {raw}")))
    }
}

/// Serde for an optional shape by its wire spelling.
mod shape_wire {
    use super::{Deserialize, Deserializer, Serializer, StatusShape, de};

    #[expect(
        clippy::ref_option,
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` hands the field by reference"
    )]
    pub(super) fn serialize<S: Serializer>(shape: &Option<StatusShape>, serializer: S) -> Result<S::Ok, S::Error> {
        match shape {
            Some(shape) => serializer.serialize_some(shape.wire_name()),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<StatusShape>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|raw| StatusShape::from_wire(&raw).ok_or_else(|| de::Error::custom(format!("unknown shape: {raw}"))))
            .transpose()
    }
}

/// A session's full non-idle agent status; idle travels as an absent status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationStatus {
    #[serde(with = "status_wire")]
    pub status: AgentStatus,
    pub blink: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "shape_wire")]
    pub shape: Option<StatusShape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PresentationPane>,
    /// Epoch seconds on the origin's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<f64>,
    /// True for a status that selection ends; absent from an older origin, which never sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_reset: Option<bool>,
    /// The panes still reporting work, empty when none; absent from an older origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_panes: Option<Vec<PresentationPane>>,
}

/// A HUD spec as it travels (upstream's `HudSpec` coding: every field optional on decode but the message).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HudWire {
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spinner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size_percent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hide_after: Option<f64>,
    #[serde(default)]
    markdown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font_size: Option<f64>,
    #[serde(default)]
    sticky: bool,
    #[serde(default = "default_frame")]
    frame: bool,
}

fn default_frame() -> bool {
    true
}

/// Serde for a [`HudSpec`] through [`HudWire`].
mod hud_spec {
    use super::{Deserialize, Deserializer, HudPosition, HudSpec, HudSpinner, HudWire, Serialize, Serializer, de};

    pub(super) fn serialize<S: Serializer>(spec: &HudSpec, serializer: S) -> Result<S::Ok, S::Error> {
        HudWire {
            message: spec.message.clone(),
            detail: spec.detail.clone(),
            spinner: spec.spinner.map(|spinner| spinner.wire_name().to_owned()),
            background_color: spec.background_color.clone(),
            text_color: spec.text_color.clone(),
            size_percent: spec.size_percent,
            position: Some(spec.position.wire_name().to_owned()),
            hide_after: spec.hide_after,
            markdown: spec.markdown,
            font_size: spec.font_size,
            sticky: spec.sticky,
            frame: spec.frame,
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<HudSpec, D::Error> {
        let wire = HudWire::deserialize(deserializer)?;
        let spinner = wire
            .spinner
            .map(|raw| HudSpinner::from_wire(&raw).ok_or_else(|| de::Error::custom(format!("unknown spinner: {raw}"))))
            .transpose()?;
        let position = match wire.position {
            Some(raw) => {
                HudPosition::parse(&raw).ok_or_else(|| de::Error::custom(format!("unknown hud position: {raw}")))?
            }
            None => HudPosition::DEFAULT,
        };
        Ok(HudSpec {
            message: wire.message,
            detail: wire.detail,
            spinner,
            background_color: wire.background_color,
            text_color: wire.text_color,
            size_percent: wire.size_percent,
            position,
            hide_after: wire.hide_after,
            markdown: wire.markdown,
            font_size: wire.font_size,
            sticky: wire.sticky,
            frame: wire.frame,
        })
    }
}

/// The origin's live HUD. `generation` counts its publications; a withdrawal carries none, and the frame's `rev`
/// orders it against a replacement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresentationHud {
    #[serde(with = "hud_spec")]
    pub spec: HudSpec,
    /// The pane a pane-scoped panel sits over; `None` for a session-wide one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PresentationPane>,
    pub generation: i64,
    /// Seconds until the origin hides the panel, sampled when the frame was built; `None` for a persistent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
}

/// One control-origin notification: a live event, never part of a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationNotify {
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PresentationPane>,
    pub source: String,
}

/// Mail queued on the origin for one of the session's panes, without its body (upstream's `PresentationMessage`): a
/// live event to every viewer, never part of a snapshot. `pane` is the origin's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationMessage {
    #[serde(serialize_with = "serialize_uuid")]
    pub pane: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(rename = "messageID", serialize_with = "serialize_uuid")]
    pub message_id: Uuid,
}

/// A session's unacked mail count per origin pane, keyed by the pane's identity, zeros omitted (upstream's
/// `PresentationMail`). Always a full replacement: an empty map clears every count.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationMail {
    pub panes: BTreeMap<String, usize>,
}

impl PresentationMail {
    /// The counts of `panes` that are above zero, keyed as upstream keys them.
    pub fn counted(panes: impl IntoIterator<Item = (Uuid, usize)>) -> Self {
        Self {
            panes: panes
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(pane, count)| (uuid_string(pane), count))
                .collect(),
        }
    }

    /// The origin pane `pane`'s count, matched in either case; `None` at none.
    #[must_use]
    pub fn count(&self, pane: Uuid) -> Option<usize> {
        self.panes
            .iter()
            .find(|(key, _)| parse_uuid(key) == Some(pane))
            .map(|(_, count)| *count)
            .filter(|count| *count > 0)
    }
}

/// A session's companion membership in the origin's sidebar order (upstream's `PresentationCompanions`), so a viewer
/// can attach a member it has not handled yet. Only rows the origin owns are members: one it shows from another host is
/// not its own. Always a full replacement.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationCompanions {
    pub members: Vec<PresentationCompanionMember>,
}

/// One member of [`PresentationCompanions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationCompanionMember {
    #[serde(serialize_with = "serialize_uuid")]
    pub id: Uuid,
    pub kind: CompanionMemberKind,
}

/// What a [`PresentationCompanionMember`] shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompanionMemberKind {
    Terminal,
    Page,
}

/// A status sound the origin hands its presenter to play instead of playing it itself (upstream's
/// `PresentationSound`): a one-shot event, never part of a snapshot. A `None` name is the blocked-default marker, which
/// the presenter plays as its own Settings blocked sound, so each machine's choice applies where it plays; it encodes
/// as `{}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationSound {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A web address a program on the origin asked to open, handed to the viewer leading the session to open in its own
/// browser ([`super::hub::URL_OPEN_KIND`]): a one-shot event, never part of a snapshot. This build's addition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationUrlOpen {
    pub url: String,
}

/// Serde for an ask style by its wire spelling.
mod style_wire {
    use super::{AskStyle, Deserialize, Deserializer, Serializer, de};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` hands the field by reference"
    )]
    pub(super) fn serialize<S: Serializer>(style: &AskStyle, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match style {
            AskStyle::Terminal => "terminal",
            AskStyle::Gui => "gui",
        })
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AskStyle, D::Error> {
        let raw = String::deserialize(deserializer)?;
        AskStyle::from_wire(&raw).ok_or_else(|| de::Error::custom(format!("unknown style: {raw}")))
    }
}

/// Serde for an ask alignment by its wire spelling.
mod align_wire {
    use super::{AskAlignment, Deserialize, Deserializer, Serializer, de};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` hands the field by reference"
    )]
    pub(super) fn serialize<S: Serializer>(align: &AskAlignment, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match align {
            AskAlignment::Left => "left",
            AskAlignment::Center => "center",
            AskAlignment::Right => "right",
        })
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<AskAlignment, D::Error> {
        let raw = String::deserialize(deserializer)?;
        AskAlignment::from_wire(&raw).ok_or_else(|| de::Error::custom(format!("unknown align: {raw}")))
    }
}

/// Serde for an ask's text field (upstream's `AskInputForm` coding): `{mode, value, placeholder?}`.
mod input_wire {
    use super::{AskInputForm, AskInputMode, Deserialize, Deserializer, Serialize, Serializer, de};

    #[derive(Serialize, Deserialize)]
    struct Wire {
        mode: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    }

    #[expect(clippy::ref_option, reason = "serde's `with` hands the field by reference")]
    pub(super) fn serialize<S: Serializer>(input: &Option<AskInputForm>, serializer: S) -> Result<S::Ok, S::Error> {
        input
            .as_ref()
            .map(|input| Wire {
                mode: input.mode.wire_name().to_owned(),
                value: input.value.clone(),
                placeholder: input.placeholder.clone(),
            })
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<AskInputForm>, D::Error> {
        Option::<Wire>::deserialize(deserializer)?
            .map(|wire| {
                let mode = AskInputMode::from_wire(&wire.mode)
                    .ok_or_else(|| de::Error::custom(format!("unknown input mode: {}", wire.mode)))?;
                Ok(AskInputForm {
                    mode,
                    value: wire.value,
                    placeholder: wire.placeholder,
                })
            })
            .transpose()
    }
}

/// Serde for an ask's choice list (upstream's `AskChoiceForm` coding): `{choices, multiple, checked, other?}`. A list
/// from an origin without the free-form row carries no `other`, which reads as none.
mod choices_wire {
    use super::{AskChoice, AskChoiceForm, Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Wire {
        choices: Vec<AskChoice>,
        multiple: bool,
        checked: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        other: Option<String>,
    }

    #[expect(clippy::ref_option, reason = "serde's `with` hands the field by reference")]
    pub(super) fn serialize<S: Serializer>(list: &Option<AskChoiceForm>, serializer: S) -> Result<S::Ok, S::Error> {
        list.as_ref()
            .map(|list| Wire {
                choices: list.choices.clone(),
                multiple: list.multiple,
                checked: list.checked.clone(),
                other: list.other.clone(),
            })
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<AskChoiceForm>, D::Error> {
        Ok(Option::<Wire>::deserialize(deserializer)?.map(|wire| AskChoiceForm {
            choices: wire.choices,
            multiple: wire.multiple,
            checked: wire.checked,
            other: wire.other,
        }))
    }
}

/// An ask the origin hands a viewer to draw. `owner` is the token of the viewer it was handed to, and every answer
/// echoes it, so one arriving after a handback is recognisably stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationAsk {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub buttons: Vec<AskButton>,
    #[serde(default, rename = "defaultID", skip_serializing_if = "Option::is_none")]
    pub default_id: Option<String>,
    #[serde(default, rename = "destructiveID", skip_serializing_if = "Option::is_none")]
    pub destructive_id: Option<String>,
    #[serde(with = "style_wire")]
    pub style: AskStyle,
    #[serde(with = "align_wire")]
    pub align: AskAlignment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    /// The origin's pane the dialog covers; `None` for the whole session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PresentationPane>,
    pub owner: i64,
    /// The ask's text field; a presenter without `ask.form` never receives one.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "input_wire")]
    pub input: Option<AskInputForm>,
    /// The ask's choice list; a presenter without `ask.form` never receives one.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "choices_wire")]
    pub choices: Option<AskChoiceForm>,
    /// The button that resolves `escaped`.
    #[serde(default, rename = "cancelID", skip_serializing_if = "Option::is_none")]
    pub cancel_id: Option<String>,
    /// The hand-over's number under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every reply about it echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

impl PresentationAsk {
    /// `ask` as handed to the viewer whose token is `owner`.
    #[must_use]
    pub fn new(ask: &PendingAsk, pane: Option<PresentationPane>, owner: i64) -> Self {
        let (input, choices) = match &ask.form {
            Some(AskForm::Input(input)) => (Some(input.clone()), None),
            Some(AskForm::Choices(list)) => (None, Some(list.clone())),
            None => (None, None),
        };
        Self {
            id: ask.id.clone(),
            title: ask.title.clone(),
            message: ask.message.clone(),
            buttons: ask.buttons.clone(),
            default_id: ask.default_id.clone(),
            destructive_id: ask.destructive_id.clone(),
            style: ask.style,
            align: ask.align,
            width: ask.width,
            pane,
            owner,
            input,
            choices,
            cancel_id: ask.cancel_id.clone(),
            offer: None,
        }
    }

    /// The form the request carries, the text field first should a malformed frame carry both.
    #[must_use]
    pub fn form(&self) -> Option<AskForm> {
        self.input
            .clone()
            .map(AskForm::Input)
            .or_else(|| self.choices.clone().map(AskForm::Choices))
    }

    /// Whether the presenter must list `ask.form` to show this ask as the origin means it (upstream's
    /// `needsFormSupport`).
    #[must_use]
    pub fn needs_form_support(&self) -> bool {
        self.input.is_some() || self.choices.is_some() || self.cancel_id.is_some()
    }

    /// Whether the presenter must also list `ask.other` to show the choice list's free-form row (upstream's
    /// `needsOtherSupport`).
    #[must_use]
    pub fn needs_other_support(&self) -> bool {
        self.choices.as_ref().is_some_and(|list| list.other.is_some())
    }

    /// Whether the request, and the largest answer it can produce, each fit one stream frame, measured through
    /// [`encode`] with the widest counters (upstream's `fitsFrames`). A text answer is tried with every button and the
    /// text cap of `"` characters, which escape to twice their bytes, the worst the allowed characters reach; a
    /// selection alone names only ids the request already carried, but a checkbox list's free-form text rides beside
    /// every id.
    #[must_use]
    pub fn fits_frames(&self) -> bool {
        let widest = Self {
            offer: Some(i64::MAX),
            ..self.clone()
        };
        if !fits(Body::AskRequest(widest)) {
            return false;
        }
        let text = "\"".repeat(AskInputForm::MAX_TEXT_BYTES);
        let answer = |button: &AskButton, selected: Option<Vec<String>>| {
            Body::AskResolve(PresentationAskAnswer {
                id: self.id.clone(),
                owner: self.owner,
                button: Some(button.id.clone()),
                text: Some(text.clone()),
                selected,
                offer: Some(i64::MAX),
            })
        };
        if self.input.is_some() {
            return self.buttons.iter().all(|button| fits(answer(button, None)));
        }
        let Some(list) = self.choices.as_ref().filter(|list| list.other.is_some()) else {
            return true;
        };
        let selected: Vec<String> = if list.multiple {
            list.choices.iter().map(|choice| choice.id.clone()).collect()
        } else {
            Vec::new()
        };
        self.buttons
            .iter()
            .all(|button| fits(answer(button, Some(selected.clone()))))
    }
}

/// Whether `body` encodes within [`MAX_FRAME_BYTES`] with the widest counters.
pub(super) fn fits(body: Body) -> bool {
    encode(&PresentationFrame {
        generation: i64::MAX,
        rev: i64::MAX,
        body,
    })
    .is_ok()
}

/// The presenter's answer: a button id, or `None` for a dismissal. Only the id travels for the button; the origin
/// derives the label and index from the buttons it stored and checks `text` and `selected` against the form it stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationAskAnswer {
    pub id: String,
    pub owner: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    /// The text field's content, or the selected free-form row's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A choice list's selected ids, in the caller's order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<Vec<String>>,
    /// The number of the hand-over it answers under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every reply about it echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

/// Names one handed-over ask, for a refusal or a dismissal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationAskRef {
    pub id: String,
    pub owner: i64,
    /// The number of the hand-over it names under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every reply about it echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

/// Asks the presenter to show an overlay whose program runs on the origin: the viewer opens a surface running the
/// job's helper over ssh. Nothing of the command or its environment travels; the helper gets those when it claims the
/// job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationOverlay {
    pub job: String,
    /// The origin's pane the overlay covers; `None` for the session-wide slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PresentationPane>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_percent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    pub follow: bool,
    pub wait: bool,
    /// The offer token the presenter passes to the job's helper, sent only to one listing
    /// [`super::hub::JOB_TOKEN_KIND`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl PresentationOverlay {
    /// The point axes sent by the origin; an older frame carries neither.
    #[must_use]
    pub fn points(&self) -> crate::model::OverlayPointSize {
        crate::model::OverlayPointSize {
            width: self.width,
            height: self.height,
        }
    }
}

/// Names one remote overlay job, with a size for a resize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationOverlayChange {
    pub job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_percent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
}

impl PresentationOverlayChange {
    /// The point axes sent by the origin; an older frame carries neither.
    #[must_use]
    pub fn points(&self) -> crate::model::OverlayPointSize {
        crate::model::OverlayPointSize {
            width: self.width,
            height: self.height,
        }
    }
}

impl PresentationOverlayChange {
    #[must_use]
    pub fn job(job: impl Into<String>) -> Self {
        Self {
            job: job.into(),
            size_percent: None,
            width: None,
            height: None,
        }
    }
}

/// A handed-over page's full source on the origin (upstream's `PresentationPageSource`): a file the presenter fetches
/// over the page channel, with the grant bounding which files it may ask for, or a complete URL it loads itself. The
/// wire is Swift's synthesized enum coding: `{"file": {"path", "grantRoot"?}}` or `{"url": {"_0": <address>}}`.
///
/// The image, Markdown, text and document cases are pages the presenter builds itself from bytes it fetches over the
/// channel (`{"image": {"path", "width", "height"}}`, `{"markdown": {"path"}}`, `{"text": {"path", "line"?}}`,
/// `{"document": {"path"}}`). They go only to a presenter listing [`super::hub::PAGE_CONTENT_KIND`] (a document also
/// [`super::hub::PAGE_DOCUMENT_KIND`]), since an older one fails the whole stream on a case it cannot decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresentationPageSource {
    File {
        path: String,
        #[serde(default, rename = "grantRoot", skip_serializing_if = "Option::is_none")]
        grant_root: Option<String>,
    },
    Url {
        #[serde(rename = "_0")]
        address: String,
    },
    /// A picture with its oriented pixel size, which the presenter turns into points for its own screen.
    Image {
        path: String,
        width: i64,
        height: i64,
    },
    Markdown {
        path: String,
    },
    Text {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<i64>,
    },
    /// An HTML file a terminal click opened, which the presenter shows with no grant, bridge or script.
    Document {
        path: String,
    },
    /// A PDF file the presenter shows in its web engine's viewer, sent only to one listing
    /// [`super::hub::PAGE_PDF_KIND`] too.
    Pdf {
        path: String,
    },
    /// A URL on an agterm-server's own loopback, which the presenter reaches through an ssh forward it opens
    /// (`{"forwarded": {"_0": <address>}}`); sent only to a presenter listing [`super::peer::agterm::PAGE_FORWARD_KIND`].
    Forwarded {
        #[serde(rename = "_0")]
        address: String,
    },
}

impl PresentationPageSource {
    /// Whether the presenter fetches this page over a page channel, which a single-use claim opens (upstream's
    /// `usesChannel`): every page but a URL page, forwarded or not.
    #[must_use]
    pub fn uses_channel(&self) -> bool {
        !matches!(self, Self::Url { .. } | Self::Forwarded { .. })
    }

    /// Whether the presenter builds this page from fetched bytes rather than loading it as HTML (upstream's
    /// `isContent`).
    #[must_use]
    pub fn is_content(&self) -> bool {
        matches!(
            self,
            Self::Image { .. } | Self::Markdown { .. } | Self::Text { .. } | Self::Document { .. } | Self::Pdf { .. }
        )
    }
}

/// Asks the presenter to show a page the origin opened (upstream's `PresentationPage`). `page` is the origin's page id,
/// which the presenter never reuses as its own; `token` claims the page channel once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "upstream's frame: the page's five independent flags and follow, each its own wire boolean"
)]
pub struct PresentationPage {
    pub page: String,
    pub token: String,
    pub source: PresentationPageSource,
    /// The display text the identity strip shows, never used to load anything.
    pub identity: String,
    pub chromeless: bool,
    pub javascript: bool,
    pub navigation: bool,
    pub browse: bool,
    pub persistent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    /// The origin's pane the page covers; `None` for the session-wide slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PresentationPane>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_percent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    pub follow: bool,
    /// The link grant the origin froze at open (upstream's `markdownLinks`), sent only to a presenter listing
    /// [`super::hub::PAGE_LINKS_KIND`]; `None`, and left out of the frame, for any other page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_links: Option<crate::html::markdown_page::MarkdownLinkGrant>,
    /// Makes a text page a log page (upstream's `textLog`): sent only to a presenter listing
    /// [`super::hub::PAGE_TEXT_KIND`], which an older one would show as a static page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_log: Option<TextLog>,
    /// The text state a page handed on resumes with (upstream's `textSeed`): following, query, wrap and expand, applied before
    /// its first render and report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_seed: Option<PresentationTextState>,
    /// The hand-over's number under `offer.id` ([`super::hub::OFFER_ID_KIND`]), which every
    /// report of its state or end echoes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
    /// The page gets the paths of dropped and pasted files (upstream's `acceptFiles`): true or left out, and sent only to
    /// a presenter listing [`super::hub::PAGE_ACCEPT_KIND`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_files: Option<bool>,
}

impl PresentationPage {
    /// The point axes sent by the origin; an older frame carries neither.
    #[must_use]
    pub fn points(&self) -> crate::model::OverlayPointSize {
        crate::model::OverlayPointSize {
            width: self.width,
            height: self.height,
        }
    }
}

/// Names one handed-over page by the origin's id, with the presenter's reason when it refuses the page (upstream's
/// `PresentationPageChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationPageChange {
    pub page: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The number of the hand-over it reports on under `offer.id` ([`super::hub::OFFER_ID_KIND`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

impl PresentationPageChange {
    /// The reason of a page taken back while it stays open, of the viewer's answer to that, and of a page whose helper
    /// ended on a viewer (upstream's `channelLost`): nobody closed the page.
    pub const CHANNEL_LOST: &str = "channel-lost";

    #[must_use]
    pub fn page(page: impl Into<String>) -> Self {
        Self {
            page: page.into(),
            reason: None,
            offer: None,
        }
    }

    /// Whether the page left its viewer without a close of the page.
    #[must_use]
    pub fn channel_lost(&self) -> bool {
        self.reason.as_deref() == Some(Self::CHANNEL_LOST)
    }
}

/// What the origin asks of a handed-over page (upstream's `PresentationPageAction`). The text actions go only to a
/// presenter listing [`super::hub::PAGE_TEXT_KIND`], `files` only to one listing [`super::hub::PAGE_FILES_KIND`] and
/// `expand` only to one listing [`super::hub::PAGE_EXPAND_KIND`]: an older one cannot decode them and would end the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresentationPageAction {
    Hide,
    Show,
    ReloadOriginal,
    ReloadCurrent,
    Back,
    Forward,
    Browser,
    Resize,
    Follow,
    Search,
    Wrap,
    Expand,
    Changes,
    Files,
}

impl PresentationPageAction {
    /// Whether the presenter answers this action with a [`Body::PageResult`] rather than only `appliedSeq`.
    #[must_use]
    pub fn answers_with_result(self) -> bool {
        matches!(
            self,
            Self::Follow | Self::Search | Self::Wrap | Self::Expand | Self::Changes | Self::Files
        )
    }
}

/// A follow or wrap request's mode on the wire (upstream's `ControlToggleMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresentationToggle {
    On,
    Off,
    Toggle,
}

/// A one-shot move on a text page (upstream's `PresentationTextStep`): a search step or close, or a diff change step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresentationTextStep {
    Next,
    Prev,
    Close,
}

/// One origin request for a handed-over page (upstream's `PresentationPageCommand`). `seq` grows per page, and the
/// presenter echoes the last one it applied in [`PresentationPageState::applied_seq`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationPageCommand {
    pub page: String,
    pub seq: i64,
    pub action: PresentationPageAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_percent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// Asks a resize to keep the axes it does not name, for a picture the presenter sized itself (upstream's `merge`);
    /// `None`, and left out of the frame, for every other command, which replaces the size whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<bool>,
    /// A follow or wrap request's mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle: Option<PresentationToggle>,
    /// A search request's new query; a search carries either it or a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<PresentationTextStep>,
    /// A diff page file jump's target, a number from 1 or a path as the page shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl PresentationPageCommand {
    /// The point axes sent by the origin; an older frame carries neither.
    #[must_use]
    pub fn points(&self) -> crate::model::OverlayPointSize {
        crate::model::OverlayPointSize {
            width: self.width,
            height: self.height,
        }
    }
}

/// What a handed-over page shows on the presenter (upstream's `PresentationPageState`). `address` is the origin's
/// logical address, never the presenter's own scheme URL. [`PresentationPageState::new`] bounds the strings the page
/// writes, so a long title cannot cost a frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationPageState {
    pub page: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub load: HtmlLoadState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub hidden: bool,
    pub applied_seq: i64,
    /// A text page's live state; an origin predating [`super::hub::PAGE_TEXT_KIND`] ignores the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<PresentationTextState>,
    /// The number of the hand-over it reports on under `offer.id` ([`super::hub::OFFER_ID_KIND`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

/// What a page shows and where its history goes, as a [`PresentationPageState`] carries it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageShown {
    pub title: Option<String>,
    pub address: Option<String>,
    pub load: HtmlLoadState,
    pub error: Option<String>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

impl PresentationPageState {
    pub const MAX_TITLE: usize = 1024;
    pub const MAX_ADDRESS: usize = 8192;
    pub const MAX_ERROR: usize = 1024;

    /// The state of page `page`, each string cut to its bound in characters (upstream's `init`).
    #[must_use]
    pub fn new(page: impl Into<String>, shown: PageShown, hidden: bool, applied_seq: i64) -> Self {
        let bounded = |text: Option<String>, limit: usize| text.map(|text| text.chars().take(limit).collect());
        Self {
            page: page.into(),
            title: bounded(shown.title, Self::MAX_TITLE),
            address: bounded(shown.address, Self::MAX_ADDRESS),
            load: shown.load,
            error: bounded(shown.error, Self::MAX_ERROR),
            can_go_back: shown.can_go_back,
            can_go_forward: shown.can_go_forward,
            hidden,
            applied_seq,
            text: None,
            offer: None,
        }
    }
}

/// A text page's live state on the presenter (upstream's `PresentationTextState`): a log page's following and last
/// read, the search query under the presenter's revision with its counts, the wrap, the expand, and a diff page's changes and file
/// in view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationTextState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub following: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<TextLogReport>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "cut_query")]
    pub query: Option<String>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<usize>,
    #[serde(default)]
    pub wrap: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<TextChanges>,
    /// A diff page's file in view; an origin predating [`super::hub::PAGE_FILES_KIND`] ignores the key.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "bounded_files")]
    pub files: Option<TextFiles>,
    /// True while a JSON Lines page is laid out; `None` means off, and is all a presenter predating
    /// [`super::hub::PAGE_EXPAND_KIND`] ever sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expand: Option<bool>,
}

/// A received query, cut to [`text_page::MAX_QUERY`] as upstream's `init` cuts it.
fn cut_query<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.map(|query| text_page::cut_query(&query)))
}

/// Received files, the path cut to [`TextFiles::MAX_PATH`] as upstream's `init` cuts it.
fn bounded_files<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<TextFiles>, D::Error> {
    Ok(Option::<TextFiles>::deserialize(deserializer)?.map(TextFiles::bounded))
}

/// The presenter's answer to one text action by its `seq` (upstream's `PresentationPageResult`), with the page's text
/// state after it, so the origin replies with state its tree already shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationPageResult {
    pub page: String,
    pub seq: i64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PresentationTextState>,
    /// The number of the hand-over `state` is of under `offer.id` ([`super::hub::OFFER_ID_KIND`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<i64>,
}

impl PresentationPageResult {
    /// The longest text or error a result carries, in characters.
    pub const MAX_TEXT: usize = 1024;
    /// How long the origin waits for a result before it answers the caller without one.
    pub const DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

    /// The answer to `command`, its text and error cut to [`Self::MAX_TEXT`] (upstream's `init`).
    #[must_use]
    pub fn new(
        command: &PresentationPageCommand,
        outcome: Result<Option<String>, String>,
        state: Option<PresentationTextState>,
    ) -> Self {
        let bounded = |text: String| text.chars().take(Self::MAX_TEXT).collect::<String>();
        let ok = outcome.is_ok();
        let (text, error) = match outcome {
            Ok(text) => (text.map(bounded), None),
            Err(error) => (None, Some(bounded(error))),
        };
        Self {
            page: command.page.clone(),
            seq: command.seq,
            ok,
            text,
            error,
            state,
            offer: None,
        }
    }
}

/// What one pane of the origin session runs, as the origin's agent record has it (`commands::agent`). This build's
/// addition for the Android chat view, not upstream's: it is published only to a viewer whose hello lists
/// [`super::hub::AGENT_KIND`], so a viewer that predates it never sees one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationAgent {
    pub pane: PresentationPane,
    /// The agent by name (`claude`, `codex`); `null` when the pane runs none. A string, so a viewer reads an agent a
    /// newer origin names without failing the frame.
    pub agent: Option<String>,
    /// The agent's conversation; a new one means the chat switched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

/// The origin's complete pane membership and arrangement, independent of surface realization (upstream's
/// `PresentationLayout`). It decodes lossily: a bad layout reads as [`PresentationLayout::invalid`] rather than
/// discarding the rest of a snapshot or disconnecting its stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PresentationLayout {
    #[serde(serialize_with = "crate::persist::upper::slice")]
    pub panes: Vec<Uuid>,
    #[serde(serialize_with = "serialize_uuid")]
    pub primary: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub axis: Option<String>,
    pub shown: bool,
    /// The origin's scratch in a live session of its own: a desktop's Live scratch or a server's; absent without one
    /// and from an older origin.
    #[serde(
        serialize_with = "crate::persist::upper::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub scratch: Option<Uuid>,
    /// Whether the origin shows its scratch. An origin that sends it lets a viewer show that scratch in place of its
    /// own; absent from an older origin, whose viewers keep a local scratch.
    #[serde(rename = "scratchShown", skip_serializing_if = "Option::is_none")]
    pub scratch_shown: Option<bool>,
}

impl PresentationLayout {
    /// What an undecodable layout reads as: no panes, so it is never valid.
    #[must_use]
    pub fn invalid() -> Self {
        Self {
            panes: Vec::new(),
            primary: Uuid::nil(),
            axis: None,
            shown: false,
            scratch: None,
            scratch_shown: None,
        }
    }

    /// One or two distinct panes including the primary; a single pane is never shown split, two need a known axis.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let distinct = self.panes.len() != 2 || self.panes[0] != self.panes[1];
        (1..=2).contains(&self.panes.len())
            && distinct
            && self.panes.contains(&self.primary)
            && if self.panes.len() == 1 {
                !self.shown
            } else {
                self.axis
                    .as_deref()
                    .is_some_and(|axis| crate::model::SplitAxis::from_wire(axis).is_some())
            }
    }

    /// The layout `value` holds, or [`PresentationLayout::invalid`].
    fn lossy(value: &Value) -> Self {
        Self::decoded(value).unwrap_or_else(Self::invalid)
    }

    fn decoded(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let panes = object
            .get("panes")?
            .as_array()?
            .iter()
            .map(|pane| pane.as_str().and_then(parse_uuid))
            .collect::<Option<Vec<_>>>()?;
        let primary = object.get("primary")?.as_str().and_then(parse_uuid)?;
        let axis = match object.get("axis") {
            None | Some(Value::Null) => None,
            Some(axis) => Some(axis.as_str()?.to_owned()),
        };
        let shown = object.get("shown")?.as_bool()?;
        // a bad scratch drops alone, as upstream's `try?` does
        let scratch = object.get("scratch").and_then(Value::as_str).and_then(parse_uuid);
        let scratch_shown = object.get("scratchShown").and_then(Value::as_bool);
        Some(Self {
            panes,
            primary,
            axis,
            shown,
            scratch,
            scratch_shown,
        })
    }
}

impl<'de> Deserialize<'de> for PresentationLayout {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::lossy(&Value::deserialize(deserializer)?))
    }
}

/// A page companion the origin created under the presented session, for the presenter to show under its row. This
/// build's addition: a headless origin shows no page itself, so its page companions are seen only through a viewer.
/// Sent only to a presenter whose hello lists it ([`super::hub::COMPANION_PAGE_KIND`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationCompanion {
    /// The companion's session id on the origin.
    pub session: String,
}

/// How often the origin respawned each of a session's panes, by daemon name, in one origin app lifetime (upstream's
/// `PresentationRespawns`): `epoch` changes on every launch, so a counter that restarted is never read as older.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PresentationRespawns {
    pub epoch: String,
    pub generations: std::collections::BTreeMap<String, i64>,
}

/// The whole set of the session's origin panes a viewer leads (upstream's `PresentationLeadReport`); each report
/// replaces the last ([`super::hub::LEAD_REPORT_KIND`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PresentationLeadReport {
    #[serde(serialize_with = "serialize_uuids")]
    pub leaders: Vec<Uuid>,
}

/// The whole set of the session's origin panes that a viewer shows on a machine in use (upstream's
/// `PresentationViewReport`). Each report replaces the last, and the origin forgets one older than
/// [`super::hub::VIEW_LIFE`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PresentationViewReport {
    #[serde(serialize_with = "serialize_uuids")]
    pub panes: Vec<Uuid>,
    /// Whether the viewer's machine is in use, whatever it shows; `None` from a viewer that does not say.
    #[serde(default, rename = "inUse", skip_serializing_if = "Option::is_none")]
    pub in_use: Option<bool>,
}

/// The whole set of the session's origin panes whose question is held for the phones (upstream's
/// `PresentationHeldPanes`): the first key in one of them hands it back.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PresentationHeldPanes {
    #[serde(serialize_with = "serialize_uuids")]
    pub panes: Vec<Uuid>,
}

/// Asks the origin to give the question held for `pane` back to its agent (upstream's `PresentationHandBack`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationHandBack {
    #[serde(serialize_with = "crate::persist::upper::uuid")]
    pub pane: Uuid,
}

/// The origin's terminal look (upstream's `PresentationAppearance`). Each value stays raw, so a viewer uses its own
/// default for one it cannot read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationAppearance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// `None` when unset, or drawn in the colors of the cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// The first 16 palette colors. An origin that does not share its look sends none.
    pub palette: Vec<String>,
    /// A ghostty `cursor-style` name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_style: Option<String>,
    /// `None` is ghostty's default: it blinks, and a program can change that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_blink: Option<bool>,
}

fn serialize_uuids<S: Serializer>(ids: &[Uuid], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(ids.iter().map(|id| uuid_string(*id)))
}

/// A key the user typed into one of the session's panes on a viewer ([`super::hub::PANE_INPUT_KIND`], this build's
/// addition): the origin clears the session's unseen badge by its Badge reset rule, as for a key typed there. The key
/// decodes leniently, an unknown one as plain typing, since a frame that fails to decode closes the whole stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationInput {
    pub pane: PresentationPane,
    pub key: StatusKeystroke,
}

#[derive(Serialize, Deserialize)]
struct InputWire {
    pane: PresentationPane,
    #[serde(default)]
    key: Option<Value>,
}

impl Serialize for PresentationInput {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let key = match self.key {
            StatusKeystroke::Interrupt => "interrupt",
            StatusKeystroke::Submit => "submit",
            StatusKeystroke::Other => "other",
        };
        InputWire {
            pane: self.pane,
            key: Some(Value::String(key.to_owned())),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresentationInput {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = InputWire::deserialize(deserializer)?;
        let raw = wire.key.as_ref().and_then(Value::as_str);
        let key = match raw {
            Some("interrupt") => StatusKeystroke::Interrupt,
            Some("submit") => StatusKeystroke::Submit,
            _ => StatusKeystroke::Other,
        };
        Ok(Self { pane: wire.pane, key })
    }
}

/// The origin's local info; viewers parse it but run no expiry timer (upstream `PresentationInfo`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationInfo {
    pub source: String,
    pub markdown: bool,
    pub hide_after: f64,
}

impl From<&crate::session_info::SessionInfo> for PresentationInfo {
    fn from(info: &crate::session_info::SessionInfo) -> Self {
        Self {
            source: info.source.clone(),
            markdown: info.markdown,
            hide_after: info.hide_after,
        }
    }
}

/// One pane's progress on the origin, as a `session.progress` write left it or as a snapshot holds it (upstream's
/// `PresentationProgress`). `state` stays text, so a value that this build does not know drops one report and not the
/// stream; `None` is a clear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresentationProgress {
    /// The origin's pane identity, or its live scratch's.
    #[serde(serialize_with = "serialize_uuid")]
    pub pane: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<i64>,
    /// The seconds that the report had left when the origin sent it; 0 for a clear.
    pub remaining: f64,
}

/// [`PresentationProgress`] for an overlay job that a presenter shows, addressed by the job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresentationJobProgress {
    pub job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<i64>,
    pub remaining: f64,
}

/// The replaceable state a subscriber starts from.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PresentationSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<PresentationStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud: Option<PresentationHud>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<PresentationInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<PresentationLayout>,
    /// The session's name as [`Body::Name`] carries it; `None` from an origin that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// [`PresentationName::automatic`].
    #[serde(default, rename = "automaticName", skip_serializing_if = "Option::is_none")]
    pub automatic_name: Option<String>,
    /// `None` from an origin that predates parent respawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respawns: Option<PresentationRespawns>,
    /// `None` from an origin that predates mail counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<PresentationMail>,
    /// `None` from an origin that predates the membership, for a row it shows from another host, and for a parent in
    /// its undo grace. An empty list means no companions the origin owns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companions: Option<PresentationCompanions>,
    /// Every pane that holds a report; `None` from an origin that predates mirrored progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Vec<PresentationProgress>>,
    /// `None` when no device leads a pane, and for a viewer that does not list the kind.
    #[serde(default, rename = "leadDevices", skip_serializing_if = "Option::is_none")]
    pub lead_devices: Option<Box<PresentationLeadDevices>>,
    /// `None` when no question is held in the session, and for a viewer that does not list the kind.
    #[serde(default, rename = "heldPanes", skip_serializing_if = "Option::is_none")]
    pub held_panes: Option<Box<PresentationHeldPanes>>,
    /// `None` for a viewer that does not list the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Box<PresentationAppearance>>,
}

/// The most Unicode scalars of a session's manual name a frame carries (upstream's `maxNameScalars`): `session rename`
/// takes a name of any length, and a frame over [`MAX_FRAME_BYTES`] closes the stream.
pub const MAX_NAME_SCALARS: usize = 1024;

/// `name` as a frame carries it, empty for none (upstream's `wireName`).
#[must_use]
pub fn wire_name(name: Option<&str>) -> String {
    name.unwrap_or_default().chars().take(MAX_NAME_SCALARS).collect()
}

/// The key of [`PresentationName::automatic`] in a name frame.
const AUTOMATIC_NAME: &str = "automaticName";

/// A session's name on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PresentationName {
    /// The manual name, empty for none. A viewer that does not list [`super::hub::NAME_KIND`] gets the name the origin
    /// shows instead, as before that kind.
    pub name: String,
    /// What the origin shows for a session with no manual name. This build's addition: a viewer cannot work it out, as
    /// a pane ignores a working directory reported by another host.
    pub automatic: Option<String>,
}

impl PresentationName {
    /// The name as the origin shows it, for a viewer that does not list [`super::hub::NAME_KIND`].
    #[must_use]
    pub fn shown(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            automatic: None,
        }
    }
}

/// A viewer asks the origin to set the session's manual name, empty to clear it (upstream's `PresentationRename`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationRename {
    /// The viewer's own request number, echoed in the result.
    pub id: i64,
    pub name: String,
}

/// The answer to one rename, for the viewer that sent it (upstream's `PresentationRenameResult`): the manual name after
/// it, empty for none, or why the origin did not apply it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentationRenameResult {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// [`PresentationName::automatic`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What one frame carries (upstream's `PresentationFrame.Body`).
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Hello(PresentationHello),
    Ping,
    Ack,
    Snapshot(PresentationSnapshot),
    Status(Option<PresentationStatus>),
    Context(Option<String>),
    Info(Option<PresentationInfo>),
    /// Replaces the session's name.
    Name(PresentationName),
    /// Sets the session's manual name, from the presenter or a viewer that leads a pane.
    Rename(PresentationRename),
    RenameResult(PresentationRenameResult),
    Layout(PresentationLayout),
    Hud(Option<PresentationHud>),
    Notify(PresentationNotify),
    /// Mail queued for one of the session's panes, to every viewer.
    Message(PresentationMessage),
    /// The session's mail counts; sent to a viewer only when they changed for it.
    Mail(PresentationMail),
    /// The session's companion membership; sent only to a viewer listing the kind, when it changed for it.
    Companions(PresentationCompanions),
    /// A `session.progress` write to a pane; sent only to a viewer listing the kind.
    Progress(PresentationProgress),
    /// A `session.progress` write to an overlay job; sent only to its presenter, which lists the kind.
    JobProgress(PresentationJobProgress),
    Sound(PresentationSound),
    /// A web address the origin hands its viewer to open in that viewer's browser.
    UrlOpen(PresentationUrlOpen),
    /// A viewer asking to be the session's sole presenter; sent only after the origin's hello offered it.
    PresenterAcquire,
    PresenterGranted,
    /// The role is held by another viewer; this one stays a mirror until it reconnects or the role falls vacant.
    PresenterRefused,
    /// The presenter's stream ended, so a mirror may send `presenter.acquire` again; the first to arrive wins.
    PresenterVacant,
    /// A viewer tells the origin which of the session's panes it leads, so new work for them goes to it.
    LeadReport(PresentationLeadReport),
    /// Replaces the devices that lead the session's panes; sent only to a viewer listing the kind.
    LeadDevices(PresentationLeadDevices),
    /// A viewer tells the origin which of the session's panes it shows, and whether its machine is in use.
    ViewReport(PresentationViewReport),
    /// Replaces the panes whose question is held for the phones; sent only to a viewer whose hello lists it.
    HeldPanes(PresentationHeldPanes),
    /// The user pressed a key in a pane that holds a question.
    HandBack(PresentationHandBack),
    /// Replaces the origin's terminal look; sent only to a viewer whose hello lists it.
    Appearance(PresentationAppearance),
    /// The origin removed the session for good; the stream closes after it and is not retried
    /// ([`super::hub::ENDED_KIND`]).
    Ended,
    AskRequest(PresentationAsk),
    AskResolve(PresentationAskAnswer),
    /// The presenter cannot show the ask, so the origin takes it back.
    AskRejected(PresentationAskRef),
    /// The ask ended on the origin; the presenter takes its dialog down without answering.
    AskDismiss(PresentationAskRef),
    /// A session-bound pick the origin hands its presenter to draw.
    PickRequest(PresentationPick),
    PickResolve(PresentationPickAnswer),
    /// The presenter cannot show the pick, so the origin takes it back.
    PickRejected(PresentationPickRef),
    /// The pick ended on the origin; the presenter takes its picker down without answering.
    PickDismiss(PresentationPickRef),
    OverlayRequest(PresentationOverlay),
    /// The presenter cannot show the overlay; the origin fails the job without launching anything.
    OverlayRejected(PresentationOverlayChange),
    OverlayClose(PresentationOverlayChange),
    OverlayResize(PresentationOverlayChange),
    /// The viewer closed its surface, which frees a slot held only for a `--wait` surface.
    OverlayClosed(PresentationOverlayChange),
    PageRequest(PresentationPage),
    /// The presenter cannot show the page, so the origin ends it without waiting for a claim.
    PageRejected(PresentationPageChange),
    PageClose(PresentationPageChange),
    /// The presenter took the page down, so the origin ends it, keeping an answer it recorded.
    PageClosed(PresentationPageChange),
    /// The presenter let the page go without its close (the page's helper ended there), so the origin parks it for
    /// the next presenter ([`super::hub::PAGE_DETACHED_KIND`]). This build's addition, sent only to an origin whose
    /// hello answer lists it; an older origin keeps getting [`Body::PageClosed`].
    PageDetached(PresentationPageChange),
    PageCommand(PresentationPageCommand),
    PageState(PresentationPageState),
    /// The presenter's answer to one text action, by its sequence number.
    PageResult(PresentationPageResult),
    /// A page companion the origin created under the session; the presenter attaches it under its row.
    CompanionPage(PresentationCompanion),
    /// The origin respawned a pane's shell under the same daemon name; carries that pane's new count alone.
    Respawn(PresentationRespawns),
    /// What one pane runs now; sent only to a viewer whose hello lists it.
    Agent(PresentationAgent),
    /// The presenter forwards a path clicked in one of the session's panes for the origin to open
    /// ([`super::hub::LINK_CLICK_KIND`]).
    LinkClick(PresentationLinkClick),
    /// The origin did not open a forwarded click.
    LinkRefused(PresentationLinkRefusal),
    /// The origin offers the file a forwarded click resolved to, for an `open` rule on the viewer
    /// ([`super::hub::LINK_SNAPSHOT_KIND`]).
    LinkSnapshot(PresentationLinkSnapshot),
    /// The presenter saw what may end the origin's status ([`super::status_clear::STATUS_CLEAR_KIND`]).
    StatusClear(super::status_clear::PresentationStatusClear),
    /// The presenter saw what may lower the origin's unseen badge.
    StatusSeen(super::status_clear::PresentationSeen),
    /// A slice of what a headless origin held for a new presenter, applied only at the commit.
    PendingChunk(PresentationPendingChunk),
    /// Applies every chunk since the presenter was granted, in order.
    PendingCommit,
    /// A viewer tells of a key typed into one of the session's panes ([`super::hub::PANE_INPUT_KIND`]).
    Input(PresentationInput),
    /// A kind this build does not speak, kept with its place in the order.
    Unknown(String),
}

impl Body {
    /// The frame's `kind`.
    #[must_use]
    pub fn kind(&self) -> &str {
        match self {
            Self::Hello(_) => "hello",
            Self::Ping => "ping",
            Self::Ack => "ack",
            Self::Snapshot(_) => "snapshot",
            Self::Status(_) => "status",
            Self::Context(_) => "context",
            Self::Info(_) => "info",
            Self::Name(_) => super::hub::NAME_KIND,
            Self::Rename(_) => "rename",
            Self::RenameResult(_) => "rename.result",
            Self::Layout(_) => "layout",
            Self::Hud(_) => "hud",
            Self::Notify(_) => "notify",
            Self::Message(_) => "message",
            Self::Mail(_) => "mail",
            Self::Companions(_) => super::hub::COMPANIONS_KIND,
            Self::Progress(_) => super::hub::PROGRESS_KIND,
            Self::JobProgress(_) => super::hub::JOB_PROGRESS_KIND,
            Self::Sound(_) => "sound",
            Self::UrlOpen(_) => super::hub::URL_OPEN_KIND,
            Self::PresenterAcquire => "presenter.acquire",
            Self::PresenterGranted => "presenter.granted",
            Self::PresenterRefused => "presenter.refused",
            Self::PresenterVacant => "presenter.vacant",
            Self::LeadReport(_) => super::hub::LEAD_REPORT_KIND,
            Self::LeadDevices(_) => super::hub::LEAD_DEVICE_KIND,
            Self::ViewReport(_) => super::hub::VIEW_REPORT_KIND,
            Self::HeldPanes(_) => super::hub::HELD_QUESTION_KIND,
            Self::HandBack(_) => "question.handback",
            Self::Appearance(_) => super::hub::APPEARANCE_KIND,
            Self::Ended => super::hub::ENDED_KIND,
            Self::AskRequest(_) => "ask.request",
            Self::AskResolve(_) => "ask.resolve",
            Self::AskRejected(_) => "ask.rejected",
            Self::AskDismiss(_) => "ask.dismiss",
            Self::PickRequest(_) => "pick.request",
            Self::PickResolve(_) => "pick.resolve",
            Self::PickRejected(_) => "pick.rejected",
            Self::PickDismiss(_) => "pick.dismiss",
            Self::OverlayRequest(_) => "overlay.request",
            Self::OverlayRejected(_) => "overlay.rejected",
            Self::OverlayClose(_) => "overlay.close",
            Self::OverlayResize(_) => "overlay.resize",
            Self::OverlayClosed(_) => "overlay.closed",
            Self::PageRequest(_) => "page.request",
            Self::PageRejected(_) => "page.rejected",
            Self::PageClose(_) => "page.close",
            Self::PageClosed(_) => "page.closed",
            Self::PageDetached(_) => super::hub::PAGE_DETACHED_KIND,
            Self::PageCommand(_) => "page.command",
            Self::PageState(_) => "page.state",
            Self::PageResult(_) => "page.result",
            Self::CompanionPage(_) => super::hub::COMPANION_PAGE_KIND,
            Self::Respawn(_) => "pane.respawn",
            Self::Agent(_) => super::hub::AGENT_KIND,
            Self::LinkClick(_) => super::hub::LINK_CLICK_KIND,
            Self::LinkRefused(_) => "link.refused",
            Self::LinkSnapshot(_) => super::hub::LINK_SNAPSHOT_KIND,
            Self::StatusClear(_) => super::status_clear::STATUS_CLEAR_KIND,
            Self::StatusSeen(_) => super::status_clear::STATUS_SEEN_KIND,
            Self::PendingChunk(_) => "pending.chunk",
            Self::PendingCommit => "pending.commit",
            Self::Input(_) => super::hub::PANE_INPUT_KIND,
            Self::Unknown(kind) => kind,
        }
    }

    /// The payload's key and value, `None` for a kind without one (or an absent optional payload).
    fn payload(&self) -> serde_json::Result<Option<(&'static str, Value)>> {
        let entry = |key: &'static str, value: serde_json::Result<Value>| value.map(|value| Some((key, value)));
        match self {
            Self::Hello(hello) => entry("hello", serde_json::to_value(hello)),
            Self::Snapshot(snapshot) => entry("snapshot", serde_json::to_value(snapshot)),
            Self::Status(Some(status)) => entry("status", serde_json::to_value(status)),
            Self::Context(Some(context)) => entry("context", serde_json::to_value(context)),
            Self::Info(Some(info)) => entry("info", serde_json::to_value(info)),
            Self::Name(name) => entry("name", serde_json::to_value(&name.name)),
            Self::Rename(rename) => entry("rename", serde_json::to_value(rename)),
            Self::RenameResult(result) => entry("rename", serde_json::to_value(result)),
            Self::Layout(layout) => entry("layout", serde_json::to_value(layout)),
            Self::Hud(Some(hud)) => entry("hud", serde_json::to_value(hud)),
            Self::Notify(notify) => entry("notify", serde_json::to_value(notify)),
            Self::Message(message) => entry("message", serde_json::to_value(message)),
            Self::Mail(mail) => entry("mail", serde_json::to_value(mail)),
            Self::Companions(companions) => entry("companions", serde_json::to_value(companions)),
            Self::Progress(progress) => entry("progress", serde_json::to_value(progress)),
            Self::JobProgress(progress) => entry("progress", serde_json::to_value(progress)),
            Self::Sound(sound) => entry("sound", serde_json::to_value(sound)),
            Self::UrlOpen(open) => entry("url", serde_json::to_value(open)),
            Self::AskRequest(ask) => entry("ask", serde_json::to_value(ask)),
            Self::AskResolve(answer) => entry("ask", serde_json::to_value(answer)),
            Self::AskRejected(reference) | Self::AskDismiss(reference) => entry("ask", serde_json::to_value(reference)),
            Self::PickRequest(pick) => entry("pick", serde_json::to_value(pick)),
            Self::PickResolve(answer) => entry("pick", serde_json::to_value(answer)),
            Self::PickRejected(reference) | Self::PickDismiss(reference) => {
                entry("pick", serde_json::to_value(reference))
            }
            Self::OverlayRequest(overlay) => entry("overlay", serde_json::to_value(overlay)),
            Self::OverlayRejected(change)
            | Self::OverlayClose(change)
            | Self::OverlayResize(change)
            | Self::OverlayClosed(change) => entry("overlay", serde_json::to_value(change)),
            Self::PageRequest(page) => entry("page", serde_json::to_value(page)),
            Self::PageRejected(change)
            | Self::PageClose(change)
            | Self::PageClosed(change)
            | Self::PageDetached(change) => entry("page", serde_json::to_value(change)),
            Self::PageCommand(command) => entry("page", serde_json::to_value(command)),
            Self::PageState(state) => entry("page", serde_json::to_value(state)),
            Self::PageResult(result) => entry("page", serde_json::to_value(result)),
            Self::CompanionPage(companion) => entry("companion", serde_json::to_value(companion)),
            Self::Respawn(respawns) => entry("respawn", serde_json::to_value(respawns)),
            Self::Agent(agent) => entry("agent", serde_json::to_value(agent)),
            Self::LinkClick(click) => entry("link", serde_json::to_value(click)),
            Self::LinkRefused(refusal) => entry("link", serde_json::to_value(refusal)),
            Self::LinkSnapshot(snapshot) => entry("link", serde_json::to_value(snapshot)),
            Self::StatusClear(clear) => entry("status", serde_json::to_value(clear)),
            Self::StatusSeen(seen) => entry("status", serde_json::to_value(seen)),
            Self::PendingChunk(chunk) => entry("pending", serde_json::to_value(chunk)),
            Self::Input(input) => entry("input", serde_json::to_value(input)),
            Self::LeadReport(report) => entry("lead", serde_json::to_value(report)),
            Self::LeadDevices(devices) => entry("devices", serde_json::to_value(devices)),
            Self::ViewReport(report) => entry("view", serde_json::to_value(report)),
            Self::HeldPanes(held) => entry("held", serde_json::to_value(held)),
            Self::HandBack(reference) => entry("handback", serde_json::to_value(reference)),
            Self::Appearance(appearance) => entry("appearance", serde_json::to_value(appearance)),
            Self::Status(None)
            | Self::Context(None)
            | Self::Info(None)
            | Self::Hud(None)
            | Self::Ping
            | Self::Ack
            | Self::PresenterAcquire
            | Self::PresenterGranted
            | Self::PresenterRefused
            | Self::PresenterVacant
            | Self::Ended
            | Self::PendingCommit
            | Self::Unknown(_) => Ok(None),
        }
    }
}

/// Slice `index` of the frames a headless origin hands a new presenter at once (upstream's
/// `PresentationPendingChunk`): base64 of their encoded array, cut at a byte count so an entry of any size stays behind
/// the commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationPendingChunk {
    pub index: i64,
    pub data: String,
}

/// Why a pending batch could not be applied (upstream's `PresentationPendingBatch.Failure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingBatchError {
    /// A chunk came out of order, or did not decode.
    OutOfOrder(i64),
    /// The gathered bytes are not an array of frames.
    Malformed,
}

/// Cuts a batch into chunks and gathers chunks back into it (upstream's `PresentationPendingBatch`).
#[derive(Debug, Default)]
pub struct PendingBatch {
    data: Vec<u8>,
    count: i64,
    failure: Option<PendingBatchError>,
}

impl PendingBatch {
    /// Raw batch bytes per chunk: base64 grows them by a third and still leaves room under [`MAX_FRAME_BYTES`]
    /// (upstream's `CatalogCodec.chunkBytes`).
    pub const CHUNK_BYTES: usize = 128 * 1024;

    /// `bodies` encoded as one array of frames and cut into slices.
    ///
    /// # Errors
    ///
    /// A body cannot be encoded.
    pub fn chunks(bodies: &[Body]) -> Result<Vec<PresentationPendingChunk>, FrameError> {
        let frames = bodies
            .iter()
            .map(|body| {
                frame_object(&PresentationFrame {
                    generation: 0,
                    rev: 0,
                    body: body.clone(),
                })
            })
            .collect::<Result<Vec<Value>, FrameError>>()?;
        let data = serde_json::to_vec(&frames).map_err(malformed)?;
        Ok(data
            .chunks(Self::CHUNK_BYTES)
            .zip(0..)
            .map(|(slice, index)| PresentationPendingChunk {
                index,
                data: base64::engine::general_purpose::STANDARD.encode(slice),
            })
            .collect())
    }

    /// Gathers `chunk`; one out of order, or that does not decode, fails the batch at its commit.
    pub fn add(&mut self, chunk: &PresentationPendingChunk) {
        if self.failure.is_some() {
            return;
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(&chunk.data);
        match bytes {
            Ok(bytes) if chunk.index == self.count => {
                self.data.extend_from_slice(&bytes);
                self.count += 1;
            }
            _ => self.failure = Some(PendingBatchError::OutOfOrder(chunk.index)),
        }
    }

    /// The gathered batch, starting over; nothing for a commit with no chunk before it.
    ///
    /// # Errors
    ///
    /// A chunk came out of order, or the gathered bytes are not an array of frames.
    pub fn commit(&mut self) -> Result<Vec<Body>, PendingBatchError> {
        let batch = std::mem::take(self);
        if let Some(failure) = batch.failure {
            return Err(failure);
        }
        if batch.count == 0 {
            return Ok(Vec::new());
        }
        let Ok(Value::Array(frames)) = serde_json::from_slice::<Value>(&batch.data) else {
            return Err(PendingBatchError::Malformed);
        };
        frames
            .into_iter()
            .map(|frame| frame_of(frame).map(|frame| frame.body))
            .collect::<Result<Vec<Body>, FrameError>>()
            .map_err(|_| PendingBatchError::Malformed)
    }
}

/// One line of the presentation stream.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentationFrame {
    pub generation: i64,
    pub rev: i64,
    pub body: Body,
}

/// Why a line could not become a frame, or a frame a line (upstream's `PresentationCodec.FrameError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// The line or the encoded frame is this many bytes, over [`MAX_FRAME_BYTES`].
    Oversize(usize),
    /// What was wrong with it.
    Malformed(String),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Oversize(bytes) => write!(f, "frame of {bytes} bytes is over the limit"),
            Self::Malformed(detail) => write!(f, "malformed frame: {detail}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Encodes `frame` as one line, its newline included.
///
/// # Errors
///
/// The frame cannot be encoded, or its line would reach [`MAX_FRAME_BYTES`].
pub fn encode(frame: &PresentationFrame) -> Result<Vec<u8>, FrameError> {
    let mut line = serde_json::to_vec(&frame_object(frame)?).map_err(malformed)?;
    if line.len() >= MAX_FRAME_BYTES {
        return Err(FrameError::Oversize(line.len()));
    }
    line.push(b'\n');
    Ok(line)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "a `map_err` callback takes the error by value"
)]
fn malformed(error: serde_json::Error) -> FrameError {
    FrameError::Malformed(error.to_string())
}

/// `frame` as the JSON object its line carries.
fn frame_object(frame: &PresentationFrame) -> Result<Value, FrameError> {
    let mut object = Map::new();
    object.insert("kind".to_owned(), Value::from(frame.body.kind()));
    object.insert("gen".to_owned(), Value::from(frame.generation));
    object.insert("rev".to_owned(), Value::from(frame.rev));
    if let Some((key, value)) = frame.body.payload().map_err(malformed)? {
        object.insert(key.to_owned(), value);
    }
    if let Body::Name(PresentationName {
        automatic: Some(automatic),
        ..
    }) = &frame.body
    {
        object.insert(AUTOMATIC_NAME.to_owned(), Value::from(automatic.as_str()));
    }
    Ok(Value::Object(object))
}

/// Decodes one line, without its newline.
///
/// # Errors
///
/// The line is over [`MAX_FRAME_BYTES`], or not a frame: what was wrong rides [`FrameError::Malformed`].
pub fn decode(line: &[u8]) -> Result<PresentationFrame, FrameError> {
    if line.len() > MAX_FRAME_BYTES {
        return Err(FrameError::Oversize(line.len()));
    }
    let value: Value = serde_json::from_slice(line).map_err(|error| FrameError::Malformed(error.to_string()))?;
    frame_of(value)
}

fn frame_of(value: Value) -> Result<PresentationFrame, FrameError> {
    let Value::Object(mut object) = value else {
        return Err(FrameError::Malformed("a frame is a JSON object".to_owned()));
    };
    let generation = integer(&object, "gen")?;
    let rev = integer(&object, "rev")?;
    let kind = match object.get("kind") {
        Some(Value::String(kind)) => kind.clone(),
        Some(_) => return Err(FrameError::Malformed("kind: expected a string".to_owned())),
        None => return Err(FrameError::Malformed("missing kind".to_owned())),
    };
    let body = body(&kind, &mut object)?;
    Ok(PresentationFrame { generation, rev, body })
}

fn integer(object: &Map<String, Value>, key: &str) -> Result<i64, FrameError> {
    match object.get(key) {
        Some(value) => value
            .as_i64()
            .ok_or_else(|| FrameError::Malformed(format!("{key}: expected an integer"))),
        None => Err(FrameError::Malformed(format!("missing {key}"))),
    }
}

/// The payload under `key`, which must be there.
fn required<T: DeserializeOwned>(object: &mut Map<String, Value>, key: &str) -> Result<T, FrameError> {
    let value = object
        .remove(key)
        .ok_or_else(|| FrameError::Malformed(format!("missing {key}")))?;
    serde_json::from_value(value).map_err(|error| FrameError::Malformed(format!("{key}: {error}")))
}

/// The payload under `key`, absent or `null` reading as `None`.
fn optional<T: DeserializeOwned>(object: &mut Map<String, Value>, key: &str) -> Result<Option<T>, FrameError> {
    match object.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value)
            .map(Some)
            .map_err(|error| FrameError::Malformed(format!("{key}: {error}"))),
    }
}

fn body(kind: &str, object: &mut Map<String, Value>) -> Result<Body, FrameError> {
    Ok(match kind {
        "hello" => Body::Hello(required(object, "hello")?),
        "ping" => Body::Ping,
        "ack" => Body::Ack,
        "snapshot" => Body::Snapshot(required(object, "snapshot")?),
        "status" => Body::Status(optional(object, "status")?),
        "context" => Body::Context(optional(object, "context")?),
        "info" => Body::Info(optional(object, "info")?),
        super::hub::NAME_KIND => Body::Name(PresentationName {
            name: required(object, "name")?,
            automatic: optional(object, AUTOMATIC_NAME)?,
        }),
        "rename" => Body::Rename(required(object, "rename")?),
        "rename.result" => Body::RenameResult(required(object, "rename")?),
        "layout" => Body::Layout(
            object
                .get("layout")
                .map_or_else(PresentationLayout::invalid, PresentationLayout::lossy),
        ),
        "hud" => Body::Hud(optional(object, "hud")?),
        "notify" => Body::Notify(required(object, "notify")?),
        "message" => Body::Message(required(object, "message")?),
        "mail" => Body::Mail(required(object, "mail")?),
        super::hub::COMPANIONS_KIND => Body::Companions(required(object, "companions")?),
        super::hub::PROGRESS_KIND => Body::Progress(required(object, "progress")?),
        super::hub::JOB_PROGRESS_KIND => Body::JobProgress(required(object, "progress")?),
        "sound" => Body::Sound(required(object, "sound")?),
        super::hub::URL_OPEN_KIND => Body::UrlOpen(required(object, "url")?),
        "presenter.acquire" => Body::PresenterAcquire,
        "presenter.granted" => Body::PresenterGranted,
        "presenter.refused" => Body::PresenterRefused,
        "presenter.vacant" => Body::PresenterVacant,
        super::hub::LEAD_REPORT_KIND => Body::LeadReport(required(object, "lead")?),
        super::hub::LEAD_DEVICE_KIND => Body::LeadDevices(required(object, "devices")?),
        super::hub::VIEW_REPORT_KIND => Body::ViewReport(required(object, "view")?),
        super::hub::HELD_QUESTION_KIND => Body::HeldPanes(required(object, "held")?),
        "question.handback" => Body::HandBack(required(object, "handback")?),
        super::hub::APPEARANCE_KIND => Body::Appearance(required(object, "appearance")?),
        super::hub::ENDED_KIND => Body::Ended,
        "ask.request" => Body::AskRequest(required(object, "ask")?),
        "ask.resolve" => Body::AskResolve(required(object, "ask")?),
        "ask.rejected" => Body::AskRejected(required(object, "ask")?),
        "ask.dismiss" => Body::AskDismiss(required(object, "ask")?),
        "pick.request" => Body::PickRequest(required(object, "pick")?),
        "pick.resolve" => Body::PickResolve(required(object, "pick")?),
        "pick.rejected" => Body::PickRejected(required(object, "pick")?),
        "pick.dismiss" => Body::PickDismiss(required(object, "pick")?),
        "overlay.request" => Body::OverlayRequest(required(object, "overlay")?),
        "overlay.rejected" => Body::OverlayRejected(required(object, "overlay")?),
        "overlay.close" => Body::OverlayClose(required(object, "overlay")?),
        "overlay.resize" => Body::OverlayResize(required(object, "overlay")?),
        "overlay.closed" => Body::OverlayClosed(required(object, "overlay")?),
        "page.request" => Body::PageRequest(required(object, "page")?),
        "page.rejected" => Body::PageRejected(required(object, "page")?),
        "page.close" => Body::PageClose(required(object, "page")?),
        "page.closed" => Body::PageClosed(required(object, "page")?),
        super::hub::PAGE_DETACHED_KIND => Body::PageDetached(required(object, "page")?),
        "page.command" => Body::PageCommand(required(object, "page")?),
        "page.state" => Body::PageState(required(object, "page")?),
        "page.result" => Body::PageResult(required(object, "page")?),
        super::hub::COMPANION_PAGE_KIND => Body::CompanionPage(required(object, "companion")?),
        "pane.respawn" => Body::Respawn(required(object, "respawn")?),
        "agent" => Body::Agent(required(object, "agent")?),
        super::hub::LINK_CLICK_KIND => Body::LinkClick(required(object, "link")?),
        "link.refused" => Body::LinkRefused(required(object, "link")?),
        super::hub::LINK_SNAPSHOT_KIND => Body::LinkSnapshot(required(object, "link")?),
        super::status_clear::STATUS_CLEAR_KIND => Body::StatusClear(required(object, "status")?),
        super::status_clear::STATUS_SEEN_KIND => Body::StatusSeen(required(object, "status")?),
        "pending.chunk" => Body::PendingChunk(required(object, "pending")?),
        "pending.commit" => Body::PendingCommit,
        super::hub::PANE_INPUT_KIND => Body::Input(required(object, "input")?),
        other => Body::Unknown(other.to_owned()),
    })
}

/// The version both sides speak, or `None` when the peer's is not a version at all.
#[must_use]
pub fn negotiated_version(ours: i64, theirs: i64) -> Option<i64> {
    (ours >= 1 && theirs >= 1).then(|| ours.min(theirs))
}

#[cfg(test)]
#[path = "frames_text_tests.rs"]
mod text_tests;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::persist::settings::LinkOpenMode;
    use crate::remote::link_click::RemoteLinkRefusal;

    fn pane() -> PresentationPane {
        PresentationPane::Identity(Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap())
    }

    fn status() -> PresentationStatus {
        PresentationStatus {
            status: AgentStatus::Blocked,
            blink: true,
            color: Some("#ff8800".to_owned()),
            shape: Some(StatusShape::Diamond),
            pane: Some(pane()),
            changed_at: Some(1_789_000_000.0),
            auto_reset: None,
            active_panes: None,
        }
    }

    fn hud() -> PresentationHud {
        let mut spec = HudSpec::new("deploying");
        spec.hide_after = Some(10.0);
        PresentationHud {
            spec,
            pane: None,
            generation: 4,
            remaining: Some(7.5),
        }
    }

    fn pane_hud() -> PresentationHud {
        PresentationHud {
            spec: HudSpec::new("deploying"),
            pane: Some(pane()),
            generation: 5,
            remaining: None,
        }
    }

    fn ask() -> PendingAsk {
        PendingAsk {
            id: "a1".to_owned(),
            title: "deploy?".to_owned(),
            message: Some("to prod".to_owned()),
            buttons: vec![AskButton {
                id: "y".to_owned(),
                label: "Yes".to_owned(),
                hotkey: Some("y".to_owned()),
            }],
            default_id: Some("y".to_owned()),
            destructive_id: None,
            style: AskStyle::Gui,
            align: AskAlignment::Center,
            width: Some(40),
            anchor: None,
            form: None,
            cancel_id: None,
        }
    }

    fn change(size: Option<i64>) -> PresentationOverlayChange {
        PresentationOverlayChange {
            width: None,
            height: None,
            job: "j1".to_owned(),
            size_percent: size,
        }
    }

    fn reference() -> PresentationAskRef {
        PresentationAskRef {
            id: "a1".to_owned(),
            owner: 3,
            offer: None,
        }
    }

    #[test]
    fn a_desktops_hello_names_no_device_on_the_wire_and_an_unknown_device_is_left_out_on_read() {
        let hello = |device: Option<&str>| PresentationHello {
            version: 1,
            kinds: Vec::new(),
            mode: PresentationMode::Mirror,
            device: device.map(str::to_owned),
        };
        assert_eq!(
            serde_json::to_value(hello(None)).unwrap(),
            json!({"version": 1, "kinds": [], "mode": "mirror"})
        );
        assert_eq!(serde_json::to_value(hello(Some("iphone"))).unwrap()["device"], "iphone");
        let pane = Uuid::from_u128(3);
        let devices = PresentationLeadDevices {
            panes: BTreeMap::from([
                (uuid_string(pane), "android".to_owned()),
                (uuid_string(Uuid::nil()), "toaster".to_owned()),
                ("no uuid".to_owned(), "iphone".to_owned()),
            ]),
        };
        assert_eq!(
            devices.devices(),
            BTreeMap::from([(pane, super::super::device::PresentationDevice::Android)])
        );
    }

    /// Upstream's `PresentationFramesTests.frames`.
    fn bodies() -> Vec<Body> {
        let mut bodies = state_bodies();
        bodies.extend(held_question_bodies());
        bodies.extend(work_bodies());
        bodies
    }

    fn held_question_bodies() -> Vec<Body> {
        let held = PresentationHeldPanes {
            panes: vec![Uuid::nil()],
        };
        vec![
            Body::HeldPanes(held.clone()),
            Body::HeldPanes(PresentationHeldPanes::default()),
            Body::HandBack(PresentationHandBack { pane: Uuid::nil() }),
            Body::Snapshot(PresentationSnapshot {
                held_panes: Some(Box::new(held)),
                ..PresentationSnapshot::default()
            }),
        ]
    }

    /// The hello, keepalive and presentation-state frames.
    fn state_bodies() -> Vec<Body> {
        vec![
            Body::Progress(PresentationProgress {
                pane: Uuid::nil(),
                state: Some("set".to_owned()),
                percent: Some(42),
                remaining: 14.5,
            }),
            Body::LeadDevices(PresentationLeadDevices {
                panes: BTreeMap::from([(uuid_string(Uuid::nil()), "toaster".to_owned())]),
            }),
            Body::ViewReport(PresentationViewReport {
                panes: vec![Uuid::nil()],
                in_use: Some(false),
            }),
            Body::Appearance(PresentationAppearance {
                foreground: Some("#ffffff".to_owned()),
                background: Some("#000000".to_owned()),
                cursor: Some("gold".to_owned()),
                palette: vec!["#010203".to_owned()],
                cursor_style: Some("bar".to_owned()),
                cursor_blink: Some(false),
            }),
            Body::JobProgress(PresentationJobProgress {
                job: "J1".to_owned(),
                state: None,
                percent: None,
                remaining: 0.0,
            }),
            Body::Hello(PresentationHello {
                version: 1,
                kinds: vec!["status".to_owned(), "hud".to_owned(), "notify".to_owned()],
                mode: PresentationMode::Mirror,
                device: None,
            }),
            Body::Ping,
            Body::Ack,
            Body::Snapshot(PresentationSnapshot {
                status: Some(status()),
                hud: Some(hud()),
                ..PresentationSnapshot::default()
            }),
            Body::Snapshot(PresentationSnapshot::default()),
            Body::Status(Some(status())),
            Body::Status(None),
            Body::Status(Some(PresentationStatus {
                status: AgentStatus::Active,
                blink: false,
                color: None,
                shape: None,
                pane: Some(PresentationPane::Scratch),
                auto_reset: None,
                changed_at: None,
                active_panes: None,
            })),
            Body::Hud(Some(hud())),
            Body::Hud(None),
            Body::Hud(Some(pane_hud())),
            Body::Snapshot(PresentationSnapshot {
                hud: Some(pane_hud()),
                ..PresentationSnapshot::default()
            }),
            Body::Snapshot(PresentationSnapshot {
                respawns: Some(respawns()),
                ..PresentationSnapshot::default()
            }),
            Body::Respawn(respawns()),
            Body::Agent(agent(Some("claude"))),
            Body::Agent(agent(None)),
            Body::CompanionPage(PresentationCompanion {
                session: "0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23".to_owned(),
            }),
            Body::Notify(PresentationNotify {
                title: "build".to_owned(),
                body: "done".to_owned(),
                pane: Some(pane()),
                source: "control".to_owned(),
            }),
        ]
    }

    /// The presenter's frames and the work handed to it.
    fn work_bodies() -> Vec<Body> {
        vec![
            Body::Hello(PresentationHello {
                version: 1,
                kinds: vec!["status".to_owned()],
                mode: PresentationMode::Presenter,
                device: None,
            }),
            Body::PresenterAcquire,
            Body::PresenterGranted,
            Body::PresenterRefused,
            Body::PresenterVacant,
            Body::LeadReport(PresentationLeadReport {
                leaders: vec![Uuid::new_v4()],
            }),
            Body::LeadReport(PresentationLeadReport::default()),
            Body::Ended,
            Body::AskRequest(PresentationAsk::new(&ask(), Some(pane()), 3)),
            Body::AskResolve(answer("a1", Some("y"), None, None)),
            Body::AskResolve(answer("a1", None, None, None)),
            Body::AskRejected(reference()),
            Body::AskDismiss(reference()),
            Body::Context(Some("PR #517".to_owned())),
            Body::Context(None),
            Body::Snapshot(PresentationSnapshot {
                context: Some("PR #517".to_owned()),
                ..PresentationSnapshot::default()
            }),
            Body::Snapshot(PresentationSnapshot {
                name: Some("Fix Linux".to_owned()),
                ..PresentationSnapshot::default()
            }),
            Body::Layout(PresentationLayout {
                panes: vec![Uuid::new_v4(), Uuid::new_v4()],
                primary: Uuid::nil(),
                axis: Some("vertical".to_owned()),
                shown: true,
                scratch: None,
                scratch_shown: None,
            }),
            Body::Sound(PresentationSound {
                name: Some("Glass".to_owned()),
            }),
            Body::Sound(PresentationSound { name: None }),
            Body::UrlOpen(PresentationUrlOpen {
                url: "http://localhost:8791/a?b=1#c".to_owned(),
            }),
            Body::AskRequest(PresentationAsk::new(&form_ask(), None, 3)),
            Body::AskResolve(answer("a2", Some("ok"), Some(" mine "), Some(&["a"]))),
            Body::AskRequest(PresentationAsk::new(
                &PendingAsk {
                    form: Some(AskForm::Input(AskInputForm {
                        mode: AskInputMode::Multiline,
                        value: "v".to_owned(),
                        placeholder: Some("name".to_owned()),
                    })),
                    cancel_id: Some("y".to_owned()),
                    ..ask()
                },
                Some(pane()),
                3,
            )),
            Body::AskResolve(answer("a1", Some("y"), Some("é \"q\"\nb"), None)),
        ]
        .into_iter()
        .chain(name_bodies())
        .chain(overlay_bodies())
        .chain(link_bodies())
        .chain(page_bodies())
        .collect()
    }

    fn name_bodies() -> Vec<Body> {
        vec![
            Body::Name(PresentationName::shown("Fix Linux")),
            Body::Name(PresentationName::shown("")),
            Body::Name(PresentationName {
                name: String::new(),
                automatic: Some("api".to_owned()),
            }),
            Body::Rename(PresentationRename {
                id: 4,
                name: "api".to_owned(),
            }),
            Body::RenameResult(PresentationRenameResult {
                id: 4,
                name: Some(String::new()),
                automatic_name: Some("api".to_owned()),
                error: None,
            }),
            Body::RenameResult(PresentationRenameResult {
                id: 5,
                error: Some("refused".to_owned()),
                ..PresentationRenameResult::default()
            }),
        ]
    }

    /// The program overlays handed to the presenter, and the pending set a headless origin offers it.
    fn overlay_bodies() -> Vec<Body> {
        vec![
            Body::OverlayRequest(PresentationOverlay {
                width: None,
                height: None,
                job: "j1".to_owned(),
                pane: Some(pane()),
                size_percent: Some(60),
                background_color: Some("#102030".to_owned()),
                follow: true,
                wait: true,
                token: Some("t1".to_owned()),
            }),
            Body::OverlayRequest(PresentationOverlay {
                width: None,
                height: None,
                job: "j1".to_owned(),
                pane: None,
                size_percent: None,
                background_color: None,
                follow: false,
                wait: false,
                token: None,
            }),
            Body::PendingChunk(PresentationPendingChunk {
                index: 0,
                data: "W10=".to_owned(),
            }),
            Body::PendingCommit,
            Body::OverlayRejected(change(None)),
            Body::OverlayClose(change(None)),
            Body::OverlayResize(change(Some(40))),
            Body::OverlayClosed(change(None)),
        ]
    }

    fn link_bodies() -> [Body; 2] {
        [
            Body::LinkClick(PresentationLinkClick::new(
                "src/main.py:42",
                Uuid::nil(),
                LinkOpenMode::Overlay95,
            )),
            Body::LinkRefused(PresentationLinkRefusal {
                reason: RemoteLinkRefusal::NotFound,
                click: None,
            }),
        ]
    }

    fn page_request(id: &str, source: PresentationPageSource, pane: Option<PresentationPane>) -> PresentationPage {
        PresentationPage {
            width: None,
            height: None,
            page: id.to_owned(),
            token: format!("t-{id}"),
            source,
            identity: "index.html".to_owned(),
            chromeless: pane.is_some(),
            javascript: true,
            navigation: pane.is_none(),
            browse: false,
            persistent: pane.is_none(),
            background_color: pane.map(|_| "#102030".to_owned()),
            pane,
            size_percent: pane.is_none().then_some(80),
            follow: pane.is_none(),
            markdown_links: None,
            text_log: None,
            text_seed: None,
            offer: None,
            accept_files: None,
        }
    }

    /// The main pane running `name`, or nothing.
    fn agent(name: Option<&str>) -> PresentationAgent {
        PresentationAgent {
            pane: pane(),
            agent: name.map(str::to_owned),
            conversation_id: name.map(|_| "aaaa".to_owned()),
        }
    }

    fn respawns() -> PresentationRespawns {
        PresentationRespawns {
            epoch: "e1".to_owned(),
            generations: [("ngterm-a".to_owned(), 2)].into(),
        }
    }

    fn page_state(hidden: bool) -> PresentationPageState {
        let shown = PageShown {
            title: Some("Review".to_owned()),
            address: Some("/Users/u/docs/b.html".to_owned()),
            load: HtmlLoadState::Loaded,
            error: None,
            can_go_back: true,
            can_go_forward: false,
        };
        PresentationPageState::new("p1", shown, hidden, 8)
    }

    fn image_source() -> PresentationPageSource {
        PresentationPageSource::Image {
            path: "/tmp/shot.png".to_owned(),
            width: 1600,
            height: 900,
        }
    }

    fn text_source(line: Option<i64>) -> PresentationPageSource {
        PresentationPageSource::Text {
            path: "/tmp/src/main.go".to_owned(),
            line,
        }
    }

    fn document_source() -> PresentationPageSource {
        PresentationPageSource::Document {
            path: "/tmp/pr.html".to_owned(),
        }
    }

    fn pdf_source() -> PresentationPageSource {
        PresentationPageSource::Pdf {
            path: "/tmp/r.pdf".to_owned(),
        }
    }

    /// Upstream's page frames in `PresentationFramesTests.frames`, the content sources (#891, #917) and a merging
    /// resize with them.
    fn page_bodies() -> Vec<Body> {
        let url = PresentationPageSource::Url {
            address: "https://example.com/review/42?token=abc&x=1#top".to_owned(),
        };
        let granted = PresentationPageSource::File {
            path: "/Users/u/docs/index.html".to_owned(),
            grant_root: Some("/Users/u/docs".to_owned()),
        };
        let bare = PresentationPageSource::File {
            path: "/tmp/r.html".to_owned(),
            grant_root: None,
        };
        let command = |seq: i64, action: PresentationPageAction, size_percent: Option<i64>| {
            Body::PageCommand(PresentationPageCommand {
                width: None,
                height: None,
                page: "p1".to_owned(),
                seq,
                action,
                size_percent,
                merge: None,
                toggle: None,
                query: None,
                step: None,
                file: None,
            })
        };
        vec![
            Body::PageRequest(page_request("p1", url, None)),
            Body::PageRequest(page_request("p2", granted, Some(pane()))),
            Body::PageRequest(page_request("p3", bare, None)),
            Body::PageRejected(PresentationPageChange {
                reason: Some("slot taken".to_owned()),
                ..PresentationPageChange::page("p1")
            }),
            Body::PageClose(PresentationPageChange::page("p1")),
            Body::PageClosed(PresentationPageChange::page("p1")),
            Body::PageDetached(PresentationPageChange::page("p1")),
            command(7, PresentationPageAction::Resize, Some(50)),
            command(8, PresentationPageAction::ReloadCurrent, None),
            match command(9, PresentationPageAction::Resize, Some(95)) {
                Body::PageCommand(resize) => Body::PageCommand(PresentationPageCommand {
                    height: Some(300),
                    merge: Some(true),
                    ..resize
                }),
                other => other,
            },
            Body::PageRequest(page_request("p5", image_source(), None)),
            Body::PageRequest(page_request(
                "p6",
                PresentationPageSource::Markdown {
                    path: "/tmp/notes/README.md".to_owned(),
                },
                Some(pane()),
            )),
            Body::PageRequest(page_request("p7", text_source(Some(42)), None)),
            Body::PageRequest(page_request("p8", text_source(None), None)),
            Body::PageRequest(PresentationPage {
                markdown_links: Some(crate::html::markdown_page::MarkdownLinkGrant {
                    path: "/tmp/notes/README.md".to_owned(),
                    root: "/tmp/notes".to_owned(),
                }),
                ..page_request(
                    "p10",
                    PresentationPageSource::Markdown {
                        path: "/tmp/notes/README.md".to_owned(),
                    },
                    None,
                )
            }),
            Body::PageRequest(page_request("p9", document_source(), None)),
            Body::PageRequest(page_request("p12", pdf_source(), None)),
            Body::PageState(page_state(true)),
            Body::PageState(PresentationPageState::new("p1", PageShown::default(), false, 0)),
        ]
    }

    /// Upstream's form frame: a checkbox list with a free-form row.
    fn form_ask() -> PendingAsk {
        PendingAsk {
            id: "a2".to_owned(),
            title: "pick".to_owned(),
            message: None,
            buttons: vec![button("ok")],
            default_id: None,
            destructive_id: None,
            style: AskStyle::Terminal,
            align: AskAlignment::Right,
            width: None,
            anchor: None,
            form: Some(AskForm::Choices(AskChoiceForm {
                multiple: true,
                other: Some("Other".to_owned()),
                ..AskChoiceForm::new(vec![choice("a")])
            })),
            cancel_id: None,
        }
    }

    fn button(id: &str) -> AskButton {
        AskButton {
            id: id.to_owned(),
            label: id.to_uppercase(),
            hotkey: None,
        }
    }

    fn choice(id: &str) -> AskChoice {
        AskChoice {
            id: id.to_owned(),
            label: id.to_uppercase(),
            subtitle: None,
        }
    }

    fn answer(id: &str, button: Option<&str>, text: Option<&str>, selected: Option<&[&str]>) -> PresentationAskAnswer {
        PresentationAskAnswer {
            id: id.to_owned(),
            owner: 3,
            button: button.map(str::to_owned),
            text: text.map(str::to_owned),
            selected: selected.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect()),
            offer: None,
        }
    }

    /// An ask titled `t` answering with `buttons` and showing `form`.
    fn sized_ask(buttons: Vec<AskButton>, form: AskForm) -> PresentationAsk {
        PresentationAsk::new(
            &PendingAsk {
                id: "a".to_owned(),
                title: "t".to_owned(),
                message: None,
                buttons,
                form: Some(form),
                ..form_ask()
            },
            None,
            1,
        )
    }

    /// The encoded length of `body` under the counters `counter`.
    fn encoded_len(body: Body, counter: i64) -> usize {
        encode(&PresentationFrame {
            generation: counter,
            rev: counter,
            body,
        })
        .unwrap()
        .len()
    }

    fn widest_text() -> String {
        "\"".repeat(AskInputForm::MAX_TEXT_BYTES)
    }

    fn sized_frames() -> [(&'static str, &'static str, Value); 4] {
        [
            (
                "overlay.request",
                "overlay",
                json!({"job": "j1", "sizePercent": 60, "follow": false, "wait": false}),
            ),
            ("overlay.resize", "overlay", json!({"job": "j1", "sizePercent": 60})),
            (
                "page.request",
                "page",
                json!({"page": "p1", "token": "t1", "source": {"url": {"_0": "https://example.com/"}},
                "identity": "example.com", "chromeless": false, "javascript": false, "navigation": true,
                "browse": false, "persistent": false, "sizePercent": 60, "follow": false}),
            ),
            (
                "page.command",
                "page",
                json!({"page": "p1", "seq": 1, "action": "resize", "sizePercent": 60}),
            ),
        ]
    }

    fn sized_frame_points(body: &Body) -> crate::model::OverlayPointSize {
        match body {
            Body::OverlayRequest(frame) => frame.points(),
            Body::OverlayResize(frame) => frame.points(),
            Body::PageRequest(frame) => frame.points(),
            Body::PageCommand(frame) => frame.points(),
            other => panic!("not a sized frame: {other:?}"),
        }
    }

    /// Upstream's `aMessageFrameCarriesPaneSenderAndIDButNoBody`.
    #[test]
    fn a_message_frame_carries_pane_sender_and_id_but_no_body() {
        let (pane, id) = (Uuid::new_v4(), Uuid::new_v4());
        for from in [Some("S:P".to_owned()), None] {
            let frame = PresentationFrame {
                generation: 1,
                rev: 2,
                body: Body::Message(PresentationMessage {
                    pane,
                    from: from.clone(),
                    message_id: id,
                }),
            };
            let bytes = encode(&frame).unwrap();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            let mut expected = json!({"pane": uuid_string(pane), "messageID": uuid_string(id)});
            if let Some(from) = &from {
                expected["from"] = json!(from);
            }
            assert_eq!(
                (value["kind"].clone(), value["message"].clone()),
                (json!("message"), expected)
            );
            assert_eq!(decode(&bytes[..bytes.len() - 1]).unwrap(), frame);
        }
    }

    /// Upstream's `aCompanionsFrameAndSnapshotCarryTheMembersInOrderWithTheirKinds` and
    /// `aSnapshotFromAnOriginWithoutCompanionsDecodesWithNone`.
    #[test]
    fn a_companions_frame_and_snapshot_carry_the_members_in_order_with_their_kinds() {
        let (terminal, page) = (Uuid::new_v4(), Uuid::new_v4());
        let companions = PresentationCompanions {
            members: vec![
                PresentationCompanionMember {
                    id: page,
                    kind: CompanionMemberKind::Page,
                },
                PresentationCompanionMember {
                    id: terminal,
                    kind: CompanionMemberKind::Terminal,
                },
            ],
        };
        let frame = PresentationFrame {
            generation: 1,
            rev: 2,
            body: Body::Companions(companions),
        };
        let bytes = encode(&frame).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains(r#""kind":"companions""#), "{text}");
        assert!(
            text.contains(&format!(r#"{{"id":"{}","kind":"page"}}"#, uuid_string(page))),
            "{text}"
        );
        assert_eq!(decode(&bytes[..bytes.len() - 1]).unwrap(), frame);
        let snapshot = PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::Snapshot(PresentationSnapshot {
                companions: Some(PresentationCompanions::default()),
                ..PresentationSnapshot::default()
            }),
        };
        let bytes = encode(&snapshot).unwrap();
        assert_eq!(decode(&bytes[..bytes.len() - 1]).unwrap(), snapshot);
        assert!(super::super::hub::SUPPORTED_KINDS.contains(&super::super::hub::COMPANIONS_KIND));
        let older = decode(br#"{"kind":"snapshot","gen":1,"rev":1,"snapshot":{"context":"PR #517"}}"#).unwrap();
        let Body::Snapshot(snapshot) = older.body else {
            panic!("{older:?}")
        };
        assert_eq!(snapshot.companions, None);
    }

    /// Upstream's `aMailFrameAndSnapshotCarryCountsAsAnObjectKeyedByPane` and
    /// `aSnapshotFromAnOriginWithoutMailDecodesWithNone`.
    #[test]
    fn a_status_carries_its_working_panes_and_an_older_origins_has_none() {
        let working = PresentationStatus {
            active_panes: Some(vec![pane(), PresentationPane::Scratch]),
            ..status()
        };
        let frame = PresentationFrame {
            generation: 1,
            rev: 2,
            body: Body::Status(Some(working)),
        };
        let bytes = encode(&frame).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            value["status"]["activePanes"].as_array().map(Vec::len),
            Some(2),
            "{value}"
        );
        assert_eq!(decode(&bytes[..bytes.len() - 1]).unwrap(), frame);
        let older = PresentationFrame {
            generation: 1,
            rev: 2,
            body: Body::Status(Some(status())),
        };
        let value: Value = serde_json::from_slice(&encode(&older).unwrap()).unwrap();
        assert!(value["status"].get("activePanes").is_none(), "{value}");
    }

    #[test]
    fn a_mail_frame_and_snapshot_carry_counts_keyed_by_pane_and_an_older_snapshot_has_none() {
        let (pane, quiet) = (Uuid::new_v4(), Uuid::new_v4());
        let mail = PresentationMail::counted([(pane, 2), (quiet, 0)]);
        assert_eq!((mail.count(pane), mail.count(quiet)), (Some(2), None));
        let lower = PresentationMail {
            panes: [(pane.hyphenated().to_string(), 3)].into(),
        };
        assert_eq!(lower.count(pane), Some(3), "an origin's key matches in either case");
        let counts = json!({"panes": {uuid_string(pane): 2}});
        for body in [
            Body::Mail(mail.clone()),
            Body::Snapshot(PresentationSnapshot {
                mail: Some(mail.clone()),
                ..PresentationSnapshot::default()
            }),
        ] {
            let frame = PresentationFrame {
                generation: 1,
                rev: 2,
                body,
            };
            let bytes = encode(&frame).unwrap();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            let carried = value.get("mail").or_else(|| value["snapshot"].get("mail"));
            assert_eq!(carried, Some(&counts), "{value}");
            assert_eq!(decode(&bytes[..bytes.len() - 1]).unwrap(), frame);
        }
        let older = decode(br#"{"kind":"snapshot","gen":1,"rev":2,"snapshot":{}}"#).unwrap();
        let Body::Snapshot(snapshot) = older.body else {
            panic!("{older:?}")
        };
        assert_eq!(snapshot.mail, None);
        let encoded: Value = serde_json::from_slice(
            &encode(&PresentationFrame {
                body: Body::Snapshot(snapshot),
                ..older
            })
            .unwrap(),
        )
        .unwrap();
        assert!(encoded["snapshot"].get("mail").is_none(), "{encoded}");
    }

    /// Upstream's `aSizedFrameFromAnOriginWithoutPointSizesDecodesWithNone`, for each sized wire shape.
    #[test]
    fn old_sized_frames_decode_without_points_and_omit_absent_axes() {
        for (kind, key, payload) in sized_frames() {
            let mut value = json!({"kind": kind, "gen": 1, "rev": 2});
            value[key] = payload;
            let frame = decode(&serde_json::to_vec(&value).unwrap()).unwrap();
            assert_eq!(
                sized_frame_points(&frame.body),
                crate::model::OverlayPointSize::default(),
                "{kind}"
            );
            let encoded: Value = serde_json::from_slice(&encode(&frame).unwrap()).unwrap();
            assert!(encoded[key].get("width").is_none(), "{kind}");
            assert!(encoded[key].get("height").is_none(), "{kind}");
        }
    }

    #[test]
    fn sized_frames_round_trip_each_point_axis_and_both() {
        for (kind, key, payload) in sized_frames() {
            for (width, height) in [(Some(320), None), (None, Some(240)), (Some(320), Some(240))] {
                let mut value = json!({"kind": kind, "gen": 1, "rev": 2});
                value[key] = payload.clone();
                value[key]["width"] = json!(width);
                value[key]["height"] = json!(height);
                let frame = decode(&serde_json::to_vec(&value).unwrap()).unwrap();
                assert_eq!(
                    sized_frame_points(&frame.body),
                    crate::model::OverlayPointSize { width, height },
                    "{kind}"
                );
                let bytes = encode(&frame).unwrap();
                let encoded: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    encoded[key].get("width"),
                    width.as_ref().map(|_| &value[key]["width"]),
                    "{kind}"
                );
                assert_eq!(
                    encoded[key].get("height"),
                    height.as_ref().map(|_| &value[key]["height"]),
                    "{kind}"
                );
                assert_eq!(decode(&bytes[..bytes.len() - 1]).unwrap(), frame, "{kind}");
            }
        }
    }

    #[test]
    fn a_pages_offer_travels_both_ways_and_is_left_out_without_one() {
        let url = PresentationPageSource::Url {
            address: "https://example.com/".to_owned(),
        };
        let bodies = |offer: Option<i64>| {
            let change = PresentationPageChange {
                offer,
                ..PresentationPageChange::page("p1")
            };
            [
                Body::PageRequest(PresentationPage {
                    offer,
                    ..page_request("p1", url.clone(), None)
                }),
                Body::PageState(PresentationPageState {
                    offer,
                    ..page_state(false)
                }),
                Body::PageClosed(change),
                Body::PageResult(PresentationPageResult {
                    page: "p1".to_owned(),
                    seq: 1,
                    ok: true,
                    text: None,
                    error: None,
                    state: None,
                    offer,
                }),
            ]
        };
        for offer in [Some(7), None] {
            for body in bodies(offer) {
                let line = encode(&PresentationFrame {
                    generation: 1,
                    rev: 1,
                    body: body.clone(),
                })
                .unwrap();
                let sent: serde_json::Value = serde_json::from_slice(&line).unwrap();
                assert_eq!(sent["page"].get("offer"), offer.map(|offer| json!(offer)).as_ref());
                assert_eq!(decode(&line[..line.len() - 1]).unwrap().body, body);
            }
        }
    }

    /// Upstream's `aMarkdownPageFromAnOriginWithoutLinkGrantsDecodesWithNone` and `aPageWithoutALinkGrantSendsNoGrantKey`:
    /// the grant is an optional `markdownLinks` object of its path and root.
    #[test]
    fn a_link_grant_travels_as_an_optional_object() {
        let older = br#"{"kind":"page.request","gen":1,"rev":1,"page":{"page":"p1","token":"t1","source":{"markdown":{"path":"/tmp/a.md"}},"identity":"a.md","chromeless":false,"javascript":false,"navigation":true,"browse":false,"persistent":false,"follow":false}}"#;
        let Body::PageRequest(page) = decode(older).unwrap().body else {
            panic!("a page request");
        };
        assert_eq!(page.markdown_links, None);
        let linked = PresentationPage {
            markdown_links: Some(crate::html::markdown_page::MarkdownLinkGrant {
                path: "/tmp/a.md".to_owned(),
                root: "/tmp".to_owned(),
            }),
            ..page
        };
        let line = encode(&PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::PageRequest(linked.clone()),
        })
        .unwrap();
        let sent: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(
            sent["page"]["markdownLinks"],
            json!({"path": "/tmp/a.md", "root": "/tmp"})
        );
        assert_eq!(decode(&line[..line.len() - 1]).unwrap().body, Body::PageRequest(linked));
    }

    /// Upstream's accepting page frame: the option travels only when set, and an older origin's frame has none.
    #[test]
    fn a_page_that_accepts_files_says_so_and_an_ordinary_one_sends_no_key() {
        for accepts in [None, Some(true)] {
            let source = PresentationPageSource::File {
                path: "/tmp/drop.html".to_owned(),
                grant_root: None,
            };
            let body = Body::PageRequest(PresentationPage {
                accept_files: accepts,
                ..page_request("p11", source, None)
            });
            let line = encode(&PresentationFrame {
                generation: 1,
                rev: 59,
                body: body.clone(),
            })
            .unwrap();
            let sent: serde_json::Value = serde_json::from_slice(&line).unwrap();
            assert_eq!(
                sent["page"].get("acceptFiles"),
                accepts.map(|accepts| json!(accepts)).as_ref()
            );
            assert_eq!(decode(&line[..line.len() - 1]).unwrap().body, body);
        }
    }

    #[test]
    fn every_frame_survives_a_round_trip() {
        for (rev, body) in (0..).zip(bodies()) {
            let frame = PresentationFrame {
                generation: 1,
                rev,
                body,
            };
            let line = encode(&frame).unwrap();
            assert_eq!(line.last(), Some(&b'\n'));
            assert!(!line[..line.len() - 1].contains(&b'\n'));
            assert_eq!(decode(&line[..line.len() - 1]).unwrap(), frame, "{}", frame.body.kind());
        }
    }

    /// The page frames' keys, as Swift's synthesized coding spells them.
    #[test]
    fn the_page_frames_spell_their_keys_as_upstream() {
        let encoded = |body: Body| -> Value {
            let line = encode(&PresentationFrame {
                generation: 1,
                rev: 1,
                body,
            })
            .unwrap();
            serde_json::from_slice(&line).unwrap()
        };
        let url = PresentationPageSource::Url {
            address: "https://example.com/".to_owned(),
        };
        let request = encoded(Body::PageRequest(page_request("p1", url, None)));
        assert_eq!(request["kind"], "page.request");
        assert_eq!(
            request["page"],
            json!({"page": "p1", "token": "t-p1", "source": {"url": {"_0": "https://example.com/"}},
                "identity": "index.html", "chromeless": false, "javascript": true, "navigation": true,
                "browse": false, "persistent": true, "sizePercent": 80, "follow": true})
        );
        let file = PresentationPageSource::File {
            path: "/tmp/r.html".to_owned(),
            grant_root: None,
        };
        let request = encoded(Body::PageRequest(page_request("p2", file, Some(pane()))));
        assert_eq!(request["page"]["source"], json!({"file": {"path": "/tmp/r.html"}}));
        assert_eq!(request["page"]["pane"], "11111111-2222-3333-4444-555555555555");
        assert_eq!(request["page"]["backgroundColor"], "#102030");
        let command = encoded(Body::PageCommand(PresentationPageCommand {
            width: None,
            height: None,
            page: "p1".to_owned(),
            seq: 3,
            action: PresentationPageAction::ReloadOriginal,
            size_percent: None,
            merge: None,
            toggle: None,
            query: None,
            step: None,
            file: None,
        }));
        assert_eq!(
            command["page"],
            json!({"page": "p1", "seq": 3, "action": "reloadOriginal"})
        );
        let state = encoded(Body::PageState(page_state(false)));
        assert_eq!(
            state["page"],
            json!({"page": "p1", "title": "Review", "address": "/Users/u/docs/b.html", "load": "loaded",
                "canGoBack": true, "canGoForward": false, "hidden": false, "appliedSeq": 8})
        );
        let rejected = encoded(Body::PageRejected(PresentationPageChange::page("p1")));
        assert_eq!(rejected["page"], json!({"page": "p1"}));
    }

    #[test]
    fn a_pdf_source_keeps_swifts_wire_shape() {
        let pdf = pdf_source();
        assert_eq!(
            serde_json::to_value(&pdf).unwrap(),
            json!({"pdf": {"path": "/tmp/r.pdf"}})
        );
        assert!(pdf.is_content() && pdf.uses_channel());
    }

    /// The content sources in Swift's synthesized coding: labeled associated values under the case's name, an absent
    /// line left out; a resize carries `merge` only when asked (upstream's `aResizeCarriesMergeOnlyWhenAsked`).
    #[test]
    fn content_sources_and_a_merging_resize_keep_swifts_wire_shape() {
        let source = |source: PresentationPageSource| -> Value { serde_json::to_value(source).unwrap() };
        assert_eq!(
            source(image_source()),
            json!({"image": {"path": "/tmp/shot.png", "width": 1600, "height": 900}})
        );
        let markdown = PresentationPageSource::Markdown {
            path: "/tmp/a.md".to_owned(),
        };
        assert_eq!(source(markdown.clone()), json!({"markdown": {"path": "/tmp/a.md"}}));
        assert_eq!(
            source(text_source(Some(3))),
            json!({"text": {"path": "/tmp/src/main.go", "line": 3}})
        );
        assert_eq!(source(text_source(None)), json!({"text": {"path": "/tmp/src/main.go"}}));
        let document = PresentationPageSource::Document {
            path: "/tmp/pr.html".to_owned(),
        };
        assert_eq!(source(document.clone()), json!({"document": {"path": "/tmp/pr.html"}}));
        let url = PresentationPageSource::Url {
            address: "https://x.io/".to_owned(),
        };
        let file = PresentationPageSource::File {
            path: "/a.html".to_owned(),
            grant_root: None,
        };
        let forwarded = PresentationPageSource::Forwarded {
            address: "http://127.0.0.1:3000/".to_owned(),
        };
        assert_eq!(
            source(forwarded.clone()),
            json!({"forwarded": {"_0": "http://127.0.0.1:3000/"}})
        );
        assert_eq!(
            serde_json::from_value::<PresentationPageSource>(json!({"forwarded": {"_0": "http://127.0.0.1:3000/"}}))
                .unwrap(),
            forwarded
        );
        for (source, channel, content) in [
            (url, false, false),
            (forwarded, false, false),
            (file, true, false),
            (image_source(), true, true),
            (markdown, true, true),
            (text_source(None), true, true),
            (document, true, true),
        ] {
            assert_eq!(source.uses_channel(), channel, "{source:?}");
            assert_eq!(source.is_content(), content, "{source:?}");
        }
        let resize = |merge: Option<bool>| PresentationPageCommand {
            page: "p1".to_owned(),
            seq: 2,
            action: PresentationPageAction::Resize,
            size_percent: Some(95),
            width: Some(600),
            height: None,
            merge,
            toggle: None,
            query: None,
            step: None,
            file: None,
        };
        let plain = serde_json::to_value(resize(None)).unwrap();
        assert_eq!(
            plain,
            json!({"page": "p1", "seq": 2, "action": "resize", "sizePercent": 95, "width": 600})
        );
        let merged = serde_json::to_value(resize(Some(true))).unwrap();
        assert_eq!(merged["merge"], json!(true));
        let back: PresentationPageCommand = serde_json::from_value(merged).unwrap();
        assert_eq!(back, resize(Some(true)));
    }

    /// The agent frame: the pane by identity, a pane running nothing as an explicit `null`.
    #[test]
    fn the_agent_frame_names_the_pane_and_its_agent() {
        let encoded = |body: Body| -> Value {
            let line = encode(&PresentationFrame {
                generation: 1,
                rev: 1,
                body,
            })
            .unwrap();
            serde_json::from_slice(&line).unwrap()
        };
        assert_eq!(
            encoded(Body::Agent(agent(Some("codex")))),
            json!({"kind": "agent", "gen": 1, "rev": 1, "agent": {"pane": "11111111-2222-3333-4444-555555555555",
                "agent": "codex", "conversationId": "aaaa"}})
        );
        assert_eq!(
            encoded(Body::Agent(agent(None)))["agent"],
            json!({"pane": "11111111-2222-3333-4444-555555555555", "agent": null})
        );
        // an agent a newer origin names still decodes; a frame without its payload is malformed
        let newer = br#"{"kind":"agent","gen":1,"rev":2,"agent":{"pane":"scratch","agent":"gemini"}}"#;
        assert_eq!(
            decode(newer).unwrap().body,
            Body::Agent(PresentationAgent {
                pane: PresentationPane::Scratch,
                agent: Some("gemini".to_owned()),
                conversation_id: None,
            })
        );
        assert!(matches!(
            decode(br#"{"kind":"agent","gen":1,"rev":2}"#),
            Err(FrameError::Malformed(_))
        ));
    }

    /// Upstream's `PresentationFramesTests.pageStateBoundsThePagesOwnStrings`.
    #[test]
    fn page_state_bounds_the_pages_own_strings() {
        let long = "x".repeat(100_000);
        let shown = PageShown {
            title: Some(long.clone()),
            address: Some(long.clone()),
            load: HtmlLoadState::Failed,
            error: Some(long),
            can_go_back: false,
            can_go_forward: false,
        };
        let state = PresentationPageState::new("p1", shown, false, 0);
        let count = |text: &Option<String>| text.as_deref().map(|text| text.chars().count());
        assert_eq!(count(&state.title), Some(PresentationPageState::MAX_TITLE));
        assert_eq!(count(&state.address), Some(PresentationPageState::MAX_ADDRESS));
        assert_eq!(count(&state.error), Some(PresentationPageState::MAX_ERROR));
        let line = encode(&PresentationFrame {
            generation: i64::MAX,
            rev: i64::MAX,
            body: Body::PageState(state),
        })
        .unwrap();
        assert!(line.len() < MAX_FRAME_BYTES);
        let wide = PresentationPageState::new(
            "p1",
            PageShown {
                title: Some("é".repeat(2000)),
                ..PageShown::default()
            },
            false,
            0,
        );
        assert_eq!(
            count(&wide.title),
            Some(PresentationPageState::MAX_TITLE),
            "bounded in characters"
        );
    }

    #[test]
    fn the_wire_spells_ids_and_keys_as_upstream() {
        let frame = PresentationFrame {
            generation: 2,
            rev: 7,
            body: Body::AskRequest(PresentationAsk::new(&ask(), Some(pane()), 3)),
        };
        let line = encode(&frame).unwrap();
        let value: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(value["kind"], "ask.request");
        assert_eq!(value["ask"]["pane"], "11111111-2222-3333-4444-555555555555");
        assert_eq!(value["ask"]["defaultID"], "y");
        assert_eq!(value["ask"]["style"], "gui");
        assert!(value["ask"].get("destructiveID").is_none());
        let none = encode(&PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::Status(None),
        })
        .unwrap();
        assert_eq!(none, b"{\"kind\":\"status\",\"gen\":1,\"rev\":1}\n");
        let marker = encode(&PresentationFrame {
            generation: 1,
            rev: 2,
            body: Body::Sound(PresentationSound { name: None }),
        })
        .unwrap();
        assert_eq!(marker, b"{\"kind\":\"sound\",\"gen\":1,\"rev\":2,\"sound\":{}}\n");
    }

    #[test]
    fn a_form_request_spells_its_keys_as_upstream() {
        let line = encode(&PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::AskRequest(PresentationAsk {
                cancel_id: Some("ok".to_owned()),
                ..PresentationAsk::new(&form_ask(), None, 3)
            }),
        })
        .unwrap();
        let value: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(
            value["ask"]["choices"],
            json!({"choices": [{"id": "a", "label": "A"}], "multiple": true, "checked": [], "other": "Other"})
        );
        assert_eq!(value["ask"]["cancelID"], "ok");
        assert!(value["ask"].get("input").is_none());
        let input = sized_ask(
            vec![button("ok")],
            AskForm::Input(AskInputForm::new(AskInputMode::Line)),
        );
        let value = serde_json::to_value(&input).unwrap();
        assert_eq!(value["input"], json!({"mode": "line", "value": ""}));
        assert!(value.get("choices").is_none() && value.get("cancelID").is_none());
        let plain = serde_json::to_value(answer("a", Some("ok"), None, None)).unwrap();
        assert_eq!(plain, json!({"id": "a", "owner": 3, "button": "ok"}));
    }

    /// Upstream's `aChoiceRequestFromAnOriginWithoutTheOtherRowDecodesWithNone`, through a whole request.
    #[test]
    fn a_choice_request_from_an_origin_without_the_other_row_decodes_with_none() {
        let line = br#"{"kind":"ask.request","gen":1,"rev":1,"ask":{"id":"a","title":"t","buttons":[],"style":"gui","align":"right","owner":1,"choices":{"choices":[{"id":"a","label":"A"}],"multiple":false,"checked":[]}}}"#;
        let Body::AskRequest(request) = decode(line).unwrap().body else {
            panic!("not an ask request");
        };
        assert_eq!(request.choices, Some(AskChoiceForm::new(vec![choice("a")])));
        assert!(!request.needs_other_support());
        assert_eq!(
            request.form(),
            Some(AskForm::Choices(AskChoiceForm::new(vec![choice("a")])))
        );
        assert!(request.needs_form_support());
    }

    #[test]
    fn a_request_carrying_both_forms_reads_as_its_text_field() {
        let mut request = sized_ask(
            vec![button("ok")],
            AskForm::Input(AskInputForm::new(AskInputMode::Line)),
        );
        request.choices = Some(AskChoiceForm::new(vec![choice("a")]));
        assert_eq!(
            request.form(),
            Some(AskForm::Input(AskInputForm::new(AskInputMode::Line)))
        );
        let plain = PresentationAsk::new(&ask(), None, 1);
        assert!(!plain.needs_form_support() && !plain.needs_other_support());
        assert_eq!(plain.form(), None);
        let cancel = PresentationAsk {
            cancel_id: Some("y".to_owned()),
            ..plain
        };
        assert!(cancel.needs_form_support(), "a cancel role alone needs the capability");
    }

    /// Upstream's `anInputAskStaysHereWhenItsLongestButtonAndTheReservedTextCannotFitAnAnswer`, the frame half.
    #[test]
    fn an_input_ask_does_not_fit_when_its_longest_button_and_the_reserved_text_cannot_fit_an_answer() {
        let long = AskButton {
            id: "b".repeat(200 * 1024),
            label: "Long".to_owned(),
            hotkey: None,
        };
        let input = sized_ask(
            vec![long.clone()],
            AskForm::Input(AskInputForm::new(AskInputMode::Line)),
        );
        let list = sized_ask(vec![long], AskForm::Choices(AskChoiceForm::new(vec![choice("a")])));
        assert!(!input.fits_frames());
        assert!(list.fits_frames());
    }

    /// Upstream's `aFormAskWhoseFrameIsTooLargeStaysHere`, the frame half.
    #[test]
    fn a_request_over_the_limit_does_not_fit() {
        let mut request = sized_ask(
            vec![button("ok")],
            AskForm::Input(AskInputForm::new(AskInputMode::Line)),
        );
        request.message = Some("m".repeat(MAX_FRAME_BYTES));
        assert!(!request.fits_frames());
    }

    /// Upstream's `aCheckboxOtherAskReservesEveryIDPlusTheWidestText`.
    #[test]
    fn a_checkbox_other_ask_reserves_every_id_plus_the_widest_text() {
        let probe = PresentationAskAnswer {
            id: "a".to_owned(),
            owner: 1,
            button: Some("ok".to_owned()),
            text: Some(widest_text()),
            selected: Some(Vec::new()),
            offer: None,
        };
        let room = MAX_FRAME_BYTES - encoded_len(Body::AskResolve(probe), i64::MAX);
        let ask = |id_length: usize, multiple: bool| {
            let items = (0..2)
                .map(|index| AskChoice {
                    id: format!("{index}{}", "i".repeat(id_length)),
                    label: "L".to_owned(),
                    subtitle: None,
                })
                .collect();
            sized_ask(
                vec![button("ok")],
                AskForm::Choices(AskChoiceForm {
                    multiple,
                    other: Some("Other".to_owned()),
                    ..AskChoiceForm::new(items)
                }),
            )
        };
        assert!(!ask(room / 2, true).fits_frames());
        assert!(ask(room / 2, false).fits_frames());
        assert!(ask(room / 8, true).fits_frames());
    }

    /// Upstream's `slashesInAButtonIDCountAsTheCodecWritesThem`: this encoder, like upstream's, writes `/` bare, so the
    /// request with both ids fits while the answer naming the long button cannot.
    #[test]
    fn slashes_in_a_button_id_count_as_the_codec_writes_them() {
        let slashes = AskButton {
            id: "/".repeat(90 * 1024),
            label: "Slashes".to_owned(),
            hotkey: None,
        };
        let letters = AskButton {
            id: "b".repeat(150 * 1024),
            label: "Letters".to_owned(),
            hotkey: None,
        };
        let request = sized_ask(
            vec![slashes.clone(), letters],
            AskForm::Input(AskInputForm::new(AskInputMode::Line)),
        );
        assert!(fits(Body::AskRequest(request.clone())), "a slash encodes as one byte");
        assert!(!request.fits_frames());
        let line = encode(&PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::AskResolve(answer("a", Some(&slashes.id), None, None)),
        })
        .unwrap();
        assert!(!line.windows(2).any(|pair| pair == b"\\/"));
    }

    /// Upstream's `anAnswerThatFitsOnlyWithShortCountersIsRefused`.
    #[test]
    fn an_answer_that_fits_only_with_short_counters_does_not_fit() {
        let probe = PresentationAskAnswer {
            id: "a".to_owned(),
            owner: 1,
            button: Some(String::new()),
            text: Some(widest_text()),
            selected: None,
            offer: None,
        };
        let slack = MAX_FRAME_BYTES - encoded_len(Body::AskResolve(probe), 0) - 1;
        let id = "b".repeat(slack - 5);
        let request = sized_ask(
            vec![AskButton {
                id: id.clone(),
                label: "B".to_owned(),
                hotkey: None,
            }],
            AskForm::Input(AskInputForm::new(AskInputMode::Line)),
        );
        let answer = PresentationAskAnswer {
            id: "a".to_owned(),
            owner: 1,
            button: Some(id),
            text: Some(widest_text()),
            selected: None,
            offer: None,
        };
        assert!(
            encode(&PresentationFrame {
                generation: 0,
                rev: 0,
                body: Body::AskResolve(answer),
            })
            .is_ok()
        );
        assert!(!request.fits_frames());
    }

    #[test]
    fn an_unknown_kind_decodes_to_unknown_and_keeps_its_ordering() {
        let line = br#"{"kind":"future.kind","gen":3,"rev":12,"job":"abc"}"#;
        assert_eq!(
            decode(line).unwrap(),
            PresentationFrame {
                generation: 3,
                rev: 12,
                body: Body::Unknown("future.kind".to_owned())
            }
        );
    }

    /// A typed key travels as its pane and its kind of key, and an unknown or missing key reads as plain typing, so a
    /// newer peer's value never closes the stream.
    #[test]
    fn a_typed_key_round_trips_and_decodes_leniently() {
        let pane = Uuid::parse_str("0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23").unwrap();
        for key in [
            StatusKeystroke::Interrupt,
            StatusKeystroke::Submit,
            StatusKeystroke::Other,
        ] {
            for pane in [PresentationPane::Identity(pane), PresentationPane::Scratch] {
                let body = Body::Input(PresentationInput { pane, key });
                let frame = PresentationFrame {
                    generation: 1,
                    rev: 2,
                    body: body.clone(),
                };
                let line = encode(&frame).unwrap();
                assert_eq!(decode(line.strip_suffix(b"\n").unwrap()).unwrap().body, body);
            }
        }
        let value = serde_json::to_value(PresentationInput {
            pane: PresentationPane::Identity(pane),
            key: StatusKeystroke::Submit,
        })
        .unwrap();
        assert_eq!(
            value,
            json!({"pane": "0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23", "key": "submit"})
        );
        for key in [r#","key":"someday""#, "", r#","key":7"#] {
            let line = format!(r#"{{"kind":"pane.input","gen":1,"rev":2,"input":{{"pane":"scratch"{key}}}}}"#);
            assert_eq!(
                decode(line.as_bytes()).unwrap().body,
                Body::Input(PresentationInput {
                    pane: PresentationPane::Scratch,
                    key: StatusKeystroke::Other,
                }),
                "{key}"
            );
        }
        assert!(decode(br#"{"kind":"pane.input","gen":1,"rev":2,"input":{"pane":"x"}}"#).is_err());
    }

    /// Upstream's `aLinkClickWithAnUnknownModeDecodesAsOverlay` and
    /// `aLinkRefusalWithAnUnknownReasonDecodesAsNotOpened`: an unknown or missing mode reads as `overlay` and an
    /// unknown or missing reason as `notOpened`, so a newer peer's value never closes the stream; the pane travels in
    /// upstream's spelling and reads in any case.
    #[test]
    fn a_link_click_and_its_refusal_decode_leniently() {
        let pane = "0E2B7C1A-5D4F-4E3B-9A61-7C2D8F0B1A23";
        for mode in [r#","mode":"someday""#, "", r#","mode":7"#] {
            let line = format!(
                r#"{{"kind":"link.click","gen":1,"rev":2,"link":{{"raw":"a.md","pane":"{}"{mode}}}}}"#,
                pane.to_lowercase()
            );
            assert_eq!(
                decode(line.as_bytes()).unwrap().body,
                Body::LinkClick(PresentationLinkClick::new(
                    "a.md",
                    Uuid::parse_str(pane).unwrap(),
                    LinkOpenMode::Overlay
                )),
                "{mode}"
            );
        }
        for reason in [r#"{"reason":"someday"}"#, "{}"] {
            let line = format!(r#"{{"kind":"link.refused","gen":1,"rev":2,"link":{reason}}}"#);
            assert_eq!(
                decode(line.as_bytes()).unwrap().body,
                Body::LinkRefused(PresentationLinkRefusal {
                    reason: RemoteLinkRefusal::NotOpened,
                    click: None,
                }),
                "{reason}"
            );
        }
        let click = Body::LinkClick(PresentationLinkClick::new(
            "a.md",
            Uuid::parse_str(pane).unwrap(),
            LinkOpenMode::Browser,
        ));
        let line = encode(&PresentationFrame {
            generation: 1,
            rev: 1,
            body: click,
        })
        .unwrap();
        let value: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(value["link"], json!({"raw": "a.md", "pane": pane, "mode": "browser"}));
        assert!(decode(br#"{"kind":"link.click","gen":1,"rev":2,"link":{"raw":"a.md","pane":"x"}}"#).is_err());
    }

    #[test]
    fn info_snapshot_and_delta_are_backward_compatible() {
        let old = decode(br#"{"kind":"snapshot","gen":1,"rev":1,"snapshot":{}}"#).unwrap();
        assert_eq!(old.body, Body::Snapshot(PresentationSnapshot::default()));
        let info = PresentationInfo {
            source: "**3** agents".to_owned(),
            markdown: true,
            hide_after: 1.5,
        };
        for body in [
            Body::Info(Some(info.clone())),
            Body::Info(None),
            Body::Snapshot(PresentationSnapshot {
                info: Some(info),
                ..PresentationSnapshot::default()
            }),
        ] {
            let frame = PresentationFrame {
                generation: 1,
                rev: 2,
                body,
            };
            assert_eq!(decode(&encode(&frame).unwrap()).unwrap(), frame);
        }
    }

    #[test]
    fn a_snapshot_from_an_origin_without_context_decodes_with_none() {
        let line = br#"{"kind":"snapshot","gen":1,"rev":1,"snapshot":{}}"#;
        assert_eq!(
            decode(line).unwrap().body,
            Body::Snapshot(PresentationSnapshot::default())
        );
    }

    #[test]
    fn an_oversize_line_is_refused_before_decoding() {
        let line = vec![b'x'; MAX_FRAME_BYTES + 1];
        assert_eq!(decode(&line), Err(FrameError::Oversize(line.len())));
    }

    #[test]
    fn a_markdown_hud_with_its_font_size_survives_a_frame() {
        let mut spec = HudSpec::new("# Tasks\n\n- build");
        spec.markdown = true;
        spec.font_size = Some(18.0);
        let frame = PresentationFrame {
            generation: 1,
            rev: 3,
            body: Body::Hud(Some(PresentationHud {
                spec,
                pane: None,
                generation: 2,
                remaining: None,
            })),
        };
        let line = encode(&frame).unwrap();
        assert_eq!(decode(&line[..line.len() - 1]).unwrap(), frame);
    }

    #[test]
    fn the_largest_markdown_hud_fits_a_frame() {
        let mut spec = HudSpec::new("\u{1F600}".repeat(HudSpec::MAX_MARKDOWN_LENGTH));
        spec.detail = Some("\u{1F600}".repeat(HudSpec::MAX_TEXT_LENGTH));
        spec.markdown = true;
        let line = encode(&PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::Hud(Some(PresentationHud {
                spec,
                pane: None,
                generation: 1,
                remaining: None,
            })),
        })
        .unwrap();
        assert!(line.len() <= MAX_FRAME_BYTES);
    }

    #[test]
    fn a_frame_that_would_encode_oversize_is_refused() {
        let frame = PresentationFrame {
            generation: 1,
            rev: 1,
            body: Body::Notify(PresentationNotify {
                title: "t".to_owned(),
                body: "x".repeat(MAX_FRAME_BYTES),
                pane: None,
                source: "control".to_owned(),
            }),
        };
        assert!(matches!(encode(&frame), Err(FrameError::Oversize(_))));
    }

    #[test]
    fn a_malformed_line_reports_what_was_wrong() {
        for text in [
            "not json",
            r#"{"gen":1,"rev":1}"#,
            r#"{"kind":"status","rev":1}"#,
            r#"{"kind":"hello","gen":1,"rev":1}"#,
        ] {
            match decode(text.as_bytes()) {
                Err(FrameError::Malformed(detail)) => assert!(!detail.is_empty(), "{text}"),
                other => panic!("{text}: {other:?}"),
            }
        }
    }

    #[test]
    fn negotiation_picks_the_lower_version() {
        for (ours, theirs, expected) in [(1, 1, 1), (1, 3, 1), (3, 1, 1), (2, 5, 2)] {
            assert_eq!(negotiated_version(ours, theirs), Some(expected));
        }
        for theirs in [0, -1] {
            assert_eq!(negotiated_version(1, theirs), None);
        }
    }

    /// The layout names the origin's scratch as upstream encodes it, and a bad scratch drops alone.
    #[test]
    fn a_layout_carries_the_origins_scratch_and_a_bad_one_drops_alone() {
        let (pane, scratch) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let layout = PresentationLayout {
            panes: vec![pane],
            primary: pane,
            axis: None,
            shown: false,
            scratch: Some(scratch),
            scratch_shown: Some(true),
        };
        let json = serde_json::to_value(&layout).unwrap();
        assert_eq!(json["scratch"], "00000000-0000-0000-0000-000000000002");
        assert_eq!(json["scratchShown"], true);
        assert_eq!(serde_json::from_value::<PresentationLayout>(json).unwrap(), layout);
        let older = PresentationLayout {
            scratch: None,
            scratch_shown: None,
            ..layout.clone()
        };
        let json = serde_json::to_value(&older).unwrap();
        assert!(json.get("scratch").is_none() && json.get("scratchShown").is_none());
        let bad = serde_json::json!({
            "panes": ["00000000-0000-0000-0000-000000000001"],
            "primary": "00000000-0000-0000-0000-000000000001",
            "shown": false,
            "scratch": "not a uuid",
            "scratchShown": "yes",
        });
        let decoded: PresentationLayout = serde_json::from_value(bad).unwrap();
        assert!(decoded.is_valid());
        assert_eq!((decoded.scratch, decoded.scratch_shown), (None, None));
    }

    /// Upstream's `PresentationLayoutTests`.
    #[test]
    fn layout_validity_and_lossy_decoding() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let single = PresentationLayout {
            panes: vec![a],
            primary: a,
            axis: None,
            shown: false,
            scratch: None,
            scratch_shown: None,
        };
        assert!(single.is_valid());
        assert!(
            !PresentationLayout {
                shown: true,
                ..single.clone()
            }
            .is_valid()
        );
        let split = PresentationLayout {
            panes: vec![a, b],
            primary: a,
            axis: Some("horizontal".to_owned()),
            shown: false,
            scratch: None,
            scratch_shown: None,
        };
        assert!(split.is_valid());
        for broken in [
            PresentationLayout {
                axis: None,
                ..split.clone()
            },
            PresentationLayout {
                axis: Some("diagonal".to_owned()),
                ..split.clone()
            },
            PresentationLayout {
                panes: vec![a, a],
                ..split.clone()
            },
            PresentationLayout {
                primary: Uuid::new_v4(),
                ..split.clone()
            },
            PresentationLayout::invalid(),
        ] {
            assert!(!broken.is_valid(), "{broken:?}");
        }
        let line = br#"{"kind":"snapshot","gen":1,"rev":1,"snapshot":{"context":"c","layout":{"panes":"no"}}}"#;
        let Body::Snapshot(snapshot) = decode(line).unwrap().body else {
            panic!("not a snapshot");
        };
        assert_eq!(snapshot.context.as_deref(), Some("c"), "a bad layout keeps the rest");
        assert_eq!(snapshot.layout, Some(PresentationLayout::invalid()));
        let bare = br#"{"kind":"layout","gen":1,"rev":1}"#;
        assert_eq!(decode(bare).unwrap().body, Body::Layout(PresentationLayout::invalid()));
        let older = br#"{"kind":"snapshot","gen":1,"rev":1,"snapshot":{"status":null}}"#;
        assert_eq!(
            decode(older).unwrap().body,
            Body::Snapshot(PresentationSnapshot::default())
        );
    }

    #[test]
    fn malformed_envelopes_report_the_exact_field_error() {
        for (wire, reason) in [
            (json!([]), "a frame is a JSON object"),
            (
                json!({"gen": null, "rev": 1, "kind": "ping"}),
                "gen: expected an integer",
            ),
            (json!({"gen": 1, "kind": "ping"}), "missing rev"),
            (
                json!({"gen": 1, "rev": 1.5, "kind": "ping"}),
                "rev: expected an integer",
            ),
            (json!({"gen": 1, "rev": 1, "kind": false}), "kind: expected a string"),
            (json!({"gen": 1, "rev": 1}), "missing kind"),
            (json!({"gen": 1, "rev": 1, "kind": "hello"}), "missing hello"),
        ] {
            let error = decode(&serde_json::to_vec(&wire).unwrap()).unwrap_err();
            assert_eq!(error, FrameError::Malformed(reason.to_owned()));
            assert_eq!(error.to_string(), format!("malformed frame: {reason}"));
        }
        assert_eq!(
            FrameError::Oversize(300_000).to_string(),
            "frame of 300000 bytes is over the limit"
        );
    }

    #[test]
    fn invalid_status_and_hud_values_are_refused_with_their_reason() {
        for (kind, key, payload, reason) in [
            (
                "status",
                "status",
                json!({"status":"future", "blink":false}),
                "unknown status: future",
            ),
            (
                "status",
                "status",
                json!({"status":"blocked", "blink":false, "shape":"future"}),
                "unknown shape: future",
            ),
            (
                "status",
                "status",
                json!({"status":"blocked", "blink":false, "pane":"left"}),
                "pane is neither scratch nor a uuid",
            ),
            (
                "hud",
                "hud",
                json!({"spec":{"message":"hi", "spinner":"future"}}),
                "unknown spinner: future",
            ),
            (
                "hud",
                "hud",
                json!({"spec":{"message":"hi", "position":"future"}}),
                "unknown hud position: future",
            ),
        ] {
            let wire = json!({"kind":kind, "gen":1, "rev":1, key:payload});
            assert_eq!(
                decode(&serde_json::to_vec(&wire).unwrap()),
                Err(FrameError::Malformed(format!("{key}: {reason}")))
            );
        }
    }

    #[test]
    fn an_older_hud_gets_default_position_and_frame() {
        let wire = br#"{"kind":"hud","gen":1,"rev":2,"hud":{"spec":{"message":"hello"},"generation":1}}"#;
        let Body::Hud(Some(hud)) = decode(wire).unwrap().body else {
            panic!("missing HUD")
        };
        assert_eq!(hud.spec.message, "hello");
        assert_eq!(hud.spec.position, HudPosition::DEFAULT);
        assert!(hud.spec.frame);
        assert_eq!(hud.spec.spinner, None);
    }

    #[test]
    fn invalid_ask_enum_values_are_refused_and_right_alignment_round_trips() {
        let mut request = PresentationAsk::new(&ask(), None, 1);
        request.align = AskAlignment::Right;
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["align"], "right");
        assert_eq!(
            serde_json::from_value::<PresentationAsk>(value.clone()).unwrap(),
            request
        );
        for (field, reason) in [("style", "unknown style: future"), ("align", "unknown align: future")] {
            let mut broken = value.clone();
            broken[field] = json!("future");
            assert_eq!(
                serde_json::from_value::<PresentationAsk>(broken)
                    .unwrap_err()
                    .to_string(),
                reason
            );
        }
    }

    #[test]
    fn a_null_shape_round_trips_as_absent_and_scratch_is_a_wire_pane() {
        let mut value = serde_json::to_value(status()).unwrap();
        value["shape"] = Value::Null;
        let status: PresentationStatus = serde_json::from_value(value).unwrap();
        assert_eq!(status.shape, None);
        assert!(serde_json::to_value(&status).unwrap().get("shape").is_none());
        assert_eq!(
            serde_json::to_string(&PresentationPane::Scratch).unwrap(),
            "\"scratch\""
        );
        assert_eq!(
            serde_json::from_str::<PresentationPane>("\"scratch\"").unwrap(),
            PresentationPane::Scratch
        );
    }
}
