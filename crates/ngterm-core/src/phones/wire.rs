//! The ssh wire form of a public key, and the key a phone sends.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

pub(super) const ED25519: &str = "ssh-ed25519";
const P256: &str = "ecdsa-sha2-nistp256";

/// The public key a phone sends `phone redeem`: ed25519 or P-256 ECDSA, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneKey {
    kind: &'static str,
    blob: Vec<u8>,
}

/// Why a key is not installed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyRefusal {
    #[error("the key must be one line")]
    NotOneLine,
    #[error("the key must be ssh-ed25519 or ecdsa-sha2-nistp256, the key, and at most a comment")]
    NotOneKey,
    #[error("{0} keys are not installed; an ngterm phone key is ssh-ed25519 or ecdsa-sha2-nistp256")]
    UnsupportedType(String),
    #[error("the key is not a valid {0} public key")]
    Malformed(&'static str),
}

impl PhoneKey {
    /// Reads `TYPE BASE64 [comment]` from one line; options, other key types and more fields are refused.
    ///
    /// # Errors
    ///
    /// [`KeyRefusal`] says what the text is not.
    pub fn parse(text: &str) -> Result<Self, KeyRefusal> {
        let line = text.trim();
        if line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(KeyRefusal::NotOneLine);
        }
        let fields: Vec<&str> = line.split([' ', '\t']).filter(|field| !field.is_empty()).collect();
        let ([kind, encoded] | [kind, encoded, _]) = fields[..] else {
            return Err(KeyRefusal::NotOneKey);
        };
        let kind = supported(kind).ok_or_else(|| KeyRefusal::UnsupportedType(kind.to_owned()))?;
        Self::decode(kind, encoded).ok_or(KeyRefusal::Malformed(kind))
    }

    /// The key that the fields `TYPE BASE64` hold.
    pub(super) fn from_fields(kind: &str, encoded: &str) -> Option<Self> {
        Self::decode(supported(kind)?, encoded)
    }

    fn decode(kind: &'static str, encoded: &str) -> Option<Self> {
        let blob = STANDARD.decode(encoded).ok()?;
        is_valid(kind, &blob).then_some(Self { kind, blob })
    }

    pub(super) fn blob(&self) -> &[u8] {
        &self.blob
    }

    /// The key alone, as its `authorized_keys` line has it.
    #[must_use]
    pub fn base64(&self) -> String {
        STANDARD.encode(&self.blob)
    }

    /// `TYPE BASE64`, encoded again, so nothing of the text a phone sent reaches the file but its decoded bytes.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{} {}", self.kind, self.base64())
    }
}

fn supported(kind: &str) -> Option<&'static str> {
    [ED25519, P256].into_iter().find(|&supported| supported == kind)
}

fn is_valid(kind: &str, blob: &[u8]) -> bool {
    let mut reader = Reader(blob);
    if reader.string() != Some(kind.as_bytes()) {
        return false;
    }
    let point = if kind == P256 {
        reader.string() == Some(b"nistp256")
            && reader
                .string()
                .is_some_and(|point| point.len() == 65 && point[0] == 0x04)
    } else {
        reader.string().is_some_and(|point| point.len() == 32)
    };
    point && reader.at_end()
}

/// The decoded blob of the fields `TYPE BASE64` when its inner type is `TYPE`.
pub(super) fn typed_blob(kind: &str, encoded: &str) -> Option<Vec<u8>> {
    let blob = STANDARD.decode(encoded).ok()?;
    (Reader(&blob).string() == Some(kind.as_bytes())).then_some(blob)
}

/// Reads the length-prefixed strings of an ssh key.
pub(super) struct Reader<'a>(pub(super) &'a [u8]);

impl<'a> Reader<'a> {
    pub(super) fn at_end(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn uint32(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*head))
    }

    pub(super) fn string(&mut self) -> Option<&'a [u8]> {
        let mut ahead = Self(self.0);
        let length = usize::try_from(ahead.uint32()?).ok()?;
        let (value, rest) = ahead.0.split_at_checked(length)?;
        self.0 = rest;
        Some(value)
    }
}

/// `parts` as length-prefixed strings.
pub(super) fn strings(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        let length = u32::try_from(part.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phones::authorized::tests::{BLOB1, BLOB2, ED25519_BLOB};

    const P384: &str = "ecdsa-sha2-nistp384 AAAAE2VjZHNhLXNoYTItbmlzdHAzODQAAAAIbmlzdHAzODQAAABhBB/njT3kj5m35+vJA7hH6ZFIlYRfw0UfZuEVIMkRH2cORNUP8zlcr9hoZstjIXHcZevbkngyXRlrr0etOY+1kRjRixCPb6NHYwFBUzsGUiQgacX7G6k+nhO1Gxqerhtidw== x";

    #[test]
    fn a_sent_key_is_one_key_of_a_phones_type_or_refused() {
        let unsupported = |kind: &str| Some(KeyRefusal::UnsupportedType(kind.to_owned()));
        for (text, refusal) in [
            (format!("ecdsa-sha2-nistp256 {BLOB1}"), None),
            (format!("ssh-ed25519 {ED25519_BLOB} x"), None),
            (format!("ecdsa-sha2-nistp256 {BLOB1} \u{301}x"), None),
            (
                format!("  ecdsa-sha2-nistp256 {BLOB1} a comment  "),
                Some(KeyRefusal::NotOneKey),
            ),
            (
                format!("restrict ecdsa-sha2-nistp256 {BLOB1} c"),
                Some(KeyRefusal::NotOneKey),
            ),
            ("ecdsa-sha2-nistp256".to_owned(), Some(KeyRefusal::NotOneKey)),
            (
                format!("command=\"x\" ecdsa-sha2-nistp256 {BLOB1}"),
                unsupported("command=\"x\""),
            ),
            (P384.to_owned(), unsupported("ecdsa-sha2-nistp384")),
            (
                format!("ecdsa-sha2-nistp256 {BLOB1}\necdsa-sha2-nistp256 {BLOB2}"),
                Some(KeyRefusal::NotOneLine),
            ),
            (
                format!("ecdsa-sha2-nistp256 {BLOB1}\u{1b}[31m"),
                Some(KeyRefusal::NotOneLine),
            ),
            (
                "ecdsa-sha2-nistp256 notbase64!!".to_owned(),
                Some(KeyRefusal::Malformed(P256)),
            ),
            (
                format!("ecdsa-sha2-nistp256 {ED25519_BLOB}"),
                Some(KeyRefusal::Malformed(P256)),
            ),
            (format!("ssh-ed25519 {BLOB1}"), Some(KeyRefusal::Malformed(ED25519))),
        ] {
            assert_eq!(PhoneKey::parse(&text).err(), refusal, "{text}");
        }
    }

    #[test]
    fn a_key_with_bytes_after_it_is_refused() {
        for (kind, encoded) in [(P256, BLOB1), (ED25519, ED25519_BLOB)] {
            let mut blob = STANDARD.decode(encoded).unwrap();
            blob.push(0);
            let text = format!("{kind} {}", STANDARD.encode(blob));
            assert_eq!(PhoneKey::parse(&text), Err(KeyRefusal::Malformed(kind)));
        }
    }

    #[test]
    fn a_length_past_the_end_reads_nothing() {
        assert_eq!(Reader(&[0, 0, 0, 9, 1]).string(), None);
        assert_eq!(Reader(&[0, 0]).uint32(), None);
    }
}
