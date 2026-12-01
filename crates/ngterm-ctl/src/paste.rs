//! `ngtermctl paste receive` (`agtermctlKit/PasteCommands.swift` `Paste`): stages the files a desktop ngterm sends over
//! ssh for a paste or drop into a pane whose program runs on this host. Local-only: it never opens the control socket,
//! so it has no `--socket` or `--json`. The staging is not in this build yet: the command parses, checks its input and
//! refuses.

use std::io::{self, IsTerminal};

use crate::Failure;

/// The refusal of a run whose standard input is a terminal: the files come on standard input, never by hand.
pub const NEEDS_STDIN: &str = "ngterm sends the files on standard input";

/// The refusal of every other run until the staging lands.
pub const NOT_SUPPORTED: &str = "paste receive is not supported by this build";

/// `ngtermctl paste <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Files pasted into a pane whose program runs on this host.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Paste {
    #[command(subcommand)]
    command: PasteCommand,
}

/// The subcommands, in upstream's `Paste.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum PasteCommand {
    Receive(Receive),
}

impl Paste {
    /// Runs the command.
    pub fn execute(&self) -> Result<(), Failure> {
        match &self.command {
            PasteCommand::Receive(_) => Receive::run(io::stdin().is_terminal()),
        }
    }
}

/// `ngtermctl paste receive`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Stage files ngterm sends for a paste or drop. Internal; ngterm runs it over ssh.",
    long_about = "When files, a folder or a clipboard image are pasted or dropped into a pane whose program runs on \
                  this host, ngterm on the desktop showing the pane runs this over ssh and sends them on standard \
                  input. They are written under ngterm/paste in the user's cache folder, readable only by the user; \
                  pastes older than 24 hours are removed on the next paste. The staged paths are printed as JSON. It \
                  is not meant to be run by hand."
)]
pub struct Receive {}

impl Receive {
    /// A terminal on standard input is a usage error, as upstream's `ValidationError` from `run()`.
    fn run(stdin_is_terminal: bool) -> Result<(), Failure> {
        if stdin_is_terminal {
            return Err(Failure::Usage(NEEDS_STDIN.to_owned()));
        }
        Err(Failure::Local(NOT_SUPPORTED.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::Ngtermctl;

    /// `ngtermctl paste receive` parses with no options and validates.
    fn parses() {
        let parsed = Ngtermctl::try_parse_from(["ngtermctl", "paste", "receive"]).unwrap();
        assert_eq!(parsed.command.validate(), Ok(()));
        assert!(matches!(parsed.command, crate::Command::Paste(_)));
    }

    /// Upstream's `PasteCommandsTests`: a terminal on standard input is refused before anything is read.
    #[test]
    fn a_terminal_on_standard_input_is_a_usage_error() {
        parses();
        assert!(matches!(Receive::run(true), Err(Failure::Usage(message)) if message == NEEDS_STDIN));
    }

    #[test]
    fn piped_input_is_refused_until_the_staging_lands() {
        assert!(matches!(Receive::run(false), Err(Failure::Local(message)) if message == NOT_SUPPORTED));
    }

    /// Local-only: no socket or JSON option.
    #[test]
    fn it_takes_no_connection_options() {
        for option in ["--socket", "--json"] {
            assert!(
                Ngtermctl::try_parse_from(["ngtermctl", "paste", "receive", option]).is_err(),
                "{option}"
            );
        }
    }
}
