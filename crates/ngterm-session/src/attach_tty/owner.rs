//! The attach client between the session and the outer terminal: the session's output filtered on its way out
//! (`super::filter`), the client's own sequences written where they split nothing of the program's, and the reply
//! owner's part (`server::replies`): the facts the server answers the program's queries with taken from the outer
//! terminal, and the requests only the owner answers relayed to it.
//!
//! # What the client writes of its own
//!
//! - The role title of a managed attach (`server::lead::role_title`), the newest replacing one not yet written: zmx's
//!   relay (`role.zig` of upstream's `scripts/zmx-patches/0001-explicit-leadership.patch`). A sequence that stays
//!   unfinished for [`INJECT_WAIT`] is ended with CAN, which only a terminal whose client is changing role or relaying
//!   sees. On Windows an attach under the bridge also sends the report as a bridge envelope right after the title
//!   ([`Relay::report_roles_in_bridge`]). The server sends a client its role before its snapshot, so a report waits
//!   from the start of a connection, and of each snapshot, until that snapshot ended ([`Relay::snapshot_end`]): the
//!   outer terminal has the session's state then, its Kitty keyboard flags too. A viewer that took the lead uncovers
//!   its pane on the report, and keys pressed before the replay reached it went out in the legacy encodings.
//! - A probe at the start, when the client runs in a terminal: OSC 10, 11 and 12, OSC 4 for the 256 colours, `CSI 16
//!   t` (the cell's pixels), `CSI ? 996 n` (dark or light), a Kitty graphics query, and DA1 last, whose answer (the
//!   fence) says every answer before it is in. Mode 2031 is turned on in the outer terminal, so a change of its
//!   appearance is reported, and the colours are asked for again then; a RIS on its way to the outer terminal (the
//!   program's own, the reset of a reattach or of a resync) turns it off there, so the filter turns it on again right
//!   after one (`super::filter`).
//! - With the colours, a bridge viewer's terminal is asked if its user set the blink of the cursor
//!   ([`BLINK_QUERIES`]), which the server must know to answer the program's DECRQM for mode 12 as that terminal does.
//!   No query reads the setting. Thus the mode is saved, reset and set, read after each, and restored: a terminal that
//!   keeps one value through both has it set. The value shows only on the default cursor, so the first ask starts from
//!   it, ahead of the snapshot, and a later ask under a shape of the program does not change a known value. Other
//!   terminals are not asked, as one that cannot restore the mode would keep the last value.
//! - A DA1 fence after each Kitty graphics command the client owns the answer to: the outer terminal answers the
//!   command first, then DA1, so the Kitty answers read before the fence's are that command's (and its earlier ones'),
//!   which complete its barrier. The fence goes after the command's ST (the barrier comes when the output stands at
//!   its ESC, so it is the first ground place).
//! - For a delegated clipboard read, an OSC 52 read of the outer terminal's clipboard, alone: no fence, since a terminal
//!   that asks its user first (Ghostty's `clipboard-read = ask`, kitty's `read-clipboard-ask`) answers a DA1 at once
//!   and the read only once the user agreed. The read waits for its answer up to [`DELEGATION_WAIT`] from its request,
//!   the server's own bound, then is denied. An OSC 52 answer carries no request of its own, so one read at most is
//!   asked of the outer terminal at a time, and the next OSC 52 answer is that read's: a read whose time ran out (or
//!   whose connection ended) stays unresolved, its answer discarded when it comes, and every read meanwhile is denied
//!   without asking. A terminal that never answers a read thus holds the session's first read for the whole wait
//!   (the server holds the program's output behind it, `server::replies`), and denies the later ones at once.
//!   Until the asked read's answer comes ([`Relay::clipboard_asked`]), the input keeps an OSC 52 answer's framing
//!   once its header is recognized, however long it takes and whether or not its read is still live, so none of it
//!   is typed (`super::input`, with what that leaves: a header cut before its `52`, garbage inside an answer).
//!
//! - An endpoint advertising the attach bridge accepts `attach-bridge` under `NGTERM_ATTACH_BRIDGE=<version>:<nonce>`.
//!   The viewer supplies the nonce and accepts only matching envelopes. MIME contents, authoritative consent,
//!   completion and lazy pastes travel through it. Reserved prefixes are suppressed both before and after output
//!   filtering, before trusted relay injections are mixed in. Older endpoints use ordinary `attach`.
//! - An attach without the bridge probes its terminal with a list-only OSC 5522 read; a bridge viewer's attach
//!   skips it, as the bridge already carries every clipboard operation. Supported terminals get correlated
//!   multipart reads/writes and complete writes only on their native status. An opaque server alias lets
//!   the outer terminal remember consent; actual program passwords never enter permission events.
//!   A native paste keeps its outer token here and registers only an opaque bridge and its types with the
//!   server. Listings read no contents; a follow-up fetch requests at most four representations lazily.
//! - Without OSC 5522 support, reads retain the OSC 52 text adapter. Delegated OSC 52/1337 writes and
//!   explicit clears still use OSC 52 and complete when emitted.
//!
//! An outer terminal that answers no DA1 within [`PROBE_GIVE_UP`] gets no fences: barriers are completed empty at
//! once and clipboard reads denied, and the metadata says it shows no Kitty graphics.
//!
//! # The metadata
//!
//! The colours from the answers, the 256 colours only when all came; the cell's pixels from the window size the
//! terminal reports with the grid (`TIOCGWINSZ`, from the start), else from `CSI 16 t`; the appearance;
//! Kitty graphics when the outer terminal answered the query and answers fences. It is sent when the probe's fence
//! comes, again when a refresh's does, and whenever the cell size changes. A new appearance is sent at once, before
//! the keys typed after its report, so a query among them gets it (upstream's zmx passes the query to the outer
//! terminal, which answers with its appearance of the moment). The colours before a refresh stay in it until the
//! refresh's fence comes. New colours always go as a config reload, so a program in mode 2031 gets a report when the
//! server has them: a change of the appearance makes one report for the side and one for its colours. The answers to one
//! ask can mix the colours of two appearances when a change comes between them, so its fence then asks again.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ngterm_ghostty_vt::BlinkTracker;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::filter::OutputFilter;
use super::input::{Answer, Dynamic, Owed as OwedAnswers};
use crate::client::{Barrier, Delegated};
use crate::protocol::{ColorScheme, DelegatedReply, DelegatedRequest, GridSize, LeadRole, ReplyMetadata, Rgb};
use crate::server::lead::{role_report, role_title};
use crate::server::replies::DELEGATION_WAIT;

mod bridge;
mod clipboard;

fn clipboard_selection(selection: &str) -> &str {
    match selection {
        "s" | "p" => selection,
        _ => "c",
    }
}

/// HEAD's text-only attach adapter. MIME requests succeed empty when the requested type is unavailable.
fn text_clipboard_reply(request: &DelegatedRequest, data: Option<Vec<u8>>) -> DelegatedReply {
    let Some(data) = data else {
        return DelegatedReply::Denied;
    };
    let text = (!data.is_empty()).then(|| String::from_utf8_lossy(&data).into_owned());
    let DelegatedRequest::ClipboardReadMime { mimes, list, .. } = request else {
        return DelegatedReply::Clipboard { text };
    };
    let available = if *list && text.is_some() {
        vec!["text/plain".into()]
    } else {
        Vec::new()
    };
    let contents = text
        .filter(|_| mimes.iter().any(|mime| mime == "text/plain"))
        .into_iter()
        .map(|text| crate::protocol::ClipboardRepresentation {
            mime: "text/plain".into(),
            data: text.into_bytes(),
        })
        .collect();
    DelegatedReply::ClipboardMime {
        contents,
        available,
        remember: false,
        status: crate::protocol::ClipboardStatus::Success,
    }
}

/// How long the client's own sequences wait for the output to stand at ground before CAN ends what the program left
/// unfinished (zmx's `DEADLINE_MS`).
pub const INJECT_WAIT: Duration = Duration::from_millis(250);

/// How long the probe's fence may take before the outer terminal is taken to answer no fence.
pub const PROBE_GIVE_UP: Duration = Duration::from_secs(5);

/// The most fences awaited at once: past it, the outer terminal is taken to have stopped answering them.
pub const FENCE_LIMIT: usize = 4096;

/// The image id of the probe's Kitty graphics query.
pub const KITTY_PROBE_ID: u32 = 3_418_201;

/// DA1: the fence.
const FENCE: &[u8] = b"\x1b[c";

/// The colours asked for (OSC 10, 11, 12 and OSC 4 for every palette entry).
fn colour_queries() -> Vec<u8> {
    let mut bytes = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]12;?\x1b\\\x1b]4".to_vec();
    for index in 0..=255 {
        bytes.extend_from_slice(format!(";{index};?").as_bytes());
    }
    bytes.extend_from_slice(b"\x1b\\");
    bytes
}

/// The probe: the colours, the cell size, the appearance, Kitty graphics, OSC 5522 support when `clipboard`, then the
/// fence.
fn probe_queries(clipboard: bool) -> Vec<u8> {
    let mut bytes = colour_queries();
    bytes.extend_from_slice(b"\x1b[16t\x1b[?996n");
    bytes.extend_from_slice(format!("\x1b_Gi={KITTY_PROBE_ID},s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\").as_bytes());
    if clipboard {
        bytes.extend_from_slice(&super::clipboard::read_query(clipboard::PROBE_ID, "c", &[], true, &[]));
    }
    bytes.extend_from_slice(FENCE);
    bytes
}

const DEFAULT_CURSOR: &[u8] = b"\x1b[0 q";
/// Asks if DEC mode 12 changes the cursor of the outer terminal (module docs).
const BLINK_QUERIES: &[u8] = b"\x1b[?12s\x1b[?12l\x1b[?12$p\x1b[?12h\x1b[?12$p\x1b[?12r";

/// Turns the outer terminal's colour scheme reports on (mode 2031).
pub const SCHEME_REPORTS_ON: &[u8] = b"\x1b[?2031h";

/// What a fence's answer completes.
#[derive(Debug)]
enum Fence {
    Probe,
    /// The colours asked for again.
    Refresh,
    Kitty(Barrier),
    /// Images of this epoch of the connection.
    Images(u64),
    /// One written for a connection that ended: its answer completes nothing.
    Stale,
}

/// Until when the answers asked for may still come: [`PROBE_GIVE_UP`] after the last ask of each kind. The fence does not
/// end the cell size's and the appearance's: a Windows console answers DA1 itself, ahead of the terminal behind it.
#[derive(Debug, Default)]
struct Owed {
    /// The last fence written.
    fence: Option<Instant>,
    cell: Option<Instant>,
    /// The `CSI 16 t` written and not answered: a resize asks again before the last answer came.
    cells: u32,
    scheme: Option<Instant>,
}

impl Owed {
    fn cell_asked(&mut self, now: Instant) {
        if self.cell.is_none_or(|until| now >= until) {
            self.cells = 0;
        }
        self.cells += 1;
        self.cell = Some(now + PROBE_GIVE_UP);
    }

    fn cell_answered(&mut self) {
        self.cells = self.cells.saturating_sub(1);
        if self.cells == 0 {
            self.cell = None;
        }
    }
}

/// Bytes the client writes of its own, and the fence they end with.
#[derive(Debug)]
struct Injection {
    bytes: Vec<u8>,
    fence: Option<Fence>,
    /// The bytes are the clipboard read's query ([`Relay::outer_read`]).
    clipboard_read: bool,
    completion: Option<(Delegated, DelegatedReply)>,
}

/// The clipboard read asked of the outer terminal, or to be (module docs).
#[derive(Debug)]
struct OuterRead {
    /// The request it answers; `None` once it is unresolved: its time ran out, or its connection ended.
    request: Option<Delegated>,
    /// When it is denied.
    deadline: Instant,
    /// Its query was written.
    asked: bool,
}

/// What the client sends the server.
#[derive(Debug)]
pub enum Outgoing {
    Answer(Delegated, DelegatedReply),
    Complete(Barrier, Vec<u8>),
    /// The outer terminal took the images of this epoch.
    ImagesTaken(u64),
    Metadata(ReplyMetadata),
    /// Metadata with new colours, which the server reports to a program in mode 2031 (module docs).
    ConfigReload(ReplyMetadata),
    /// The `cursor-style-blink` of the outer terminal's user.
    CursorBlink(Option<bool>),
    Paste(crate::protocol::ClipboardPaste),
    Clear(crate::protocol::Clear),
}

/// What handling an event produced: bytes for the outer terminal and messages for the server, in order.
#[derive(Debug, Default)]
pub struct Effects {
    pub stdout: Vec<u8>,
    pub outgoing: Vec<Outgoing>,
}

/// The outer terminal's colours as answered so far.
#[derive(Debug)]
struct Colours {
    foreground: Option<Rgb>,
    background: Option<Rgb>,
    cursor: Option<Rgb>,
    palette: Vec<Option<Rgb>>,
}

impl Default for Colours {
    fn default() -> Self {
        Self {
            foreground: None,
            background: None,
            cursor: None,
            palette: vec![None; 256],
        }
    }
}

/// The outer terminal's facts as answered so far.
#[derive(Debug, Default)]
struct Draft {
    colours: Colours,
    /// The colours asked for again, from the ask until its fence's answer.
    refreshed: Option<Colours>,
    /// The appearance changed while the colours were asked for.
    outdated: bool,
    /// From `CSI 16 t`.
    cell: Option<(u32, u32)>,
    scheme: Option<ColorScheme>,
    /// What [`BLINK_QUERIES`] read, in order.
    blinks: Vec<bool>,
    /// They were written while the cursor had a shape of the program, whose blink they then read.
    shaped: bool,
}

/// Where a managed client writes its role reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoleChannel {
    Title,
    TitleAndBridge,
}

/// The newest role a managed client was told and has not written yet (module docs).
#[derive(Debug)]
struct PendingRole {
    newest: Option<(LeadRole, u32)>,
    /// True from the start of a connection, and of each snapshot, until that snapshot ended: the role waits for it.
    snapshot_due: bool,
}

impl Default for PendingRole {
    /// The server sends a managed client its role before its first snapshot.
    fn default() -> Self {
        Self {
            newest: None,
            snapshot_due: true,
        }
    }
}

impl PendingRole {
    /// Whether a role waits and no snapshot is due.
    fn due(&self) -> bool {
        self.newest.is_some() && !self.snapshot_due
    }

    /// The role to write now: none while a snapshot is due.
    fn take_due(&mut self) -> Option<(LeadRole, u32)> {
        if self.snapshot_due { None } else { self.newest.take() }
    }
}

/// The attach client's state between the session and the outer terminal (module docs).
#[derive(Debug)]
pub struct Relay {
    filter: OutputFilter,
    program_decoder: ngterm_core::attach_bridge::Suppressor,
    /// Filtering can join program bytes into a reserved prefix; suppress again before trusted injections.
    filtered_decoder: ngterm_core::attach_bridge::Suppressor,
    /// The managed attach's nonce, for its role titles.
    nonce: Option<String>,
    /// The newest role not yet written, and the snapshot it waits for.
    role: PendingRole,
    pending: Vec<Injection>,
    /// When the oldest of the client's own sequences waiting was queued.
    waiting_since: Option<Instant>,
    fences: VecDeque<Fence>,
    /// Whether the outer terminal answers fences; `None` while the probe's is awaited.
    fences_work: Option<bool>,
    probe_started: Option<Instant>,
    owed: Owed,
    /// The outer terminal answered the Kitty graphics query.
    kitty: bool,
    /// Kitty answers read since the last Kitty fence.
    kitty_answers: Vec<u8>,
    /// The one clipboard read the outer terminal is asked or to be asked for.
    outer_read: Option<OuterRead>,
    native_clipboard: clipboard::Native,
    reply_owner: bool,
    bridge_nonce: Option<String>,
    /// Where role reports go besides the title ([`Relay::report_roles_in_bridge`]).
    role_channel: RoleChannel,
    /// Whether the viewer sends key records, as it was told last; `None` when the client reads none
    /// ([`Relay::read_key_records`]).
    viewer_records: Option<bool>,
    /// What the viewer is still to be told of the connection, its Hello first.
    bridge_due: Vec<ngterm_core::attach_bridge::Message>,
    /// Viewer request ids remain unique across server handoffs, which restart server ids and epochs.
    bridge_next_id: u64,
    bridge_pending: Option<bridge::Pending>,
    draft: Draft,
    grid: GridSize,
    /// The cell's pixels from the window size.
    window_cell: Option<(u32, u32)>,
    /// The metadata the server holds.
    sent: ReplyMetadata,
    /// The `cursor-style-blink` that the outer terminal's user set.
    cursor_blink: Option<bool>,
    /// What the output chose for the blink.
    shown_blink: BlinkTracker,
}

impl Relay {
    /// The relay of a client attached under `nonce` (managed) or none, its outer terminal `grid` cells over the window's
    /// `pixels` when the terminal reports them.
    #[must_use]
    pub fn new(nonce: Option<String>, grid: GridSize, pixels: Option<(u32, u32)>) -> Self {
        Self {
            filter: OutputFilter::new(),
            program_decoder: ngterm_core::attach_bridge::Suppressor::default(),
            filtered_decoder: ngterm_core::attach_bridge::Suppressor::default(),
            nonce,
            role: PendingRole::default(),
            pending: Vec::new(),
            waiting_since: None,
            fences: VecDeque::new(),
            fences_work: None,
            probe_started: None,
            owed: Owed::default(),
            kitty: false,
            kitty_answers: Vec::new(),
            outer_read: None,
            native_clipboard: clipboard::Native::default(),
            reply_owner: false,
            bridge_nonce: None,
            role_channel: RoleChannel::Title,
            viewer_records: None,
            bridge_due: bridge::hello(),
            bridge_next_id: 1,
            bridge_pending: None,
            draft: Draft::default(),
            grid,
            window_cell: window_cell(grid, pixels),
            sent: ReplyMetadata::default(),
            cursor_blink: None,
            shown_blink: BlinkTracker::default(),
        }
    }

    /// Starts the probe of a client in a terminal (module docs); a client without one asks nothing and answers no
    /// fence.
    pub fn start(&mut self, terminal: bool, now: Instant, fx: &mut Effects) {
        self.bridge_hello(fx);
        if !terminal {
            self.fences_work = Some(false);
            return;
        }
        self.probe_started = Some(now);
        self.owed.cell_asked(now);
        self.owed.scheme = Some(now + PROBE_GIVE_UP);
        fx.stdout.extend_from_slice(SCHEME_REPORTS_ON);
        self.filter.after_reset(SCHEME_REPORTS_ON);
        // a bridge viewer's terminal would put the read to its app, holding the output, for nothing the bridge needs
        let mut queries = self.blink_queries(DEFAULT_CURSOR);
        queries.extend_from_slice(&probe_queries(self.bridge_nonce.is_none()));
        self.queue(queries, Some(Fence::Probe), now, fx);
    }

    /// Whether the probe's fence is still awaited.
    #[must_use]
    pub fn probing(&self) -> bool {
        self.fences_work.is_none()
    }

    /// Whether an answer of the outer terminal is due: a fence's, or a clipboard read's (a bridged one's too).
    #[must_use]
    pub fn awaiting(&self) -> bool {
        !self.fences.is_empty()
            || self.outer_read.as_ref().is_some_and(|read| read.request.is_some())
            || self.native_clipboard.pending.is_some()
            || self.bridge_pending.is_some()
    }

    /// Whether, for input that came at `at`, a fence was awaited or the cell size or the appearance asked for was still
    /// unanswered, until [`PROBE_GIVE_UP`] after the last ask of each kind: unlike a clipboard read's, these answers
    /// come with no wait for the user.
    #[must_use]
    pub fn answering(&self, at: Instant) -> bool {
        self.owed(at).any()
    }

    /// The answers that [`Relay::answering`] is about.
    #[must_use]
    pub fn owed(&self, at: Instant) -> OwedAnswers {
        let owed = |until: Option<Instant>| until.is_some_and(|until| at < until);
        OwedAnswers {
            fenced: !self.fences.is_empty() && owed(self.owed.fence),
            cell: owed(self.owed.cell),
            scheme: owed(self.owed.scheme),
        }
    }

    /// Until when the cell size asked for may still come; `None` when it is not owed.
    #[must_use]
    pub fn cell_owed_until(&self) -> Option<Instant> {
        self.owed.cell
    }

    /// Whether a clipboard read was asked of the outer terminal and its answer has not come, whether or not the read
    /// is still live (module docs): the input frames an OSC 52 answer then. Unlike [`Relay::awaiting`], it makes no
    /// other hold of the input wait longer.
    #[must_use]
    pub fn clipboard_asked(&self) -> bool {
        self.outer_read.as_ref().is_some_and(|read| read.asked)
    }

    /// The metadata to attach with, taken as the server's from here on.
    pub fn attach_metadata(&mut self) -> ReplyMetadata {
        self.sent = self.metadata();
        self.sent.clone()
    }

    /// The metadata from what the outer terminal answered so far (module docs).
    #[must_use]
    pub fn metadata(&self) -> ReplyMetadata {
        let colours = &self.draft.colours;
        let palette: Vec<Rgb> = colours.palette.iter().flatten().copied().collect();
        let (cell_width_px, cell_height_px) = self.window_cell.or(self.draft.cell).unwrap_or((0, 0));
        ReplyMetadata {
            foreground: colours.foreground,
            background: colours.background,
            cursor: colours.cursor,
            palette: if palette.len() == 256 { palette } else { Vec::new() },
            cell_width_px,
            cell_height_px,
            kitty_graphics: self.kitty && self.fences_work == Some(true),
            color_scheme: self.draft.scheme,
        }
    }

    /// The metadata sent when it changed, as a config reload when its colours did (module docs).
    fn send_metadata(&mut self, fx: &mut Effects) {
        if let Some((metadata, reload)) = self.changed_metadata() {
            let message = if reload {
                Outgoing::ConfigReload
            } else {
                Outgoing::Metadata
            };
            fx.outgoing.push(message(metadata));
        }
    }

    /// The metadata when it changed, taken as sent, and whether its colours did.
    fn changed_metadata(&mut self) -> Option<(ReplyMetadata, bool)> {
        let metadata = self.metadata();
        if metadata == self.sent {
            return None;
        }
        let reload = !same_colours(&metadata, &self.sent);
        self.sent = metadata.clone();
        Some((metadata, reload))
    }

    /// Program output excludes clipboard operations resolved through delegation. Snapshots replay recovery values.
    pub fn delegated_output(&mut self, bytes: &[u8], fx: &mut Effects) {
        let mut filtered = Vec::new();
        self.filter.delegated_clipboards(true, &mut filtered);
        fx.stdout.extend(self.filtered_decoder.feed(&filtered));
        self.output_filtered(bytes, fx);
    }

    /// The session's output (a snapshot's bytes too), on its way to the outer terminal.
    pub fn output(&mut self, bytes: &[u8], fx: &mut Effects) {
        let mut filtered = Vec::new();
        self.filter.delegated_clipboards(false, &mut filtered);
        fx.stdout.extend(self.filtered_decoder.feed(&filtered));
        self.output_filtered(bytes, fx);
    }

    fn output_filtered(&mut self, bytes: &[u8], fx: &mut Effects) {
        self.bridge_hello(fx);
        let bytes = self.program_decoder.feed(bytes);
        self.filtered_bytes(&bytes, fx);
        self.bridge_key_records(fx);
    }

    fn filtered_bytes(&mut self, bytes: &[u8], fx: &mut Effects) {
        let mut rest = bytes;
        while !rest.is_empty() {
            if !self.has_pending() {
                let mut filtered = Vec::new();
                self.filter.feed(rest, &mut filtered);
                self.shown_blink.read(&filtered);
                fx.stdout.extend(self.filtered_decoder.feed(&filtered));
                return;
            }
            if self.filter.can_inject() {
                self.flush(fx);
                continue;
            }
            let mut filtered = Vec::new();
            let taken = self.filter.feed_until_ground(rest, &mut filtered);
            self.shown_blink.read(&filtered);
            fx.stdout.extend(self.filtered_decoder.feed(&filtered));
            rest = &rest[taken..];
            if self.filter.can_inject() {
                self.flush(fx);
            }
        }
    }

    /// The client's role changed: its title is written at the next ground place after the snapshot that is due.
    pub fn role(&mut self, role: LeadRole, generation: u32, now: Instant, fx: &mut Effects) {
        if self.nonce.is_none() {
            return;
        }
        self.role.newest = Some((role, generation));
        self.role_due(now, fx);
    }

    /// A snapshot starts: a role that comes now waits for its end.
    pub fn snapshot_begin(&mut self) {
        self.role.snapshot_due = true;
        self.filter.forget_key_records();
        self.unqueued();
    }

    /// The snapshot ended: the outer terminal has the session's state, and the role that waited is written.
    pub fn snapshot_end(&mut self, now: Instant, fx: &mut Effects) {
        self.role.snapshot_due = false;
        // ahead of the role: a viewer that leads sends keys from the report on
        self.bridge_key_records(fx);
        self.role_due(now, fx);
    }

    /// The role, when one waits and no snapshot is due, is written at the next ground place.
    fn role_due(&mut self, now: Instant, fx: &mut Effects) {
        if !self.role.due() {
            return;
        }
        self.waiting_since.get_or_insert(now);
        if self.filter.can_inject() {
            self.flush(fx);
        }
    }

    /// A Kitty graphics barrier: fenced in the outer terminal, or completed empty at once when it answers no fence.
    pub fn barrier(&mut self, barrier: Barrier, now: Instant, fx: &mut Effects) {
        if self.fences_work == Some(true) && self.kitty && self.fences.len() < FENCE_LIMIT {
            self.queue(FENCE.to_vec(), Some(Fence::Kitty(barrier)), now, fx);
        } else {
            fx.outgoing.push(Outgoing::Complete(barrier, Vec::new()));
        }
    }

    /// Images of the session of `epoch`, or none: fenced in the outer terminal, whose answer asks for more. An outer
    /// terminal that answers no fence, or shows no images, gets no more. The first ones may come before the probe's
    /// answer, which then comes before this fence's.
    pub fn images(&mut self, epoch: u64, data: &[u8], now: Instant, fx: &mut Effects) {
        self.output(data, fx);
        if self.fences_work != Some(false) && self.fences.len() < FENCE_LIMIT {
            self.queue(FENCE.to_vec(), Some(Fence::Images(epoch)), now, fx);
        }
    }

    /// A delegated request: a clipboard read relayed to the outer terminal; denied when it answers no fence or another
    /// read is asked of it (module docs).
    pub fn delegated(&mut self, request: Delegated, now: Instant, fx: &mut Effects) {
        if let Some(nonce) = self.bridge_nonce.clone() {
            self.bridge_request(nonce, request, now, fx);
            return;
        }
        if self.native_clipboard.supported
            && !matches!(
                request.request,
                DelegatedRequest::ClipboardRead { .. } | DelegatedRequest::ClipboardWrite { kitty: false, .. }
            )
        {
            self.native_delegated(request, now, fx);
            return;
        }
        if matches!(request.request, DelegatedRequest::ClipboardWrite { .. }) {
            self.delegated_write(request, now, fx);
            return;
        }
        if self.fences_work != Some(true) || self.outer_read.is_some() {
            fx.outgoing.push(Outgoing::Answer(request, DelegatedReply::Denied));
            return;
        }
        let selection = match &request.request {
            DelegatedRequest::ClipboardRead { selection, .. }
            | DelegatedRequest::ClipboardReadMime { selection, .. } => selection,
            DelegatedRequest::ClipboardWrite { .. } => return,
        };
        let selection = clipboard_selection(selection);
        let bytes = format!("\x1b]52;{selection};?\x1b\\").into_bytes();
        self.outer_read = Some(OuterRead {
            request: Some(request),
            deadline: now + DELEGATION_WAIT,
            asked: false,
        });
        self.inject(
            Injection {
                bytes,
                fence: None,
                clipboard_read: true,
                completion: None,
            },
            now,
            fx,
        );
    }

    /// The legacy text writer completes only when its bytes enter the stdout effect, never while queued.
    fn delegated_write(&mut self, request: Delegated, now: Instant, fx: &mut Effects) {
        let DelegatedRequest::ClipboardWrite {
            selection,
            contents,
            kitty,
            ..
        } = &request.request
        else {
            return;
        };
        let text = contents
            .iter()
            .find(|content| content.mime == "text/plain" || content.mime.starts_with("text/plain;"));
        if *kitty || (!contents.is_empty() && text.is_none()) {
            fx.outgoing.push(Outgoing::Answer(
                request,
                DelegatedReply::ClipboardWrite {
                    status: crate::protocol::ClipboardStatus::Unsupported,
                    remember: false,
                },
            ));
            return;
        }
        let selection = clipboard_selection(selection);
        // BEL-terminated, as `ngtermctl clipboard set` prints it and the server's recovery replays it
        let bytes = format!(
            "\x1b]52;{selection};{}\x07",
            STANDARD.encode(text.map_or(&[][..], |content| content.data.as_slice()))
        )
        .into_bytes();
        self.inject(
            Injection {
                bytes,
                fence: None,
                clipboard_read: false,
                completion: Some((
                    request,
                    DelegatedReply::ClipboardWrite {
                        status: crate::protocol::ClipboardStatus::Success,
                        remember: false,
                    },
                )),
            },
            now,
            fx,
        );
    }

    /// The outer terminal's answer to the clipboard read asked of it, or to none (dropped).
    fn clipboard_answer(&mut self, data: Option<Vec<u8>>, fx: &mut Effects) {
        if !self.outer_read.as_ref().is_some_and(|read| read.asked) {
            return;
        }
        let Some(request) = self.outer_read.take().and_then(|read| read.request) else {
            // the unresolved read's answer: the next read may be asked
            return;
        };
        let reply = text_clipboard_reply(&request.request, data);
        fx.outgoing.push(Outgoing::Answer(request, reply));
    }

    /// The clipboard read's request gone (its time ran out, or its connection ended): a read not yet asked is dropped,
    /// one asked stays unresolved until its answer comes. Returns the request.
    fn give_up_read(&mut self) -> Option<Delegated> {
        let read = self.outer_read.as_mut()?;
        let request = read.request.take()?;
        if !read.asked {
            self.outer_read = None;
            self.pending.retain(|injection| !injection.clipboard_read);
            self.unqueued();
        }
        Some(request)
    }

    /// An answer of the outer terminal.
    pub fn answer(&mut self, answer: Answer, now: Instant, fx: &mut Effects) {
        match answer {
            Answer::PrimaryAttributes => self.fence_answered(now, fx),
            Answer::Dynamic { which, color } => {
                let colours = self.answered_colours();
                match which {
                    Dynamic::Foreground => colours.foreground = color,
                    Dynamic::Background => colours.background = color,
                    Dynamic::Cursor => colours.cursor = color,
                }
            }
            Answer::Palette { index, color } => self.answered_colours().palette[usize::from(index)] = color,
            Answer::Clipboard(data) => self.clipboard_answer(data, fx),
            Answer::ClipboardMime(packet) => self.native_answer(packet, now, fx),
            Answer::Bridge(envelope) => self.bridge_answer(envelope, fx),
            Answer::ColorScheme(scheme) => {
                let asked = self.owed.scheme.take().is_some();
                self.draft.scheme = Some(scheme);
                if self.probing() {
                    self.draft.outdated |= !asked;
                    return;
                }
                self.send_metadata(fx);
                self.refresh(now, fx);
            }
            Answer::CellSize { width, height } => {
                self.owed.cell_answered();
                self.draft.cell = Some((width, height));
                self.settled_metadata(fx);
            }
            Answer::Kitty(bytes) => self.kitty_answer(&bytes),
            Answer::CursorBlink(blinks) => self.draft.blinks.push(blinks),
        }
    }

    /// The colours that an answer belongs to.
    fn answered_colours(&mut self) -> &mut Colours {
        self.draft.refreshed.as_mut().unwrap_or(&mut self.draft.colours)
    }

    /// The outer terminal's grid changed, with its window's pixels when the terminal reports them; the metadata to send
    /// with the grid when it changed too, and whether as a config reload (none while the probe is under way: its fence
    /// sends it).
    pub fn resize(
        &mut self,
        grid: GridSize,
        pixels: Option<(u32, u32)>,
        now: Instant,
        fx: &mut Effects,
    ) -> Option<(ReplyMetadata, bool)> {
        self.grid = grid;
        self.window_cell = window_cell(grid, pixels);
        if self.window_cell.is_none() && self.fences_work == Some(true) {
            // the cell may have changed with the grid (a font size change): asked again, answered without a fence
            self.owed.cell_asked(now);
            self.queue(b"\x1b[16t".to_vec(), None, now, fx);
        }
        if self.probing() { None } else { self.changed_metadata() }
    }

    /// The metadata sent when it changed, unless the probe is still under way (its fence sends it).
    fn settled_metadata(&mut self, fx: &mut Effects) {
        if !self.probing() {
            self.send_metadata(fx);
        }
    }

    /// The client reattached on a new connection: the fences awaited complete nothing of it, and its clipboard read
    /// answers nothing (one asked stays unresolved until its answer comes).
    pub fn reattached(&mut self) {
        self.bridge_pending = None;
        self.bridge_due = bridge::hello();
        self.program_decoder = ngterm_core::attach_bridge::Suppressor::default();
        self.filtered_decoder = ngterm_core::attach_bridge::Suppressor::default();
        self.native_clipboard.invalidate();
        self.reply_owner = false;
        self.pending.retain(|injection| !injection.clipboard_read);
        for fence in &mut self.fences {
            if matches!(fence, Fence::Kitty(_) | Fence::Images(_)) {
                *fence = Fence::Stale;
            }
        }
        self.pending.retain(|injection| {
            !matches!(injection.fence, Some(Fence::Kitty(_) | Fence::Images(_))) && injection.completion.is_none()
        });
        let _ = self.give_up_read();
        self.role = PendingRole::default();
        self.unqueued();
        self.kitty_answers.clear();
    }

    /// Sequences were taken out of the queue: with none left, nothing waits for ground.
    fn unqueued(&mut self) {
        if !self.has_pending() {
            self.waiting_since = None;
        }
    }

    /// When [`Relay::tick`] is due next.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let inject = self.waiting_since.map(|since| since + INJECT_WAIT);
        inject.into_iter().chain(self.next_expiry()).min()
    }

    /// When [`Relay::expire`] is due next.
    #[must_use]
    pub fn next_expiry(&self) -> Option<Instant> {
        let probe = self
            .probe_started
            .filter(|_| self.probing())
            .map(|started| started + PROBE_GIVE_UP);
        let read = self
            .outer_read
            .as_ref()
            .filter(|read| read.request.is_some())
            .map(|read| read.deadline);
        probe
            .into_iter()
            .chain(read)
            .chain(self.native_clipboard.deadline())
            .chain(self.bridge_pending.as_ref().map(|pending| pending.deadline))
            .min()
    }

    /// What is due at `now`: [`Relay::expire`], and the client's own sequences written after CAN when the output stayed
    /// inside a sequence for [`INJECT_WAIT`].
    pub fn tick(&mut self, now: Instant, fx: &mut Effects) {
        self.expire(now, fx);
        if self
            .waiting_since
            .is_some_and(|since| now.saturating_duration_since(since) >= INJECT_WAIT)
        {
            if !self.filter.can_inject() {
                let mut filtered = Vec::new();
                self.filter.cancel(&mut filtered);
                fx.stdout.extend(self.filtered_decoder.feed(&filtered));
            }
            self.flush(fx);
        }
    }

    /// The deadlines due at `now` that do not depend on the output: the probe given up after [`PROBE_GIVE_UP`], the
    /// clipboard read denied at its deadline.
    pub fn expire(&mut self, now: Instant, fx: &mut Effects) {
        self.bridge_expire(now, fx);
        self.native_expire(now, fx);
        if self
            .outer_read
            .as_ref()
            .is_some_and(|read| read.request.is_some() && now >= read.deadline)
            && let Some(request) = self.give_up_read()
        {
            fx.outgoing.push(Outgoing::Answer(request, DelegatedReply::Denied));
        }
        if self.probing()
            && self
                .probe_started
                .is_some_and(|started| now.saturating_duration_since(started) >= PROBE_GIVE_UP)
        {
            self.fences_work = Some(false);
            self.fences.clear();
            self.send_metadata(fx);
        }
    }

    /// The loop read no output from `since` to `now`: that time does not count toward [`INJECT_WAIT`], since the
    /// output did not stay inside a sequence by itself.
    pub fn output_held(&mut self, since: Instant, now: Instant) {
        if let Some(waiting) = &mut self.waiting_since {
            *waiting = (*waiting + now.saturating_duration_since(since)).min(now);
        }
    }

    /// The clipboard read's query was written.
    fn asked(&mut self) {
        if let Some(read) = &mut self.outer_read {
            read.asked = true;
        }
    }

    fn has_pending(&self) -> bool {
        self.role.due() || !self.pending.is_empty()
    }

    /// Queues the client's `bytes`, written at the next ground place, with the fence they end with.
    fn queue(&mut self, bytes: Vec<u8>, fence: Option<Fence>, now: Instant, fx: &mut Effects) {
        let injection = Injection {
            bytes,
            fence,
            clipboard_read: false,
            completion: None,
        };
        self.inject(injection, now, fx);
    }

    fn inject(&mut self, injection: Injection, now: Instant, fx: &mut Effects) {
        if injection.fence.is_some() {
            self.owed.fence = Some(now + PROBE_GIVE_UP);
        }
        self.pending.push(injection);
        self.waiting_since.get_or_insert(now);
        if self.filter.can_inject() {
            self.flush(fx);
        }
    }

    /// Writes the role title (not while a snapshot is due) and the queued sequences, at ground.
    fn flush(&mut self, fx: &mut Effects) {
        if let (Some((role, generation)), Some(nonce)) = (self.role.take_due(), &self.nonce) {
            fx.stdout
                .extend_from_slice(role_title(nonce, role, generation).as_bytes());
            self.bridge_role(role_report(nonce, role, generation), fx);
        }
        for injection in std::mem::take(&mut self.pending) {
            fx.stdout.extend_from_slice(&injection.bytes);
            if let Some(fence) = injection.fence {
                if matches!(fence, Fence::Probe | Fence::Refresh) {
                    self.draft.shaped = self.shown_blink.program().shape.is_some();
                }
                self.fences.push_back(fence);
            }
            if injection.clipboard_read {
                self.asked();
            }
            if let Some((request, reply)) = injection.completion {
                fx.outgoing.push(Outgoing::Answer(request, reply));
            }
        }
        self.waiting_since = None;
    }

    /// The colours asked for again (the outer terminal's appearance changed), behind a fence. While they are already asked
    /// for, the fence of that ask asks again.
    fn refresh(&mut self, now: Instant, fx: &mut Effects) {
        if self.fences_work != Some(true) {
            return;
        }
        if self.draft.refreshed.is_some() {
            self.draft.outdated = true;
            return;
        }
        self.draft.refreshed = Some(Colours::default());
        let mut bytes = self.blink_queries(b"");
        bytes.extend_from_slice(&colour_queries());
        bytes.extend_from_slice(FENCE);
        self.queue(bytes, Some(Fence::Refresh), now, fx);
    }

    /// A fence's answer came: what it ends is complete.
    fn fence_answered(&mut self, now: Instant, fx: &mut Effects) {
        let Some(fence) = self.fences.pop_front() else {
            return;
        };
        match fence {
            Fence::Probe => {
                self.fences_work = Some(true);
                self.colours_answered(now, fx);
            }
            Fence::Refresh => {
                if let Some(colours) = self.draft.refreshed.take() {
                    self.draft.colours = colours;
                }
                self.colours_answered(now, fx);
            }
            Fence::Kitty(barrier) => {
                let answers = std::mem::take(&mut self.kitty_answers);
                fx.outgoing.push(Outgoing::Complete(barrier, answers));
            }
            Fence::Images(epoch) if self.kitty => fx.outgoing.push(Outgoing::ImagesTaken(epoch)),
            Fence::Images(_) => {}
            // the Kitty answers before it answered the ended connection's commands
            Fence::Stale => self.kitty_answers.clear(),
        }
    }

    /// The colours asked for are all in: sent, and asked for again when the appearance changed meanwhile.
    fn colours_answered(&mut self, now: Instant, fx: &mut Effects) {
        self.blink_answered(fx);
        self.send_metadata(fx);
        if std::mem::take(&mut self.draft.outdated) {
            self.refresh(now, fx);
        }
    }

    /// [`BLINK_QUERIES`] behind `first`.
    fn blink_queries(&mut self, first: &[u8]) -> Vec<u8> {
        self.draft.blinks.clear();
        if self.bridge_nonce.is_some() {
            [first, BLINK_QUERIES].concat()
        } else {
            Vec::new()
        }
    }

    fn blink_answered(&mut self, fx: &mut Effects) {
        let blink = match self.draft.blinks.as_slice() {
            [reset, set] if reset == set => self.cursor_blink.filter(|_| self.draft.shaped).or(Some(*set)),
            _ => None,
        };
        if std::mem::replace(&mut self.cursor_blink, blink) != blink {
            fx.outgoing.push(Outgoing::CursorBlink(blink));
        }
    }

    /// The `cursor-style-blink` of the outer terminal's user, as answered so far.
    #[must_use]
    pub fn cursor_blink(&self) -> Option<bool> {
        self.cursor_blink
    }

    /// A Kitty graphics answer: the probe's says the outer terminal shows Kitty graphics; another belongs to the next
    /// Kitty fence, or to nobody.
    fn kitty_answer(&mut self, bytes: &[u8]) {
        let control = bytes
            .get(3..)
            .and_then(|rest| rest.split(|byte| *byte == b';').next())
            .unwrap_or_default();
        let probe = format!("i={KITTY_PROBE_ID}");
        if control.split(|byte| *byte == b',').any(|key| key == probe.as_bytes()) {
            self.kitty = true;
        } else if self
            .fences
            .iter()
            .any(|fence| matches!(fence, Fence::Kitty(_) | Fence::Stale))
        {
            self.kitty_answers.extend_from_slice(bytes);
        }
    }
}

fn same_colours(a: &ReplyMetadata, b: &ReplyMetadata) -> bool {
    (a.foreground, a.background, a.cursor) == (b.foreground, b.background, b.cursor) && a.palette == b.palette
}

/// The cell's pixels from the window's `pixels` over `grid`, when both are known.
fn window_cell(grid: GridSize, pixels: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let (cols, rows) = (u32::from(grid.cols), u32::from(grid.rows));
    pixels
        .filter(|(width, height)| *width > 0 && *height > 0 && cols > 0 && rows > 0)
        .map(|(width, height)| (width / cols, height / rows))
}

#[cfg(test)]
mod tests;
