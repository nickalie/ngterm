//! A key of a viewer as the payload of a [`TextChannel`] frame. The console host in front of the attach client parses a
//! win32-input-mode record itself and gives the client only its character.
use super::text::{Kind, TextChannel};

/// The digits of a payload: the virtual key (2), the scan code (2), the character (4), then the control key state with
/// [`DOWN`] (3).
pub(super) const DIGITS: usize = 11;
/// The bit after the 9 of a control key state.
const DOWN: u16 = 1 << 9;

/// A key press or release, as a win32-input-mode record has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRecord {
    pub virtual_key: u8,
    pub scan_code: u8,
    /// The UTF-16 unit; 0 for none.
    pub character: u16,
    pub down: bool,
    /// `dwControlKeyState`.
    pub state: u16,
}

impl KeyRecord {
    /// The record as `CSI Vk ; Sc ; Uc ; Kd ; Cs ; 1 _`.
    #[must_use]
    pub fn sequence(&self) -> Vec<u8> {
        let Self {
            virtual_key,
            scan_code,
            character,
            down,
            state,
        } = self;
        let down = u8::from(*down);
        format!("\x1b[{virtual_key};{scan_code};{character};{down};{state};1_").into_bytes()
    }

    /// The record of a frame's payload; `None` for a malformed one.
    #[must_use]
    pub fn of_payload(digits: &str) -> Option<Self> {
        if digits.len() != DIGITS {
            return None;
        }
        let state = u16::from_str_radix(digits.get(8..)?, 16).ok()?;
        (state < DOWN << 1).then_some(Self {
            virtual_key: u8::from_str_radix(digits.get(..2)?, 16).ok()?,
            scan_code: u8::from_str_radix(digits.get(2..4)?, 16).ok()?,
            character: u16::from_str_radix(digits.get(4..8)?, 16).ok()?,
            down: state & DOWN != 0,
            state: state & (DOWN - 1),
        })
    }

    fn payload(self) -> String {
        let state = self.state | if self.down { DOWN } else { 0 };
        format!(
            "{:02x}{:02x}{:04x}{state:03x}",
            self.virtual_key, self.scan_code, self.character
        )
    }

    /// The record of the fields between `CSI` and `_`.
    fn parse(fields: &str) -> Option<Self> {
        let mut fields = fields.split(';');
        let record = Self {
            virtual_key: fields.next()?.parse().ok()?,
            scan_code: fields.next()?.parse().ok()?,
            character: fields.next()?.parse().ok()?,
            down: match fields.next()? {
                "1" => true,
                "0" => false,
                _ => return None,
            },
            state: fields.next()?.parse().ok().filter(|state| *state < DOWN)?,
        };
        (fields.next() == Some("1") && fields.next().is_none()).then_some(record)
    }
}

/// The win32-input-mode sequences that `input` consists of, each as a frame of `channel`; `None` for any other input.
#[must_use]
pub fn frames(channel: &TextChannel, input: &[u8]) -> Option<Vec<u8>> {
    let mut rest = std::str::from_utf8(input).ok().filter(|input| !input.is_empty())?;
    let mut frames = Vec::new();
    while !rest.is_empty() {
        let (fields, after) = rest.strip_prefix("\x1b[")?.split_once('_')?;
        frames.extend(channel.frame(Kind::Key, &KeyRecord::parse(fields)?.payload()));
        rest = after;
    }
    Some(frames)
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
