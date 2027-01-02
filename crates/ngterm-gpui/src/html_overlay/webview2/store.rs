//! The browser stores of `WebView2` pages: two `WebView2` environments per state directory, the web pages' with its user
//! data folder `<state>/browser/webview2` and the local pages' with `<state>/browser/webview2-local` ([`Browser`]), each
//! holding a profile per store (`WebView2`'s multi-profile support). The saved store, always a web page's, is
//! the profile named by the state directory's browser profile id (`ngterm_core::html::profile`, as the WPE host keys
//! `<state>/browser/<id>/` by it), so saved logins outlive the page, the session and the app; every other page gets
//! an `InPrivate` profile of its own, kept in memory and gone with the page, except the profile the browser's anchor
//! holds, which stays loaded until a saved page's anchor replaces it or the app quits. `WebView2` still makes a folder for
//! each such profile, which is removed once the page closed; the anchored profile's folder and any left behind (the app
//! ended first) go when the next run makes its first page.

use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::native_view::Browser;

/// The name of the web pages' user data folder.
pub const WEB_FOLDER: &str = "webview2";

/// The user data folder of `browser`'s environment under the state directory: two browsers cannot share one.
#[must_use]
pub fn user_data_folder(state_dir: &Path, browser: Browser) -> PathBuf {
    state_dir.join("browser").join(match browser {
        Browser::Web => WEB_FOLDER,
        Browser::Local => "webview2-local",
    })
}

/// The saved store's profile name, by the browser profile id.
#[must_use]
pub fn saved_profile(id: Uuid) -> String {
    format!("ngterm-{}", id.hyphenated())
}

/// A name for one page's in-memory profile. No two pages get the same one, a page opened again included: the folder of a
/// closed page's profile goes a while after it ([`remove_later`]).
#[must_use]
pub fn page_profile() -> String {
    format!("{PAGE_PREFIX}{}", Uuid::new_v4().hyphenated())
}

const PAGE_PREFIX: &str = "page-";
/// The folder `WebView2` keeps a named profile in, under the user data folder.
const PROFILE_FOLDER_PREFIX: &str = "WV2Profile_";

/// Where `WebView2` keeps the profile `name` of the environment at `user_data`.
#[must_use]
pub fn profile_folder(user_data: &Path, name: &str) -> PathBuf {
    user_data
        .join("EBWebView")
        .join(format!("{PROFILE_FOLDER_PREFIX}{name}"))
}

/// The in-memory profiles' folders under the environment at `user_data` (the pages' that closed or never closed).
#[must_use]
pub fn page_profile_folders(user_data: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(user_data.join("EBWebView")) else {
        return Vec::new();
    };
    let prefix = format!("{PROFILE_FOLDER_PREFIX}{PAGE_PREFIX}");
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

/// Removes `folder` once `WebView2` let go of it: tried a few times over a few seconds on a thread of its own, since the
/// browser process holds a profile's files a moment past its last page.
pub fn remove_later(folder: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("webview2-profile".to_owned())
        .spawn(move || {
            remove_retrying(&folder, || std::thread::sleep(std::time::Duration::from_secs(2)));
        });
    if let Err(err) = spawned {
        tracing::debug!(%err, "a closed page's profile folder stays until the next start");
    }
}

/// Tries to remove `folder` up to ten times, calling `pause` before each try, until it is gone.
fn remove_retrying(folder: &Path, mut pause: impl FnMut()) {
    for _ in 0..10 {
        pause();
        if !folder.exists() || std::fs::remove_dir_all(folder).is_ok() {
            return;
        }
    }
    tracing::debug!(folder = %folder.display(), "a closed page's profile folder stays until the next start");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `WebView2`'s profile names: ASCII letters, digits and `-`, at most 64 characters.
    fn valid_profile_name(name: &str) -> bool {
        name.len() <= 64 && name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    }

    #[test]
    fn the_stores_are_profiles_of_the_environments_under_the_state_directory() {
        let state = Path::new(r"C:\Users\u\AppData\Local\ngterm");
        let data = user_data_folder(state, Browser::Web);
        assert_eq!(data, state.join("browser").join("webview2"), "saved logins stay there");
        assert_ne!(user_data_folder(state, Browser::Local), data);
        let saved = saved_profile(Uuid::nil());
        let page = page_profile();
        assert!(valid_profile_name(&saved) && valid_profile_name(&page));
        assert_ne!(
            saved_profile(Uuid::new_v4()),
            saved,
            "the profile id keys the saved store"
        );
        assert_eq!(
            profile_folder(&data, &page),
            data.join("EBWebView").join(format!("WV2Profile_{page}"))
        );
    }

    #[test]
    fn only_the_pages_profile_folders_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let page = profile_folder(dir.path(), &page_profile());
        let saved = profile_folder(dir.path(), &saved_profile(Uuid::new_v4()));
        for folder in [&page, &saved] {
            std::fs::create_dir_all(folder).unwrap();
        }
        assert_eq!(page_profile_folders(dir.path()), vec![page]);
        assert!(page_profile_folders(&dir.path().join("missing")).is_empty());
    }
}

#[cfg(test)]
#[path = "store_removal_tests.rs"]
mod removal_tests;
