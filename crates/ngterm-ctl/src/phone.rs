//! `ngtermctl phone` (`agtermctlKit/PhoneCommands.swift` `Phone`): the phones allowed to reach this host over ssh.
//! Local-only: it edits the `authorized_keys` file that sshd reads for this user and never opens the control socket, so
//! it has no `--socket`.

mod pair;
mod redeem;

pub(crate) use pair::on_interrupt;

use std::io::Read as _;

use ngterm_core::paths::{self, ProcessEnv};
use ngterm_core::phones::push::relay_address;
use ngterm_core::phones::{
    AuthorizedPhone, AuthorizedPhones, HostIdentity, PhoneKey, PushBook, Upgrade as Upgraded, parse_id,
};
use serde_json::{Value, json};

use crate::Failure;

/// `ngtermctl phone <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Phones allowed to reach this host over ssh.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Phone {
    #[command(subcommand)]
    command: PhoneCommand,
}

/// The subcommands, in upstream's `Phone.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum PhoneCommand {
    Pair(pair::Pair),
    Redeem(redeem::Redeem),
    List(List),
    Remove(Remove),
    Push(Push),
    Upgrade(Upgrade),
}

impl Phone {
    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        match &self.command {
            PhoneCommand::Pair(pair) => pair.validate(),
            _ => Ok(()),
        }
    }

    /// Runs the command.
    pub fn execute(&self) -> Result<(), Failure> {
        let identity = HostIdentity::current(&ProcessEnv);
        let phones = AuthorizedPhones::new(identity.keys_file().to_owned());
        match &self.command {
            PhoneCommand::Pair(pair) => pair.execute(identity, phones),
            PhoneCommand::Redeem(redeem) => redeem.execute(&phones),
            PhoneCommand::List(list) => list.lines(&phones, alert_book().as_ref()).map(print),
            PhoneCommand::Remove(remove) => remove.lines(&phones).map(print),
            PhoneCommand::Push(push) => push
                .line(&phones, alert_book().as_ref(), std::io::stdin())
                .map(|line| print(vec![line])),
            PhoneCommand::Upgrade(upgrade) => upgrade.line(&phones).map(|line| print(vec![line])),
        }
    }
}

/// The registrations of the phones; `None` in a build that sends no alerts.
fn alert_book() -> Option<PushBook> {
    relay_address().map(|_| PushBook::new(&paths::state_dir(&ProcessEnv)))
}

/// Prints each line at once, since a phone reads them as they come; a reader that is gone is no failure.
fn print(lines: Vec<String>) {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    for line in lines {
        let _ = writeln!(stdout, "{line}");
    }
    let _ = stdout.flush();
}

fn local(error: impl std::fmt::Display) -> Failure {
    Failure::Local(error.to_string())
}

fn object(phone: &AuthorizedPhone) -> Value {
    json!({"id": phone.id, "name": phone.name, "paired": phone.paired})
}

/// `ngtermctl phone list`.
#[derive(Debug, clap::Args)]
#[command(about = "List the phones whose keys ngterm installed.")]
pub struct List {
    #[arg(long, help = "Print JSON.")]
    json: bool,
}

impl List {
    fn lines(&self, phones: &AuthorizedPhones, book: Option<&PushBook>) -> Result<Vec<String>, Failure> {
        if self.json {
            return Ok(vec![Self::json(phones, book)?.to_string()]);
        }
        let phones = phones.list().map_err(local)?;
        if phones.is_empty() {
            return Ok(vec!["no phones".to_owned()]);
        }
        Ok(phones
            .iter()
            .map(|phone| format!("{}  paired {}  {}", phone.name, phone.paired, phone.id))
            .collect())
    }

    fn json(phones: &AuthorizedPhones, book: Option<&PushBook>) -> Result<Value, Failure> {
        let registered = book
            .map(PushBook::entries)
            .transpose()
            .map_err(local)?
            .unwrap_or_default();
        let keys = phones.keys().map_err(local)?;
        let alerted = |id| {
            keys.iter()
                .any(|(phone, key)| *phone == id && registered.contains_key(key))
        };
        let objects = phones.list().map_err(local)?.into_iter().map(|phone| {
            let mut object = object(&phone);
            object["push"] = alerted(phone.id).into();
            object
        });
        Ok(objects.collect())
    }
}

/// `ngtermctl phone remove <phone>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Remove a phone's key entry.",
    long_about = "New logins with that key stop; a connection already open ends when the phone closes it."
)]
pub struct Remove {
    #[arg(help = "The phone's id, or its name when no other phone has it.")]
    phone: String,
}

impl Remove {
    fn lines(&self, phones: &AuthorizedPhones) -> Result<Vec<String>, Failure> {
        let absent = || Failure::Local(format!("no phone {}", self.phone));
        let id = self.id(&phones.list().map_err(local)?)?.ok_or_else(absent)?;
        let removal = phones.remove(id).map_err(local)?.ok_or_else(absent)?;
        let mut lines = vec![format!("removed {}", removal.phone.name)];
        if removal.key_remains_elsewhere {
            lines.push(format!(
                "its key is still in {} on a line ngterm did not write, so it can still log in",
                phones.file().display()
            ));
        }
        Ok(lines)
    }

    /// The phone the argument names, by its id first.
    fn id(&self, list: &[AuthorizedPhone]) -> Result<Option<uuid::Uuid>, Failure> {
        if let Some(id) = parse_id(&self.phone)
            && list.iter().any(|phone| phone.id == id)
        {
            return Ok(Some(id));
        }
        let named: Vec<_> = list.iter().filter(|phone| phone.name == self.phone).collect();
        if named.len() > 1 {
            let ids: Vec<String> = named.iter().map(|phone| phone.id.to_string()).collect();
            return Err(Failure::Local(format!(
                "several phones are named {}; remove one by id: {}",
                self.phone,
                ids.join(", ")
            )));
        }
        Ok(named.first().map(|phone| phone.id))
    }
}

/// `ngtermctl phone push`.
#[derive(Debug, clap::Args)]
#[command(
    about = "File or clear a paired phone's push registration; run by the ngterm phone app.",
    long_about = "Reads the registration the push relay gave the phone from stdin and files it under the phone's key, \
                  so this host can alert that phone when a session waits on you; filing is refused for a key that is \
                  not a paired phone's. --clear drops the key's registration."
)]
pub struct Push {
    #[arg(long, help = "The phone's public key line.")]
    key: String,

    #[arg(long, help = "Drop the phone's registration instead of filing one.")]
    clear: bool,
}

impl Push {
    fn line(
        &self,
        phones: &AuthorizedPhones,
        book: Option<&PushBook>,
        input: impl std::io::Read,
    ) -> Result<String, Failure> {
        let book = book.ok_or_else(|| Failure::Local("phone alerts are not available in this build".to_owned()))?;
        let key = PhoneKey::parse(&self.key).map_err(local)?;
        if self.clear {
            book.clear(&key.base64(), None).map_err(local)?;
        } else {
            let registration = read_registration(input)?;
            book.set(registration.trim(), &key, phones).map_err(local)?;
        }
        Ok(json!({"push": !self.clear}).to_string())
    }
}

/// The most bytes of the input of `phone push`.
const PUSH_INPUT_LIMIT: u64 = 4096;

fn read_registration(input: impl std::io::Read) -> Result<String, Failure> {
    let mut bytes = Vec::new();
    input
        .take(PUSH_INPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(local)?;
    if bytes.len() as u64 > PUSH_INPUT_LIMIT {
        return Err(Failure::Local(format!(
            "the registration is over {PUSH_INPUT_LIMIT} bytes"
        )));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `ngtermctl phone upgrade`, hidden.
#[derive(Debug, clap::Args)]
#[command(
    hide = true,
    about = "Give a paired phone's key line the current options; run by the ngterm phone app.",
    long_about = "Prints changed or current. A key that is not a paired phone's is refused."
)]
pub struct Upgrade {
    #[arg(long, help = "The phone's public key line.")]
    key: String,
}

impl Upgrade {
    fn line(&self, phones: &AuthorizedPhones) -> Result<String, Failure> {
        let key = PhoneKey::parse(&self.key).map_err(local)?;
        match phones.upgrade(&key).map_err(local)? {
            Some(Upgraded::Changed) => Ok("changed".to_owned()),
            Some(Upgraded::Current) => Ok("current".to_owned()),
            None => Err(Failure::Local("this key is not a paired phone's".to_owned())),
        }
    }
}

#[cfg(test)]
mod tests;
