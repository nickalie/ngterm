//! The first-run welcome, the quit confirmation and the window-close sheet's text, host-free (upstream's
//! `FirstRunWelcome.swift`, `QuitPrompt.swift` and `QuitReason.swift`): the decisions and the copy; the dialogs live in
//! the frontend.

use std::path::Path;

use crate::paths::Env;
use crate::persist::RestoreMode;

/// The welcome's sentence on the install that already puts `ngtermctl` on the `PATH` ([`FirstRunWelcome::MESSAGE`]):
/// upstream's on macOS.
#[cfg(target_os = "macos")]
macro_rules! cli_install_note {
    () => {
        "A Homebrew install already has it, so that one is only for a direct download."
    };
}

/// Linux: a distribution's package installs `ngtermctl` beside the app.
#[cfg(not(any(target_os = "macos", windows)))]
macro_rules! cli_install_note {
    () => {
        "A package install already has it, so that one is only for a direct download."
    };
}

/// Windows: the installer puts `ngtermctl` on the `PATH`.
#[cfg(windows)]
macro_rules! cli_install_note {
    () => {
        "The ngterm installer already puts it there, so that one is only for a copy run without installing."
    };
}

/// The one-time pointer at the optional extras, shown on a first launch only (upstream's `FirstRunWelcome`).
pub struct FirstRunWelcome;

impl FirstRunWelcome {
    /// Files a previous launch leaves in the state directory. The control socket is not one: it is bound before the
    /// decision is read, so its presence says nothing about earlier launches.
    pub const PRIOR_STATE_NAMES: [&str; 3] = ["settings.json", "workspaces.json", "windows"];

    pub const TITLE: &str = "Welcome to ngterm";

    /// The welcome's text. Its last line says which install already puts `ngtermctl` on the `PATH`, so the Help menu's
    /// installer is only for another one: upstream's Homebrew install on macOS, a distribution package on Linux and the
    /// Windows installer (its MSI) on Windows; upstream has no Linux or Windows wording to take.
    pub const MESSAGE: &str = concat!(
        "ngterm ships optional extras. These two install from here, and all of them from the Help \
menu at any time:

The agent skill teaches Claude Code and Codex to drive ngterm over its control socket.

The agent status hooks make an agent session report active, blocked or completed in the sidebar.

The command line tool puts ngtermctl on your PATH. ",
        cli_install_note!()
    );

    pub const SKILL_OPTION: &str = "Install the agent skill";

    pub const HOOKS_OPTION: &str = "Install the agent status hooks";

    /// The variable that shows the welcome on a UI-test launch, which otherwise suppresses it.
    pub const UI_TEST_SHOW: &str = "NGTERM_UITEST_SHOW_WELCOME";

    /// Whether `directory` holds state a previous launch left. Read it before the launch writes anything: the first
    /// launch seeds a window and saves it at once.
    #[must_use]
    pub fn has_prior_state(directory: &Path) -> bool {
        Self::PRIOR_STATE_NAMES.iter().any(|name| directory.join(name).exists())
    }

    /// Whether the welcome is due: never twice, and never to a user who ran ngterm before. `welcome_shown` covers a
    /// state directory carrying the flag, `has_prior_state` an upgrade from a build whose settings predate it.
    #[must_use]
    pub fn is_due(welcome_shown: Option<bool>, has_prior_state: bool) -> bool {
        welcome_shown != Some(true) && !has_prior_state
    }

    /// Whether a UI-test launch keeps the welcome away (upstream's `WelcomeAlert.isSuppressedForUITest`): every such
    /// launch starts on a fresh state directory and would otherwise open a dialog before its first assertion.
    #[must_use]
    pub fn is_suppressed(env: &dyn Env) -> bool {
        crate::is_ui_test_launch(env) && env.var(Self::UI_TEST_SHOW).is_none()
    }
}

/// What asked the app to quit (upstream's `QuitReason`, whose `AppleEvent` reasons have no Linux counterpart: the
/// desktop ends a session with a signal or a logout instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitReason {
    /// The user chose Quit.
    User,
    /// `SIGTERM`: a shutdown, a logout or a supervisor stopping the app.
    Signal,
    /// The last window closed.
    LastWindowClosed,
}

impl QuitReason {
    /// Whether the quit asks first (upstream's `applicationShouldTerminate`): only a user's Quit with windows open,
    /// outside a UI-test launch, while the `confirmQuit` setting (`confirm_quit`, nil = on) is not off. A system quit
    /// must not wait on a dialog, and closing the last window already chose.
    #[must_use]
    pub fn needs_confirmation(self, open_windows: usize, ui_test_launch: bool, confirm_quit: Option<bool>) -> bool {
        self == Self::User && open_windows > 0 && !ui_test_launch && confirm_quit != Some(false)
    }
}

/// The quit confirmation (upstream's `QuitPrompt` and the alert of `AppDelegate.applicationShouldTerminate`).
pub struct QuitPrompt;

impl QuitPrompt {
    pub const TITLE: &str = "Quit Ngterm?";
    /// The alert's check that turns the confirmation off once Quit is chosen.
    pub const DONT_ASK_AGAIN: &str = "Don't ask again";

    /// The informative text, naming how many windows and sessions the quit closes and where the confirmation comes
    /// back on; `mode` is the launch's active restore mode, under which `live` keeps the shells running.
    #[must_use]
    pub fn message(windows: usize, sessions: usize, mode: RestoreMode) -> String {
        let window_clause = if windows == 1 {
            "1 window".to_owned()
        } else {
            format!("{windows} windows")
        };
        let session_clause = if sessions == 1 {
            "1 session".to_owned()
        } else {
            format!("{sessions} sessions")
        };
        let closes = if mode == RestoreMode::Live {
            format!("This closes {window_clause} and {session_clause}.")
        } else {
            format!("This closes {window_clause} and {session_clause}, ending all running shells.")
        };
        format!("{closes}\n\nYou can turn this confirmation back on in Settings ▸ General.")
    }

    /// The informative line of the "Close “name”?" sheet over a window running `sessions` sessions (upstream's
    /// `QuitPrompt.windowCloseMessage`). `live` claims no ending, since a window close only detaches its sessions'
    /// clients; `mode` is the launch's active restore mode, as for [`QuitPrompt::message`].
    #[must_use]
    pub fn window_close_message(sessions: usize, mode: RestoreMode) -> String {
        let reopen = "The window can be reopened from File \u{25b8} Open Window.";
        let plural = if sessions == 1 { "" } else { "s" };
        if mode == RestoreMode::Live {
            format!("This closes {sessions} session{plural}. {reopen}")
        } else {
            format!("This ends {sessions} running session{plural}. {reopen}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::MapEnv;

    #[test]
    fn the_welcome_is_due_on_a_fresh_state_directory_only() {
        assert!(FirstRunWelcome::is_due(None, false));
        assert!(FirstRunWelcome::is_due(Some(false), false), "a false flag still shows");
        assert!(!FirstRunWelcome::is_due(Some(true), false));
        assert!(
            !FirstRunWelcome::is_due(None, true),
            "an upgrading user's settings predate the flag"
        );
    }

    #[test]
    fn an_empty_or_missing_directory_has_no_prior_state() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!FirstRunWelcome::has_prior_state(dir.path()));
        assert!(!FirstRunWelcome::has_prior_state(&dir.path().join("absent")));
    }

    #[test]
    fn any_saved_state_file_counts_as_prior_state() {
        for name in FirstRunWelcome::PRIOR_STATE_NAMES {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(name), b"").unwrap();
            assert!(FirstRunWelcome::has_prior_state(dir.path()), "{name}");
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("windows")).unwrap();
        assert!(FirstRunWelcome::has_prior_state(dir.path()));
    }

    /// The socket is bound before the decision is read, so counting it would suppress the welcome on the very launch
    /// that owes it.
    #[test]
    fn the_control_socket_is_not_prior_state() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ngterm.sock"), b"").unwrap();
        std::fs::write(dir.path().join("ngterm.sock.lock"), b"").unwrap();
        assert!(!FirstRunWelcome::has_prior_state(dir.path()));
    }

    #[test]
    fn a_ui_test_launch_suppresses_the_welcome_unless_asked() {
        assert!(!FirstRunWelcome::is_suppressed(&MapEnv::new()));
        let ui_test = MapEnv::new()
            .with("NGTERM_STATE_DIR", "/tmp/s")
            .with("NGTERM_UITEST_FORCE_SIDEBAR_VISIBLE", "1");
        assert!(FirstRunWelcome::is_suppressed(&ui_test));
        assert!(!FirstRunWelcome::is_suppressed(
            &ui_test.with(FirstRunWelcome::UI_TEST_SHOW, "1")
        ));
    }

    #[test]
    fn the_message_names_every_extra_and_offers_the_two_installable_ones() {
        assert!(FirstRunWelcome::MESSAGE.contains("agent skill"));
        assert!(FirstRunWelcome::MESSAGE.contains("agent status hooks"));
        assert!(FirstRunWelcome::MESSAGE.contains("command line tool"));
        assert!(FirstRunWelcome::SKILL_OPTION.contains("agent skill"));
        assert!(FirstRunWelcome::HOOKS_OPTION.contains("agent status hooks"));
    }

    /// Upstream's Homebrew sentence on macOS only: Linux names a package install, Windows the installer.
    #[test]
    fn the_message_names_this_platforms_install_of_the_command_line_tool() {
        let note = if cfg!(target_os = "macos") {
            "A Homebrew install already has it, so that one is only for a direct download."
        } else if cfg!(windows) {
            "The ngterm installer already puts it there, so that one is only for a copy run without installing."
        } else {
            "A package install already has it, so that one is only for a direct download."
        };
        assert!(
            FirstRunWelcome::MESSAGE.ends_with(&format!("puts ngtermctl on your PATH. {note}")),
            "{}",
            FirstRunWelcome::MESSAGE
        );
        assert_eq!(FirstRunWelcome::MESSAGE.contains("Homebrew"), cfg!(target_os = "macos"));
    }

    #[test]
    fn only_a_users_quit_with_open_windows_asks() {
        assert!(QuitReason::User.needs_confirmation(1, false, None));
        assert!(!QuitReason::User.needs_confirmation(0, false, None));
        assert!(
            !QuitReason::User.needs_confirmation(2, true, None),
            "a UI-test launch never asks"
        );
        assert!(!QuitReason::Signal.needs_confirmation(2, false, None));
        assert!(!QuitReason::LastWindowClosed.needs_confirmation(1, false, None));
    }

    #[test]
    fn the_quit_message_counts_and_names_what_it_ends() {
        assert_eq!(
            QuitPrompt::message(1, 1, RestoreMode::None),
            "This closes 1 window and 1 session, ending all running shells.\n\nYou can turn this confirmation back on in Settings ▸ General."
        );
        assert_eq!(
            QuitPrompt::message(2, 5, RestoreMode::Rerun),
            "This closes 2 windows and 5 sessions, ending all running shells.\n\nYou can turn this confirmation back on in Settings ▸ General."
        );
        assert_eq!(
            QuitPrompt::message(3, 1, RestoreMode::Live),
            "This closes 3 windows and 1 session.\n\nYou can turn this confirmation back on in Settings ▸ General."
        );
    }

    /// Upstream's `windowCloseNonLiveEndsSessions(none|rerun)`.
    #[test]
    fn the_window_close_message_ends_the_sessions_outside_live() {
        for mode in [RestoreMode::None, RestoreMode::Rerun] {
            assert_eq!(
                QuitPrompt::window_close_message(1, mode),
                "This ends 1 running session. The window can be reopened from File \u{25b8} Open Window.",
                "{mode:?}"
            );
            assert_eq!(
                QuitPrompt::window_close_message(4, mode),
                "This ends 4 running sessions. The window can be reopened from File \u{25b8} Open Window.",
                "{mode:?}"
            );
        }
    }

    /// Upstream's `windowCloseLiveDropsEndingClaim`.
    #[test]
    fn the_window_close_message_claims_no_ending_in_live() {
        assert_eq!(
            QuitPrompt::window_close_message(1, RestoreMode::Live),
            "This closes 1 session. The window can be reopened from File \u{25b8} Open Window."
        );
        assert_eq!(
            QuitPrompt::window_close_message(9, RestoreMode::Live),
            "This closes 9 sessions. The window can be reopened from File \u{25b8} Open Window."
        );
    }
}
