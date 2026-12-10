//! The private folder a paste is written into on the host whose program opens it (upstream's `PasteStaging.swift`):
//! one fresh folder per paste, one numbered subfolder per offered item, removed again when the paste fails. Pastes
//! older than [`RETENTION`] are removed when the next one is staged.
//!
//! On Unix the root must be a real `0700` directory of this user, never a symlink, and every folder and file is
//! created `0700` / `0600` and exclusively, as `agent upload` keeps its files; on Windows they keep the ACL they inherit
//! from the user's profile.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use super::PasteError;
use super::bundle::{self, Header, Kind, Limits, Reader};
use crate::paths::{APP_DIR_NAME, Env, KnownFolder, home_dir, join_relative};

/// How long a staged paste is kept.
pub const RETENTION: Duration = Duration::from_hours(24);

/// The pastes' folder: `paste` in a set `NGTERM_STATE_DIR` (a dev or test instance keeps its own), else `ngterm/paste`
/// in the user's cache folder: `~/Library/Caches` on macOS, `$XDG_CACHE_HOME` or `~/.cache` on other Unix, the local
/// application data on Windows.
#[must_use]
pub fn default_root(env: &dyn Env) -> PathBuf {
    cache_folder(env, "paste")
}

/// `name` in a set `NGTERM_STATE_DIR`, else `ngterm/<name>` in the user's cache folder, as [`default_root`] says.
#[must_use]
pub fn cache_folder(env: &dyn Env, name: &str) -> PathBuf {
    if let Some(state) = env.var(crate::paths::STATE_DIR_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(state).join(name);
    }
    let cache = if cfg!(windows) {
        env.known_folder(KnownFolder::LocalAppData)
    } else if cfg!(target_os = "macos") {
        home_dir(env).map(|home| join_relative(&home, "Library/Caches"))
    } else {
        env.var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home_dir(env).map(|home| join_relative(&home, ".cache")))
    };
    cache
        .unwrap_or_else(|| crate::paths::fallback_dir(env))
        .join(APP_DIR_NAME)
        .join(name)
}

/// Stages pastes under `root`, pruning against `now`.
#[derive(Debug, Clone)]
pub struct PasteStaging {
    root: PathBuf,
    now: SystemTime,
}

impl PasteStaging {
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

    /// Stages the bundle read from `input` and returns its items' paths in offer order.
    ///
    /// # Errors
    ///
    /// The bundle's own refusals, an unsafe root, or a folder or file that cannot be created.
    pub fn receive(&self, input: impl Read, limits: Limits) -> Result<Vec<String>, PasteError> {
        let mut reader = Reader::new(input, limits);
        self.stage(|batch| {
            while let Some(header) = reader.next_header()? {
                batch.create(&header, |file| reader.copy_body(file))?;
            }
            Ok(())
        })
    }

    /// Writes one image named `name` and returns its path.
    ///
    /// # Errors
    ///
    /// An unsafe name or root, an image over the limit, or a file that cannot be written.
    pub fn stage_image(&self, image: &[u8], name: &str) -> Result<String, PasteError> {
        let entries = bundle::image_entries(image, name, Limits::STANDARD)?;
        let paths = self.stage(|batch| batch.create(&entries[0].header, |file| Ok(file.write_all(image)?)))?;
        Ok(paths.into_iter().next().unwrap_or_default())
    }

    fn stage(&self, fill: impl FnOnce(&mut Batch) -> Result<(), PasteError>) -> Result<Vec<String>, PasteError> {
        prepare_root(&self.root)?;
        prune(
            &self.root,
            self.now.checked_sub(RETENTION).unwrap_or(SystemTime::UNIX_EPOCH),
        );
        let folder = self.root.join(Uuid::new_v4().to_string());
        make_directory(&folder)?;
        let mut batch = Batch {
            folder: folder.clone(),
            paths: Vec::new(),
        };
        let mut filled = fill(&mut batch);
        if filled.is_ok() && batch.paths.is_empty() {
            filled = Err(PasteError::Empty);
        }
        match filled {
            Ok(()) => Ok(batch.paths),
            Err(error) => {
                let _ = fs::remove_dir_all(&folder);
                Err(error)
            }
        }
    }
}

/// Makes `root` and accepts it only as a directory [`is_private_directory`] accepts, so a planted symlink, or on Unix
/// a shared folder, is never written into.
pub(crate) fn prepare_root(root: &Path) -> Result<(), PasteError> {
    if let Some(parent) = root.parent() {
        fs::create_dir_all(parent).map_err(|error| system(parent, &error))?;
    }
    match private_builder().create(root) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(system(root, &error)),
        _ => {}
    }
    if is_private_directory(root) {
        Ok(())
    } else {
        Err(PasteError::UnsafeRoot(root.display().to_string()))
    }
}

/// Whether `path` itself, not a symlink to it, is a directory: on Unix one of this user that only this user may open
/// (`0700`); Windows checks no owner or access list.
pub(crate) fn is_private_directory(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        metadata.is_dir() && metadata.uid() == me && metadata.mode() & 0o777 == 0o700
    }
    #[cfg(not(unix))]
    {
        metadata.is_dir() && !metadata.file_type().is_symlink()
    }
}

/// Removes the UUID-named folders under `root` last changed before `cutoff`.
pub(crate) fn prune(root: &Path, cutoff: SystemTime) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|name| Uuid::parse_str(name).is_ok());
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|changed| changed < cutoff);
        if named && old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

pub(crate) fn private_builder() -> fs::DirBuilder {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    builder
}

fn make_directory(path: &Path) -> Result<(), PasteError> {
    private_builder().create(path).map_err(|error| {
        if error.kind() == ErrorKind::AlreadyExists {
            PasteError::Exists(last_component(path))
        } else {
            system(path, &error)
        }
    })
}

fn last_component(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn system(path: &Path, error: &io::Error) -> PasteError {
    PasteError::System(format!(
        "cannot create {}: {}",
        path.display(),
        crate::hooks::read_error_reason(error)
    ))
}

/// One paste being written: every entry is created exclusively, so a name that differs only by case on a
/// case-insensitive volume is refused rather than merged.
struct Batch {
    folder: PathBuf,
    paths: Vec<String>,
}

impl Batch {
    fn create(
        &mut self,
        header: &Header,
        body: impl FnOnce(&mut fs::File) -> Result<(), PasteError>,
    ) -> Result<(), PasteError> {
        let container = self.folder.join(header.root.to_string());
        let path = header
            .path
            .split('/')
            .fold(container.clone(), |path, part| path.join(part));
        if header.root == self.paths.len() {
            make_directory(&container)?;
            self.paths.push(path.display().to_string());
        }
        if header.kind == Kind::Dir {
            return make_directory(&path);
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&path).map_err(|error| {
            if error.kind() == ErrorKind::AlreadyExists {
                PasteError::Exists(header.path.clone())
            } else {
                system(&path, &error)
            }
        })?;
        body(&mut file)?;
        file.flush()?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "staging_tests.rs"]
mod tests;
