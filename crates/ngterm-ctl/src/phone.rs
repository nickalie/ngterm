//! `ngtermctl phone` (`agtermctlKit/PhoneCommands.swift` `Phone`): the phones allowed to reach this host over ssh.
//! Local-only: it never opens the control socket, so it has no `--socket`. The pairing is not in this build yet, so
//! each subcommand parses and refuses.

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
#[command(about = "Show a code the ngterm phone app scans to pair, and confirm the phone that scans it.")]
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
    fn the_phone_commands_are_local_and_need_their_arguments() {
        for argv in [&["list", "--socket", "/s"][..], &["remove"], &["push"]] {
            assert_eq!(refusal(argv), None, "{argv:?}");
        }
    }
}
