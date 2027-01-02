//! Where `WKWebsiteDataStore`'s profiles are named. The data itself lives in `WebKit`'s stores, keyed by those UUIDs.

use uuid::Uuid;

use super::*;

#[test]
fn profiles_are_named_by_kind() {
    assert_eq!(
        saved_profile(Uuid::nil()),
        "ngterm-00000000-0000-0000-0000-000000000000"
    );
    let page = page_profile();
    assert!(page.starts_with("page-"));
    assert_ne!(page_profile(), page);
}

#[test]
fn the_folders_sit_under_the_state_directory() {
    let state = Path::new("/state");
    for browser in [Browser::Web, Browser::Local] {
        assert_eq!(user_data_folder(state, browser), Path::new("/state/browser/wkwebview"));
    }
    assert_eq!(profile_folder(state, "ngterm-x"), Path::new("/state/ngterm-x"));
}

#[test]
fn no_page_profile_keeps_a_folder_to_sweep() {
    let state = tempfile::tempdir().unwrap();
    let left = state.path().join("page-left");
    std::fs::create_dir(&left).unwrap();
    assert_eq!(page_profile_folders(state.path()), Vec::<PathBuf>::new());
    remove_later(left.clone());
    assert!(left.is_dir(), "WebKit owns its data: nothing on disk is removed here");
}
