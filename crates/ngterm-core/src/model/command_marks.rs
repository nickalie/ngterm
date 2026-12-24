//! What the shell integration of a pane reports about its commands (OSC 133), and what it tells about the saved command
//! (an extension beyond upstream). A shutdown ends the programs and the app in any order. If a program that the user
//! typed ends first, the quit capture finds only the shell, and the saved command was lost. The marks tell such an end
//! from one that the user caused.

use std::time::Instant;

use super::shutdown_rows::{SHUTDOWN_LIMIT, is_shutdown_code};
use super::{PaneRestore, Session, StatusPane};

/// A mark that a shell sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandMark {
    /// It draws a prompt.
    Prompt,
    /// It starts a command line.
    Started,
    /// The command line ended, with this exit code if the shell told one.
    Ended(Option<i32>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ShellState {
    /// No mark told it. After a reattach a command line can run whose start came before.
    #[default]
    Unknown,
    Running,
    Idle,
}

/// The process that drew a prompt, and its program then: an `exec` keeps the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptShell {
    pub(crate) pid: i32,
    /// [`ngterm_host::ProcessTable::program_id`].
    pub(crate) program: u64,
}

/// What the marks of a pane told when a pass listed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MarksAt {
    shell: ShellState,
    ends: u64,
}

/// The marks of a pane, as far as its saved command needs them. fish sends marks of its own beside those of the
/// integration, so a command line starts and ends more than once: only the first end counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandMarks {
    shell: ShellState,
    ends: u64,
    /// When the last command line ended, if with the exit code of a shutdown.
    stopped_at: Option<Instant>,
    /// `ends` when the saved command was read.
    ends_at_save: u64,
    /// The shell of the last prompt. `None` before the first one, as in a replay script.
    prompt_shell: Option<PromptShell>,
}

impl CommandMarks {
    fn report(&mut self, mark: CommandMark, now: Instant) {
        let code = match mark {
            CommandMark::Started => {
                self.shell = ShellState::Running;
                return;
            }
            _ if self.shell == ShellState::Idle => return,
            CommandMark::Prompt => None,
            CommandMark::Ended(code) => code,
        };
        self.shell = ShellState::Idle;
        self.ends += 1;
        self.stopped_at = code
            .and_then(|code| u32::try_from(code).ok())
            .is_some_and(is_shutdown_code)
            .then_some(now);
    }

    pub(crate) fn now(&self) -> MarksAt {
        MarksAt {
            shell: self.shell,
            ends: self.ends,
        }
    }

    /// The saved command was read at `at`.
    pub(crate) fn saved(&mut self, at: MarksAt) {
        self.ends_at_save = at.ends;
    }

    /// A read at `at` found no program. If a command line ran then, and no mark came since, the shell sends no marks.
    pub(crate) fn found_idle(&mut self, at: MarksAt) {
        if at.shell == ShellState::Running && self.now() == at {
            self.shell = ShellState::Unknown;
        }
    }

    /// A signal ended the saved command less than [`SHUTDOWN_LIMIT`] ago, and the shell ran nothing since.
    fn was_stopped(&self, now: Instant) -> bool {
        let recent = |at| now.saturating_duration_since(at) < SHUTDOWN_LIMIT;
        self.shell == ShellState::Idle && self.ends == self.ends_at_save + 1 && self.stopped_at.is_some_and(recent)
    }

    /// The shell did not report the end of the saved command.
    fn still_runs(&self) -> bool {
        self.shell == ShellState::Running && self.ends == self.ends_at_save
    }
}

impl Session {
    /// `shell` is the shell that drew the prompt of `mark`, if it could be read.
    pub(crate) fn report_command(
        &mut self,
        mark: CommandMark,
        shell: Option<PromptShell>,
        pane: StatusPane,
        now: Instant,
    ) {
        if let Some(restore) = self.pane_restore_mut(pane) {
            restore.marks.report(mark, now);
            if shell.is_some() {
                restore.marks.prompt_shell = shell;
            }
        }
    }

    pub(crate) fn prompt_shell(&self, pane: StatusPane) -> Option<PromptShell> {
        self.pane_restore(pane)?.marks.prompt_shell
    }

    /// Whether a shutdown can have ended the saved command of pane `pane`, by the exit code that its shell reported.
    pub(crate) fn command_was_stopped(&self, pane: StatusPane, now: Instant) -> bool {
        self.pane_restore(pane)
            .is_some_and(|restore| restore.foreground.is_some() && restore.marks.was_stopped(now))
    }

    /// [`Session::command_was_stopped`] at the quit. A program that is `gone` while its shell did not report the end
    /// ended together with the app.
    pub(crate) fn quit_keeps_command(&self, pane: StatusPane, gone: impl Fn() -> bool, now: Instant) -> bool {
        let ended_now = |restore: &PaneRestore| restore.foreground.is_some() && restore.marks.still_runs() && gone();
        self.command_was_stopped(pane, now) || self.pane_restore(pane).is_some_and(ended_now)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_prompt_ends_a_command_line_once() {
        let mut marks = CommandMarks::default();
        let now = Instant::now();
        marks.report(CommandMark::Started, now);
        assert!(marks.still_runs());
        marks.report(CommandMark::Prompt, now);
        marks.report(CommandMark::Prompt, now);
        assert_eq!(marks.ends, 1);
        assert!(!marks.still_runs() && !marks.was_stopped(now), "it told no code");
    }

    #[test]
    fn a_command_line_with_the_marks_of_fish_and_of_the_integration_ends_once() {
        let mut marks = CommandMarks::default();
        let now = Instant::now();
        for mark in [
            CommandMark::Started,
            CommandMark::Started,
            CommandMark::Ended(Some(143)),
            CommandMark::Ended(Some(143)),
            CommandMark::Ended(None),
            CommandMark::Prompt,
        ] {
            marks.report(mark, now);
        }
        assert_eq!(marks.ends, 1);
        assert!(marks.was_stopped(now));
    }

    #[test]
    fn the_end_of_a_command_line_that_started_before_the_first_mark_counts() {
        let mut marks = CommandMarks::default();
        let now = Instant::now();
        marks.report(CommandMark::Ended(Some(143)), now);
        assert!(marks.was_stopped(now));
    }

    #[test]
    fn only_the_exit_code_of_a_shutdown_counts_and_only_for_its_limit() {
        let now = Instant::now();
        for (code, stopped) in [
            (Some(129), true),
            (Some(137), true),
            (Some(143), true),
            (Some(0), false),
            (Some(1), false),
            (Some(130), false),
            (Some(-1), false),
            (None, false),
        ] {
            let mut marks = CommandMarks::default();
            marks.report(CommandMark::Started, now);
            marks.report(CommandMark::Ended(code), now);
            assert_eq!(marks.was_stopped(now), stopped, "{code:?}");
            let late = now + SHUTDOWN_LIMIT;
            assert_eq!(
                marks.was_stopped(late.checked_sub(Duration::from_millis(1)).unwrap()),
                stopped
            );
            assert!(!marks.was_stopped(late));
        }
    }
}
