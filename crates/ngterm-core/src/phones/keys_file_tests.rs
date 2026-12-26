use super::*;

/// The real path as Windows gives it while another writer renames a new file over `path`: the handle is on the
/// deleted file. No writer replaces a directory.
fn while_another_writer_replaces(path: &Path) -> std::io::Result<PathBuf> {
    let real = path.canonicalize()?;
    Ok(if real.is_dir() {
        real
    } else {
        "/$Extend/$Deleted/03E4".into()
    })
}

#[test]
fn a_file_that_another_writer_replaces_keeps_its_path() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("authorized_keys");
    fs::write(&file, "x\n").unwrap();
    assert_eq!(
        existing(&file, false, while_another_writer_replaces),
        Ok(root.path().canonicalize().unwrap().join("authorized_keys"))
    );
}

/// Makes a link to a file. The answer is false when Windows does not permit links to this account. CI must permit them.
fn link_to_file(target: &str, link: &Path) -> bool {
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, link);
    match made {
        Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) && std::env::var_os("CI").is_none() => {
            eprintln!("SKIPPED: no symlink privilege here ({error})");
            false
        }
        made => {
            made.unwrap();
            true
        }
    }
}

#[cfg(unix)]
#[test]
fn a_linked_file_that_another_writer_replaces_keeps_the_path_of_its_target() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().canonicalize().unwrap().join("keys");
    fs::write(&target, "x\n").unwrap();
    let file = root.path().join("authorized_keys");
    std::os::unix::fs::symlink("keys", &file).unwrap();
    let replacements = std::cell::Cell::new(2);
    let real_path = |path: &Path| match replacements.get() {
        0 => path.canonicalize(),
        left => {
            replacements.set(left - 1);
            while_another_writer_replaces(path)
        }
    };
    assert_eq!(existing(&file, true, real_path), Ok(target));
}

#[cfg(windows)]
#[test]
fn a_relative_link_behind_a_junction_leads_to_the_file_that_windows_opens() {
    let root = tempfile::tempdir().unwrap();
    for directory in ["home", "real/ssh"] {
        fs::create_dir_all(root.path().join(directory)).unwrap();
    }
    fs::write(root.path().join("home/keys"), "home\n").unwrap();
    fs::write(root.path().join("real/keys"), "real\n").unwrap();
    if !link_to_file("..\\keys", &root.path().join("real/ssh/authorized_keys")) {
        return;
    }
    let made = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J", "home\\ssh", "real\\ssh"])
        .current_dir(root.path())
        .status()
        .unwrap();
    assert!(made.success(), "{made}");
    let file = root.path().join("home/ssh/authorized_keys");
    let target = resolve(&file, false).unwrap().unwrap();
    assert_eq!(read(&target), Ok(Some(fs::read(&file).unwrap())));
}

#[cfg(unix)]
#[test]
fn a_link_to_itself_says_what_failed() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("authorized_keys");
    std::os::unix::fs::symlink(&file, &file).unwrap();
    let error = file.canonicalize().unwrap_err();
    assert_eq!(resolve(&file, true), Err(io("resolve", &file, &error)));
}

#[test]
fn a_reader_finds_the_file_during_each_replacement() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("authorized_keys");
    read_during_replacements(&file, &file);
}

#[test]
fn a_reader_finds_a_linked_file_during_each_replacement() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("authorized_keys");
    if link_to_file("keys", &file) {
        read_during_replacements(&file, &root.path().join("keys"));
    }
}

fn read_during_replacements(file: &Path, target: &Path) {
    fs::write(target, "x\n").unwrap();
    let expected = target.canonicalize().unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for _ in 0..500 {
                let new = target.with_file_name("new");
                fs::write(&new, "x\n").unwrap();
                fs::rename(&new, target).unwrap();
            }
        });
        while !writer.is_finished() {
            let found = resolve(file, false).unwrap().unwrap();
            assert_eq!(found, expected);
            assert_eq!(read(&found), Ok(Some(b"x\n".to_vec())));
        }
    });
}
