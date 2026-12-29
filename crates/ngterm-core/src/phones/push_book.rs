//! The registrations that the push relay gave the paired phones, by the key of the phone (upstream's `PhonePushBook`).
//! Who has a registration can send alerts to its phone, so the file is private to this user. Its writers, `ngtermctl` and
//! each host, share a lock file and replace it by a rename.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use super::{AuthorizedPhones, PhoneKey};
use crate::state_lock::open_lock_file;

const FILE_NAME: &str = "phone-push.json";
/// The most bytes of a registration; those of the relay are far shorter.
const REGISTRATION_LIMIT: usize = 2048;

/// Why the book did not change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("the registration is not a relay registration")]
    MalformedRegistration,
    #[error("no paired phone has this key")]
    UnknownPhone,
    #[error("{0}")]
    Io(String),
}

fn io(what: &str, path: &Path, error: &std::io::Error) -> Failure {
    Failure::Io(format!("cannot {what} {}: {error}", path.display()))
}

/// Each registration by the base64 of its phone's key.
pub type Entries = BTreeMap<String, String>;

/// The book of one state directory.
#[derive(Debug, Clone)]
pub struct PushBook {
    file: PathBuf,
}

impl PushBook {
    #[must_use]
    pub fn new(state_dir: &Path) -> Self {
        Self {
            file: state_dir.join(FILE_NAME),
        }
    }

    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The registrations; none when there is no file or it is malformed.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn entries(&self) -> Result<Entries, Failure> {
        match std::fs::read(&self.file) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Entries::new()),
            Err(error) => Err(io("read", &self.file, &error)),
        }
    }

    /// Files `registration` for `key`, which must be the key of one of `phones`.
    ///
    /// # Errors
    ///
    /// [`Failure`] says why it was not filed.
    pub fn set(&self, registration: &str, key: &PhoneKey, phones: &AuthorizedPhones) -> Result<(), Failure> {
        if !is_registration(registration) {
            return Err(Failure::MalformedRegistration);
        }
        self.update(|entries| {
            let key = key.base64();
            if !paired(phones)?.contains(&key) {
                return Err(Failure::UnknownPhone);
            }
            entries.insert(key, registration.to_owned());
            Ok(())
        })
    }

    /// Drops the registration of `key`; with `sent`, only while it is still that one, so a late refusal of an old
    /// registration keeps a newer one.
    ///
    /// # Errors
    ///
    /// The file cannot be read or replaced.
    pub fn clear(&self, key: &str, sent: Option<&str>) -> Result<(), Failure> {
        self.update(|entries| {
            if sent.is_none_or(|sent| entries.get(key).is_some_and(|filed| filed == sent)) {
                entries.remove(key);
            }
            Ok(())
        })
    }

    /// Drops the registrations of the keys that are no longer paired, and returns the rest. `phones` is read under the
    /// lock of the book, so no phone that was paired meanwhile loses its registration.
    ///
    /// # Errors
    ///
    /// The keys file or the book cannot be read, or the book cannot be replaced.
    pub fn reconciled(&self, phones: &AuthorizedPhones) -> Result<Entries, Failure> {
        self.update(|entries| {
            let paired = paired(phones)?;
            entries.retain(|key, _| paired.contains(key));
            Ok(entries.clone())
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut Entries) -> Result<T, Failure>) -> Result<T, Failure> {
        let directory = self.file.parent().unwrap_or(&self.file);
        std::fs::create_dir_all(directory).map_err(|error| io("create", directory, &error))?;
        let lock_path = self.file.with_extension("json.lock");
        let lock = open_lock_file(&lock_path).map_err(|error| io("open", &lock_path, &error))?;
        lock.lock().map_err(|error| io("lock", &lock_path, &error))?;
        let before = self.entries()?;
        let mut entries = before.clone();
        let result = change(&mut entries)?;
        if entries != before {
            self.replace(directory, &entries)
                .map_err(|error| io("replace", &self.file, &error))?;
        }
        Ok(result)
    }

    fn replace(&self, directory: &Path, entries: &Entries) -> std::io::Result<()> {
        // tempfile gives it the mode 0600
        let mut temporary = tempfile::Builder::new().prefix(".phone-push.").tempfile_in(directory)?;
        #[cfg(windows)]
        crate::owner_only::restrict(temporary.path(), false)?;
        temporary.write_all(&serde_json::to_vec(entries)?)?;
        temporary.as_file().sync_all()?;
        // not `persist`: on Windows only std's rename replaces a file that a reader has open
        let (file, path) = temporary.keep().map_err(|failed| failed.error)?;
        drop(file);
        std::fs::rename(&path, &self.file).inspect_err(|_| {
            let _ = std::fs::remove_file(&path);
        })
    }
}

fn is_registration(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    !text.is_empty() && text.len() <= REGISTRATION_LIMIT && text.bytes().all(plain)
}

/// The keys of `phones`, in base64.
fn paired(phones: &AuthorizedPhones) -> Result<Vec<String>, Failure> {
    let keys = phones.keys().map_err(|failure| Failure::Io(failure.to_string()))?;
    Ok(keys.into_iter().map(|(_, key)| key).collect())
}

#[cfg(test)]
#[path = "push_book_tests.rs"]
pub(crate) mod tests;
