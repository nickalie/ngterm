//! The presentation stream's link frames (upstream's `PresentationLink.swift`): a path clicked in a pane the presenter
//! shows, the origin's refusal of it, and the file it offers for one of the viewer's `open` rules
//! ([`super::hub::LINK_SNAPSHOT_KIND`]). Each field a newer peer may add or a hostile one may garble decodes leniently,
//! as absent, since a frame that fails to decode closes the whole stream.

use serde::de;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::frames::parse_uuid;
use super::link_click::RemoteLinkRefusal;
use crate::keymap::OpenerSelector;
use crate::pane_env::uuid_string;
use crate::persist::settings::LinkOpenMode;

/// The most selectors a click carries; each is a file name, so at most [`MAX_SELECTOR_BYTES`].
pub const MAX_SELECTORS: usize = 32;
/// The longest selector a click carries: a file name.
pub const MAX_SELECTOR_BYTES: usize = 255;

/// A path clicked in a pane the presenter shows, for the origin to open (upstream's `PresentationLinkClick`). `pane` is
/// the origin's identity of that pane. The mode decodes leniently, an unknown one as `overlay`. `click` and `openers`
/// ask for a snapshot in place of a page when the resolved file matches one of the `open` selectors, and
/// `snapshot_only` forbids the page fallback for a viewer that would hide it; all three decode as absent when
/// malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationLinkClick {
    pub raw: String,
    pub pane: Uuid,
    pub mode: LinkOpenMode,
    pub click: Option<Uuid>,
    pub openers: Option<Vec<String>>,
    pub snapshot_only: Option<bool>,
}

impl PresentationLinkClick {
    /// A click with no snapshot request.
    #[must_use]
    pub fn new(raw: impl Into<String>, pane: Uuid, mode: LinkOpenMode) -> Self {
        Self {
            raw: raw.into(),
            pane,
            mode,
            click: None,
            openers: None,
            snapshot_only: None,
        }
    }

    /// The `open` selectors the click asks a snapshot for, empty without a click id. They are another host's text, so
    /// malformed ones are dropped.
    #[must_use]
    pub fn selectors(&self) -> Vec<OpenerSelector> {
        let (Some(_), Some(openers)) = (self.click, &self.openers) else {
            return Vec::new();
        };
        openers
            .iter()
            .take(MAX_SELECTORS)
            .filter(|text| text.len() <= MAX_SELECTOR_BYTES)
            .filter_map(|text| OpenerSelector::parse(text))
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkClickWire {
    raw: String,
    pane: String,
    #[serde(default)]
    mode: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    click: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openers: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_only: Option<Value>,
}

impl Serialize for PresentationLinkClick {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        LinkClickWire {
            raw: self.raw.clone(),
            pane: uuid_string(self.pane),
            mode: Some(Value::String(self.mode.raw().to_owned())),
            click: self.click.map(|click| Value::String(uuid_string(click))),
            openers: self
                .openers
                .as_ref()
                .map(|openers| openers.iter().cloned().map(Value::String).collect()),
            snapshot_only: self.snapshot_only.map(Value::Bool),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresentationLinkClick {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = LinkClickWire::deserialize(deserializer)?;
        let pane = Uuid::parse_str(&wire.pane).map_err(de::Error::custom)?;
        let mode = wire
            .mode
            .as_ref()
            .and_then(Value::as_str)
            .and_then(LinkOpenMode::from_raw)
            .unwrap_or(LinkOpenMode::Overlay);
        Ok(Self {
            raw: wire.raw,
            pane,
            mode,
            click: lenient_uuid(wire.click.as_ref()),
            openers: wire.openers.as_ref().and_then(strings),
            snapshot_only: wire.snapshot_only.as_ref().and_then(Value::as_bool),
        })
    }
}

fn lenient_uuid(value: Option<&Value>) -> Option<Uuid> {
    value.and_then(Value::as_str).and_then(parse_uuid)
}

/// Every element of an array of strings; `None` for anything else, as a typed decode of `[String]` fails whole.
fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// The origin's answer to a forwarded click it did not open (upstream's `PresentationLinkRefusal`). An unknown reason
/// decodes as [`RemoteLinkRefusal::NotOpened`]; `click` names the click it answers when that click carried one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationLinkRefusal {
    pub reason: RemoteLinkRefusal,
    pub click: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
struct LinkRefusalWire {
    #[serde(default)]
    reason: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    click: Option<Value>,
}

impl Serialize for PresentationLinkRefusal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        LinkRefusalWire {
            reason: Some(Value::String(self.reason.raw().to_owned())),
            click: self.click.map(|click| Value::String(uuid_string(click))),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresentationLinkRefusal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = LinkRefusalWire::deserialize(deserializer)?;
        let reason = wire
            .reason
            .as_ref()
            .and_then(Value::as_str)
            .and_then(RemoteLinkRefusal::from_raw)
            .unwrap_or(RemoteLinkRefusal::NotOpened);
        Ok(Self {
            reason,
            click: lenient_uuid(wire.click.as_ref()),
        })
    }
}

/// The origin's answer to a click whose resolved file an `open` selector took (upstream's `PresentationLinkSnapshot`):
/// `token` claims one read of that file through `session.overlay.page.serve`, `name` is its basename and `size` its
/// length when offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationLinkSnapshot {
    pub click: Uuid,
    pub token: String,
    pub name: String,
    pub size: i64,
}

#[derive(Serialize, Deserialize)]
struct LinkSnapshotWire {
    click: String,
    token: String,
    name: String,
    size: i64,
}

impl Serialize for PresentationLinkSnapshot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        LinkSnapshotWire {
            click: uuid_string(self.click),
            token: self.token.clone(),
            name: self.name.clone(),
            size: self.size,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PresentationLinkSnapshot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = LinkSnapshotWire::deserialize(deserializer)?;
        Ok(Self {
            click: parse_uuid(&wire.click).ok_or_else(|| de::Error::custom("click is not a uuid"))?,
            token: wire.token,
            name: wire.name,
            size: wire.size,
        })
    }
}

impl PresentationLinkSnapshot {
    /// Whether the offer names a plain file this machine's own page for that name could read, judged before any byte
    /// is fetched: the name and size are another host's word.
    #[must_use]
    pub fn is_acceptable(&self) -> bool {
        crate::paste_transfer::bundle::is_safe_component(&self.name)
            && crate::link_policy::preview_bytes(&self.name)
                .is_some_and(|cap| u64::try_from(self.size).is_ok_and(|size| size <= cap as u64))
    }
}

#[cfg(test)]
#[path = "presentation_link_tests.rs"]
mod tests;
