//! The filesystem side of the installers (upstream's `AgentHooksInstaller` helpers and `AgentHooksInstall.writeFile`):
//! reads that tell an absent file from an unreadable one, mode-preserving atomic writes that go through a symlink to
//! its target, and the package copy.
//!
//! On Windows a file has no POSIX mode and no executable bit: [`posix_mode`] is `None` there, so a write keeps no
//! mode and a fresh file takes its folder's inherited ACL (a home's is the user's alone), and the hooks run their
//! scripts through an interpreter rather than by their bit (`hooks_config`). A symlink a user made (with Developer
//! Mode or an elevated token) is still written through to its target.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// A file that exists but cannot be read as UTF-8 text: the installers leave it untouched rather than treat it as
/// absent and write over it with no backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

/// The contents of an existing config file: `None` when absent (a fresh install), the text when readable,
/// [`Unreadable`] when it exists but cannot be read (upstream's `readExistingConfig`). A dangling symlink or a path
/// whose existence cannot be checked is absent, as upstream's `fileExists` reports.
///
/// # Errors
///
/// [`Unreadable`] when the file exists but cannot be read or is not UTF-8.
pub fn read_existing(path: &Path) -> Result<Option<String>, Unreadable> {
    if fs::metadata(path).is_err() {
        return Ok(None);
    }
    let bytes = fs::read(path).map_err(|_| Unreadable)?;
    String::from_utf8(bytes).map(Some).map_err(|_| Unreadable)
}

/// Whether anything is at `path`, a dangling symlink included (lstat, as upstream's `attributesOfItem`).
#[must_use]
pub fn entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The permission bits of the file at `path`, `None` when absent or unreadable (upstream's `posixMode`); always `None`
/// on Windows, which has none.
#[cfg(unix)]
#[must_use]
pub fn posix_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).ok().map(|meta| meta.permissions().mode() & 0o7777)
}

/// Windows has no POSIX mode.
#[cfg(not(unix))]
#[must_use]
pub fn posix_mode(_path: &Path) -> Option<u32> {
    None
}

/// The resolved target when `path` is itself a symlink (the chain followed), else `None` (upstream's `symlinkTarget`).
/// A dangling link resolves one step, so the write recreates its target rather than replacing the link.
#[must_use]
pub fn symlink_target(path: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    if let Ok(resolved) = fs::canonicalize(path) {
        return Some(resolved);
    }
    let link = fs::read_link(path).ok()?;
    Some(path.parent().map_or_else(|| link.clone(), |parent| parent.join(&link)))
}

/// Writes `text` to `path` atomically (a sibling temp renamed over it) with `mode` when given, so a rewrite keeps a
/// restrictive mode instead of the fresh file's default (upstream's `AgentHooksInstall.writeFile`). The temp carries
/// that mode before any contents reach it, so a chmod-600 file's text is never readable more widely, not even for the
/// length of the write or after an interrupted install.
///
/// # Errors
///
/// The temp could not be created, written, synced or renamed over `path`; the temp is removed then.
pub fn write_file(text: &str, path: &Path, mode: Option<u32>) -> io::Result<()> {
    let temp = temp_path(path)?;
    let written = (|| {
        let mut file = open_temp(&temp, mode)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The sibling temp a write of `path` goes through.
fn temp_path(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(format!(".ngterm-{}.tmp", std::process::id()));
    Ok(path.with_file_name(temp_name))
}

/// Creates the temp afresh (a stale one, or anything planted under its name, removed first, so the creation mode
/// applies): owner-only while `mode` is given, then exactly `mode`, both before a byte is written; the umask's
/// default otherwise.
fn open_temp(temp: &Path, mode: Option<u32>) -> io::Result<fs::File> {
    let _ = fs::remove_file(temp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = options.mode(if mode.is_some() { 0o600 } else { 0o666 }).open(temp)?;
        if let Some(mode) = mode {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        options.open(temp)
    }
}

/// Writes `text` through an existing symlink to its target, so a dotfiles-managed link survives, keeping the target's
/// mode, so a chmod-600 file is not widened and a script stays executable (upstream's `writePreservingSymlink`).
///
/// # Errors
///
/// As [`write_file`].
pub fn write_preserving_symlink(text: &str, path: &Path) -> io::Result<()> {
    let target = write_target(path);
    let mode = posix_mode(&target);
    write_file(text, &target, mode)
}

/// The path a write lands on: a symlink's target, else the path itself.
#[must_use]
pub fn write_target(path: &Path) -> PathBuf {
    symlink_target(path).unwrap_or_else(|| path.to_path_buf())
}

/// Whether `path` is itself a symlink (lstat).
#[must_use]
pub fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Whether the file a write of `path` lands on is read-only: its mode says so, or this user may not write it. The
/// rename of [`write_file`] would replace it on Unix all the same, so a write of a user's file asks first. This is
/// ngterm's own rule: upstream's `writeFile` replaces such a file.
#[must_use]
pub fn is_read_only(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| {
        metadata.permissions().readonly()
            || (metadata.is_file()
                && fs::OpenOptions::new().write(true).open(path).is_err_and(|err| {
                    matches!(
                        err.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
                    )
                }))
    })
}

/// Saves `text` as the backup `path`, or under the first free numbered name (`<path>.1`, …) when other contents are
/// there: an earlier backup, or a file of the user's, stays. A backup that already holds `text` is enough.
///
/// # Errors
///
/// As [`write_file`].
pub fn write_backup(text: &str, path: &Path, mode: Option<u32>) -> io::Result<()> {
    let mut backup = path.to_path_buf();
    let mut number = 0;
    while entry_exists(&backup) {
        if read_existing(&backup) == Ok(Some(text.to_owned())) {
            return Ok(());
        }
        number += 1;
        backup = numbered(path, number);
    }
    write_file(text, &backup, mode)
}

/// `path` with `.<number>` after its name.
fn numbered(path: &Path, number: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{number}"));
    name.into()
}

/// What a work folder of [`replace_tree`] holds: the new copy, the tree it replaces, and a lock that lives as long as
/// the process that updates.
const UPDATE_NEW: &str = "new";
const UPDATE_OLD: &str = "old";
const UPDATE_LOCK: &str = "lock";
const UPDATE_SUFFIX: &str = ".ngterm-update";

/// Replaces the directory or absence at `destination` with a copy of `source`. `destination` is a whole tree at each
/// moment but the one between two renames: the copy is made in a work folder beside it. A failed update puts the old
/// tree back, and an update that a crash stopped is settled by the next one.
///
/// # Errors
///
/// The copy failed, or a tree could not be moved.
pub fn replace_tree(source: &Path, destination: &Path) -> io::Result<()> {
    let name = destination
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(UPDATE_SUFFIX);
    let work_base = destination.with_file_name(hidden);
    for work in abandoned_updates(&work_base)? {
        settle_update(&work, destination);
    }
    let (work, lock) = begin_update(&work_base)?;
    let replaced = copy_tree(source, &work.join(UPDATE_NEW)).and_then(|()| {
        if entry_exists(destination) {
            fs::rename(destination, work.join(UPDATE_OLD))?;
        }
        fs::rename(work.join(UPDATE_NEW), destination)
    });
    // Windows does not remove a folder with an open file
    drop(lock);
    settle_update(&work, destination);
    replaced
}

/// A new work folder under the first free name, and its lock.
fn begin_update(work_base: &Path) -> io::Result<(PathBuf, fs::File)> {
    let mut number = 0;
    let work = loop {
        let work = numbered(work_base, number);
        match fs::create_dir(&work) {
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => number += 1,
            created => break created.map(|()| work)?,
        }
    };
    let lock = fs::File::create_new(work.join(UPDATE_LOCK))?;
    // a file system without locks only loses the guard against a second installer
    let _ = lock.try_lock();
    Ok((work, lock))
}

/// The work folders whose process is gone: nothing holds their lock.
fn abandoned_updates(work_base: &Path) -> io::Result<Vec<PathBuf>> {
    let prefix = format!("{}.", work_base.file_name().unwrap_or_default().to_string_lossy());
    let mut abandoned = Vec::new();
    for entry in fs::read_dir(work_base.parent().unwrap_or(Path::new(".")))? {
        let entry = entry?;
        let held = || {
            fs::File::open(entry.path().join(UPDATE_LOCK))
                .is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)))
        };
        if entry.file_name().to_string_lossy().starts_with(&prefix) && !held() {
            abandoned.push(entry.path());
        }
    }
    Ok(abandoned)
}

/// Ends the update in `work`: the old tree goes back when nothing took its place, then the folder goes. A failure only
/// logs, and the folder stays for the next update.
fn settle_update(work: &Path, destination: &Path) {
    let old = work.join(UPDATE_OLD);
    let settled = if entry_exists(&old) && !entry_exists(destination) {
        fs::rename(&old, destination)
    } else {
        Ok(())
    };
    if let Err(err) = settled.and_then(|()| fs::remove_dir_all(work)) {
        tracing::warn!(path = %work.display(), %err, "the work folder of an update was left");
    }
}

/// Copies the directory tree `source` into `destination`, replacing every file the source ships and keeping any other
/// file already there. Modes travel with the files, so the scripts stay executable.
///
/// # Errors
///
/// A directory could not be read or created, or a file could not be replaced or copied.
pub fn copy_tree(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            if entry_exists(&to) && !to.is_dir() {
                fs::remove_file(&to)?;
            }
            fs::copy(&from, &to)?;
            // after a power loss, a rename can outlive the contents of a file that was not synced
            if let Ok(copy) = fs::OpenOptions::new().write(true).open(&to) {
                copy.sync_all()?;
            }
        }
    }
    Ok(())
}

/// Every regular file under `root`, relative to it, sorted: what a package comparison walks.
///
/// # Errors
///
/// A directory under `root` could not be read.
#[cfg(test)]
pub fn relative_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(root, &path, out)?;
            } else if let Ok(relative) = path.strip_prefix(root) {
                out.push(relative.to_path_buf());
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_path_under_a_regular_file_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "x").unwrap();
        let path = file.join("settings.json");
        assert_eq!(read_existing(&path), Ok(None));
        assert!(write_preserving_symlink("{}", &path).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "x");
    }

    #[cfg(unix)]
    #[test]
    fn an_unsearchable_config_parent_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("locked");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("settings.json");
        fs::write(&path, "kept").unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        // root looks up any path: there is nothing to refuse then
        let searchable = fs::metadata(&path).is_ok();
        let existing = read_existing(&path);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        if !searchable {
            assert_eq!(existing, Ok(None));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "kept");
    }

    #[test]
    fn absent_unreadable_and_readable_files_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(read_existing(&path), Ok(None));
        fs::write(&path, b"{}").unwrap();
        assert_eq!(read_existing(&path), Ok(Some("{}".to_owned())));
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(
            read_existing(&path),
            Err(Unreadable),
            "non-UTF-8 is unreadable, not absent"
        );
        #[cfg(unix)]
        {
            let dangling = dir.path().join("dangling");
            symlink(dir.path().join("nowhere"), &dangling).unwrap();
            assert_eq!(read_existing(&dangling), Ok(None));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_rewrite_keeps_the_mode_and_writes_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dotfiles-settings.json");
        fs::write(&target, "old").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("settings.json");
        symlink(&target, &link).unwrap();

        write_preserving_symlink("new", &link).unwrap();

        assert!(
            fs::symlink_metadata(&link).unwrap().file_type().is_symlink(),
            "the link survives"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(posix_mode(&target), Some(0o600));
    }

    /// The temp holds the contents before the rename: it must already be restrictive when opened, and a stale temp
    /// with a wide mode must not lend it its permissions.
    #[cfg(unix)]
    #[test]
    fn the_temp_is_restrictive_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let temp = temp_path(&path).unwrap();
        fs::write(&temp, "stale").unwrap();
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o644)).unwrap();

        let file = open_temp(&temp, Some(0o600)).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 0, "a fresh file, not the stale one");
        assert_eq!(posix_mode(&temp), Some(0o600));
        drop(file);

        write_file("secret", &path, Some(0o600)).unwrap();
        assert_eq!(posix_mode(&path), Some(0o600));
        assert!(!temp.exists());
        write_file("script", &path, Some(0o755)).unwrap();
        assert_eq!(posix_mode(&path), Some(0o755), "a wider mode is applied exactly");
    }

    #[test]
    fn a_fresh_write_without_a_mode_takes_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fresh");
        write_file("x", &path, None).unwrap();
        #[cfg(unix)]
        {
            let mode = posix_mode(&path).unwrap();
            assert_eq!(mode & 0o600, 0o600, "{mode:o}");
        }
        #[cfg(not(unix))]
        assert_eq!(posix_mode(&path), None, "no POSIX mode on Windows");
        assert_eq!(fs::read_to_string(&path).unwrap(), "x");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no temp file left");
    }

    /// A rewrite replaces the file in place, the temp renamed over it, a stale temp included.
    #[test]
    fn a_rewrite_replaces_the_file_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "old").unwrap();
        fs::write(temp_path(&path).unwrap(), "stale").unwrap();
        write_preserving_symlink("new", &path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no temp file left");
        assert_eq!(write_target(&path), path, "no link to follow");
    }

    /// A dangling link resolves one step, relative to its folder, so the write recreates its target and the link
    /// survives.
    #[cfg(unix)]
    #[test]
    fn a_write_through_a_dangling_link_recreates_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("settings.json");
        symlink("dotfiles-settings.json", &link).unwrap();
        let target = dir.path().join("dotfiles-settings.json");
        assert_eq!(symlink_target(&link), Some(target.clone()));
        assert_eq!(write_target(&link), target);

        write_preserving_symlink("new", &link).unwrap();

        assert!(
            fs::symlink_metadata(&link).unwrap().file_type().is_symlink(),
            "the link survives"
        );
        assert_eq!(fs::read_to_string(&link).unwrap(), "new");
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    }

    /// A write that cannot land fails and leaves no temp behind; a path without a file name has no temp to write.
    #[test]
    fn a_failed_write_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let occupied = dir.path().join("settings.json");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("inside"), "kept").unwrap();
        assert!(write_file("new", &occupied, None).is_err(), "a folder in the way");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no temp file left");
        assert_eq!(fs::read_to_string(occupied.join("inside")).unwrap(), "kept");

        let error = write_file("new", &dir.path().join(".."), None).unwrap_err();
        assert_eq!(
            (error.kind(), error.to_string()),
            (io::ErrorKind::InvalidInput, "no file name".to_owned())
        );
    }

    /// Root writes any file: there is nothing to refuse then.
    #[cfg(unix)]
    #[test]
    fn a_file_of_another_user_is_read_only() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        fs::write(&own, "x").unwrap();
        let root = fs::metadata(&own).unwrap().uid() == 0;
        let others = Path::new("/etc/passwd");
        assert!(!fs::metadata(others).unwrap().permissions().readonly());
        assert_eq!(is_read_only(others), !root);
        assert!(!is_read_only(&own));
        assert_eq!(fs::read_to_string(&own).unwrap(), "x", "the question writes nothing");
        assert!(!is_read_only(&dir.path().join("absent")));
    }

    #[test]
    fn a_backup_keeps_each_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("settings.json.bak");
        let first = dir.path().join("settings.json.bak.1");
        fs::write(&backup, "the user's").unwrap();
        for _ in 0..2 {
            write_backup("one", &backup, None).unwrap();
        }
        write_backup("two", &backup, None).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "the user's");
        assert_eq!(fs::read_to_string(&first).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(dir.path().join("settings.json.bak.2")).unwrap(),
            "two"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    /// A new tree, the folder of the installed one, and the work folder of an update beside it.
    struct Update {
        dir: tempfile::TempDir,
        source: PathBuf,
        destination: PathBuf,
        work: PathBuf,
    }

    impl Update {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("source");
            fs::create_dir(&source).unwrap();
            fs::write(source.join("SKILL.md"), "new").unwrap();
            let skills = dir.path().join("skills");
            fs::create_dir(&skills).unwrap();
            Self {
                source,
                destination: skills.join("ngterm"),
                work: skills.join(".ngterm.ngterm-update.0"),
                dir,
            }
        }

        fn tree(path: &Path, text: &str) {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("SKILL.md"), text).unwrap();
        }

        fn installed(&self) -> String {
            fs::read_to_string(self.destination.join("SKILL.md")).unwrap()
        }

        /// What `skills` holds.
        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(self.dir.path().join("skills"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    /// Each place where a crash can stop an update: the next one finishes and leaves nothing beside the tree.
    #[test]
    fn an_update_after_a_crash_installs_and_clears_the_work_folder() {
        for (installed, old) in [(true, false), (false, true), (true, true), (false, false)] {
            let update = Update::new();
            Update::tree(&update.work.join(UPDATE_NEW), "half");
            fs::write(update.work.join(UPDATE_LOCK), "").unwrap();
            if installed {
                Update::tree(&update.destination, "installed");
            }
            if old {
                Update::tree(&update.work.join(UPDATE_OLD), "old");
            }
            replace_tree(&update.source, &update.destination).unwrap();
            assert_eq!(update.installed(), "new");
            assert_eq!(update.names(), ["ngterm"]);
        }
    }

    /// A crash between the two renames, then a copy that cannot start: the old tree is back all the same.
    #[test]
    fn a_failed_update_after_a_crash_still_brings_the_old_tree_back() {
        let update = Update::new();
        Update::tree(&update.work.join(UPDATE_OLD), "old");
        assert!(replace_tree(&update.dir.path().join("absent"), &update.destination).is_err());
        assert_eq!(update.installed(), "old");
        assert_eq!(update.names(), ["ngterm"]);
    }

    #[test]
    fn an_update_leaves_the_work_folder_of_a_running_one() {
        let update = Update::new();
        let (work, lock) = begin_update(&update.work.with_file_name(".ngterm.ngterm-update")).unwrap();
        assert_eq!(work, update.work);
        Update::tree(&work.join(UPDATE_NEW), "theirs");

        replace_tree(&update.source, &update.destination).unwrap();

        assert_eq!(update.installed(), "new");
        assert_eq!(
            fs::read_to_string(work.join(UPDATE_NEW).join("SKILL.md")).unwrap(),
            "theirs"
        );
        drop(lock);
        replace_tree(&update.source, &update.destination).unwrap();
        assert_eq!(update.names(), ["ngterm"]);
    }

    #[test]
    fn a_tree_without_a_file_name_is_not_replaced() {
        let update = Update::new();
        let error = replace_tree(&update.source, &update.dir.path().join("..")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn copy_tree_replaces_shipped_files_and_keeps_others() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src");
        fs::create_dir_all(source.join("shell")).unwrap();
        fs::write(source.join("run.sh"), "new").unwrap();
        #[cfg(unix)]
        fs::set_permissions(source.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(source.join("shell/integration.sh"), "rc").unwrap();
        let destination = dir.path().join("dst");
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("run.sh"), "old").unwrap();
        fs::write(destination.join("extra.sh"), "kept").unwrap();

        copy_tree(&source, &destination).unwrap();

        assert_eq!(fs::read_to_string(destination.join("run.sh")).unwrap(), "new");
        #[cfg(unix)]
        assert_eq!(posix_mode(&destination.join("run.sh")), Some(0o755));
        assert_eq!(fs::read_to_string(destination.join("extra.sh")).unwrap(), "kept");
        assert_eq!(
            relative_files(&destination).unwrap(),
            [
                PathBuf::from("extra.sh"),
                "run.sh".into(),
                "shell/integration.sh".into()
            ]
        );
    }
}
