//! `ngtermctl phone` (`agtermctlKit/PhoneCommands.swift` `Phone`): the phones allowed to reach this host over ssh.
//! Local-only: it never opens the control socket, so it has no `--socket`. The pairing is not in this build yet, so
//! each subcommand parses and refuses.

use std::net::IpAddr;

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
    Pair(Pair),
    List(List),
    Remove(Remove),
    Push(Push),
}

impl Phone {
    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        match &self.command {
            PhoneCommand::Pair(pair) => pair.validate(),
            PhoneCommand::List(_) | PhoneCommand::Remove(_) | PhoneCommand::Push(_) => Ok(()),
        }
    }

    /// Runs the command.
    pub fn execute(&self) -> Result<(), Failure> {
        let name = match &self.command {
            PhoneCommand::Pair(_) => "pair",
            PhoneCommand::List(_) => "list",
            PhoneCommand::Remove(_) => "remove",
            PhoneCommand::Push(_) => "push",
        };
        Err(Failure::Local(format!("phone {name} is not supported by this build")))
    }
}

/// `ngtermctl phone pair`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Show a code the ngterm phone app scans to pair, and confirm the phone that scans it.",
    long_about = "The code holds a throwaway login that sshd accepts for five minutes, only to ask for the phone's \
                  own key as one restricted entry in ~/.ssh/authorized_keys; the first phone to do so uses it up. The \
                  phone is added only once you confirm it here, after checking that the phone shows the same six \
                  digits; any other answer, no answer within two minutes, or Ctrl-C declines it. Needs a terminal. \
                  Refused when sshd runs a ForceCommand for this user; a ForceCommand matching only some client \
                  addresses cannot be seen here, so pair only through an sshd without one. Only the sshd on the \
                  code's port is checked: any other sshd reading the same keys file must also honor the code's \
                  command and refuse it tunnels. For an ssh server other than the system one, such as Homebrew's \
                  OpenSSH, name it with --sshd and, when it runs with -f, its --sshd-config; pass --port when its \
                  port comes from -p or a ListenAddress. Pairing checks the policy of the config named, so it must \
                  be the one the listener runs, with no -o overriding it."
)]
#[expect(
    dead_code,
    reason = "the options parse, and the pairing that reads them is not built yet"
)]
pub struct Pair {
    #[arg(
        long,
        help = "Address the phone dials. Default: the Tailscale name, else this host's name."
    )]
    address: Option<String>,

    #[arg(long, help = "ssh port the phone dials. Default: the port sshd reports, else 22.")]
    port: Option<i64>,

    #[arg(
        long,
        help = "Absolute path of the sshd serving the code's port. Default: the system sshd."
    )]
    sshd: Option<String>,

    #[arg(
        long,
        help = "Absolute path of the config that sshd runs with. Default: that sshd's own."
    )]
    sshd_config: Option<String>,

    #[arg(
        long,
        help = "Also print the code as text, for a phone without a camera; it stays in the terminal's scrollback."
    )]
    show_code: bool,
}

impl Pair {
    /// Upstream's `validate()`, without its checks of the `--sshd` and `--sshd-config` files.
    fn validate(&self) -> Result<(), String> {
        if self.port.is_some_and(|port| !(1..=65535).contains(&port)) {
            return Err("--port must be 1 to 65535".to_owned());
        }
        if self.address.as_deref().is_some_and(|address| !is_dialable(address)) {
            return Err("--address must be one IP address or DNS name".to_owned());
        }
        Ok(())
    }
}

/// If `address` is one IP address or one DNS name (upstream's `PairingCode.isDialable`).
fn is_dialable(address: &str) -> bool {
    address.parse::<IpAddr>().is_ok()
        || address.len() <= 253
            && address.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
}

/// `ngtermctl phone list`.
#[derive(Debug, clap::Args)]
#[command(about = "List the phones whose keys ngterm installed.")]
#[expect(
    dead_code,
    reason = "the option parses, and the listing that reads it is not built yet"
)]
pub struct List {
    #[arg(long, help = "Print JSON.")]
    json: bool,
}

/// `ngtermctl phone remove <phone>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Remove a phone's key entry.",
    long_about = "New logins with that key stop; a connection already open ends when the phone closes it."
)]
#[expect(
    dead_code,
    reason = "the argument parses, and the removal that reads it is not built yet"
)]
pub struct Remove {
    #[arg(help = "The phone's id, or its name when no other phone has it.")]
    phone: String,
}

/// `ngtermctl phone push`.
#[derive(Debug, clap::Args)]
#[command(
    about = "File or clear a paired phone's push registration; run by the ngterm phone app.",
    long_about = "Reads the registration the push relay gave the phone from stdin and files it under the phone's key, \
                  so this host can alert that phone when a session waits on you; filing is refused for a key that is \
                  not a paired phone's. --clear drops the key's registration."
)]
#[expect(
    dead_code,
    reason = "the options parse, and the push book that reads them is not built yet"
)]
pub struct Push {
    #[arg(long, help = "The phone's public key line.")]
    key: String,

    #[arg(long, help = "Drop the phone's registration instead of filing one.")]
    clear: bool,
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::{Failure, Ngtermctl};

    fn refusal(argv: &[&str]) -> Option<String> {
        let command_line = ["ngtermctl", "phone"].iter().chain(argv).copied();
        let parsed = Ngtermctl::try_parse_from(command_line).ok()?;
        assert_eq!(parsed.command.validate(), Ok(()));
        let crate::Command::Phone(group) = parsed.command else {
            panic!("not a phone command")
        };
        match group.execute() {
            Err(Failure::Local(message)) => Some(message),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_subcommand_parses_and_says_that_this_build_lacks_it() {
        for (argv, name) in [
            (
                &[
                    "pair",
                    "--address",
                    "box",
                    "--port",
                    "2222",
                    "--sshd",
                    "/s",
                    "--sshd-config",
                    "/c",
                    "--show-code",
                ][..],
                "pair",
            ),
            (&["list", "--json"], "list"),
            (&["remove", "Pixel"], "remove"),
            (&["push", "--key", "ssh-ed25519 AAAA", "--clear"], "push"),
        ] {
            assert_eq!(
                refusal(argv),
                Some(format!("phone {name} is not supported by this build"))
            );
        }
    }

    #[test]
    fn pair_refuses_a_port_or_an_address_no_phone_can_dial() {
        let check = |option: &str, value: &str| {
            Ngtermctl::try_parse_from(["ngtermctl", "phone", "pair", option, value])
                .unwrap()
                .command
                .validate()
        };
        for port in ["1", "65535"] {
            assert_eq!(check("--port", port), Ok(()), "{port}");
        }
        for port in ["0", "65536"] {
            assert_eq!(
                check("--port", port),
                Err("--port must be 1 to 65535".to_owned()),
                "{port}"
            );
        }
        let label = "a".repeat(63);
        let longest = [label.as_str(), &label, &label, &label[..61]].join(".");
        for address in ["10.0.0.1", "fe80::1", "box", "my-box.example.com", &longest] {
            assert_eq!(check("--address", address), Ok(()), "{address}");
        }
        let (long_label, long_name) = ("a".repeat(64), format!("{longest}a"));
        for address in [
            "",
            "a b",
            "user@box",
            "box:22",
            "box.",
            "a..b",
            "box-",
            "a.-b",
            "bücher.de",
            &long_label,
            &long_name,
        ] {
            assert_eq!(
                check("--address", address),
                Err("--address must be one IP address or DNS name".to_owned()),
                "{address}"
            );
        }
    }

    #[test]
    fn the_phone_commands_are_local_and_need_their_arguments() {
        for argv in [&["list", "--socket", "/s"][..], &["remove"], &["push"]] {
            assert_eq!(refusal(argv), None, "{argv:?}");
        }
    }
}
