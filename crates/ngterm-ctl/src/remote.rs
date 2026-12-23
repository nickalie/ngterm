//! `ngtermctl remote list` (`agtermctlKit/RemoteCommands.swift` `Remote`): the hosts `remotes.conf` names.

use ngterm_core::paths::Env;
use ngterm_proto::command::RemoteCmd;
use ngterm_proto::{Command, ControlRemoteList, Request};

use crate::{BasicOptions, Failure, RequestCommand};

/// `ngtermctl remote <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Hosts listed in remotes.conf.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Remote {
    #[command(subcommand)]
    command: RemoteCommand,
}

/// The subcommands, in upstream's `Remote.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum RemoteCommand {
    List(List),
}

impl Remote {
    /// The subcommand this invocation runs.
    fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            RemoteCommand::List(command) => command,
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

/// `ngtermctl remote list`.
#[derive(Debug, clap::Args)]
#[command(
    about = "List the remotes.conf entries in file order, marking the one that is this machine.",
    long_about = "An entry is this machine when its destination, as ssh resolves it, reaches this machine's own sshd. \
                  The File-menu host pickers leave that entry out."
)]
pub struct List {
    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for List {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        Request::new(Command::Remote(RemoteCmd::List))
    }
}

/// The entries, one per line: the label after the destination when it differs, and this machine marked (upstream's
/// `formatRemotes`).
pub fn format_remotes(remotes: &ControlRemoteList) -> String {
    if remotes.entries.is_empty() {
        return "(no remotes)".to_owned();
    }
    let lines: Vec<String> = remotes
        .entries
        .iter()
        .map(|entry| {
            let mut line = entry.destination.clone();
            if entry.label != entry.destination {
                line.push_str("  ");
                line.push_str(&entry.label);
            }
            if entry.is_self == Some(true) {
                line.push_str("  (this machine)");
            }
            line
        })
        .collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::json;

    use crate::Ngtermctl;

    #[test]
    fn remote_list_sends_a_bare_request() {
        let parsed = Ngtermctl::try_parse_from(["ngtermctl", "remote", "list", "--socket", "/s"]).unwrap();
        assert_eq!(parsed.command.validate(), Ok(()));
        let crate::Command::Remote(group) = parsed.command else {
            panic!("not a remote command")
        };
        let request = serde_json::to_value(group.command().make_request()).unwrap();
        assert_eq!(request, json!({"cmd": "remote.list"}));
        assert!(Ngtermctl::try_parse_from(["ngtermctl", "remote", "list", "--window", "W"]).is_err());
    }

    #[test]
    fn a_remote_prints_its_label_when_it_differs_and_marks_this_machine() {
        let print = |entries: serde_json::Value| {
            crate::output::format_response(
                &serde_json::from_value(json!({"ok": true, "result": {"remotes": {"entries": entries}}})).unwrap(),
                false,
            )
        };
        assert_eq!(print(json!([])), "(no remotes)");
        assert_eq!(
            print(json!([
                {"destination": "studio", "label": "Mac Studio"},
                {"destination": "me@mini", "label": "me@mini"},
                {"destination": "umbp", "label": "Laptop", "self": true},
                {"destination": "10.0.0.2", "label": "10.0.0.2", "self": true}
            ])),
            "studio  Mac Studio\nme@mini\numbp  Laptop  (this machine)\n10.0.0.2  (this machine)"
        );
    }
}
