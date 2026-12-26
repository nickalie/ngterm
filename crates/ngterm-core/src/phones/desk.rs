//! What Settings > Phones does on this host (upstream's `PhonesSettings` and `LiveInvites`): it lists and removes
//! phones, checks the ssh server that the user picked, and issues and follows one-scan codes. Each call reads files or
//! runs probes, so it can take seconds: a frontend calls it away from its main thread.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use uuid::Uuid;

use super::authorized::{AuthorizedPhones, InviteState};
use super::host_identity::{DEFAULT_PORT, HostIdentity};
use super::invite::{Invitation, PairingInvite, Redemption};
use super::lines::AuthorizedPhone;
use super::sshd::{PairingSshd, Resolved};
use crate::local_time::{civil, offset_at};

const LOOPBACK: &str = "127.0.0.1";

/// See the module docs. A clone shares the codes that are still valid.
#[derive(Debug, Clone)]
pub struct PhoneDesk {
    store: AuthorizedPhones,
    system: HostIdentity,
    redeemer: Result<String, String>,
    live: Arc<Mutex<Live>>,
}

/// The codes issued and not yet seen used, ended or removed.
#[derive(Debug, Default)]
struct Live {
    codes: HashMap<Uuid, Held>,
    closed: bool,
}

#[derive(Debug)]
struct Held {
    expires: i64,
    /// What to tell the user when its removal failed.
    failure: Option<String>,
}

/// The ssh server that a pairing goes through; with no port, the one that sshd reports.
#[derive(Debug, Clone)]
pub struct Route {
    identity: HostIdentity,
    port: Option<u16>,
    system: bool,
}

impl Route {
    /// The account that the phone logs in to.
    #[must_use]
    pub fn user(&self) -> &str {
        self.identity.user()
    }

    fn port(&self) -> u16 {
        self.port
            .or_else(|| self.identity.config(None, None)?.ports.first().copied())
            .unwrap_or(DEFAULT_PORT)
    }
}

/// Where a phone would dial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub address: String,
    pub port: u16,
}

/// What one check found of the ssh server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Why the picked ssh server cannot be used.
    pub problem: Option<String>,
    /// The checked endpoint where no ssh server answered.
    pub unanswered: Option<Endpoint>,
}

/// What became of a code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Waiting,
    Added(String),
    Expired,
    /// It ended with no phone added: a phone that was already added used it, or another program removed it.
    Closed,
}

impl PhoneDesk {
    /// The desk of `system`'s keys file. `redeemer` is the bundled `ngtermctl`, or why there is none.
    #[must_use]
    pub fn new(system: HostIdentity, redeemer: Result<String, String>) -> Self {
        Self {
            store: AuthorizedPhones::new(system.keys_file().to_owned()),
            system: system.in_settings(),
            redeemer,
            live: Arc::default(),
        }
    }

    /// The desk whose codes run the `ngtermctl` at `bundled`.
    #[must_use]
    pub fn bundling(system: HostIdentity, bundled: Option<&Path>) -> Self {
        let redeemer = bundled
            .filter(|program| program.is_file())
            .and_then(|program| super::redeemer_at(program).ok())
            .ok_or_else(|| "ngtermctl is not bundled in this build".to_owned());
        Self::new(system, redeemer)
    }

    /// The route through `server`.
    ///
    /// # Errors
    ///
    /// Why the picked ssh server cannot be used.
    pub fn route(&self, server: &PairingSshd) -> Result<Route, String> {
        match server.resolved() {
            Resolved::System => Ok(Route {
                identity: self.system.clone(),
                port: None,
                system: true,
            }),
            Resolved::Custom(picked) => {
                let program = picked.program.to_string_lossy();
                let config = picked.config.as_ref().map(|path| path.to_string_lossy());
                Ok(Route {
                    identity: self.system.clone().serving(Some(&program), config.as_deref()),
                    port: picked.port,
                    system: false,
                })
            }
            Resolved::Invalid(problem) => Err(problem),
        }
    }

    /// The phones of the keys file.
    ///
    /// # Errors
    ///
    /// Why the file cannot be read.
    pub fn phones(&self) -> Result<Vec<AuthorizedPhone>, String> {
        self.store.list().map_err(|failure| failure.to_string())
    }

    /// Asks whether `server` answers. The system's is asked on loopback, another one at the first
    /// address of the Add Phone dialog, which can be the only one it listens on.
    #[must_use]
    pub fn check(&self, server: &PairingSshd) -> Check {
        let (problem, unanswered) = match self.route(server) {
            Err(problem) => (Some(problem), None),
            Ok(route) => {
                let address = if route.system {
                    None
                } else {
                    route.identity.addresses().into_iter().next()
                };
                let endpoint = Endpoint {
                    address: address.unwrap_or_else(|| LOOPBACK.to_owned()),
                    port: route.port(),
                };
                let answers = route.identity.answers(&endpoint.address, endpoint.port);
                (None, (!answers).then_some(endpoint))
            }
        };
        Check { problem, unanswered }
    }

    /// Removes `phone`; the warning says when its key can still log in.
    ///
    /// # Errors
    ///
    /// Why the phone stays.
    pub fn remove(&self, phone: &AuthorizedPhone) -> Result<Option<String>, String> {
        let removal = self.store.remove(phone.id).map_err(|failure| failure.to_string())?;
        Ok(removal.filter(|removal| removal.key_remains_elsewhere).map(|_| {
            format!(
                "{}'s key is still in {} on a line ngterm did not write, so it can still log in.",
                phone.name,
                self.store.file().display()
            )
        }))
    }

    /// The addresses that a phone could dial through `route`, never none, and the port.
    #[must_use]
    pub fn endpoints(route: &Route) -> (Vec<String>, u16) {
        (route.identity.addresses(), route.port())
    }

    /// Issues a code that adds one phone in one scan, and holds it until [`Self::follow`] or [`Self::cancel`] ends it.
    #[must_use]
    pub fn invite(&self, route: &Route, endpoint: &Endpoint, now: i64) -> Invitation {
        let redeemer = match &self.redeemer {
            Ok(redeemer) => redeemer,
            Err(reason) => return Invitation::Refused(reason.clone()),
        };
        let invitation = route.identity.invite(
            &endpoint.address,
            Some(endpoint.port),
            &self.store,
            Redemption {
                redeemer,
                confirm: false,
            },
            now,
        );
        if let Invitation::Issued(_, invite) = &invitation {
            let mut live = self.live();
            let held = Held {
                expires: invite.expires,
                failure: None,
            };
            live.codes.insert(invite.id, held);
            if live.closed {
                self.revoke(&mut live);
                return Invitation::Refused("ngterm quits".to_owned());
            }
        }
        invitation
    }

    /// Removes a code that is still valid. A code that stays keeps its hold, so [`Self::unremoved`] tells of it and
    /// [`Self::close`] tries it again.
    ///
    /// # Errors
    ///
    /// Why the code stays, and until when.
    pub fn cancel(&self, invite: &PairingInvite) -> Result<(), String> {
        match self.store.remove_invite(invite.id) {
            Ok(_) => {
                self.release(invite.id);
                Ok(())
            }
            Err(failure) => {
                let until = civil(invite.expires + offset_at(invite.expires));
                let failure = format!(
                    "a pairing code could not be removed ({failure}), so it stays valid until {:02}:{:02}",
                    until.hour, until.minute
                );
                let held = Held {
                    expires: invite.expires,
                    failure: Some(failure.clone()),
                };
                let before = self.live().codes.insert(invite.id, held);
                if before.is_none_or(|held| held.failure.is_none()) {
                    tracing::warn!("{failure}");
                }
                Err(failure)
            }
        }
    }

    /// Why a code that nobody wants is still valid at `now`: the last to expire of those whose removal failed.
    #[must_use]
    pub fn unremoved(&self, now: i64) -> Option<String> {
        let live = self.live();
        let valid = live.codes.values().filter(|held| held.expires > now);
        let failed = valid.filter_map(|held| Some((held.expires, held.failure.as_ref()?)));
        failed
            .max_by_key(|&(expires, _)| expires)
            .map(|(_, failure)| failure.clone())
    }

    /// What became of `invite` at `now`. Past its deadline its row goes under the file lock before the state is read, so
    /// a phone that was added first shows, and none is added after.
    #[must_use]
    pub fn follow(&self, invite: &PairingInvite, now: i64) -> Outcome {
        let expired = now >= invite.expires;
        if expired {
            // sshd and redeem already refuse the row, so one that stays is dead
            let _ = self.store.remove_invite(invite.id);
        }
        let outcome = match self.store.invite_state(invite.id) {
            Ok(InviteState::Added(phone)) => Outcome::Added(phone.name),
            _ if expired => Outcome::Expired,
            Ok(InviteState::Gone) => Outcome::Closed,
            Ok(InviteState::Pending | InviteState::Confirming(_)) | Err(_) => Outcome::Waiting,
        };
        if outcome != Outcome::Waiting {
            self.release(invite.id);
        }
        outcome
    }

    /// Removes each code that is still held, at the quit; a code issued after it is removed at once.
    pub fn close(&self) {
        let mut live = self.live();
        live.closed = true;
        self.revoke(&mut live);
    }

    fn revoke(&self, live: &mut Live) {
        live.codes.retain(|&id, _| {
            self.store
                .remove_invite(id)
                .inspect_err(|error| tracing::warn!(%error, "a pairing code could not be removed"))
                .is_err()
        });
    }

    fn release(&self, id: Uuid) {
        self.live().codes.remove(&id);
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} port {}", self.address, self.port)
    }
}

#[cfg(test)]
#[path = "desk_tests.rs"]
mod tests;
