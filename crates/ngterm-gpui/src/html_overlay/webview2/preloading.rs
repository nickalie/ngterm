//! A profile's "Preload pages" setting, off before `WebView2` loads the profile.
//!
//! The browser process itself fetches what a page's speculation rules name, and follows the redirects, before a
//! navigation. No event of `WebView2` reports such a fetch, and its interface has no switch for one. The setting does:
//! Chromium asks it before each such fetch. It is the preference that the `NetworkPredictionOptions` group policy sets.

use std::path::Path;

use ngterm_core::persist::json::write_atomic;
use serde_json::{Value, json};

/// `NetworkPredictionOptions::kDisabled` of Chromium.
const NEVER: u64 = 2;

/// The file of a profile's settings.
const FILE: &str = "Preferences";

/// Whether the profile in `folder` has the setting off.
pub fn is_off(folder: &Path) -> bool {
    std::fs::read(folder.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|preferences| preferences["net"]["network_prediction_options"] == NEVER)
}

/// Turns the setting off for the profile in `folder`, which no browser may have loaded (`native`'s `prepared`).
pub fn turn_off(folder: &Path) -> Result<(), String> {
    if std::env::var_os("PROBE_NO_SETTING").is_some() {
        return Ok(());
    }
    write_setting(folder).map_err(|err| format!("the page's profile could not turn preloads off: {err}"))
}

fn write_setting(folder: &Path) -> std::io::Result<()> {
    let path = folder.join(FILE);
    let settings = match std::fs::read(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => interrupted_write(folder)?,
        read => read?,
    };
    // the browser starts from no settings after a damaged file too
    let mut preferences = serde_json::from_slice(&settings).unwrap_or_default();
    let net = member(&mut preferences, "net");
    *member(net, "network_prediction_options") = json!(NEVER);
    std::fs::create_dir_all(folder)?;
    write_atomic(&path, preferences.to_string().as_bytes())
}

/// The settings that a browser which ended while it replaced the file left in its newest temporary one: the browser
/// restores them itself only while the file is missing. Empty without such a file.
fn interrupted_write(folder: &Path) -> std::io::Result<Vec<u8>> {
    let entries = match std::fs::read_dir(folder) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut newest = None;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(FILE) && name.ends_with(".tmp") {
            newest = newest.max(Some((entry.metadata()?.modified()?, entry.path())));
        }
    }
    newest.map_or_else(|| Ok(Vec::new()), |(_, path)| std::fs::read(path))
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

    #[test]
    fn a_profile_gets_the_setting_and_keeps_its_others() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("saved");
        assert!(!is_off(&folder), "no file");
        turn_off(&folder).unwrap();
        assert!(is_off(&folder), "a new profile");
        let off = json!({"net": {"network_prediction_options": 2}});
        for (found, written) in [
            (
                r#"{"net": {"network_prediction_options": 1, "kept": true}, "zoom": 1.5}"#,
                json!({"net": {"network_prediction_options": 2, "kept": true}, "zoom": 1.5}),
            ),
            ("{", off.clone()),
            ("[]", off.clone()),
            (r#"{"net": 1}"#, off),
        ] {
            std::fs::write(folder.join(FILE), found).unwrap();
            assert!(!is_off(&folder), "{found}");
            turn_off(&folder).unwrap();
            let read: Value = serde_json::from_slice(&std::fs::read(folder.join(FILE)).unwrap()).unwrap();
            assert_eq!(read, written, "{found}");
        }
    }

    #[test]
    fn a_write_that_a_browser_did_not_end_keeps_its_newest_settings() {
        let dir = tempfile::tempdir().unwrap();
        let now = std::time::SystemTime::now();
        for (name, zoom, age) in [
            ("Preferences1.tmp", 1, 9),
            ("Preferences2.tmp", 2, 5),
            ("Other.tmp", 3, 1),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, json!({"zoom": zoom}).to_string()).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(now - std::time::Duration::from_secs(age)).unwrap();
        }
        turn_off(dir.path()).unwrap();
        let read: Value = serde_json::from_slice(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(read, json!({"net": {"network_prediction_options": 2}, "zoom": 2}));
    }

    #[test]
    fn settings_that_cannot_be_read_stay_for_the_browser() {
        let dir = tempfile::tempdir().unwrap();
        // no read of a folder succeeds
        std::fs::create_dir(dir.path().join("Preferences1.tmp")).unwrap();
        assert!(turn_off(dir.path()).is_err());
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn an_unwritable_profile_is_an_error() {
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(
            turn_off(&file.path().join("saved"))
                .unwrap_err()
                .contains("could not turn preloads off")
        );
    }
}
