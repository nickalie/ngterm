//! `ngtermctl update check` (`agtermctlKit/MiscCommands.swift` `Update`): in-app updates of the app serving the socket.
//! App-wide, so it takes no `--window`.

use ngterm_core::paths::Env;
use ngterm_proto::command::UpdateCmd;
use ngterm_proto::{Command, Request};

use crate::{BasicOptions, Failure, RequestCommand};

/// `ngtermctl update <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "In-app updates of the app serving the socket.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Update {
    #[command(subcommand)]
    command: UpdateCommand,
}

/// The subcommands, in upstream's `Update.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum UpdateCommand {
    Check(Check),
}

impl Update {
    /// The subcommand this invocation runs.
    fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            UpdateCommand::Check(command) => command,
        }
    }

    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        self.command().validate()
    }

    /// Runs the command.
    pub fn execute(&self, env: &dyn Env) -> Result<(), Failure> {
        self.command().invoke(env)
    }
}

/// `ngtermctl update check`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Check for an update now, or bring up the one already found.",
    long_about = "Asks the feed with no alert and opens the update window only for a newer version; the reply names \
                  the desktop ngterm that checks and what it found. Refused by a build without an update feed, while \
                  a check is running, and by ngterm-headless."
)]
pub struct Check {
    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Check {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        Request::new(Command::Update(UpdateCmd::Check))
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::json;

    use crate::Ngtermctl;

    /// Upstream's `MiscCommandsTests`: the check is a bare `update.check`, no target or window.
    #[test]
    fn update_check_sends_a_bare_request() {
        let parsed = Ngtermctl::try_parse_from(["ngtermctl", "update", "check", "--socket", "/s"]).unwrap();
        assert_eq!(parsed.command.validate(), Ok(()));
        let crate::Command::Update(group) = parsed.command else {
            panic!("not an update command")
        };
        let request = serde_json::to_value(group.command().make_request()).unwrap();
        assert_eq!(request, json!({"cmd": "update.check"}));
        assert!(Ngtermctl::try_parse_from(["ngtermctl", "update", "check", "--window", "W"]).is_err());
    }
}
