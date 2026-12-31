//! Input into a pane: keys, the mouse, focus reports, pastes and viewport scrolling.
//!
//! Each is encoded under the VT lock, because the encoders read the terminal's current modes (cursor and keypad
//! application, the Kitty keyboard flags, the mouse tracking mode and format, bracketed paste), and the bytes are
//! queued for the child while the lock is still held, so they can never overtake or fall behind a reply the terminal
//! queued in between. The queue is the pane's bounded input queue ([`Pane::write`]): a child that reads nothing makes
//! input fail with [`PaneError::Backpressure`] instead of growing it.
//!
//! The key is the toolkit-neutral [`KeyInput`]: the frontend builds one per key event. It routes a press or an
//! autorepeat through ngterm's keymap and ghostty's binds first ([`KeyInput::binds_event`],
//! `ngterm_core::ghostty_config::binds::Keyboard`), and hands it to [`Pane::key`] when the binds let it through. The
//! binds have no part in a release: it goes to [`Pane::key`] when the program holds the key ([`Pane::holds_key`]).

use bitflags::bitflags;
use ngterm_core::attach_bridge::keys::frames;
use ngterm_core::attach_bridge::text::TextChannel;
use ngterm_core::ghostty_config::binds::{KeyAction, KeyEvent, Mods, PHYSICAL_KEYS, PhysicalKey};
use ngterm_ghostty_vt as vt;

use crate::PaneError;
use crate::effects::ClipboardLocation;
use crate::pane::GridSize;
use crate::pane::{Pane, Vt, lock};

bitflags! {
    /// Which held modifiers are the right-hand key (meaningful only with the modifier itself held).
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct ModSides: u8 {
        const SHIFT = 1;
        const CTRL = 1 << 1;
        const ALT = 1 << 2;
        const SUPER = 1 << 3;
    }
}

/// A key event as the frontend saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInput<'a> {
    pub action: KeyAction,
    /// The key's position on the keyboard, whatever the layout; [`PhysicalKey::UNIDENTIFIED`] when unknown.
    pub key: PhysicalKey,
    pub mods: Mods,
    pub sides: ModSides,
    /// Override the macOS encoder default for this event, after reading the terminal modes.
    pub macos_option_as_alt: bool,
    /// The modifiers the layout used up producing `text` (shift for `A`).
    pub consumed: Mods,
    /// Part of an input-method composition (a dead key, a preedit).
    pub composing: bool,
    /// What the key types under the layout, before Ctrl/Alt transformations; empty for none.
    pub text: &'a str,
    /// The character the key types with no modifier, under the layout (the Kitty protocol's key code).
    pub unshifted: Option<char>,
    /// What the frontend names the key by, the same for its press and its release; `None` for input that no key made.
    /// The pane holds no key without a [`KeyInput::position`] ([`Pane::holds_key`]).
    pub identity: Option<u32>,
    /// The key as Windows reported it, which its win32-input-mode record carries ([`PaneConfig::win32_input`]); `None`
    /// off Windows, and there for input that no key made, which goes as bytes ([`PaneConfig::native_win32_keys`]).
    ///
    /// [`PaneConfig::win32_input`]: crate::PaneConfig::win32_input
    /// [`PaneConfig::native_win32_keys`]: crate::PaneConfig::native_win32_keys
    pub win32: Option<vt::Win32Key>,
}

impl<'a> KeyInput<'a> {
    /// A press of `key` with `mods`, typing `text`; the unshifted character is guessed as the lower case of a
    /// one-character `text` (right for letters; a frontend that knows the layout sets [`KeyInput::unshifted`]
    /// itself, e.g. `1` for a shifted `!`).
    #[must_use]
    pub fn press(key: PhysicalKey, mods: Mods, text: &'a str) -> Self {
        Self {
            action: KeyAction::Press,
            key,
            mods,
            sides: ModSides::empty(),
            macos_option_as_alt: false,
            consumed: Mods::empty(),
            composing: false,
            text,
            unshifted: text
                .chars()
                .next()
                .filter(|_| text.chars().count() == 1)
                .map(|c| c.to_lowercase().next().unwrap_or(c)),
            identity: None,
            win32: None,
        }
    }

    /// Which key this is, the same for its press and its release whatever the modifiers do in between; `None` for input
    /// that no key made.
    #[must_use]
    pub fn position(&self) -> Option<KeyPosition> {
        match self.win32 {
            Some(native) => Some(KeyPosition::Windows(self.key, native.scan_code, native.extended)),
            None => self.identity.map(KeyPosition::Other),
        }
    }

    /// The release of this key.
    #[must_use]
    pub fn released(self) -> Self {
        let mut win32 = self.win32;
        if let Some(key) = win32.as_mut().filter(|_| self.mods.contains(Mods::ALT)) {
            // Windows gives the release of a key no character while Alt is held
            key.character = Some(0);
        }
        Self {
            action: KeyAction::Release,
            composing: false,
            win32,
            ..self
        }
    }

    fn without_text(&self) -> KeyInput<'static> {
        KeyInput {
            action: self.action,
            key: self.key,
            mods: self.mods,
            sides: self.sides,
            macos_option_as_alt: self.macos_option_as_alt,
            consumed: self.consumed,
            composing: self.composing,
            text: "",
            unshifted: self.unshifted,
            identity: self.identity,
            win32: self.win32,
        }
    }

    /// The event ghostty's binds look at (`binds::Keyboard::handle`).
    #[must_use]
    pub fn binds_event(&self) -> KeyEvent<'a> {
        KeyEvent {
            action: self.action,
            key: self.key,
            mods: self.mods,
            text: self.text,
            unshifted: self.unshifted,
        }
    }

    /// The Ctrl and Alt that only made the character of the key, as `AltGr` and a macOS Option do; none for a key that
    /// typed no character with them. The keypad types its characters without them.
    fn alt_gr(&self) -> Mods {
        let typed = !vt::encodable_text(self.text).is_empty() && !self.key.name().starts_with("numpad_");
        let chord = (self.mods - self.consumed).contains(Mods::CTRL);
        if typed && !chord {
            self.consumed & (Mods::CTRL | Mods::ALT)
        } else {
            Mods::empty()
        }
    }

    /// The key as Windows reports it in a record: `AltGr` is the right Alt with the left Ctrl, where a phone and a Mac
    /// give Alt alone.
    fn as_on_windows(&self) -> Self {
        let mut key = *self;
        if self.win32.is_none() && self.alt_gr().contains(Mods::ALT) {
            key.mods |= Mods::CTRL;
            key.consumed |= Mods::CTRL;
            key.sides.remove(ModSides::CTRL);
            key.sides.insert(ModSides::ALT);
        }
        key
    }

    fn engine(&self) -> vt::KeyEvent<'a> {
        vt::KeyEvent {
            action: match self.action {
                KeyAction::Press => vt::KeyAction::Press,
                KeyAction::Repeat => vt::KeyAction::Repeat,
                KeyAction::Release => vt::KeyAction::Release,
            },
            key: engine_key(self.key),
            mods: engine_mods(self.mods, self.sides),
            consumed_mods: engine_mods(self.consumed, self.sides),
            composing: self.composing,
            text: self.text,
            unshifted: self.unshifted,
            win32: self.win32.unwrap_or_default(),
        }
    }
}

/// A key of the keyboard ([`KeyInput::position`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyPosition {
    /// A key of a Windows keyboard: its scan code, and if it is an extended key.
    Windows(PhysicalKey, u8, bool),
    /// [`KeyInput::identity`].
    Other(u32),
    /// A key that goes as an origin's record and has no [`KeyInput::identity`] (a phone's).
    Named(PhysicalKey),
}

/// A key that the program saw go down and did not see go up, as its last press or repeat was.
#[derive(Clone)]
struct HeldKey {
    position: KeyPosition,
    input: KeyInput<'static>,
    text: String,
    /// The program holds it by a win32-input-mode record: only then its release follows as one.
    record: bool,
}

impl HeldKey {
    /// Whether a layout set since the press names the key of `key` as another one.
    fn is_renamed(&self, key: &KeyInput<'_>) -> bool {
        key.action != KeyAction::Press && key.unshifted != self.input.unshifted
    }

    /// The autorepeat or the release `key` of this key, as the program knows the key.
    fn event<'a>(&'a self, key: &KeyInput<'a>) -> KeyInput<'a> {
        let known = KeyInput {
            consumed: self.input.consumed,
            text: &self.text,
            unshifted: self.input.unshifted,
            win32: self.input.win32,
            ..*key
        };
        if key.action == KeyAction::Release {
            known.released()
        } else {
            known
        }
    }
}

/// win32-input-mode.
const WIN32_INPUT: vt::Mode = vt::Mode::dec(9001);
/// The focus reports.
const FOCUS_REPORTS: vt::Mode = vt::Mode::dec(1004);

/// The virtual key and the extended flag of `key`'s `record`: what Windows reported, else the record's own.
fn windows_key(key: &KeyInput<'_>, record: &[u8]) -> Option<(u8, bool)> {
    const EXTENDED: u32 = 0x100;
    if let Some(native) = key.win32 {
        return Some((native.virtual_key, native.extended));
    }
    let fields = std::str::from_utf8(record.strip_prefix(b"\x1b[")?).ok()?;
    let mut fields = fields.split(';');
    let virtual_key = fields.next()?.parse().ok()?;
    let state: u32 = fields.nth(3)?.parse().ok()?;
    Some((virtual_key, state & EXTENDED != 0))
}

/// What a key sends.
struct Encoded {
    bytes: Vec<u8>,
    /// What [`Pane::key`] says of the key.
    typed: bool,
    /// The bytes are a win32-input-mode record.
    record: bool,
}

impl Encoded {
    fn bytes(bytes: Vec<u8>) -> Self {
        Self {
            typed: !bytes.is_empty(),
            bytes,
            record: false,
        }
    }
}

/// Whether a program that reads virtual terminal input would lose `key` to its record: the console host turns the
/// record into other bytes than `legacy`, or into none. docs/development.md has the measurement.
fn stays_legacy(key: &KeyInput<'_>, (virtual_key, extended): (u8, bool), legacy: &[u8]) -> bool {
    const CANCEL: u8 = 0x03;
    const ENTER: u8 = 0x0d;
    const CLEAR: u8 = 0x0c;
    const PAUSE: u8 = 0x13;
    const ESCAPE: u8 = 0x1b;
    const MENU: u8 = 0x5d;
    const F3: u8 = 0x72;
    const F13: u8 = 0x7c;
    const F24: u8 = 0x87;
    const BACKQUOTE: u8 = 0xc0;
    let (ctrl, alt) = (key.mods.contains(Mods::CTRL), key.mods.contains(Mods::ALT));
    let held = key.mods.intersects(Mods::SHIFT | Mods::CTRL | Mods::ALT);
    // a record has no bit for Super, so its reader would get the key without it
    if key.win32.is_none() && key.mods.contains(Mods::SUPER) {
        return true;
    }
    match virtual_key {
        CANCEL | CLEAR | PAUSE | MENU | F13..=F24 => return true,
        F3 if held => return true,
        ESCAPE if alt => return true,
        // the digits and the operators of the keypad
        0x60..=0x69 if ctrl || alt => return true,
        0x6a..=0x6f if ctrl => return true,
        ENTER if ctrl && extended => return true,
        b'0' | BACKQUOTE if ctrl => return true,
        // Space, the digits and the punctuation keys
        b' ' | b'1'..=b'9' | 0xba..=0xbf | 0xdb..=0xe2 if ctrl && alt => return true,
        _ => {}
    }
    legacy.starts_with(b"\x1b[27;") || (legacy.starts_with(b"\x1b[") && legacy.ends_with(b"u"))
}

/// The engine's key for `key`: ghostty's key names and the C API's key enum list the keys in one order.
fn engine_key(key: PhysicalKey) -> vt::Key {
    PHYSICAL_KEYS
        .iter()
        .position(|name| *name == key.name())
        .and_then(vt::Key::from_index)
        .unwrap_or(vt::Key::UNIDENTIFIED)
}

fn engine_mods(mods: Mods, sides: ModSides) -> vt::KeyMods {
    let mut engine = vt::KeyMods::empty();
    for (mod_, side, held, right) in [
        (
            Mods::SHIFT,
            ModSides::SHIFT,
            vt::KeyMods::SHIFT,
            vt::KeyMods::SHIFT_RIGHT,
        ),
        (Mods::CTRL, ModSides::CTRL, vt::KeyMods::CTRL, vt::KeyMods::CTRL_RIGHT),
        (Mods::ALT, ModSides::ALT, vt::KeyMods::ALT, vt::KeyMods::ALT_RIGHT),
        (
            Mods::SUPER,
            ModSides::SUPER,
            vt::KeyMods::SUPER,
            vt::KeyMods::SUPER_RIGHT,
        ),
    ] {
        if mods.contains(mod_) {
            engine |= held;
            if sides.contains(side) {
                engine |= right;
            }
        }
    }
    engine.set(vt::KeyMods::CAPS_LOCK, mods.contains(Mods::CAPS_LOCK));
    engine.set(vt::KeyMods::NUM_LOCK, mods.contains(Mods::NUM_LOCK));
    engine
}

/// A pointer event's kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MouseAction {
    #[default]
    Press,
    Release,
    Motion,
}

/// A mouse button; a wheel step up is [`MouseButton::Four`], down [`MouseButton::Five`], left/right six/seven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Four,
    Five,
    Six,
    Seven,
    Eight,
    Nine,
    Ten,
    Eleven,
}

impl MouseButton {
    const ALL: [Self; 11] = [
        Self::Left,
        Self::Right,
        Self::Middle,
        Self::Four,
        Self::Five,
        Self::Six,
        Self::Seven,
        Self::Eight,
        Self::Nine,
        Self::Ten,
        Self::Eleven,
    ];

    fn engine(self) -> vt::MouseButton {
        match self {
            Self::Left => vt::MouseButton::Left,
            Self::Right => vt::MouseButton::Right,
            Self::Middle => vt::MouseButton::Middle,
            Self::Four => vt::MouseButton::Four,
            Self::Five => vt::MouseButton::Five,
            Self::Six => vt::MouseButton::Six,
            Self::Seven => vt::MouseButton::Seven,
            Self::Eight => vt::MouseButton::Eight,
            Self::Nine => vt::MouseButton::Nine,
            Self::Ten => vt::MouseButton::Ten,
            Self::Eleven => vt::MouseButton::Eleven,
        }
    }

    /// The button's bit in the held set; none for a wheel step (buttons four to seven), which is never released, as
    /// Ghostty keeps wheel reports out of its click state.
    fn bit(self) -> u16 {
        if matches!(self, Self::Four | Self::Five | Self::Six | Self::Seven) {
            return 0;
        }
        let index = Self::ALL.iter().position(|button| *button == self).unwrap_or(0);
        1 << index
    }
}

/// A pointer event; the position is in surface pixels from the pane's top left, padding included.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MouseInput {
    pub action: MouseAction,
    /// `None` for a motion with no button.
    pub button: Option<MouseButton>,
    pub mods: Mods,
    pub x: f32,
    pub y: f32,
}

/// The space around the grid inside the pane's surface, in pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Padding {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

/// Why a paste happens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PasteSource {
    /// The user pasted from a clipboard (a key binding, a menu, a middle click): a program that asked for Kitty
    /// paste events gets one.
    #[default]
    Clipboard,
    /// Text inserted another way (an IME commit, a drop, scripted input): always written as text.
    Text,
}

/// What a paste did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Paste {
    /// The text (framed for the terminal's modes) or a paste event went to the child.
    Written,
    /// Nothing to paste.
    Empty,
    /// The text could run a command (a line ending outside bracketed paste, the bracketed-paste terminator) and the
    /// paste did not allow it: nothing was written. Confirm with the user and paste again with `allow_unsafe`.
    Unsafe,
}

/// What typing does besides sending the key, Ghostty's `scroll-to-bottom = keystroke` and
/// `selection-clear-on-typing` (both on by default): applied when a key other than a modifier sent something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Typing {
    /// Scroll the viewport to the bottom.
    pub scroll_to_bottom: bool,
    /// Clear the selection (Escape always does).
    pub clear_selection: bool,
}

impl Default for Typing {
    fn default() -> Self {
        Self {
            scroll_to_bottom: true,
            clear_selection: true,
        }
    }
}

/// A viewport scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scroll {
    Top,
    Bottom,
    /// By rows; negative is up.
    Rows(isize),
    /// By shell prompts (semantic prompt marks); negative is back.
    Prompts(isize),
    /// To the absolute row (0 is the top of the scrollback), which becomes the first visible one (`scroll_to_row`).
    Row(usize),
}

/// The input side of the VT lock: the encoders and what the mouse encoder needs to know.
pub(crate) struct InputState {
    keys: vt::KeyEncoder,
    win32_input: bool,
    native_win32_keys: bool,
    /// Where the keys go as records to the origin's attach client, which asked for them
    /// ([`ngterm_core::attach_bridge::Message::KeyRecords`]).
    origin_records: Option<TextChannel>,
    /// The one record of the pressed keys, for each keyboard mode, in the order of their last press or repeat.
    held: Vec<HeldKey>,
    mouse: vt::MouseEncoder,
    /// The buttons held, one bit per [`MouseButton`] (wheel steps never count).
    pressed: u16,
    padding: Padding,
    /// The config's `mouse-reporting`: whether a program may have the mouse at all.
    reporting: bool,
    typing: Typing,
}

impl InputState {
    pub(crate) fn new(config: &crate::PaneConfig) -> Result<Self, vt::Error> {
        let mut keys = vt::KeyEncoder::new()?;
        keys.set_legacy_only(config.legacy_keys);
        Ok(Self {
            keys,
            win32_input: config.win32_input,
            native_win32_keys: config.native_win32_keys,
            origin_records: None,
            held: Vec::new(),
            mouse: vt::MouseEncoder::new()?,
            pressed: 0,
            padding: Padding::default(),
            reporting: true,
            typing: Typing::default(),
        })
    }

    /// The keys go as records of `channel` from here on, or not.
    pub(crate) fn send_key_records(&mut self, channel: Option<TextChannel>) {
        self.origin_records = channel;
    }

    /// Whether `key` can go as a record: a key that Windows reported, or one that an origin's record is made of.
    fn takes_record(&self, key: &KeyInput<'_>) -> bool {
        let derived = self.origin_records.is_some() && !self.native_win32_keys && key.key != PhysicalKey::UNIDENTIFIED;
        key.win32.is_some() || derived
    }

    /// [`KeyInput::position`]. A key that goes as an origin's record has one also if the frontend does not name it.
    fn position(&self, key: &KeyInput<'_>) -> Option<KeyPosition> {
        key.position()
            .or_else(|| self.takes_record(key).then_some(KeyPosition::Named(key.key)))
    }

    /// What `key` sends: a win32-input-mode record while the console host asks for them (mode 9001), or a record of the
    /// origin's channel, or the bytes of the other keyboard modes.
    fn encode_key(&mut self, terminal: &mut vt::Terminal, key: &KeyInput<'_>) -> Result<Encoded, vt::Error> {
        let held = self.held(key).is_some_and(|held| held.record);
        let (records, takes_record) = (self.asks_for_records(terminal), self.takes_record(key));
        let mut encode = |key: &KeyInput<'_>, win32_input| {
            let options = vt::KeyOptions {
                // else the library's records take each Option of an Apple device for AltGr
                option_as_alt: key.macos_option_as_alt || win32_input,
                win32_input,
            };
            self.keys.encode_with_options(terminal, &key.engine(), options)
        };
        if !records || !takes_record {
            return encode(key, false).map(Encoded::bytes);
        }
        let reported = key.as_on_windows();
        if key.action == KeyAction::Release {
            let record = if held { encode(&reported, true)? } else { Vec::new() };
            return Ok(self.record(record, false));
        }
        let typed = KeyInput {
            mods: key.mods - key.alt_gr(),
            ..*key
        };
        let legacy = encode(&typed, false)?;
        let record = encode(&reported, true)?;
        // without a record, no single key typed the text (a dead key's accent before it)
        let native = windows_key(key, &record).filter(|_| record.starts_with(b"\x1b["));
        if native.is_none_or(|native| stays_legacy(&typed, native, &legacy)) {
            return Ok(Encoded::bytes(legacy));
        }
        Ok(self.record(record, !legacy.is_empty()))
    }

    /// `record` in the form that its reader takes. A viewer is told what the legacy bytes, which its key `typed` or not,
    /// would tell it: a release and a key that types nothing (a lock key, Print Screen) are no input of its user.
    fn record(&self, record: Vec<u8>, typed: bool) -> Encoded {
        let typed = if self.origin_records.is_some() {
            typed
        } else {
            !record.is_empty()
        };
        let framed = self
            .origin_records
            .as_ref()
            .and_then(|channel| frames(channel, &record));
        Encoded {
            bytes: framed.unwrap_or(record),
            typed,
            record: true,
        }
    }

    /// The key of `key` as the program holds it down.
    fn held(&self, key: &KeyInput<'_>) -> Option<&HeldKey> {
        let position = self.position(key)?;
        self.held.iter().find(|held| held.position == position)
    }

    /// Keeps the record of the pressed keys: `key` went to the program, with input for it or not (`sent`), as a
    /// win32-input-mode `record` or as bytes.
    fn track(&mut self, key: &KeyInput<'_>, sent: bool, record: bool) {
        let repeat = key.action == KeyAction::Repeat;
        let Some(position) = self.position(key).filter(|_| sent || !repeat) else {
            return;
        };
        let index = self.held.iter().position(|held| held.position == position);
        // a press starts the key again, also when its last release never came here
        let before = index.map(|index| self.held.remove(index));
        if key.action == KeyAction::Release || !sent {
            return;
        }
        self.held.push(HeldKey {
            position,
            input: key.without_text(),
            text: key.text.to_owned(),
            // an autorepeat that goes as bytes keeps the key down
            record: record || repeat && before.is_some_and(|held| held.record),
        });
    }

    /// Whether the console host asks for key records.
    fn asks_for_records(&self, terminal: &vt::Terminal) -> bool {
        self.origin_records.is_some() || (self.win32_input && terminal.mode(WIN32_INPUT))
    }

    /// A full reset of `terminal`. Windows' console host asks for its modes only at its start and does not see this
    /// reset, so they stay.
    pub(crate) fn reset(&self, terminal: &mut vt::Terminal) {
        let host = self.win32_input && terminal.mode(WIN32_INPUT);
        let mut kept = vec![WIN32_INPUT, FOCUS_REPORTS];
        kept.retain(|mode| host && terminal.mode(*mode));
        terminal.reset();
        for mode in kept {
            if let Err(err) = terminal.set_mode(mode, true) {
                tracing::warn!(%err, "the terminal did not take a mode of the console host back");
            }
        }
    }

    /// The padding around the grid the pointer positions are measured with.
    pub(crate) fn padding(&self) -> Padding {
        self.padding
    }

    /// Whether pointer events go to the program: it turned a tracking mode on and the config lets it
    /// (Ghostty's `isMouseReporting`).
    pub(crate) fn reporting(&self, terminal: &vt::Terminal) -> bool {
        self.reporting && terminal.mouse_tracking()
    }

    /// Encode one pointer event for the program (the held-button set already updated).
    pub(crate) fn encode_mouse(
        &mut self,
        terminal: &mut vt::Terminal,
        size: GridSize,
        input: &MouseInput,
    ) -> Result<Vec<u8>, vt::Error> {
        let event = vt::MouseEvent {
            action: match input.action {
                MouseAction::Press => vt::MouseAction::Press,
                MouseAction::Release => vt::MouseAction::Release,
                MouseAction::Motion => vt::MouseAction::Motion,
            },
            button: input.button.map(MouseButton::engine),
            mods: engine_mods(input.mods, ModSides::empty()),
            x: input.x,
            y: input.y,
        };
        let geometry = self.geometry(size);
        let pressed = self.pressed != 0;
        self.mouse.encode(terminal, &geometry, pressed, &event)
    }

    fn geometry(&self, size: GridSize) -> vt::MouseGeometry {
        let padding = self.padding;
        vt::MouseGeometry {
            screen_width: u32::from(size.cols) * size.cell_width + padding.left + padding.right,
            screen_height: u32::from(size.rows) * size.cell_height + padding.top + padding.bottom,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
            padding_top: padding.top,
            padding_bottom: padding.bottom,
            padding_right: padding.right,
            padding_left: padding.left,
        }
    }
}

impl Pane {
    /// Send a key to the program, encoded for the terminal's current keyboard modes. Whether it sent anything (a lone
    /// modifier sends nothing, nor does a release outside the Kitty protocol's event reporting and win32-input-mode). A
    /// viewer's key records change only the bytes: the answer stays the one of the legacy encodings. A key other than a
    /// modifier that sent something then does what [`Typing`] says, as Ghostty's `keyCallback` does.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when encoding fails; [`PaneError::Backpressure`] or [`PaneError::Closed`] from the
    /// input queue.
    pub fn key(&self, input: &KeyInput<'_>) -> Result<bool, PaneError> {
        self.key_held(lock(&self.shared().vt), input)
    }

    /// Whether the program saw the key of `input` go down and did not see it go up, in each keyboard mode.
    #[must_use]
    pub fn holds_key(&self, input: &KeyInput<'_>) -> bool {
        lock(&self.shared().vt).input.held(input).is_some()
    }

    /// Whether a program would get input from the key of `input` now ([`Pane::key`]). Sends nothing, and leaves the
    /// record of the pressed keys as it is. The keyboard modes of the terminal decide: a modifier alone has input only
    /// under the Kitty protocol's report of all keys, or as a key record.
    #[must_use]
    pub fn encodes_key(&self, input: &KeyInput<'_>) -> bool {
        let mut vt = lock(&self.shared().vt);
        let Vt {
            terminal, input: state, ..
        } = &mut *vt;
        state.encode_key(terminal, input).is_ok_and(|encoded| encoded.typed)
    }

    /// Send the release of each key that the program holds ([`Pane::holds_key`]), or only of the key at `only`, when the
    /// real one does not come here. The user did not type now, so the selection and the scroll position stay.
    ///
    /// # Errors
    ///
    /// As [`Pane::key`].
    pub fn release_held(&self, only: Option<KeyPosition>) -> Result<(), PaneError> {
        let mut vt = lock(&self.shared().vt);
        for HeldKey {
            position, input, text, ..
        } in vt.input.held.clone()
        {
            if only.is_none_or(|only| only == position) {
                self.send_key(&mut vt, &KeyInput { text: &text, ..input }.released())?;
            }
        }
        Ok(())
    }

    /// [`Pane::key`], only while the program's screen is still the one read at `generation`
    /// ([`crate::ActiveScreen::generation`]): `None`, nothing sent, once the program's output, a resize, a reset or a
    /// clear changed it since. The check and the send are one step under the terminal's lock, so nothing the program
    /// writes lands between them: a key chosen from what [`Pane::active_screen`] read goes only to that screen. The
    /// viewport's scroll, a selection and a search are no part of that screen and change nothing here.
    ///
    /// # Errors
    ///
    /// As [`Pane::key`].
    #[cfg(feature = "screen-read")]
    pub fn key_if(&self, generation: u64, input: &KeyInput<'_>) -> Result<Option<bool>, PaneError> {
        let vt = lock(&self.shared().vt);
        if vt.generation != generation {
            return Ok(None);
        }
        self.key_held(vt, input).map(Some)
    }

    /// [`Pane::key`] under the VT lock `vt`.
    fn key_held(&self, mut vt: std::sync::MutexGuard<'_, Vt>, input: &KeyInput<'_>) -> Result<bool, PaneError> {
        let typed = self.send_key(&mut vt, input)?;
        self.after_typing(vt, typed && !input.key.is_modifier(), input.key.name() == "escape");
        Ok(typed)
    }

    /// Sends a key and keeps the record of the pressed keys; what [`Pane::key`] says of it. A key that the program holds
    /// repeats and goes up as the key that went down, whatever a layout set since names it.
    fn send_key(&self, vt: &mut Vt, input: &KeyInput<'_>) -> Result<bool, PaneError> {
        let Vt {
            terminal, input: state, ..
        } = vt;
        let renamed = state.held(input).filter(|held| held.is_renamed(input)).cloned();
        let input = renamed.as_ref().map_or(*input, |held| held.event(input));
        let Encoded { bytes, typed, record } = state.encode_key(terminal, &input).map_err(PaneError::terminal)?;
        let sent = self.queue(&bytes)?;
        state.track(&input, sent, record);
        Ok(typed)
    }

    /// Type `text` as one press of an unidentified key carrying it, as upstream's `session.type` does
    /// (`ghostty_surface_key` with only the text set); whether it sent anything. Ghostty's encoder sends such a key's
    /// text as it is under every keyboard mode, control characters included (a typed `^C`, which the pane's line
    /// discipline or console turns into the program's interrupt). The library's API takes no control character in a
    /// key's text (`event.h`), so text holding one is written here as the encoder would have written it.
    ///
    /// # Errors
    ///
    /// As [`Pane::key`].
    pub fn type_text(&self, text: &str) -> Result<bool, PaneError> {
        if !text.chars().any(|c| c.is_ascii_control()) {
            return self.key(&KeyInput {
                unshifted: None,
                ..KeyInput::press(PhysicalKey::UNIDENTIFIED, Mods::empty(), text)
            });
        }
        let vt = lock(&self.shared().vt);
        let sent = self.queue(text.as_bytes())?;
        self.after_typing(vt, sent, false);
        Ok(sent)
    }

    /// What a typed key does besides sending (when it `sent` something other than a lone modifier): what [`Typing`]
    /// says, an Escape clearing the selection whatever it says; then the repaint either asks for.
    fn after_typing(&self, mut vt: std::sync::MutexGuard<'_, Vt>, sent: bool, escape: bool) {
        let mut moved = false;
        if sent {
            let typing = vt.input.typing;
            if typing.clear_selection || escape {
                self.clear_selection_held(&mut vt);
            }
            moved = typing.scroll_to_bottom && vt.scroll_to_bottom();
        }
        let repaint = vt.take_cleared_selection() || moved;
        drop(vt);
        if repaint {
            self.shared().wake();
        }
    }

    /// What typing does besides sending the key ([`Typing`]).
    pub fn set_typing(&self, typing: Typing) {
        lock(&self.shared().vt).input.typing = typing;
    }

    /// Send bytes a key binding types (ghostty's `text:`, `csi:`, `esc:` and cursor-key actions) and scroll the
    /// viewport to the bottom, which Ghostty always does for these inputs.
    ///
    /// # Errors
    ///
    /// [`PaneError::Backpressure`] or [`PaneError::Closed`] from the input queue.
    pub fn send(&self, bytes: &[u8]) -> Result<(), PaneError> {
        let mut vt = lock(&self.shared().vt);
        self.queue(bytes)?;
        let moved = vt.scroll_to_bottom();
        drop(vt);
        if moved {
            self.shared().wake();
        }
        Ok(())
    }

    /// Report a pointer event to the program, as the mouse mode it turned on asks; whether anything was reported
    /// (nothing while no program asked or `mouse-reporting` is off, see [`Pane::mouse_tracking`]). A wheel goes
    /// through [`Pane::wheel`] instead.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when encoding fails (a zero cell size); [`PaneError::Backpressure`] or
    /// [`PaneError::Closed`] from the input queue.
    pub fn mouse(&self, input: &MouseInput) -> Result<bool, PaneError> {
        let mut vt = lock(&self.shared().vt);
        let size = vt.size;
        let Vt {
            terminal, input: state, ..
        } = &mut *vt;
        if let Some(button) = input.button {
            match input.action {
                MouseAction::Press => state.pressed |= button.bit(),
                MouseAction::Release => state.pressed &= !button.bit(),
                MouseAction::Motion => {}
            }
        }
        if !state.reporting(terminal) {
            return Ok(false);
        }
        let bytes = state.encode_mouse(terminal, size, input).map_err(PaneError::terminal)?;
        self.queue(&bytes)
    }

    /// Whether pointer events go to the program (it turned mouse reporting on and `mouse-reporting` allows it); the
    /// frontend selects text with the mouse only while they do not.
    #[must_use]
    pub fn mouse_tracking(&self) -> bool {
        let vt = lock(&self.shared().vt);
        vt.input.reporting(&vt.terminal)
    }

    /// Whether the program turned a mouse mode on, `mouse-reporting` not considered (Ghostty's `flags.mouse_event`):
    /// the pointer's shape follows this one.
    #[must_use]
    pub fn mouse_requested(&self) -> bool {
        lock(&self.shared().vt).terminal.mouse_tracking()
    }

    /// Whether the program asked for the mouse with Shift held (XTSHIFTESCAPE, `CSI > Ps s`); `None` when it did not
    /// say, and the frontend's setting decides.
    #[must_use]
    pub fn mouse_shift_capture(&self) -> Option<bool> {
        lock(&self.shared().vt).terminal.mouse_shift_capture()
    }

    /// The config's `mouse-reporting` as set now (`toggle_mouse_reporting` flips it).
    #[must_use]
    pub fn mouse_reporting(&self) -> bool {
        lock(&self.shared().vt).input.reporting
    }

    /// The config's `mouse-reporting` (on by default): off, programs never get the mouse.
    pub fn set_mouse_reporting(&self, enabled: bool) {
        lock(&self.shared().vt).input.reporting = enabled;
    }

    /// The padding around the grid inside the surface the mouse positions are measured in.
    pub fn set_padding(&self, padding: Padding) {
        lock(&self.shared().vt).input.padding = padding;
    }

    /// The pane gained or lost keyboard focus: a program in focus-reporting mode (1004) gets `CSI I` / `CSI O`.
    /// Whether a report was sent. The keys that are down stay so ([`Pane::holds_key`]).
    ///
    /// # Errors
    ///
    /// [`PaneError::Backpressure`] or [`PaneError::Closed`] from the input queue.
    pub fn focus(&self, focused: bool) -> Result<bool, PaneError> {
        let vt = lock(&self.shared().vt);
        if !vt.terminal.mode(FOCUS_REPORTS) {
            return Ok(false);
        }
        self.queue(&vt::encode_focus(focused))
    }

    /// Paste `text` per the terminal's state: bracketed (mode 2004) or with its line endings as carriage returns,
    /// unsafe control bytes replaced; a Kitty paste event instead when the program asked for one (mode 5522) and the
    /// paste came from a clipboard, but not past a console host on the way to a remote program. Text that could run a
    /// command is refused unless `allow_unsafe`. A written paste scrolls the viewport to the bottom, as Ghostty's always
    /// does.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when the library fails the paste (nothing is written then); [`PaneError::OlderOrigin`]
    /// when a console host on the way to an older origin would cut it;
    /// [`PaneError::Backpressure`] or [`PaneError::Closed`] from the input queue.
    pub fn paste(
        &self,
        text: &str,
        source: PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
    ) -> Result<Paste, PaneError> {
        self.paste_held(lock(&self.shared().vt), text, source, location, allow_unsafe)
    }

    /// Paste every available clipboard representation; mode 5522 advertises their actual MIME types.
    ///
    /// # Errors
    /// As [`Self::paste`].
    pub fn paste_contents(
        &self,
        contents: &[crate::ClipboardContent],
        source: PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
    ) -> Result<Paste, PaneError> {
        self.paste_contents_held(lock(&self.shared().vt), contents, source, location, allow_unsafe)
    }

    /// [`Pane::paste`], only while the program's screen is still the one read at `generation`, as [`Pane::key_if`]
    /// sends a key: `None`, nothing pasted, once it changed.
    ///
    /// # Errors
    ///
    /// As [`Pane::paste`].
    #[cfg(feature = "screen-read")]
    pub fn paste_if(
        &self,
        generation: u64,
        text: &str,
        source: PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
    ) -> Result<Option<Paste>, PaneError> {
        let vt = lock(&self.shared().vt);
        if vt.generation != generation {
            return Ok(None);
        }
        self.paste_held(vt, text, source, location, allow_unsafe).map(Some)
    }

    /// [`Pane::paste`] under the VT lock `vt`.
    fn paste_held(
        &self,
        vt: std::sync::MutexGuard<'_, Vt>,
        text: &str,
        source: PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
    ) -> Result<Paste, PaneError> {
        self.paste_contents_held(
            vt,
            &[crate::ClipboardContent {
                mime: "text/plain".into(),
                data: text.as_bytes().to_vec(),
            }],
            source,
            location,
            allow_unsafe,
        )
    }

    fn paste_contents_held(
        &self,
        mut vt: std::sync::MutexGuard<'_, Vt>,
        contents: &[crate::ClipboardContent],
        source: PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
    ) -> Result<Paste, PaneError> {
        let source = if lock(&self.shared().bridge).pastes_text() {
            PasteSource::Text
        } else {
            source
        };
        let lazy = source == PasteSource::Clipboard && vt.terminal.mode(vt::Mode::dec(5522));
        if lazy && self.queue_clipboard_bridge(contents, source, location, allow_unsafe, true)? {
            let moved = vt.scroll_to_bottom();
            drop(vt);
            if moved {
                self.shared().wake();
            }
            return Ok(Paste::Written);
        }
        // the terminal writes the paste through its PTY callback; divert it into one piece of input, so a paste is
        // queued whole or refused whole
        *lock(&self.shared().divert) = Some(Vec::new());
        let engine_source = match source {
            PasteSource::Clipboard => vt::PasteSource::Clipboard,
            PasteSource::Text => vt::PasteSource::Text,
        };
        let representations: Vec<_> = contents
            .iter()
            .map(|content| vt::ClipboardContent {
                mime: content.mime.clone(),
                data: content.data.clone(),
            })
            .collect();
        let outcome = vt
            .terminal
            .paste_contents(&representations, engine_source, location.engine(), allow_unsafe);
        let bytes = lock(&self.shared().divert).take().unwrap_or_default();
        let paste = match outcome.map_err(PaneError::terminal)? {
            vt::PasteOutcome::Written => Paste::Written,
            vt::PasteOutcome::Empty => return Ok(Paste::Empty),
            vt::PasteOutcome::Unsafe => return Ok(Paste::Unsafe),
        };
        let bridged = self.queue_clipboard_bridge(contents, source, location, allow_unsafe, false)?;
        let queued_remotely = bridged || {
            #[cfg(feature = "local")]
            {
                if let Some(live) = self.live_clipboard() {
                    live.paste(contents, source, location, allow_unsafe)?;
                    true
                } else {
                    false
                }
            }
            #[cfg(not(feature = "local"))]
            false
        };
        if !queued_remotely {
            self.queue(&bytes)?;
            vt.terminal
                .clipboard_grants()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pasted(&bytes);
        }
        let moved = vt.scroll_to_bottom();
        drop(vt);
        if moved {
            self.shared().wake();
        }
        Ok(paste)
    }

    fn queue_clipboard_bridge(
        &self,
        contents: &[crate::ClipboardContent],
        source: PasteSource,
        location: ClipboardLocation,
        allow_unsafe: bool,
        lazy: bool,
    ) -> Result<bool, PaneError> {
        lock(&self.shared().bridge).paste(
            self,
            contents,
            crate::bridge::PasteOptions {
                text_source: source == PasteSource::Text,
                selection: match location {
                    ClipboardLocation::Primary => "p",
                    ClipboardLocation::Selection => "s",
                    ClipboardLocation::Standard => "c",
                },
                allow_unsafe,
                lazy,
            },
        )
    }

    /// Scroll the viewport.
    pub fn scroll(&self, scroll: Scroll) {
        let engine = match scroll {
            Scroll::Top => vt::Scroll::Top,
            Scroll::Bottom => vt::Scroll::Bottom,
            Scroll::Rows(rows) => vt::Scroll::Rows(rows),
            Scroll::Prompts(prompts) => vt::Scroll::Prompts(prompts),
            Scroll::Row(row) => vt::Scroll::Row(row),
        };
        lock(&self.shared().vt).terminal.scroll_viewport(engine);
        self.shared().wake();
    }

    /// Queue encoded input (the caller holds the VT lock); whether there was any.
    pub(crate) fn queue(&self, bytes: &[u8]) -> Result<bool, PaneError> {
        if bytes.is_empty() {
            return Ok(false);
        }
        self.write(bytes)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> PhysicalKey {
        PhysicalKey::new(name).unwrap()
    }

    #[test]
    fn every_key_name_maps_to_the_engine_key_of_the_same_position() {
        assert_eq!(PHYSICAL_KEYS.len(), vt::Key::COUNT);
        for (name, engine) in [
            ("unidentified", vt::Key::UNIDENTIFIED),
            ("key_a", vt::Key::A),
            ("key_c", vt::Key::C),
            ("enter", vt::Key::ENTER),
            ("arrow_up", vt::Key::ARROW_UP),
            ("f1", vt::Key::F1),
            ("f12", vt::Key::F12),
            ("shift_left", vt::Key::SHIFT_LEFT),
        ] {
            assert_eq!(engine_key(key(name)), engine, "{name}");
        }
    }

    #[test]
    fn sides_count_only_with_their_modifier() {
        assert_eq!(
            engine_mods(Mods::SHIFT | Mods::CAPS_LOCK, ModSides::SHIFT | ModSides::CTRL),
            vt::KeyMods::SHIFT | vt::KeyMods::SHIFT_RIGHT | vt::KeyMods::CAPS_LOCK
        );
        assert_eq!(engine_mods(Mods::empty(), ModSides::all()), vt::KeyMods::empty());
    }

    #[test]
    fn a_press_derives_its_unshifted_character() {
        let press = KeyInput::press(key("key_a"), Mods::SHIFT, "A");
        assert_eq!(press.unshifted, Some('a'));
        assert_eq!(KeyInput::press(key("enter"), Mods::empty(), "").unshifted, None);
        let event = press.binds_event();
        assert_eq!((event.key, event.text, event.unshifted), (key("key_a"), "A", Some('a')));
    }

    #[test]
    fn buttons_have_distinct_bits_and_wheel_steps_none() {
        let wheel = [
            MouseButton::Four,
            MouseButton::Five,
            MouseButton::Six,
            MouseButton::Seven,
        ];
        let bits: Vec<u16> = MouseButton::ALL
            .iter()
            .filter(|button| !wheel.contains(button))
            .map(|button| button.bit())
            .collect();
        for (index, bit) in bits.iter().enumerate() {
            assert_eq!(bit.count_ones(), 1);
            assert!(!bits[..index].contains(bit));
        }
        assert!(wheel.iter().all(|button| button.bit() == 0));
    }
}
