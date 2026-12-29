//! What a pane reports to its frontend ([`PaneEvent`]) and the [`vt::Effects`] that produce it.
//!
//! Every callback runs on the IO thread inside `vt_write`, with the pane's VT lock held. They copy what they need into
//! the event channel (unbounded: a send never blocks) and return; replies to the program go to the PTY actor's outbox,
//! never a blocking write under the lock. The one exception is the render-hold callback: it takes the capture lock
//! (VT → capture, the pane's only lock order, so it can wait only for a paint's conversion, never deadlock) and
//! captures the held frame there, as `terminal.h` asks.
//!
//! ## Clipboard reads
//!
//! libghostty-vt asks for a clipboard read synchronously and takes "no answer" for an empty clipboard (OSC 52) or
//! `EPERM` (OSC 5522), while the prompt and the system clipboard live on the frontend's main thread, which takes the
//! VT lock too. So the read is answered **before** the callback runs: the IO thread scans the stream ([`vt::Scanner`]),
//! stops right before the byte that makes Ghostty dispatch a read (BEL, or the ESC of ST), releases the VT lock, sends
//! [`PaneEvent::ClipboardRead`] and waits for [`Pane::answer_clipboard_read`](crate::Pane::answer_clipboard_read). The
//! answer is armed here, the dispatch byte is fed alone, and the callback replies from it — so Ghostty still parses,
//! validates and serializes the request and its reply. While the pane waits, its output waits in the pane's mailbox,
//! and past the mailbox's high mark is not read (the program waits on the reply anyway), while its input is still
//! written ([`crate::mailbox`]); the GTK build's full libghostty keeps streaming instead.
//!
//! Writes copy their committed representations into `DeferredClipboardWrites` and deny inside the C callback. The
//! immediately following Kitty EPERM is held as an acknowledgement template. After the feed, the worker publishes
//! the owned write and waits outside the VT lock for native completion, then emits the matching status once.
//!
//! The callback serves an armed answer only to a request it matches (same clipboard and effective token; a list-only answer never serves
//! data) and clears it after that one byte; with nothing armed (a read the scanner did not see) it denies.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use ngterm_core::model::progress::{PaneProgress, ProgressState};
use ngterm_core::model::{CommandEnd, CommandLine};
use ngterm_core::title_admission::{TitleAdmission, is_notice};
use ngterm_ghostty_vt as vt;
use vt::ReadScope;

use crate::outlet::ReplyOutlet;
use crate::render::{Capture, Rgb, rgb};

/// A clipboard a program reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipboardLocation {
    Standard,
    Selection,
    Primary,
}

impl ClipboardLocation {
    pub(crate) fn from_engine(location: vt::ClipboardLocation) -> Self {
        match location {
            vt::ClipboardLocation::Standard => Self::Standard,
            vt::ClipboardLocation::Selection => Self::Selection,
            vt::ClipboardLocation::Primary => Self::Primary,
        }
    }

    pub(crate) fn engine(self) -> vt::ClipboardLocation {
        match self {
            Self::Standard => vt::ClipboardLocation::Standard,
            Self::Selection => vt::ClipboardLocation::Selection,
            Self::Primary => vt::ClipboardLocation::Primary,
        }
    }
}

/// One representation of a clipboard value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardContent {
    pub mime: String,
    pub data: Vec<u8>,
}

/// A program's clipboard write; no contents means "clear".
/// A nonzero id must be completed with `Pane::answer_clipboard_write` after the native decision;
/// program output waits until completion. Id zero is recovery replay and needs no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardWrite {
    pub location: ClipboardLocation,
    pub contents: Vec<ClipboardContent>,
    /// Complete this native write with this id; zero is recovery replay and needs no acknowledgement.
    pub id: u64,
    /// Untrusted program name, never authority for permission.
    pub name: String,
    pub granted: bool,
    pub can_remember: bool,
    pub permission_scope: ClipboardPermissionScope,
}

/// A program's clipboard read, waiting for [`Pane::answer_clipboard_read`](crate::Pane::answer_clipboard_read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardReadRequest {
    /// Pass back with the answer; answers to any other id are ignored.
    pub id: u64,
    pub location: ClipboardLocation,
    /// [`ReadScope::ListOnly`] asks only which types are available (no consent needed).
    pub scope: ReadScope,
    pub mimes: Vec<String>,
    pub list: bool,
    pub name: String,
    pub granted: bool,
    pub can_remember: bool,
    pub permission_scope: ClipboardPermissionScope,
}

/// Kitty consent is token-scoped; OSC 52 and OSC 1337 retain the existing global policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardPermissionScope {
    Kitty,
    Osc52,
}

/// Result returned only after the frontend completed the native write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteCompletion {
    pub status: vt::ClipboardWriteResult,
    pub remember: bool,
}

/// The frontend's answer to a [`ClipboardReadRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardAnswer {
    Data {
        contents: Vec<ClipboardContent>,
        available: Vec<String>,
        remember: bool,
    },
    Write(WriteCompletion),
    Unsupported,
    Busy,
    IoError,
    /// The clipboard's text (`None`: the clipboard holds no text; the program reads it as empty).
    Text(Option<String>),
    /// Refused by policy or the user: the program gets an empty clipboard (OSC 52) or `EPERM` (OSC 5522).
    Denied,
}

/// An OSC 9;4 progress report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Remove,
    /// 0–100.
    Set(u8),
    Error(Option<u8>),
    Indeterminate,
    Pause(Option<u8>),
}

impl Progress {
    /// The report as the model holds it; `None` for a removal.
    #[must_use]
    pub fn reported(self) -> Option<PaneProgress> {
        let (state, percent) = match self {
            Self::Remove => return None,
            Self::Set(percent) => (ProgressState::Set, Some(percent)),
            Self::Error(percent) => (ProgressState::Error, percent),
            Self::Indeterminate => (ProgressState::Indeterminate, None),
            Self::Pause(percent) => (ProgressState::Pause, percent),
        };
        Some(PaneProgress { state, percent })
    }
}

/// What a program says it is doing (OSC 7501).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    /// Remove the record with this id and every record beneath it (every record for an empty id).
    Clear,
}

/// What a blocked program needs from the user (OSC 7501).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramNeed {
    None,
    Permission,
    Question,
    Auth,
}

/// A program status report (OSC 7501); texts are untrusted program output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatus {
    pub state: ProgramState,
    pub need: ProgramNeed,
    pub progress: Option<u8>,
    pub id: String,
    pub app: String,
    pub title: String,
    pub message: String,
}

/// The terminal's effective colors after a program changed them (OSC 4/10/11/12 and their resets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalColors {
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub palette: Box<[Rgb; 256]>,
}

impl TerminalColors {
    pub(crate) fn from_engine(colors: &vt::TerminalColors) -> Self {
        Self {
            foreground: colors.foreground.map(rgb),
            background: colors.background.map(rgb),
            cursor: colors.cursor.map(rgb),
            palette: Box::new(colors.palette.map(rgb)),
        }
    }
}

/// How the pane's program ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitStatus {
    /// The exit code; 1 when a signal ended it, 0 when it is unknown.
    pub code: u32,
    /// Nobody can tell how it ended: an update handed its live session to a server that is not its parent (Unix).
    pub unknown: bool,
    /// The signal's name when a signal ended it.
    pub signal: Option<String>,
    /// The terminal holds on an exit message until a key ([`crate::ExitPolicy`]); otherwise the pane is done.
    pub held: bool,
}

const SHUTDOWN_SIGNALS: [&str; 3] = ["Terminated", "Hangup", "Killed"];

/// SIGSEGV, SIGABRT, SIGBUS, SIGTRAP and SIGILL as Linux and macOS name them.
const CRASH_SIGNALS: [&str; 5] = [
    "Segmentation fault",
    "Abort",
    "Bus error",
    "Trace/",
    "Illegal instruction",
];

impl ExitStatus {
    /// The end as the core reads it: a signal by its name, which macOS follows with its number. An unknown
    /// end can be one of a shutdown: a lost agent is worse than a row that comes back. So can a crash: a hangup during a
    /// pipeline crashes zsh before 5.9.2.
    #[must_use]
    pub fn program_end(&self) -> ngterm_core::model::ProgramEnd {
        let stopped = self.signal.as_deref().is_some_and(|signal| {
            SHUTDOWN_SIGNALS
                .iter()
                .chain(&CRASH_SIGNALS)
                .any(|name| signal.starts_with(name))
        });
        if stopped || self.unknown {
            ngterm_core::model::ProgramEnd::Stopped
        } else {
            ngterm_core::model::ProgramEnd::Exited(self.code)
        }
    }
}

/// What a pane reports to its frontend, in stream order (drained on the main thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneEvent {
    /// OSC 0/2 (empty after a full reset).
    Title(String),
    /// OSC 7/9/1337 `CurrentDir`, raw (an OSC 7 `file://` URI or a bare path; empty after a full reset).
    Pwd(String),
    Bell,
    /// OSC 9 / OSC 777; the title is empty when the protocol has none.
    Notification {
        title: String,
        body: String,
    },
    Progress(Progress),
    ProgramStatus(ProgramStatus),
    /// Complete nonzero ids with `Pane::answer_clipboard_write`; output waits for that answer.
    /// Id zero replays recovery and requires no completion.
    ClipboardWrite(ClipboardWrite),
    ClipboardRead(ClipboardReadRequest),
    Colors(TerminalColors),
    /// The search's match count changed (libghostty's `SEARCH_TOTAL`); `None` once the search ended.
    SearchTotal(Option<usize>),
    /// The selected match changed (`SEARCH_SELECTED`): its index, newest first; `None` with none selected.
    SearchSelected(Option<usize>),
    /// The program exited. Its output has been processed first, unless the PTY stays open after the exit (a background
    /// process holding it) for longer than a second; a clipboard read still waiting for its answer is denied then.
    Exited(ExitStatus),
}

/// An answer armed for the next dispatch byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArmedRead {
    pub location: ClipboardLocation,
    pub scope: ReadScope,
    pub answer: ClipboardAnswer,
    pub pw: Vec<u8>,
}

/// The armed answer, shared by the IO thread (arms and clears it around the dispatch byte, under the VT lock) and
/// the callback (inside that same `vt_write`).
pub(crate) type ArmedSlot = Arc<Mutex<Option<ArmedRead>>>;

/// While `Some`, the terminal's PTY writes collect here instead of the reply queue (a paste, queued whole as input).
/// Set and taken under the VT lock, around the one call that writes.
pub(crate) type DivertSlot = Arc<Mutex<Option<Vec<u8>>>>;

/// The legacy text-answer convenience representation.
const TEXT: &str = "text/plain";

/// The device attributes Ghostty reports (`termio/stream_handler.zig`): a VT220 (level 2) with color text and
/// clipboard access; DA2 `1;10;0`.
fn device_attributes() -> vt::DeviceAttributes {
    vt::DeviceAttributes {
        conformance_level: 62,
        features: vec![22, 52],
        device_type: 1,
        firmware_version: 10,
        rom_cartridge: 0,
        unit_id: 0,
    }
}

/// The desktop's light or dark appearance, as the pane answers a program's color scheme query (`CSI ? 996 n`) and
/// reports it to a program that asked for reports (mode 2031).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

impl ColorScheme {
    pub(crate) fn engine(self) -> vt::ColorScheme {
        match self {
            Self::Light => vt::ColorScheme::Light,
            Self::Dark => vt::ColorScheme::Dark,
        }
    }
}

/// The pane's color scheme, shared between its effects (the IO thread) and the frontend: dark when set.
pub(crate) type SchemeSlot = Arc<AtomicBool>;

/// The scheme `slot` holds.
pub(crate) fn scheme_of(slot: &AtomicBool) -> ColorScheme {
    if slot.load(Ordering::Acquire) {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    }
}

/// The pane's [`TitleAdmission`]: admitted on the IO thread as a title is reported, completed by
/// [`Pane::take_events`](crate::Pane::take_events) for each title it drains ([`complete_titles`]).
pub(crate) type TitleSlot = Arc<Mutex<TitleAdmission>>;

/// Completes the admission of every admitted title among `events`, which the frontend just took.
pub(crate) fn complete_titles(titles: &TitleSlot, events: &[PaneEvent]) {
    let taken = events
        .iter()
        .filter(|event| matches!(event, PaneEvent::Title(title) if !is_notice(title)))
        .count();
    if taken == 0 {
        return;
    }
    let mut admission = titles.lock().unwrap_or_else(PoisonError::into_inner);
    for _ in 0..taken {
        admission.complete();
    }
}

/// The pane's [`vt::Effects`].
pub(crate) struct PaneEffects {
    pub events: Sender<PaneEvent>,
    pub titles: TitleSlot,
    pub command_line: Arc<Mutex<CommandLine>>,
    pub replies: Arc<ReplyOutlet>,
    pub capture: Arc<Mutex<Capture>>,
    pub armed: ArmedSlot,
    pub writes: Arc<Mutex<vt::DeferredClipboardWrites>>,
    pub divert: DivertSlot,
    pub xtversion: String,
    pub scheme: SchemeSlot,
}

impl PaneEffects {
    fn send(&self, event: PaneEvent) {
        // a closed channel means the pane is going away; nothing is waiting for the event
        let _ = self.events.send(event);
    }

    /// Queues `title` unless the same one still waits to be drained (upstream's `TitleAdmission`, #911); a lead or
    /// remote-link notice always goes.
    fn send_title(&self, title: &str) {
        if !is_notice(title) && !self.titles.lock().unwrap_or_else(PoisonError::into_inner).admit(title) {
            return;
        }
        self.send(PaneEvent::Title(title.to_owned()));
    }

    #[cfg(test)]
    fn answer(&self, request: &vt::ClipboardReadRequest<'_>) -> vt::ClipboardReadReply {
        self.answer_reply(request).0
    }

    fn answer_reply(&self, request: &vt::ClipboardReadRequest<'_>) -> (vt::ClipboardReadReply, bool) {
        let Some(armed) = self.armed.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return (vt::ClipboardReadReply::Denied, false);
        };
        let location = ClipboardLocation::from_engine(request.location);
        if armed.location != location
            || armed.pw != request.pw
            || (armed.scope == ReadScope::ListOnly && !request.mimes.is_empty())
        {
            return (vt::ClipboardReadReply::Denied, false);
        }
        read_reply(armed.answer, request)
    }
}

/// Select requested available representations in preference order, preserving binary bytes.
pub(crate) fn read_reply(
    answer: ClipboardAnswer,
    request: &vt::ClipboardReadRequest<'_>,
) -> (vt::ClipboardReadReply, bool) {
    let (contents, available, remember) = match answer {
        ClipboardAnswer::Text(text) => {
            let contents: Vec<_> = text
                .into_iter()
                .map(|text| ClipboardContent {
                    mime: TEXT.into(),
                    data: text.into_bytes(),
                })
                .collect();
            let available = contents.iter().map(|content| content.mime.clone()).collect();
            (contents, available, false)
        }
        ClipboardAnswer::Data {
            contents,
            available,
            remember,
        } => (contents, available, remember),
        ClipboardAnswer::Unsupported => return (vt::ClipboardReadReply::Unsupported, false),
        ClipboardAnswer::Busy => return (vt::ClipboardReadReply::Busy, false),
        ClipboardAnswer::IoError => return (vt::ClipboardReadReply::IoError, false),
        _ => return (vt::ClipboardReadReply::Denied, false),
    };
    let contents = request
        .mimes
        .iter()
        .take(4)
        .filter_map(|mime| contents.iter().find(|content| content.mime.as_bytes() == *mime))
        .map(|content| vt::ClipboardContent {
            mime: content.mime.clone(),
            data: content.data.clone(),
        })
        .collect();
    (
        vt::ClipboardReadReply::Success {
            contents,
            available: if request.list {
                available.into_iter().take(16).collect()
            } else {
                Vec::new()
            },
        },
        remember,
    )
}

fn progress(report: vt::ProgressReport) -> Progress {
    match report.state {
        vt::ProgressState::Remove => Progress::Remove,
        vt::ProgressState::Set => Progress::Set(report.progress.unwrap_or(0)),
        vt::ProgressState::Error => Progress::Error(report.progress),
        vt::ProgressState::Indeterminate => Progress::Indeterminate,
        vt::ProgressState::Pause => Progress::Pause(report.progress),
    }
}

fn program_status(status: vt::ProgramStatus) -> ProgramStatus {
    ProgramStatus {
        state: match status.state {
            vt::ProgramStatusState::Idle => ProgramState::Idle,
            vt::ProgramStatusState::Working => ProgramState::Working,
            vt::ProgramStatusState::Done => ProgramState::Done,
            vt::ProgramStatusState::Blocked => ProgramState::Blocked,
            vt::ProgramStatusState::Error => ProgramState::Error,
            vt::ProgramStatusState::Clear => ProgramState::Clear,
        },
        need: match status.kind {
            vt::ProgramStatusKind::None => ProgramNeed::None,
            vt::ProgramStatusKind::Permission => ProgramNeed::Permission,
            vt::ProgramStatusKind::Question => ProgramNeed::Question,
            vt::ProgramStatusKind::Auth => ProgramNeed::Auth,
        },
        progress: status.progress,
        id: status.id,
        app: status.app,
        title: status.title,
        message: status.message,
    }
}

impl vt::Effects for PaneEffects {
    fn write_pty(&mut self, data: &[u8]) {
        if self
            .writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .intercept(data)
        {
            return;
        }
        let mut divert = self.divert.lock().unwrap_or_else(PoisonError::into_inner);
        match divert.as_mut() {
            Some(diverted) => diverted.extend_from_slice(data),
            None => self.replies.push_reply(data),
        }
    }

    fn bell(&mut self) {
        self.send(PaneEvent::Bell);
    }

    fn title_changed(&mut self, title: &str) {
        self.send_title(title);
    }

    fn pwd_changed(&mut self, pwd: &str) {
        self.send(PaneEvent::Pwd(pwd.to_owned()));
    }

    fn desktop_notification(&mut self, title: &str, body: &str) {
        self.send(PaneEvent::Notification {
            title: title.to_owned(),
            body: body.to_owned(),
        });
    }

    fn progress_report(&mut self, report: vt::ProgressReport) {
        self.send(PaneEvent::Progress(progress(report)));
    }

    fn program_status(&mut self, status: vt::ProgramStatus) {
        self.send(PaneEvent::ProgramStatus(program_status(status)));
    }

    fn command_mark(&mut self, mark: vt::CommandMark) {
        let at = Instant::now();
        let mut line = self.command_line.lock().unwrap_or_else(PoisonError::into_inner);
        match mark {
            vt::CommandMark::Started => line.start(at),
            vt::CommandMark::Prompt => line.finish(CommandEnd { at, code: None }),
            vt::CommandMark::Ended(code) => line.finish(CommandEnd { at, code }),
        }
    }

    fn clipboard_write(&mut self, request: &vt::ClipboardWriteRequest<'_>) -> vt::ClipboardWriteResult {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .capture(request);
        vt::ClipboardWriteResult::Denied
    }

    fn clipboard_read_reply(&mut self, request: &vt::ClipboardReadRequest<'_>) -> (vt::ClipboardReadReply, bool) {
        self.answer_reply(request)
    }

    fn render_hold(&mut self, held: bool, terminal: &mut vt::HeldTerminal<'_>) {
        // lock order VT (held by our caller) → capture; paint never takes VT while holding capture
        let mut capture = self.capture.lock().unwrap_or_else(PoisonError::into_inner);
        if held {
            capture.begin_hold(terminal);
        } else {
            capture.end_hold();
        }
    }

    fn device_attributes(&mut self) -> Option<vt::DeviceAttributes> {
        Some(device_attributes())
    }

    fn xtversion(&mut self) -> Option<&str> {
        Some(&self.xtversion)
    }

    fn color_scheme(&mut self) -> Option<vt::ColorScheme> {
        Some(scheme_of(&self.scheme).engine())
    }

    fn reset(&mut self) {
        // a full reset clears the title and pwd without their own callbacks
        self.send_title("");
        self.send(PaneEvent::Pwd(String::new()));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn pane_effects(armed: Option<ArmedRead>) -> PaneEffects {
        let (events, _) = mpsc::channel();
        PaneEffects {
            events,
            titles: TitleSlot::default(),
            command_line: Arc::default(),
            replies: Arc::default(),
            capture: Arc::new(Mutex::new(Capture::new().unwrap())),
            armed: Arc::new(Mutex::new(armed)),
            writes: Arc::default(),
            divert: Arc::default(),
            xtversion: String::new(),
            scheme: Arc::default(),
        }
    }

    fn armed(location: ClipboardLocation, scope: ReadScope, answer: ClipboardAnswer) -> ArmedRead {
        ArmedRead {
            location,
            scope,
            answer,
            pw: Vec::new(),
        }
    }

    fn request(
        location: vt::ClipboardLocation,
        mimes: &[&'static [u8]],
        list: bool,
    ) -> vt::ClipboardReadRequest<'static> {
        vt::ClipboardReadRequest {
            location,
            mimes: mimes.to_vec(),
            list,
            name: b"",
            granted: false,
            can_remember: false,
            pw: b"",
            origin: vt::ClipboardOrigin::Osc52,
        }
    }

    fn text(text: &str) -> ClipboardAnswer {
        ClipboardAnswer::Text(Some(text.to_owned()))
    }

    #[test]
    fn a_held_screen_keeps_the_direction_of_its_own_selection() {
        crate::init();
        let effects = pane_effects(None);
        let capture = Arc::clone(&effects.capture);
        let mut terminal = vt::Terminal::new(10, 1).unwrap();
        terminal.set_effects(Box::new(effects)).unwrap();
        terminal.vt_write(b"one two");
        let select = |terminal: &mut vt::Terminal, from, to, backward| {
            let point = |column| vt::Point::new(vt::PointTag::Viewport, column, 0);
            terminal.set_selection(point(from), point(to), false).unwrap();
            capture.lock().unwrap().selection_changed(backward);
        };
        let frame = || {
            let shape = crate::MouseShape::Default;
            let mut capture = capture.lock().unwrap();
            capture.convert(&crate::Frame::default(), shape).unwrap().unwrap()
        };
        select(&mut terminal, 0, 2, false);
        terminal.vt_write(b"\x1b[?2026h");
        select(&mut terminal, 6, 4, true);
        let held = frame();
        assert!(held.held);
        assert_eq!(
            (held.rows[0].selection(), held.selection_backward),
            (Some((0, 2)), false)
        );

        terminal.vt_write(b"\x1b[?2026l\x1b[?2026h");
        select(&mut terminal, 0, 2, false);
        let held = frame();
        assert_eq!(
            (held.rows[0].selection(), held.selection_backward),
            (Some((4, 6)), true)
        );
    }

    #[test]
    fn nothing_armed_denies() {
        let effects = pane_effects(None);
        let reply = effects.answer(&request(vt::ClipboardLocation::Standard, &[b"text/plain"], false));
        assert_eq!(reply, vt::ClipboardReadReply::Denied);
    }

    #[test]
    fn an_answer_for_another_clipboard_denies_and_is_spent() {
        let effects = pane_effects(Some(armed(ClipboardLocation::Primary, ReadScope::Data, text("x"))));
        let standard = request(vt::ClipboardLocation::Standard, &[b"text/plain"], false);
        assert_eq!(effects.answer(&standard), vt::ClipboardReadReply::Denied);
        assert!(effects.armed.lock().unwrap().is_none());
    }

    #[test]
    fn a_listing_answer_never_serves_data() {
        let effects = pane_effects(Some(armed(
            ClipboardLocation::Standard,
            ReadScope::ListOnly,
            text("secret"),
        )));
        let data = request(vt::ClipboardLocation::Standard, &[b"text/plain"], true);
        assert_eq!(effects.answer(&data), vt::ClipboardReadReply::Denied);

        let effects = pane_effects(Some(armed(
            ClipboardLocation::Standard,
            ReadScope::ListOnly,
            text("secret"),
        )));
        let listing = request(vt::ClipboardLocation::Standard, &[], true);
        assert_eq!(
            effects.answer(&listing),
            vt::ClipboardReadReply::Success {
                contents: Vec::new(),
                available: vec!["text/plain".to_owned()],
            }
        );
    }

    #[test]
    fn text_is_served_for_text_plain_only_and_listed_only_when_present() {
        let effects = pane_effects(Some(armed(ClipboardLocation::Standard, ReadScope::Data, text("abc"))));
        let both = request(vt::ClipboardLocation::Standard, &[b"image/png", b"text/plain"], true);
        assert_eq!(
            effects.answer(&both),
            vt::ClipboardReadReply::Success {
                contents: vec![vt::ClipboardContent {
                    mime: "text/plain".to_owned(),
                    data: b"abc".to_vec(),
                }],
                available: vec!["text/plain".to_owned()],
            }
        );
        let effects = pane_effects(Some(armed(
            ClipboardLocation::Standard,
            ReadScope::Data,
            ClipboardAnswer::Text(None),
        )));
        assert_eq!(
            effects.answer(&request(vt::ClipboardLocation::Standard, &[b"text/plain"], true)),
            vt::ClipboardReadReply::Success {
                contents: Vec::new(),
                available: Vec::new(),
            }
        );
        let effects = pane_effects(Some(armed(
            ClipboardLocation::Standard,
            ReadScope::Data,
            ClipboardAnswer::Denied,
        )));
        assert_eq!(
            effects.answer(&request(vt::ClipboardLocation::Standard, &[b"text/plain"], false)),
            vt::ClipboardReadReply::Denied
        );
    }

    #[test]
    fn a_shutdown_or_a_crash_stops_a_program_and_another_end_is_its_own() {
        use ngterm_core::model::ProgramEnd;

        let end = |code, signal: Option<&str>| {
            crate::ExitStatus {
                code,
                unknown: false,
                signal: signal.map(str::to_owned),
                held: false,
            }
            .program_end()
        };
        for signal in [
            "Terminated",
            "Terminated: 15",
            "Hangup",
            "Hangup: 1",
            "Killed",
            "Killed: 9",
            "Segmentation fault",
            "Segmentation fault: 11",
            "Aborted",
            "Abort trap: 6",
            "Bus error: 10",
            "Trace/BPT trap: 5",
            "Illegal instruction: 4",
        ] {
            assert_eq!(end(1, Some(signal)), ProgramEnd::Stopped, "{signal}");
        }
        assert_eq!(end(1, Some("Interrupt")), ProgramEnd::Exited(1));
        assert_eq!(end(143, None), ProgramEnd::Exited(143));
        assert_eq!(end(0, None), ProgramEnd::Exited(0));
    }

    #[test]
    fn a_progress_report_keeps_its_state_and_percent_and_a_removal_is_none() {
        let of = |state, percent| Some(PaneProgress { state, percent });
        for (progress, reported) in [
            (Progress::Remove, None),
            (Progress::Set(42), of(ProgressState::Set, Some(42))),
            (Progress::Error(None), of(ProgressState::Error, None)),
            (Progress::Error(Some(7)), of(ProgressState::Error, Some(7))),
            (Progress::Indeterminate, of(ProgressState::Indeterminate, None)),
            (Progress::Pause(Some(60)), of(ProgressState::Pause, Some(60))),
        ] {
            assert_eq!(progress.reported(), reported);
        }
    }
}
