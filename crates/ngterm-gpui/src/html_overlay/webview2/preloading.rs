//! A profile's "Preload pages" setting, off before `WebView2` loads the profile.
//!
//! The browser process itself fetches what a page's speculation rules name, and follows the redirects, before a
//! navigation. No event of `WebView2` reports such a fetch, and its interface has no switch for one. The setting does:
//! Chromium asks it before each such fetch. It is the preference that the `NetworkPredictionOptions` group policy sets.

use std::path::Path;

use ngterm_core::persist::json::write_atomic;
use serde_json::{Value, json};

use super::store;

/// `NetworkPredictionOptions::kDisabled` of Chromium.
const NEVER: u64 = 2;

/// The file of a profile's settings.
const FILE: &str = "Preferences";

/// Whether `profile` of the environment at `user_data` has the setting off.
pub fn is_off(user_data: &Path, profile: &str) -> bool {
    std::fs::read(store::profile_folder(user_data, profile).join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|preferences| preferences["net"]["network_prediction_options"] == NEVER)
}

/// Turns the setting off for `profile` of the environment at `user_data`, which no browser may have loaded: a browser
/// replaces the file with its own settings at any time.
pub fn turn_off(user_data: &Path, profile: &str) -> Result<(), String> {
    write_setting(&store::profile_folder(user_data, profile))
        .map_err(|err| format!("the page's profile could not turn preloads off: {err}"))
}

fn write_setting(folder: &Path) -> std::io::Result<()> {
    let path = folder.join(FILE);
    let mut preferences = match std::fs::read(&path) {
        // the browser starts from no settings after a damaged file too
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => interrupted_write(folder),
        Err(err) => return Err(err),
    };
    let net = member(&mut preferences, "net");
    *member(net, "network_prediction_options") = json!(NEVER);
    std::fs::create_dir_all(folder)?;
    write_atomic(&path, preferences.to_string().as_bytes())
}

/// The settings that a browser which ended while it replaced the file left in its newest temporary one. The browser
/// restores them itself only while the file is missing.
fn interrupted_write(folder: &Path) -> Value {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Value::Null;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(FILE) && name.ends_with(".tmp")
        })
        .filter_map(|entry| {
            let written = entry.metadata().and_then(|data| data.modified()).ok()?;
            let settings = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            Some((written, settings))
        })
        .max_by_key(|(written, _)| *written)
        .map_or(Value::Null, |(_, settings)| settings)
}

/// The member `name` of `value`, which becomes an object if it is none.
fn member<'a>(value: &'a mut Value, name: &str) -> &'a mut Value {
    if !value.is_object() {
        *value = json!({});
    }
    &mut value[name]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preferences(user_data: &Path) -> std::path::PathBuf {
        store::profile_folder(user_data, "saved").join(FILE)
    }

    fn read(user_data: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(preferences(user_data)).unwrap()).unwrap()
    }

    #[test]
    fn a_new_profile_starts_with_preloads_off() {
        let dir = tempfile::tempdir().unwrap();
        turn_off(dir.path(), "saved").unwrap();
        assert_eq!(read(dir.path()), json!({"net": {"network_prediction_options": 2}}));
    }

    #[test]
    fn a_used_profile_keeps_its_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        turn_off(dir.path(), "saved").unwrap();
        for net in [
            json!({"network_prediction_options": 1, "kept": true}),
            json!({"kept": true}),
        ] {
            std::fs::write(preferences(dir.path()), json!({"net": net, "zoom": 1.5}).to_string()).unwrap();
            turn_off(dir.path(), "saved").unwrap();
            assert_eq!(
                read(dir.path()),
                json!({"net": {"network_prediction_options": 2, "kept": true}, "zoom": 1.5})
            );
        }
    }

    #[test]
    fn only_a_profile_with_the_setting_off_is_off() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_off(dir.path(), "saved"), "no file");
        turn_off(dir.path(), "saved").unwrap();
        assert!(is_off(dir.path(), "saved"));
        for on in ["{", "{}", "{\"net\": {\"network_prediction_options\": 0}}"] {
            std::fs::write(preferences(dir.path()), on).unwrap();
            assert!(!is_off(dir.path(), "saved"), "{on}");
        }
    }

    #[test]
    fn a_write_that_a_browser_did_not_end_keeps_its_newest_settings() {
        let dir = tempfile::tempdir().unwrap();
        turn_off(dir.path(), "saved").unwrap();
        let path = preferences(dir.path());
        std::fs::remove_file(&path).unwrap();
        let folder = path.parent().unwrap();
        let now = std::time::SystemTime::now();
        for (name, text, age) in [
            (
                "Preferences11111111-1111-4111-8111-111111111111.tmp",
                "{\"zoom\": 1}",
                9,
            ),
            (
                "Preferences22222222-2222-4222-8222-222222222222.tmp",
                "{\"zoom\": 2}",
                5,
            ),
            ("Preferences33333333-3333-4333-8333-333333333333.tmp", "{\"zoom", 1),
            ("Other44444444-4444-4444-8444-444444444444.tmp", "{\"zoom\": 4}", 1),
        ] {
            std::fs::write(folder.join(name), text).unwrap();
            let file = std::fs::File::options().write(true).open(folder.join(name)).unwrap();
            file.set_modified(now - std::time::Duration::from_secs(age)).unwrap();
        }
        turn_off(dir.path(), "saved").unwrap();
        assert_eq!(
            read(dir.path()),
            json!({"net": {"network_prediction_options": 2}, "zoom": 2})
        );
    }

    #[test]
    fn a_damaged_file_is_replaced_and_an_unwritable_profile_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        turn_off(dir.path(), "saved").unwrap();
        for damaged in ["{", "[]", "{\"net\": 1}"] {
            std::fs::write(preferences(dir.path()), damaged).unwrap();
            turn_off(dir.path(), "saved").unwrap();
            assert_eq!(
                read(dir.path()),
                json!({"net": {"network_prediction_options": 2}}),
                "{damaged}"
            );
        }
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(
            turn_off(&file, "saved")
                .unwrap_err()
                .contains("could not turn preloads off")
        );
    }
}
