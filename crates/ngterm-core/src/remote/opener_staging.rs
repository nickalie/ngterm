//! The private copies of files an `open` rule runs on when they live on another host (upstream's `OpenerStaging.swift`):
//! `<root>/<uuid>/<name>`, kept [`RETENTION`] so the rule's program can still read the copy. The root and each folder
//! are made as a paste's are ([`crate::paste_transfer::staging`]): on Unix `0700` folders and a `0600` file of this
//! user, created exclusively, never through a symlink; on Windows they keep the ACL they inherit from the user's
//! profile.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::paste_transfer::bundle::is_safe_component;
use crate::paste_transfer::staging::{cache_folder, is_private_directory, prepare_root, private_builder, prune};
use crate::paths::Env;

/// How long a staged copy is kept.
pub const RETENTION: Duration = Duration::from_hours(1);

/// The copies' folder: `open` in a set `NGTERM_STATE_DIR`, else `ngterm/open` in the user's cache folder.
#[must_use]
pub fn default_root(env: &dyn Env) -> PathBuf {
    cache_folder(env, "open")
}

/// Why a copy was not staged (upstream's `OpenerStaging.Failure`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StagingFailure {
    #[error("the offered name is not a plain file name")]
    UnsafeName,
    #[error("the offered file is larger than its page could read")]
    TooLarge,
    #[error("the file did not arrive at its offered size")]
    SizeMismatch,
    #[error("{0}")]
    System(String),
}

/// Stages copies under `root`, sweeping against `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenerStaging {
    root: PathBuf,
    now: SystemTime,
}

impl OpenerStaging {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self::at(root, SystemTime::now())
    }

    /// A staging that takes `now` as the present (tests).
    #[must_use]
    pub fn at(root: PathBuf, now: SystemTime) -> Self {
        Self { root, now }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Writes `data`, received for a file offered as `name` of `size` bytes, and returns the copy's path. The name and
    /// size are another host's word: a name that is not one plain component, a size past the cap of the page that name
    /// opens as, or bytes of another length stage nothing.
    ///
    /// # Errors
    ///
    /// The refusal, an unsafe root, or a folder or file that cannot be written.
    pub fn stage(&self, name: &str, data: &[u8], size: u64) -> Result<PathBuf, StagingFailure> {
        if !is_safe_component(name) {
            return Err(StagingFailure::UnsafeName);
        }
        let cap = crate::link_policy::preview_bytes(name).ok_or(StagingFailure::TooLarge)?;
        if size > cap as u64 {
            return Err(StagingFailure::TooLarge);
        }
        if data.len() as u64 != size {
            return Err(StagingFailure::SizeMismatch);
        }
        prepare_root(&self.root).map_err(|error| StagingFailure::System(error.to_string()))?;
        self.sweep();
        let folder = self.root.join(Uuid::new_v4().to_string());
        private_builder()
            .create(&folder)
            .map_err(|error| system("create", &folder, &error))?;
        let path = folder.join(name);
        let written = private_file(&path)
            .map_err(|error| system("create", &path, &error))
            .and_then(|mut file| file.write_all(data).map_err(|error| system("write", &path, &error)));
        if let Err(error) = written {
            let _ = fs::remove_dir_all(&folder);
            return Err(error);
        }
        Ok(path)
    }

    /// Removes copies older than [`RETENTION`], and nothing under a root that is not this user's private folder.
    pub fn sweep(&self) {
        if is_private_directory(&self.root) {
            prune(
                &self.root,
                self.now.checked_sub(RETENTION).unwrap_or(SystemTime::UNIX_EPOCH),
            );
        }
    }

    /// Deletes the folder holding the copy at `path`, and nothing that is not a copy staged here.
    pub fn remove(&self, path: &Path) {
        let Some(folder) = path.parent() else { return };
        let staged = folder.parent() == Some(self.root.as_path())
            && folder
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| Uuid::parse_str(name).is_ok());
        if staged && is_private_directory(&self.root) {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

/// A new file at `path`, created exclusively and never through a symlink; on Unix `0600`.
fn private_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    options.open(path)
}

fn system(action: &str, path: &Path, error: &std::io::Error) -> StagingFailure {
    StagingFailure::System(format!(
        "cannot {action} {}: {}",
        path.display(),
        crate::hooks::read_error_reason(error)
    ))
}

#[cfg(test)]
#[path = "opener_staging_tests.rs"]
mod tests;
