//! The throwaway login a pairing code carries (upstream's `PairingInvite`): an ed25519 key that sshd accepts until it
//! expires, and only to run `ngtermctl phone redeem`. Its id names the row in `authorized_keys` and the phone entry that
//! a redeem puts in its place.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use uuid::Uuid;

use super::authorized::AuthorizedPhones;
use super::code::PairingCode;
use super::host_identity::{HostIdentity, Pairing};
use super::wire::{ED25519, Reader, strings};

/// How long a code works, in seconds.
pub const LIFETIME: i64 = 300;

/// The private half of an invite's key: its 32-byte ed25519 seed. Its `Debug` form does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Seed([u8; 32]);

impl Seed {
    #[must_use]
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for Seed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Seed")
    }
}

/// See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingInvite {
    pub id: Uuid,
    pub seed: Seed,
    /// The key's base64 wire form, as `authorized_keys` holds it.
    pub public_key: String,
    /// In seconds since the epoch.
    pub expires: i64,
}

/// An installed invite and the code that carries it, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invitation {
    Issued(PairingCode, PairingInvite),
    Refused(String),
}

/// The seed and the public key of an unencrypted ed25519 file, as ssh-keygen writes it.
fn read_private_key(text: &str) -> Option<(Seed, Vec<u8>)> {
    let body: String = text.lines().filter(|line| !line.starts_with("-----")).collect();
    let data = STANDARD.decode(body).ok()?;
    let mut reader = Reader(data.strip_prefix(b"openssh-key-v1\0")?);
    let open = [b"none".as_slice(), b"none", b""]
        .iter()
        .all(|&expected| reader.string() == Some(expected));
    if !open || reader.uint32()? != 1 {
        return None;
    }
    let (public_blob, mut inner) = (reader.string()?, Reader(reader.string()?));
    if inner.uint32()? != inner.uint32()? || inner.string()? != ED25519.as_bytes() {
        return None;
    }
    let (public, private) = (inner.string()?, inner.string()?);
    let (seed, repeated) = private.split_first_chunk::<32>()?;
    let whole =
        public.len() == 32 && repeated == public && public_blob == strings(&[ED25519.as_bytes(), public]).as_slice();
    whole.then(|| (Seed(*seed), public_blob.to_vec()))
}

impl HostIdentity {
    /// A fresh key from ssh-keygen, made in a private temporary directory; `None` when ssh-keygen fails or the directory
    /// that held the key cannot be removed. [`AuthorizedPhones::add_invite`] installs it.
    fn make_invite(&self, now: i64) -> Option<PairingInvite> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("ngterm-invite-");
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let directory = builder.tempdir().ok()?;
        #[cfg(windows)]
        crate::owner_only::restrict(directory.path(), true).ok()?;
        let file = directory.path().join("key");
        let made = self.run(&[
            "ssh-keygen",
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "",
            "-f",
            file.to_str()?,
        ]);
        let text = std::fs::read_to_string(&file);
        directory.close().ok()?;
        if made?.status != 0 {
            return None;
        }
        let (seed, public_key) = read_private_key(&text.ok()?)?;
        Some(PairingInvite {
            id: Uuid::new_v4(),
            seed,
            public_key: STANDARD.encode(public_key),
            expires: now + LIFETIME,
        })
    }

    /// Issues a code for one phone at `address` and `port`: only where this host's key answers, sshd reports this
    /// user's settings and reads `store`'s file, and neither a `ForceCommand` nor `PermitTunnel` lets the invite's login
    /// do more than its own command. `redeemer` is the absolute path of the `ngtermctl` sshd runs for it. The phone is
    /// added only once the host confirms its request.
    #[must_use]
    pub fn invite(&self, address: &str, port: u16, store: &AuthorizedPhones, redeemer: &str, now: i64) -> Invitation {
        self.issue(address, port, store)
            .map_or_else(Invitation::Refused, |mut code| {
                let Some(invite) = self.make_invite(now) else {
                    return Invitation::Refused("ssh-keygen could not make a pairing key".to_owned());
                };
                if let Err(failure) = store.add_invite(&invite, redeemer, true, now) {
                    return Invitation::Refused(failure.to_string());
                }
                code.invite_seed = Some(invite.seed.clone());
                code.confirm = true;
                Invitation::Issued(code, invite)
            })
    }

    fn issue(&self, address: &str, port: u16, store: &AuthorizedPhones) -> Result<PairingCode, String> {
        let user = self.user();
        let config = self.matched_config(Some(address), port).map_err(|diagnostic| {
            let unreadable = diagnostic.as_ref().is_some_and(|text| text.contains("Permission denied"));
            let said = diagnostic.map(|text| format!(": {text}")).unwrap_or_default();
            // Fedora, RHEL and openSUSE let root alone read sshd's config
            let remedy = if unreadable {
                let query = self.matched_query(Some(address), port);
                format!(
                    "; run `{query}` with administrator rights and write what it prints to a file. Then run phone pair \
                     again with the same --address if you gave one, --port {port}, and that file as --sshd-config. Make a \
                     new file for another address or port, and after each change of sshd's config"
                )
            } else {
                String::new()
            };
            format!(
                "sshd did not report {user}'s settings for port {port}, which pairing needs to confirm the code's login \
                 can run only its own command{said}{remedy}"
            )
        })?;
        if let Some(force) = &config.force_command {
            return Err(format!(
                "sshd runs ForceCommand {force} for {user}, which would replace the pairing login's own command"
            ));
        }
        if config.permit_tunnel {
            return Err(format!(
                "sshd allows tunnel forwarding (PermitTunnel) for {user}, which the pairing login could use"
            ));
        }
        if let Some(refusal) = self.keys_file_refusal(store.file(), Some(&config)) {
            return Err(refusal);
        }
        match self.pairing(address, port, Some(&config)) {
            Pairing::Code(code) => Ok(code),
            Pairing::Unconfirmed(reason, _) => Err(reason.to_string()),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::remote::tree::RemoteCommandResult;

    pub(in crate::phones) const PUBLIC_KEY: &str =
        "AAAAC3NzaC1lZDI1NTE5AAAAIDqzJaizPyIEuWSayJWZD6LFeesKbQXDdLlMfySgsrZC";
    const PRIVATE_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACA6syWosz8iBLlkmsiVmQ+ixXnrCm0Fw3S5TH8koLK2QgAAAIjIhbFIyIWx
SAAAAAtzc2gtZWQyNTUxOQAAACA6syWosz8iBLlkmsiVmQ+ixXnrCm0Fw3S5TH8koLK2Qg
AAAEAtBrigA88LXhvB+7ojwvVOZMzKXX963M/8RL75JtXWxDqzJaizPyIEuWSayJWZD6LF
eesKbQXDdLlMfySgsrZCAAAAAAECAwQF
-----END OPENSSH PRIVATE KEY-----
";
    const ENCRYPTED: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABDXYyxuZp
ylyOqj6fXpv3OoAAAAGAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAILAdpdCZQbmOvFC4
j72QiKevSEV6ankxOoTIlAC70lj6AAAAkHJIyAppTEjjQDOjiGDHXOugW/Vj0knMPRC6+d
F8gAPrDn3HEDikeMnu/uF7DAV6q1voZYX53rAfw1iHraF3HrzQ68hYP2gOO4kFXYl02zMN
Q6MjztABXVOa21FKElV6++Q8yJVnsyWyX7lUQ4zUIIPO+CGszTVTPAXEaoZv0w5Jq11PUx
J4yJm96VJl6KMkRg==
-----END OPENSSH PRIVATE KEY-----";
    const SEED: &str = "LQa4oAPPC14bwfu6I8L1TmTMyl1/etzP/ES++SbV1sQ=";

    fn exited(status: i32) -> RemoteCommandResult {
        RemoteCommandResult {
            status,
            stdout: String::new(),
            stderr: String::new(),
        }
    }

    #[test]
    fn an_open_ed25519_file_gives_its_seed_and_public_key() {
        let (seed, public_key) = read_private_key(PRIVATE_KEY).unwrap();
        assert_eq!(STANDARD.encode(seed.bytes()), SEED);
        assert_eq!(STANDARD.encode(public_key), PUBLIC_KEY);
        assert_eq!(format!("{seed:?}"), "Seed");
    }

    #[test]
    fn an_encrypted_or_damaged_file_gives_nothing() {
        for text in [ENCRYPTED, &PRIVATE_KEY.replace("XWxDqzJ", "XWxDqzK"), "not a key", ""] {
            assert!(read_private_key(text).is_none(), "{text}");
        }
    }

    #[test]
    fn an_invite_reads_what_ssh_keygen_wrote_and_removes_it() {
        let written = Arc::new(Mutex::new(PathBuf::new()));
        let path = Arc::clone(&written);
        let identity = HostIdentity::new("me", "/nonexistent", "/nonexistent").running(move |argv| {
            let file = PathBuf::from(argv.last()?);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let directory = std::fs::metadata(file.parent()?).ok()?;
                assert_eq!(directory.permissions().mode() & 0o777, 0o700);
            }
            std::fs::write(&file, PRIVATE_KEY).ok()?;
            *path.lock().unwrap() = file;
            Some(exited(0))
        });
        let invite = identity.make_invite(1_800_000_000).unwrap();
        assert_eq!(STANDARD.encode(invite.seed.bytes()), SEED);
        assert_eq!(invite.public_key, PUBLIC_KEY);
        assert_eq!(invite.expires, 1_800_000_300);
        let file = written.lock().unwrap().clone();
        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn a_failed_ssh_keygen_gives_no_invite() {
        let identity = HostIdentity::new("me", "/nonexistent", "/nonexistent");
        assert!(identity.clone().running(|_| Some(exited(1))).make_invite(0).is_none());
        assert!(identity.running(|_| None).make_invite(0).is_none());
    }
}
