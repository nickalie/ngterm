//! Persistence in upstream's on-disk formats: the window index `windows.json`, each
//! window's `windows/<ID>.json` snapshot, the legacy single-window `workspaces.json`, `settings.json` and Open Recent's
//! `recent-closed.json`, all in the state directory.
//!
//! - [`json`]: Foundation's pretty, key-sorted JSON and its atomic write.
//! - [`snapshot`]: the snapshot and index types, with upstream's lossy decoding.
//! - [`settings`]: the app settings and their store.
//! - [`library`]: the window library's persistence: the launch bootstrap (index, orphan recovery, legacy migration,
//!   seeding), loading a closed window, and the saves the model asks for, the debounced ones through the main loop.
//! - [`recent_closed`]: Open Recent's `recent-closed.json`.
//! - [`writer`]: the thread that brings the state files to the disk.
//! - [`pending_closes`]: `ngterm-headless`'s `pending-closes.json`, its undoable closes across a crash.

pub mod json;
pub mod library;
pub mod pending_closes;
pub mod recent_closed;
pub mod settings;
pub mod snapshot;
pub mod writer;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

pub use library::{Commit, DebouncedSave, LibraryPersistence, SAVE_DEBOUNCE, arm_debounced_saves};
pub use recent_closed::{
    RECENT_CLOSED_FILE_NAME, RECENT_CLOSED_LIMIT, RecentClosedItem, RecentClosedKind, RecentClosedSession,
    RecentClosedState, RecentClosedStore, RecentClosedWorkspace, RemoteRecentClosedItem, RemoteRecentPlacement,
};
pub use settings::{AppSettings, RestoreMode, SettingsStore};
pub use snapshot::{
    PageSlotSnapshot, PageSnapshot, PageSourceSnapshot, PersistenceStore, RemotePaneSnapshot, RemoteSessionSnapshot,
    SessionContentSnapshot, SessionSnapshot, Snapshot, WindowEntry, WindowSourceEntry, WindowsIndex, WorkspaceSnapshot,
};

/// Decodes an optional field LOSSILY, as upstream's `(try? c.decodeIfPresent(...)) ?? nil`: a present value that does
/// not decode as `T` (a wrong type, a malformed id, an unknown enum name) reads as `None` instead of failing the
/// whole document. Pair it with `#[serde(default)]` so a missing key reads as `None` too.
///
/// The value is taken as raw JSON text and decoded on its own, so one that even `serde_json::Value` rejects (a number
/// past `f64`'s range, such as `1e400`) drops this field alone too. A document with lossy fields must therefore be
/// decoded by `serde_json` from its text (`from_str`, `from_slice`, `from_reader`), not from a `Value`.
pub(crate) fn lossy<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let raw = Box::<RawValue>::deserialize(deserializer)?;
    Ok(decode_raw(&raw))
}

/// Decodes a raw JSON value as `T`, `None` when it does not decode.
pub(crate) fn decode_raw<T: DeserializeOwned>(raw: &RawValue) -> Option<T> {
    serde_json::from_str(raw.get()).ok()
}

/// Ids as Foundation encodes a `UUID`: its upper-case `uuidString`.
pub(crate) mod upper {
    use serde::Serializer;
    use uuid::Uuid;

    use crate::pane_env::uuid_string;

    pub(crate) fn uuid<S: Serializer>(id: &Uuid, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&uuid_string(*id))
    }

    #[expect(clippy::ref_option, reason = "serde's serialize_with passes the field by reference")]
    pub(crate) fn option<S: Serializer>(id: &Option<Uuid>, serializer: S) -> Result<S::Ok, S::Error> {
        match id {
            Some(id) => serializer.serialize_str(&uuid_string(*id)),
            None => serializer.serialize_none(),
        }
    }

    #[expect(clippy::ref_option, reason = "serde's serialize_with passes the field by reference")]
    pub(crate) fn option_vec<S: Serializer>(ids: &Option<Vec<Uuid>>, serializer: S) -> Result<S::Ok, S::Error> {
        match ids {
            Some(ids) => serializer.collect_seq(ids.iter().map(|id| uuid_string(*id))),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn slice<S: Serializer>(ids: &[Uuid], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(ids.iter().map(|id| uuid_string(*id)))
    }
}

/// A map by id as Swift's `JSONEncoder` writes a `[UUID: Value]`: one `[id, value, id, value, …]` array. An object keyed
/// by id reads too, as earlier builds wrote a remote window's views.
pub(crate) mod pairs {
    use std::collections::BTreeMap;

    use serde::de::Error as _;
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;
    use uuid::Uuid;

    use serde::Serialize;
    use serde::de::DeserializeOwned;

    use crate::pane_env::uuid_string;

    pub(crate) fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<Uuid, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(map.len() * 2))?;
        for (id, value) in map {
            seq.serialize_element(&uuid_string(*id))?;
            seq.serialize_element(value)?;
        }
        seq.end()
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Pairs(Vec<Value>),
        Keyed(BTreeMap<Uuid, Value>),
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>, V: DeserializeOwned>(
        deserializer: D,
    ) -> Result<BTreeMap<Uuid, V>, D::Error> {
        let items = match Shape::deserialize(deserializer)? {
            Shape::Keyed(map) => {
                return map
                    .into_iter()
                    .map(|(id, value)| V::deserialize(value).map(|value| (id, value)).map_err(D::Error::custom))
                    .collect();
            }
            Shape::Pairs(items) => items,
        };
        if items.len() % 2 != 0 {
            return Err(D::Error::custom("an id without a value"));
        }
        items
            .chunks(2)
            .map(|pair| {
                let id = Uuid::deserialize(&pair[0]).map_err(D::Error::custom)?;
                let value = V::deserialize(&pair[1]).map_err(D::Error::custom)?;
                Ok((id, value))
            })
            .collect()
    }

    /// [`deserialize`] LOSSILY, as [`super::lossy`]: a value that does not decode reads as empty.
    pub(crate) fn lossy<'de, D: Deserializer<'de>, V: DeserializeOwned>(
        deserializer: D,
    ) -> Result<BTreeMap<Uuid, V>, D::Error> {
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        let mut decoder = serde_json::Deserializer::from_str(raw.get());
        Ok(deserialize(&mut decoder).unwrap_or_default())
    }
}

/// Parses a window file's stem as `UUID(uuidString:)` does: the 36-character hyphenated form, either case.
#[must_use]
pub fn parse_uuid_string(text: &str) -> Option<uuid::Uuid> {
    if text.len() != 36 {
        return None;
    }
    uuid::Uuid::try_parse(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize)]
    struct NullableIds {
        #[serde(serialize_with = "upper::option")]
        selected: Option<uuid::Uuid>,
        #[serde(serialize_with = "upper::option_vec")]
        order: Option<Vec<uuid::Uuid>>,
    }

    #[test]
    fn optional_ids_write_null_or_uppercase_strings_in_order() {
        let empty = NullableIds {
            selected: None,
            order: None,
        };
        assert_eq!(
            serde_json::to_value(empty).unwrap(),
            serde_json::json!({"selected": null, "order": null})
        );
        let id = uuid::Uuid::parse_str("6ba7b810-9dad-11d1-80b4-00c04fd430c8").unwrap();
        let ids = NullableIds {
            selected: Some(id),
            order: Some(vec![id, uuid::Uuid::nil()]),
        };
        assert_eq!(
            serde_json::to_value(ids).unwrap(),
            serde_json::json!({
                "selected": "6BA7B810-9DAD-11D1-80B4-00C04FD430C8",
                "order": ["6BA7B810-9DAD-11D1-80B4-00C04FD430C8", "00000000-0000-0000-0000-000000000000"]
            })
        );
    }
}
