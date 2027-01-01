//! The lines of an `authorized_keys` file, every byte kept, and which of them ngterm wrote.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory as _};
use uuid::Uuid;

use super::parse_id;
use super::wire::{ED25519, PhoneKey, typed_blob};
use crate::clusters;
use crate::local_time::{civil, offset_at};

const MARKER: &str = "ngterm-phone";
const INVITE_MARKER: &str = "ngterm-pairing";
const REQUEST_MARKER: &str = "#ngterm-confirm";
const CONFIRM_FLAG: &str = "confirm";
/// The options of a phone's line. A forward reaches the host's loopback alone, which a page on the phone needs; a
/// reverse listener binds there too unless sshd's `GatewayPorts yes` widens it, no more than the key's shell can do.
const OPTIONS: &str = concat!(
    "restrict,pty,port-forwarding,",
    r#"permitopen="localhost:*",permitopen="127.0.0.1:*",permitopen="[::1]:*","#,
    r#"permitlisten="localhost:*",permitlisten="127.0.0.1:*",permitlisten="[::1]:*""#
);
/// The options of an older line, which `phone upgrade` replaces.
const LEGACY_OPTIONS: &str = "restrict,pty";
const NAME_LIMIT: usize = 64;

/// A phone whose key ngterm installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedPhone {
    pub id: Uuid,
    /// The local calendar day the key was added, as `yyyy-mm-dd`.
    pub paired: String,
    pub name: String,
}

/// A phone's request to pair, which sshd ignores until the host confirms it. The host draws `digits`, and both sides
/// show them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPhone {
    pub id: Uuid,
    pub name: String,
    pub digits: String,
    /// When the request ends, in seconds since the epoch.
    pub expires: i64,
}

/// A line that holds a key; `phone` is set only on a line ngterm wrote.
pub(super) struct Entry {
    index: usize,
    blob: Vec<u8>,
    pub(super) phone: Option<AuthorizedPhone>,
}

/// A pairing row ngterm wrote; with `confirm`, a redeem only records a request.
pub(super) struct Invite {
    pub(super) index: usize,
    pub(super) id: Uuid,
    pub(super) expires: i64,
    pub(super) confirm: bool,
}

/// A request row ngterm wrote.
pub(super) struct Pending {
    pub(super) index: usize,
    pub(super) phone: PendingPhone,
    pub(super) key: PhoneKey,
}

/// The file split on line feeds, a CR included in its line.
pub(super) struct Lines {
    lines: Vec<Vec<u8>>,
    ends_with_newline: bool,
}

impl Lines {
    pub(super) fn new(bytes: &[u8]) -> Self {
        let mut lines: Vec<Vec<u8>> = bytes.split(|&byte| byte == b'\n').map(<[u8]>::to_vec).collect();
        let ends_with_newline = bytes.last() == Some(&b'\n');
        if ends_with_newline || bytes.is_empty() {
            lines.pop();
        }
        Self {
            lines,
            ends_with_newline,
        }
    }

    pub(super) fn bytes(&self) -> Vec<u8> {
        let mut out = self.lines.join(&b'\n');
        if self.ends_with_newline && !self.lines.is_empty() {
            out.push(b'\n');
        }
        out
    }

    fn fields(&self) -> impl Iterator<Item = (usize, Vec<String>)> {
        self.lines
            .iter()
            .map(|line| fields(&String::from_utf8_lossy(line)))
            .enumerate()
    }

    fn entries(&self) -> Vec<Entry> {
        self.fields()
            .filter_map(|(index, fields)| {
                Some(Entry {
                    index,
                    blob: key_blob(&fields)?,
                    phone: phone(&fields),
                })
            })
            .collect()
    }

    pub(super) fn phones(&self) -> Vec<AuthorizedPhone> {
        self.entries().into_iter().filter_map(|entry| entry.phone).collect()
    }

    /// The id and the key of each phone.
    pub(super) fn phone_keys(&self) -> Vec<(Uuid, String)> {
        let entries = self.entries().into_iter();
        entries
            .filter_map(|entry| Some((entry.phone?.id, STANDARD.encode(&entry.blob))))
            .collect()
    }

    pub(super) fn with_key(&self, key: &PhoneKey) -> Vec<Entry> {
        let mut entries = self.entries();
        entries.retain(|entry| entry.blob == key.blob());
        entries
    }

    pub(super) fn invites(&self) -> Vec<Invite> {
        self.fields()
            .filter_map(|(index, fields)| invite(index, &fields))
            .collect()
    }

    pub(super) fn pendings(&self) -> Vec<Pending> {
        self.fields()
            .filter_map(|(index, fields)| pending(index, &fields))
            .collect()
    }

    pub(super) fn append(&mut self, line: String) {
        self.lines.push(line.into_bytes());
        self.ends_with_newline = true;
    }

    pub(super) fn replace(&mut self, index: usize, line: String) {
        self.lines[index] = line.into_bytes();
    }

    /// Drops the entry of phone `id`, and tells whether its key stays on another line.
    pub(super) fn remove_phone(&mut self, id: Uuid) -> Option<(AuthorizedPhone, bool)> {
        let entries = self.entries();
        let entry = entries
            .iter()
            .find(|entry| entry.phone.as_ref().is_some_and(|phone| phone.id == id))?;
        let remains = entries
            .iter()
            .any(|other| other.index != entry.index && other.blob == entry.blob);
        let phone = entry.phone.clone()?;
        self.remove(&[entry.index]);
        Some((phone, remains))
    }

    /// Drops the invite rows `matching` selects and returns how many went.
    pub(super) fn remove_invites(&mut self, matching: impl Fn(&Invite) -> bool) -> usize {
        let doomed: Vec<usize> = self
            .invites()
            .iter()
            .filter(|row| matching(row))
            .map(|row| row.index)
            .collect();
        self.remove(&doomed)
    }

    /// Drops the request rows `matching` selects and returns how many went.
    pub(super) fn remove_pendings(&mut self, matching: impl Fn(&PendingPhone) -> bool) -> usize {
        let doomed: Vec<usize> = self
            .pendings()
            .iter()
            .filter(|row| matching(&row.phone))
            .map(|row| row.index)
            .collect();
        self.remove(&doomed)
    }

    fn remove(&mut self, doomed: &[usize]) -> usize {
        // the line before a removed last line keeps the LF that ended it, even when the removed one had none
        if self
            .lines
            .len()
            .checked_sub(1)
            .is_some_and(|last| doomed.contains(&last))
        {
            self.ends_with_newline = true;
        }
        let mut index = 0;
        self.lines.retain(|_| {
            index += 1;
            !doomed.contains(&(index - 1))
        });
        doomed.len()
    }

    /// Gives each phone line with `key` the current options: whether a line changed, `None` when there is no line.
    pub(super) fn upgrade(&mut self, key: &PhoneKey) -> Option<bool> {
        let mut entries = self.with_key(key);
        entries.retain(|entry| entry.phone.is_some());
        if entries.is_empty() {
            return None;
        }
        let mut changed = false;
        for entry in entries {
            let line = &mut self.lines[entry.index];
            // the options are the first field, so what comes before them is only white space
            let start = line.iter().take_while(|byte| b" \t\r".contains(byte)).count();
            let end = line[start..]
                .iter()
                .position(|byte| b" \t".contains(byte))
                .map_or(line.len(), |length| start + length);
            if &line[start..end] == LEGACY_OPTIONS.as_bytes() {
                line.splice(start..end, OPTIONS.bytes());
                changed = true;
            }
        }
        Some(changed)
    }
}

pub(super) fn entry_line(phone: &AuthorizedPhone, key: &PhoneKey) -> String {
    format!(
        "{OPTIONS} {} {MARKER}:{}:{}:{}",
        key.line(),
        phone.id,
        phone.paired,
        phone.name
    )
}

/// A comment line, so sshd never reads the key on it.
pub(super) fn request_line(pending: &PendingPhone, key: &PhoneKey) -> String {
    format!(
        "{REQUEST_MARKER}:{}:{}:{} {} {}",
        pending.id,
        pending.expires,
        pending.digits,
        key.line(),
        pending.name
    )
}

/// The row of a throwaway login that only runs `command`, until sshd refuses it at `expires`.
pub(super) fn invite_line(id: Uuid, public_key: &str, expires: i64, command: &str, confirm: bool) -> String {
    let flag = if confirm { ":confirm" } else { "" };
    format!(
        "restrict,command=\"{command}\",expiry-time=\"{}\" {ED25519} {public_key} {INVITE_MARKER}:{id}:{expires}{flag}",
        expiry_text(expires)
    )
}

/// UTC with `Z`, which OpenSSH reads from 9.1; an invite is issued only by an sshd that has `-G`, 9.3 or later.
fn expiry_text(expires: i64) -> String {
    let at = civil(expires);
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}Z",
        at.year, at.month, at.day, at.hour, at.minute, at.second
    )
}

/// What sshd runs for invite `id`, or `None` for a `redeemer` that the command cannot name. A POSIX path goes in
/// single quotes. Windows' sshd hands the command to cmd or to PowerShell, and no quoting means the same to both, so a
/// Windows path goes bare and holds only what is literal in both.
pub(super) fn redeem_command(redeemer: &str, id: Uuid) -> Option<String> {
    if is_posix_redeemer(redeemer) {
        Some(format!("'{redeemer}' phone redeem {id}"))
    } else if is_windows_redeemer(redeemer) {
        Some(format!("{redeemer} phone redeem {id}"))
    } else {
        None
    }
}

fn is_posix_redeemer(path: &str) -> bool {
    path.starts_with('/') && !path.contains(['\'', '"', '\\', '\n'])
}

/// Whether `path` is an absolute Windows path that cmd and PowerShell both read as it is.
pub(super) fn is_windows_redeemer(path: &str) -> bool {
    let mut chars = path.chars();
    chars.next().is_some_and(|drive| drive.is_ascii_alphabetic())
        && chars.next() == Some(':')
        && chars.next() == Some('\\')
        && chars.all(|c| c.is_alphanumeric() || r"\._-~+".contains(c))
}

/// Drops control and format characters, white space and quotes: the name ends ngterm's marker comment, which must stay
/// one unquoted field for the entry to read back as ngterm's, and it shows on a terminal.
pub(super) fn clean_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(c.general_category(), GeneralCategory::Control | GeneralCategory::Format)
                && !"\"'`‘’“”".contains(*c)
        })
        .collect();
    clusters::first(&clean, NAME_LIMIT).unwrap_or(&clean).to_owned()
}

pub(super) fn local_day(now: i64) -> String {
    let day = civil(now + offset_at(now));
    format!("{:04}-{:02}-{:02}", day.year, day.month, day.day)
}

/// The fields of a line, split on white space outside double quotes by sshd's own rule: a backslash escapes only a
/// quote, inside quotes or not.
fn fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if !quoted && matches!(c, ' ' | '\t' | '\r') {
            if !current.is_empty() {
                fields.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(c);
        if c == '\\' && chars.peek() == Some(&'"') {
            current.extend(chars.next());
        } else if c == '"' {
            quoted = !quoted;
        }
    }
    if !current.is_empty() {
        fields.push(current);
    }
    fields
}

/// The first field that decodes to a key of the type named just before it, after options or none.
fn key_blob(fields: &[String]) -> Option<Vec<u8>> {
    if fields.first()?.starts_with('#') {
        return None;
    }
    fields
        .windows(2)
        .take(2)
        .find_map(|pair| typed_blob(&pair[0], &pair[1]))
}

/// Only the exact shape ngterm writes, so a line that merely contains the marker stays the user's.
fn phone(fields: &[String]) -> Option<AuthorizedPhone> {
    let [options, kind, encoded, comment] = fields else {
        return None;
    };
    if ![OPTIONS, LEGACY_OPTIONS].contains(&options.as_str()) {
        return None;
    }
    PhoneKey::from_fields(kind, encoded)?;
    let mut parts = comment.splitn(4, ':');
    if parts.next()? != MARKER {
        return None;
    }
    let (id, paired, name) = (parse_id(parts.next()?)?, parts.next()?, parts.next()?);
    (is_day(paired) && !name.is_empty()).then(|| AuthorizedPhone {
        id,
        paired: paired.to_owned(),
        name: name.to_owned(),
    })
}

fn is_day(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

fn is_digits(text: &str, count: usize) -> bool {
    text.len() == count && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn invite(index: usize, fields: &[String]) -> Option<Invite> {
    let [options, kind, _, comment] = fields else {
        return None;
    };
    let mut parts = comment.split(':');
    if kind != ED25519 || parts.next()? != INVITE_MARKER {
        return None;
    }
    let (id, expires) = (parse_id(parts.next()?)?, parts.next()?.parse().ok()?);
    let confirm = match (parts.next(), parts.next()) {
        (None, _) => false,
        (Some(CONFIRM_FLAG), None) => true,
        _ => return None,
    };
    is_invite_options(options, id).then_some(Invite {
        index,
        id,
        expires,
        confirm,
    })
}

fn is_invite_options(options: &str, id: Uuid) -> bool {
    let command = options
        .strip_prefix("restrict,command=\"")
        .and_then(|rest| rest.strip_suffix("Z\""))
        .and_then(|rest| rest.split_once("\",expiry-time=\""))
        .filter(|(_, expiry)| is_digits(expiry, 14))
        .and_then(|(command, _)| command.strip_suffix(&format!(" phone redeem {id}")));
    command.is_some_and(|redeemer| {
        is_windows_redeemer(redeemer)
            || redeemer
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
                .is_some_and(is_posix_redeemer)
    })
}

fn pending(index: usize, fields: &[String]) -> Option<Pending> {
    let [marker, kind, encoded, name] = fields else {
        return None;
    };
    let key = PhoneKey::from_fields(kind, encoded)?;
    let parts: Vec<&str> = marker.split(':').collect();
    let [REQUEST_MARKER, id, expires, digits] = parts[..] else {
        return None;
    };
    is_digits(digits, 6).then_some(())?;
    let phone = PendingPhone {
        id: parse_id(id)?,
        name: name.clone(),
        digits: digits.to_owned(),
        expires: expires.parse().ok()?,
    };
    Some(Pending { index, phone, key })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clusters::tests::{CLUSTERS, whole};

    #[test]
    fn sshd_reads_the_expiry_as_utc() {
        assert_eq!(expiry_text(1_800_000_000), "20270115080000Z");
    }

    #[test]
    fn a_name_keeps_no_character_that_splits_or_forges_a_line_and_is_cut_to_its_limit() {
        assert_eq!(clean_name("a b\u{7}c\u{201c}d\u{2019}e:f\u{202e}"), "abcde:f");
        assert_eq!(clean_name(&"n".repeat(200)).len(), NAME_LIMIT);
    }

    #[test]
    fn a_long_name_keeps_as_many_whole_clusters_as_its_limit() {
        // the cleaning drops the U+200D of a joined emoji
        for cluster in CLUSTERS.into_iter().filter(|cluster| !cluster.contains('\u{200d}')) {
            let name = clean_name(&cluster.repeat(NAME_LIMIT + 1));
            assert_eq!(whole(&name, cluster), NAME_LIMIT);
        }
        let stacked = format!("e{}", "\u{301}".repeat(NAME_LIMIT));
        assert_eq!(clean_name(&stacked), stacked);
    }

    #[test]
    fn fields_split_as_sshd_splits_them() {
        for (line, expected) in [
            (r#"command="echo a b" t k"#, vec![r#"command="echo a b""#, "t", "k"]),
            (r#"command="a \" b" t"#, vec![r#"command="a \" b""#, "t"]),
            // sshd takes the backslash before the quote as its escape, whatever comes before it
            (r#"command="a\\" b" t"#, vec![r#"command="a\\" b""#, "t"]),
            ("a\t b\r", vec!["a", "b"]),
        ] {
            assert_eq!(fields(line), expected, "{line}");
        }
    }

    #[test]
    fn a_redeemer_is_quoted_for_posix_and_bare_for_the_two_windows_shells() {
        let id = Uuid::nil();
        let command = |path| redeem_command(path, id);
        assert_eq!(
            command("/opt/my apps/ngtermctl"),
            Some(format!("'/opt/my apps/ngtermctl' phone redeem {id}"))
        );
        assert_eq!(
            command(r"C:\Users\RUNNER~1\ngtermctl.exe"),
            Some(format!(r"C:\Users\RUNNER~1\ngtermctl.exe phone redeem {id}"))
        );
        for path in [
            "ngtermctl",
            "/a'b/ngtermctl",
            "/a\"b/ngtermctl",
            r"/a\b",
            "/a\nb",
            r"C:\Program Files\ngtermctl.exe",
            r"C:\a&b\ngtermctl.exe",
            r"C:\%TEMP%\ngtermctl.exe",
            r"C:\$x\ngtermctl.exe",
            r"C:ngtermctl.exe",
            r"\\host\share\ngtermctl.exe",
        ] {
            assert_eq!(command(path), None, "{path}");
        }
    }

    #[test]
    fn a_row_with_a_windows_command_reads_back_as_an_invite() {
        let id = Uuid::new_v4();
        let command = redeem_command(r"C:\ngterm\ngtermctl.exe", id).unwrap();
        let mut lines = Lines::new(b"");
        lines.append(invite_line(id, "AAAA", 1_800_000_000, &command, true));
        let invites = lines.invites();
        assert_eq!(invites.len(), 1);
        assert!(invites[0].id == id && invites[0].confirm && invites[0].expires == 1_800_000_000);
    }
}
