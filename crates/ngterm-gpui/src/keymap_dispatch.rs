//! The keymap's key monitor and the terminal's keys (upstream's `CustomCommandRunner` local key monitor plus the
//! menu's key equivalents; port of `agterm-gtk/src/keymap_dispatch.rs`).
//!
//! One GPUI keystroke interceptor for the whole app ([`init`]) sees every key press before GPUI's own bindings and
//! element listeners, in ngterm's resolution order (`ngterm_core::ghostty_config::binds`, Technical Details >
//! Keyboard): first the window's own keys (`window::intercept_key`: the Ctrl-Tab switcher, and the picker's, palette's
//! and search bar's fields handing their navigation keys to their panel, as the GTK build's capture-phase controllers
//! did, and an ask's editor handing its dialog keys to its dialog, `crate::ask_dialog::intercept_key`), then the keymap
//! in a registered window ([`register_window`]) — custom commands, the `map` alternatives, leaders timing out after
//! 1.5 s, a `--repeat` tail live until 0.5 s after its release, then the built-in menu chords (except
//! `toggle_fullscreen`'s after a half-typed leader, and `undo_close`'s while an HTML page holds the keyboard, which
//! keeps it for its own undo: upstream's 00fc83d) — then, when a terminal's own view holds the keyboard,
//! ghostty's binds and the key encoder (`crate::terminal`), or when an HTML page holds it, the page's engine
//! (`crate::html_overlay`). A key either takes stops there: GPUI's binding matcher and
//! pending-keystroke buffering never see it, and the platform's input handler does not type it again. A focused text
//! field (an element in an `Input` key context), an open prompt, an alert (`crate::modal`) or the Settings popup
//! (`crate::settings`) keeps every key, as the GTK build's text fields and dialogs did, except the read-only error text
//! of a page that failed to load ([`PAGE_CONTEXT`]), over which the keymap operates. A diff page whose file list
//! holds the keyboard keeps Ctrl-N and Ctrl-P for the list (`html_overlay::file_list_holds_keyboard`), though the app
//! keymap binds Ctrl-P to the session palette. There are two exceptions. A key that a
//! Windows page's script stopped and the keymap took ([`dispatch_stopped_key`]) goes to the keymap alone, not to
//! the window's own keys, a field or a dialog. A key from before a program's prompt was on the screen takes its way as
//! if the prompt were not there (`crate::modal::return_keyboard`).
//!
//! A key stays with what had the keyboard when it went down ([`Holder`]). Held on while the keyboard moves, it reaches
//! no other terminal and no other page, also not with its release, and it answers, closes and presses nothing in the
//! part of the app that gets the keyboard ([`acts_in_app`]). A terminal that loses the keyboard releases its keys for
//! its program itself (`crate::terminal`), so they are nobody's until their next press ([`terminal_left`]), also when
//! the terminal has the keyboard back. A native web view (macOS, Windows) that gets the keyboard is the exception:
//! its keys do not come through here, so it gets the repeats and the release of a key held in the app. Whether the
//! keymap gets a key is a separate question ([`keeps_from_keymap`]): its chords operate over an ask, a menu, a popover
//! and the dashboard, and a chord held there stays the keymap's.
//!
//! A chord fires once for each press. Its key is the keymap's until it goes up ([`Holder::Keymap`]), whatever gets the
//! keyboard meanwhile, so its autorepeats neither undo what the chord did (the palette that it opened) nor type into
//! what it opened. Only the tail of a `--repeat` line fires again (upstream's `handleKeyEvent`). This holds for a chord
//! that a panel takes from its own field too ([`Taken::Chord`]), but not for a key that works in a panel, such as an
//! arrow in a list. A binding of the terminal repeats as in Ghostty.
//!
//! A chord is the key's physical identity resolved per layout (`terminal::input::chord`). A consumed key's next press
//! reads as its autorepeat until its release, which reaches [`key_up`] from the window's (and the terminal's) key-up
//! listener, or is stood in for right after the press when a web view holds the key (`release_dispatched`). A page's
//! queued report keeps the physical identity and autorepeat flag its callback saw, for its synchronous dispatch
//! (`dispatch_page_key`): the native event current by then may be a later autorepeat of the same key.
//! When no ngterm window holds the keyboard any more ([`keyboard_left`]), a key that is down can go up unseen. A held
//! chord stays the keymap's and a key of the app is nobody's, both until the next press, which always starts the key
//! again. A page keeps its key, as in a browser. A key that is first seen as an autorepeat went down in another
//! application. A page that has the keyboard takes it, and a terminal takes it and holds it from then on; in a part of
//! the app it does only what [`acts_in_app`] leaves to it. The leader and repeat timeouts are deadlines checked at the
//! next key, which is when they matter. Matched chords fire as main-loop tasks (`AppState::keymap_fired`); a custom
//! command carries the terminal typed in, read now (its selection included), as the keyboard may move before the task
//! runs.
//!
//! | Page key | Monitor behavior |
//! |---|---|
//! | Fresh bound chord | Consumed and fired once |
//! | Owned autorepeat, even when several callbacks precede dispatch | Consumed without firing again |
//! | Owned repeat tail | Fires again and suspends its repeat timeout while held |
//! | Owned key repeating after focus moves to a terminal | Consumed under the same physical identity |
//! | Held chord repeating after another application had the keyboard | Consumed without firing again |
//! | Report queued ahead of a press the page keeps | Acts first; the press then ends the sequence and stays the page's |
//! | Leader tail asked about while its prefix is still queued | Taken, and fires when the pump reaches it |
//! | Press queued ahead of its own autorepeat | Fires once, and the autorepeat is consumed |
//! | Unowned autorepeat | Passed without advancing the matcher or the typed-key cutoff |
//! | Character typed after a leader, reported after an in-flight autorepeat | Ends the leader |
//! | Windows: a leader's typing tail (letter, Enter, Backspace), stopped by the page's script | Fires, and the page never has it |
//! | Windows: a key the page's script stopped that the keymap no longer takes | Goes back into the page |
//! | Windows: a stopped tail pressed before a later key that ended its sequence (the sidebar search's chord) | Fires against that sequence; a field, a dialog or the window's own keys that took the keyboard since never have it |
//! | Windows: a late stopped autorepeat of a tail the keymap took | Consumed; a field, a dialog or the window's own keys that took the keyboard since never have it |
//!
//! A page's callback runs ahead of the reports still waiting for the pump, in the order the keys came: it answers for
//! the matcher as those reports will leave it, and a press the page keeps ends the sequence only behind them
//! ([`QueuedReport`]).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, App, Global, KeyContext, KeyUpEvent, KeystrokeEvent, Subscription, WeakFocusHandle, Window,
};
use ngterm_core::Core;
use ngterm_core::ghostty_config::binds::KeyAction;
use ngterm_core::keymap::{BuiltinAction, Chord, CustomCommand, CustomCommandEngine, EngineOutcome};
use uuid::Uuid;

use crate::state::{self, AppState, Poster};
use crate::terminal::input::{self, KeyStroke};

/// How long a half-typed leader waits for its next chord.
const LEADER_TIMEOUT: Duration = Duration::from_millis(1500);
/// How long a `--repeat` sequence's prefix stays live after its tail is released (tmux's `repeat-time`).
const REPEAT_TIMEOUT: Duration = Duration::from_millis(500);

/// The key context of an HTML page: the error text in one that failed is an `Input`, but the app's chords operate.
pub const PAGE_CONTEXT: &str = "NgtermPage";

/// Where a key monitor sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// An ngterm window.
    Window(Uuid),
    /// The quick terminal's panel.
    Quick,
}

/// What a chord fires, decided synchronously so the key is consumed or passed on at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fired {
    Command(CustomCommand),
    Builtin(BuiltinAction),
}

/// What has the keyboard.
#[derive(Debug, Clone, PartialEq)]
enum Holder {
    Nothing,
    /// A terminal by its key, whichever view of it has the focus: the quick terminal gets a new view with each window.
    Terminal(u64),
    /// An HTML page, whichever part of it has the focus.
    Page(Uuid),
    /// A part of the app itself: a field, a dialog, a menu, a popover, the dashboard.
    App(WeakFocusHandle),
    /// Nothing that has the keyboard: the press was a chord of the keymap.
    Keymap,
    /// Nothing until the next press: what had the key lost the keyboard, and a program got its release.
    Released,
}

/// How a part of the window used a press that it took before the keymap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// A key that works there, and again with each autorepeat.
    Key,
    /// A chord of the keymap, whose action the part runs itself.
    Chord,
}

impl Holder {
    fn of(window: &Window, cx: &App) -> Self {
        if let Some(page) = crate::html_overlay::page_with_keyboard(window, cx) {
            return Self::Page(page);
        }
        if let Some(terminal) = crate::terminal::with_keyboard(window) {
            return Self::Terminal(terminal);
        }
        window
            .focused(cx)
            .map_or(Self::Nothing, |focus| Self::App(focus.downgrade()))
    }

    /// Whether a key that went down on `down` belongs to something else than this. A key that no holder is known for
    /// can be one that went down in another application: a terminal and a page take it.
    fn is_foreign(&self, down: Option<&Self>) -> bool {
        match self {
            Self::Nothing | Self::Keymap | Self::Released => false,
            Self::App(_) => down != Some(self),
            Self::Terminal(_) | Self::Page(_) => down.is_some_and(|down| *down != Self::Nothing && down != self),
        }
    }
}

/// The matcher state shared by every window (one keyboard).
#[derive(Default)]
struct Router {
    engine: Option<CustomCommandEngine>,
    /// The resolved menu chord of each built-in.
    menu: HashMap<Chord, BuiltinAction>,
    generation: Option<u64>,
    /// Keys whose press was consumed: their autorepeats and release stay consumed.
    consumed: HashSet<u32>,
    /// Consumed keys already released, until they are pressed again: a second key-up listener (the window's and the
    /// terminal's both report a release) still learns the release was the keymap's. A press a web view handed over
    /// waits here too, so an autorepeat that overtakes its queued report is the keymap's ([`takes`]).
    released: HashSet<u32>,
    /// The fired `--repeat` tail still held down.
    held_repeat: Option<u32>,
    /// The tail whose release last opened a repeat window, meaningful only while the matcher is repeating: an
    /// autorepeat of that key says the release was a web view's stand-in and it is held after all
    /// ([`Router::resume_held`]).
    released_tail: Option<u32>,
    /// When the armed leader or the open repeat window lapses.
    deadline: Option<Instant>,
    poster: Option<Poster>,
    /// The windows carrying the monitor.
    windows: Vec<(AnyWindowHandle, KeyOrigin)>,
    /// The keys that are down, each with what had the keyboard at its press, or the keymap if the press was its chord.
    down: HashMap<u32, Holder>,
    /// What fired, in order, for the unit tests.
    #[cfg(test)]
    fired: Vec<Fired>,
    /// The next presses are autorepeats: a simulated key has no native record that says so.
    #[cfg(test)]
    repeating: bool,
    /// The key the monitor is handling, under the identity it holds that key by: what a key dispatched for a web view
    /// lets go of ([`release_dispatched`]).
    pressed: Option<u32>,
    /// The page reports the callbacks took ([`takes`]) and the pump has not reached, oldest first.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    queued: std::collections::VecDeque<QueuedReport>,
    /// The page report being dispatched synchronously, taken by the interceptor before any listener runs.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    dispatched: Option<KeyStroke>,
    /// When that report's callback saw the press, rather than when the pump dispatched it.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    dispatched_at: Option<Instant>,
    /// The key of the page report being dispatched, when a newer callback left that key to the page: the report still
    /// acts, and leaves no ownership behind ([`Router::forget_overtaken`]).
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    overtaken: Option<u32>,
    /// When the last fresh press went down (an autorepeat does not count): what a page's late report of an
    /// earlier key ([`page_typed`]) reads.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    last_press: Option<Instant>,
    /// The latest fresh press of each physical key: a delayed page-kept report cannot retire a newer press's ownership.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    page_presses: HashMap<u32, Instant>,
    /// An accelerator, the page's or the app's, can overtake a stopped key still in the renderer. The matcher it
    /// ended stays for the older stopped presses, each advancing it, until a key the page kept ends it, a newer fresh
    /// dispatch supersedes it, a keymap loads or the keyboard leaves.
    #[cfg(all(feature = "html", windows))]
    interrupted_matcher: Option<InterruptedMatcher>,
    /// What a page report being dispatched would leave as [`Self::interrupted_matcher`] if it ends the sequence.
    #[cfg(all(feature = "html", windows))]
    ending_matcher: Option<InterruptedMatcher>,
    #[cfg(all(feature = "html", windows))]
    replaying_interruption: bool,
    /// A press or autorepeat that a page's script stopped and the keymap took is in its dispatch
    /// ([`dispatch_stopped_key`]): it went down while the page had the keyboard, so only the keymap gets it.
    #[cfg(all(feature = "html", windows))]
    dispatching_stopped: bool,
}

#[cfg(all(feature = "html", windows))]
struct InterruptedMatcher {
    engine: CustomCommandEngine,
    since: Instant,
    at: Instant,
    deadline: Option<Instant>,
}

/// A key a page's callback took, waiting in the pump's queue behind the reports before it. Callbacks and the pump share
/// the main thread and the queue is first in, first out, so these mirror it: each is taken off when the pump reaches
/// its report ([`dispatch_page_key`]) or the report is lost ([`page_report_dropped`]).
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
struct QueuedReport {
    /// The key as its callback saw it, which the dispatch reads rather than the native event current by then.
    stroke: KeyStroke,
    /// When the callback saw the key: a typed character behind it is later even if the pump stalls.
    at: Instant,
    /// A press the page kept came behind this report: it ends a live sequence once this report has acted.
    interrupted: bool,
}

#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
impl QueuedReport {
    /// What this report will do to `engine` at the pump (`Router::press`).
    fn replay(&self, engine: &mut CustomCommandEngine) {
        // an autorepeat advances nothing: at most a live tail fires again, its window still open
        if self.stroke.action != KeyAction::Repeat {
            if self.stroke.is_escape() {
                engine.reset();
            } else if let Some(chord) = input::chord(&self.stroke).filter(|chord| !is_switcher(chord)) {
                let _ = engine.advance(&chord);
            }
        }
        if self.interrupted {
            engine.reset();
        }
    }
}

thread_local! {
    static ROUTER: RefCell<Router> = RefCell::new(Router::default());
}

/// The app's one keystroke interceptor.
struct Interceptor(#[expect(dead_code, reason = "held for its drop, which removes the interceptor")] Subscription);

impl Global for Interceptor {}

/// Installs the key monitor on the app; once.
pub fn init(cx: &mut App) {
    if cx.has_global::<Interceptor>() {
        return;
    }
    let subscription = cx.intercept_keystrokes(intercept);
    cx.set_global(Interceptor(subscription));
}

/// Rebuilds the matcher and the menu chords when the keymap was loaded again (upstream's `rebuild` on
/// `.agtermKeymapChanged`).
pub fn sync(core: &Core, poster: &Poster) {
    ROUTER.with_borrow_mut(|router| {
        router.poster = Some(poster.clone());
        if router.generation == Some(core.keymap_generation()) {
            return;
        }
        router.generation = Some(core.keymap_generation());
        router.load(core.keymap());
    });
}

/// Puts window `handle` under the monitor as `origin`.
pub fn register_window(handle: AnyWindowHandle, origin: KeyOrigin) {
    ROUTER.with_borrow_mut(|router| {
        router.windows.retain(|(window, _)| *window != handle);
        router.windows.push((handle, origin));
    });
}

/// Takes window `handle` from the monitor.
pub fn unregister_window(handle: AnyWindowHandle) {
    ROUTER.with_borrow_mut(|router| router.windows.retain(|(window, _)| *window != handle));
}

/// The window of `origin`, while registered.
#[must_use]
pub fn window_of(origin: KeyOrigin) -> Option<AnyWindowHandle> {
    ROUTER.with_borrow(|router| {
        router
            .windows
            .iter()
            .find(|(_, registered)| *registered == origin)
            .map(|(handle, _)| *handle)
    })
}

/// A key went up in an ngterm window: its consumed press and an open repeat window let go. Whether the keymap took
/// the press, or it went down somewhere else: no page must report the release. A terminal does not read this answer: its
/// pane knows the keys that the program holds (`ngterm_term::Pane::holds_key`).
pub fn key_up(event: &KeyUpEvent, window: &mut Window, cx: &mut App) -> bool {
    let stroke = KeyStroke::new(&event.keystroke, &input::current_source(&event.keystroke), true);
    let holder = Holder::of(window, cx);
    ROUTER.with_borrow_mut(|router| {
        let down = router.down.remove(&stroke.identity);
        let strays = !matches!(holder, Holder::App(_)) && holder.is_foreign(down.as_ref());
        router.release(stroke.identity, Instant::now()) || strays
    })
}

/// No ngterm window holds the keyboard: releases now land elsewhere, so a repeat window closes and the keys that are
/// down act no more until their next press (module docs); a half-typed leader keeps its own timeout.
pub fn keyboard_left() {
    ROUTER.with_borrow_mut(Router::keyboard_left);
}

/// Terminal `key` lost the keyboard and released its keys for its program: it gets nothing more of them.
pub fn terminal_left(key: u64) {
    ROUTER.with_borrow_mut(|router| router.let_go(|holder| *holder == Holder::Terminal(key)));
}

/// Whether `active`, the window holding the keyboard, is one under the monitor.
#[must_use]
pub fn holds_keyboard(active: Option<AnyWindowHandle>) -> bool {
    active.is_some_and(|active| ROUTER.with_borrow(|router| router.windows.iter().any(|(window, _)| *window == active)))
}

/// The built-in whose menu chord `stroke` spells (the GTK build's `menu_action`): how a palette's or the search bar's
/// field recognizes its launcher's chord, which the key monitor leaves to the field.
#[must_use]
pub fn menu_action(stroke: &KeyStroke) -> Option<BuiltinAction> {
    let chord = input::chord(stroke)?;
    ROUTER.with_borrow(|router| router.menu_entry(stroke, &chord))
}

/// Whether the keymap or the window's own keys take `stroke`, after the reports still queued have acted. A key pressed
/// in an HTML page's native web view (macOS and Windows, `html_overlay::webview2::keys`) goes to the window only then.
/// A key taken does not advance the matcher here: its dispatch reaches the monitor, which does. A key the page keeps
/// never reaches the monitor, so this does what upstream's monitor does with it: a fresh press forgets that physical
/// key's old ownership, and unless it is a bare modifier it ends a half-typed leader or an open repeat window behind
/// those reports (at once with none queued). Esc is the keymap's only to cancel a leader. The window's own keys there
/// are Ctrl+Tab's switcher. A press taken here counts as owned from now on, as the keyboard's first autorepeat can come
/// before the press's queued report is dispatched. Every key taken here is about to be reported: the caller must post
/// it to the page's pump.
/// On Windows only the keys `WebView2` reports reach this check (`html_overlay::webview2::keys`): a typed character is
/// not one of them, and [`page_typed`] hears of it instead.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
#[must_use]
pub fn takes(stroke: &KeyStroke) -> bool {
    let page = native_page();
    ROUTER.with_borrow_mut(|router| {
        // an autorepeat's ownership follows the press, regardless of what the matcher would take now
        if stroke.action == KeyAction::Repeat {
            if !router.owns(stroke.identity) {
                return false;
            }
        } else {
            router.disown(stroke.identity);
            router.down.insert(stroke.identity, page);
            router.remember_page_press(stroke.identity, Instant::now());
            if !router.takes_fresh(stroke) {
                return false;
            }
            router.released.insert(stroke.identity);
        }
        router.queued.push_back(QueuedReport {
            stroke: stroke.clone(),
            at: Instant::now(),
            interrupted: false,
        });
        true
    })
}

/// A key went down in a Windows page at `at` (milliseconds since the epoch) that the page keeps, its page script's
/// word for it (`html_overlay::webview2::bridge`); for a typed character no key event reports it at all. An unmatched
/// press to upstream's monitor, so it ends a half-typed leader or an open repeat window. The report comes through the
/// renderer, so it can arrive after the keymap's next press; a key that went down before that press is not what the
/// press is waiting on and leaves the live matcher alone. Inside a saved interrupted sequence it still ends that
/// sequence at its press time. `keycode` names its physical key, so this fresh press also retires that key's older
/// ownership; a late report leaves a newer press's ownership alone. The key stays the page's either way.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
pub fn page_typed(at: u64, keycode: Option<u32>) {
    if let Some(pressed) = instant_of(at) {
        let page = native_page();
        ROUTER.with_borrow_mut(|router| {
            if let Some(identity) = router.page_typed(pressed, keycode) {
                router.down.insert(identity, page);
            }
        });
    }
}

/// The page that a key pressed in a web view belongs to: such a key does not come through the interceptor.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
fn native_page() -> Holder {
    crate::html_overlay::page_with_native_keyboard().map_or(Holder::Nothing, Holder::Page)
}

/// Whether the keymap took the press of the key `keycode` that just went up in a Windows page: its release stays off
/// the page (upstream's `handleKeyEvent`, ownership lasting through the release). With no physical identity no press
/// can be named.
#[cfg(all(feature = "html", windows))]
#[must_use]
pub fn owns_page_release(keycode: u32) -> bool {
    keycode != 0 && ROUTER.with_borrow(|router| router.owns(keycode))
}

/// The moment `at`, in the system clock's milliseconds since the epoch, on the monotonic clock.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
fn instant_of(at: u64) -> Option<Instant> {
    let now = Instant::now();
    let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let age = clock.map_or(0, |since| {
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX).saturating_sub(at)
    });
    now.checked_sub(Duration::from_millis(age))
}

/// A Windows page's script stopped this press for a live sequence (`html_overlay::webview2::bridge`) and reported it:
/// the keymap takes it and it is dispatched to the window here. A later accelerator, the page's or the app's, may have ended
/// the sequence; an older stopped press still acts against the matcher it interrupted. Whether the keymap took it;
/// a key it did not take goes back to the page.
#[cfg(all(feature = "html", windows))]
pub fn dispatch_stopped_key(
    keystroke: &gpui_kit::Keystroke,
    keycode: u32,
    repeat: bool,
    at: u64,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let stroke = page_stroke(keystroke, keycode, repeat);
    let identity = stroke.identity;
    let taken = ROUTER.with_borrow_mut(|router| {
        let pressed = instant_of(at);
        let taken = router.takes_stopped(&stroke, pressed);
        if taken {
            router.dispatched = Some(stroke);
            router.dispatched_at = pressed;
        }
        taken
    });
    if !taken {
        return false;
    }
    ROUTER.with_borrow_mut(|router| router.dispatching_stopped = true);
    window.dispatch_keystroke(keystroke.clone(), cx);
    ROUTER.with_borrow_mut(|router| {
        router.dispatching_stopped = false;
        let owned = router.owns(identity);
        router.end_report(false);
        owned
    })
}

/// How long the live leader or repeat window has left, as the queued reports will leave it; `None` when none is live
/// or it has no deadline.
#[cfg(all(feature = "html", windows))]
#[must_use]
pub fn live_remaining() -> Option<Duration> {
    ROUTER.with_borrow(|router| {
        let engine = router.matcher_after_queue()?;
        (engine.is_armed() || engine.is_repeating()).then_some(())?;
        router.deadline?.checked_duration_since(Instant::now())
    })
}

/// When the current sequence's last fresh press went down, in epoch milliseconds, so the page script can leave older
/// redeliveries alone even when the newer sequence binds that same key.
#[cfg(all(feature = "html", windows))]
#[must_use]
pub fn page_press_at() -> Option<u64> {
    ROUTER.with_borrow(|router| {
        let age = Instant::now().saturating_duration_since(router.last_press?);
        let clock = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        u64::try_from(clock.checked_sub(age)?.as_millis()).ok()
    })
}

/// Whether a fresh press spelled `stroke` would complete or advance the live sequence, asked without changing it. Esc
/// is not asked: it comes through the page's accelerator, for the leader alone.
#[cfg(all(feature = "html", windows))]
#[must_use]
pub fn would_advance(stroke: &KeyStroke) -> bool {
    !stroke.is_escape()
        && input::chord(stroke).is_some_and(|chord| {
            !is_switcher(&chord)
                && ROUTER.with_borrow(|router| {
                    router
                        .matcher_after_queue()
                        .is_some_and(|mut engine| !matches!(engine.advance(&chord), EngineOutcome::Unmatched))
                })
        })
}

/// Whether the app takes `action`'s menu chord: full screen yields after a half-typed leader, and `undo_close`
/// yields while an HTML page holds the keyboard (upstream's `UndoCloseShortcut.yieldsChord`, 00fc83d), so the chord
/// undoes an edit in the page's form field rather than a pending session close. With the terminal, the sidebar or
/// the chrome focused the chord still undoes the close, even while a page covers the session.
fn menu_takes(action: BuiltinAction, was_armed: bool, page_keys: bool) -> bool {
    !(was_armed && action == BuiltinAction::ToggleFullscreen || page_keys && action == BuiltinAction::UndoClose)
}

/// A Windows page's key, named as its accelerator reports it, with the physical identity and repeat flag carried
/// by that same report. The identity also names native events after focus moves to a terminal.
#[cfg(all(feature = "html", windows))]
#[must_use]
pub fn page_stroke(keystroke: &gpui_kit::Keystroke, keycode: u32, repeat: bool) -> KeyStroke {
    let mut stroke = KeyStroke::new(keystroke, &input::Source::Keystroke, false);
    stroke.keycode = keycode;
    if keycode != 0 {
        stroke.identity = keycode;
    }
    if repeat {
        stroke.action = KeyAction::Repeat;
    }
    stroke
}

/// Dispatches the oldest queued page report. Its metadata lives only across this synchronous dispatch, so another
/// callback or a missing window cannot overwrite a later press's repeat flag or physical identity: Windows carries it
/// on the report, macOS's report names only the keystroke and the queue keeps what its callback saw.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
pub fn dispatch_page_key(
    keystroke: &gpui_kit::Keystroke,
    #[cfg(windows)] keycode: u32,
    #[cfg(windows)] repeat: bool,
    window: &mut Window,
    cx: &mut App,
) {
    #[cfg(windows)]
    let carried = Some(page_stroke(keystroke, keycode, repeat));
    #[cfg(not(windows))]
    let carried = None;
    let interrupted = ROUTER.with_borrow_mut(|router| router.begin_report(carried));
    window.dispatch_keystroke(keystroke.clone(), cx);
    ROUTER.with_borrow_mut(|router| router.end_report(interrupted));
}

/// The oldest queued page report found nowhere to go: the queue moves on without it.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
pub fn page_report_dropped() {
    ROUTER.with_borrow_mut(|router| {
        let interrupted = router.begin_report(None);
        router.end_report(interrupted);
    });
}

/// Lets go of a press dispatched for an HTML page's native web view (`takes`), whose release the window never sees.
/// Called right after the press's synchronous dispatch, so the key is the one the monitor just handled, under the
/// identity it holds it by, however the platform named it. Standing in for the real release, this opens a `--repeat`
/// window; an autorepeat arriving later says the key is still down ([`Router::resume_held`]).
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
pub fn release_dispatched() {
    ROUTER.with_borrow_mut(|router| {
        if let Some(identity) = router.pressed.take() {
            router.release(identity, Instant::now());
        }
    });
}

/// What fired since the last call (tests).
#[cfg(test)]
pub(crate) fn take_fired() -> Vec<Fired> {
    ROUTER.with_borrow_mut(|router| std::mem::take(&mut router.fired))
}

/// Every key is up and none is remembered, as at the start of the app (tests): a simulated key can have no release.
#[cfg(test)]
pub(crate) fn forget_keys() {
    ROUTER.with_borrow_mut(|router| {
        router.keyboard_left();
        router.down.clear();
    });
}

/// Whether the keys simulated from now on are autorepeats (tests).
#[cfg(test)]
pub(crate) fn simulate_repeats(repeating: bool) {
    ROUTER.with_borrow_mut(|router| router.repeating = repeating);
}

#[cfg(test)]
fn simulated_repeat(mut stroke: KeyStroke) -> KeyStroke {
    if ROUTER.with_borrow(|router| router.repeating) {
        stroke.action = KeyAction::Repeat;
    }
    stroke
}

/// Loads a keymap into the router directly, with no core and no poster (tests).
#[cfg(test)]
pub(crate) fn load_keymap(keymap: &ngterm_core::keymap::Keymap) {
    ROUTER.with_borrow_mut(|router| {
        router.generation = None;
        router.load(keymap);
    });
}

/// Releases `text`, a simulated keystroke, as the window's key-up listener would; whether the press was consumed
/// (tests).
#[cfg(test)]
pub(crate) fn release_simulated(text: &str) -> bool {
    let keystroke = crate::parse_keystroke(text).with_simulated_ime();
    let stroke = KeyStroke::new(&keystroke, &input::current_source(&keystroke), true);
    ROUTER.with_borrow_mut(|router| router.release(stroke.identity, Instant::now()))
}

/// Presses `text`, a simulated keystroke, as a web view's dispatch does, its release stood in for at once: `None` if
/// it passed, else whether it fired (tests).
#[cfg(test)]
#[cfg(all(feature = "html", windows))]
pub(crate) fn press_dispatched(text: &str) -> Option<bool> {
    let keystroke = crate::parse_keystroke(text).with_simulated_ime();
    if !takes(&page_stroke(&keystroke, 0, false)) {
        return None;
    }
    press_page_report(&keystroke, 0, false)
}

/// Dispatches one Windows report through the same metadata handoff as the interceptor (tests).
#[cfg(all(test, feature = "html", windows))]
pub(crate) fn press_page_report(keystroke: &gpui_kit::Keystroke, keycode: u32, repeat: bool) -> Option<bool> {
    let press = ROUTER.with_borrow_mut(|router| {
        let interrupted = router.begin_report(Some(page_stroke(keystroke, keycode, repeat)));
        let stroke = router.dispatched_stroke(KeyStroke::new(keystroke, &input::Source::Keystroke, false));
        let press = router.press(&stroke, Instant::now(), true);
        router.end_report(interrupted);
        press
    });
    release_dispatched();
    match press {
        Press::Passed => None,
        Press::Consumed => Some(false),
        Press::Fired(_) => Some(true),
    }
}

/// Whether a live leader or repeat window takes `stroke`'s chord as its next step. A leader or repeat window that ran
/// out counts as gone, as the next press lapses it.
#[must_use]
pub(crate) fn sequence_takes(stroke: &KeyStroke) -> bool {
    input::chord(stroke).is_some_and(|chord| {
        ROUTER.with_borrow(|router| {
            router.matcher_now().is_some_and(|mut engine| {
                (engine.is_armed() || engine.is_repeating())
                    && !matches!(engine.advance(&chord), EngineOutcome::Unmatched)
            })
        })
    })
}

/// The window took the press `stroke` for its own key, outside the matcher: it ends a half-typed leader or an open
/// repeat window, as a press the matcher does not match ends it ([`Router::take_for_window`]).
pub(crate) fn end_sequence(stroke: &KeyStroke) {
    ROUTER.with_borrow_mut(|router| router.take_for_window(stroke));
}

/// Runs the live leader or repeat window out, as if its timeout passed with no key (tests).
#[cfg(test)]
pub(crate) fn run_sequence_out() {
    ROUTER.with_borrow_mut(|router| {
        if router.deadline.is_some() {
            router.deadline = Some(Instant::now());
        }
    });
}

/// Whether a half-typed leader or an open repeat window is live (tests).
#[cfg(test)]
pub(crate) fn sequence_is_live() -> bool {
    ROUTER.with_borrow(|router| {
        router
            .engine
            .as_ref()
            .is_some_and(|engine| engine.is_armed() || engine.is_repeating())
    })
}

/// The interceptor (module docs).
fn intercept(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    if !crate::modal::return_keyboard(window, cx) {
        intercept_in(&event.context_stack, event, window, cx);
    } else if crate::terminal::with_keyboard(window).is_some() {
        intercept_in(&[], event, window, cx);
    } else {
        // GPUI sends this key along the path of the prompt
        cx.stop_propagation();
        let keystroke = event.keystroke.clone();
        window.defer(cx, move |window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        });
    }
}

fn intercept_in(contexts: &[KeyContext], event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    ROUTER.with_borrow_mut(|router| router.pressed = None);
    // GPUI's keystroke for a lone modifier pressed and released: the modifier change it stands for goes on to the
    // listeners (a link under the pointer goes dark), never to the keymap or the terminal
    if is_modifier_release(&event.keystroke) {
        return;
    }
    let source = input::current_source(&event.keystroke);
    let stroke = KeyStroke::new(&event.keystroke, &source, false);
    #[cfg(test)]
    let stroke = simulated_repeat(stroke);
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    let stroke = ROUTER.with_borrow_mut(|router| router.dispatched_stroke(stroke));
    // a stopped key the keymap took ([`dispatch_stopped_key`]) went down while the page had the keyboard, also a
    // press that acts against the sequence a later key ended and that press's own autorepeat: a field or a dialog that
    // took the keyboard since does not get it, only the keymap does
    #[cfg(all(feature = "html", windows))]
    let replay = ROUTER.with_borrow(|router| router.dispatching_stopped);
    #[cfg(not(all(feature = "html", windows)))]
    let replay = false;
    let holder = if replay {
        Holder::Nothing
    } else {
        holder_of_press(window, cx)
    };
    let in_app = matches!(holder, Holder::App(_));
    let (chord_held, strays) =
        ROUTER.with_borrow_mut(|router| (router.holds_chord(&stroke), router.strays(&stroke, holder)));
    let held_back = chord_held || strays && (!in_app || acts_in_app(&event.keystroke, contexts));
    // the window's own keys first: Ctrl+Tab's switcher, the picker's, palette's and search bar's fields; their release
    // is theirs too
    let own_key = !(replay || chord_held || held_back && in_app);
    if let Some(taken) = own_key
        .then(|| {
            crate::window::intercept_key(&stroke, window, cx)
                .or_else(|| crate::ask_dialog::intercept_key(&event.keystroke, &stroke, window, cx))
        })
        .flatten()
    {
        ROUTER.with_borrow_mut(|router| router.consume(stroke.identity, taken));
        cx.stop_propagation();
        return;
    }
    if !replay && keeps_from_keymap(contexts) {
        ROUTER.with_borrow_mut(|router| router.leave(&stroke));
        if held_back {
            cx.stop_propagation();
        }
        return;
    }
    let file_list_key = !(replay || chord_held) && file_list_takes(&stroke, window, cx);
    if file_list_key {
        ROUTER.with_borrow_mut(Router::reset_if_live);
    }
    let origin = ROUTER.with_borrow(|router| {
        router
            .windows
            .iter()
            .find(|(handle, _)| *handle == window.window_handle())
            .map(|(_, origin)| *origin)
    });
    if let Some(origin) = origin.filter(|_| !file_list_key) {
        let now = Instant::now();
        let page_keys = crate::html_overlay::page_with_keyboard(window, cx).is_some();
        let fired = ROUTER.with_borrow_mut(|router| router.press(&stroke, now, page_keys));
        match fired {
            Press::Passed => {}
            Press::Consumed => {
                cx.stop_propagation();
                return;
            }
            Press::Fired(fired) => {
                cx.stop_propagation();
                fire(origin, fired, window, cx);
                return;
            }
        }
    }
    if held_back {
        cx.stop_propagation();
        return;
    }
    // then the terminal holding the keyboard, else the HTML page holding it (`crate::html_overlay`)
    if crate::terminal::key_down(&stroke, window, cx)
        || crate::html_overlay::key_down(&event.keystroke, &stroke, window, cx)
    {
        cx.stop_propagation();
    }
}

/// What has the keyboard at a press. In a part of the app the press can pick, run or answer something that gives the
/// keyboard to a pane, so what it posts runs before the next key. The notices of the press come first: a field sends an
/// edit in one, and a task that runs before it takes the edit back.
fn holder_of_press(window: &Window, cx: &mut App) -> Holder {
    let holder = Holder::of(window, cx);
    if matches!(holder, Holder::App(_)) {
        cx.defer(crate::main_loop::run_after_input);
    }
    holder
}

/// Whether `chord` is Ctrl+Tab's, the window's own switcher: never the matcher's.
#[cfg(all(feature = "html", any(windows, target_os = "macos")))]
fn is_switcher(chord: &Chord) -> bool {
    chord.key == "tab" && chord.mods.contains(ngterm_core::keymap::Modifiers::CONTROL)
}

/// Whether `chord` is Ctrl-N or Ctrl-P alone, which a diff page's open file list takes ahead of the keymap's session
/// palette, as upstream's page keeps them from its menu.
fn is_file_list_key(chord: &Chord) -> bool {
    chord.mods == ngterm_core::keymap::Modifiers::CONTROL && matches!(chord.key.as_str(), "n" | "p")
}

/// Whether the press is a file list key and the page holding `window`'s keyboard has its file list open.
fn file_list_takes(stroke: &KeyStroke, window: &Window, cx: &App) -> bool {
    input::chord(stroke).is_some_and(|chord| is_file_list_key(&chord))
        && crate::html_overlay::file_list_holds_keyboard(window, cx)
}

/// Whether `keystroke` is the one GPUI synthesizes when a lone modifier is released (`shift`, `control`, `alt`,
/// `platform` or `function`, with no modifier held and no text); a modifier key itself never comes as a key on Linux.
fn is_modifier_release(keystroke: &gpui_kit::Keystroke) -> bool {
    keystroke.key_char.is_none()
        && keystroke.modifiers == gpui_kit::Modifiers::default()
        && matches!(
            keystroke.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "function"
        )
}

/// Whether the focused element keeps every key from the keymap: a text field (an `Input` key context), a prompt, an
/// alert or the Settings popup, but nothing in an HTML page.
fn keeps_from_keymap(contexts: &[KeyContext]) -> bool {
    let within = |names: &[&str]| {
        contexts
            .iter()
            .any(|context| names.iter().any(|name| context.contains(name)))
    };
    !within(&[PAGE_CONTEXT])
        && within(&[
            "Input",
            "Prompt",
            "PromptDialog",
            "NgtermAlert",
            crate::settings::KEY_CONTEXT,
        ])
}

/// Whether `keystroke` can answer, press, pick or close something in the part of the app that `contexts` lead to, and
/// not only type into a field or move the keyboard: Return, Space or Escape, with any modifiers (Ctrl+Return submits an
/// ask's editor), and outside a field also the key of a character (the hotkey of an ask's button).
fn acts_in_app(keystroke: &gpui_kit::Keystroke, contexts: &[KeyContext]) -> bool {
    let key = keystroke.key.as_str();
    matches!(key, "enter" | "kp_enter" | "space" | "escape")
        || key.chars().count() == 1 && !contexts.iter().any(|context| context.contains("Input"))
}

/// Posts what fired; a custom command carries the terminal typed in, read now.
fn fire(origin: KeyOrigin, fired: Fired, window: &Window, cx: &mut App) {
    #[cfg(test)]
    ROUTER.with_borrow_mut(|router| router.fired.push(fired.clone()));
    let Some(poster) = ROUTER.with_borrow(|router| router.poster.clone()) else {
        return;
    };
    let typing = match &fired {
        Fired::Command(_) => crate::terminal::typing_surface(window, cx),
        Fired::Builtin(_) => None,
    };
    state::post(&poster, move |state: &mut AppState| {
        state.keymap_fired(origin, fired, typing);
    });
    crate::main_loop::run_after_input(cx);
}

/// What the router did with a press.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Press {
    Passed,
    Consumed,
    Fired(Fired),
}

impl Router {
    fn load(&mut self, keymap: &ngterm_core::keymap::Keymap) {
        #[cfg(all(feature = "html", windows))]
        {
            self.interrupted_matcher = None;
        }
        self.engine = Some(CustomCommandEngine::from_keymap(keymap));
        self.menu = BuiltinAction::all()
            .filter_map(|action| keymap.equivalent(action).map(|chord| (chord.clone(), action)))
            .collect();
        self.reset();
    }

    /// Takes the report installed immediately before the synchronous dispatch, or the native window's stroke.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn dispatched_stroke(&mut self, fallback: KeyStroke) -> KeyStroke {
        let Some(stroke) = self.dispatched.take() else {
            return fallback;
        };
        if !self.owns(stroke.identity) {
            // a newer callback left the key to the page, or the keyboard left ngterm; the callback still took this
            // report, so an autorepeat stays consumed, for this dispatch only
            self.overtaken = Some(stroke.identity);
            if stroke.action == KeyAction::Repeat {
                self.consumed.insert(stroke.identity);
            }
        }
        stroke
    }

    /// The pump reached the oldest queued report: it is off the queue, and its stroke (`carried`, else what its callback
    /// saw) is the next dispatch's. Whether a press the page kept came behind it, for [`Router::end_report`].
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn begin_report(&mut self, carried: Option<KeyStroke>) -> bool {
        let report = self.queued.pop_front();
        let interrupted = report.as_ref().is_some_and(|report| report.interrupted);
        self.dispatched_at = report.as_ref().map(|report| report.at);
        self.dispatched = carried.or(report.map(|report| report.stroke));
        interrupted
    }

    /// The report has acted: its metadata goes, and the press the page kept behind it ends the sequence now.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn end_report(&mut self, interrupted: bool) {
        self.dispatched = None;
        self.dispatched_at = None;
        self.forget_overtaken();
        #[cfg(all(feature = "html", windows))]
        self.end_stopped_replay();
        if interrupted {
            self.reset_if_live();
        }
    }

    /// An older stopped report acted against the interrupted matcher. Its remaining sequence still belongs before
    /// the interrupt; the current sequence stays cancelled, including a repeat window the older report just opened.
    #[cfg(all(feature = "html", windows))]
    fn end_stopped_replay(&mut self) {
        if !std::mem::take(&mut self.replaying_interruption) {
            return;
        }
        if let (Some(mut interrupted), Some(engine)) = (self.interrupted_matcher.take(), self.engine.clone()) {
            interrupted.engine = engine;
            interrupted.since = self.last_press.unwrap_or(interrupted.since);
            interrupted.deadline = self.deadline;
            self.last_press = Some(interrupted.at);
            self.interrupted_matcher = Some(interrupted);
        }
        self.reset_if_live();
    }

    /// Ends the dispatch of an overtaken report: the key is the page's, as the newer callback left it.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn forget_overtaken(&mut self) {
        if let Some(identity) = self.overtaken.take() {
            self.disown(identity);
        }
    }

    /// Forgets key `identity`'s release, as it is pressed again. `repeat` says the key never went up, so that
    /// release was the one a web view's dispatch reports at once ([`release_dispatched`]): the press's ownership
    /// stands. Only the live repeat tail's key suspends its window, which counts from the real release (upstream's
    /// `heldRepeatKeyCode`), whatever its modifiers are now; a window another key closed since is left as it is.
    fn resume_held(&mut self, identity: u32, repeat: bool) {
        if self.released.remove(&identity) && repeat {
            self.consumed.insert(identity);
            if self.released_tail == Some(identity)
                && self.engine.as_ref().is_some_and(CustomCommandEngine::is_repeating)
            {
                self.released_tail = None;
                self.held_repeat = Some(identity);
                self.deadline = None;
            }
        }
    }

    /// Whether the keymap took the press of the key `identity`, released or not.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn owns(&self, identity: u32) -> bool {
        self.consumed.contains(&identity)
            || self.released.contains(&identity)
            || self.down.get(&identity) == Some(&Holder::Keymap)
    }

    /// Whether a fresh press in a page is taken after the queued reports act, ending a live sequence behind them if
    /// not ([`takes`]).
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn takes_fresh(&mut self, stroke: &KeyStroke) -> bool {
        // Esc is not bindable, and as a bare keystroke it spells no chord: it is the keymap's only to cancel a leader
        let taken = if stroke.is_escape() {
            self.leader_waits()
        } else {
            // a bare modifier is the next chord being typed: the leader keeps waiting
            let Some(chord) = input::chord(stroke) else {
                return false;
            };
            if is_switcher(&chord) {
                return true;
            }
            !(is_file_list_key(&chord) && crate::html_overlay::file_list_holds_native_keyboard())
                && self.page_press_taken(stroke, &chord)
        };
        if !taken {
            self.interrupt();
        }
        taken
    }

    /// A press the page keeps ends a live sequence, behind the reports still queued (module docs).
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn interrupt(&mut self) {
        if let Some(report) = self.queued.back_mut() {
            report.interrupted = true;
            return;
        }
        #[cfg(windows)]
        if let Some(interrupted) = self.matcher_interrupted_at(Instant::now()) {
            self.interrupted_matcher = Some(interrupted);
        }
        self.reset_if_live();
    }

    /// The live sequence, for the stopped presses before `at` that a press at `at` would overtake.
    #[cfg(all(feature = "html", windows))]
    fn matcher_interrupted_at(&self, at: Instant) -> Option<InterruptedMatcher> {
        let engine = self
            .matcher_now()
            .filter(|engine| engine.is_armed() || engine.is_repeating())?;
        Some(InterruptedMatcher {
            engine,
            since: self.last_press.unwrap_or(at),
            at,
            deadline: self.deadline,
        })
    }

    /// The matcher as it stands, a lapsed leader or repeat window counting as gone.
    fn matcher_now(&self) -> Option<CustomCommandEngine> {
        let mut engine = self.engine.clone()?;
        if self.lapsed() {
            engine.reset();
        }
        Some(engine)
    }

    /// The matcher as the reports still queued will leave it.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn matcher_after_queue(&self) -> Option<CustomCommandEngine> {
        let mut engine = self.matcher_now()?;
        for report in &self.queued {
            report.replay(&mut engine);
        }
        Some(engine)
    }

    /// Whether a half-typed leader will still be waiting for its next chord.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn leader_waits(&self) -> bool {
        self.matcher_after_queue()
            .as_ref()
            .is_some_and(CustomCommandEngine::is_armed)
    }

    /// Whether a fresh press spelled `chord`, in a page's web view, is the keymap's: `press` decides the same way, the
    /// page holding the keyboard.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn page_press_taken(&self, stroke: &KeyStroke, chord: &Chord) -> bool {
        self.matcher_takes(self.matcher_after_queue(), stroke, chord)
    }

    /// Whether `engine` or the menu takes a fresh press spelled `chord`, a page holding the keyboard.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn matcher_takes(&self, engine: Option<CustomCommandEngine>, stroke: &KeyStroke, chord: &Chord) -> bool {
        let Some(mut engine) = engine else {
            return false;
        };
        let armed = engine.is_armed();
        self.menu_entry(stroke, chord)
            .is_some_and(|action| menu_takes(action, armed, true))
            || !matches!(engine.advance(chord), EngineOutcome::Unmatched)
    }

    /// Whether the keymap takes a press a page's script stopped ([`dispatch_stopped_key`]), restoring the matcher a
    /// later accelerator interrupted when this press preceded it. An autorepeat stays owned by its press. Outside a
    /// saved matcher's lifetime, a report older than the last fresh press leaves the current sequence and ownership
    /// alone. An untaken fresh press otherwise ends the sequence, as any key the page keeps does.
    #[cfg(all(feature = "html", windows))]
    fn takes_stopped(&mut self, stroke: &KeyStroke, pressed: Option<Instant>) -> bool {
        if pressed.is_some_and(|pressed| {
            self.page_presses
                .get(&stroke.identity)
                .is_some_and(|last| pressed < *last)
        }) {
            return false;
        }
        if stroke.action == KeyAction::Repeat {
            return self.owns(stroke.identity);
        }
        if let Some(interrupted) = self.interrupted_matcher.as_ref().filter(|interrupted| {
            pressed.is_some_and(|pressed| {
                pressed >= interrupted.since
                    && pressed < interrupted.at
                    && interrupted.deadline.is_none_or(|deadline| pressed < deadline)
            })
        }) {
            self.engine = Some(interrupted.engine.clone());
            self.deadline = None;
            self.replaying_interruption = true;
        }
        if !self.replaying_interruption && pressed.is_some_and(|pressed| !self.after_last_press(pressed)) {
            return false;
        }
        if let Some(pressed) = pressed {
            self.remember_page_press(stroke.identity, pressed);
        }
        self.disown(stroke.identity);
        let taken = input::chord(stroke)
            .filter(|chord| !is_switcher(chord))
            .is_some_and(|chord| self.matcher_takes(self.matcher_now(), stroke, &chord));
        if taken {
            self.released.insert(stroke.identity);
        } else {
            self.reset_if_live();
            self.end_stopped_replay();
        }
        taken
    }

    /// A key the page keeps went down at `pressed` ([`page_typed`]): after the monitor's last press, it ends the
    /// sequence. Inside an interrupted sequence's lifetime it ends that sequence there, whatever the last press was:
    /// only a stopped press before it can still act. The key, if no newer press of it is known.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn page_typed(&mut self, pressed: Instant, keycode: Option<u32>) -> Option<u32> {
        let fresh = keycode
            .filter(|identity| *identity != 0 && self.page_presses.get(identity).is_none_or(|last| pressed >= *last));
        if let Some(identity) = fresh {
            self.remember_page_press(identity, pressed);
            self.disown(identity);
        }
        #[cfg(windows)]
        if let Some(interrupted) = self
            .interrupted_matcher
            .as_mut()
            .filter(|interrupted| pressed >= interrupted.since && pressed < interrupted.at)
        {
            interrupted.at = pressed;
        }
        if self.after_last_press(pressed) {
            self.reset_if_live();
        }
        fresh
    }

    /// Records event time without letting an older queued dispatch replace a newer callback's press.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn remember_page_press(&mut self, identity: u32, pressed: Instant) {
        self.page_presses
            .entry(identity)
            .and_modify(|last| *last = (*last).max(pressed))
            .or_insert(pressed);
    }

    /// Whether a key that went down at `pressed` came after the monitor's last press.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn after_last_press(&self, pressed: Instant) -> bool {
        self.last_press.is_none_or(|last| pressed >= last)
    }

    /// Whether the leader or repeat window has run out (the next press lapses it for real).
    fn lapsed(&self) -> bool {
        self.deadline.is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Records a fresh dispatch's event time, for the press and for its key. Replaying an interrupted matcher uses
    /// that time for its next deadline too, so a stalled renderer cannot lengthen a leader's timeout.
    #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
    fn page_press_time(&mut self, stroke: &KeyStroke, now: Instant) -> Instant {
        let repeat = stroke.action == KeyAction::Repeat;
        #[cfg(windows)]
        let now = if self.replaying_interruption {
            self.dispatched_at.unwrap_or(now)
        } else {
            now
        };
        if !repeat {
            #[cfg(windows)]
            {
                self.ending_matcher = if self.replaying_interruption {
                    None
                } else {
                    self.interrupted_matcher = None;
                    self.dispatched_at.and_then(|at| self.matcher_interrupted_at(at))
                };
            }
            let pressed = self.dispatched_at.take().unwrap_or(now);
            self.last_press = Some(pressed);
            self.remember_page_press(stroke.identity, pressed);
        }
        now
    }

    /// The window took the press `stroke` for its own key, before the matcher saw it. A fresh press ends a live
    /// sequence as an unmatched press does in [`Router::advance`]: on Windows the stopped presses before it still act
    /// against the sequence it ended ([`Router::takes_stopped`]).
    fn take_for_window(&mut self, stroke: &KeyStroke) {
        self.pressed = Some(stroke.identity);
        #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
        self.page_press_time(stroke, Instant::now());
        #[cfg(all(feature = "html", windows))]
        if stroke.action != KeyAction::Repeat {
            self.interrupted_matcher = self.ending_matcher.take();
        }
        self.reset_if_live();
    }

    /// One press, with an HTML page holding the keyboard while `page_keys`: whether it is consumed, and what it fired.
    fn press(&mut self, stroke: &KeyStroke, now: Instant, page_keys: bool) -> Press {
        self.pressed = Some(stroke.identity);
        let repeat = stroke.action == KeyAction::Repeat;
        #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
        let now = self.page_press_time(stroke, now);
        self.resume_held(stroke.identity, repeat);
        if stroke.keycode != 0 && stroke.action == KeyAction::Press {
            // the platform says the key went up since its consumed press: a release the monitor never heard (one
            // dispatched while its window had no focused element, which GPUI routes to the root view alone) must not
            // swallow the next press as an autorepeat
            self.consumed.remove(&stroke.identity);
        }
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.lapse();
        }
        let chord = input::chord(stroke);
        let Some(engine) = self.engine.as_mut() else {
            return Press::Passed;
        };
        // an autorepeat of a consumed press: swallowed, unless it is the live tail of a repeatable sequence
        if self.consumed.contains(&stroke.identity) {
            let tail = chord.filter(|chord| engine.is_repeating() && engine.is_repeat_tail(chord));
            let fired = tail.and_then(|chord| match engine.advance(&chord) {
                EngineOutcome::Fired(command) => Some(Fired::Command(command)),
                EngineOutcome::FiredBuiltin(action) => Some(Fired::Builtin(action)),
                EngineOutcome::Armed | EngineOutcome::Unmatched => None,
            });
            if fired.is_some() {
                self.hold_repeat_or_cancel(stroke.identity);
            }
            return fired.map_or(Press::Consumed, Press::Fired);
        }
        // an autorepeat of a press the keymap did not take is not the keymap's either (upstream's `handleKeyEvent`):
        // the matcher never sees it, so it neither fires nor ends a sequence
        if repeat {
            return if self.holds_chord(stroke) {
                Press::Consumed
            } else {
                Press::Passed
            };
        }
        if stroke.is_escape() {
            let armed = engine.is_armed();
            if armed || engine.is_repeating() {
                self.reset();
            }
            if !armed {
                return Press::Passed;
            }
            // the cancelling press is the keymap's: its autorepeats and its release stay off the terminal
            self.own_chord(stroke.identity);
            return Press::Consumed;
        }
        // a bare modifier is the next chord being typed: the leader keeps waiting
        let Some(chord) = chord else {
            return Press::Passed;
        };
        let outcome = self.advance(stroke, &chord, now, page_keys);
        if outcome != Press::Passed {
            self.own_chord(stroke.identity);
        }
        outcome
    }

    fn advance(&mut self, stroke: &KeyStroke, chord: &Chord, now: Instant, page_keys: bool) -> Press {
        let identity = stroke.identity;
        let Some(engine) = self.engine.as_mut() else {
            return Press::Passed;
        };
        let was_armed = engine.is_armed();
        match engine.advance(chord) {
            EngineOutcome::Fired(command) => {
                self.hold_repeat_or_cancel(identity);
                Press::Fired(Fired::Command(command))
            }
            EngineOutcome::FiredBuiltin(action) => {
                self.hold_repeat_or_cancel(identity);
                Press::Fired(Fired::Builtin(action))
            }
            EngineOutcome::Armed => {
                self.deadline = Some(now + LEADER_TIMEOUT);
                Press::Consumed
            }
            EngineOutcome::Unmatched => {
                self.deadline = None;
                #[cfg(all(feature = "html", windows))]
                {
                    self.interrupted_matcher = self.ending_matcher.take();
                }
                // the menu's key equivalents: consumed even when the item is disabled, as a menu consumes its own
                let Some(action) = self.menu_entry(stroke, chord) else {
                    return Press::Passed;
                };
                if !menu_takes(action, was_armed, page_keys) {
                    return Press::Passed;
                }
                Press::Fired(Fired::Builtin(action))
            }
        }
    }

    /// The built-in whose menu chord `chord` is, or, as a menu key equivalent matches, the chord of the symbol Shift
    /// types on the key ([`input::shifted_symbol_chord`]).
    fn menu_entry(&self, stroke: &KeyStroke, chord: &Chord) -> Option<BuiltinAction> {
        self.menu
            .get(chord)
            .copied()
            .or_else(|| input::shifted_symbol_chord(stroke, chord).and_then(|symbol| self.menu.get(&symbol).copied()))
    }

    /// Whether `stroke`, which goes to `holder`, repeats a key that belongs to something else. A terminal that takes the
    /// repeats of a key with no holder is its holder from then on, so its program gets them only until its release.
    fn strays(&mut self, stroke: &KeyStroke, holder: Holder) -> bool {
        if stroke.action != KeyAction::Repeat {
            self.down.insert(stroke.identity, holder);
            return false;
        }
        let strays = holder.is_foreign(self.down.get(&stroke.identity));
        if !strays && matches!(holder, Holder::Terminal(_)) {
            self.down.insert(stroke.identity, holder);
        }
        strays
    }

    /// A press that a field, a dialog or the Settings popup keeps. A fresh one ends the ownership that an earlier press
    /// of its key left: its release is for what keeps it, which can act on it.
    fn leave(&mut self, stroke: &KeyStroke) {
        if stroke.action != KeyAction::Repeat {
            self.disown(stroke.identity);
        }
        self.reset_if_live();
    }

    /// A newer press of the key `identity` is not the keymap's: all that an earlier press left it is gone.
    fn disown(&mut self, identity: u32) {
        self.consumed.remove(&identity);
        self.released.remove(&identity);
        if self.down.get(&identity) == Some(&Holder::Keymap) {
            self.down.remove(&identity);
        }
    }

    /// The keymap took the press of the key `identity`.
    fn own_chord(&mut self, identity: u32) {
        self.consumed.insert(identity);
        #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
        if self.overtaken == Some(identity) {
            // a newer press of the key is the page's
            return;
        }
        self.down.insert(identity, Holder::Keymap);
    }

    /// Whether `stroke` repeats a key whose press was a chord.
    fn holds_chord(&self, stroke: &KeyStroke) -> bool {
        stroke.action == KeyAction::Repeat && self.down.get(&stroke.identity) == Some(&Holder::Keymap)
    }

    /// A press taken outside the keymap (the window's own keys): its autorepeats stay off the terminal.
    fn consume(&mut self, identity: u32, taken: Taken) {
        self.pressed = Some(identity);
        self.released.remove(&identity);
        match taken {
            Taken::Key => {
                self.consumed.insert(identity);
            }
            Taken::Chord => self.own_chord(identity),
        }
    }

    /// A key went up; whether its press was consumed.
    fn release(&mut self, identity: u32, now: Instant) -> bool {
        if self.held_repeat == Some(identity) {
            self.held_repeat = None;
            if self.engine.as_ref().is_some_and(CustomCommandEngine::is_repeating) {
                self.deadline = Some(now + REPEAT_TIMEOUT);
                self.released_tail = Some(identity);
            }
        }
        if self.consumed.remove(&identity) {
            self.released.insert(identity);
            return true;
        }
        self.released.contains(&identity)
    }

    fn hold_repeat_or_cancel(&mut self, identity: u32) {
        self.deadline = None;
        self.released_tail = None;
        let repeating = self.engine.as_ref().is_some_and(CustomCommandEngine::is_repeating);
        self.held_repeat = repeating.then_some(identity);
    }

    fn keyboard_left(&mut self) {
        #[cfg(all(feature = "html", windows))]
        {
            self.interrupted_matcher = None;
        }
        #[cfg(all(feature = "html", any(windows, target_os = "macos")))]
        self.page_presses.clear();
        self.consumed.clear();
        self.released.clear();
        // the releases of a native web view's keys never come here, so its keys can be up for long
        self.down.retain(|_, holder| !matches!(holder, Holder::Page(_)));
        self.let_go(|holder| *holder != Holder::Keymap);
        self.held_repeat = None;
        if self.engine.as_ref().is_some_and(CustomCommandEngine::is_repeating) {
            self.reset();
        }
    }

    /// The keys that are down and whose holder is `gone` belong to nothing until their next press.
    fn let_go(&mut self, gone: impl Fn(&Holder) -> bool) {
        for holder in self.down.values_mut().filter(|holder| gone(holder)) {
            *holder = Holder::Released;
        }
    }

    fn reset_if_live(&mut self) {
        if self
            .engine
            .as_ref()
            .is_some_and(|engine| engine.is_armed() || engine.is_repeating())
        {
            self.reset();
        }
    }

    /// The leader or repeat window lapsed (the GTK build's timer).
    fn lapse(&mut self) {
        self.deadline = None;
        if let Some(engine) = self.engine.as_mut() {
            engine.reset();
        }
        self.held_repeat = None;
    }

    fn reset(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            engine.reset();
        }
        self.held_repeat = None;
        self.deadline = None;
    }
}

#[cfg(test)]
mod tests;
