//! `ngtermctl recent list|open|clear` (`agtermctlKit/RecentCommands.swift` `Recent`, the output from
//! `SocketClient.swift`'s `formatRecent` and its `recentOpen` branch): recently closed sessions and workspaces
//! (File > Open Recent).

use ngterm_core::NO_RECENT_ITEMS;
use ngterm_proto::command::RecentCmd;
use ngterm_proto::{Args, Command, ControlRecentItem, ControlRecentOpen, Request};

use crate::{BasicOptions, ClientOptions, RequestCommand};

/// `ngtermctl recent <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Recently closed sessions and workspaces (File > Open Recent).",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Recent {
    #[command(subcommand)]
    command: RecentCommand,
}

/// The subcommands, in upstream's `Recent.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum RecentCommand {
    List(List),
    Open(Open),
    Clear(Clear),
}

impl Recent {
    /// The subcommand this invocation runs.
    fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            RecentCommand::List(command) => command,
            RecentCommand::Open(command) => command,
            RecentCommand::Clear(command) => command,
        }
    }

    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        self.command().validate()
    }

    /// Runs the command.
    pub fn execute(&self, env: &dyn ngterm_core::paths::Env) -> Result<(), crate::Failure> {
        self.command().default_run(env)
    }
}

/// A `recent.*` request.
fn recent_request(cmd: RecentCmd, target: Option<String>, args: Option<Args>) -> Request {
    Request {
        target,
        args,
        ..Request::new(Command::Recent(cmd))
    }
}

/// `ngtermctl recent list [--window W]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "List recently closed sessions and workspaces, newest first.",
    long_about = "One row per entry: its id, kind, title and subtitle. The list keeps the last 20 entries and drops \
                  the oldest silently; --json adds the close time and the session ids each entry restores. --window \
                  naming an ngterm-headless window lists that server's entries."
)]
pub struct List {
    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for List {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        recent_request(RecentCmd::List, None, self.options.with_window(None))
    }
}

/// `ngtermctl recent open [ID] [--window W]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Reopen a recently closed session or workspace (the newest when no id is given).",
    long_about = "The entry comes back with its id, split, flag, context and restore pins. It goes to --window or the \
                  frontmost window, unless another window already holds its session or workspace; --json names the \
                  window it went to. The window is not raised. An entry whose restore was incomplete stays in the \
                  list."
)]
pub struct Open {
    #[arg(help = "Entry id or unique prefix, from 'recent list'.")]
    id: Option<String>,

    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Open {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn validate(&self) -> Result<(), String> {
        self.operation.validate()
    }

    fn make_request(&self) -> Request {
        self.operation.stamp(recent_request(
            RecentCmd::Open,
            self.id.clone(),
            self.options.with_window(None),
        ))
    }
}

/// `ngtermctl recent clear [--window W]`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Empty the recently closed list.",
    long_about = "--window naming an ngterm-headless window empties that server's list."
)]
pub struct Clear {
    #[command(flatten)]
    options: ClientOptions,

    #[command(flatten)]
    operation: crate::catalog::OperationOptions,
}

impl RequestCommand for Clear {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn validate(&self) -> Result<(), String> {
        self.operation.validate()
    }

    fn make_request(&self) -> Request {
        self.operation
            .stamp(recent_request(RecentCmd::Clear, None, self.options.with_window(None)))
    }
}

/// `recent.list`: one entry per row with its full id, which `recent open` takes as is, and a parent's companions counted
/// (upstream's `formatRecent`).
pub(crate) fn format_recent(items: &[ControlRecentItem]) -> String {
    if items.is_empty() {
        return NO_RECENT_ITEMS.to_owned();
    }
    items
        .iter()
        .map(|item| {
            let subtitle = item
                .subtitle
                .as_ref()
                .map(|subtitle| format!(" ({subtitle})"))
                .unwrap_or_default();
            let companions = if item.kind == "session" && item.session_ids.len() > 1 {
                format!(" +{} companion(s)", item.session_ids.len() - 1)
            } else {
                String::new()
            };
            format!("{}  {}  {}{subtitle}{companions}", item.id, item.kind, item.title)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `recent.open`: what came back, and whether its entry stays in the list.
pub(crate) fn format_recent_open(open: &ControlRecentOpen) -> String {
    let reopened = format!("reopened {} {}", open.item.kind, open.item.title);
    if open.complete {
        reopened
    } else {
        format!("{reopened} (incomplete: the entry stays in the list)")
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use ngterm_proto::{Args, Command, Request};

    use super::*;
    use crate::Ngtermctl;

    fn request(argv: &[&str]) -> Request {
        let parsed = Ngtermctl::try_parse_from(["ngtermctl"].iter().chain(argv)).unwrap();
        let crate::Command::Recent(group) = parsed.command else {
            panic!("not a recent command: {argv:?}");
        };
        RequestCommand::make_request(group.command())
    }

    #[test]
    fn list_and_clear_carry_no_args() {
        assert_eq!(
            request(&["recent", "list"]),
            Request::new(Command::Recent(RecentCmd::List))
        );
        assert_eq!(
            request(&["recent", "clear"]),
            Request::new(Command::Recent(RecentCmd::Clear))
        );
    }

    /// Upstream's `RecentCommandsTests`: list and clear take --window, which names an ngterm-headless window.
    #[test]
    fn list_and_clear_carry_a_window_selector() {
        for (sub, cmd) in [("list", RecentCmd::List), ("clear", RecentCmd::Clear)] {
            assert_eq!(
                request(&["recent", sub, "--window", "w1"]),
                Request {
                    args: Some(Args {
                        window: Some("w1".to_owned()),
                        ..Args::default()
                    }),
                    ..Request::new(Command::Recent(cmd))
                },
                "{sub}"
            );
        }
    }

    #[test]
    fn open_and_clear_carry_an_operation_id_and_list_takes_none() {
        for (sub, cmd) in [("open", RecentCmd::Open), ("clear", RecentCmd::Clear)] {
            assert_eq!(
                request(&["recent", sub, "--op-id", "op-1", "--epoch", "e1"]),
                Request {
                    args: Some(Args {
                        op_id: Some("op-1".to_owned()),
                        epoch: Some("e1".to_owned()),
                        ..Args::default()
                    }),
                    ..Request::new(Command::Recent(cmd))
                },
                "{sub}"
            );
            let parsed = Ngtermctl::try_parse_from(["ngtermctl", "recent", sub, "--op-id", "op-1"]).unwrap();
            let crate::Command::Recent(group) = parsed.command else {
                panic!("not a recent command");
            };
            assert_eq!(
                group.check(),
                Err("--op-id and --epoch go together".to_owned()),
                "{sub}"
            );
        }
        assert!(Ngtermctl::try_parse_from(["ngtermctl", "recent", "list", "--op-id", "op-1"]).is_err());
    }

    #[test]
    fn open_without_an_id_asks_for_the_newest_entry() {
        assert_eq!(
            request(&["recent", "open"]),
            Request::new(Command::Recent(RecentCmd::Open))
        );
    }

    #[test]
    fn open_carries_the_id_and_window() {
        assert_eq!(
            request(&["recent", "open", "ab12", "--window", "w1"]),
            Request {
                target: Some("ab12".to_owned()),
                args: Some(Args {
                    window: Some("w1".to_owned()),
                    ..Args::default()
                }),
                ..Request::new(Command::Recent(RecentCmd::Open))
            }
        );
    }

    fn item(id: &str, kind: &str, title: &str, subtitle: Option<&str>) -> ControlRecentItem {
        ControlRecentItem {
            id: id.to_owned(),
            kind: kind.to_owned(),
            title: title.to_owned(),
            subtitle: subtitle.map(str::to_owned),
            closed_at: 1.0,
            workspace_id: "W1".to_owned(),
            session_ids: vec!["S1".to_owned()],
            host: None,
        }
    }

    #[test]
    fn formats_recent_rows_with_full_ids_and_an_empty_list() {
        let rows = [
            item("R1", "session", "api", Some("project")),
            item("R2", "workspace", "project", None),
        ];
        assert_eq!(
            format_recent(&rows),
            "R1  session  api (project)\nR2  workspace  project"
        );
        assert_eq!(format_recent(&[]), "no recently closed items");
    }

    #[test]
    fn format_recent_counts_a_parent_entrys_companions() {
        let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let rows = [
            ControlRecentItem {
                session_ids: ids(&["P", "C1", "C2"]),
                ..item("R1", "session", "api", Some("work"))
            },
            item("R2", "session", "db", None),
            ControlRecentItem {
                session_ids: ids(&["A", "B"]),
                ..item("R3", "workspace", "work", Some("2 sessions"))
            },
        ];
        assert_eq!(
            format_recent(&rows),
            "R1  session  api (work) +2 companion(s)\nR2  session  db\nR3  workspace  work (2 sessions)"
        );
    }

    #[test]
    fn formats_recent_open_and_says_when_the_entry_stays() {
        let open = |complete| ControlRecentOpen {
            item: item("R1", "session", "api", None),
            window: "WIN".to_owned(),
            complete,
            restored: None,
        };
        assert_eq!(format_recent_open(&open(true)), "reopened session api");
        assert_eq!(
            format_recent_open(&open(false)),
            "reopened session api (incomplete: the entry stays in the list)"
        );
    }

    #[test]
    fn no_subcommand_has_anything_for_the_parser_to_miss() {
        for argv in [&["recent", "list"][..], &["recent", "open", "R1"], &["recent", "clear"]] {
            let parsed = Ngtermctl::try_parse_from(["ngtermctl"].iter().chain(argv)).unwrap();
            let crate::Command::Recent(group) = parsed.command else {
                panic!("not a recent command: {argv:?}");
            };
            assert_eq!(group.check(), Ok(()), "{argv:?}");
        }
    }

    /// Each subcommand sends its request to `--socket` and prints the reply as upstream's `formatRecent` and
    /// `recentOpen` branch do; a refusal is printed and fails.
    #[cfg(unix)]
    #[test]
    fn each_subcommand_sends_its_request_and_prints_the_reply() {
        use serde_json::json;

        use crate::local::stdin_probe::command_stdout;
        use crate::messages::tests::run_command;

        let row = serde_json::to_value(item("R1", "session", "api", Some("work"))).unwrap();
        let listed = json!({"ok": true, "result": {"recent": [row]}}).to_string();
        let (output, requests) = run_command(&["recent", "list"], b"", &[], &[&listed]);
        assert_eq!(requests, [json!({"cmd": "recent.list"})]);
        assert_eq!(command_stdout(&output), "R1  session  api (work)\n");

        let reopened = json!({"ok": true, "result": {"recentOpen": {"item": row, "window": "WIN", "complete": false}}});
        let (output, requests) = run_command(
            &["recent", "open", "R1", "--window", "w1"],
            b"",
            &[],
            &[&reopened.to_string()],
        );
        assert_eq!(
            requests,
            [json!({"cmd": "recent.open", "target": "R1", "args": {"window": "w1"}})]
        );
        assert_eq!(
            command_stdout(&output),
            "reopened session api (incomplete: the entry stays in the list)\n"
        );

        let (output, requests) = run_command(
            &["recent", "clear", "--json"],
            b"",
            &[],
            &[r#"{"ok":false,"error":"no window"}"#],
        );
        assert_eq!(requests, [json!({"cmd": "recent.clear"})]);
        assert_eq!(command_stdout(&output), "{\"ok\":false,\"error\":\"no window\"}\n");
        let error = String::from_utf8(output.stderr).unwrap();
        let expected = Err::<(), _>(crate::Failure::Exit(std::process::ExitCode::FAILURE));
        assert!(error.contains(&format!("PROBE_RESULT:{expected:?}")), "{error}");
    }
}
