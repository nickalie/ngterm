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

/// Turns the setting off for `profile` of the environment at `user_data`. A profile that has it off stays untouched,
/// so a profile that the browser has loaded is only read.
pub fn turn_off(user_data: &Path, profile: &str) -> Result<(), String> {
    if std::env::var_os("PROBE_NO_SETTING").is_some() {
        return Ok(());
    }
    write_setting(&store::profile_folder(user_data, profile))
        .map_err(|err| format!("the page's profile could not turn preloads off: {err}"))
}

fn write_setting(folder: &Path) -> std::io::Result<()> {
    let path = folder.join("Preferences");
    let mut preferences = match std::fs::read(&path) {
        // the browser drops a damaged file too
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(err) => return Err(err),
    };
    if preferences["net"]["network_prediction_options"] == NEVER {
        return Ok(());
    }
    let net = member(&mut preferences, "net");
    *member(net, "network_prediction_options") = json!(NEVER);
    std::fs::create_dir_all(folder)?;
    write_atomic(&path, preferences.to_string().as_bytes())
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
        store::profile_folder(user_data, "saved").join("Preferences")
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
    fn a_profile_with_preloads_off_is_only_read() {
        let dir = tempfile::tempdir().unwrap();
        turn_off(dir.path(), "saved").unwrap();
        let spaced = "{ \"net\": { \"network_prediction_options\": 2 } }";
        std::fs::write(preferences(dir.path()), spaced).unwrap();
        turn_off(dir.path(), "saved").unwrap();
        assert_eq!(std::fs::read_to_string(preferences(dir.path())).unwrap(), spaced);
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
