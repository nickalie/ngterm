//! `ngtermctl agent-question` (`agtermctlKit/AgentQuestion.swift`), hidden: the hook that Claude Code runs before its
//! `AskUserQuestion` tool. It holds the call's questions for a paired phone while nobody is at a computer, and prints the
//! answer. With no output, Claude asks in its terminal, so each doubt ends with no output.

use std::io::{self, IsTerminal as _};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_core::model::{AskAlignment, AskChoiceForm, AskForm, AskStyle, MAX_ASK_CHOICES, PendingAsk};
use ngterm_core::paths::Env;
use ngterm_core::phones::{AuthorizedPhones, HostIdentity};
use ngterm_core::remote::frames::{PresentationAsk, PresentationPane};
use ngterm_proto::command::{AskCmd, SessionCmd};
use ngterm_proto::{
    Args, AskButton, AskChoice, Command, ControlAskOutcome, ControlAskResult, MAX_REQUEST_LINE_BYTES, Request,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::without_byte_order_mark;
use crate::BasicOptions;
use crate::client::{self, ClientError, Reply};
use crate::modal::poll_delay;
use crate::question::whole_input;

const MAX_QUESTIONS: usize = 4;
/// The limit of the whole exchange, the review included. The hook's own time limit is longer.
const DEADLINE: Duration = Duration::from_secs(3500);
/// The limit of each socket call, and of the payload's arrival.
const CALL_LIMIT: Duration = Duration::from_secs(5);
/// How long a stop signal waits for the open ask's cancel: one call in progress and the cancel.
const STOP_LIMIT: Duration = Duration::from_secs(11);
const NEXT: &str = "next";
const SEND: &str = "send";
const IN_CLAUDE: &str = "agent";

/// See the module docs.
#[derive(Debug, clap::Args)]
#[command(
    hide = true,
    about = "Hold Claude Code's question for a paired phone while nobody is at a computer (a PreToolUse hook, payload \
             on stdin)."
)]
pub struct AgentQuestion {
    #[command(flatten)]
    options: BasicOptions,
}

impl AgentQuestion {
    /// Never fails: Claude Code reads a hook's failure as an error of its own.
    pub fn execute(&self, env: &dyn Env) {
        if let Some(output) = self.output(env) {
            println!("{output}");
        }
    }

    fn output(&self, env: &dyn Env) -> Option<String> {
        if io::stdin().is_terminal() {
            return None;
        }
        let place = Place::current(env)?;
        // the environment of a Claude Code background job names the pane its daemon started in, which can be another one
        if env.var("CLAUDE_JOB_DIR").is_some() {
            return None;
        }
        if !AuthorizedPhones::any_paired(HostIdentity::current(env).keys_file().to_owned()) {
            return None;
        }
        let payload = whole_input(io::stdin(), MAX_REQUEST_LINE_BYTES, CALL_LIMIT)?;
        let call = Call::parse(&without_byte_order_mark(payload))?;
        let stop = Arc::new(Stop::default());
        let stopping = Arc::clone(&stop);
        crate::phone::on_interrupt(Box::new(move || {
            stopping.set();
            // the main thread cancels the open ask and ends the process before this wait is over
            std::thread::sleep(STOP_LIMIT);
        }))
        .ok()?;
        let host = LiveHost {
            socket: self.options.socket_path(env),
            started: Instant::now(),
            launcher: Launcher::current(),
            stop,
        };
        Runner::new(&call, &place, host).run()
    }
}

/// The pane whose agent asks.
struct Place {
    session: String,
    pane_id: String,
}

impl Place {
    fn current(env: &dyn Env) -> Option<Self> {
        let variable = |name| {
            env.var(name)?
                .into_string()
                .ok()
                .filter(|value: &String| !value.is_empty())
        };
        Some(Self {
            session: variable("NGTERM_SESSION_ID")?,
            pane_id: variable("NGTERM_PANE_ID")?,
        })
    }
}

/// Claude Code's `AskUserQuestion` call, as its `PreToolUse` hook gets it.
struct Call {
    questions: Vec<Question>,
    input: Map<String, Value>,
}

struct Question {
    text: String,
    header: String,
    options: Vec<Choice>,
    multiple: bool,
}

struct Choice {
    label: String,
    description: Option<String>,
}

impl Call {
    /// `None` for another tool, the call of a subagent, and a call that the asks cannot carry whole.
    fn parse(payload: &[u8]) -> Option<Self> {
        let mut payload: Value = serde_json::from_slice(payload).ok()?;
        let named = |field: &str, name: &str| payload[field].as_str() == Some(name);
        let subagent = payload["agent_id"].as_str().is_some_and(|id| !id.is_empty());
        if !named("hook_event_name", "PreToolUse") || !named("tool_name", "AskUserQuestion") || subagent {
            return None;
        }
        let Value::Object(input) = payload["tool_input"].take() else {
            return None;
        };
        let raw = input.get("questions")?.as_array()?;
        if !(1..=MAX_QUESTIONS).contains(&raw.len()) {
            return None;
        }
        let questions: Vec<Question> = raw.iter().map(Question::parse).collect::<Option<_>>()?;
        let repeated = questions
            .iter()
            .enumerate()
            .any(|(index, question)| questions[..index].iter().any(|earlier| earlier.text == question.text));
        (!repeated).then_some(Self { questions, input })
    }

    /// The hook output that answers the call.
    fn decision(&self, answers: &[String]) -> String {
        let answers: Map<String, Value> = self
            .questions
            .iter()
            .zip(answers)
            .map(|(question, answer)| (question.text.clone(), answer.clone().into()))
            .collect();
        let mut input = self.input.clone();
        input.insert("answers".to_owned(), answers.into());
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "updatedInput": input,
        }})
        .to_string()
    }
}

impl Question {
    fn parse(raw: &Value) -> Option<Self> {
        let text = raw.get("question")?.as_str()?;
        let header = raw.get("header").and_then(Value::as_str).unwrap_or_default();
        let multiple = raw.get("multiSelect").and_then(Value::as_bool).unwrap_or_default();
        let options = raw.get("options")?.as_array()?;
        if text.trim().is_empty()
            || has_controls(text, None)
            || has_controls(header, Some('\n'))
            || !(1..=MAX_ASK_CHOICES).contains(&options.len())
        {
            return None;
        }
        Some(Self {
            text: text.to_owned(),
            header: header.to_owned(),
            options: options
                .iter()
                .map(|option| Choice::parse(option, multiple))
                .collect::<Option<_>>()?,
            multiple,
        })
    }

    /// The answer that `result` gives; `None` when the question does not offer it.
    fn answer(&self, result: &ControlAskResult) -> Option<String> {
        let mut values: Vec<&str> = result
            .selected
            .iter()
            .flatten()
            .map(|id| Some(self.options.get(id.parse::<usize>().ok()?)?.label.as_str()))
            .collect::<Option<_>>()?;
        values.extend(typed(result));
        (!values.is_empty() && (self.multiple || values.len() == 1)).then(|| values.join(", "))
    }
}

/// The text of the free-form row, when it has some.
fn typed(result: &ControlAskResult) -> Option<&str> {
    result.text.as_deref().filter(|text| !text.is_empty())
}

impl Choice {
    fn parse(raw: &Value, multiple: bool) -> Option<Self> {
        if raw.get("preview").is_some_and(|preview| !preview.is_null()) {
            return None;
        }
        let label = raw.get("label")?.as_str()?;
        let description = raw.get("description").and_then(Value::as_str).unwrap_or_default();
        // the answer joins the ticked labels with ", ", which must not be a part of one
        let ambiguous = multiple && label.contains(", ");
        if label.is_empty() || ambiguous || has_controls(label, None) || has_controls(description, Some('\n')) {
            return None;
        }
        Some(Self {
            label: label.to_owned(),
            description: (!description.is_empty()).then(|| description.to_owned()),
        })
    }
}

fn has_controls(text: &str, allowed: Option<char>) -> bool {
    text.chars()
        .any(|character| character.is_ascii_control() && Some(character) != allowed)
}

/// `text` with each of its line breaks as one space.
fn one_line(text: &str) -> String {
    let breaks = ['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'];
    text.split(breaks)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the runner needs from outside.
trait Host {
    fn send(&mut self, request: &Request) -> Result<Reply, ClientError>;
    /// The time since the exchange started.
    fn elapsed(&self) -> Duration;
    /// Whether Claude still waits for this hook.
    fn wanted(&self) -> bool;
    /// Waits for `delay`, or less when a stop comes.
    fn pause(&mut self, delay: Duration);
}

struct LiveHost {
    socket: PathBuf,
    started: Instant,
    launcher: Launcher,
    stop: Arc<Stop>,
}

impl Host for LiveHost {
    fn send(&mut self, request: &Request) -> Result<Reply, ClientError> {
        client::send_within(&self.socket, request, CALL_LIMIT)
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn wanted(&self) -> bool {
        !self.stop.is_set() && self.launcher.waits()
    }

    fn pause(&mut self, delay: Duration) {
        self.stop.wait(delay);
    }
}

/// A stop that any thread can ask for.
#[derive(Default)]
struct Stop {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Stop {
    fn set(&self) {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait(&self, delay: Duration) {
        let set = self.set.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self.changed.wait_timeout_while(set, delay, |set| !*set);
    }
}

/// The process that started the hook. The POSIX adapter `exec`s this command, so a new parent means that Claude is gone.
#[cfg(unix)]
struct Launcher(Option<u32>);

#[cfg(unix)]
impl Launcher {
    fn current() -> Self {
        Self(super::mail::parent_pid())
    }

    fn waits(&self) -> bool {
        super::mail::parent_pid() == self.0
    }
}

/// The PowerShell adapter and the process that started it, since Windows gives an orphan no new parent.
#[cfg(windows)]
struct Launcher(Vec<u32>);

#[cfg(windows)]
impl Launcher {
    fn current() -> Self {
        let adapter = super::process::parent_of(std::process::id());
        let agent = adapter.and_then(super::process::parent_of);
        Self(
            [adapter, agent]
                .into_iter()
                .flatten()
                .filter(|pid| super::mail::process_alive(*pid))
                .collect(),
        )
    }

    fn waits(&self) -> bool {
        self.0.iter().all(|pid| super::mail::process_alive(*pid))
    }
}

/// Asks a call's questions one at a time, then shows the answers for a review when there are several.
struct Runner<'a, H> {
    call: &'a Call,
    place: &'a Place,
    host: H,
    /// The host's token for this call, which keeps its next question on the phone.
    token: Option<String>,
}

impl<'a, H: Host> Runner<'a, H> {
    fn new(call: &'a Call, place: &'a Place, host: H) -> Self {
        Self {
            call,
            place,
            host,
            token: None,
        }
    }

    /// The hook output; `None` when Claude must ask by itself.
    fn run(&mut self) -> Option<String> {
        let steps: Vec<Args> = (0..self.call.questions.len())
            .map(|index| self.question(index))
            .collect();
        // the host checks each ask again, but a refusal of a later one would lose the answers before it
        if !steps.iter().all(fits) {
            return None;
        }
        let answers: Vec<String> = steps
            .iter()
            .zip(&self.call.questions)
            .map(|(step, question)| self.answer(step, question))
            .collect::<Option<_>>()?;
        if answers.len() > 1 {
            let review = self.review(&answers);
            self.ask(&review)?;
        }
        Some(self.call.decision(&answers))
    }

    fn question(&self, index: usize) -> Args {
        let question = &self.call.questions[index];
        let (message, button) = match self.call.questions.len() {
            1 => ("Claude Code".to_owned(), button(SEND, "Send")),
            count => (format!("Claude Code · {} of {count}", index + 1), button(NEXT, "Next")),
        };
        let choices = question
            .options
            .iter()
            .enumerate()
            .map(|(id, option)| AskChoice {
                id: id.to_string(),
                label: option.label.clone(),
                subtitle: option.description.clone(),
            })
            .collect();
        Args {
            choices: Some(choices),
            multiple: question.multiple.then_some(true),
            other: Some("Other".to_owned()),
            ..self.arguments(question.text.clone(), message, button)
        }
    }

    fn review(&self, answers: &[String]) -> Args {
        let lines: Vec<String> = self
            .call
            .questions
            .iter()
            .zip(answers)
            .map(|(question, answer)| {
                let name = if question.header.is_empty() {
                    &question.text
                } else {
                    &question.header
                };
                format!("{}: {}", one_line(name), one_line(answer))
            })
            .collect();
        let title = match answers.len() {
            2 => "Send both answers?".to_owned(),
            count => format!("Send all {count} answers?"),
        };
        self.arguments(title, lines.join("\n"), button(SEND, "Send"))
    }

    fn arguments(&self, title: String, message: String, confirm: AskButton) -> Args {
        Args {
            title: Some(title),
            message: Some(message),
            default_button: Some(confirm.id.clone()),
            buttons: Some(vec![button(IN_CLAUDE, "In Claude"), confirm]),
            cancel_button: Some(IN_CLAUDE.to_owned()),
            pane_id: Some(self.place.pane_id.clone()),
            ..Args::default()
        }
    }

    /// Asks `step`, and asks again with the reason when a checkbox question comes back empty: Claude reads an empty answer
    /// as no answer.
    fn answer(&mut self, step: &Args, question: &Question) -> Option<String> {
        let mut result = self.ask(step)?;
        while question.multiple && result.selected.iter().flatten().next().is_none() && typed(&result).is_none() {
            let message = step.message.as_deref().unwrap_or_default();
            result = self.ask(&Args {
                message: Some(format!("{message}\nPick at least one, or choose In Claude.")),
                ..step.clone()
            })?;
        }
        question.answer(&result)
    }

    fn remaining(&self) -> Option<Duration> {
        DEADLINE
            .checked_sub(self.host.elapsed())
            .filter(|left| !left.is_zero() && self.host.wanted())
    }

    /// The answer to one ask. Each other end cancels the ask, so no phone answers a question that Claude asks itself.
    fn ask(&mut self, step: &Args) -> Option<ControlAskResult> {
        let opened = self.send(
            Command::Ask(AskCmd::Agent),
            &self.place.session.clone(),
            Some(Args {
                timeout: Some(self.remaining()?.as_secs_f64()),
                token: self.token.clone(),
                ..step.clone()
            }),
        )?;
        let id = opened["id"].as_str()?.to_owned();
        let answer = self.held(&opened).and_then(|()| self.wait_for_answer(&id));
        if answer.is_none() {
            self.send(Command::Ask(AskCmd::Cancel), &id, None);
        }
        answer
    }

    /// Keeps the token of an ask that opened, and marks the session blocked at the first: no status hook runs while this
    /// one waits.
    fn held(&mut self, opened: &Value) -> Option<()> {
        let token = opened["token"].as_str()?.to_owned();
        if self.token.replace(token).is_none() {
            let blocked = Args {
                pane_id: Some(self.place.pane_id.clone()),
                status: Some("blocked".to_owned()),
                ..Args::default()
            };
            self.send(
                Command::Session(SessionCmd::Status),
                &self.place.session.clone(),
                Some(blocked),
            );
        }
        Some(())
    }

    fn wait_for_answer(&mut self, id: &str) -> Option<ControlAskResult> {
        for poll in 1.. {
            self.remaining()?;
            let mut polled = self.send(Command::Ask(AskCmd::Result), id, None)?;
            let result: ControlAskResult = serde_json::from_value(polled["ask"].take()).ok()?;
            match result.result {
                ControlAskOutcome::Answered => return Some(result),
                ControlAskOutcome::Pending => {
                    let delay = poll_delay(poll).min(self.remaining()?);
                    self.host.pause(delay);
                }
                _ => return None,
            }
        }
        None
    }

    /// The result of a request that succeeds.
    fn send(&mut self, cmd: Command, target: &str, args: Option<Args>) -> Option<Value> {
        let request = Request {
            cmd,
            target: Some(target.to_owned()),
            args,
        };
        let response = self.host.send(&request).ok()?.response;
        response.ok.then(|| response.result.unwrap_or_default())
    }
}

fn button(id: &str, label: &str) -> AskButton {
    AskButton {
        id: id.to_owned(),
        label: label.to_owned(),
        hotkey: None,
    }
}

/// Whether the ask reaches a phone whole.
fn fits(args: &Args) -> bool {
    let list = AskChoiceForm {
        multiple: args.multiple == Some(true),
        other: args.other.clone(),
        ..AskChoiceForm::new(args.choices.clone().unwrap_or_default())
    };
    let ask = PendingAsk {
        id: Uuid::new_v4().to_string(),
        title: args.title.clone().unwrap_or_default(),
        message: args.message.clone(),
        buttons: args.buttons.clone().unwrap_or_default(),
        default_id: args.default_button.clone(),
        destructive_id: None,
        style: AskStyle::default(),
        align: AskAlignment::default(),
        width: None,
        anchor: None,
        form: Some(AskForm::Choices(list)),
        cancel_id: args.cancel_button.clone(),
    };
    PresentationAsk::new(&ask, Some(PresentationPane::Identity(Uuid::new_v4())), i64::MAX).fits_frames()
}

#[cfg(test)]
#[path = "question_tests.rs"]
mod tests;
