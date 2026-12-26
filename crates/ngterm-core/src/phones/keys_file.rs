//! The `authorized_keys` file on disk: which file an edit replaces, the lock its writers share, and the replacement by
//! a rename, so sshd never reads half a file.

use std::fs::{self, File};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use super::Failure;
use super::lines::Lines;
use crate::state_lock::open_lock_file;

fn io(what: &str, path: &Path, error: &std::io::Error) -> Failure {
    Failure::Io(format!("cannot {what} {}: {error}", path.display()))
}

/// The real file behind `file`, or `None` when there is none and `creating` is false. A link is followed to a target
/// this user owns, so the link stays; a link to nothing is refused.
pub(super) fn resolve(file: &Path, creating: bool) -> Result<Option<PathBuf>, Failure> {
    match fs::symlink_metadata(file) {
        Ok(found) => return existing(file, found.is_symlink(), Path::canonicalize).map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(io("read", file, &error)),
    }
    let (Some(parent), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(Failure::Io(format!("{} is not a file", file.display())));
    };
    if !parent.exists() {
        if !creating {
            return Ok(None);
        }
        create_directory(parent).map_err(|error| io("create", parent, &error))?;
    }
    if !creating {
        return Ok(None);
    }
    let parent = parent.canonicalize().map_err(|error| io("resolve", parent, &error))?;
    Ok(Some(parent.join(name)))
}

fn existing(
    file: &Path,
    link: bool,
    real_path: impl Fn(&Path) -> std::io::Result<PathBuf>,
) -> Result<PathBuf, Failure> {
    let target = match (link, file.parent(), file.file_name()) {
        (false, Some(parent), Some(name)) => real_path(parent)
            .map_err(|error| io("resolve", file, &error))?
            .join(name),
        _ => follow(file, real_path)?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let found = fs::metadata(&target).map_err(|error| io("read", &target, &error))?;
        // SAFETY: `geteuid` takes nothing and cannot fail.
        if found.uid() != unsafe { libc::geteuid() } {
            return Err(Failure::NotOwned(target));
        }
    }
    Ok(target)
}

/// How many times [`follow`] asks for the path of a file that other writers replace.
const PATH_REQUESTS: usize = 100;

/// The real path of the file that the link at `file` leads to. The system follows the link, because Windows starts a
/// relative target from the path of the link before a junction, not after it. For a file that another writer replaces
/// after the open, Windows gives the path of the deleted file or an error, so the code asks again.
fn follow(file: &Path, real_path: impl Fn(&Path) -> std::io::Result<PathBuf>) -> Result<PathBuf, Failure> {
    let failed = |error: std::io::Error| {
        if error.kind() == ErrorKind::NotFound {
            Failure::DanglingLink(file.to_owned())
        } else {
            io("resolve", file, &error)
        }
    };
    let link = fs::read_link(file).ok();
    let mut last = Failure::ChangedMeanwhile(file.to_owned());
    for _ in 0..PATH_REQUESTS {
        match real_path(file) {
            Ok(path) if !path.parent().unwrap_or(&path).ends_with("$Extend/$Deleted") => return Ok(path),
            Ok(_) => {}
            Err(error) => {
                // an open asks for no path, so its error is about the link and not about a replacement
                fs::metadata(file).map_err(failed)?;
                last = io("resolve", file, &error);
            }
        }
        if fs::read_link(file).ok() != link {
            return Err(Failure::ChangedMeanwhile(file.to_owned()));
        }
    }
    Err(last)
}

fn create_directory(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    #[cfg(windows)]
    crate::owner_only::restrict(path, true)?;
    Ok(())
}

pub(super) fn read(target: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match fs::read(target) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io("read", target, &error)),
    }
}

/// The lock file beside `target`. No writer removes it: a later one would lock a new file.
pub(super) fn lock_path(target: &Path) -> PathBuf {
    let mut path = target.as_os_str().to_owned();
    path.push(".ngterm-lock");
    path.into()
}

/// Runs `body` on the lines of `target`, none when there is no file, and writes what it changed, also when it then
/// fails. Every writer of ngterm comes through here, one at a time.
pub(super) fn change<T>(target: &Path, body: impl FnOnce(&mut Lines) -> Result<T, Failure>) -> Result<T, Failure> {
    let path = lock_path(target);
    let lock = open_lock_file(&path).map_err(|error| io("open", &path, &error))?;
    lock.lock().map_err(|error| io("lock", &path, &error))?;
    let before = read(target)?;
    let mut lines = Lines::new(before.as_deref().unwrap_or_default());
    let result = body(&mut lines);
    let after = lines.bytes();
    if after != before.as_deref().unwrap_or_default() {
        replace(target, before.as_deref(), &after)?;
    }
    result
}

/// Puts `bytes` in place of `target`, private to this user when it is new. It is refused when `target` no longer holds
/// `before`: other programs do not take the lock, and the rename would drop what they wrote.
fn replace(target: &Path, before: Option<&[u8]>, bytes: &[u8]) -> Result<(), Failure> {
    let directory = target.parent().unwrap_or(target);
    let mut prefix = std::ffi::OsString::from(".");
    prefix.push(target.file_name().unwrap_or_default());
    prefix.push(".ngterm-");
    let mut temporary = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(directory)
        .map_err(|error| Failure::Io(format!("cannot write beside {}: {error}", target.display())))?;
    protect(temporary.as_file(), temporary.path(), target)
        .and_then(|()| temporary.write_all(bytes))
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| io("write", temporary.path(), &error))?;
    if read(target)?.as_deref() != before {
        return Err(Failure::ChangedMeanwhile(target.to_owned()));
    }
    let (file, path) = temporary
        .keep()
        .map_err(|failed| io("write beside", target, &failed.error))?;
    drop(file);
    // not `persist`: on Windows only std's rename replaces a file that a reader opened with delete sharing
    fs::rename(&path, target).map_err(|error| {
        let _ = fs::remove_file(&path);
        io("replace", target, &error)
    })
}

/// The mode of the file replaced; a new file keeps the temporary file's 0600.
#[cfg(unix)]
fn protect(temporary: &File, _path: &Path, target: &Path) -> std::io::Result<()> {
    match fs::metadata(target) {
        Ok(found) => temporary.set_permissions(found.permissions()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The only access Windows' sshd takes a keys file with: SYSTEM and the user, or SYSTEM and the administrators for the
/// file that all of them share.
#[cfg(windows)]
fn protect(_temporary: &File, path: &Path, target: &Path) -> std::io::Result<()> {
    if target
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(super::host_identity::ADMINISTRATORS_KEYS))
    {
        crate::owner_only::restrict_to_administrators(path)
    } else {
        crate::owner_only::restrict(path, false)
    }
}

#[cfg(test)]
#[path = "keys_file_tests.rs"]
mod tests;
