//! Upstream's `PasteStagingTests`, and the pastes' folder per OS.

use std::io::Cursor;

use super::super::bundle::tests::{Fixture, bundle_of};
use super::super::bundle::{file_entries, image_entries};
use super::*;
use crate::paths::MapEnv;

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_received_bundle_places_each_item_in_its_own_subfolder_in_offer_order() {
    let fixture = Fixture::new();
    let first = fixture.file("one/report.png", "first");
    let second = fixture.file("two/report.png", "second");
    let folder = fixture.folder("pics", &[("sub/y.txt", "why")]);
    let staging = PasteStaging::new(fixture.root().join("stage/paste"));

    let raw = bundle_of(&file_entries(&[&first, &second, &folder], Limits::STANDARD).unwrap());
    let paths = staging.receive(Cursor::new(raw), Limits::STANDARD).unwrap();

    assert_eq!(paths.len(), 3);
    let names: Vec<_> = paths
        .iter()
        .map(|path| Path::new(path).file_name().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["report.png", "report.png", "pics"]);
    assert_ne!(paths[0], paths[1]);
    assert_eq!(fs::read_to_string(&paths[0]).unwrap(), "first");
    assert_eq!(fs::read_to_string(&paths[1]).unwrap(), "second");
    assert_eq!(
        fs::read_to_string(Path::new(&paths[2]).join("sub/y.txt")).unwrap(),
        "why"
    );
    assert!(paths.iter().all(|path| Path::new(path).starts_with(staging.root())));
    #[cfg(unix)]
    {
        assert_eq!(mode(staging.root()), 0o700);
        assert_eq!(mode(Path::new(&paths[0])), 0o600);
    }
}

#[test]
fn a_staged_image_is_written_under_its_name() {
    let fixture = Fixture::new();
    let staging = PasteStaging::new(fixture.root().join("paste"));
    let path = staging.stage_image(&[1, 2, 3], "clipboard-1.png").unwrap();
    assert_eq!(Path::new(&path).file_name().unwrap(), "clipboard-1.png");
    assert_eq!(fs::read(&path).unwrap(), [1, 2, 3]);
}

#[cfg(unix)]
#[test]
fn a_root_that_is_a_symlink_or_not_private_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = Fixture::new();
    let real = fixture.root().join("real");
    fs::create_dir(&real).unwrap();
    let link = fixture.root().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(
        PasteStaging::new(link.clone()).stage_image(&[1], "a.png"),
        Err(PasteError::UnsafeRoot(link.display().to_string()))
    );
    fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        PasteStaging::new(real.clone()).stage_image(&[1], "a.png"),
        Err(PasteError::UnsafeRoot(real.display().to_string()))
    );
}

#[test]
fn a_failed_receive_leaves_no_partial_folder() {
    let fixture = Fixture::new();
    let staging = PasteStaging::new(fixture.root().join("paste"));
    let raw = "ngterm-paste 1\n{\"root\":0,\"path\":\"a\",\"kind\":\"dir\",\"size\":0}\n\
               {\"root\":0,\"path\":\"a/b\",\"kind\":\"file\",\"size\":9}\nabc";
    assert_eq!(
        staging.receive(Cursor::new(raw), Limits::STANDARD),
        Err(PasteError::Truncated)
    );
    assert_eq!(fs::read_dir(staging.root()).unwrap().count(), 0);
}

#[test]
fn an_entry_is_never_created_over_an_existing_name() {
    let fixture = Fixture::new();
    let folder = fixture.root().join("batch");
    make_directory(&folder).unwrap();
    let mut batch = Batch {
        folder: folder.clone(),
        paths: Vec::new(),
    };
    let header = Header::new(0, "x.txt", Kind::File, 0);
    batch.create(&header, |_| Ok(())).unwrap();
    assert_eq!(
        batch.create(&header, |_| Ok(())),
        Err(PasteError::Exists("x.txt".to_owned()))
    );
    assert_eq!(
        make_directory(&folder.join("0")),
        Err(PasteError::Exists("0".to_owned()))
    );
}

#[test]
fn staging_removes_pastes_older_than_the_retention() {
    let fixture = Fixture::new();
    let root = fixture.root().join("paste");
    let old = PasteStaging::new(root.clone()).stage_image(&[1], "old.png").unwrap();
    let keep = root.join("not-a-paste");
    fs::create_dir(&keep).unwrap();

    let later = SystemTime::now() + RETENTION + Duration::from_secs(60);
    let fresh = PasteStaging::at(root, later).stage_image(&[2], "new.png").unwrap();

    assert!(!Path::new(&old).exists());
    assert!(Path::new(&fresh).exists());
    assert!(keep.exists());
}

#[test]
fn an_image_over_the_limit_or_with_an_unsafe_name_is_refused() {
    let fixture = Fixture::new();
    let staging = PasteStaging::new(fixture.root().join("paste"));
    assert_eq!(
        staging.stage_image(&[1], ".."),
        Err(PasteError::BadPath("..".to_owned()))
    );
    assert!(image_entries(&[1], "a.png", Limits::STANDARD).is_ok());
}

#[test]
fn the_pastes_folder_is_the_dev_state_dir_or_the_users_cache() {
    let state = MapEnv::default().with(crate::paths::STATE_DIR_ENV, "/dev-state");
    assert_eq!(default_root(&state), PathBuf::from("/dev-state").join("paste"));
    if cfg!(windows) {
        let env = MapEnv::default().with_known_folder(KnownFolder::LocalAppData, r"C:\Users\me\AppData\Local");
        assert_eq!(
            default_root(&env),
            PathBuf::from(r"C:\Users\me\AppData\Local\ngterm\paste")
        );
    } else if cfg!(target_os = "macos") {
        let env = MapEnv::default().with("HOME", "/Users/me");
        assert_eq!(
            default_root(&env),
            PathBuf::from("/Users/me/Library/Caches/ngterm/paste")
        );
    } else {
        let home = MapEnv::default().with("HOME", "/home/me");
        assert_eq!(default_root(&home), PathBuf::from("/home/me/.cache/ngterm/paste"));
        let xdg = home.clone().with("XDG_CACHE_HOME", "/xdg/cache");
        assert_eq!(default_root(&xdg), PathBuf::from("/xdg/cache/ngterm/paste"));
        let relative = home.with("XDG_CACHE_HOME", "relative");
        assert_eq!(default_root(&relative), PathBuf::from("/home/me/.cache/ngterm/paste"));
    }
}
