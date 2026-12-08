//! A status clear or a seen made on the presenter, applied by the session's origin under its own reset rules (upstream's
//! `PresentationStatusClear.swift`, #999): the presenter sends what it saw ([`PresentationClearReason`]), not the
//! outcome, so a glyph or a badge the origin keeps does not come back with its next snapshot.
//!
//! The origin lists [`STATUS_CLEAR_KIND`] for both frames. The phones keep this build's
//! [`super::hub::PANE_INPUT_KIND`] for their keys.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use uuid::Uuid;

use super::frames::{Body, PresentationPane};
use crate::Core;
use crate::model::{StatusKeystroke, StatusPane};

/// An origin's capability of taking `status.clear` and `status.seen` from its presenter (upstream's `statusClearKind`).
pub const STATUS_CLEAR_KIND: &str = "status.clear";

/// The kind of [`super::frames::Body::StatusSeen`]; the origin's hello lists only [`STATUS_CLEAR_KIND`] for it.
pub const STATUS_SEEN_KIND: &str = "status.seen";

/// What a presenter saw that may end its origin's status glyph or unseen badge (upstream's `PresentationClearReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresentationClearReason {
    Key,
    Submit,
    Interrupt,
    /// The presenter moved selection onto or off the session, which ends an auto-reset status.
    Select,
    /// The user cleared the status by hand.
    Manual,
    /// The presenter showed the session to its user.
    Viewed,
}

impl PresentationClearReason {
    const ALL: [Self; 6] = [
        Self::Key,
        Self::Submit,
        Self::Interrupt,
        Self::Select,
        Self::Manual,
        Self::Viewed,
    ];

    /// The wire spelling.
    #[must_use]
    pub fn raw(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Submit => "submit",
            Self::Interrupt => "interrupt",
            Self::Select => "select",
            Self::Manual => "manual",
            Self::Viewed => "viewed",
        }
    }

    /// Parses the wire spelling; `None` for a reason this build does not know.
    #[must_use]
    pub fn from_raw(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.raw() == raw)
    }

    /// The typing the reason stands for, `None` for one that is not typing.
    #[must_use]
    pub fn keystroke(self) -> Option<StatusKeystroke> {
        match self {
            Self::Key => Some(StatusKeystroke::Other),
            Self::Submit => Some(StatusKeystroke::Submit),
            Self::Interrupt => Some(StatusKeystroke::Interrupt),
            Self::Select | Self::Manual | Self::Viewed => None,
        }
    }
}

impl From<StatusKeystroke> for PresentationClearReason {
    fn from(keystroke: StatusKeystroke) -> Self {
        match keystroke {
            StatusKeystroke::Other => Self::Key,
            StatusKeystroke::Submit => Self::Submit,
            StatusKeystroke::Interrupt => Self::Interrupt,
        }
    }
}

/// Asks the origin to end a session's status for `reason`; `pane` is the origin pane a keystroke landed in (upstream's
/// `PresentationStatusClear`). Both decode leniently, `None` when unknown, since a frame that fails to decode closes
/// the stream; the origin ignores a clear it cannot place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationStatusClear {
    pub reason: Option<PresentationClearReason>,
    pub pane: Option<PresentationPane>,
}

/// Asks the origin to lower a session's unseen badge for `reason`, `None` when unknown (upstream's
/// `PresentationSeen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationSeen {
    pub reason: Option<PresentationClearReason>,
}

#[derive(Serialize, Deserialize)]
struct ClearWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pane: Option<Value>,
}

fn lenient_reason(raw: Option<&Value>) -> Option<PresentationClearReason> {
    raw.and_then(Value::as_str).and_then(PresentationClearReason::from_raw)
}

fn reason_value(reason: Option<PresentationClearReason>) -> Option<Value> {
    reason.map(|reason| Value::String(reason.raw().to_owned()))
}

impl Serialize for PresentationStatusClear {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ClearWire {
            reason: reason_value(self.reason),
            pane: self
                .pane
                .map(serde_json::to_value)
                .transpose()
                .map_err(serde::ser::Error::custom)?,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresentationStatusClear {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ClearWire::deserialize(deserializer)?;
        Ok(Self {
            reason: lenient_reason(wire.reason.as_ref()),
            pane: wire.pane.and_then(|pane| serde_json::from_value(pane).ok()),
        })
    }
}

impl Serialize for PresentationSeen {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ClearWire {
            reason: reason_value(self.reason),
            pane: None,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresentationSeen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ClearWire::deserialize(deserializer)?;
        Ok(Self {
            reason: lenient_reason(wire.reason.as_ref()),
        })
    }
}

impl Core {
    // MARK: - viewer

    /// Sends `body` to `session`'s origin while this machine presents the session, or leads one of its panes for an
    /// origin that takes lead reports, to an origin that takes status clears on a link up now (upstream's
    /// `sendToOrigin`); false otherwise, and the caller keeps to what this machine decides alone.
    fn send_status_to_origin(&self, session: Uuid, body: Body) -> bool {
        let presents = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(crate::model::Session::remote_presentation)
            .is_some_and(crate::model::RemotePresentationState::presents);
        if !(presents || self.claims_origin_lead(session)) || !self.origin_link_speaks(session, STATUS_CLEAR_KIND) {
            return false;
        }
        self.answer_origin(session, body);
        true
    }

    /// Sends what the model queued for attached rows' origins: a manual or selection clear and a seen.
    pub(crate) fn send_queued_origin_frames(&mut self) {
        for (session, body) in self.library_mut().take_origin_frames() {
            self.send_status_to_origin(session, body);
        }
    }

    /// Hands typing in `pane` on a bridged status to the origin, whose reset rule decides; its answer comes back as a
    /// status frame (upstream's `forwardStatusKeystroke`). False when the row decides here
    /// ([`crate::model::AppStore::status_keystroke_target`]) or the origin does not take the frame. Plain typing goes
    /// once per status.
    pub(crate) fn forward_status_keystroke(
        &mut self,
        session: Uuid,
        pane: StatusPane,
        keystroke: StatusKeystroke,
    ) -> bool {
        let Some((origin, key_sent)) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.status_keystroke_target(session, pane, keystroke))
        else {
            return false;
        };
        if keystroke == StatusKeystroke::Other && key_sent {
            return true;
        }
        let clear = PresentationStatusClear {
            reason: Some(keystroke.into()),
            pane: Some(origin),
        };
        if !self.send_status_to_origin(session, Body::StatusClear(clear)) {
            return false;
        }
        if keystroke == StatusKeystroke::Other {
            self.remote_state_mut(session, |state| state.typing.status_key_sent = true);
        }
        true
    }

    /// Reports typing to an attached row's origin, whose badge rule decides whatever this machine's own count and rule
    /// say (upstream's `forwardSeenKeystroke`). Only the first key and the first submit after the stream connects or a
    /// notification arrives go.
    pub(crate) fn forward_seen_keystroke(&mut self, session: Uuid, keystroke: StatusKeystroke) {
        let Some((key_sent, submit_sent)) = self
            .library()
            .store_for_session(session)
            .and_then(|store| store.session(session))
            .and_then(crate::model::Session::remote_presentation)
            .map(|state| (state.typing.seen_key_sent, state.typing.seen_submit_sent))
        else {
            return;
        };
        let submit = keystroke == StatusKeystroke::Submit;
        let first_submit = submit && !submit_sent;
        if key_sent && !first_submit {
            return;
        }
        let seen = PresentationSeen {
            reason: Some(keystroke.into()),
        };
        if self.send_status_to_origin(session, Body::StatusSeen(seen)) {
            self.remote_state_mut(session, |state| {
                state.typing.seen_key_sent = true;
                state.typing.seen_submit_sent |= submit;
            });
        }
    }

    fn remote_state_mut(&mut self, session: Uuid, change: impl FnOnce(&mut crate::model::RemotePresentationState)) {
        if let Some(state) = self
            .library_mut()
            .store_for_session_mut(session)
            .and_then(|store| store.session_mut(session))
            .and_then(|found| found.remote_presentation.as_mut())
        {
            change(state);
        }
    }

    // MARK: - origin

    /// Applies a presenter's `status.clear` under this machine's Status reset setting.
    pub(super) fn apply_presenter_clear(&mut self, session: Uuid, clear: PresentationStatusClear) {
        let reset = self.settings().effective_status_reset();
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.apply_presenter_clear(clear, session, reset);
        }
    }

    /// Applies a presenter's `status.seen` under this machine's Badge reset setting.
    pub(super) fn apply_presenter_seen(&mut self, session: Uuid, seen: PresentationSeen) {
        let reset = self.settings().effective_badge_reset();
        if let Some(store) = self.library_mut().store_for_session_mut(session) {
            store.apply_presenter_seen(seen, session, reset);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use uuid::Uuid;

    use super::super::frames::{Body, PresentationFrame, decode, encode};
    use super::*;

    /// Upstream's `statusClearAndSeenRoundTrip`.
    #[test]
    fn a_clear_and_a_seen_round_trip() {
        let bodies = [
            Body::StatusClear(PresentationStatusClear {
                reason: Some(PresentationClearReason::Submit),
                pane: Some(PresentationPane::Identity(Uuid::new_v4())),
            }),
            Body::StatusClear(PresentationStatusClear {
                reason: Some(PresentationClearReason::Select),
                pane: None,
            }),
            Body::StatusSeen(PresentationSeen {
                reason: Some(PresentationClearReason::Viewed),
            }),
        ];
        for body in bodies {
            let frame = PresentationFrame {
                generation: 1,
                rev: 2,
                body,
            };
            let line = encode(&frame).unwrap();
            assert_eq!(decode(&line[..line.len() - 1]).unwrap(), frame);
        }
    }

    /// Upstream's `aClearWithAnUnknownReasonOrPaneStillDecodes`.
    #[test]
    fn a_clear_with_an_unknown_reason_or_pane_still_decodes() {
        let line = br#"{"kind":"status.clear","gen":1,"rev":1,"status":{"reason":"wave","pane":"nowhere"}}"#;
        let frame = decode(line).unwrap();
        assert_eq!(
            frame.body,
            Body::StatusClear(PresentationStatusClear {
                reason: None,
                pane: None
            })
        );
        let seen = decode(br#"{"kind":"status.seen","gen":1,"rev":1,"status":{"reason":7}}"#).unwrap();
        assert_eq!(seen.body, Body::StatusSeen(PresentationSeen { reason: None }));
    }

    #[test]
    fn every_reason_travels_by_its_raw_value_and_typing_maps_both_ways() {
        for reason in PresentationClearReason::ALL {
            let clear = PresentationStatusClear {
                reason: Some(reason),
                pane: Some(PresentationPane::Scratch),
            };
            let value = serde_json::to_value(clear).unwrap();
            assert_eq!(value, json!({"reason": reason.raw(), "pane": "scratch"}));
            assert_eq!(serde_json::from_value::<PresentationStatusClear>(value).unwrap(), clear);
            if let Some(keystroke) = reason.keystroke() {
                assert_eq!(PresentationClearReason::from(keystroke), reason);
            }
        }
        assert_eq!(
            serde_json::to_value(PresentationSeen { reason: None }).unwrap(),
            json!({})
        );
    }
}
