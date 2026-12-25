//! The phone keys ngterm installs in one `authorized_keys` file, and the pairing rows that install them (upstream's
//! `AuthorizedPhones`). A phone's line is `<options> <type> <key> ngterm-phone:<uuid>:<yyyy-mm-dd>:<name>`; each line
//! ngterm did not write is kept byte for byte. The path is always the caller's, so a test never reaches the user's own.

use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::invite::PairingInvite;
use super::lines::{
    AuthorizedPhone, Invite, Lines, PendingPhone, clean_name, entry_line, invite_line, local_day, redeem_command,
    request_line,
};
use super::wire::PhoneKey;
use super::{keys_file, lines};

/// How long a phone's request waits for the host's answer, in seconds.
pub const CONFIRM_WINDOW: i64 = 120;

/// Why a change was not made. A refused redeem can still drop expired invites and the invite it named, and a refused
/// confirm drops its request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("this key is already in authorized_keys on a line ngterm did not write, so it was not added again")]
    KeyAddedElsewhere,
    #[error("the phone needs a name")]
    EmptyName,
    #[error("{} is a symlink to a file that does not exist; nothing was changed", .0.display())]
    DanglingLink(PathBuf),
    #[error("{} belongs to another user; nothing was changed", .0.display())]
    NotOwned(PathBuf),
    #[error("{0}")]
    Io(String),
    #[error("this pairing code was already used or cancelled; show a new one")]
    NoInvite,
    #[error("this pairing code expired; show a new one")]
    InviteExpired,
    #[error("the phone's request is no longer waiting; show a new code")]
    ConfirmationEnded,
    #[error("the phone's request expired before it was confirmed; show a new code")]
    ConfirmationExpired,
}

/// What a redeem or a confirm did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Addition {
    Added(AuthorizedPhone),
    AlreadyAdded(AuthorizedPhone),
    AwaitingConfirmation(PendingPhone),
}

/// The entry removed, and whether its key stays in the file on another line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    pub phone: AuthorizedPhone,
    pub key_remains_elsewhere: bool,
}

/// Whether an upgrade rewrote the phone's line or found it current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upgrade {
    Changed,
    Current,
}

/// What became of an invite. `Gone` covers a cancel, a decline, an expiry and a phone that was already added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteState {
    Pending,
    Confirming(PendingPhone),
    Added(AuthorizedPhone),
    Gone,
}

/// Where a request stands, for the redeem that wrote it while it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirmation {
    Waiting(PendingPhone),
    Added(AuthorizedPhone),
    /// The key is on an entry ngterm wrote under another id while the request waited.
    AlreadyAdded(AuthorizedPhone),
    /// A decline, an expiry, or a key that reached a line ngterm did not write.
    Ended,
}

/// The phones of one `authorized_keys` file.
#[derive(Debug, Clone)]
pub struct AuthorizedPhones {
    file: PathBuf,
}

impl AuthorizedPhones {
    #[must_use]
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The phones ngterm installed, in file order; none when there is no file. It takes no lock and creates nothing:
    /// each write replaces the file by a rename, so a read sees one whole version.
    ///
    /// # Errors
    ///
    /// The file cannot be read, or belongs to another user.
    pub fn list(&self) -> Result<Vec<AuthorizedPhone>, Failure> {
        Ok(self.lines()?.phones())
    }

    /// Whether `file` holds a phone ngterm installed; a file that cannot be read holds none.
    #[must_use]
    pub fn any_paired(file: PathBuf) -> bool {
        Self::new(file).list().is_ok_and(|phones| !phones.is_empty())
    }

    /// Drops the entry of phone `id`; `None` when there is none.
    ///
    /// # Errors
    ///
    /// The file cannot be read or replaced.
    pub fn remove(&self, id: Uuid) -> Result<Option<Removal>, Failure> {
        self.edit(|lines| {
            Ok(lines.remove_phone(id).map(|(phone, key_remains_elsewhere)| Removal {
                phone,
                key_remains_elsewhere,
            }))
        })
        .map(Option::flatten)
    }

    /// Gives each line ngterm installed for `key` the current options and keeps every other byte; `None` when there is
    /// no such line. sshd reads options at a login, so only a new one gets them.
    ///
    /// # Errors
    ///
    /// The file cannot be read or replaced.
    pub fn upgrade(&self, key: &PhoneKey) -> Result<Option<Upgrade>, Failure> {
        let changed = self.edit(|lines| Ok(lines.upgrade(key)))?.flatten();
        Ok(changed.map(|changed| if changed { Upgrade::Changed } else { Upgrade::Current }))
    }

    /// Installs `invite`'s throwaway key, which sshd accepts only until it expires and only to run
    /// `redeemer phone redeem <id>`, and drops what expired. With `confirm`, a redeem only records the phone's request.
    ///
    /// # Errors
    ///
    /// `redeemer` cannot stand in the row, or the file cannot be read or replaced.
    pub fn add_invite(&self, invite: &PairingInvite, redeemer: &str, confirm: bool, now: i64) -> Result<(), Failure> {
        let command = redeem_command(redeemer, invite.id)
            .ok_or_else(|| Failure::Io(format!("cannot use {redeemer} in an authorized_keys command")))?;
        let target = keys_file::resolve(&self.file, true)?
            .ok_or_else(|| Failure::Io(format!("cannot create {}", self.file.display())))?;
        keys_file::locked(&target, || {
            let mut lines = Lines::new(&keys_file::read(&target)?.unwrap_or_default());
            lines.remove_invites(|row| row.expires <= now);
            lines.remove_pendings(|row| row.expires <= now);
            lines.append(invite_line(
                invite.id,
                &invite.public_key,
                invite.expires,
                &command,
                confirm,
            ));
            keys_file::replace(&target, &lines.bytes())
        })
    }

    /// Drops invite `id`'s row; false when it was gone.
    ///
    /// # Errors
    ///
    /// The file cannot be read or replaced.
    pub fn remove_invite(&self, id: Uuid) -> Result<bool, Failure> {
        let removed = self.edit(|lines| Ok(lines.remove_invites(|row| row.id == id) > 0))?;
        Ok(removed.unwrap_or(false))
    }

    /// Drops request `id`; false when it was gone.
    ///
    /// # Errors
    ///
    /// The file cannot be read or replaced.
    pub fn decline(&self, id: Uuid) -> Result<bool, Failure> {
        let removed = self.edit(|lines| Ok(lines.remove_pendings(|row| row.id == id) > 0))?;
        Ok(removed.unwrap_or(false))
    }

    /// What became of invite `id`, from one read of the file.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn invite_state(&self, id: Uuid) -> Result<InviteState, Failure> {
        let lines = self.lines()?;
        if lines.invites().iter().any(|row| row.id == id) {
            return Ok(InviteState::Pending);
        }
        if let Some(pending) = pending(&lines, id) {
            return Ok(InviteState::Confirming(pending.phone));
        }
        let added = lines.phones().into_iter().find(|phone| phone.id == id);
        Ok(added.map_or(InviteState::Gone, InviteState::Added))
    }

    /// Where request `id` for `key` stands, from one read of the file.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub fn confirmation(&self, id: Uuid, key: &PhoneKey) -> Result<Confirmation, Failure> {
        let lines = self.lines()?;
        if let Some(pending) = pending(&lines, id) {
            return Ok(Confirmation::Waiting(pending.phone));
        }
        if let Some(phone) = lines.phones().into_iter().find(|phone| phone.id == id) {
            return Ok(Confirmation::Added(phone));
        }
        Ok(match installed(&lines, key) {
            Ok(Some(phone)) => Confirmation::AlreadyAdded(phone),
            Ok(None) | Err(_) => Confirmation::Ended,
        })
    }

    /// Replaces invite `id`'s row with the phone entry for `key` in one write, under the invite's id; an invite that
    /// needs a confirmation gets a request row with fresh `digits` instead. A key ngterm already installed keeps its
    /// entry, and a key on a line ngterm did not write is refused: both use the invite up. `now` is read once the lock
    /// is held, so a redeem queued behind another write cannot land after the deadline.
    ///
    /// # Errors
    ///
    /// [`Failure`] says why no phone was added.
    pub fn redeem(
        &self,
        id: Uuid,
        key: &PhoneKey,
        name: &str,
        now: impl FnOnce() -> i64,
        digits: impl FnOnce() -> String,
    ) -> Result<Addition, Failure> {
        let name = clean_name(name);
        if name.is_empty() {
            return Err(Failure::EmptyName);
        }
        self.edit(|lines| {
            let now = now();
            lines.remove_invites(|row| row.expires <= now && row.id != id);
            lines.remove_pendings(|row| row.expires <= now);
            let invite = usable_invite(lines, id, key, now)?;
            let (index, confirm) = match invite {
                Redeemable::Installed(phone) => return Ok(Addition::AlreadyAdded(phone)),
                Redeemable::Invite(invite) => (invite.index, invite.confirm),
            };
            if confirm {
                let pending = PendingPhone {
                    id,
                    name,
                    digits: digits(),
                    expires: now + CONFIRM_WINDOW,
                };
                lines.replace(index, request_line(&pending, key));
                return Ok(Addition::AwaitingConfirmation(pending));
            }
            Ok(Addition::Added(install(lines, index, id, name, key, now)))
        })?
        .ok_or(Failure::NoInvite)
    }

    /// Turns request `id` into its phone entry, under the request's id. A request past its deadline is refused; a key
    /// that reached a line ngterm did not write ends it, and one ngterm installed meanwhile keeps that entry.
    ///
    /// # Errors
    ///
    /// [`Failure`] says why no phone was added.
    pub fn confirm(&self, id: Uuid, now: impl FnOnce() -> i64) -> Result<Addition, Failure> {
        self.edit(|lines| {
            let now = now();
            let pending = pending(lines, id).ok_or(Failure::ConfirmationEnded)?;
            let refused = if pending.phone.expires <= now {
                Err(Failure::ConfirmationExpired)
            } else {
                installed(lines, &pending.key)
            };
            if let Some(ended) = refused.transpose() {
                lines.remove_pendings(|row| row.id == id);
                return ended.map(Addition::AlreadyAdded);
            }
            Ok(Addition::Added(install(
                lines,
                pending.index,
                id,
                pending.phone.name,
                &pending.key,
                now,
            )))
        })?
        .ok_or(Failure::ConfirmationEnded)
    }

    fn lines(&self) -> Result<Lines, Failure> {
        let bytes = match keys_file::resolve(&self.file, false)? {
            Some(target) => keys_file::read(&target)?,
            None => None,
        };
        Ok(Lines::new(&bytes.unwrap_or_default()))
    }

    /// Runs `body` on the file's lines under the lock and writes what it changed, also when it then fails; `None` when
    /// there is no file.
    fn edit<T>(&self, body: impl FnOnce(&mut Lines) -> Result<T, Failure>) -> Result<Option<T>, Failure> {
        let Some(target) = keys_file::resolve(&self.file, false)? else {
            return Ok(None);
        };
        keys_file::locked(&target, || {
            let Some(before) = keys_file::read(&target)? else {
                return Ok(None);
            };
            let mut lines = Lines::new(&before);
            let result = body(&mut lines);
            let after = lines.bytes();
            if after != before {
                keys_file::replace(&target, &after)?;
            }
            result.map(Some)
        })
    }
}

enum Redeemable {
    Invite(Invite),
    Installed(AuthorizedPhone),
}

/// Invite `id` if it can still install `key`; its row goes when it cannot.
fn usable_invite(lines: &mut Lines, id: Uuid, key: &PhoneKey, now: i64) -> Result<Redeemable, Failure> {
    let invite = lines
        .invites()
        .into_iter()
        .find(|row| row.id == id)
        .ok_or(Failure::NoInvite)?;
    let refused = if invite.expires <= now {
        Err(Failure::InviteExpired)
    } else {
        installed(lines, key)
    };
    let Some(ended) = refused.transpose() else {
        return Ok(Redeemable::Invite(invite));
    };
    lines.remove_invites(|row| row.id == id);
    ended.map(Redeemable::Installed)
}

/// The phone ngterm installed `key` for; refused when the key is on another line too.
fn installed(lines: &Lines, key: &PhoneKey) -> Result<Option<AuthorizedPhone>, Failure> {
    let phones: Option<Vec<_>> = lines.with_key(key).into_iter().map(|entry| entry.phone).collect();
    Ok(phones.ok_or(Failure::KeyAddedElsewhere)?.into_iter().next())
}

fn install(lines: &mut Lines, index: usize, id: Uuid, name: String, key: &PhoneKey, now: i64) -> AuthorizedPhone {
    let phone = AuthorizedPhone {
        id,
        paired: local_day(now),
        name,
    };
    lines.replace(index, entry_line(&phone, key));
    phone
}

fn pending(lines: &Lines, id: Uuid) -> Option<lines::Pending> {
    lines.pendings().into_iter().find(|row| row.phone.id == id)
}

/// Six random decimal digits, which a request shows on the host and the phone.
#[must_use]
pub fn random_digits() -> String {
    // the low 62 bits of a version 4 id are random
    let random = Uuid::new_v4().as_u128() & ((1 << 62) - 1);
    format!("{:06}", random % 1_000_000)
}

#[cfg(test)]
#[path = "authorized_tests.rs"]
pub(super) mod tests;
