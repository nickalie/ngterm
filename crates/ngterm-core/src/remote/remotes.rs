//! `remotes.conf`, the hosts offered for `live tree`/attach (upstream's `Remotes.swift`): one `destination [label...]`
//! per line. Only a whole-line `#` is a comment; the rest of a line after the destination is its label verbatim. A bad
//! line is diagnosed and skipped, and later lines still parse.
//!
//! ngterm adds one setting, which upstream's file has not: `connect-timeout = SECONDS` for every machine and
//! `connect-timeout DESTINATION = SECONDS` for one ([`super::connect_timeout`]). A line that starts with the word
//! `connect-timeout` is that setting, with or without blanks around `=`; every other line is a remote.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use super::connect_timeout::{self, ConnectTimeouts};
use super::this_machine::SelfCheck;
use super::tree::is_host;
use crate::hooks::read_config_text;
use crate::keymap::KeymapDiagnostic;

/// One line of `remotes.conf`. The destination is its identity; the label equals it when the line gives none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub destination: String,
    pub label: String,
    pub line: usize,
}

/// The parsed `remotes.conf`, entries in file order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Remotes {
    pub entries: Vec<RemoteEntry>,
    pub connect_timeouts: ConnectTimeouts,
}

/// Foundation's `.whitespaces`: horizontal blanks only, never a line break.
fn is_blank(ch: char) -> bool {
    ch.is_whitespace()
        && !matches!(
            ch,
            '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
}

/// Parses `remotes.conf` (upstream's `parseRemotesConf`).
#[must_use]
pub fn parse_remotes_conf(text: &str) -> (Remotes, Vec<KeymapDiagnostic>) {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut diagnostics = Vec::new();
    let mut settings = Settings::default();
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for (index, raw) in normalized.split('\n').enumerate() {
        let line_number = index + 1;
        let line = raw.trim_matches(is_blank);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(setting) = setting_of(line) {
            if let Err(message) = setting.and_then(|setting| settings.apply(setting)) {
                diagnostics.push(KeymapDiagnostic::new(line_number, message));
            }
            continue;
        }
        let destination: String = line.chars().take_while(|ch| !ch.is_whitespace()).collect();
        let rest = line[destination.len()..].trim_matches(is_blank);
        if !is_host(&destination) {
            diagnostics.push(KeymapDiagnostic::new(
                line_number,
                "invalid destination; remote skipped",
            ));
            continue;
        }
        if rest
            .chars()
            .any(|ch| (u32::from(ch) < 0x20 && ch != '\t') || u32::from(ch) == 0x7f)
        {
            diagnostics.push(KeymapDiagnostic::new(
                line_number,
                format!("label for '{destination}' has control characters; remote skipped"),
            ));
            continue;
        }
        if !seen.insert(destination.clone()) {
            diagnostics.push(KeymapDiagnostic::new(
                line_number,
                format!("remote '{destination}' is already defined; remote skipped"),
            ));
            continue;
        }
        let label = if rest.is_empty() {
            destination.clone()
        } else {
            rest.to_owned()
        };
        entries.push(RemoteEntry {
            destination,
            label,
            line: line_number,
        });
    }
    let remotes = Remotes {
        entries,
        connect_timeouts: settings.connect_timeouts,
    };
    (remotes, diagnostics)
}

/// One setting line: `connect-timeout = SECONDS`, or `connect-timeout DESTINATION = SECONDS`.
#[derive(Clone, Copy)]
struct Setting<'a> {
    destination: Option<&'a str>,
    value: &'a str,
}

/// The setting `line` holds when it starts with the word [`connect_timeout::SETTING`], blanks around `=` optional;
/// anything else is a remote, as in upstream's file.
fn setting_of(line: &str) -> Option<Result<Setting<'_>, String>> {
    let rest = line.strip_prefix(connect_timeout::SETTING)?;
    if !(rest.is_empty() || rest.starts_with('=') || rest.starts_with(is_blank)) {
        return None;
    }
    let Some((destination, value)) = rest.split_once('=') else {
        return Some(Err(format!(
            "{} needs '= SECONDS'; line skipped",
            connect_timeout::SETTING
        )));
    };
    let destination = destination.trim_matches(is_blank);
    Some(Ok(Setting {
        destination: (!destination.is_empty()).then_some(destination),
        value: value.trim_matches(is_blank),
    }))
}

/// The settings read so far; the first line that sets a value wins, as the first line of a destination does.
#[derive(Default)]
struct Settings {
    connect_timeouts: ConnectTimeouts,
    default_set: bool,
}

impl Settings {
    fn apply(&mut self, setting: Setting<'_>) -> Result<(), String> {
        let name = connect_timeout::SETTING;
        match setting.destination {
            None if self.default_set => Err(format!("{name} is already set; line skipped")),
            None => {
                let seconds = connect_timeout::parse_seconds(setting.value)?;
                self.connect_timeouts.set_default(seconds);
                self.default_set = true;
                Ok(())
            }
            Some(destination) if !is_host(destination) => Err(format!("invalid destination for {name}; line skipped")),
            Some(destination) if self.connect_timeouts.has_own(destination) => {
                Err(format!("{name} for '{destination}' is already set; line skipped"))
            }
            Some(destination) => {
                let seconds = connect_timeout::parse_seconds(setting.value)?;
                self.connect_timeouts.set_for(destination, seconds);
                Ok(())
            }
        }
    }
}

/// Reads `remotes.conf` at `path` (upstream's `RemotesFile.load`). A missing file is an empty list.
///
/// # Errors
///
/// The file exists and cannot be read, which is never mistaken for "no remotes".
pub fn load_remotes(path: &Path) -> io::Result<(Remotes, Vec<KeymapDiagnostic>)> {
    match read_config_text(path) {
        Ok(text) => Ok(parse_remotes_conf(&text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((Remotes::default(), Vec::new())),
        Err(error) => Err(error),
    }
}

/// The commented starter `remotes.conf` (upstream's `ConfigPaths.starterRemotesConf`), with this build's own setting.
/// Every line is a comment, so the remote menu items stay disabled until a host is added.
#[must_use]
pub fn starter_remotes_conf() -> &'static str {
    "\
# ngterm remotes — the hosts File ▸ Attach Remote…, Attach Remote Attention…, New Remote Session…
# and Open Remote Window… offer. Those items stay disabled until this file lists one. A host is
# another computer running ngterm or agterm, or a server with ngterm-headless
# (`ngtermctl server install HOST` installs it on a Linux host).
#
#   destination [label]
#
# The destination is what ssh takes: a host, user@host, or a Host alias from ~/.ssh/config. ngterm
# connects without a terminal, so `ssh -o BatchMode=yes <destination> true` must succeed with no
# prompt. The rest of the line is the label the picker shows, the destination when omitted.
# Blank lines and lines starting with `#` are ignored. Saving the file updates the menu; there is
# nothing to reload.
#
# ngterm gives ssh 10 seconds to connect. Change it for every host, or for one:
#
#   connect-timeout = 20
#   connect-timeout studio.local = 30
#
# Examples:
#
#   studio.local          Studio
#   me@mini.lan           Mac mini
#   dev.example.com       Dev server
"
}

/// Writes [`starter_remotes_conf`] (and its directory) to `path` when nothing is there (upstream's
/// `ensureStarterRemotes`). Only Edit Remotes calls it. A link whose target is missing counts as present. A failure
/// is logged and otherwise ignored.
pub fn ensure_starter_remotes(path: &Path) {
    let missing = std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
    if !missing {
        return;
    }
    if let Err(error) = write_starter(path) {
        tracing::warn!(%error, path = %path.display(), "could not write the starter remotes.conf");
    }
}

/// The write of [`ensure_starter_remotes`]. It keeps an entry that another process made after the check.
fn write_starter(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    crate::keymap::write_new(path, starter_remotes_conf())
}

/// `remotes.conf` as the app follows it (upstream's `RemotesWatcher` without the file watch, which is the frontend's): the
/// entries File ▸ Attach Remote lists and how many problems the file has, both read again on every refresh. With a
/// [`SelfCheck`], new entries are published once a pass on a thread of its own told which are this machine; the last
/// ones stay until then.
#[derive(Default)]
pub struct RemotesState {
    path: PathBuf,
    entries: Vec<RemoteEntry>,
    /// The destinations of `entries` that are this machine.
    this_machine: HashSet<String>,
    /// `entries` without this machine.
    others: Vec<RemoteEntry>,
    self_check: Option<SelfCheck>,
    pass: Option<Pass>,
    connect_timeouts: ConnectTimeouts,
    issue_count: usize,
}

/// The entries of the last read while their check for this machine runs.
struct Pass {
    entries: Vec<RemoteEntry>,
    found: Receiver<HashSet<String>>,
}

impl std::fmt::Debug for RemotesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemotesState")
            .field("path", &self.path)
            .field("entries", &self.entries)
            .field("this_machine", &self.this_machine)
            .field("checking", &self.pass.is_some())
            .field("issue_count", &self.issue_count)
            .finish_non_exhaustive()
    }
}

impl RemotesState {
    /// A state reading `path`, loaded at once without a report.
    #[must_use]
    pub fn at(path: PathBuf) -> Self {
        let mut state = Self::default();
        state.watch(path);
        state
    }

    /// The file this state reads.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The entries of the last read; an unreadable file reads as none.
    #[must_use]
    pub fn entries(&self) -> &[RemoteEntry] {
        &self.entries
    }

    /// [`Self::entries`] without this machine.
    #[must_use]
    pub fn others(&self) -> &[RemoteEntry] {
        &self.others
    }

    /// Whether `entry` is this machine.
    #[must_use]
    pub fn is_this_machine(&self, entry: &RemoteEntry) -> bool {
        self.this_machine.contains(&entry.destination)
    }

    /// Checks the entries with `check` from now on.
    pub(crate) fn set_self_check(&mut self, check: SelfCheck) {
        self.self_check = Some(check);
        self.recheck();
    }

    /// Checks the entries again, as this machine's addresses change with the network.
    pub(crate) fn recheck(&mut self) {
        let entries = self
            .pass
            .take()
            .map_or_else(|| self.entries.clone(), |pass| pass.entries);
        self.classify(entries);
    }

    /// Whether the entries of the last read are published with their check done, publishing them when it just ended.
    pub(crate) fn settled(&mut self) -> bool {
        let Some(pass) = &self.pass else {
            return true;
        };
        let found = match pass.found.try_recv() {
            Ok(found) => found,
            Err(TryRecvError::Empty) => return false,
            // the check died: its entries are better shown than lost
            Err(TryRecvError::Disconnected) => HashSet::new(),
        };
        if let Some(pass) = self.pass.take() {
            self.publish(pass.entries, found);
        }
        true
    }

    /// Whether a check runs.
    pub(crate) fn checking(&self) -> bool {
        self.pass.is_some()
    }

    /// Publishes `entries` once they are checked; a later call replaces a check that still runs.
    fn classify(&mut self, entries: Vec<RemoteEntry>) {
        self.pass = None;
        let check = self.self_check.as_ref().filter(|_| !entries.is_empty());
        let Some(check) = check.map(Arc::clone) else {
            return self.publish(entries, HashSet::new());
        };
        let destinations: Vec<String> = entries.iter().map(|entry| entry.destination.clone()).collect();
        let (sender, found) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("ngterm.remotes-check".to_owned())
            .spawn(move || sender.send(check(&destinations)));
        match started {
            Ok(_) => self.pass = Some(Pass { entries, found }),
            Err(error) => {
                tracing::warn!(%error, "remotes.conf: no check for this machine");
                self.publish(entries, HashSet::new());
            }
        }
    }

    fn publish(&mut self, entries: Vec<RemoteEntry>, this_machine: HashSet<String>) {
        self.others = entries
            .iter()
            .filter(|entry| !this_machine.contains(&entry.destination))
            .cloned()
            .collect();
        self.entries = entries;
        self.this_machine = this_machine;
    }

    /// How many problems the file had at the last read: its parse diagnostics, or one when it exists and cannot be
    /// read.
    #[must_use]
    pub fn issue_count(&self) -> usize {
        self.issue_count
    }

    /// Switches to another file, as a config directory change does; never reported.
    pub fn watch(&mut self, path: PathBuf) {
        self.path = path;
        self.refresh(false);
    }

    /// Reads the file again. The issue count when `reporting` and the read turned a clean file into one with problems,
    /// once per such episode: a file that stays broken is not reported again.
    pub fn refresh(&mut self, reporting: bool) -> Option<usize> {
        let (remotes, issues) = match load_remotes(&self.path) {
            Ok((remotes, diagnostics)) => {
                for diagnostic in &diagnostics {
                    tracing::warn!(
                        path = %self.path.display(),
                        line = diagnostic.line,
                        "remotes.conf: {}",
                        diagnostic.message
                    );
                }
                (remotes, diagnostics.len())
            }
            Err(error) => {
                tracing::debug!(path = %self.path.display(), %error, "remotes.conf could not be read");
                (Remotes::default(), 1)
            }
        };
        let turned_bad = self.issue_count == 0 && issues > 0;
        if remotes.connect_timeouts != self.connect_timeouts {
            connect_timeout::install(remotes.connect_timeouts.clone());
        }
        self.connect_timeouts = remotes.connect_timeouts;
        let last_read = self.pass.as_ref().map_or(&self.entries, |pass| &pass.entries);
        if remotes.entries != *last_read {
            self.classify(remotes.entries);
        }
        self.issue_count = issues;
        (reporting && turned_bad).then_some(issues)
    }
}

/// The body of the `remotes.conf` problems banner (upstream's `notifyRemotesDiagnostics`).
#[must_use]
pub fn diagnostics_banner_body(count: usize) -> String {
    format!("{count} issue{} in remotes.conf", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(destination: &str, label: &str, line: usize) -> RemoteEntry {
        RemoteEntry {
            destination: destination.to_owned(),
            label: label.to_owned(),
            line,
        }
    }

    #[test]
    fn a_bare_destination_labels_itself_and_the_rest_is_the_label_verbatim() {
        let (remotes, diagnostics) = parse_remotes_conf("studio.local\n");
        assert!(diagnostics.is_empty());
        assert_eq!(remotes.entries, [entry("studio.local", "studio.local", 1)]);
        let (remotes, diagnostics) = parse_remotes_conf("me@192.168.1.33 \t  Mac Studio  #2 \n");
        assert!(diagnostics.is_empty());
        assert_eq!(remotes.entries, [entry("me@192.168.1.33", "Mac Studio  #2", 1)]);
    }

    /// Upstream's `starterRemotesConfIsCommentedAndParsesToNothing`.
    #[test]
    fn the_starter_is_all_comments_and_lists_no_host() {
        let starter = starter_remotes_conf();
        assert!(starter.contains("destination [label]"));
        assert!(starter.contains("ssh -o BatchMode=yes"));
        assert!(starter.lines().all(|line| line.starts_with('#')), "{starter}");
        assert_eq!(parse_remotes_conf(starter), (Remotes::default(), Vec::new()));
    }

    /// Upstream's `starterRemotesExamplesParseWhenUncommented`, with the lines of this build's setting.
    #[test]
    fn the_starters_examples_parse_when_uncommented() {
        let uncommented: String = starter_remotes_conf()
            .lines()
            .filter_map(|line| line.strip_prefix("#   "))
            .filter(|line| !line.starts_with("destination"))
            .flat_map(|line| [line, "\n"])
            .collect();
        let (remotes, diagnostics) = parse_remotes_conf(&uncommented);
        assert_eq!(diagnostics, []);
        let entries: Vec<(&str, &str)> = remotes
            .entries
            .iter()
            .map(|entry| (entry.destination.as_str(), entry.label.as_str()))
            .collect();
        assert_eq!(
            entries,
            [
                ("studio.local", "Studio"),
                ("me@mini.lan", "Mac mini"),
                ("dev.example.com", "Dev server"),
            ]
        );
        assert!(remotes.connect_timeouts.has_own("studio.local"));
    }

    /// The state after another process makes the file between the check and the write.
    #[test]
    fn the_starter_write_keeps_a_file_that_appeared_after_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        std::fs::write(&path, "studio.local Studio\n").unwrap();
        write_starter(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "studio.local Studio\n");
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temporary file stays"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_starter_write_keeps_a_dangling_link_that_appeared_after_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let (path, target) = (dir.path().join("remotes.conf"), dir.path().join("dotfiles.conf"));
        std::os::unix::fs::symlink(&target, &path).unwrap();
        write_starter(&path).unwrap();
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        assert!(!target.exists());
    }

    #[test]
    fn blank_and_whole_line_comments_are_ignored_and_crlf_is_normalized() {
        let text = "# header\r\n\r\n   # indented comment\r\nstudio.local\r\n\r\nmini office mini\r\n";
        let (remotes, diagnostics) = parse_remotes_conf(text);
        assert!(diagnostics.is_empty());
        assert_eq!(
            remotes.entries,
            [
                entry("studio.local", "studio.local", 4),
                entry("mini", "office mini", 6)
            ]
        );
        assert_eq!(parse_remotes_conf(""), (Remotes::default(), Vec::new()));
    }

    #[test]
    fn a_destination_ssh_would_misread_is_skipped_with_its_line() {
        for line in ["-oProxyCommand=evil host", "bad\u{1b}[31mhost", "ho\u{7f}st label"] {
            let (remotes, diagnostics) = parse_remotes_conf(&format!("good\n{line}\nalso-good\n"));
            assert_eq!(
                remotes
                    .entries
                    .iter()
                    .map(|entry| entry.destination.as_str())
                    .collect::<Vec<_>>(),
                ["good", "also-good"]
            );
            assert_eq!(
                diagnostics,
                [KeymapDiagnostic::new(2, "invalid destination; remote skipped")]
            );
        }
    }

    #[test]
    fn a_label_with_control_characters_is_skipped_and_tabs_kept() {
        let (remotes, diagnostics) = parse_remotes_conf("studio \u{1b}[31mred\nmini\ttabbed\tlabel\n");
        assert_eq!(remotes.entries, [entry("mini", "tabbed\tlabel", 2)]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].line, 1);
        assert!(diagnostics[0].message.contains("control characters"));
    }

    #[test]
    fn a_repeated_destination_keeps_the_first_and_labels_may_repeat() {
        let (remotes, diagnostics) = parse_remotes_conf("studio first\nmini first\nstudio second");
        assert_eq!(
            remotes.entries,
            [entry("studio", "first", 1), entry("mini", "first", 2)]
        );
        assert_eq!(
            diagnostics,
            [KeymapDiagnostic::new(
                3,
                "remote 'studio' is already defined; remote skipped"
            )]
        );
    }

    #[test]
    fn loading_reads_a_file_and_takes_a_missing_one_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        assert_eq!(load_remotes(&path).unwrap().0, Remotes::default());
        std::fs::write(&path, "studio\n").unwrap();
        assert_eq!(load_remotes(&path).unwrap().0.entries, [entry("studio", "studio", 1)]);
        let unreadable = dir.path().join("dir.conf");
        std::fs::create_dir(&unreadable).unwrap();
        assert!(load_remotes(&unreadable).is_err());
    }

    fn destinations(state: &RemotesState) -> Vec<&str> {
        state.entries().iter().map(|entry| entry.destination.as_str()).collect()
    }

    /// Writes `text` to `path` as an editor saving by replacement does: a sibling renamed over it.
    fn replace(path: &Path, text: &str) {
        let staged = path.with_extension("tmp");
        std::fs::write(&staged, text).unwrap();
        std::fs::rename(&staged, path).unwrap();
    }

    #[test]
    fn a_broken_file_at_start_is_counted_but_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        std::fs::write(&path, "studio\n-bad\n").unwrap();
        let mut state = RemotesState::at(path);
        assert_eq!(destinations(&state), ["studio"]);
        assert_eq!(state.issue_count(), 1);
        assert_eq!(state.refresh(true), None, "the file was already broken");
    }

    #[test]
    fn one_report_per_clean_to_broken_episode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        std::fs::write(&path, "studio\n").unwrap();
        let mut state = RemotesState::at(path.clone());
        assert_eq!(state.issue_count(), 0);
        let edit = |state: &mut RemotesState, text: &str, issues: usize| {
            replace(&path, text);
            let report = state.refresh(true);
            assert_eq!(state.issue_count(), issues, "{text:?}");
            report
        };
        let mut reported = Vec::new();
        reported.extend(edit(&mut state, "studio\n-bad\n", 1));
        reported.extend(edit(&mut state, "studio\n-bad\n-worse\nstudio dup\n", 3));
        reported.extend(edit(&mut state, "studio\n-bad\n", 1));
        assert_eq!(reported, [1], "a file that stays broken is not reported again");
        reported.extend(edit(&mut state, "studio\n", 0));
        reported.extend(edit(&mut state, "-bad\n-worse\n", 2));
        assert_eq!(reported, [1, 2]);
    }

    #[test]
    fn a_quiet_refresh_reports_nothing_but_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        let mut state = RemotesState::at(path.clone());
        std::fs::write(&path, "-bad\n").unwrap();
        assert_eq!(state.refresh(false), None);
        assert_eq!(state.issue_count(), 1);
        assert_eq!(state.refresh(true), None, "the quiet read already counted the episode");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_one_issue_and_no_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        std::fs::write(&path, "studio\n").unwrap();
        let mut state = RemotesState::at(path.clone());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(state.refresh(true), Some(1));
        assert!(state.entries().is_empty());
        assert_eq!(state.issue_count(), 1);
    }

    #[test]
    fn the_entries_follow_every_kind_of_edit_after_a_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        let mut state = RemotesState::at(path.clone());
        assert!(state.entries().is_empty(), "no file lists nothing");
        std::fs::write(&path, "studio Mac Studio\n-bad\n").unwrap();
        state.refresh(true);
        assert_eq!(destinations(&state), ["studio"], "a created file");
        assert_eq!(state.entries()[0].label, "Mac Studio");
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut file, b"mini\n").unwrap();
        drop(file);
        state.refresh(true);
        assert_eq!(destinations(&state), ["studio", "mini"], "an in-place append");
        replace(&path, "mini\n");
        state.refresh(true);
        assert_eq!(destinations(&state), ["mini"], "an atomic replace");
        std::fs::remove_file(&path).unwrap();
        state.refresh(true);
        assert!(state.entries().is_empty(), "a deleted file");
        assert_eq!(state.issue_count(), 0, "a missing file is no problem");
    }

    #[test]
    fn watching_another_file_reads_it_and_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a.conf");
        let second = dir.path().join("b.conf");
        std::fs::write(&first, "studio\n").unwrap();
        std::fs::write(&second, "mini\n-bad\n").unwrap();
        let mut state = RemotesState::at(first);
        state.watch(second.clone());
        assert_eq!(state.path(), second);
        assert_eq!(destinations(&state), ["mini"]);
        assert_eq!(state.issue_count(), 1);
        assert_eq!(state.refresh(true), None);
    }

    #[test]
    fn the_connect_timeout_settings_are_read_and_are_no_remotes() {
        let text = "connect-timeout = 25\nstudio Mac Studio\nconnect-timeout   agterm:studio=40\nmini\n";
        let (remotes, diagnostics) = parse_remotes_conf(text);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            remotes.entries,
            [entry("studio", "Mac Studio", 2), entry("mini", "mini", 4)]
        );
        assert_eq!(remotes.connect_timeouts.seconds_for("studio"), 40);
        assert_eq!(remotes.connect_timeouts.seconds_for("mini"), 25);
        let (remotes, _) = parse_remotes_conf("studio\n");
        assert_eq!(
            remotes.connect_timeouts.seconds_for("studio"),
            10,
            "a file without the setting"
        );
    }

    #[test]
    fn every_spelling_of_the_setting_is_a_setting() {
        for text in [
            "connect-timeout=25\nconnect-timeout studio=40\n",
            "connect-timeout= 25\nconnect-timeout studio= 40\n",
            "connect-timeout =25\nconnect-timeout studio =40\n",
            "connect-timeout\t=\t25\nconnect-timeout\tstudio\t=\t40\n",
        ] {
            let (remotes, diagnostics) = parse_remotes_conf(text);
            assert!(diagnostics.is_empty(), "{text:?}: {diagnostics:?}");
            assert!(remotes.entries.is_empty(), "{text:?}: {:?}", remotes.entries);
            assert_eq!(remotes.connect_timeouts.seconds_for("mini"), 25, "{text:?}");
            assert_eq!(remotes.connect_timeouts.seconds_for("studio"), 40, "{text:?}");
        }
    }

    #[test]
    fn a_label_that_starts_with_an_equals_sign_stays_a_remote() {
        let (remotes, diagnostics) = parse_remotes_conf("studio = Build box\nconnect-timeouts = 5\n");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            remotes.entries,
            [entry("studio", "= Build box", 1), entry("connect-timeouts", "= 5", 2)]
        );
        assert_eq!(remotes.connect_timeouts, ConnectTimeouts::default());
    }

    #[test]
    fn a_bad_setting_is_diagnosed_and_skipped() {
        let text = "connect-timeout = 0\nconnect-timeout = 15\nconnect-timeout = 20\nconnect-timeout studio = 1.5\n\
                    connect-timeout -bad = 30\nconnect-timeout mini = 30\nconnect-timeout mini = 31\nconnect-timeout\n\
                    connect-timeout 20\n";
        let (remotes, diagnostics) = parse_remotes_conf(text);
        assert!(remotes.entries.is_empty());
        let messages: Vec<(usize, &str)> = diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.line, diagnostic.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            [
                (
                    1,
                    "invalid connect-timeout '0' (whole seconds, 1 to 300); the setting is skipped"
                ),
                (3, "connect-timeout is already set; line skipped"),
                (
                    4,
                    "invalid connect-timeout '1.5' (whole seconds, 1 to 300); the setting is skipped"
                ),
                (5, "invalid destination for connect-timeout; line skipped"),
                (7, "connect-timeout for 'mini' is already set; line skipped"),
                (8, "connect-timeout needs '= SECONDS'; line skipped"),
                (9, "connect-timeout needs '= SECONDS'; line skipped"),
            ]
        );
        assert_eq!(remotes.connect_timeouts.seconds_for("studio"), 15);
        assert_eq!(remotes.connect_timeouts.seconds_for("mini"), 30);
    }

    #[test]
    fn a_read_installs_the_timeouts_every_ssh_line_takes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.conf");
        std::fs::write(&path, "connect-timeout = 20\nconnect-timeout studio = 45\n").unwrap();
        let mut state = RemotesState::at(path.clone());
        let option = |host: &str| super::super::tree::ssh_arguments(host, false)[5].clone();
        assert_eq!(option("studio"), "ConnectTimeout=45");
        assert_eq!(option("ngterm:mini"), "ConnectTimeout=20");
        assert_eq!(option("mini"), "ConnectTimeout=20");
        replace(&path, "connect-timeout = nope\n");
        assert_eq!(state.refresh(true), Some(1));
        assert_eq!(option("studio"), "ConnectTimeout=10");
        assert_eq!(option("mini"), "ConnectTimeout=10");
    }

    #[test]
    fn the_banner_counts_its_issues() {
        assert_eq!(diagnostics_banner_body(1), "1 issue in remotes.conf");
        assert_eq!(diagnostics_banner_body(2), "2 issues in remotes.conf");
    }
}
