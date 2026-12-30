//! The programs sampled while the app runs, for the exit that reaches no quit capture (upstream's
//! `Session+ForegroundSample.swift`).

use std::time::Instant;

use ngterm_host::Surface;

use super::shutdown_rows::{SHUTDOWN_LIMIT, is_shutdown_code};
use super::{CommandEnd, CommandLine, Session, StatusPane};

const PANES: [StatusPane; 2] = [StatusPane::Left, StatusPane::Right];

impl Session {
    /// Whether pane `pane`'s captured command came from [`Session::record_foreground_sample`].
    #[must_use]
    pub fn has_foreground_sample(&self, pane: StatusPane) -> bool {
        self.pane_restore(pane)
            .is_some_and(|restore| restore.sampled_in.is_some())
    }

    /// Stores the program pane `pane` was seen running in `directory`, so a launch after a crash starts it again;
    /// `None` clears the slot. Whether the slot changed.
    pub fn record_foreground_sample(&mut self, argv: Option<Vec<String>>, directory: &str, pane: StatusPane) -> bool {
        let sampled_in = argv.is_some().then(|| directory.to_owned());
        let Some(restore) = self.pane_restore_mut(pane) else {
            return false;
        };
        if restore.foreground == argv && restore.sampled_in == sampled_in {
            return false;
        }
        restore.foreground = argv;
        restore.sampled_in = sampled_in;
        true
    }

    /// Keeps the command a launch armed for a pane that did not start yet in the saved slot; whether the slot changed.
    pub(crate) fn keep_pending_foreground(&mut self, pane: StatusPane) -> bool {
        let Some(restore) = self.pane_restore_mut(pane) else {
            return false;
        };
        if restore.foreground == restore.pending_foreground {
            return false;
        }
        restore.set_foreground(restore.pending_foreground.clone());
        true
    }

    /// [`Session::record_foreground_sample`] for a pane whose live session answered. While the pane did not start, the
    /// answer is also what it waits with, in the directory it ran in, so nothing brings the previous run's command back.
    pub(crate) fn record_live_foreground(
        &mut self,
        argv: Option<Vec<String>>,
        directory: &str,
        pane: StatusPane,
    ) -> bool {
        if let Some(restore) = self.pane_restore_mut(pane).filter(|restore| !restore.started) {
            restore.pending_foreground.clone_from(&argv);
            if argv.is_some() && pane == StatusPane::Right {
                self.initial_split_cwd.get_or_insert_with(|| directory.to_owned());
            }
        }
        self.record_foreground_sample(argv, directory, pane)
    }

    /// Stores the command line in which a pass found the program of pane `pane`. `listed` is the last one from the start of
    /// the pass. A live session answers later, so a line that started since then can be the one of the program.
    pub(crate) fn record_sampled_line(&mut self, listed: CommandLine, answered_later: bool, pane: StatusPane) {
        let last = self.pane_slot(pane).get().map(Surface::command_line);
        let later = last.filter(|last| answered_later && last.started != listed.started);
        if let Some(restore) = self.pane_restore_mut(pane) {
            let mut line = later.unwrap_or(listed);
            line.in_program = line.in_program.filter(|_| line.in_program != restore.left_program);
            restore.sampled_line = line;
        }
    }

    /// The command line that pane `pane`'s sample found its program in (an extension beyond upstream, with
    /// [`Session::sample_was_stopped`]). `None` if a later one started, or if that one had ended before the sample: a key
    /// binding or a shell in the program ran it, and nothing reports its end.
    pub(crate) fn sample_line(&self, pane: StatusPane) -> Option<CommandLine> {
        let line = self.pane_slot(pane).get()?.command_line();
        let sampled = &self.pane_restore(pane)?.sampled_line;
        (sampled.started == line.started && sampled.end.is_none()).then_some(line)
    }

    /// Whether a shutdown can have ended the program of pane `pane`'s sample: a signal did, less than
    /// [`SHUTDOWN_LIMIT`] before `now`.
    pub(crate) fn sample_was_stopped(&self, pane: StatusPane, now: Instant) -> bool {
        let stopped = |end: CommandEnd| {
            let code = end.code.and_then(|code| u32::try_from(code).ok());
            code.is_some_and(is_shutdown_code) && now.saturating_duration_since(end.at) < SHUTDOWN_LIMIT
        };
        self.has_foreground_sample(pane) && self.sample_line(pane).and_then(|line| line.end).is_some_and(stopped)
    }

    /// Whether the program of pane `pane`'s sample ended [`SHUTDOWN_LIMIT`] or more before `now`, so no shutdown at
    /// `now` ended it. A later command line changes that only for an end that can be a Ctrl-Z
    /// ([`CommandLine::program_end`]).
    pub(crate) fn sample_ended_before(&self, pane: StatusPane, now: Instant) -> bool {
        self.has_foreground_sample(pane)
            && self
                .sampled_program_end(pane)
                .is_some_and(|end| now.saturating_duration_since(end.at) >= SHUTDOWN_LIMIT)
    }

    /// [`CommandLine::program_end`] of the command line that pane `pane`'s sample found its program in. `None` too if that
    /// line had ended before the sample.
    fn sampled_program_end(&self, pane: StatusPane) -> Option<CommandEnd> {
        let sampled = &self.pane_restore(pane)?.sampled_line;
        let last = self.pane_slot(pane).get().map(Surface::command_line);
        let followed = last.is_none_or(|last| last.started != sampled.started);
        sampled.program_end(followed).filter(|_| sampled.end.is_none())
    }

    /// Clears the samples of the programs that ended too long before `now` for a shutdown.
    pub(crate) fn drop_ended_foreground_samples(&mut self, now: Instant) {
        for pane in PANES {
            if self.sample_ended_before(pane, now) {
                let _ = self.record_foreground_sample(None, "", pane);
            }
        }
    }

    /// The captured command a save writes for pane `pane`. A sampled one is left out once the pane moved to another
    /// directory, where the next launch would start it.
    pub(crate) fn saved_foreground(&self, pane: StatusPane) -> Option<&Vec<String>> {
        let restore = self.pane_restore(pane)?;
        let moved = restore
            .sampled_in
            .as_deref()
            .is_some_and(|directory| directory != self.cwd_for(pane));
        restore.foreground.as_ref().filter(|_| !moved)
    }

    /// Clears the samples a save left out, so the same command seen again in its directory is written again.
    pub(crate) fn drop_unsaved_foreground_samples(&mut self) {
        for pane in PANES {
            if self.has_foreground_sample(pane) && self.saved_foreground(pane).is_none() {
                let _ = self.record_foreground_sample(None, "", pane);
            }
        }
    }

    /// Clears the sampled commands of both panes; whether there was one.
    pub(crate) fn drop_foreground_samples(&mut self) -> bool {
        let mut dropped = false;
        for pane in PANES {
            dropped |= self.has_foreground_sample(pane) && self.record_foreground_sample(None, "", pane);
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionSeed;
    use crate::model::snapshot::{session_from_snapshot, session_snapshot};

    fn session() -> Session {
        Session::new(SessionSeed {
            initial_cwd: "/a".to_owned(),
            ..SessionSeed::default()
        })
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn a_sampled_command_is_not_saved_for_a_directory_it_did_not_run_in() {
        let mut session = session();
        let make = argv(&["make", "deploy"]);
        assert!(session.record_foreground_sample(Some(make.clone()), "/a", StatusPane::Left));
        assert!(!session.record_foreground_sample(Some(make.clone()), "/a", StatusPane::Left));
        assert_eq!(session_snapshot(&session).foreground_command, Some(make.clone()));

        session.set_current_cwd("/b");
        assert_eq!(session_snapshot(&session).foreground_command, None);
        session.drop_unsaved_foreground_samples();
        session.set_current_cwd("/a");
        assert!(
            session.record_foreground_sample(Some(make.clone()), "/a", StatusPane::Left),
            "the file no longer has it"
        );

        session.set_current_cwd("/b");
        session.restore.set_foreground(Some(make.clone()));
        session.drop_unsaved_foreground_samples();
        assert_eq!(session_snapshot(&session).foreground_command, Some(make));
    }

    #[test]
    fn a_split_without_a_directory_of_its_own_is_sampled_in_the_main_panes() {
        let mut session = session();
        session.split.exists = true;
        assert!(session.record_foreground_sample(Some(argv(&["top"])), "/a", StatusPane::Right));
        let saved = session_snapshot(&session);
        assert_eq!(saved.split_foreground_command, Some(argv(&["top"])));
        assert_eq!(saved.split_cwd, None);

        let mut back = session_from_snapshot(&saved, true, "/home/u");
        back.set_current_cwd("/moved");
        assert_eq!(
            back.cwd_for(StatusPane::Right),
            "/a",
            "saved without a directory, it must not follow the main pane"
        );
        assert_eq!(back.split_restore.pending_foreground, Some(argv(&["top"])));
    }

    #[test]
    fn the_scratch_has_no_sample_and_only_samples_are_dropped() {
        let mut session = session();
        assert!(!session.record_foreground_sample(Some(argv(&["top"])), "/a", StatusPane::Scratch));
        assert!(!session.keep_pending_foreground(StatusPane::Scratch));
        session.restore.set_foreground(Some(argv(&["vim"])));
        let _ = session.record_foreground_sample(Some(argv(&["top"])), "/a", StatusPane::Right);
        assert!(session.drop_foreground_samples());
        assert!(!session.drop_foreground_samples());
        assert_eq!(session.restore.foreground, Some(argv(&["vim"])));
        assert_eq!(session.split_restore.foreground, None);
    }

    #[test]
    fn a_waiting_command_stays_saved_until_its_pane_starts() {
        let mut session = session();
        session.restore.pending_foreground = Some(argv(&["vim"]));
        assert!(session.keep_pending_foreground(StatusPane::Left));
        assert!(!session.keep_pending_foreground(StatusPane::Left));
        assert_eq!(session_snapshot(&session).foreground_command, Some(argv(&["vim"])));
        assert_eq!(session.take_pending_foreground(StatusPane::Left), Some(argv(&["vim"])));
        assert_eq!(session_snapshot(&session).foreground_command, None);
    }
}
