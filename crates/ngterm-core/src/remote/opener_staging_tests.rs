//! Upstream's `OpenerStagingTests`, and the copies' folder.

use super::*;
use crate::paths::MapEnv;

fn staged_folders(staging: &OpenerStaging) -> Vec<String> {
    fs::read_dir(staging.root())
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Upstream's `aStagedCopyIsWrittenUnderItsNameInAPrivateFolder`.
#[test]
fn a_staged_copy_is_written_under_its_name_in_a_private_folder() {
    let dir = tempfile::tempdir().unwrap();
    let staging = OpenerStaging::new(dir.path().join("open"));
    let path = staging.stage("notes.md", b"# hi", 4).unwrap();
    assert_eq!(path.file_name().unwrap(), "notes.md");
    assert_eq!(fs::read(&path).unwrap(), b"# hi");
    assert_eq!(path.parent().unwrap().parent().unwrap(), staging.root());
    #[cfg(unix)]
    {
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(staging.root()), 0o700);
        assert_eq!(mode(&path), 0o600);
    }
}

/// Upstream's `anUnsafeNameStagesNothing`.
#[test]
fn an_unsafe_name_stages_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let staging = OpenerStaging::new(dir.path().join("open"));
    for name in ["", ".", "..", "a/b.md", "a\0.md"] {
        assert_eq!(
            staging.stage(name, b"x", 1),
            Err(StagingFailure::UnsafeName),
            "{name:?}"
        );
    }
    assert!(staged_folders(&staging).is_empty());
}

/// Upstream's `aSizeOverItsKindsCapOrNotAPreviewKindStagesNothing`.
#[test]
fn a_size_over_its_kinds_cap_or_not_a_preview_kind_stages_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let staging = OpenerStaging::new(dir.path().join("open"));
    let over = crate::html::markdown_page::MAX_BYTES as u64 + 1;
    assert_eq!(staging.stage("notes.md", b"", over), Err(StagingFailure::TooLarge));
    assert_eq!(staging.stage("a.zip", b"x", 1), Err(StagingFailure::TooLarge));
    assert!(staged_folders(&staging).is_empty());
}

/// Upstream's `bytesThatDoNotMatchTheOfferedSizeLeaveNoCopy`.
#[test]
fn bytes_that_do_not_match_the_offered_size_leave_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let staging = OpenerStaging::new(dir.path().join("open"));
    assert_eq!(staging.stage("notes.md", b"abc", 4), Err(StagingFailure::SizeMismatch));
    assert!(staged_folders(&staging).is_empty());
}

/// Upstream's `stagingAndASweepRemoveCopiesOlderThanAnHour`.
#[test]
fn staging_and_a_sweep_remove_copies_older_than_an_hour() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("open");
    let old = OpenerStaging::new(root.clone()).stage("old.md", b"o", 1).unwrap();
    let keep = root.join("not-a-copy");
    fs::create_dir(&keep).unwrap();
    let later = SystemTime::now() + RETENTION + Duration::from_secs(60);
    let fresh = OpenerStaging::at(root.clone(), later).stage("new.md", b"n", 1).unwrap();
    assert!(!old.exists());
    assert!(fresh.exists());
    OpenerStaging::at(root, later + RETENTION + Duration::from_secs(60)).sweep();
    assert!(!fresh.exists());
    assert!(keep.exists());
}

/// Upstream's `sweepAndRemoveLeaveEverythingUnderARootThatIsNotPrivate`: a root that is a symlink is not this user's
/// private folder, whatever it points at.
#[cfg(unix)]
#[test]
fn sweep_and_remove_leave_everything_under_a_root_that_is_not_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let old = target.join(Uuid::new_v4().to_string());
    fs::create_dir_all(&old).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    let link = dir.path().join("open");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let staging = OpenerStaging::at(link.clone(), SystemTime::now() + RETENTION * 2);
    staging.sweep();
    staging.remove(&link.join(old.file_name().unwrap()).join("a.md"));
    assert!(old.exists());
}

/// Upstream's `removeDeletesOnlyAStagedCopysFolder`.
#[test]
fn remove_deletes_only_a_staged_copys_folder() {
    let dir = tempfile::tempdir().unwrap();
    let staging = OpenerStaging::new(dir.path().join("open"));
    let path = staging.stage("notes.md", b"x", 1).unwrap();
    let outside = dir.path().join("outside.md");
    fs::write(&outside, "y").unwrap();
    staging.remove(&outside);
    staging.remove(&path);
    assert!(outside.exists());
    assert!(staged_folders(&staging).is_empty());
}

#[test]
fn the_copies_live_beside_the_pastes() {
    let env = MapEnv::new().with("NGTERM_STATE_DIR", "/state");
    assert_eq!(default_root(&env), PathBuf::from("/state/open"));
    assert_eq!(
        crate::paste_transfer::staging::default_root(&env),
        PathBuf::from("/state/paste")
    );
}
