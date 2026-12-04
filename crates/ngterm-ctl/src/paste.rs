//! `ngtermctl paste receive` (`agtermctlKit/PasteCommands.swift` `Paste`): stages the files a desktop ngterm sends over
//! ssh for a paste or drop into a pane whose program runs on this host. Local-only: it never opens the control socket,
//! so it has no `--socket` or `--json`. It stages the bundle read on standard input
//! ([`ngterm_core::paste_transfer::staging`]) and prints the staged paths, or the reason there are none, as one JSON
//! line; a failure also exits 1.

use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

use ngterm_core::paste_transfer::Reply;
use ngterm_core::paste_transfer::bundle::Limits;
use ngterm_core::paste_transfer::staging::{PasteStaging, default_root};
use ngterm_core::paths::ProcessEnv;

use crate::Failure;

/// The refusal of a run whose standard input is a terminal: the files come on standard input, never by hand.
pub const NEEDS_STDIN: &str = "ngterm sends the files on standard input";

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
            PasteCommand::Receive(_) => {
                Receive::check_input(io::stdin().is_terminal())?;
                let staging = PasteStaging::new(default_root(&ProcessEnv));
                Receive::run(&staging, io::stdin().lock(), &mut io::stdout().lock())
            }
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
    fn check_input(stdin_is_terminal: bool) -> Result<(), Failure> {
        if stdin_is_terminal {
            return Err(Failure::Usage(NEEDS_STDIN.to_owned()));
        }
        Ok(())
    }

    /// Stages `input` with `staging` and prints the reply line to `out`; a failure exits 1 once its reply is printed.
    fn run(staging: &PasteStaging, input: impl Read, out: &mut impl Write) -> Result<(), Failure> {
        let reply = match staging.receive(input, Limits::STANDARD) {
            Ok(paths) => Reply::paths(paths),
            Err(error) => Reply::error(error.to_string()),
        };
        writeln!(out, "{}", reply.line())
            .and_then(|()| out.flush())
            .map_err(|error| {
                Failure::Local(format!(
                    "could not write the reply: {}",
                    crate::client::os_message(&error)
                ))
            })?;
        if reply.paths.is_none() {
            return Err(Failure::Exit(ExitCode::FAILURE));
        }
        Ok(())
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
        assert!(matches!(Receive::check_input(true), Err(Failure::Usage(message)) if message == NEEDS_STDIN));
        assert!(Receive::check_input(false).is_ok());
    }

    fn staging() -> (tempfile::TempDir, PasteStaging) {
        let dir = tempfile::tempdir().unwrap();
        let staging = PasteStaging::new(dir.path().join("paste"));
        (dir, staging)
    }

    /// Upstream's `PasteCommandsTests`: a bundle on standard input is staged and its paths printed as JSON.
    #[test]
    fn a_bundle_on_standard_input_is_staged_and_its_paths_printed() {
        parses();
        let (_dir, staging) = staging();
        let bundle = "ngterm-paste 1\n{\"kind\":\"file\",\"path\":\"a.txt\",\"root\":0,\"size\":2}\nhi";
        let mut out = Vec::new();
        Receive::run(&staging, bundle.as_bytes(), &mut out).unwrap();
        let reply: Reply = serde_json::from_slice(&out).unwrap();
        let paths = reply.paths.unwrap();
        assert_eq!(paths.len(), 1);
        assert!(paths[0].ends_with("a.txt") && paths[0].starts_with(staging.root().to_str().unwrap()));
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"hi");
        assert!(out.ends_with(b"\n"));
    }

    /// A refused bundle prints its reason as JSON and exits 1.
    #[test]
    fn a_refused_bundle_prints_the_reason_and_fails() {
        let (_dir, staging) = staging();
        for (input, reason) in [
            ("", "unsupported paste format"),
            ("ngterm-paste 1\n", "nothing to paste"),
            (
                "ngterm-paste 1\n{\"kind\":\"file\",\"path\":\"../x\",\"root\":0}\n",
                "unsafe path in paste: ../x",
            ),
        ] {
            let mut out = Vec::new();
            let result = Receive::run(&staging, input.as_bytes(), &mut out);
            assert!(
                matches!(result, Err(Failure::Exit(code)) if code == ExitCode::FAILURE),
                "{input:?}"
            );
            assert_eq!(String::from_utf8(out).unwrap(), format!("{{\"error\":\"{reason}\"}}\n"));
        }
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
