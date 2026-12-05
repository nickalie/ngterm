//! A line for another machine's CLI that can carry the attach intent (upstream's `runRemoteControl` and the rerun in
//! `RemoteCatalogActions.send`): a viewer that attaches the pane a command creates asks the origin to hold that pane's
//! program with `--attach-pending`, so the program's startup queries reach the terminal here. A far CLI too old for the
//! option refuses it before it sends anything, so the same line then runs once without it.

use super::peer::RemotePeer;
use super::ssh::control_command_with_operands;
use super::tree::InvocationError;
use super::tree::RemoteCommandResult;

/// The option that asks the origin to hold the program of the pane this machine attaches next.
pub const ATTACH_PENDING: &str = "--attach-pending";

/// The ssh line to run, and the same line with the attach intent when the viewer attaches what it creates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginLine {
    plain: Vec<String>,
    held: Option<Vec<String>>,
}

impl OriginLine {
    /// `peer`'s CLI on `host` with `words`, then `--attach-pending` when `attaching`, then `operands` after `--`.
    ///
    /// # Errors
    ///
    /// A host ssh may not take.
    pub fn new<S: AsRef<str>, O: AsRef<str>>(
        host: &str,
        peer: RemotePeer,
        words: &[S],
        operands: &[O],
        attaching: bool,
    ) -> Result<Self, InvocationError> {
        let plain = control_command_with_operands(host, peer, words, operands)?;
        let held = attaching
            .then(|| {
                let mut held: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
                held.push(ATTACH_PENDING);
                control_command_with_operands(host, peer, &held, operands)
            })
            .transpose()?;
        Ok(Self { plain, held })
    }

    /// The line that runs first: the held one when there is one.
    #[must_use]
    pub fn first(&self) -> &[String] {
        self.held.as_deref().unwrap_or(&self.plain)
    }

    /// Runs the line through `run`, and the plain line once more when the far CLI refused the held one's arguments.
    pub fn run(&self, mut run: impl FnMut(&[String]) -> RemoteCommandResult) -> RemoteCommandResult {
        if let Some(held) = &self.held {
            let result = run(held);
            if !result.refused_arguments() {
                return result;
            }
        }
        run(&self.plain)
    }

    /// Each line wrapped by `wrap`, as a pooled run puts its own options on both.
    #[must_use]
    pub fn map(self, mut wrap: impl FnMut(Vec<String>) -> Vec<String>) -> Self {
        Self {
            plain: wrap(self.plain),
            held: self.held.map(wrap),
        }
    }
}

impl From<Vec<String>> for OriginLine {
    fn from(plain: Vec<String>) -> Self {
        Self { plain, held: None }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn result(status: i32, stdout: &str) -> RemoteCommandResult {
        RemoteCommandResult {
            status,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    fn tail(argv: &[String]) -> &str {
        argv.last().map_or("", String::as_str)
    }

    #[test]
    fn the_intent_goes_before_the_operands_and_only_when_attaching() {
        let words = ["session", "new", "--command=codex"];
        let held = OriginLine::new("box", RemotePeer::Ngterm, &words, &["-operand"], true).unwrap();
        let line = tail(held.first());
        let (option, operand) = (line.find(ATTACH_PENDING).unwrap(), line.find("-operand").unwrap());
        assert!(option < operand, "{line}");
        let plain = OriginLine::new("box", RemotePeer::Ngterm, &words, &["-operand"], false).unwrap();
        assert!(!tail(plain.first()).contains(ATTACH_PENDING), "{plain:?}");
        assert!(OriginLine::new("-oProxyCommand=x", RemotePeer::Ngterm, &words, &[] as &[&str], true).is_err());
    }

    #[test]
    fn a_far_cli_that_refuses_the_intent_gets_the_plain_line_once() {
        let line = OriginLine::new("box", RemotePeer::Ngterm, &["session", "new"], &[] as &[&str], true).unwrap();
        let sent = RefCell::new(Vec::new());
        let answered = line.run(|argv| {
            sent.borrow_mut().push(tail(argv).contains(ATTACH_PENDING));
            if tail(argv).contains(ATTACH_PENDING) {
                result(64, "")
            } else {
                result(0, "{\"ok\":true}")
            }
        });
        assert_eq!(*sent.borrow(), [true, false]);
        assert_eq!(answered.status, 0);
    }

    #[test]
    fn any_other_answer_to_the_held_line_is_the_answer() {
        let line = OriginLine::new("box", RemotePeer::Ngterm, &["session", "new"], &[] as &[&str], true).unwrap();
        for answer in [
            result(0, "{\"ok\":true}"),
            result(1, "{\"ok\":false}"),
            result(64, "{\"ok\":false}"),
            result(255, ""),
        ] {
            let mut runs = 0;
            let answered = line.run(|_| {
                runs += 1;
                answer.clone()
            });
            assert_eq!((runs, answered.status), (1, answer.status), "{answer:?}");
        }
    }

    #[test]
    fn a_plain_line_runs_once_even_when_refused() {
        let line = OriginLine::from(vec!["ssh".to_owned(), "box".to_owned()]);
        let mut runs = 0;
        let answered = line.run(|_| {
            runs += 1;
            result(64, "")
        });
        assert_eq!((runs, answered.status), (1, 64));
        let wrapped = OriginLine::new("box", RemotePeer::Ngterm, &["tree"], &[] as &[&str], true)
            .unwrap()
            .map(|mut argv| {
                argv.insert(1, "-S".to_owned());
                argv
            });
        assert_eq!(wrapped.first()[1], "-S");
        assert_eq!(wrapped.plain[1], "-S");
    }
}
