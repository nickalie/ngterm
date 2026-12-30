//! The phones that may reach this host over ssh (upstream's `AuthorizedPhones`, `PairingInvite`, `PairingCode`,
//! `PairingSshd` and `HostIdentity`): the keys ngterm installs in the `authorized_keys` file sshd reads
//! ([`authorized`]), the throwaway login that installs one ([`invite`]), the code a phone scans ([`code`]), the sshd
//! the user picked ([`sshd`]), what this host's sshd says about itself ([`host_identity`]), what Settings > Phones
//! does with them ([`desk`]), and the alerts that a waiting session sends to them ([`push`], [`push_book`]).
//!
//! Beyond upstream, whose phones have P-256 keys alone, a phone's key is ed25519 too, the type ngterm's apps make.

pub mod authorized;
pub mod code;
pub mod desk;
pub mod host_identity;
pub mod invite;
mod keys_file;
mod lines;
pub mod push;
pub mod push_book;
pub mod sshd;
mod wire;

pub use authorized::{Addition, AuthorizedPhones, Confirmation, Failure, InviteState, Removal, Upgrade};
pub use code::{PairingCode, is_agterm_code};
pub use desk::PhoneDesk;
pub use host_identity::HostIdentity;
pub use invite::{Invitation, PairingInvite, Redemption};
pub use lines::{AuthorizedPhone, PendingPhone};
pub use push::PhonePush;
pub use push_book::PushBook;
pub use sshd::PairingSshd;
pub use wire::{KeyRefusal, PhoneKey};

/// This program's path as a row of `authorized_keys` can name it. On Windows, a path that cmd or PowerShell would not read
/// as it is gets its short form.
///
/// # Errors
///
/// The system does not say where this program is.
pub fn redeemer() -> std::io::Result<String> {
    redeemer_at(&std::env::current_exe()?)
}

/// [`redeemer`] for the `ngtermctl` at `program`.
///
/// # Errors
///
/// The path cannot be resolved.
pub fn redeemer_at(program: &std::path::Path) -> std::io::Result<String> {
    #[cfg(unix)]
    let program = program.canonicalize()?;
    let path = program.to_string_lossy().into_owned();
    #[cfg(windows)]
    if !lines::is_windows_redeemer(&path) {
        return Ok(short_path(program).unwrap_or(path));
    }
    Ok(path)
}

/// The 8.3 form of `path`, on a volume that keeps one.
#[cfg(windows)]
fn short_path(path: &std::path::Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt as _;

    let long: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0_u16; 32 * 1024];
    let capacity = u32::try_from(short.len()).ok()?;
    // SAFETY: `long` is a NUL-terminated UTF-16 path, and `short` is writable for the capacity given.
    let length = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), capacity)
    };
    let length = usize::try_from(length).ok()?;
    (1..short.len())
        .contains(&length)
        .then(|| String::from_utf16_lossy(&short[..length]))
}

/// The seconds since the epoch.
#[must_use]
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}

/// The id `text` spells in its hyphenated form, the only one ngterm writes.
#[must_use]
pub fn parse_id(text: &str) -> Option<uuid::Uuid> {
    (text.len() == 36).then(|| uuid::Uuid::parse_str(text).ok()).flatten()
}
