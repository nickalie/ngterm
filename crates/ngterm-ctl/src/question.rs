//! `ngtermctl question` (`agtermctlKit/QuestionCommands.swift` `Question`): what the phone runs over ssh for an agent
//! question held for its list. The answer comes on standard input, never on the command line.

use std::io::{self, IsTerminal, Read};
use std::sync::mpsc;
use std::time::Duration;

use ngterm_core::paths::Env;
use ngterm_core::remote::frames::{MAX_FRAME_BYTES, PresentationAskAnswer};
use ngterm_proto::command::QuestionCmd;
use ngterm_proto::{Args, Command, Request};

use crate::{BasicOptions, Failure, RequestCommand};

const NEEDS_STDIN: &str = "question answer reads its answer on standard input";
const INCOMPLETE: &str = "the answer did not arrive whole on standard input";
const NOT_AN_ANSWER: &str = "the answer must be a JSON presentation answer naming a button";

/// How long the answer may take to arrive.
const INPUT_TIMEOUT: Duration = Duration::from_secs(15);

/// `ngtermctl question <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Answer an agent question held for the phone list, or mark a pane open on a phone.",
    hide = true,
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Question {
    #[command(subcommand)]
    command: QuestionCommand,
}

/// The subcommands, in upstream's `Question.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum QuestionCommand {
    Answer(Answer),
    Presence(Presence),
}

impl Question {
    /// The subcommand this invocation runs.
    fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            QuestionCommand::Answer(command) => command,
            QuestionCommand::Presence(command) => command,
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

/// `ngtermctl question answer --pane-id P`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Answer a held question with a presentation answer read as JSON on standard input; refused once it ended."
)]
pub struct Answer {
    #[arg(long = "pane-id", help = "The pane the question was held for.")]
    pane_id: String,

    #[command(flatten)]
    options: BasicOptions,
}

impl Answer {
    fn request_for_input(&self, input: &[u8]) -> Result<Request, Failure> {
        let answer: Option<PresentationAskAnswer> = serde_json::from_slice(input).ok();
        let Some((answer, button)) = answer.and_then(|mut answer| answer.button.take().map(|button| (answer, button)))
        else {
            return Err(Failure::Usage(NOT_AN_ANSWER.to_owned()));
        };
        Ok(question_request(
            QuestionCmd::Answer,
            Args {
                question: Some(answer.id),
                button: Some(button),
                selected: answer.selected,
                text: answer.text,
                ..self.pane_args()
            },
        ))
    }

    fn pane_args(&self) -> Args {
        Args {
            pane_id: Some(self.pane_id.clone()),
            ..Args::default()
        }
    }
}

impl RequestCommand for Answer {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        question_request(QuestionCmd::Answer, self.pane_args())
    }

    fn run_request(&self) -> Result<Request, Failure> {
        if io::stdin().is_terminal() {
            return Err(Failure::Usage(NEEDS_STDIN.to_owned()));
        }
        self.request_for_input(&whole_input(io::stdin(), INPUT_TIMEOUT)?)
    }
}

/// `input` up to its end; refused past one frame, or when it has not ended after `timeout`.
fn whole_input(input: impl Read + Send + 'static, timeout: Duration) -> Result<Vec<u8>, Failure> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = input.take(MAX_FRAME_BYTES as u64 + 1).read_to_end(&mut bytes);
        // the receiver is gone once the deadline passed
        let _ = sender.send(read.ok().map(|_| bytes));
    });
    receiver
        .recv_timeout(timeout)
        .ok()
        .flatten()
        .filter(|bytes| bytes.len() <= MAX_FRAME_BYTES)
        .ok_or_else(|| Failure::Usage(INCOMPLETE.to_owned()))
}

/// `ngtermctl question presence --pane-id P --viewer TOKEN [--close]`.
#[derive(Debug, clap::Args)]
#[command(about = "Mark a pane open on a phone, handing its held question back, or clear the mark with --close.")]
pub struct Presence {
    #[arg(long = "pane-id", help = "The pane the phone shows.")]
    pane_id: String,

    #[arg(long, help = "A token fresh for each time the phone opens the pane.")]
    viewer: String,

    #[arg(long, help = "Clear this viewer's mark.")]
    close: bool,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Presence {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        question_request(
            QuestionCmd::Presence,
            Args {
                pane_id: Some(self.pane_id.clone()),
                viewer: Some(self.viewer.clone()),
                close: self.close.then_some(true),
                ..Args::default()
            },
        )
    }
}

fn question_request(cmd: QuestionCmd, args: Args) -> Request {
    Request {
        args: Some(args),
        ..Request::new(Command::Question(cmd))
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use super::*;
    use crate::Ngtermctl;

    fn parsed(argv: &[&str]) -> Option<Question> {
        let command_line = ["ngtermctl", "question"].iter().chain(argv).copied();
        match Ngtermctl::try_parse_from(command_line).ok()?.command {
            crate::Command::Question(group) => Some(group),
            other => panic!("{other:?}"),
        }
    }

    fn answer(input: &str) -> Result<Value, Failure> {
        let Some(QuestionCommand::Answer(command)) = parsed(&["answer", "--pane-id", "p1"]).map(|group| group.command)
        else {
            panic!("not an answer")
        };
        command
            .request_for_input(input.as_bytes())
            .map(|request| serde_json::to_value(request).unwrap())
    }

    /// Upstream's `answerReadsTheQuestionButtonAndPicksFromItsInput` and `anAbsentSelectionStaysAbsentAndAnEmptyOnePicksNone`.
    #[test]
    fn an_answer_carries_the_question_button_picks_and_text_of_its_input() {
        for (input, args) in [
            (
                r#"{"id":"q1","owner":0,"button":"send","selected":["0","2"],"text":"it's \"mine\""}"#,
                json!({"paneID": "p1", "question": "q1", "button": "send", "selected": ["0", "2"],
                       "text": "it's \"mine\""}),
            ),
            (
                r#"{"id":"q1","owner":0,"button":"send"}"#,
                json!({"paneID": "p1", "question": "q1", "button": "send"}),
            ),
            (
                r#"{"id":"q1","owner":0,"button":"send","selected":[],"text":"other"}"#,
                json!({"paneID": "p1", "question": "q1", "button": "send", "selected": [], "text": "other"}),
            ),
        ] {
            assert_eq!(answer(input).unwrap(), json!({"cmd": "question.answer", "args": args}));
        }
    }

    #[test]
    fn an_input_that_is_no_answer_with_a_button_is_a_usage_error() {
        for input in ["", "yes", r#"{"id":"q1","owner":0}"#, r#"{"button":"send"}"#] {
            assert!(
                matches!(answer(input), Err(Failure::Usage(message)) if message == NOT_AN_ANSWER),
                "{input}"
            );
        }
    }

    /// Upstream's `theAnswerNeverRidesTheCommandLine`.
    #[test]
    fn the_answer_never_rides_the_command_line() {
        assert!(parsed(&["answer", "--pane-id", "p1", "--question", "q1", "--button", "send"]).is_none());
        assert!(parsed(&["answer"]).is_none());
    }

    #[test]
    fn an_input_is_taken_whole_or_refused() {
        let incomplete =
            |read: Result<Vec<u8>, Failure>| matches!(read, Err(Failure::Usage(text)) if text == INCOMPLETE);
        let full = vec![b'a'; MAX_FRAME_BYTES];
        let mut over = full.clone();
        over.push(b'a');
        assert_eq!(whole_input(io::Cursor::new(full.clone()), INPUT_TIMEOUT).unwrap(), full);
        assert!(incomplete(whole_input(io::Cursor::new(over), INPUT_TIMEOUT)));

        let (open, _writer) = io::pipe().unwrap();
        assert!(incomplete(whole_input(open, Duration::from_millis(20))));
    }

    #[test]
    fn presence_sends_the_pane_and_viewer_and_close_only_when_given() {
        let request = |argv: &[&str]| serde_json::to_value(parsed(argv).unwrap().command().make_request()).unwrap();
        assert_eq!(
            request(&["presence", "--pane-id", "p1", "--viewer", "v"]),
            json!({"cmd": "question.presence", "args": {"paneID": "p1", "viewer": "v"}})
        );
        assert_eq!(
            request(&["presence", "--pane-id", "p1", "--viewer", "v", "--close"]),
            json!({"cmd": "question.presence", "args": {"paneID": "p1", "viewer": "v", "close": true}})
        );
        assert!(parsed(&["presence", "--pane-id", "p1"]).is_none());
    }
}
