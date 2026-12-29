//! The client of the push relay (`push-relay/`), which hands an alert to the phone's push service (upstream's
//! `PhonePushRelay`). In a build with no relay address ([`relay_address`]) no alert exists and nothing is sent.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ngterm_core::phones::push::{Alert, AlertJob, AlertOutcome, AlertSender, Answer, Delivery, relay_address};
use ngterm_core::phones::{AuthorizedPhones, HostIdentity, PhonePush, PushBook};
use ngterm_core::{Core, paths};

const TIMEOUT: Duration = Duration::from_secs(15);
/// The most bytes of an answer that are read.
const ANSWER_LIMIT: u64 = 4096;
/// The relay's own word for a registration that it can no longer open.
const BAD_REGISTRATION: &str = "bad registration";

/// Makes `core` alert the paired phones as `host_name`, if this build has a relay address.
pub fn install(core: &mut Core, env: &dyn paths::Env, host_name: &str) {
    if let Some(address) = relay_address() {
        core.alert_phones(alerts(address, env, host_name));
    }
}

fn alerts(address: &str, env: &dyn paths::Env, host_name: &str) -> PhonePush {
    let delivery = Delivery {
        book: PushBook::new(&paths::state_dir(env)),
        phones: AuthorizedPhones::new(HostIdentity::current(env).keys_file().to_owned()),
        sender: Arc::new(Relay::new(address)),
    };
    PhonePush::new(delivery, host_name, Box::new(SystemTime::now))
}

/// Sends each of `jobs` on a thread of its own, then hands its outcome to `record` there.
pub fn deliver(jobs: Vec<AlertJob>, record: impl Fn(AlertOutcome) + Clone + Send + 'static) {
    for job in jobs {
        let record = record.clone();
        let sending = std::thread::Builder::new()
            .name("ngterm.phone-alert".to_owned())
            .spawn(move || record(job.run()));
        if let Err(error) = sending {
            tracing::warn!(%error, "a phone alert was not sent");
        }
    }
}

struct Relay {
    url: String,
    agent: ureq::Agent,
}

impl Relay {
    fn new(address: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // the registration goes to the relay alone
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(TIMEOUT));
        Self {
            url: format!("{address}/push"),
            agent: config.build().into(),
        }
    }

    fn post(&self, alert: &Alert) -> Result<(u16, Vec<u8>), String> {
        let body = serde_json::to_vec(alert).map_err(|error| error.to_string())?;
        let request = self.agent.post(&self.url).content_type("application/json");
        let mut response = request.send(&body).map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let answer = response.body_mut().with_config().limit(ANSWER_LIMIT).read_to_vec();
        Ok((status, answer.unwrap_or_default()))
    }
}

impl AlertSender for Relay {
    fn send(&self, alert: &Alert) -> Answer {
        match self.post(alert) {
            Ok((status, body)) => {
                let answer = answer(status, &body);
                if answer == Answer::Failed {
                    tracing::warn!(status, "a phone alert was not sent: the relay refused it");
                }
                answer
            }
            Err(error) => {
                tracing::warn!(error, "a phone alert was not sent: the relay did not answer");
                Answer::Failed
            }
        }
    }
}

/// 410 is Apple's last word on the device. A 403 counts only with the relay's own words: the network in front of the
/// relay can answer 403 too, and that must not drop a good registration.
fn answer(status: u16, body: &[u8]) -> Answer {
    let refused = || {
        let body: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        body["error"] == BAD_REGISTRATION
    };
    match status {
        200 => Answer::Sent,
        410 => Answer::Unregistered,
        403 if refused() => Answer::Unregistered,
        _ => Answer::Failed,
    }
}

#[cfg(test)]
#[path = "push_relay_tests.rs"]
mod tests;
