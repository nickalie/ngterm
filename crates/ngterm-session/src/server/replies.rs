//! The session's answers to its program's queries: one answer per query, whichever clients are attached.
//!
//! zmx answered nothing itself: every attached client's own terminal did, so two clients meant two answers and none
//! meant none. Here the server's terminal ([`super::pane`]) answers, through libghostty-vt's effects, so the session
//! has one identity:
//!
//! - **State and capability queries** (DA1/2/3, DSR and CPR, the DEC status questions `CSI ?
//!   15/25/26/55/56/62/63/75/85/998 n`, DECRQM, DECRQSS, XTVERSION, XTGETTCAP with the session's `TERM` as its terminfo
//!   name, XTQMODKEYS `CSI ? 4 m`, Kitty keyboard flags) come from the terminal's state with Ghostty's identity, as
//!   `ngterm-term` answers a plain pane's ([`ServerEffects`]). The library disables the glyph protocol, the title
//!   report (`CSI 21 t`) and DECRQCRA by default. The server does not enable them, so they get no answer.
//! - **Frontend-dependent queries** (OSC 4/10/11/12 and Kitty's OSC 21 colours, XTWINOPS `14 t`/`16 t` pixel sizes,
//!   mode 2048 reports, `CSI ? 996 n` and mode 2031 reports) come from the reply owner's
//!   [`ReplyMetadata`], applied to the terminal as its defaults (a program's own OSC overrides stay theirs), and from
//!   stable defaults ([`Facts`]) while there is no owner or it left a value out; the cell size stays the last known one
//!   then, and the PTY's pixels (`TIOCGWINSZ`) are always this cell size's. Kitty images placed on the server's
//!   terminal take the owner's cell size too, so the cursor moves past them as on the owner's screen. DECRQM for mode 12
//!   and the blink in DECRQSS follow the `cursor-style-blink` of the owner's user
//!   ([`AttachClientMessage::CursorBlink`](crate::protocol::AttachClientMessage::CursorBlink)).
//! - **Clipboard reads** (OSC 52 `?`, Kitty's OSC 5522 reads) need the owner's clipboard, and maybe its user's
//!   consent, which the synchronous read callback cannot wait for. The output is scanned as `ngterm-term` scans a
//!   plain pane's ([`vt::Scanner`]): it is fed to the terminal and fanned out to the clients up to the byte that would
//!   dispatch the read, which is sent to the owner alone as a [`DelegatedRequest`] in its current epoch; the
//!   dispatch byte and the output after it wait in the pane ([`Replies`]), while the PTY keeps being read (up to
//!   [`PARK_HIGH`] bytes held, then the actor's reads pause until they drop under [`PARK_LOW`]). The owner's answer,
//!   or a denial when the owner changes, the owner falls behind or leaves, the program ends or no answer comes within
//!   [`DELEGATION_WAIT`], is armed for the dispatch byte, which is fed alone, so Ghostty still parses, validates and
//!   answers the read; then the held output goes on, scanned again. A pane's helper thread ends a request whose time
//!   is up.
//! - **Kitty graphics** (APC G): the server's terminal keeps the protocol on, its storage and the memory that a program
//!   can make it take bounded ([`vt::Terminal::bounded`] of [`KITTY_STORAGE_LIMIT`]), so it places direct images, PNGs
//!   too, as the clients do (the cursor moves past them, which the protocol turned off would not). A phone's terminal
//!   has the same bounds, for each image and for the images of one write ([`vt::WRITE_SLICE`]). A desktop's has more
//!   storage and no bound for a write. An image can thus still move the cursor of one of them alone: one of more than
//!   that limit, which a desktop takes; one of several that have more than about 80 MB of pixels together in one write,
//!   which a desktop takes and a phone can get in two writes; and one of such images in output that is one write
//!   whatever its size (held behind a clipboard request, or printed by a client). The server's terminal has its image
//!   media off, so a temporary file or shared memory is read once, by a client that shows it. An image sent that way
//!   (`t=f`, `t=t`, `t=s`) fails to load on the server's terminal, which then places nothing: its cursor stays where
//!   the owner's moved away from (with the default `C=0`), so the server answers CPR and DSR from there and later
//!   snapshots put the cursor there, until the program moves it again. Its own APC G answers are dropped, and the
//!   owner's terminal answers instead: the terminal stops at the byte that runs each terminated command
//!   ([`vt::Terminal::vt_write_until`]), and the output up to it is followed by a barrier sent to the owner alone
//!   ([`ClientEvent::KittyBarrier`](super::clients::ClientEvent), when its [`ReplyMetadata::kitty_graphics`] says it
//!   shows them), which it completes with what its terminal answered
//!   ([`AttachClientMessage::KittyComplete`](crate::protocol::AttachClientMessage)), even nothing. The output goes on
//!   meanwhile; the server's replies to what follows wait behind the barrier, so the program reads the owner's answers
//!   before the answers to its later queries (Kitty's detection sends a query, then DA1, and takes DA1 coming first as
//!   no support). A barrier ends empty past [`KITTY_WAIT`], when the owner changes, falls behind, leaves or withdraws
//!   `kitty_graphics`, or past [`HELD_LIMIT`] or [`BARRIER_LIMIT`]. Binary handoffs retain images and placements in the
//!   server. Attach/resync use formatter snapshots, which carry no glyph registrations; the images follow them
//!   (`pane/images.rs`), and ask for no answer.
//!
//! Every reply, whichever thread makes it (a read of the PTY, a client's answer or completion, a resize, a deadline),
//! is queued in the pane's [`Outlet`] under the pane's lock, in that lock's order; one thread, the pane's helper, takes
//! them and writes them to the program, so it reads them in the order of its queries. A client's input waits until
//! the helper wrote the replies made ready before it, so a mode 2031 report the client's new appearance made reaches
//! the program before the keys the client sent next, as from one terminal (zmx's client wrote both in one stream).
//! Input that fits the PTY's queue but for the replies unread there waits up to 2 s for the program to read them. Input
//! and pastes sent while replies wait behind a Kitty barrier wait there after them, queued under the pane's lock too,
//! and the client's reader goes on.
//!
//! # The reply owner
//!
//! The leader, else the first managed client attached ([`Lead::reply_owner`](super::lead::Lead::reply_owner)). Every
//! client is told whether it owns the replies before its first snapshot, then on every change, in order with the
//! output ([`ClientEvent::ReplyOwner`](super::clients::ClientEvent)), each change counted by a generation; only the
//! owner is sent Kitty barriers, and a change ends those waiting empty, so no Kitty command is answered twice, though
//! one the leaving owner was still to answer goes unanswered. Only the owner's [`ReplyMetadata`] and
//! `cursor-style-blink` count, and a client's are forgotten when it detaches.
//!
//! # What herdr's pane answered itself
//!
//! Checked against the C API at `LIBGHOSTTY_VT_REV` (herdr's `src/pane/` at `HERDR_REV`, Apache-2.0): nothing of it
//! is ported. `osc.rs` tracks OSC 10/11/12 queries and sets so herdr can answer default-colour queries from its host
//! terminal's theme and restore that theme around its own drawing; libghostty-vt answers them from the terminal's
//! default colours (`stream_terminal.zig` `colorOperation`, `Terminal.colorForXterm`), which carry the owner's theme
//! here, and nothing draws in a host terminal. Its title, progress and debug trackers serve herdr's agent detection,
//! and the working directory is the terminal's own (`Terminal::pwd`). `xtgettcap.rs` answers XTGETTCAP sent with an
//! 8-bit C1 DCS, which Ghostty, the reference, leaves unanswered (its parser reads C1 bytes in the ground state as
//! UTF-8). `kitty_keyboard.rs` records the keyboard modes only to replay them across herdr's handoff; the formatter
//! snapshot's extras carry them here.
//!
//! # Windows
//!
//! The pseudoconsole (conhost) runs a terminal of its own between the program and the server: it answers some
//! queries itself, passes others on to its output pipe (re-encoded at times), and keeps others; and the answers the
//! server writes back pass through conhost's input parser, which lets DCS and CSI answers through and drops OSC and
//! APC ones. Recorded by `tests/replies.rs` `windows_conhost_record` (it prints the table) on Windows Server 2025,
//! 10.0.26100.33438 (`windows-2025`, the CI runner), the version measured; another version is recorded by running that
//! test there:
//!
//! | query | reaches the server | the program's answer |
//! |---|---|---|
//! | DA1, DA2, DECRQM | no | conhost's own: `CSI ? 61;6;7;21;22;23;24;28;32;42 c`, `CSI > 0;10;1 c`, not recognized |
//! | CPR | yes | one answer, the cursor's row and column |
//! | DA3, DSR, DECRQSS, XTVERSION, Kitty keyboard flags | yes | the server's |
//! | `CSI ? 996 n`, XTWINOPS `14 t` and `18 t` | yes | the server's |
//! | XTGETTCAP | no | none |
//! | OSC 10, 11, 12 | no | none |
//! | OSC 4 | yes | none (conhost drops the OSC answer) |
//! | OSC 52 read | no | none: no clipboard read is delegated |
//! | Kitty graphics (APC G) | no | none: no image reaches a client |
//!
//! So on that version a program in a live pane still gets one answer per query, never two, but conhost's identity
//! for DA1 and DA2, and no theme colours, clipboard reads or Kitty graphics: the pseudoconsole stands in their way,
//! as it stands in front of a plain pane's program (`ngterm-term` runs it on a pseudoconsole too).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ngterm_core::remote::reconnect::is_notice;
use ngterm_ghostty_vt as vt;
use ngterm_pty::ReadPause;
use vt::{Boundaries, ReadCandidate, ReadScope, StringEnd};

use super::clients::ClientId;
use super::pane::State;
use super::pane::images::Uploads;
use super::recovery::Written;
use super::snapshot;
use crate::protocol::{Clear, ColorScheme, DelegatedReply, DelegatedRequest, ReplyMetadata, Rgb};

mod bridge;

/// The foreground the server's terminal answers with while no owner gave one: Ghostty's default (`foreground` in its
/// config), as ngterm's.
pub const DEFAULT_FOREGROUND: Rgb = Rgb {
    r: 0xff,
    g: 0xff,
    b: 0xff,
};
/// The background the server's terminal answers with while no owner gave one: Ghostty's default.
pub const DEFAULT_BACKGROUND: Rgb = Rgb {
    r: 0x28,
    g: 0x2c,
    b: 0x34,
};
/// The appearance the server's terminal answers with while no owner gave one, as `ngterm-term`'s default.
pub const DEFAULT_COLOR_SCHEME: ColorScheme = ColorScheme::Light;
/// How long a delegated request waits for its answer before it is denied (a consent prompt included).
pub const DELEGATION_WAIT: Duration = Duration::from_secs(30);
/// The output a pane holds while a request waits before it stops reading the PTY (`ngterm-term`'s mailbox mark).
pub const PARK_HIGH: usize = 1024 * 1024;
/// The output held under which a paused PTY is read again.
pub const PARK_LOW: usize = 256 * 1024;
/// The Kitty image storage of the server's terminal, per screen: it holds the direct images programs place, for
/// their place in the grid, and nothing else reads them. A phone's pane has the same.
pub const KITTY_STORAGE_LIMIT: u64 = vt::SESSION_IMAGE_STORAGE;
/// How long a Kitty barrier waits for the reply owner's completion before it ends empty (no user is asked: the owner's
/// terminal answers as it processes the output).
pub const KITTY_WAIT: Duration = Duration::from_secs(2);
/// The server's replies and the clients' input held behind Kitty barriers, in bytes, past which every barrier waiting
/// ends empty.
pub const HELD_LIMIT: usize = 1024 * 1024;
/// The Kitty barriers waiting (completed ones behind a waiting one included), past which every one ends empty.
pub const BARRIER_LIMIT: usize = 4096;

/// The introducer of a Kitty graphics answer.
const KITTY_ANSWER: &[u8] = b"\x1b_G";
/// The legacy text-answer convenience representation.
const TEXT: &str = "text/plain";

/// The answer a delegated request got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The clipboard's text; `None` when it holds none.
    Text(Option<String>),
    Mime {
        contents: Vec<crate::protocol::ClipboardRepresentation>,
        available: Vec<String>,
        remember: bool,
        status: crate::protocol::ClipboardStatus,
    },
    Write {
        status: crate::protocol::ClipboardStatus,
        remember: bool,
    },
    Denied,
}

impl From<DelegatedReply> for Answer {
    fn from(reply: DelegatedReply) -> Self {
        match reply {
            DelegatedReply::Clipboard { text } => Self::Text(text),
            DelegatedReply::Denied => Self::Denied,
            DelegatedReply::ClipboardMime {
                contents,
                available,
                remember,
                status,
            } => Self::Mime {
                contents,
                available,
                remember,
                status,
            },
            DelegatedReply::ClipboardWrite { status, remember } => Self::Write { status, remember },
        }
    }
}

/// What the server's terminal answers frontend-dependent queries with: the owner's [`ReplyMetadata`] over the
/// stable defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub foreground: vt::Rgb,
    pub background: vt::Rgb,
    /// `None`: the foreground answers for it (Ghostty's `colorForXterm`).
    pub cursor: Option<vt::Rgb>,
    /// `None`: the library's palette.
    pub palette: Option<Box<[vt::Rgb; 256]>>,
    pub cell_width_px: u32,
    pub cell_height_px: u32,
    pub color_scheme: ColorScheme,
    /// The `cursor-style-blink` of the owner's user, which its [`ReplyMetadata`] does not hold.
    pub cursor_blink: Option<bool>,
}

impl Default for Facts {
    fn default() -> Self {
        Self::of(None)
    }
}

impl Facts {
    /// `metadata`'s facts, each value it leaves out (or a palette of another length than 256) taken from the stable
    /// defaults.
    #[must_use]
    pub fn of(metadata: Option<&ReplyMetadata>) -> Self {
        let palette = metadata
            .and_then(|metadata| <[Rgb; 256]>::try_from(metadata.palette.as_slice()).ok())
            .map(|palette| Box::new(palette.map(engine)));
        Self {
            foreground: engine(metadata.and_then(|m| m.foreground).unwrap_or(DEFAULT_FOREGROUND)),
            background: engine(metadata.and_then(|m| m.background).unwrap_or(DEFAULT_BACKGROUND)),
            cursor: metadata.and_then(|m| m.cursor).map(engine),
            palette,
            cell_width_px: metadata.map_or(0, |m| m.cell_width_px),
            cell_height_px: metadata.map_or(0, |m| m.cell_height_px),
            color_scheme: metadata.and_then(|m| m.color_scheme).unwrap_or(DEFAULT_COLOR_SCHEME),
            cursor_blink: None,
        }
    }

    /// Apply these facts but the cell size, which goes with the grid, to `terminal`, where it holds `old` (`None`:
    /// everything).
    ///
    /// # Errors
    ///
    /// The library refused a value.
    pub fn apply(&self, terminal: &mut vt::Terminal, old: Option<&Self>) -> Result<(), vt::Error> {
        let colors = |facts: &Self| (facts.foreground, facts.background, facts.cursor);
        if old.is_none_or(|old| colors(old) != colors(self)) {
            terminal.set_default_colors(Some(self.foreground), Some(self.background), self.cursor)?;
        }
        if old.is_none_or(|old| old.palette != self.palette) {
            terminal.set_default_palette(self.palette.as_deref())?;
        }
        if old.is_none_or(|old| old.cursor_blink != self.cursor_blink) {
            terminal.follow_blink(self.cursor_blink, false)?;
        }
        Ok(())
    }
}

fn engine(rgb: Rgb) -> vt::Rgb {
    vt::Rgb::new(rgb.r, rgb.g, rgb.b)
}

fn scheme(scheme: ColorScheme) -> vt::ColorScheme {
    match scheme {
        ColorScheme::Light => vt::ColorScheme::Light,
        ColorScheme::Dark => vt::ColorScheme::Dark,
    }
}

/// The device attributes Ghostty reports (`termio/stream_handler.zig`), as `ngterm-term` reports them: a VT220
/// (level 2) with colour text and clipboard access; DA2 `1;10;0`.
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

/// An answer armed for the next dispatch byte.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Armed {
    location: vt::ClipboardLocation,
    scope: ReadScope,
    answer: Answer,
    pw: Vec<u8>,
}

/// A Kitty graphics command the reply owner's terminal answers ([`State::barrier`]): its answers go to the program in
/// its place among the server's replies, which are held behind it until it and every barrier before it ended.
#[derive(Debug)]
struct Barrier {
    id: u64,
    /// The client it was sent to, in its epoch then.
    client: ClientId,
    epoch: u64,
    deadline: Instant,
    /// Its answers are dropped: the command was printed ([`Pane::print`](super::pane::Pane::print)), not the
    /// program's.
    discard: bool,
    /// The owner's answers once it ended (empty when it ended otherwise); `None` while it waits.
    answers: Option<Vec<u8>>,
    /// The server's replies to what followed the command, and the clients' input sent after them.
    held: Vec<Vec<u8>>,
}

/// The replies for the program in order: those ready to be written, then the barriers waiting, each with the server's
/// replies and the clients' input held behind it.
#[derive(Debug, Default)]
struct Sequence {
    ready: Vec<Vec<u8>>,
    barriers: VecDeque<Barrier>,
    /// The bytes held behind barriers.
    held: usize,
    /// Replies are dropped (to bytes a print fed, which the program never asked about).
    discard: bool,
}

impl Sequence {
    fn push(&mut self, data: &[u8]) {
        if self.discard {
            return;
        }
        let Some(last) = self.barriers.back_mut() else {
            self.ready.push(data.to_vec());
            return;
        };
        last.held.push(data.to_vec());
        self.held += data.len();
        if self.held > HELD_LIMIT {
            tracing::warn!(
                held = self.held,
                "too many replies and keys wait for Kitty answers; the waiting barriers end empty"
            );
            self.end(|_| true);
        }
    }

    /// End every waiting barrier `which` picks, empty; then make ready what ended.
    fn end(&mut self, which: impl Fn(&Barrier) -> bool) {
        for barrier in &mut self.barriers {
            if barrier.answers.is_none() && which(barrier) {
                barrier.answers = Some(Vec::new());
            }
        }
        self.drain();
    }

    /// The barriers that ended, from the front up to the first one waiting, made ready with the replies they held.
    fn drain(&mut self) {
        while let Some(barrier) = self.barriers.pop_front() {
            let Some(answers) = barrier.answers else {
                self.barriers.push_front(barrier);
                return;
            };
            if !answers.is_empty() && !barrier.discard {
                self.ready.push(answers);
            }
            self.held -= barrier.held.iter().map(Vec::len).sum::<usize>();
            self.ready.extend(barrier.held);
        }
    }
}

/// What the server's terminal's effects share with its pane: the replies they queue for the program in order with the
/// reply owner's Kitty answers ([`Sequence`]), the clipboard answer armed for a dispatch byte, the appearance a
/// colour scheme query is answered with, and the clipboard writes the terminal completed, which a client that fell
/// behind gets back ([`super::recovery`]). The replies change under the pane's lock only.
#[derive(Debug, Default)]
pub struct Outlet {
    alias_key: Mutex<Option<crate::protocol::ClipboardAlias>>,
    sequence: Mutex<Sequence>,
    armed: Mutex<Option<Armed>>,
    dark: AtomicBool,
    writes: Mutex<vt::DeferredClipboardWrites>,
    paste: Mutex<Option<Vec<u8>>>,
    reported: Mutex<Reported>,
}

/// The title and the directory that the program last reported. A full reset empties both in the terminal and tells no
/// client, so the server's terminal gets them back ([`State::put_back_reported`]): each snapshot and handoff reads them
/// there.
#[derive(Debug, Default)]
struct Reported {
    title: String,
    pwd: String,
    /// The terminal holds something else.
    lost: bool,
    /// The terminal was reset, which also dropped the parts of an image that came so far.
    reset: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Outlet {
    pub(in crate::server) fn alias_key(&self) -> crate::protocol::ClipboardAlias {
        let mut key = lock(&self.alias_key);
        key.get_or_insert_with(|| crate::protocol::ClipboardAlias(uuid::Uuid::new_v4().simple().to_string()))
            .clone()
    }
    /// Take the title and the directory of `terminal`, which another server filled, as the last reported ones.
    pub(in crate::server) fn adopt_reported(&self, terminal: &vt::Terminal) {
        self.report_title(&terminal.title());
        lock(&self.reported).pwd = terminal.pwd();
    }
    fn terminal_reset(&self) {
        let mut reported = lock(&self.reported);
        (reported.lost, reported.reset) = (true, true);
    }
    /// A role report or a link notice is no title of the program.
    fn report_title(&self, title: &str) {
        let mut reported = lock(&self.reported);
        if is_notice(title) {
            reported.lost = true;
        } else {
            title.clone_into(&mut reported.title);
        }
    }
    pub(in crate::server) fn set_alias_key(&self, key: Option<crate::protocol::ClipboardAlias>) {
        *lock(&self.alias_key) = key;
    }
    fn native_alias(&self, pw: &[u8]) -> Option<crate::protocol::ClipboardAlias> {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        if pw.is_empty() || pw.len() > 128 {
            return None;
        }
        let mut hash = Sha256::new();
        hash.update(self.alias_key().0.as_bytes());
        hash.update(pw);
        Some(crate::protocol::ClipboardAlias(
            base64::engine::general_purpose::STANDARD.encode(hash.finalize()),
        ))
    }

    /// The replies ready to be written to the program, in order, taken. The pane's replies helper is the only one that
    /// takes them, and writes each batch before it takes the next, so they reach the program in the order they were
    /// made ready.
    pub fn take(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut lock(&self.sequence).ready)
    }

    /// The replies ready to be written, in order, left in place: what an update handoff carries to the new server,
    /// which writes them first, while this one keeps them for a rollback.
    #[must_use]
    pub fn ready_replies(&self) -> Vec<Vec<u8>> {
        lock(&self.sequence).ready.clone()
    }

    /// Whether replies are ready to be written.
    #[must_use]
    pub fn ready(&self) -> bool {
        !lock(&self.sequence).ready.is_empty()
    }

    /// Queue `data` for the program, behind every Kitty barrier waiting.
    pub fn push(&self, data: &[u8]) {
        lock(&self.sequence).push(data);
    }

    /// Queue a client's `input` behind the replies that wait for a Kitty barrier, so the program reads it after them,
    /// as from one terminal; `false`, with nothing queued, when no reply waits. Input past [`HELD_LIMIT`] alone ends
    /// the waiting barriers and is not queued: the caller writes it after the replies, as the PTY admits it.
    pub fn hold_input(&self, input: &[u8]) -> bool {
        let mut sequence = lock(&self.sequence);
        if sequence.held == 0 {
            return false;
        }
        if input.len() > HELD_LIMIT {
            sequence.end(|_| true);
            return false;
        }
        let discard = std::mem::replace(&mut sequence.discard, false);
        sequence.push(input);
        sequence.discard = discard;
        true
    }

    /// Drop the replies queued from now on (`true`), or queue them again (`false`).
    pub fn discard(&self, discard: bool) {
        lock(&self.sequence).discard = discard;
    }

    /// Hold the replies queued from now on behind `barrier`, until it ends.
    fn open(&self, barrier: Barrier) {
        let mut sequence = lock(&self.sequence);
        if sequence.barriers.len() >= BARRIER_LIMIT {
            tracing::warn!("too many Kitty barriers wait; they end empty");
            sequence.end(|_| true);
        }
        sequence.barriers.push_back(barrier);
    }

    /// End the barrier `id`, sent to `client` in its epoch `epoch`, with the owner's `answers`; whether it waited.
    fn complete(&self, id: u64, client: ClientId, epoch: u64, answers: Vec<u8>) -> bool {
        let mut sequence = lock(&self.sequence);
        let Some(barrier) = sequence.barriers.iter_mut().find(|barrier| {
            barrier.id == id && barrier.client == client && barrier.epoch == epoch && barrier.answers.is_none()
        }) else {
            return false;
        };
        barrier.answers = Some(answers);
        sequence.drain();
        true
    }

    /// End the waiting barriers empty: every one (`None`), or those sent to `client`.
    fn end(&self, client: Option<ClientId>) {
        lock(&self.sequence).end(|barrier| client.is_none_or(|client| barrier.client == client));
    }

    /// End the waiting barriers whose time is up at `now`, empty.
    fn expire(&self, now: Instant) {
        lock(&self.sequence).end(|barrier| barrier.deadline <= now);
    }

    /// When the next waiting barrier is to end; `None` with none waiting.
    fn deadline(&self) -> Option<Instant> {
        lock(&self.sequence)
            .barriers
            .iter()
            .filter(|barrier| barrier.answers.is_none())
            .map(|barrier| barrier.deadline)
            .min()
    }

    /// The appearance a colour scheme query is answered with from now on.
    pub fn set_scheme(&self, scheme: ColorScheme) {
        self.dark.store(scheme == ColorScheme::Dark, Ordering::Release);
    }

    fn scheme(&self) -> vt::ColorScheme {
        if self.dark.load(Ordering::Acquire) {
            vt::ColorScheme::Dark
        } else {
            vt::ColorScheme::Light
        }
    }

    /// Serve a clipboard read from the answer armed for it: only the read it was armed for (the same clipboard; a
    /// list-only answer never serves contents), once; with nothing armed (a read the scanner did not see), denied.
    #[cfg(test)]
    fn answer(&self, request: &vt::ClipboardReadRequest<'_>) -> vt::ClipboardReadReply {
        self.answer_reply(request).0
    }

    fn answer_reply(&self, request: &vt::ClipboardReadRequest<'_>) -> (vt::ClipboardReadReply, bool) {
        let Some(armed) = lock(&self.armed).take() else {
            return (vt::ClipboardReadReply::Denied, false);
        };
        if armed.location != request.location
            || armed.pw != request.pw
            || (armed.scope == ReadScope::ListOnly && !request.mimes.is_empty())
        {
            return (vt::ClipboardReadReply::Denied, false);
        }
        let (contents, available, remember) = match armed.answer {
            Answer::Text(text) => {
                let contents: Vec<_> = text
                    .into_iter()
                    .map(|text| crate::protocol::ClipboardRepresentation {
                        mime: TEXT.into(),
                        data: text.into_bytes(),
                    })
                    .collect();
                let available = contents.iter().map(|content| content.mime.clone()).collect();
                (contents, available, false)
            }
            Answer::Mime {
                contents,
                available,
                remember,
                status: crate::protocol::ClipboardStatus::Success,
            } => (contents, available, remember),
            Answer::Mime { status, .. } => {
                return (
                    match status {
                        crate::protocol::ClipboardStatus::Unsupported => vt::ClipboardReadReply::Unsupported,
                        crate::protocol::ClipboardStatus::Busy => vt::ClipboardReadReply::Busy,
                        crate::protocol::ClipboardStatus::IoError => vt::ClipboardReadReply::IoError,
                        _ => vt::ClipboardReadReply::Denied,
                    },
                    false,
                );
            }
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
}

/// The server terminal's effects: its answers go to the program (but its Kitty graphics answers, which the reply
/// owner's terminal gives), with Ghostty's identity; everything else is the clients' to show.
#[derive(Debug)]
pub struct ServerEffects {
    outlet: Arc<Outlet>,
    xtversion: String,
}

impl ServerEffects {
    #[must_use]
    pub fn new(outlet: Arc<Outlet>) -> Self {
        Self {
            outlet,
            xtversion: format!("ghostty {}", vt::version()),
        }
    }
}

impl vt::Effects for ServerEffects {
    fn reset(&mut self) {
        self.outlet.set_alias_key(None);
        self.outlet.terminal_reset();
    }

    fn title_changed(&mut self, title: &str) {
        self.outlet.report_title(title);
    }

    fn pwd_changed(&mut self, pwd: &str) {
        pwd.clone_into(&mut lock(&self.outlet.reported).pwd);
    }

    fn write_pty(&mut self, data: &[u8]) {
        if let Some(paste) = lock(&self.outlet.paste).as_mut() {
            paste.extend_from_slice(data);
            return;
        }
        if lock(&self.outlet.writes).intercept(data) {
            return;
        }
        // Ghostty writes each Kitty answer alone (`stream_terminal.zig` `apcEnd`)
        if !data.starts_with(KITTY_ANSWER) {
            self.outlet.push(data);
        }
    }

    fn clipboard_read_reply(&mut self, request: &vt::ClipboardReadRequest<'_>) -> (vt::ClipboardReadReply, bool) {
        self.outlet.answer_reply(request)
    }

    /// Keep owned MIME data for native-write delegation. Deny only inside C; its acknowledgement
    /// is captured by `write_pty` and completed later by the elected owner, outside the terminal lock.
    fn clipboard_write(&mut self, request: &vt::ClipboardWriteRequest<'_>) -> vt::ClipboardWriteResult {
        lock(&self.outlet.writes).capture(request);
        vt::ClipboardWriteResult::Denied
    }

    fn device_attributes(&mut self) -> Option<vt::DeviceAttributes> {
        Some(device_attributes())
    }

    fn xtversion(&mut self) -> Option<&str> {
        Some(&self.xtversion)
    }

    fn color_scheme(&mut self) -> Option<vt::ColorScheme> {
        Some(self.outlet.scheme())
    }
}

/// Whether `data` is one or more whole Kitty graphics answers (`ESC _ G … ESC \`), the only replies a client sends.
#[must_use]
pub fn is_kitty_reply(data: &[u8]) -> bool {
    let mut rest = data;
    while !rest.is_empty() {
        let Some(body) = rest.strip_prefix(KITTY_ANSWER) else {
            return false;
        };
        // an APC ends at its first ESC, which must be ST's
        let Some(end) = body.iter().position(|byte| *byte == 0x1b) else {
            return false;
        };
        if body.get(end + 1) != Some(&b'\\') {
            return false;
        }
        rest = &body[end + 2..];
    }
    !data.is_empty()
}

/// The selection an OSC 52 read names for `location`.
fn selection(location: vt::ClipboardLocation) -> &'static str {
    match location {
        vt::ClipboardLocation::Standard => "c",
        vt::ClipboardLocation::Selection => "s",
        vt::ClipboardLocation::Primary => "p",
    }
}

/// A clipboard read waiting for its answer.
#[derive(Debug, Clone)]
struct Pending {
    id: u64,
    /// The client it was sent to.
    client: ClientId,
    /// That client's epoch then.
    epoch: u64,
    read: ReadCandidate,
    pw: Vec<u8>,
    write: Option<vt::PendingClipboardWrite>,
    deadline: Instant,
    /// The owner changed, or the client fell behind: denied by the helper thread.
    cancelled: bool,
}

/// The pane's replies: who owns them, its facts, and the clipboard read waiting for an answer with the output held
/// behind it.
#[derive(Debug)]
pub struct Replies {
    paste_bridges: Vec<bridge::PasteBridge>,
    outlet: Arc<Outlet>,
    /// Wakes the helper thread; waited on with the pane's lock.
    timer: Arc<Condvar>,
    owner: Option<ClientId>,
    /// The session's reply-ownership changes, wrapping.
    generation: u32,
    metadata: HashMap<ClientId, ReplyMetadata>,
    /// The `cursor-style-blink` of each client whose user set one.
    cursor_blinks: HashMap<ClientId, bool>,
    /// What the terminal answers with now.
    facts: Facts,
    scanner: vt::Scanner,
    /// Payload classification at the terminal position (the consent scanner can look ahead).
    pub(super) graphics: vt::Scanner,
    /// The images that the program sent only the first parts of so far.
    pub(super) uploads: Uploads,
    /// While a read waits: its dispatch byte, then the output read after it.
    parked: Vec<u8>,
    pending: Option<Pending>,
    /// A scanned read waiting for earlier captured writes, with its metadata retained until dispatch.
    deferred_read: Option<(ReadCandidate, vt::ClipboardReadDetails, bool)>,
    next_id: u64,
    writes: VecDeque<vt::PendingClipboardWrite>,
    /// The first queued write's bound while its owner awaits resync, before it can be delegated.
    overflow_deadline: Option<Instant>,
    /// Owner pruning during a feed must not resume output or publish an unfinished write capture.
    feeding: bool,
    /// A clear waits for a point of the program's output where it can be done ([`super::pane::Pane::clear`]).
    clear_due: Option<Clear>,
    /// The images of the last feed are still to be bounded ([`State::bound_images_if_due`]).
    bound_due: bool,
    /// The program ended: every read is denied without asking, and no Kitty barrier opens.
    denied: bool,
    /// How long a clipboard read waits for the owner's answer.
    wait: Duration,
    /// How long a Kitty barrier waits for the owner's completion.
    kitty_wait: Duration,
}

impl Replies {
    /// The replies of a session whose creator `creator` owns them with `metadata`; the terminal answers with
    /// [`Replies::facts`]. A clipboard read waits `waits.0` for the owner's answer, a Kitty barrier `waits.1`.
    #[must_use]
    pub fn new(
        outlet: Arc<Outlet>,
        timer: Arc<Condvar>,
        creator: ClientId,
        metadata: ReplyMetadata,
        waits: (Duration, Duration),
    ) -> Self {
        Self::with_owner(outlet, timer, Some((creator, metadata)), waits)
    }

    /// The replies of a session no client owns yet (one an update handoff brought over, whose clients reattach): the
    /// terminal answers with the stable defaults and the last known cell size, `cell`, until a client attaches and owns
    /// them. A clipboard read waits `waits.0` for the owner's answer, a Kitty barrier `waits.1`.
    #[must_use]
    pub fn ownerless(
        outlet: Arc<Outlet>,
        timer: Arc<Condvar>,
        (cell_width_px, cell_height_px): (u32, u32),
        waits: (Duration, Duration),
    ) -> Self {
        let mut replies = Self::with_owner(outlet, timer, None, waits);
        replies.facts.cell_width_px = cell_width_px;
        replies.facts.cell_height_px = cell_height_px;
        replies
    }

    /// The replies owned by `owner` with its metadata, or by no client.
    fn with_owner(
        outlet: Arc<Outlet>,
        timer: Arc<Condvar>,
        owner: Option<(ClientId, ReplyMetadata)>,
        (wait, kitty_wait): (Duration, Duration),
    ) -> Self {
        let facts = Facts::of(owner.as_ref().map(|(_, metadata)| metadata));
        outlet.set_scheme(facts.color_scheme);
        Self {
            paste_bridges: Vec::new(),
            outlet,
            timer,
            owner: owner.as_ref().map(|(client, _)| *client),
            generation: 1,
            metadata: owner.into_iter().collect(),
            cursor_blinks: HashMap::new(),
            facts,
            scanner: vt::Scanner::default(),
            graphics: vt::Scanner::default(),
            uploads: Uploads::default(),
            parked: Vec::new(),
            pending: None,
            deferred_read: None,
            next_id: 1,
            writes: VecDeque::new(),
            overflow_deadline: None,
            feeding: false,
            clear_due: None,
            bound_due: false,
            denied: false,
            wait,
            kitty_wait,
        }
    }

    #[must_use]
    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    #[must_use]
    pub fn owner(&self) -> Option<ClientId> {
        self.owner
    }

    #[must_use]
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The output held behind a waiting read.
    #[must_use]
    pub fn parked(&self) -> usize {
        self.parked.len()
    }

    /// When a clipboard request or overflow wait is to be denied, or the next Kitty barrier to end.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        [
            self.pending.as_ref().map(|pending| pending.deadline),
            self.overflow_deadline,
            self.outlet.deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Whether the waiting read is to be denied now.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.cancelled || pending.deadline <= now)
    }

    /// Seed classification from bytes already fed to, or restored in, the terminal. Never replays the terminal.
    pub fn observe(&mut self, bytes: &[u8]) {
        follow(&mut self.scanner, bytes);
        follow(&mut self.graphics, bytes);
    }

    /// Printed bytes already passed the terminal and graphics classifier, without clipboard consent.
    pub(super) fn observe_print(&mut self, bytes: &[u8]) {
        follow(&mut self.scanner, bytes);
    }

    fn cancel(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.cancelled = true;
            self.timer.notify_all();
        }
    }
}

/// Advance a classifier through all bytes, ignoring reads that must not be delegated on this path.
fn follow(scanner: &mut vt::Scanner, mut bytes: &[u8]) {
    while let Some((at, _)) = scanner.find(bytes) {
        bytes = &bytes[at + 1..];
    }
}

impl State {
    pub(super) fn paste_client(&self, client: ClientId, epoch: u64) -> bool {
        self.clients.epoch(client) == Some(epoch) && self.clients.overflowed(client) == Some(false)
    }
    pub(super) fn paste_bytes(
        &mut self,
        contents: &[vt::ClipboardContent],
        text_source: bool,
        selection: &str,
        allow_unsafe: bool,
    ) -> Option<Vec<u8>> {
        let outlet = &self.replies.outlet;
        *lock(&outlet.paste) = Some(Vec::new());
        let result = self.terminal.paste_contents(
            contents,
            if text_source {
                vt::PasteSource::Text
            } else {
                vt::PasteSource::Clipboard
            },
            match selection {
                "s" => vt::ClipboardLocation::Selection,
                "p" => vt::ClipboardLocation::Primary,
                _ => vt::ClipboardLocation::Standard,
            },
            allow_unsafe,
        );
        let bytes = lock(&outlet.paste).take().unwrap_or_default();
        matches!(result, Ok(vt::PasteOutcome::Written)).then_some(bytes)
    }

    /// A slice of a read of the PTY: held behind a waiting read, else fed to the terminal and the clients up to the
    /// next clipboard read, which is delegated. Reads pause while [`PARK_HIGH`] bytes or more are held.
    pub(super) fn take_output(&mut self, bytes: &[u8], pause: &ReadPause) {
        if self.replies.pending.is_some() || !self.replies.writes.is_empty() {
            self.replies.parked.extend_from_slice(bytes);
        } else {
            self.pump(bytes);
        }
        if self.replies.parked.len() >= PARK_HIGH {
            pause.pause();
        }
    }

    /// Feed `bytes` up to the next clipboard read the owner is to answer, answering the others (denied) at once;
    /// the dispatch byte of a delegated one and everything after it are held. A Kitty graphics command opens a barrier
    /// right after the byte that runs it.
    fn pump(&mut self, mut bytes: &[u8]) {
        while let Some((at, read)) = self.replies.scanner.find(bytes) {
            self.feed(&bytes[..at], false);
            let (byte, rest) = (bytes[at], &bytes[at + 1..]);
            if read.scope == ReadScope::Write {
                self.feed(&[byte], false);
                if self.delegate_writes() {
                    self.replies.parked.extend_from_slice(rest);
                    return;
                }
                bytes = rest;
                continue;
            }
            let details = self.replies.scanner.read_details();
            let kitty = self.replies.scanner.kitty_clipboard();
            if self.delegate_writes() {
                // The prefix may have committed legacy writes. Keep this read until they complete.
                self.replies.deferred_read = Some((read, details, kitty));
                self.replies.parked.push(byte);
                self.replies.parked.extend_from_slice(rest);
                return;
            }
            let pw = details.pw.clone();
            if let Some(answer) = self.delegate(read, details, kitty) {
                self.dispatch(byte, read, answer, pw);
                bytes = rest;
            } else {
                self.replies.parked.push(byte);
                self.replies.parked.extend_from_slice(rest);
                return;
            }
        }
        self.feed(bytes, false);
        self.delegate_writes();
    }

    /// The output fed so far ended with a Kitty graphics command, which the reply owner's terminal answers: a barrier
    /// sent to it, after that output, behind which the server's replies to what follows wait for its answers (dropped
    /// when `discard`). None while no owner shows Kitty graphics, the owner would not get it before its resync, or
    /// once the program ended.
    pub(super) fn barrier(&mut self, discard: bool) {
        let replies = &mut self.replies;
        let shows = |owner: &ClientId| replies.metadata.get(owner).is_some_and(|m| m.kitty_graphics);
        let Some(client) = replies.owner.filter(|owner| !replies.denied && shows(owner)) else {
            return;
        };
        let id = replies.next_id;
        replies.next_id += 1;
        let Some(epoch) = self.clients.barrier(client, id) else {
            return;
        };
        self.replies.outlet.open(Barrier {
            id,
            client,
            epoch,
            deadline: Instant::now() + self.replies.kitty_wait,
            discard,
            answers: None,
            held: Vec::new(),
        });
        self.replies.timer.notify_all();
    }

    /// The client `client`'s completion of the Kitty barrier `id`, sent in its epoch `epoch`, with its terminal's
    /// `answers`: taken, ending the barrier, only when that barrier was sent to it in that epoch, still waits, and the
    /// client has not fallen behind since; answers that are not whole Kitty answers ([`is_kitty_reply`]) end it empty
    /// and are dropped. Whether they were taken.
    pub(super) fn complete(&mut self, client: ClientId, id: u64, epoch: u64, answers: &[u8]) -> bool {
        if self.clients.epoch(client) != Some(epoch) || self.clients.overflowed(client) != Some(false) {
            return false;
        }
        if !answers.is_empty() && !is_kitty_reply(answers) {
            self.replies.outlet.complete(id, client, epoch, Vec::new());
            return false;
        }
        self.replies.outlet.complete(id, client, epoch, answers.to_vec())
    }

    /// Deny clipboard requests and overflow waits due at `now`, and end expired Kitty barriers empty.
    pub(super) fn expire(&mut self, now: Instant) {
        if self.replies.due(now) {
            self.settle(Answer::Denied);
        }
        if self.replies.overflow_deadline.is_some_and(|deadline| deadline <= now) {
            self.replies.overflow_deadline = None;
            while let Some(write) = self.replies.writes.pop_front() {
                self.deny_write(write);
            }
            self.resume_clipboards();
        }
        self.replies.outlet.expire(now);
    }

    /// Clear the terminal now, or at the next point of the output where that can be done ([`super::pane::Pane::clear`]).
    pub(super) fn clear(&mut self, clear: Clear) {
        self.replies.clear_due = self.replies.clear_due.max(Some(clear));
        self.feed(b"", false);
    }

    /// The pending clear, where it can be done: that of the screen with the parser at ground, a reset wherever the
    /// clients can be told the sequence the parser stands in.
    fn clear_if_due(&mut self) {
        match self.replies.clear_due {
            Some(Clear::Screen) if self.terminal.at_ground() => self.clear_screen(),
            Some(Clear::Terminal) => {
                let Ok(reset) = snapshot::reset(&mut self.terminal, cfg!(windows)) else {
                    return;
                };
                self.replies.clear_due = None;
                self.replies.outlet.terminal_reset();
                self.put_back_reported();
                self.advance(&reset);
            }
            _ => {}
        }
    }

    /// Put the title and the directory that the program last reported back into the terminal, when it lost them. A reset
    /// also ends each image that the program sent only the first parts of.
    fn put_back_reported(&mut self) {
        let mut reported = lock(&self.replies.outlet.reported);
        if std::mem::take(&mut reported.reset) {
            self.replies.uploads = Uploads::default();
        }
        if !std::mem::take(&mut reported.lost) {
            return;
        }
        let title = self.terminal.set_title(&reported.title);
        if let Err(err) = title.and_then(|()| self.terminal.set_pwd(&reported.pwd)) {
            tracing::warn!(%err, "a live session's terminal lost its title or its directory at a reset");
        }
    }

    /// The clear of the screen, with the parser at ground; its input goes behind the replies made so far.
    fn clear_screen(&mut self) {
        self.replies.clear_due = None;
        let Some(input) = self.terminal.clear_screen() else {
            return;
        };
        // as the repaint does at the clients: it also drops the parts of an image that came so far
        self.terminal.vt_write(vt::KITTY_DELETE_ALL);
        self.replies.uploads.cleared();
        let shown = snapshot::repaint(&mut self.terminal).unwrap_or_else(|err| {
            tracing::warn!(%err, "a live session's clients show a blank screen after a clear");
            snapshot::BLANK.to_vec()
        });
        self.advance(&shown);
        if !input.is_empty() {
            self.replies.outlet.push(input);
        }
    }

    /// Feed each prefix once, forwarding its output before opening its Kitty barrier. Ghostty alone decides the
    /// boundaries and whether the command ran; the scanner identifies its first payload byte and keeps its control data.
    /// A pending clear is done at the first point where it can be, and so is the bound of the images.
    #[expect(
        clippy::expect_used,
        reason = "live handle, slice and nonempty flags satisfy the C argument contract"
    )]
    pub(super) fn feed(&mut self, mut bytes: &[u8], discard: bool) {
        self.replies.feeding = true;
        loop {
            self.clear_if_due();
            self.bound_images_if_due(false);
            if bytes.is_empty() {
                break;
            }
            let mut boundaries = Boundaries::APC_END;
            boundaries.set(
                Boundaries::GROUND,
                self.replies.clear_due.is_some() || self.replies.bound_due,
            );
            let stop = self
                .terminal
                .vt_write_more_until(bytes, boundaries)
                .expect("a live terminal and nonempty flags satisfy write-until's argument contract");
            self.put_back_reported();
            let (chunk, rest) = bytes.split_at(stop.consumed);
            let kitty = if stop.reached.contains(Boundaries::APC_END) {
                follow(&mut self.replies.graphics, &chunk[..chunk.len() - 1]);
                let kitty = self.replies.graphics.in_kitty_graphics()
                    && matches!(stop.end, Some(StringEnd::StEsc | StringEnd::StC1));
                follow(&mut self.replies.graphics, &chunk[chunk.len() - 1..]);
                kitty
            } else {
                follow(&mut self.replies.graphics, chunk);
                false
            };
            self.advance(chunk);
            if kitty {
                self.graphics_ran();
                self.bound_images_if_due(true);
                self.barrier(discard);
            }
            bytes = rest;
        }
        let mut writes = lock(&self.replies.outlet.writes);
        writes.finish_feed();
        if discard {
            self.replies.writes.extend(writes.take().into_iter().map(|mut write| {
                write.discard_reply = true;
                write
            }));
        }
        drop(writes);
        self.replies.feeding = false;
        self.replies.bound_due = true;
        self.bound_images_if_due(false);
    }

    /// Bounds the images of the feed before. In the middle of an image in parts this waits for the next place where the
    /// clients can be told that the parts are gone: at ground, or after a graphics command (`ran`).
    fn bound_images_if_due(&mut self, ran: bool) {
        let tell = self.replies.uploads.unfinished().contains(&true);
        if !self.replies.bound_due || (tell && !ran && !self.terminal.at_ground()) {
            return;
        }
        self.replies.bound_due = false;
        match self.terminal.bound_images() {
            Ok(false) => {}
            Ok(true) => {
                tracing::warn!("too many images in a live session: all of them go");
                self.images_dropped();
            }
            Err(err) => tracing::warn!(%err, "the images of a flood stay"),
        }
    }

    /// `chunk`, just written to the terminal, at the next offset for every client; the revision moves.
    pub(super) fn advance(&mut self, chunk: &[u8]) {
        let offset = self.offset;
        self.offset += chunk.len() as u64;
        self.revision = self.revision.wrapping_add(1);
        self.prune();
        self.clients.output(offset, chunk);
    }

    /// A read's dispatch byte, fed alone with `answer` armed for it, then disarmed whatever the terminal did.
    fn dispatch(&mut self, byte: u8, read: ReadCandidate, answer: Answer, pw: Vec<u8>) {
        *lock(&self.replies.outlet.armed) = Some(Armed {
            location: read.location,
            scope: read.scope,
            answer,
            pw,
        });
        self.feed(&[byte], false);
        if lock(&self.replies.outlet.armed).take().is_some() {
            tracing::debug!("a clipboard read candidate was not dispatched; its answer is dropped");
        }
    }

    /// Send `read` to its paste source, or the reply owner for ordinary reads. Wait for its answer (`None`),
    /// or deny at once when that client is absent or overflowed, or the program ended.
    fn delegate(&mut self, read: ReadCandidate, details: vt::ClipboardReadDetails, kitty: bool) -> Option<Answer> {
        let (paste_bridge, client) = match self.bridge_read(&details) {
            bridge::Read::Ordinary => (None, self.replies.owner),
            bridge::Read::Answer(answer) => return Some(answer),
            bridge::Read::Fetch { client, id } => (Some(id), Some(client)),
        };
        let replies = &mut self.replies;
        let Some(client) = client.filter(|_| !replies.denied) else {
            return Some(Answer::Denied);
        };
        let id = replies.next_id;
        replies.next_id += 1;
        let grants = self.terminal.clipboard_grants();
        let granted = read.scope == ReadScope::Data && lock(&grants).peek(&details.pw, vt::ClipboardDirection::Read);
        let request = if kitty {
            DelegatedRequest::ClipboardReadMime {
                bridge: paste_bridge,
                selection: selection(read.location).to_owned(),
                mimes: details.mimes,
                list: details.list,
                name: details.name,
                granted,
                can_remember: !details.pw.is_empty(),
            }
        } else {
            DelegatedRequest::ClipboardRead {
                selection: selection(read.location).to_owned(),
                list_only: read.scope == ReadScope::ListOnly,
            }
        };
        let alias = replies.outlet.native_alias(&details.pw);
        let Some(epoch) = self.clients.delegate(client, id, request, alias) else {
            return Some(Answer::Denied);
        };
        self.replies.pending = Some(Pending {
            id,
            client,
            epoch,
            read,
            pw: details.pw,
            write: None,
            deadline: Instant::now() + self.replies.wait,
            cancelled: false,
        });
        self.replies.timer.notify_all();
        None
    }

    pub(super) fn delegate_printed_writes(&mut self) {
        if self.replies.pending.is_none() {
            self.resume_clipboards();
        }
    }

    /// Resume queued native writes after resync or owner changes, then the saved read and later output.
    pub(super) fn resume_clipboards(&mut self) {
        if self.replies.pending.is_some() || self.delegate_writes() {
            return;
        }
        if let Some((read, details, kitty)) = self.replies.deferred_read.take() {
            let pw = details.pw.clone();
            let Some(answer) = self.delegate(read, details, kitty) else {
                return;
            };
            let parked = std::mem::take(&mut self.replies.parked);
            if let Some((&byte, rest)) = parked.split_first() {
                self.dispatch(byte, read, answer, pw);
                self.pump(rest);
            }
        } else {
            let parked = std::mem::take(&mut self.replies.parked);
            if !parked.is_empty() {
                self.pump(&parked);
            }
        }
    }

    /// Publish committed writes only after their ACK capture slot has been resolved; whether any request waits.
    fn delegate_writes(&mut self) -> bool {
        if self.replies.pending.is_some() {
            return true;
        }
        self.replies.writes.extend(lock(&self.replies.outlet.writes).take());
        while !self.replies.writes.is_empty() {
            // An overflow is temporary, but its writer may be stuck on a half-open connection indefinitely.
            if !self.replies.denied
                && self
                    .replies
                    .owner
                    .is_some_and(|owner| self.clients.overflowed(owner) == Some(true))
            {
                self.replies
                    .overflow_deadline
                    .get_or_insert_with(|| Instant::now() + self.replies.wait);
                self.replies.timer.notify_all();
                return true;
            }
            self.replies.overflow_deadline = None;
            let Some(write) = self.replies.writes.pop_front() else {
                break;
            };
            if write.origin == vt::ClipboardOrigin::Kitty && !write.discard_reply && !write.has_acknowledgement() {
                tracing::warn!("Kitty clipboard write has no acknowledgement template");
            }
            let id = self.replies.next_id;
            self.replies.next_id += 1;
            let request = DelegatedRequest::ClipboardWrite {
                selection: selection(write.location).into(),
                contents: write
                    .contents
                    .iter()
                    .map(|content| crate::protocol::ClipboardRepresentation {
                        mime: content.mime.clone(),
                        data: content.data.clone(),
                    })
                    .collect(),
                name: write.name.clone(),
                granted: write.granted,
                can_remember: write.can_remember,
                kitty: write.origin == vt::ClipboardOrigin::Kitty,
            };
            let owner = self.replies.owner.filter(|_| !self.replies.denied);
            if let Some((client, epoch)) = owner.and_then(|client| {
                self.clients
                    .delegate(client, id, request, self.replies.outlet.native_alias(&write.pw))
                    .map(|epoch| (client, epoch))
            }) {
                self.replies.pending = Some(Pending {
                    id,
                    client,
                    epoch,
                    read: ReadCandidate {
                        location: write.location,
                        scope: ReadScope::Write,
                    },
                    pw: Vec::new(),
                    write: Some(write),
                    deadline: Instant::now() + self.replies.wait,
                    cancelled: false,
                });
                self.replies.timer.notify_all();
                return true;
            }
            self.deny_write(write);
        }
        self.replies.overflow_deadline = None;
        false
    }

    fn deny_write(&self, write: vt::PendingClipboardWrite) {
        let grants = self.terminal.clipboard_grants();
        if let Some(bytes) = write.complete(vt::ClipboardWriteResult::Denied, false, &mut lock(&grants)) {
            self.replies.outlet.push(&bytes);
        }
    }

    /// End the waiting read with `answer`: its dispatch byte goes in with it, then the output held behind it, which
    /// may stop at the next read. Nothing when none waits.
    pub(super) fn settle(&mut self, answer: Answer) {
        let Some(pending) = self.replies.pending.take() else {
            return;
        };
        if let Some(mut write) = pending.write {
            let (status, remember) = match answer {
                Answer::Write { status, remember } => (crate::protocol::clipboard_engine_status(status), remember),
                _ => (vt::ClipboardWriteResult::Denied, false),
            };
            if status == vt::ClipboardWriteResult::Success {
                let written = Written::new(write.location, std::mem::take(&mut write.contents));
                self.recovery.completed(vec![written], self.offset);
            }
            let grants = self.terminal.clipboard_grants();
            if let Some(bytes) = write.complete(status, remember, &mut lock(&grants)) {
                self.replies.outlet.push(&bytes);
            }
            self.resume_clipboards();
        } else {
            let parked = std::mem::take(&mut self.replies.parked);
            if let Some((&byte, rest)) = parked.split_first() {
                self.dispatch(byte, pending.read, answer, pending.pw);
                self.pump(rest);
            }
        }
        self.replies.timer.notify_all();
    }

    /// The program ended: the waiting read and every later one are denied without asking, so its last output goes
    /// through, and the Kitty barriers end.
    pub(super) fn deny_from_now(&mut self) {
        self.replies.denied = true;
        self.settle(Answer::Denied);
        self.resume_clipboards();
        self.replies.outlet.end(None);
    }

    /// Before an update handoff's cut: the waiting read denied, with the output held behind it fed (any read in it
    /// denied too, without asking), and every Kitty barrier ended empty, so nothing waits on a client and every reply
    /// is ready ([`Outlet::ready_replies`]). Later reads are asked for again as before (a rollback keeps the session).
    pub(super) fn settle_for_handoff(&mut self) {
        let denied = std::mem::replace(&mut self.replies.denied, true);
        self.settle(Answer::Denied);
        self.resume_clipboards();
        self.replies.denied = denied;
        self.replies.outlet.end(None);
    }

    /// The answer the client `client` gave to the request `id` in its epoch `epoch`: taken, ending the waiting read,
    /// only when that read was sent to it in that epoch, still waits, and the client has not fallen behind since.
    pub(super) fn answer(&mut self, client: ClientId, id: u64, epoch: u64, answer: Answer) -> bool {
        let waits = self.replies.pending.as_ref().is_some_and(|pending| {
            pending.id == id && pending.client == client && pending.epoch == epoch && !pending.cancelled
        });
        if !waits || self.clients.epoch(client) != Some(epoch) || self.clients.overflowed(client) != Some(false) {
            return false;
        }
        self.settle(answer);
        true
    }

    /// The client `client` fell behind: a read waiting for its answer is denied (by the helper thread), and its Kitty
    /// barriers end empty, since the request and the barriers went with the output it was not sent.
    pub(super) fn fell_behind(&mut self, client: ClientId) {
        if self
            .replies
            .pending
            .as_ref()
            .is_some_and(|pending| pending.client == client)
        {
            self.replies.cancel();
        }
        self.replies.outlet.end(Some(client));
    }

    /// The facts of the client `client` (attached) for the replies; they count while it owns them. An owner that no
    /// longer shows Kitty graphics ends its barriers empty.
    pub(super) fn remember(&mut self, client: ClientId, metadata: ReplyMetadata) {
        self.remember_config(client, metadata, false);
    }

    /// A config reload reports even an unchanged scheme, but only for the reply owner.
    pub(super) fn reload_config(&mut self, client: ClientId, metadata: ReplyMetadata) {
        self.remember_config(client, metadata, true);
    }

    /// The `cursor-style-blink` of the client `client`'s user, which counts while it owns the replies. With `reload`,
    /// its user applied a config.
    pub(super) fn remember_blink(&mut self, client: ClientId, blink: Option<bool>, reload: bool) {
        if self.lead.role(client).is_none() {
            return;
        }
        match blink {
            Some(blink) => self.replies.cursor_blinks.insert(client, blink),
            None => self.replies.cursor_blinks.remove(&client),
        };
        self.apply_facts(false);
        if reload
            && self.replies.owner == Some(client)
            && let Err(err) = self.terminal.follow_blink(blink, true)
        {
            tracing::warn!(%err, "the session's terminal did not take the blink of the reply owner's cursor");
        }
    }

    fn remember_config(&mut self, client: ClientId, metadata: ReplyMetadata, reload: bool) {
        if self.lead.role(client).is_none() {
            return;
        }
        if !metadata.kitty_graphics {
            self.replies.outlet.end(Some(client));
        }
        self.replies.metadata.insert(client, metadata);
        self.apply_facts(reload && self.replies.owner == Some(client));
    }

    /// The client `id` just attached: told it does not own the replies, unless it does and was told so.
    pub(super) fn introduce(&mut self, id: ClientId) {
        if self.replies.owner != Some(id) {
            self.clients.reply_owner(id, false, self.replies.generation);
        }
    }

    /// After a change of the lead: the reply owner it makes, told (the leaving owner and the new one), its facts
    /// applied, a waiting read denied (by the helper thread) and the Kitty barriers ended empty when the owner
    /// changed; the facts of clients gone forgotten.
    pub(super) fn refresh_owner(&mut self) {
        let lead = &self.lead;
        self.replies.metadata.retain(|id, _| lead.role(*id).is_some());
        self.replies.cursor_blinks.retain(|id, _| lead.role(*id).is_some());
        let owner = self.lead.reply_owner();
        if owner != self.replies.owner {
            let generation = self.replies.generation.wrapping_add(1);
            self.replies.generation = generation;
            if let Some(old) = self.replies.owner {
                self.clients.reply_owner(old, false, generation);
            }
            if let Some(new) = owner {
                self.clients.reply_owner(new, true, generation);
            }
            self.replies.owner = owner;
            self.replies.cancel();
            self.replies.outlet.end(None);
            self.replies.timer.notify_all();
        }
        self.apply_facts(false);
        // advance -> prune -> tell can arrive here before feed has finished capturing the current write.
        // Its caller will delegate after the feed; resuming here would re-enter the outer pump.
        if !self.replies.feeding {
            self.resume_clipboards();
        }
    }

    /// The owner's facts onto the terminal when they changed, or on the reply owner's config reload (`reload`), which
    /// reapplies them even when unchanged; a program that asked for colour scheme reports (mode 2031) gets one when
    /// the appearance changed, as Ghostty's surface sends it, and on every such reload even for an unchanged scheme
    /// (Ghostty Termio.changeConfig, #14834). The cell size waits for [`State::size_terminal`].
    fn apply_facts(&mut self, reload: bool) {
        let owner = self.replies.owner.and_then(|id| self.replies.metadata.get(&id));
        let facts = Facts {
            cell_width_px: self.replies.facts.cell_width_px,
            cell_height_px: self.replies.facts.cell_height_px,
            cursor_blink: self
                .replies
                .owner
                .and_then(|id| self.replies.cursor_blinks.get(&id).copied()),
            ..Facts::of(owner)
        };
        if facts == self.replies.facts && !reload {
            return;
        }
        let old = std::mem::replace(&mut self.replies.facts, facts);
        let facts = &self.replies.facts;
        if let Err(err) = facts.apply(&mut self.terminal, Some(&old)) {
            tracing::warn!(%err, "the reply owner's facts were not all applied to the session's terminal");
        }
        if old.color_scheme != facts.color_scheme {
            self.replies.outlet.set_scheme(facts.color_scheme);
        }
        // Ghostty Termio.changeConfig (#14834): use the existing outbound queue under the terminal lock;
        // posting back to the IO thread's mailbox could block its only reader.
        if (reload || old.color_scheme != facts.color_scheme) && self.terminal.mode(vt::Mode::COLOR_SCHEME_REPORT) {
            self.replies.outlet.push(scheme(facts.color_scheme).report());
        }
        self.replies.timer.notify_all();
    }

    /// Give the terminal the session's grid and the cell size of the client the lead makes the reply owner (the last
    /// known one when it has none) in one resize: each resize is a report to a program with mode 2048.
    pub(super) fn size_terminal(&mut self) {
        let facts = &mut self.replies.facts;
        let last = (facts.cell_width_px, facts.cell_height_px);
        let owner = self.lead.reply_owner().and_then(|id| self.replies.metadata.get(&id));
        let (width, height) = owner
            .map(|metadata| (metadata.cell_width_px, metadata.cell_height_px))
            .filter(|(width, height)| *width != 0 && *height != 0)
            .unwrap_or(last);
        if self.terminal_grid == self.size && (width, height) == last {
            return;
        }
        if let Err(err) = self.terminal.resize(self.size.cols, self.size.rows, width, height) {
            tracing::warn!(%err, "resizing the session's terminal failed");
        }
        self.terminal_grid = self.size;
        (facts.cell_width_px, facts.cell_height_px) = (width, height);
    }
}

#[cfg(test)]
mod tests {
    use vt::Effects as _;

    use super::*;

    #[test]
    fn a_reply_is_whole_kitty_answers_and_nothing_else() {
        assert!(is_kitty_reply(b"\x1b_Gi=1;OK\x1b\\"));
        assert!(is_kitty_reply(b"\x1b_Gi=1;OK\x1b\\\x1b_Gi=2;ENOENT:gone\x1b\\"));
        for refused in [
            &b""[..],
            b"\x1b_Gi=1;OK",
            b"\x1b_Gi=1;OK\x1b",
            b"\x1b_Gi=1;O\x1bK\x1b\\",
            b"\x1b_Gi=1;OK\x1b\\typed",
            b"\x1b]52;c;?\x07",
            b"\x1b[c",
            b"\x1b_25a1;s\x1b\\",
        ] {
            assert!(!is_kitty_reply(refused), "{refused:?}");
        }
    }

    #[test]
    fn the_facts_are_the_owners_over_the_defaults() {
        let defaults = Facts::of(None);
        assert_eq!(defaults, Facts::default());
        assert_eq!(defaults.foreground, engine(DEFAULT_FOREGROUND));
        assert_eq!(defaults.background, engine(DEFAULT_BACKGROUND));
        assert_eq!((defaults.cursor, defaults.palette.is_none()), (None, true));
        assert_eq!((defaults.cell_width_px, defaults.cell_height_px), (0, 0));
        assert_eq!(defaults.color_scheme, DEFAULT_COLOR_SCHEME);
        let red = Rgb { r: 0xff, g: 0, b: 0 };
        let mut metadata = ReplyMetadata {
            background: Some(red),
            palette: vec![red; 255],
            cell_width_px: 8,
            cell_height_px: 17,
            color_scheme: Some(ColorScheme::Dark),
            ..ReplyMetadata::default()
        };
        let facts = Facts::of(Some(&metadata));
        assert_eq!(facts.foreground, engine(DEFAULT_FOREGROUND), "left out: the default");
        assert_eq!(facts.background, engine(red));
        assert!(facts.palette.is_none(), "a palette of 255 entries counts as none");
        assert_eq!((facts.cell_width_px, facts.cell_height_px), (8, 17));
        assert_eq!(facts.color_scheme, ColorScheme::Dark);
        metadata.palette.push(red);
        assert_eq!(
            Facts::of(Some(&metadata)).palette.map(|palette| palette[255]),
            Some(engine(red))
        );
    }

    #[test]
    fn the_terminal_answers_with_the_facts_applied() {
        let mut terminal = vt::Terminal::new(80, 24).unwrap();
        let facts = Facts::of(Some(&ReplyMetadata {
            foreground: Some(Rgb { r: 1, g: 2, b: 3 }),
            ..ReplyMetadata::default()
        }));
        facts.apply(&mut terminal, None).unwrap();
        let colors = terminal.default_colors();
        assert_eq!(colors.foreground, Some(vt::Rgb::new(1, 2, 3)));
        assert_eq!(colors.background, Some(engine(DEFAULT_BACKGROUND)));
        assert_eq!(colors.cursor, None);
        let outlet = Arc::new(Outlet::default());
        terminal
            .set_effects(Box::new(ServerEffects::new(Arc::clone(&outlet))))
            .unwrap();
        terminal.vt_write(b"\x1b]10;?\x1b\\");
        assert_eq!(outlet.take(), [b"\x1b]10;rgb:0101/0202/0303\x1b\\".to_vec()]);
        Facts::default().apply(&mut terminal, Some(&facts)).unwrap();
        assert_eq!(terminal.default_colors().foreground, Some(engine(DEFAULT_FOREGROUND)));
    }

    #[test]
    fn the_server_drops_its_own_kitty_answers_and_keeps_the_rest() {
        let outlet = Arc::new(Outlet::default());
        let mut effects = ServerEffects::new(Arc::clone(&outlet));
        effects.write_pty(b"\x1b_Gi=1;OK\x1b\\");
        effects.write_pty(b"\x1b[?62;22;52c");
        effects.write_pty(b"\x1b_25a1;s;fmt=\x1b\\");
        assert_eq!(
            outlet.take(),
            [b"\x1b[?62;22;52c".to_vec(), b"\x1b_25a1;s;fmt=\x1b\\".to_vec()]
        );
        assert_eq!(effects.device_attributes().map(|da| da.conformance_level), Some(62));
        assert_eq!(effects.color_scheme(), Some(vt::ColorScheme::Light));
        outlet.set_scheme(ColorScheme::Dark);
        assert_eq!(effects.color_scheme(), Some(vt::ColorScheme::Dark));
        assert!(
            effects
                .xtversion()
                .is_some_and(|version| version.starts_with("ghostty "))
        );
    }

    fn barrier(id: u64, client: ClientId, deadline: Instant) -> Barrier {
        Barrier {
            id,
            client,
            epoch: 1,
            deadline,
            discard: false,
            answers: None,
            held: Vec::new(),
        }
    }

    fn chunks(list: &[&[u8]]) -> Vec<Vec<u8>> {
        list.iter().map(|chunk| chunk.to_vec()).collect()
    }

    #[test]
    fn replies_wait_behind_barriers_and_go_in_order_once_those_before_them_ended() {
        let outlet = Outlet::default();
        let later = Instant::now() + Duration::from_secs(60);
        outlet.push(b"a");
        outlet.open(barrier(1, 7, later));
        outlet.push(b"b");
        outlet.open(barrier(2, 7, later));
        outlet.push(b"c");
        assert_eq!(outlet.take(), chunks(&[b"a"]));
        assert_eq!(outlet.deadline(), Some(later));
        // the second ends first: kept until the first ends
        assert!(outlet.complete(2, 7, 1, b"K2".to_vec()));
        assert!(!outlet.ready());
        // another client's, another epoch's, an unknown barrier's, a second completion: refused
        assert!(!outlet.complete(1, 8, 1, Vec::new()));
        assert!(!outlet.complete(1, 7, 2, Vec::new()));
        assert!(!outlet.complete(3, 7, 1, Vec::new()));
        assert!(!outlet.complete(2, 7, 1, Vec::new()));
        assert!(outlet.complete(1, 7, 1, b"K1".to_vec()));
        assert_eq!(outlet.take(), chunks(&[b"K1", b"b", b"K2", b"c"]));
        assert_eq!(outlet.deadline(), None);
    }

    #[test]
    fn a_printed_commands_answers_and_a_prints_replies_are_dropped() {
        let outlet = Outlet::default();
        let later = Instant::now() + Duration::from_secs(60);
        // an empty completion adds nothing; a printed command's answers are dropped
        let mut printed = barrier(3, 7, later);
        printed.discard = true;
        outlet.open(printed);
        outlet.push(b"d");
        outlet.open(barrier(4, 7, later));
        assert!(outlet.complete(3, 7, 1, b"K3".to_vec()));
        assert!(outlet.complete(4, 7, 1, Vec::new()));
        assert_eq!(outlet.take(), chunks(&[b"d"]));
        // replies discarded meanwhile are never queued
        outlet.discard(true);
        outlet.push(b"printed");
        outlet.discard(false);
        assert!(!outlet.ready());
    }

    #[test]
    fn input_waits_behind_held_replies_alone_and_a_prints_discard_keeps_it() {
        let outlet = Outlet::default();
        let later = Instant::now() + Duration::from_secs(60);
        assert!(!outlet.hold_input(b"free"), "nothing waits");
        outlet.open(barrier(1, 7, later));
        assert!(!outlet.hold_input(b"free"), "a barrier with no reply behind it");
        outlet.push(b"report");
        outlet.discard(true);
        assert!(outlet.hold_input(b"key"));
        outlet.push(b"printed");
        outlet.discard(false);
        assert!(!outlet.ready());
        assert!(outlet.complete(1, 7, 1, b"K1".to_vec()));
        assert_eq!(outlet.take(), chunks(&[b"K1", b"report", b"key"]));
    }

    #[test]
    fn input_past_the_held_limit_ends_the_barriers_and_is_left_to_the_caller() {
        let outlet = Outlet::default();
        outlet.open(barrier(1, 7, Instant::now() + Duration::from_secs(60)));
        outlet.push(b"report");
        assert!(!outlet.hold_input(&vec![b'x'; HELD_LIMIT + 1]));
        assert_eq!(outlet.take(), chunks(&[b"report"]));
        assert!(!outlet.complete(1, 7, 1, b"K1".to_vec()), "the barrier ended");
    }

    #[test]
    fn barriers_end_empty_at_their_deadline_for_their_client_or_past_the_limits() {
        let outlet = Outlet::default();
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        outlet.open(barrier(1, 7, now));
        outlet.push(b"a");
        outlet.open(barrier(2, 7, later));
        outlet.push(b"b");
        assert_eq!(outlet.deadline(), Some(now));
        outlet.expire(now);
        assert_eq!(outlet.take(), chunks(&[b"a"]));
        assert!(!outlet.complete(1, 7, 1, b"late".to_vec()), "a late completion");
        // another client's end leaves it; its own ends it
        outlet.end(Some(8));
        assert!(!outlet.ready());
        outlet.end(Some(7));
        assert_eq!(outlet.take(), chunks(&[b"b"]));
        // past the held bytes
        outlet.open(barrier(3, 7, later));
        outlet.push(&vec![b'x'; HELD_LIMIT]);
        assert!(!outlet.ready());
        outlet.push(b"y");
        assert_eq!(outlet.take().len(), 2);
        assert_eq!(outlet.deadline(), None);
        // past the barriers: those waiting end, the new one waits
        for id in 0..BARRIER_LIMIT as u64 {
            outlet.open(barrier(10 + id, 7, later));
        }
        outlet.push(b"z");
        outlet.open(barrier(1, 7, later));
        assert_eq!(outlet.take(), chunks(&[b"z"]));
        outlet.push(b"behind");
        assert!(!outlet.ready());
        outlet.end(None);
        assert_eq!(outlet.take(), chunks(&[b"behind"]));
    }

    fn read(location: vt::ClipboardLocation, mimes: Vec<&[u8]>, list: bool) -> vt::ClipboardReadRequest<'_> {
        vt::ClipboardReadRequest {
            location,
            mimes,
            list,
            name: b"",
            granted: false,
            can_remember: false,
            pw: b"",
            origin: vt::ClipboardOrigin::Osc52,
        }
    }

    fn arm(outlet: &Outlet, location: vt::ClipboardLocation, scope: ReadScope, answer: Answer) {
        *lock(&outlet.armed) = Some(Armed {
            location,
            scope,
            answer,
            pw: Vec::new(),
        });
    }

    #[test]
    fn an_armed_answer_serves_the_read_it_was_armed_for_once() {
        let outlet = Outlet::default();
        let standard = vt::ClipboardLocation::Standard;
        let text = Answer::Text(Some("hi".to_owned()));
        assert_eq!(
            outlet.answer(&read(standard, vec![b"text/plain"], false)),
            vt::ClipboardReadReply::Denied
        );
        arm(&outlet, standard, ReadScope::Data, text.clone());
        let served = vt::ClipboardReadReply::Success {
            contents: vec![vt::ClipboardContent {
                mime: TEXT.to_owned(),
                data: b"hi".to_vec(),
            }],
            available: Vec::new(),
        };
        assert_eq!(outlet.answer(&read(standard, vec![b"text/plain"], false)), served);
        assert_eq!(
            outlet.answer(&read(standard, vec![b"text/plain"], false)),
            vt::ClipboardReadReply::Denied,
            "once"
        );
        // another clipboard, a list-only answer asked for contents, a denial
        arm(&outlet, vt::ClipboardLocation::Primary, ReadScope::Data, text.clone());
        assert_eq!(
            outlet.answer(&read(standard, vec![b"text/plain"], false)),
            vt::ClipboardReadReply::Denied
        );
        arm(&outlet, standard, ReadScope::ListOnly, text.clone());
        assert_eq!(
            outlet.answer(&read(standard, vec![b"text/plain"], true)),
            vt::ClipboardReadReply::Denied
        );
        arm(&outlet, standard, ReadScope::ListOnly, text);
        let listed = vt::ClipboardReadReply::Success {
            contents: Vec::new(),
            available: vec![TEXT.to_owned()],
        };
        assert_eq!(outlet.answer(&read(standard, Vec::new(), true)), listed);
        arm(&outlet, standard, ReadScope::Data, Answer::Denied);
        assert_eq!(
            outlet.answer(&read(standard, vec![b"text/plain"], false)),
            vt::ClipboardReadReply::Denied
        );
    }

    #[test]
    fn a_read_names_its_selection_and_an_answer_its_text() {
        assert_eq!(selection(vt::ClipboardLocation::Standard), "c");
        assert_eq!(selection(vt::ClipboardLocation::Selection), "s");
        assert_eq!(selection(vt::ClipboardLocation::Primary), "p");
        let text = DelegatedReply::Clipboard { text: None };
        assert_eq!(Answer::from(text), Answer::Text(None));
        assert_eq!(Answer::from(DelegatedReply::Denied), Answer::Denied);
    }
}
