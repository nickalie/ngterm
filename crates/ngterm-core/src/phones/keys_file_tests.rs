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

#[cfg(unix)]
#[test]
fn a_linked_file_that_another_writer_replaces_keeps_the_path_of_its_target() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    for directory in ["home", "real/deep"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    let target = root.join("real/keys");
    fs::write(&target, "x\n").unwrap();
    symlink(root.join("real/deep"), root.join("home/dotfiles")).unwrap();
    symlink("../keys", root.join("real/deep/second")).unwrap();
    let file = root.join("home/authorized_keys");
    symlink("dotfiles/second", &file).unwrap();
    assert_eq!(existing(&file, true, while_another_writer_replaces), Ok(target));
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

#[cfg(unix)]
#[test]
fn a_link_to_the_directory_above_leads_to_that_directory() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("home/authorized_keys");
    fs::create_dir(root.path().join("home")).unwrap();
    std::os::unix::fs::symlink("..", &file).unwrap();
    assert_eq!(resolve(&file, false), Ok(Some(root.path().canonicalize().unwrap())));
}

#[test]
fn a_reader_finds_the_file_during_each_replacement() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("authorized_keys");
    fs::write(&file, "x\n").unwrap();
    let expected = root.path().canonicalize().unwrap().join("authorized_keys");
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for _ in 0..500 {
                let new = root.path().join("new");
                fs::write(&new, "x\n").unwrap();
                fs::rename(&new, &file).unwrap();
            }
        });
        while !writer.is_finished() {
            let target = resolve(&file, false).unwrap().unwrap();
            assert_eq!(target, expected);
            assert_eq!(read(&target), Ok(Some(b"x\n".to_vec())));
        }
    });
}
