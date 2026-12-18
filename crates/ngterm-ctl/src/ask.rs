//! `ngtermctl ask` (`agtermctlKit/AskCommands.swift` `Ask`): a themed question dialog answered with one of the caller's
//! buttons. `open` is the group's default subcommand, so `ngtermctl ask TITLE --button ...` opens one; a title that is
//! itself `open`, `result` or `cancel` needs the explicit `ask open TITLE`.

use std::collections::HashMap;

use ngterm_core::modal::{TIMEOUT_ERROR, is_valid_timeout};
use ngterm_core::model::OverlayPane;
use ngterm_core::paths::Env;
use ngterm_proto::command::AskCmd;
use ngterm_proto::{Args, AskButton, AskChoice, Command, Request};

use crate::client::{ClientError, Reply};
use crate::modal::{Family, LiveIo, ModalIo, ModalRunner};
use crate::{BasicOptions, ClientOptions, Failure, RequestCommand};

/// `ngtermctl ask <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Open, poll, or cancel a themed question dialog.",
    long_about = "Use ask open TITLE when the title is 'open', 'result', or 'cancel'.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Ask {
    #[command(subcommand)]
    command: AskCommand,
}

/// The subcommands, in upstream's `Ask.configuration.subcommands` order. `open` is boxed: its many options would
/// otherwise make every parsed command as large.
#[derive(Debug, clap::Subcommand)]
enum AskCommand {
    Open(Box<Open>),
    Result(ResultCommand),
    Cancel(Cancel),
}

impl Ask {
    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        match &self.command {
            AskCommand::Open(command) => command.validate(),
            AskCommand::Result(_) | AskCommand::Cancel(_) => Ok(()),
        }
    }

    /// Runs the command.
    pub fn execute(&self, env: &dyn Env) -> Result<(), Failure> {
        match &self.command {
            AskCommand::Open(command) => {
                let mut io = LiveIo {
                    socket: command.options.basic.socket_path(env),
                };
                command.execute(&mut io)
            }
            AskCommand::Result(command) => {
                let mut io = LiveIo {
                    socket: command.options.basic.socket_path(env),
                };
                command.execute(&mut io)
            }
            AskCommand::Cancel(command) => command.default_run(env),
        }
    }
}

/// `ask.open`'s `style` values.
const STYLES: [&str; 2] = ["terminal", "gui"];
/// `ask.open`'s `align` values.
const ALIGNMENTS: [&str; 3] = ["left", "center", "right"];

/// `token` split at its first `=`, `None` without one.
fn split_pair(token: &str) -> Option<(&str, &str)> {
    token.split_once('=')
}

/// `ngtermctl ask [open] TITLE --button ...`: opens the dialog, then waits for the answer unless `--no-block`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Ask a question and wait for its button answer.",
    long_about = "--input adds a text field and --choice a radio list (checkboxes with --multiple); either form \
                  defaults its buttons to ok=OK and cancel=Cancel, Cancel ending like Esc. The answer carries the \
                  field's text or the selected ids, plus the --other row's text when it is selected."
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent command-line flag"
)]
pub struct Open {
    #[arg(help = "Dialog title.")]
    title: String,

    #[arg(long, help = "Optional message below the title.")]
    message: Option<String>,

    #[arg(
        long = "button",
        action = clap::ArgAction::Append,
        help = "Button ID=LABEL, or one token for both. Repeat for each button (max 6)."
    )]
    buttons: Vec<String>,

    #[arg(
        long = "hotkey",
        action = clap::ArgAction::Append,
        help = "Button ID=LETTER. Repeat for more buttons."
    )]
    hotkeys: Vec<String>,

    #[arg(long = "default", help = "ID of the initially highlighted button.")]
    default_button: Option<String>,

    #[arg(long, default_value = "terminal", help = "Dialog style: terminal or gui.")]
    style: String,

    #[arg(
        long,
        default_value = "right",
        help = "Button block alignment: left, center, or right."
    )]
    align: String,

    #[arg(
        long,
        allow_hyphen_values = true,
        help = "Panel width as an integer percent of the anchor (10...100); omit for automatic sizing."
    )]
    width: Option<String>,

    #[arg(long = "destructive", help = "ID of the destructive button.")]
    destructive_button: Option<String>,

    #[arg(
        long = "cancel",
        help = "ID of the button that ends the dialog like Esc, returning nothing."
    )]
    cancel_button: Option<String>,

    #[arg(long, help = "Add a text field: line or multiline.")]
    input: Option<String>,

    #[arg(long, help = "Initial text of the --input field.")]
    value: Option<String>,

    #[arg(long, help = "Hint shown while the --input field is empty.")]
    placeholder: Option<String>,

    #[arg(
        long = "choice",
        action = clap::ArgAction::Append,
        help = "List item ID=LABEL, or one token for both. Repeat for each item (max 50)."
    )]
    choices: Vec<String>,

    #[arg(
        long = "choice-subtitle",
        action = clap::ArgAction::Append,
        help = "Item description ID=TEXT, drawn dimmed under its label."
    )]
    choice_subtitles: Vec<String>,

    #[arg(long, help = "Make the --choice list checkboxes instead of radio buttons.")]
    multiple: bool,

    #[arg(
        long = "checked",
        action = clap::ArgAction::Append,
        help = "ID of an item selected at open. Repeat with --multiple."
    )]
    checked: Vec<String>,

    #[arg(
        long,
        help = "Add a free-form row after the --choice list, with this placeholder; its text answers as `text`."
    )]
    other: Option<String>,

    #[arg(
        long,
        help = "Session id, prefix, or 'active'. Default: selected session for terminal, window-centered for gui."
    )]
    target: Option<String>,

    #[arg(
        long,
        help = "Anchor to the session's left or right pane. GUI style requires --target."
    )]
    pane: Option<String>,

    #[arg(
        long = "pane-id",
        help = "Stable pane token; overrides --pane. GUI style requires --target."
    )]
    pane_id: Option<String>,

    #[arg(long, help = "Raise the owning window.")]
    follow: bool,

    #[arg(long, help = "Cancel the dialog unanswered after this many seconds (at most 86400).")]
    timeout: Option<f64>,

    #[arg(long, help = "Print the dialog id and return without waiting.")]
    no_block: bool,

    #[arg(
        long,
        help = "Hold as an agent's own question for a paired phone's list while nobody is at a desktop; needs --pane \
                or --pane-id."
    )]
    agent_question: bool,

    #[arg(
        long,
        help = "Token of an earlier --agent-question, so the next question of the same call stays on the list."
    )]
    agent_token: Option<String>,

    #[command(flatten)]
    options: ClientOptions,
}

/// An [`ModalIo`] that names an app predating `ask.agent`, which refuses it as an unknown command and opens nothing.
struct AgentIo<'a>(&'a mut dyn ModalIo);

impl ModalIo for AgentIo<'_> {
    fn send(&mut self, request: &Request) -> Result<Reply, ClientError> {
        let mut reply = self.0.send(request)?;
        if reply.response.refuses_unknown(request.cmd) {
            reply.response.error = Some("the running app is too old for agent questions".to_owned());
        }
        Ok(reply)
    }

    fn sleep(&mut self, delay: std::time::Duration) {
        self.0.sleep(delay);
    }

    fn output(&mut self, line: &str) {
        self.0.output(line);
    }

    fn error_output(&mut self, line: &str) {
        self.0.error_output(line);
    }
}

impl Open {
    /// Upstream's `validate()`, in its order.
    fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() {
            return Err("ask.open requires a title".to_owned());
        }
        if self.timeout.is_some_and(|timeout| !is_valid_timeout(timeout)) {
            return Err(TIMEOUT_ERROR.to_owned());
        }
        self.validate_agent_question()?;
        if self.style == "gui" && (self.pane.is_some() || self.pane_id.is_some()) && self.target.is_none() {
            return Err("--pane requires a session".to_owned());
        }
        if self
            .pane
            .as_deref()
            .is_some_and(|pane| OverlayPane::from_control_name(pane).is_none())
        {
            return Err("--pane must be left or right".to_owned());
        }
        if !STYLES.contains(&self.style.as_str()) {
            return Err("unknown style".to_owned());
        }
        if !ALIGNMENTS.contains(&self.align.as_str()) {
            return Err("unknown align".to_owned());
        }
        self.parsed_width()?;
        self.parsed_buttons()?;
        self.parsed_choices()?;
        Ok(())
    }

    fn validate_agent_question(&self) -> Result<(), String> {
        let refusal = if !self.agent_question {
            self.agent_token
                .is_some()
                .then_some("--agent-token requires --agent-question")
        } else if self.style != "terminal" {
            Some("--agent-question takes only the terminal style")
        } else if self.pane.is_none() && self.pane_id.is_none() {
            Some("--agent-question requires --pane or --pane-id")
        } else {
            self.follow.then_some("--agent-question does not take --follow")
        };
        refusal.map_or(Ok(()), |refusal| Err(refusal.to_owned()))
    }

    /// `--width` as a percent, refused outside 10...100 or when it is not an integer.
    fn parsed_width(&self) -> Result<Option<i64>, String> {
        let Some(width) = &self.width else {
            return Ok(None);
        };
        match width.parse::<i64>() {
            Ok(value) if (10..=100).contains(&value) => Ok(Some(value)),
            _ => Err("width must be 10 to 100".to_owned()),
        }
    }

    /// The buttons in command-line order, each `--hotkey` assigned to the button it names; none for a form without
    /// `--button`, which the app gives OK and Cancel.
    fn parsed_buttons(&self) -> Result<Option<Vec<AskButton>>, String> {
        if self.buttons.is_empty() {
            if self.input.is_none() && self.choices.is_empty() {
                return Err("ask requires at least one --button".to_owned());
            }
            if !self.hotkeys.is_empty() {
                return Err("--hotkey requires --button".to_owned());
            }
            return Ok(None);
        }
        let mut choices: Vec<AskButton> = self
            .buttons
            .iter()
            .map(|token| {
                let (id, label) = split_pair(token).unwrap_or((token, token));
                AskButton {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    hotkey: None,
                }
            })
            .collect();
        for token in &self.hotkeys {
            let (id, letter) = split_pair(token).ok_or_else(|| "--hotkey requires ID=LETTER".to_owned())?;
            let button = choices
                .iter_mut()
                .find(|button| button.id == id)
                .ok_or_else(|| format!("unknown hotkey button: {id}"))?;
            if button.hotkey.is_some() {
                return Err(format!("hotkey already assigned to button: {id}"));
            }
            button.hotkey = Some(letter.to_owned());
        }
        Ok(Some(choices))
    }

    /// The `--choice` items in command-line order, each `--choice-subtitle` assigned to the item it names.
    fn parsed_choices(&self) -> Result<Option<Vec<AskChoice>>, String> {
        if self.choices.is_empty() {
            if !self.choice_subtitles.is_empty() {
                return Err("--choice-subtitle requires --choice".to_owned());
            }
            if self.other.is_some() {
                return Err("--other requires --choice".to_owned());
            }
            return Ok(None);
        }
        let items: Vec<(&str, &str)> = self
            .choices
            .iter()
            .map(|token| split_pair(token).unwrap_or((token, token)))
            .collect();
        let mut subtitles: HashMap<&str, &str> = HashMap::new();
        for token in &self.choice_subtitles {
            let (id, text) = split_pair(token).ok_or_else(|| "--choice-subtitle requires ID=TEXT".to_owned())?;
            if !items.iter().any(|(item, _)| *item == id) {
                return Err(format!("unknown subtitle choice: {id}"));
            }
            if subtitles.insert(id, text).is_some() {
                return Err(format!("subtitle already set for choice: {id}"));
            }
        }
        let items = items
            .into_iter()
            .map(|(id, label)| AskChoice {
                id: id.to_owned(),
                label: label.to_owned(),
                subtitle: subtitles.get(id).map(|text| (*text).to_owned()),
            })
            .collect();
        Ok(Some(items))
    }

    /// The open request; validation already refused what would fail here.
    fn request(&self) -> Result<Request, Failure> {
        let args = Args {
            follow: self.follow.then_some(true),
            message: self.message.clone(),
            buttons: self.parsed_buttons().map_err(Failure::Usage)?,
            default_button: self.default_button.clone(),
            destructive_button: self.destructive_button.clone(),
            cancel_button: self.cancel_button.clone(),
            input: self.input.clone(),
            placeholder: self.placeholder.clone(),
            choices: self.parsed_choices().map_err(Failure::Usage)?,
            multiple: self.multiple.then_some(true),
            checked: (!self.checked.is_empty()).then(|| self.checked.clone()),
            other: self.other.clone(),
            value: self.value.clone(),
            style: Some(self.style.clone()),
            align: Some(self.align.clone()),
            pane: self.pane.clone(),
            pane_id: self.pane_id.clone(),
            title: Some(self.title.clone()),
            width: self.parsed_width().map_err(Failure::Usage)?,
            timeout: self.timeout,
            token: self.agent_token.clone(),
            ..Args::default()
        };
        Ok(Request {
            cmd: Command::Ask(if self.agent_question {
                AskCmd::Agent
            } else {
                AskCmd::Open
            }),
            target: self.target.clone(),
            args: self.options.with_window(Some(args)),
        })
    }

    /// Opens the dialog over `io` and prints its id or, once it resolves, its result.
    fn execute(&self, io: &mut dyn ModalIo) -> Result<(), Failure> {
        let request = self.request()?;
        let json = self.options.basic.json;
        let mut agent_io;
        let io = if self.agent_question && !json {
            agent_io = AgentIo(io);
            &mut agent_io
        } else {
            io
        };
        ModalRunner {
            family: Family::Ask,
            json,
            io,
        }
        .open(&request, self.no_block)
    }
}

/// `ngtermctl ask result <id>`: one read, printed as JSON, `pending` included.
#[derive(Debug, clap::Args)]
#[command(about = "Print a dialog's current or terminal result as JSON.")]
pub struct ResultCommand {
    #[arg(help = "Exact dialog id returned by ask open.")]
    id: String,

    #[command(flatten)]
    options: ClientOptions,
}

impl ResultCommand {
    fn request(&self) -> Request {
        Request {
            cmd: Command::Ask(AskCmd::Result),
            target: Some(self.id.clone()),
            args: self.options.with_window(None),
        }
    }

    /// Reads the result over `io` and exits with its outcome's status.
    fn execute(&self, io: &mut dyn ModalIo) -> Result<(), Failure> {
        ModalRunner {
            family: Family::Ask,
            json: self.options.basic.json,
            io,
        }
        .read(&self.request())
    }
}

/// `ngtermctl ask cancel <id>`.
#[derive(Debug, clap::Args)]
#[command(about = "Cancel a dialog without answering a button.")]
pub struct Cancel {
    #[arg(help = "Exact dialog id returned by ask open.")]
    id: String,

    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for Cancel {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        Request {
            cmd: Command::Ask(AskCmd::Cancel),
            target: Some(self.id.clone()),
            args: self.options.with_window(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::process::ExitCode;

    use clap::{CommandFactory, Parser};
    use serde_json::{Value, json};

    use super::*;
    use crate::Ngtermctl;
    use crate::modal::tests::{FakeIo, answer, reply};
    use crate::usage::name_default_subcommands;

    /// `ngtermctl ask <argv>` parsed (the default subcommand named first) and validated.
    fn parse(argv: &[&str]) -> Result<AskCommand, String> {
        let command_line: Vec<OsString> = ["ngtermctl", "ask"].iter().chain(argv).map(OsString::from).collect();
        let named = name_default_subcommands(&Ngtermctl::command(), &command_line);
        let parsed = Ngtermctl::try_parse_from(named).map_err(|error| error.to_string())?;
        let crate::Command::Ask(group) = parsed.command else {
            panic!("not an ask command")
        };
        group.check()?;
        Ok(group.command)
    }

    fn open(argv: &[&str]) -> Box<Open> {
        match parse(argv) {
            Ok(AskCommand::Open(open)) => open,
            other => panic!("not ask open: {other:?}"),
        }
    }

    fn open_request(argv: &[&str]) -> Value {
        serde_json::to_value(open(argv).request().ok().unwrap()).unwrap()
    }

    /// Upstream's `AskCommandsTests` timeout cases: a valid `--timeout` is sent as `timeout`, one out of range is
    /// refused before anything is sent.
    #[test]
    fn a_timeout_is_sent_and_one_out_of_range_refused() {
        let request = open_request(&["Choose", "--button", "ok", "--timeout", "30"]);
        assert_eq!(request["args"]["timeout"], json!(30.0));
        assert_eq!(open_request(&["Choose", "--button", "ok"])["args"].get("timeout"), None);
        for timeout in ["0", "86400.5", "inf", "nan"] {
            assert_eq!(
                parse(&["Choose", "--button", "ok", "--timeout", timeout]).err(),
                Some(TIMEOUT_ERROR.to_owned()),
                "{timeout}"
            );
        }
    }

    #[test]
    fn an_agent_question_sends_its_own_command_with_its_token() {
        let question = ["Where?", "--button", "a=A", "--agent-question", "--pane-id", "p"];
        let sent = json!({"buttons": [{"id": "a", "label": "A"}], "style": "terminal", "align": "right",
                          "paneID": "p", "title": "Where?"});
        assert_eq!(
            open_request(&question),
            json!({"cmd": "ask.agent", "args": sent.clone()})
        );
        let mut held = sent;
        held["token"] = json!("T");
        assert_eq!(
            open_request(&[&question[..], &["--agent-token", "T"]].concat()),
            json!({"cmd": "ask.agent", "args": held})
        );
    }

    #[test]
    fn an_agent_question_refuses_the_options_that_do_not_go_with_it() {
        let cases: [(&[&str], &str); 4] = [
            (&["--agent-token", "T"], "--agent-token requires --agent-question"),
            (
                &["--agent-question", "--pane-id", "p", "--style", "gui"],
                "--agent-question takes only the terminal style",
            ),
            (&["--agent-question"], "--agent-question requires --pane or --pane-id"),
            (
                &["--agent-question", "--pane", "left", "--follow"],
                "--agent-question does not take --follow",
            ),
        ];
        for (argv, message) in cases {
            assert_eq!(
                parse(&[&["Where?", "--button", "a=A"][..], argv].concat()).err(),
                Some(message.to_owned()),
                "{argv:?}"
            );
        }
    }

    #[test]
    fn open_is_the_default_and_blocks_without_a_target() {
        assert_eq!(
            open_request(&["Continue?", "--button", "yes=Yes"]),
            json!({"cmd": "ask.open", "args": {
                "buttons": [{"id": "yes", "label": "Yes"}], "style": "terminal", "align": "right",
                "title": "Continue?"}})
        );
        assert!(!open(&["Continue?", "--button", "yes=Yes"]).no_block);
    }

    #[test]
    fn terminal_pane_placement_needs_no_target() {
        let placements: [(Option<&str>, Option<&str>); 3] = [
            (Some("right"), None),
            (None, Some("pane-token")),
            (Some("left"), Some("pane-token")),
        ];
        for (pane, pane_id) in placements {
            for explicit_style in [false, true] {
                let mut argv = vec!["Continue?", "--button", "yes=Yes", "--window", "window-id"];
                argv.extend(pane.iter().flat_map(|pane| ["--pane", pane]));
                argv.extend(pane_id.iter().flat_map(|token| ["--pane-id", token]));
                if explicit_style {
                    argv.extend(["--style", "terminal"]);
                }
                let mut sent = json!({
                    "buttons": [{"id": "yes", "label": "Yes"}], "style": "terminal", "align": "right",
                    "window": "window-id", "title": "Continue?"});
                if let Some(pane) = pane {
                    sent["pane"] = json!(pane);
                }
                if let Some(token) = pane_id {
                    sent["paneID"] = json!(token);
                }
                assert_eq!(
                    open_request(&argv),
                    json!({"cmd": "ask.open", "args": sent}),
                    "{argv:?}"
                );
            }
        }
    }

    #[test]
    fn open_maps_every_option() {
        let argv = [
            "Keep changes?",
            "--message",
            "Choose an action.",
            "--button",
            "save=Save=keep",
            "--button",
            "no",
            "--button",
            "discard=Discard",
            "--hotkey",
            "save=S",
            "--hotkey",
            "no=n",
            "--default",
            "save",
            "--destructive",
            "discard",
            "--style",
            "gui",
            "--align",
            "left",
            "--target",
            "session-id",
            "--pane",
            "right",
            "--pane-id",
            "pane-token",
            "--window",
            "window-id",
            "--follow",
            "--no-block",
            "--socket",
            "/tmp/ask-cli.sock",
            "--json",
        ];
        assert_eq!(
            open_request(&argv),
            json!({"cmd": "ask.open", "target": "session-id", "args": {
                "follow": true, "message": "Choose an action.",
                "buttons": [
                    {"id": "save", "label": "Save=keep", "hotkey": "S"},
                    {"id": "no", "label": "no", "hotkey": "n"},
                    {"id": "discard", "label": "Discard"}],
                "defaultButton": "save", "destructiveButton": "discard", "style": "gui", "align": "left",
                "window": "window-id", "pane": "right", "paneID": "pane-token", "title": "Keep changes?"}})
        );
        let parsed = open(&argv);
        assert!(parsed.no_block && parsed.options.basic.json);
    }

    #[test]
    fn an_explicit_open_takes_reserved_words_as_titles() {
        for title in ["open", "result", "cancel"] {
            assert_eq!(
                open_request(&["open", title, "--button", "ok"])["args"]["title"],
                json!(title)
            );
        }
    }

    #[test]
    fn width_must_be_an_integer_from_10_to_100() {
        for width in [10, 50, 100] {
            let request = open_request(&["Choose", "--button", "ok", "--width", &width.to_string()]);
            assert_eq!(request["args"]["width"], json!(width));
        }
        for width in ["-1", "0", "9", "101", "50.5", "wide", "", "999999999999999999999"] {
            assert_eq!(
                parse(&["Choose", "--button", "ok", "--width", width]).err(),
                Some("width must be 10 to 100".to_owned()),
                "{width}"
            );
        }
    }

    #[test]
    fn invalid_forms_are_refused_before_sending() {
        let cases: [(&[&str], &str); 11] = [
            (&["Question", "--button", "ok", "--style", "other"], "unknown style"),
            (&["Question", "--button", "ok", "--align", "other"], "unknown align"),
            (&["Question"], "ask requires at least one --button"),
            (&[" ", "--button", "ok"], "ask.open requires a title"),
            (
                &["Question", "--button", "ok", "--hotkey", "o"],
                "--hotkey requires ID=LETTER",
            ),
            (
                &["Question", "--button", "ok", "--hotkey", "missing=x"],
                "unknown hotkey button: missing",
            ),
            (
                &["Question", "--button", "ok", "--hotkey", "ok=o", "--hotkey", "ok=k"],
                "hotkey already assigned to button: ok",
            ),
            (
                &["Question", "--button", "ok", "--style", "gui", "--pane", "right"],
                "--pane requires a session",
            ),
            (
                &["Question", "--button", "ok", "--style", "gui", "--pane-id", "token"],
                "--pane requires a session",
            ),
            (
                &[
                    "Question",
                    "--button",
                    "ok",
                    "--style",
                    "gui",
                    "--pane",
                    "left",
                    "--pane-id",
                    "token",
                ],
                "--pane requires a session",
            ),
            (
                &["Question", "--button", "ok", "--target", "active", "--pane", "scratch"],
                "--pane must be left or right",
            ),
        ];
        for (argv, message) in cases {
            assert_eq!(parse(argv).err(), Some(message.to_owned()), "{argv:?}");
        }
    }

    /// Upstream's `AskCommandsTests.rootRejectsInvalidSyntax`, the form rows.
    #[test]
    fn invalid_form_options_are_refused_before_sending() {
        let cases: [(&[&str], &str); 7] = [
            (
                &["Question", "--button", "ok", "--choice-subtitle", "a=x"],
                "--choice-subtitle requires --choice",
            ),
            (
                &["Question", "--choice", "a", "--choice-subtitle", "a"],
                "--choice-subtitle requires ID=TEXT",
            ),
            (
                &["Question", "--choice", "a", "--choice-subtitle", "b=x"],
                "unknown subtitle choice: b",
            ),
            (
                &[
                    "Question",
                    "--choice",
                    "a",
                    "--choice-subtitle",
                    "a=x",
                    "--choice-subtitle",
                    "a=y",
                ],
                "subtitle already set for choice: a",
            ),
            (
                &["Question", "--input", "line", "--hotkey", "ok=o"],
                "--hotkey requires --button",
            ),
            (
                &["Question", "--button", "ok", "--other", "x"],
                "--other requires --choice",
            ),
            (
                &["Question", "--input", "line", "--other", "x"],
                "--other requires --choice",
            ),
        ];
        for (argv, message) in cases {
            assert_eq!(parse(argv).err(), Some(message.to_owned()), "{argv:?}");
        }
    }

    #[test]
    fn result_and_cancel_send_the_id_and_window() {
        let Ok(AskCommand::Result(result)) = parse(&["result", "ask-id", "--window", "w"]) else {
            panic!("not ask result")
        };
        assert_eq!(
            serde_json::to_value(result.request()).unwrap(),
            json!({"cmd": "ask.result", "target": "ask-id", "args": {"window": "w"}})
        );
        let Ok(AskCommand::Cancel(cancel)) = parse(&["cancel", "ask-id", "--window", "w"]) else {
            panic!("not ask cancel")
        };
        assert_eq!(
            serde_json::to_value(cancel.make_request()).unwrap(),
            json!({"cmd": "ask.cancel", "target": "ask-id", "args": {"window": "w"}})
        );
    }

    #[test]
    fn a_blocking_open_polls_the_global_id_and_prints_one_answer() {
        let mut polls = 0;
        let mut io = FakeIo::new(|request: &Request| {
            if request.cmd == Command::Ask(AskCmd::Open) {
                return Ok(answer(&json!({"id": "ask-id"})));
            }
            polls += 1;
            if polls <= 11 {
                Ok(answer(&json!({"ask": {"result": "pending"}})))
            } else {
                Ok(answer(
                    &json!({"ask": {"result": "answered", "id": "yes", "label": "Yes", "index": 0}}),
                ))
            }
        });
        let outcome = open(&["Continue?", "--button", "yes=Yes", "--window", "w"]).execute(&mut io);
        assert!(outcome.is_ok());
        assert_eq!(io.requests[0]["args"]["window"], json!("w"));
        assert!(
            io.requests[1..]
                .iter()
                .all(|request| *request == json!({"cmd": "ask.result", "target": "ask-id"}))
        );
        assert_eq!(io.delays.len(), 11);
        assert_eq!(
            io.lines,
            [r#"{"result":"answered","id":"yes","label":"Yes","index":0}"#]
        );
    }

    #[test]
    fn a_dismissal_prints_before_its_exit() {
        for (outcome, code) in [("cancelled", 2), ("escaped", 3)] {
            let mut io = FakeIo::new(|request: &Request| {
                if request.cmd == Command::Ask(AskCmd::Open) {
                    Ok(answer(&json!({"id": "ask-id"})))
                } else {
                    Ok(answer(&json!({"ask": {"result": outcome}})))
                }
            });
            let result = open(&["Continue?", "--button", "yes=Yes"]).execute(&mut io);
            assert!(
                matches!(result, Err(Failure::Exit(exit)) if exit == ExitCode::from(code)),
                "{outcome}"
            );
            assert_eq!(io.lines, [format!(r#"{{"result":"{outcome}"}}"#)]);
        }
    }

    #[test]
    fn no_block_prints_only_the_id() {
        let mut io = FakeIo::new(|_: &Request| Ok(answer(&json!({"id": "ask-id", "pane": "right"}))));
        let outcome = open(&["Continue?", "--button", "yes=Yes", "--no-block", "--json"]).execute(&mut io);
        assert!(outcome.is_ok());
        assert_eq!(io.commands(), ["ask.open"]);
        assert_eq!(io.lines, [r#"{"id":"ask-id"}"#]);
    }

    #[test]
    fn a_one_shot_result_prints_every_outcome_and_maps_its_exit() {
        let cases = [
            (json!({"result": "pending"}), Some(1)),
            (
                json!({"result": "answered", "id": "yes", "label": "Yes", "index": 0}),
                None,
            ),
            (json!({"result": "cancelled"}), Some(2)),
            (json!({"result": "cancelled", "reason": "presentation-lost"}), Some(2)),
            (json!({"result": "escaped"}), Some(3)),
            (
                json!({"result": "answered", "id": "ok", "label": "OK", "index": 0, "text": "two\nlines"}),
                None,
            ),
            (
                json!({"result": "answered", "id": "ok", "label": "OK", "index": 0, "selected": ["395", "398"]}),
                None,
            ),
        ];
        for (ask, status) in cases {
            let mut io = FakeIo::new(|_: &Request| Ok(answer(&json!({"ask": ask}))));
            let Ok(AskCommand::Result(command)) = parse(&["result", "ask-id", "--window", "w"]) else {
                panic!("not ask result")
            };
            let result = command.execute(&mut io);
            match status {
                None => assert!(result.is_ok(), "{ask}"),
                Some(code) => assert!(
                    matches!(result, Err(Failure::Exit(exit)) if exit == ExitCode::from(code)),
                    "{ask}"
                ),
            }
            assert_eq!(
                io.requests,
                [json!({"cmd": "ask.result", "target": "ask-id", "args": {"window": "w"}})]
            );
            let printed: Value = serde_json::from_str(&io.lines[0]).unwrap();
            assert_eq!((io.lines.len(), printed), (1, ask));
        }
    }

    /// Upstream's `AskCommandsTests.inputFormNeedsNoButtonsAndMapsItsOptions`.
    #[test]
    fn an_input_form_needs_no_buttons_and_maps_its_options() {
        let argv = [
            "Name",
            "--input",
            "multiline",
            "--value",
            "draft",
            "--placeholder",
            "type here",
            "--cancel",
            "cancel",
        ];
        assert_eq!(
            open_request(&argv),
            json!({"cmd": "ask.open", "args": {
                "style": "terminal", "align": "right", "cancelButton": "cancel", "input": "multiline",
                "placeholder": "type here", "title": "Name", "value": "draft"}})
        );
    }

    /// Upstream's `AskCommandsTests.choiceFormMapsItemsSubtitlesAndChecks`.
    #[test]
    fn a_choice_form_maps_items_subtitles_and_checks() {
        let request = open_request(&[
            "Review",
            "--choice",
            "398=issue #398",
            "--choice",
            "395",
            "--choice-subtitle",
            "398=waits on you",
            "--multiple",
            "--checked",
            "395",
            "--checked",
            "398",
        ]);
        let args = &request["args"];
        assert_eq!(args.get("buttons"), None);
        assert_eq!(
            args["choices"],
            json!([{"id": "398", "label": "issue #398", "subtitle": "waits on you"}, {"id": "395", "label": "395"}])
        );
        assert_eq!(args["multiple"], json!(true));
        assert_eq!(args["checked"], json!(["395", "398"]));
    }

    /// Upstream's `AskCommandsTests.otherMapsItsPlaceholderBesideTheChoices`.
    #[test]
    fn other_maps_its_placeholder_beside_the_choices() {
        let args = &open_request(&["Review", "--choice", "a", "--other", "Something else"])["args"];
        assert_eq!(args["other"], json!("Something else"));
        assert_eq!(args["choices"], json!([{"id": "a", "label": "a"}]));
        assert_eq!(open_request(&["Review", "--choice", "a"])["args"].get("other"), None);
    }

    /// Upstream's `AskCommandsTests.answerWithOtherTextPrintsTheSelectionAndTheText`.
    #[test]
    fn an_answer_with_other_text_prints_the_selection_and_the_text() {
        let answered = json!({"result": "answered", "id": "ok", "label": "OK", "index": 0, "text": " mine ",
                              "selected": ["a"]});
        let mut io = FakeIo::new(|request: &Request| {
            if request.cmd == Command::Ask(AskCmd::Open) {
                Ok(answer(&json!({"id": "ask-id"})))
            } else {
                Ok(answer(&json!({"ask": answered})))
            }
        });
        let outcome = open(&["Review", "--choice", "a", "--multiple", "--other", "Something else"]).execute(&mut io);
        assert!(outcome.is_ok());
        assert_eq!(io.lines.len(), 1);
        assert_eq!(serde_json::from_str::<Value>(&io.lines[0]).unwrap(), answered);
    }

    /// Upstream's `AskCommandsTests.formKeepsCallerButtons`.
    #[test]
    fn a_form_keeps_the_callers_buttons() {
        let args = &open_request(&[
            "Name",
            "--input",
            "line",
            "--button",
            "save=Save",
            "--button",
            "skip=Skip",
            "--cancel",
            "skip",
        ])["args"];
        assert_eq!(
            args["buttons"],
            json!([{"id": "save", "label": "Save"}, {"id": "skip", "label": "Skip"}])
        );
        assert_eq!(args["cancelButton"], json!("skip"));
        assert_eq!(args.get("multiple"), None);
        assert_eq!(args.get("checked"), None);
    }

    #[test]
    fn a_refused_ask_follows_the_json_flag() {
        let raw = r#"{"ok": false, "error": "ask already pending", "hint": "unmodeled"}"#;
        for json in [false, true] {
            let mut io = FakeIo::new(|_: &Request| Ok(reply(raw)));
            let mut argv = vec!["Continue?", "--button", "yes=Yes"];
            if json {
                argv.push("--json");
            }
            let result = open(&argv).execute(&mut io);
            assert!(matches!(result, Err(Failure::Exit(exit)) if exit == ExitCode::FAILURE));
            let (lines, errors): (&[&str], &[&str]) = if json {
                (&[raw], &[])
            } else {
                (&[], &["error: ask already pending"])
            };
            assert_eq!(io.lines, lines, "{json}");
            assert_eq!(io.errors, errors, "{json}");
        }
    }
}
