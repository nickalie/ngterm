//! A terminal's keyboard: the keys the app's interceptor hands the focused owner view (`crate::keymap_dispatch`), the
//! input method, and focus reports.
//!
//! - Keys: ghostty's binds first (`binds::Keyboard`, the half-typed sequence and the active key tables; actions
//!   performed through [`TerminalSurface::perform`]), then `ngterm-term`'s encoder (legacy, Kitty or
//!   win32-input-mode per the terminal's modes). Every key the terminal gets is the terminal's, an `ignore`d one too
//!   (the window's keymap already passed it, and GPUI's input handler would otherwise type its text); only a key while
//!   the input method composes, or a key for a terminal that has no pane and waits for none, goes back to the window.
//!   Ghostty's app, window and tab actions, and its split actions except `goto_split` (the deck moves the pane focus),
//!   stay unperformed, as libghostty's apprt callbacks left them in the GTK build.
//! - A terminal that holds its keys ([`super::KeyHold`]) sends none. A cover takes them before the bindings. A held
//!   exit closes at a key that no binding keeps and that has input for a program, also at an autorepeat, as in Ghostty.
//! - Releases come through the view's key-up listener. The pane keeps the one record of the keys that the program saw
//!   go down ([`Pane::holds_key`]), and it alone decides: a key in it goes up for the program one time, and any other
//!   release is not for the program. The encoder reports a release only under the Kitty protocol's event reporting and
//!   win32-input-mode. A key goes up without its real release ([`Pane::release_held`]) when the view loses the keyboard
//!   or goes with its window, and before a new press of the key (macOS sends no release while Command is down). The key
//!   repeats and goes up as the key that went down, also when a layout set since gives it another character.
//! - The input method: the owner view is GPUI's input handler while focused. A composition is the terminal's preedit
//!   (drawn at the cursor, never sent); a commit is typed, never pasted: one press of a key with no position that
//!   carries the text ([`Pane::type_text`]), as upstream's `insertText` and Ghostty's committed text do. Windows
//!   gives `VK_PACKET` input (on-screen keyboards, automation) this way too. The candidate window is placed at
//!   the cursor's cell. On macOS a dead key never goes to the input method: the terminal composes it with the next key
//!   (`input::DeadKeys`), its accent the preedit meanwhile, and drops it when the view loses the keyboard. There a
//!   composition is typed when another view of the window gets the focus, and stays when the window is left. On each
//!   system a composition and the accent of a dead key are typed when a program's prompt takes the keyboard
//!   ([`end_composition`]). A terminal that holds its keys drops them instead, as no key was pressed.
//! - A terminal that is not ready (its program did not start, or another machine leads the pane) keeps the input in order
//!   ([`Early`]) and takes it as new input once it is ready. The input goes with the keyboard: the view that loses the
//!   keyboard drops it, as no other program may get it. A chord bound to `goto_split` does not wait, as the keys after it
//!   are for the other pane. A key sequence waits, and the input after one that ended in a `goto_split` is dropped.
//! - Input on a cover asks for the lead and is no input for the program, and a key's repeats are none. The input after
//!   it waits while the lead is on its way. If the pane does not get the lead, that input is dropped.
//! - Focus reports (mode 1004): the view holds the keyboard and its window is active; sent on each change.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, CursorHideMode, EntityInputHandler, FocusHandle, KeyUpEvent, Keystroke,
    Pixels, Subscription, UTF16Selection, WeakEntity, Window, point, px, size,
};
use ngterm_core::ghostty_config::binds::{Action, Entry, KeyAction, KeyEffect, Keyboard, Mods, Performer, Queued};
use ngterm_core::keymap::TypingSurface;
use ngterm_term::{ClipboardLocation, KeyPosition, Pane, SelectionText, Typing};

use super::input::{DeadKeys, KeyStroke};
use super::{EFFECTS, Shared, Terminal, TerminalSurface, TerminalView, ViewRole, run_effect, through_newest_urgent};

/// A terminal owner view the interceptor can hand keys to.
struct Owner {
    /// The terminal's [`Shared::key`].
    key: u64,
    focus: FocusHandle,
    view: WeakEntity<TerminalView>,
    shared: Weak<Shared>,
    /// The window the view last painted in.
    window: Option<AnyWindowHandle>,
}

thread_local! {
    static OWNERS: RefCell<Vec<Owner>> = const { RefCell::new(Vec::new()) };
}

/// Registers an owner view (its terminal's input).
pub(super) fn register(focus: &FocusHandle, view: WeakEntity<TerminalView>, shared: &Rc<Shared>) {
    OWNERS.with_borrow_mut(|owners| {
        owners.retain(|owner| owner.shared.strong_count() > 0 && owner.view.upgrade().is_some());
        owners.push(Owner {
            key: shared.key(),
            focus: focus.clone(),
            view,
            shared: Rc::downgrade(shared),
            window: None,
        });
    });
}

/// Records the window terminal `key`'s owner painted in.
pub(super) fn painted_in(key: u64, window: AnyWindowHandle) {
    OWNERS.with_borrow_mut(|owners| {
        for owner in owners.iter_mut() {
            if owner.shared.upgrade().is_some_and(|shared| shared.key() == key) {
                owner.window = Some(window);
            }
        }
    });
}

/// The window terminal `key`'s owner painted in last.
pub(super) fn window_of(key: u64) -> Option<AnyWindowHandle> {
    OWNERS.with_borrow(|owners| {
        owners
            .iter()
            .find(|owner| owner.shared.upgrade().is_some_and(|shared| shared.key() == key))
            .and_then(|owner| owner.window)
    })
}

/// The owner views of every other live terminal than `key`.
fn other_views(key: u64) -> Vec<WeakEntity<TerminalView>> {
    OWNERS.with_borrow(|owners| {
        owners
            .iter()
            .filter(|owner| owner.shared.upgrade().is_some_and(|shared| shared.key() != key))
            .map(|owner| owner.view.clone())
            .collect()
    })
}

/// Every live terminal with an owner view.
fn all_terminals() -> Vec<Rc<Shared>> {
    OWNERS.with_borrow(|owners| owners.iter().filter_map(|owner| owner.shared.upgrade()).collect())
}

/// Puts the copies of this input on their clipboard at its end, as the next input can be a paste anywhere, puts its
/// pastes in before the next key, and lets a `goto_split` or a search move the focus, as the next key belongs to what
/// gets it. The work that came before them goes first, in its order. Whether there was any.
pub(crate) fn run_urgent(cx: &mut App) -> bool {
    if EFFECTS.with_borrow(|queued| through_newest_urgent(queued)) == 0 {
        return false;
    }
    for shared in all_terminals() {
        let _ = shared.terminal.update(cx, Terminal::take_events);
    }
    let queued: Vec<_> = EFFECTS.with_borrow_mut(|queued| queued.drain(..through_newest_urgent(queued)).collect());
    for (terminal, effect) in queued {
        let _ = terminal.update(cx, |terminal, cx| run_effect(&terminal.shared, effect, cx));
    }
    true
}

/// The owner view holding `window`'s keyboard.
fn focused(window: &Window) -> Option<(WeakEntity<TerminalView>, Rc<Shared>)> {
    OWNERS.with_borrow(|owners| {
        owners
            .iter()
            .find(|owner| owner.focus.is_focused(window))
            .and_then(|owner| Some((owner.view.clone(), owner.shared.upgrade()?)))
    })
}

/// Types what the terminal that holds `window`'s keyboard composes, or drops it if the terminal holds its keys; whether
/// the terminal does. The caller ends the composition of the system in the same way.
pub fn end_composition(window: &Window, cx: &mut App) -> bool {
    let Some((view, shared)) = focused(window) else {
        return false;
    };
    let _ = view.update(cx, TerminalView::type_composition);
    shared.holds_keys()
}

/// The [`Shared::key`] of the terminal that holds `window`'s keyboard, also of one whose program is gone.
#[must_use]
pub fn with_keyboard(window: &Window) -> Option<u64> {
    OWNERS.with_borrow(|owners| {
        let owner = owners.iter().find(|owner| owner.focus.is_focused(window))?;
        Some(owner.key)
    })
}

/// A key press for the terminal holding `window`'s keyboard; whether the terminal took it.
pub fn key_down(stroke: &KeyStroke, window: &mut Window, cx: &mut App) -> bool {
    let Some((view, _)) = focused(window) else {
        return false;
    };
    view.update(cx, |view, cx| view.key_down(stroke, window, cx))
        .unwrap_or(false)
}

/// The terminal holding `window`'s keyboard as a custom command's typing surface: its owner and its selection now.
#[must_use]
pub fn typing_surface(window: &Window, _cx: &App) -> Option<TypingSurface> {
    let (_, shared) = focused(window)?;
    let owner = shared.owner()?;
    Some(TypingSurface {
        owner,
        selection: shared.pane().and_then(|pane| pane.selection_text(SelectionText::Raw)),
    })
}

/// The most input that waits for a terminal, and for how long: more is no typing, and after that time the user looks at
/// something else.
pub(super) const EARLY_INPUTS: usize = 1024;
pub(super) const EARLY_WAIT: Duration = Duration::from_secs(10);

/// Input that waits for its terminal.
enum EarlyInput {
    Key(KeyStroke),
    Release(KeyStroke),
    Text(String),
}

/// What the user typed in a terminal that is not ready.
#[derive(Default)]
enum Early {
    #[default]
    Empty,
    /// In order, with the time of the first.
    Waits(Instant, Vec<EarlyInput>),
    /// Over a limit: nothing more waits until the terminal is ready, so the program never gets a part of the text.
    Dropped,
}

impl Early {
    fn push(&mut self, input: EarlyInput, now: Instant) {
        match self {
            Self::Empty => *self = Self::Waits(now, vec![input]),
            Self::Waits(_, inputs) if inputs.len() < EARLY_INPUTS => inputs.push(input),
            Self::Waits(..) => *self = Self::Dropped,
            Self::Dropped => {}
        }
    }

    fn into_inputs(self, now: Instant) -> Vec<EarlyInput> {
        match self {
            Self::Waits(since, inputs) if now.duration_since(since) < EARLY_WAIT => inputs,
            _ => Vec::new(),
        }
    }
}

/// The owner view's keyboard state.
#[derive(Default)]
pub(super) struct KeyState {
    /// ghostty's half-typed sequence and active key tables.
    pub(super) keyboard: Keyboard,
    /// The keys a half-typed sequence held back, in order.
    queued: Vec<KeyStroke>,
    /// The input that waits until the terminal is ready.
    early: Early,
    /// The focus last reported to the program; `None` before the first report.
    reported: Option<bool>,
    /// Whether the view held its active window's keyboard when last seen: a change drops a pending dead key and
    /// refreshes the IME coordinates.
    held: Option<bool>,
    /// The focused view's last laid-out candidate rectangle, including element origin and metrics.
    ime_bounds: Option<Bounds<Pixels>>,
    /// The dead key waiting for the next key (macOS).
    dead_keys: DeadKeys,
    /// The key that handed a held question back or that a hold took, until its release: its repeats stay off the
    /// program.
    spent: Option<u32>,
    subscriptions: Vec<Subscription>,
}

/// The binds' performer: actions on this terminal ([`TerminalSurface::perform`]), `all:` actions on every terminal,
/// the sequence's held keys sent on `end_key_sequence`. An `all:` action of the keyboard itself (the key tables,
/// `end_key_sequence`) goes to the other terminals' keyboards right away, so a chained action after it reaches each
/// terminal after the keys it flushed, as Ghostty runs each action on every surface in turn.
struct KeyPerformer<'a> {
    surface: &'a TerminalSurface,
    pane: &'a Pane,
    stroke: &'a KeyStroke,
    queued: &'a mut Vec<KeyStroke>,
    app: &'a mut App,
    /// Whether the pane's question went back, once this key asked the core.
    handed_back: Option<bool>,
}

impl KeyPerformer<'_> {
    /// Whether the program gets no input of this key, as the key gives the pane's question back. Asked only where the
    /// key has input for the program, so a binding that sends none leaves the question. `typed`: a key of that input
    /// can be the first key ([`can_hand_back`]).
    fn hands_back(&mut self, typed: bool) -> bool {
        if typed && self.handed_back.is_none() {
            self.handed_back = Some(self.surface.shared().hand_back_question(self.app));
        }
        self.handed_back == Some(true)
    }

    /// As [`Self::hands_back`], for the input that `action` has.
    fn action_hands_back(&mut self, action: &Action) -> bool {
        action.pty_bytes().is_some() && self.hands_back(can_hand_back(self.stroke))
    }

    fn encode(&mut self) {
        let shared = self.surface.shared();
        if shared.holds_keys() {
            if self.pane.encodes_key(&self.stroke.input()) {
                shared.takes_input();
            }
            return;
        }
        if !self.hands_back(can_hand_back(self.stroke)) {
            send(self.surface.shared(), self.pane, [self.stroke.clone()]);
        }
    }
}

/// Whether `stroke` can be the first key in a pane that holds a question (upstream's `HeldQuestionKey.consumes`): a
/// chord with Command is the app's. A repeat can too, as its press can be a binding that left the question.
fn can_hand_back(stroke: &KeyStroke) -> bool {
    stroke.action != KeyAction::Release && !stroke.mods.contains(Mods::SUPER)
}

/// Who took a key press.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyTaker {
    Terminal,
    /// The terminal has no pane and waits for none.
    Window,
    /// Nobody: a hold took the key, it gave back the question that the pane held for the phones, or it repeats such a
    /// key ([`KeyState::spent`]).
    Spent,
}

/// Whether `action` belongs to a terminal's keyboard (`Keyboard::apply`), not to the terminal.
fn keyboard_action(action: &Action) -> bool {
    matches!(
        action,
        Action::ActivateKeyTable(_)
            | Action::ActivateKeyTableOnce(_)
            | Action::DeactivateKeyTable
            | Action::DeactivateAllKeyTables
            | Action::EndKeySequence
    )
}

impl Performer for KeyPerformer<'_> {
    fn perform(&mut self, action: &Action) -> bool {
        self.action_hands_back(action) || self.surface.perform(action)
    }

    fn perform_all(&mut self, action: &Action) {
        if self.action_hands_back(action) {
            return;
        }
        let this = self.surface.shared().key();
        if keyboard_action(action) {
            // this keyboard already applied it (`Keyboard::fire`)
            for view in other_views(this) {
                let _ = view.update(self.app, |view, cx| view.apply_broadcast(action, cx));
            }
            return;
        }
        let _ = self.surface.perform(action);
        for shared in all_terminals().into_iter().filter(|shared| shared.key() != this) {
            let _ = TerminalSurface::new(shared).perform(action);
        }
    }

    fn flush_sequence(&mut self) {
        if self.hands_back(self.queued.iter().any(can_hand_back)) {
            self.queued.clear();
        }
        send_queued(self.surface.shared(), self.pane, self.queued);
    }
}

/// Encodes keys to the pane, in order; dropped in read-only mode (`toggle_readonly`).
fn send(shared: &Shared, pane: &Pane, keys: impl IntoIterator<Item = KeyStroke>) {
    if shared.is_readonly() {
        return;
    }
    for key in keys {
        encode(pane, &key);
    }
}

/// Sends the keys that a half-typed sequence held back: each press, but an autorepeat or a release only if the program
/// holds the key when its turn comes.
fn send_queued(shared: &Shared, pane: &Pane, queued: &mut Vec<KeyStroke>) {
    let holds = |key: &KeyStroke| key.action == KeyAction::Press || pane.holds_key(&key.input());
    send(shared, pane, queued.drain(..).filter(holds));
}

/// Sends a key event of the keyboard to the program. Only a release in place of a real one goes past here
/// ([`TerminalView::end_presses`]).
fn encode(pane: &Pane, key: &KeyStroke) {
    if let Err(err) = pane.key(&key.input()) {
        tracing::warn!(target: "ngterm::surface", %err, "a key did not reach the terminal");
    }
}

/// Ctrl+V on a remote pane, which pastes this machine's clipboard where no binding takes it (upstream's remote paste).
fn remote_ctrl_v(shared: &Shared, stroke: &KeyStroke) -> bool {
    shared.spec.remote_host.is_some()
        && stroke.mods & (Mods::CTRL | Mods::ALT | Mods::SHIFT | Mods::SUPER) == Mods::CTRL
        && super::input::chord(stroke).is_some_and(|chord| chord.key == "v")
}

/// Typing follows the live `selection-clear-on-typing`, for a key and for committed text alike.
fn set_typing(shared: &Shared, pane: &Pane) {
    pane.set_typing(Typing {
        scroll_to_bottom: true,
        clear_selection: shared.config().selection_clear_on_typing,
    });
}

impl TerminalView {
    /// A key press the interceptor handed this view (module docs); whether the terminal took it.
    pub(super) fn key_down(&mut self, stroke: &KeyStroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let stroke = stroke.with_option_as_alt(self.shared.config().macos_option_as_alt);
        let stroke = stroke.as_ref();
        // ahead of a composition, so a dead key is the first key too
        if stroke.composing {
            if self.repeats_spent(stroke) {
                return true;
            }
            if can_hand_back(stroke) && self.shared.hand_back_question(cx) {
                self.keys.spent = Some(stroke.identity);
                cx.notify();
                return true;
            }
        }
        #[cfg(target_os = "macos")]
        let Some(stroke) = self.compose(stroke, cx) else {
            cx.notify();
            return true;
        };
        #[cfg(target_os = "macos")]
        let stroke = stroke.as_ref();
        if stroke.composing {
            return false;
        }
        let taker = self.take_key(stroke, cx);
        run_urgent(cx);
        if taker != KeyTaker::Spent {
            let keystroke = super::input::status_keystroke(stroke);
            self.terminal
                .update(cx, |_, cx| cx.emit(super::TerminalEvent::Keystroke(keystroke)));
        }
        taker != KeyTaker::Window
    }

    /// Takes a key press that no composition keeps, a new one or one that waited.
    fn take_key(&mut self, stroke: &KeyStroke, cx: &mut Context<Self>) -> KeyTaker {
        if self.repeats_spent(stroke) {
            return KeyTaker::Spent;
        }
        let waits = self.awaits_ready();
        if waits && self.goes_to_split(stroke) {
            return KeyTaker::Terminal;
        }
        // a paste on a covered pane is refused there and keeps the lead, as upstream's Edit ▸ Paste
        if self.shared.lead_covered() && self.pastes(stroke) {
            self.shared.queue(super::Effect::Paste(ClipboardLocation::Standard));
            return KeyTaker::Terminal;
        }
        let held = self.shared.takes_every_key();
        if waits {
            self.keys.early.push(EarlyInput::Key(stroke.clone()), now(cx));
            return KeyTaker::Terminal;
        }
        if held {
            self.keys.spent = Some(stroke.identity);
            return KeyTaker::Spent;
        }
        let Some(pane) = self.shared.pane().filter(|_| self.shared.is_realized()) else {
            return KeyTaker::Window;
        };
        // a key that types something ends a composition the platform left on screen (a completed dead key)
        if !stroke.text.is_empty() && self.shared.preedit().is_some() {
            self.shared.set_preedit(None);
        }
        if stroke.action == KeyAction::Press {
            self.end_presses(stroke.input().position());
        }
        let config = self.shared.config();
        set_typing(&self.shared, &pane);
        let surface = TerminalSurface::new(Rc::clone(&self.shared));
        let KeyState { keyboard, queued, .. } = &mut self.keys;
        let mut performer = KeyPerformer {
            surface: &surface,
            pane: &pane,
            stroke,
            queued,
            app: cx,
            handed_back: None,
        };
        let result = keyboard.handle(&config.keybinds, &stroke.input().binds_event(), &mut performer);
        match result.queued {
            Queued::Keep => {}
            Queued::Flush => performer.flush_sequence(),
            Queued::Drop => performer.queued.clear(),
        }
        match result.effect {
            KeyEffect::Encode if remote_ctrl_v(&self.shared, stroke) && !self.shared.holds_keys() => {
                self.shared.queue(super::Effect::Paste(ClipboardLocation::Standard));
            }
            KeyEffect::Encode => performer.encode(),
            KeyEffect::Queue => performer.queued.push(stroke.clone()),
            KeyEffect::Consumed | KeyEffect::Closed | KeyEffect::Ignored => {}
        }
        let handed_back = performer.handed_back == Some(true);
        cx.notify();
        if handed_back {
            self.keys.spent = Some(stroke.identity);
            KeyTaker::Spent
        } else {
            KeyTaker::Terminal
        }
    }

    /// Whether `stroke` is an autorepeat of the spent key ([`KeyState::spent`]). A fresh press of that key is a new one,
    /// whose release went elsewhere.
    fn repeats_spent(&mut self, stroke: &KeyStroke) -> bool {
        if self.keys.spent != Some(stroke.identity) {
            return false;
        }
        if stroke.action != KeyAction::Repeat {
            self.keys.spent = None;
        }
        stroke.action == KeyAction::Repeat
    }

    /// Whether a binding of `stroke` moves the focus to another pane, which it then does.
    fn goes_to_split(&self, stroke: &KeyStroke) -> bool {
        let config = self.shared.config();
        let bound = self
            .keys
            .keyboard
            .binding(&config.keybinds, &stroke.input().binds_event());
        let Some(Entry::Leaf(leaf)) = bound else {
            return false;
        };
        let target = leaf.actions.iter().find_map(|action| match action {
            Action::GotoSplit(focus) if self.shared.split_reaches(*focus) => Some(*focus),
            _ => None,
        });
        if let Some(focus) = target {
            self.shared
                .queue(super::Effect::Emit(super::TerminalEvent::GotoSplit(focus)));
        }
        target.is_some()
    }

    /// Whether `stroke` pastes the clipboard: a binding to `paste_from_clipboard`, or a Ctrl+V on a remote pane that
    /// no binding takes or whose binding can send it on to the encoder.
    fn pastes(&self, stroke: &KeyStroke) -> bool {
        let config = self.shared.config();
        match self
            .keys
            .keyboard
            .binding(&config.keybinds, &stroke.input().binds_event())
        {
            Some(Entry::Leaf(leaf)) => {
                leaf.actions.contains(&Action::PasteFromClipboard)
                    || leaf.may_encode() && remote_ctrl_v(&self.shared, stroke)
            }
            Some(Entry::Leader(_)) => false,
            None => !self.keys.keyboard.in_sequence() && remote_ctrl_v(&self.shared, stroke),
        }
    }

    /// Another terminal's `all:` binding changed every keyboard: the key tables, or `end_key_sequence` (this
    /// keyboard's held keys sent).
    fn apply_broadcast(&mut self, action: &Action, cx: &mut Context<Self>) {
        let config = self.shared.config();
        if self.keys.keyboard.apply(&config.keybinds, action).is_some()
            && *action == Action::EndKeySequence
            && let Some(pane) = self.shared.pane().filter(|_| self.shared.is_realized())
        {
            // typed in this pane, so they give its question back as a sequence that breaks off here does
            if self.keys.queued.iter().any(can_hand_back) && self.shared.hand_back_question(cx) {
                self.keys.queued.clear();
            }
            send_queued(&self.shared, &pane, &mut self.keys.queued);
        }
        cx.notify();
    }

    /// A key went up while this view held the keyboard.
    pub(super) fn key_up(&mut self, event: &KeyUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // the quick terminal's window has no key-up listener of its own for the key monitor
        let _ = crate::keymap_dispatch::key_up(event, window, cx);
        let stroke = KeyStroke::new(&event.keystroke, &super::input::current_source(&event.keystroke), true);
        if matches!(self.keys.early, Early::Waits(..)) {
            self.keys.early.push(EarlyInput::Release(stroke), now(cx));
        } else {
            self.release(&stroke);
        }
    }

    /// Whether input waits: the terminal is not ready, or it did not take the input that came before. Under a cover it
    /// waits only for a lead that is on its way, as it asks for the lead otherwise.
    fn awaits_ready(&self) -> bool {
        let waits = if self.shared.lead_covered() {
            self.shared.lead_comes()
        } else {
            self.shared.is_unready() || !matches!(self.keys.early, Early::Empty)
        };
        self.role == ViewRole::Owner && waits
    }

    /// Takes the input that waited, in order, once the terminal is ready and if it still has the keyboard.
    fn take_early_input(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.shared.is_unready() || matches!(self.keys.early, Early::Empty) {
            return;
        }
        let early = std::mem::take(&mut self.keys.early);
        // a program that ended meanwhile gets none, and the input was no answer to the hold
        if !self.focus.is_focused(window) || self.shared.holds_keys() {
            return;
        }
        let shared = Rc::clone(&self.shared);
        for input in early.into_inputs(now(cx)) {
            match input {
                EarlyInput::Key(stroke) => {
                    self.take_key(&stroke, cx);
                }
                EarlyInput::Release(stroke) => self.release(&stroke),
                EarlyInput::Text(text) => self.send_text(&text, cx),
            }
            // a paste goes in before the input that came after it
            let effects = shared.take_effects();
            let leaves = effects.iter().any(super::Effect::moves_focus);
            for effect in effects {
                self.terminal.update(cx, |_, cx| run_effect(&shared, effect, cx));
            }
            // a sequence that ended in a `goto_split`, or a search that started
            if leaves {
                break;
            }
        }
        crate::main_loop::run_after_input(cx);
        cx.notify();
    }

    /// Drops the input that waited, as its program does not get it.
    pub(crate) fn drop_early(&mut self) {
        self.keys.early = Early::Empty;
    }

    /// This view replaces `old` with the keyboard, and takes the input that waited there.
    pub(crate) fn continue_input(&mut self, old: &mut Self) {
        self.keys.early = std::mem::take(&mut old.keys.early);
    }

    /// A key release. The program gets it only for a key that it holds, whatever the app's keymap, the binds, a held
    /// question and read-only mode say. A half-typed sequence gets it too, as the press can wait there ([`send_queued`]).
    fn release(&mut self, stroke: &KeyStroke) {
        self.keys.spent.take_if(|key| *key == stroke.identity);
        let Some(pane) = self.shared.pane().filter(|_| self.shared.is_realized()) else {
            return;
        };
        let stroke = stroke.with_option_as_alt(self.shared.config().macos_option_as_alt);
        if pane.holds_key(&stroke.input()) {
            encode(&pane, &stroke);
        }
        if !self.keys.queued.is_empty() {
            self.keys.queued.push(stroke.into_owned());
        }
    }

    /// Releases the key at `only`, or each key, in place of a real release that did not come here.
    fn end_presses(&mut self, only: Option<KeyPosition>) {
        let Some(pane) = self.shared.pane().filter(|_| self.shared.is_realized()) else {
            return;
        };
        let queued = &mut self.keys.queued;
        let ended =
            |key: &&KeyStroke| key.action == KeyAction::Press && (only.is_none() || key.input().position() == only);
        let releases: Vec<_> = queued.iter().filter(ended).cloned().map(KeyStroke::released).collect();
        queued.extend(releases);
        if let Err(err) = pane.release_held(only) {
            tracing::warn!(target: "ngterm::surface", %err, "the release of a key did not reach the terminal");
        }
    }

    /// The view loses the keyboard, or goes with its window: each key goes up (Ghostty's `Surface.focusCallback`). The
    /// real release then finds no key that is down, and the program gets no autorepeat of a key that went up.
    pub(crate) fn release_keys(&mut self) {
        self.end_presses(None);
        crate::keymap_dispatch::terminal_left(self.shared.key());
    }

    /// What the owner view keeps up with each render: its focus subscriptions, the focus report, and GPUI's cursor
    /// hide mode from `mouse-hide-while-typing`.
    pub(super) fn watch_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.watch_focus(window, cx);
        self.sync_focus(window, cx);
        let hide = if self.shared.config().mouse.hide_while_typing {
            CursorHideMode::OnTyping
        } else {
            CursorHideMode::Never
        };
        if cx.cursor_hide_mode() != hide {
            cx.set_cursor_hide_mode(hide);
        }
    }

    /// Subscribes to the view's focus and its window's activation, once (the first render has the window).
    fn watch_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keys.subscriptions.is_empty() {
            return;
        }
        let focus = self.focus.clone();
        let terminal = self.terminal.clone();
        self.keys.subscriptions = vec![
            cx.observe_in(&terminal, window, |view, _, window, cx| {
                view.take_early_input(window, cx);
            }),
            cx.on_focus_in(&focus, window, Self::sync_focus),
            cx.on_focus_out(&focus, window, |view, _, window, cx| view.sync_focus(window, cx)),
            cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.keyboard_lost(cx);
                }
                view.sync_focus(window, cx);
            }),
        ];
    }

    /// Reports a focus change to a program in focus-reporting mode; the state the pane starts in is no change.
    fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if self.keys.reported != Some(focused) {
            self.focus_changed();
        }
        if self.keys.held.replace(focused) != Some(focused) {
            if !focused {
                self.drop_dead_key();
                self.drop_early();
                self.release_keys();
            }
            if focused {
                // what the input context composes is this view's only if it shows here
                #[cfg(target_os = "macos")]
                if self.shared.preedit().is_none() {
                    crate::macos::discard_marked_text(window, cx);
                }
                window.invalidate_character_coordinates();
            }
        }
        #[cfg(target_os = "macos")]
        if !self.focus.is_focused(window) && self.type_composition(cx) {
            // the window has one input context, which the next view takes
            crate::macos::discard_marked_text(window, cx);
        }
        if self.report_focus(focused) {
            cx.notify();
        }
    }

    /// Reports `focused` to a program in focus-reporting mode when it differs from the last report; whether it did.
    /// The first state seen is recorded, not reported (the state the pane starts in is no change).
    fn report_focus(&mut self, focused: bool) -> bool {
        let Some(pane) = self.shared.pane().filter(|_| self.shared.is_realized()) else {
            return false;
        };
        let Some(reported) = self.keys.reported.replace(focused) else {
            return false;
        };
        if reported == focused {
            return false;
        }
        if let Err(err) = pane.focus(focused) {
            tracing::debug!(target: "ngterm::surface", %err, "focus report failed");
        }
        true
    }

    /// The view's window is going with the view still holding the focus the program was told of, while the terminal
    /// lives on (the quick terminal's hide: a removed window reports no blur or deactivation): the program is told the
    /// focus left, as a deactivation would. What the program was told last, for the view that takes over
    /// ([`Self::continue_focus_reports`]).
    pub(crate) fn release_focus_reports(&mut self) -> Option<bool> {
        if self.keys.reported == Some(true) {
            self.report_focus(false);
        }
        self.keys.reported
    }

    /// A new view of a terminal another view reported focus for: its reports continue from `reported`, what the
    /// program was told last ([`Self::release_focus_reports`]), so its first focus is reported as a change.
    pub(crate) fn continue_focus_reports(&mut self, reported: Option<bool>) {
        self.keys.reported = reported;
    }

    /// A press through the terminal's dead-key composition (`input::DeadKeys`): the key to go on with, or `None` when
    /// the key only composes.
    #[cfg(target_os = "macos")]
    fn compose<'a>(&mut self, stroke: &'a KeyStroke, cx: &mut App) -> Option<std::borrow::Cow<'a, KeyStroke>> {
        use super::input::Compose;
        match self.keys.dead_keys.compose(stroke) {
            Compose::Pass => Some(std::borrow::Cow::Borrowed(stroke)),
            Compose::Dropped => {
                self.shared.set_preedit(None);
                Some(std::borrow::Cow::Borrowed(stroke))
            }
            Compose::Cancelled => {
                self.shared.set_preedit(None);
                None
            }
            Compose::Pending { accent, committed } => {
                self.send_text(&committed, cx);
                self.shared.set_preedit(Some(accent));
                None
            }
            Compose::Composed(text) => {
                let mut composed = stroke.clone();
                composed.text = text;
                composed.composing = false;
                Some(std::borrow::Cow::Owned(composed))
            }
        }
    }

    /// Ends a dead key's composition, its accent unsent.
    fn drop_dead_key(&mut self) {
        if self.keys.dead_keys.is_pending() {
            self.keys.dead_keys.clear();
            self.shared.set_preedit(None);
        }
    }

    /// Types what the input method composes here. Whether there was something.
    fn type_composition(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.shared.preedit() else {
            return false;
        };
        if self.shared.holds_keys() {
            self.keys.dead_keys.clear();
            self.shared.set_preedit(None);
        } else {
            self.commit(&text, cx);
        }
        cx.notify();
        true
    }

    /// Text an input method committed: typed, the composition ended.
    fn commit(&mut self, text: &str, cx: &mut App) {
        self.keys.dead_keys.clear();
        self.shared.set_preedit(None);
        self.send_text(text, cx);
    }

    /// Types `text`, new or that waited. It gives a held question back, and the program gets it too.
    fn send_text(&mut self, text: &str, cx: &mut App) {
        if text.is_empty() {
            return;
        }
        let waits = self.awaits_ready();
        let held = self.shared.takes_input();
        if waits {
            self.keys.early.push(EarlyInput::Text(text.to_owned()), now(cx));
        }
        if waits || held {
            return;
        }
        self.shared.hand_back_question(cx);
        if self.shared.is_readonly() {
            return;
        }
        let Some(pane) = self.shared.pane().filter(|_| self.shared.is_realized()) else {
            return;
        };
        set_typing(&self.shared, &pane);
        if let Err(err) = pane.type_text(text) {
            tracing::warn!(target: "ngterm::surface", %err, "input method text did not reach the terminal");
        }
    }

    /// Push changed geometry after layout, including cursor motion from output before composition starts.
    /// GPUI resolves the current input handler on the next frame, after this frame installs it.
    pub(super) fn sync_ime_coordinates(&mut self, element: Bounds<Pixels>, focused: bool, window: &Window) {
        let bounds = focused.then(|| self.cursor_bounds(element)).flatten();
        if self.keys.ime_bounds != bounds {
            self.keys.ime_bounds = bounds;
            if bounds.is_some() {
                window.invalidate_character_coordinates();
            }
        }
    }

    /// The candidate rectangle in window coordinates. Linux follows Ghostty's GTK `updateImePosition`
    /// (83fb956): cell midpoint, one pixel wide, full cell height snapped outward. The native
    /// `AppKit` and Windows caret paths keep the full cell.
    fn cursor_bounds(&self, element: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let frame = self.painted.as_ref()?;
        let position = frame.cursor.position?;
        let laid = self.shared.laid.get()?;
        let scale = self.shared.scale().max(1.0);
        let metrics = self.shared.metrics();
        let to_px = |device: u32| {
            #[expect(clippy::cast_precision_loss, reason = "pixel counts are far below 2^24")]
            let logical = device as f32 / scale;
            px(logical)
        };
        let x = laid.padding.left + u32::from(position.column) * metrics.cell_width;
        let y = laid.padding.top + u32::from(position.row) * metrics.cell_height;
        let cell = Bounds::new(
            element.origin + point(to_px(x), to_px(y)),
            size(to_px(metrics.cell_width), to_px(metrics.cell_height)),
        );
        #[cfg(target_os = "linux")]
        {
            let top = f32::from(cell.origin.y).floor();
            let bottom = f32::from(cell.bottom()).ceil();
            Some(Bounds::new(
                point(px(f32::from(cell.origin.x + cell.size.width / 2.0).floor()), px(top)),
                size(px(1.0), px((bottom - top).max(1.0))),
            ))
        }
        #[cfg(not(target_os = "linux"))]
        Some(cell)
    }
}

/// The time of GPUI's clock, which a test moves.
fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

/// The length of `text` in UTF-16 units.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.shared.preedit().as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        // a dead key's accent is the terminal's own: the next key must come to it, not to the input context
        if self.keys.dead_keys.is_pending() {
            return None;
        }
        self.shared.preedit().map(|preedit| 0..utf16_len(&preedit))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.keys.dead_keys.clear();
        self.shared.set_preedit(None);
        cx.notify();
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // GPUI on macOS gives a printable key to an active input method first, unless this is false at that key
        let question = self.keys.spent.is_some() || self.shared.holds_question();
        if !cfg!(target_os = "macos") || !question {
            return true;
        }
        let keystroke = Keystroke::default();
        let source = super::input::current_source(&keystroke);
        let stroke = KeyStroke::new(&keystroke, &source, false);
        let repeats = stroke.action == KeyAction::Repeat && self.keys.spent == Some(stroke.identity);
        !(repeats || can_hand_back(&stroke) && self.shared.holds_question())
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::main_loop::run_after_input(cx);
        if !text.is_empty() {
            self.terminal.update(cx, |_, cx| {
                cx.emit(super::TerminalEvent::Keystroke(
                    ngterm_core::model::StatusKeystroke::Other,
                ));
            });
        }
        self.commit(text, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // the input method keeps this text, so the question goes back now, not at the commit
        if !new_text.is_empty() {
            self.shared.hand_back_question(cx);
        }
        self.shared.set_preedit(Some(new_text.to_owned()));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui_kit::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
#[path = "keyboard_tests.rs"]
pub(crate) mod tests;
