//! `ngtermctl phone redeem`, hidden: what sshd runs for the login a pairing code carries. The phone sends its key and
//! name on stdin, and reads JSON lines back.

use std::io::Read;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use ngterm_core::phones::authorized::random_digits;
use ngterm_core::phones::{
    Addition, AuthorizedPhone, AuthorizedPhones, Confirmation, PendingPhone, PhoneKey, parse_id,
};
use serde_json::{Value, json};

use super::{local, object, print};
use crate::Failure;

const INPUT_LIMIT: usize = 8192;
/// A phone that never ends its request must not hold the process open.
const INPUT_DEADLINE: Duration = Duration::from_secs(15);
/// How long past its deadline a request waits, so a confirm at the last moment lands first.
const DECLINE_MARGIN: i64 = 2;

/// See the module docs.
#[derive(Debug, clap::Args)]
#[command(
    hide = true,
    about = "Install a pairing phone's key; run only by sshd as a pairing login's forced command."
)]
pub struct Redeem {
    #[arg(help = "The invite id.")]
    pub(super) invite: String,
}

/// The time, and the pause between two reads of the host's answer.
pub(super) struct Clock<'a> {
    pub(super) now: &'a dyn Fn() -> i64,
    pub(super) pause: &'a dyn Fn(),
}

impl Redeem {
    pub(super) fn execute(&self, phones: &AuthorizedPhones) -> Result<(), Failure> {
        let input = read_request(std::io::stdin(), INPUT_DEADLINE)?;
        let clock = Clock {
            now: &ngterm_core::phones::now,
            pause: &|| std::thread::sleep(Duration::from_millis(500)),
        };
        self.redeem(phones, &input, &clock, &mut |line| print(vec![line.to_string()]))
    }

    /// Redeems with the request in `input`. One that needs the host's confirmation prints its digits first, then waits
    /// for the answer, and declines itself once its deadline passes.
    pub(super) fn redeem(
        &self,
        phones: &AuthorizedPhones,
        input: &[u8],
        clock: &Clock<'_>,
        output: &mut dyn FnMut(Value),
    ) -> Result<(), Failure> {
        let id = parse_id(&self.invite).ok_or_else(|| Failure::Local(format!("not an invite id: {}", self.invite)))?;
        let (key, name) = request(input)?;
        let key = PhoneKey::parse(&key).map_err(local)?;
        let redeemed = phones.redeem(id, &key, &name, clock.now, random_digits);
        match redeemed.map_err(local)? {
            Addition::Added(phone) => output(answer(true, &phone)),
            Addition::AlreadyAdded(phone) => output(answer(false, &phone)),
            Addition::AwaitingConfirmation(pending) => {
                output(json!({"confirm": pending.digits, "expires": pending.expires}));
                return wait_for_answer(&pending, &key, phones, clock, output);
            }
        }
        Ok(())
    }
}

fn answer(added: bool, phone: &AuthorizedPhone) -> Value {
    json!({"added": added, "phone": object(phone)})
}

fn wait_for_answer(
    pending: &PendingPhone,
    key: &PhoneKey,
    phones: &AuthorizedPhones,
    clock: &Clock<'_>,
    output: &mut dyn FnMut(Value),
) -> Result<(), Failure> {
    loop {
        match phones.confirmation(pending.id, key).map_err(local)? {
            Confirmation::Added(phone) => {
                output(answer(true, &phone));
                return Ok(());
            }
            Confirmation::AlreadyAdded(phone) => {
                output(answer(false, &phone));
                return Ok(());
            }
            Confirmation::Waiting(_) if (clock.now)() < pending.expires + DECLINE_MARGIN => (clock.pause)(),
            // a confirm that landed before this decline counts, so the state is read again
            Confirmation::Waiting(_) => {
                phones.decline(pending.id).map_err(local)?;
            }
            Confirmation::Ended => {
                output(json!({"added": false, "confirmed": false}));
                return Err(Failure::Exit(ExitCode::FAILURE));
            }
        }
    }
}

fn request(input: &[u8]) -> Result<(String, String), Failure> {
    if input.len() > INPUT_LIMIT {
        return Err(Failure::Local(format!("the request is over {INPUT_LIMIT} bytes")));
    }
    let read = serde_json::from_slice(input).ok().and_then(|request: Value| {
        let field = |name: &str| Some(request.get(name)?.as_str()?.to_owned());
        Some((field("key")?, field("name")?))
    });
    read.ok_or_else(|| Failure::Local(r#"expected {"key": ..., "name": ...} on stdin"#.to_owned()))
}

/// What `input` holds up to its end, or one byte past the limit.
pub(super) fn read_request(input: impl Read + Send + 'static, within: Duration) -> Result<Vec<u8>, Failure> {
    let (sender, received) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let limit = u64::try_from(INPUT_LIMIT + 1).unwrap_or(u64::MAX);
        let read = input.take(limit).read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send(read);
    });
    match received.recv_timeout(within) {
        Ok(read) => read.map_err(local),
        Err(_) => Err(Failure::Local("the phone did not end its request in time".to_owned())),
    }
}
