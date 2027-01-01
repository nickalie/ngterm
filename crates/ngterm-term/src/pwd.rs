//! A pane's working-directory report as libghostty handed it to the GTK build: [`PaneEvent::Pwd`] carries the raw
//! OSC 7 value, and [`reported_path`] turns it into the path Ghostty's `StreamHandler.reportPwd` (`termio/
//! stream_handler.zig` at `LIBGHOSTTY_VT_REV`) reported as `pwd_change`.
//!
//! - An empty value resets the pwd: the report is the empty path.
//! - Otherwise the value must parse as a `file://` or `kitty-shell-cwd://` URI (the scheme as written, case and all)
//!   whose authority `std.Uri.parseAfterScheme` (Ghostty's pinned Zig, 0.17) parses: it ends at the first `/`, `?`
//!   or `#`, its host follows the last `@`, and a port after the host's last `:` must parse as Zig's
//!   `parseInt(u16, _, 10)` takes it ([`port_number`]), or the report is ignored. The host has at most [`HOST_MAX_LEN`]
//!   bytes as written, or the report is ignored. Percent-decoded, it must be local: `localhost` or this machine's
//!   hostname exactly (`os/hostname.zig` `isLocal`). It does not have to be a valid RFC 1123 name (`osc7Host`),
//!   because a hostname can have an underscore, a space or an apostrophe. An empty host (`file:///tmp`) is no host,
//!   so Ghostty ignores it, and so does this. A MAC address (`12:34:56:78:90:ab`, the hostname that a private Wi-Fi
//!   address gives) is a whole host, except on macOS, where its last part must be a port (`os/uri.zig` `mac_address`).
//!   A host that only looks like one (`zz:zz:zz:zz:zz:00`) is refused where a MAC address is a whole host.
//! - The path is percent-decoded and ends at a query or fragment, except for `kitty-shell-cwd://`, whose path is
//!   everything after the host, raw (Ghostty's `raw_path`).
//! - On Windows a path naming a drive as a URI spells it, `/C:/Users/me` (RFC 8089's form, which ngterm's
//!   PowerShell integration writes), is reported as Windows spells it, `C:\Users\me` ([`windows_form`]): the path the
//!   app's other working directories (a launch's, a restored one) carry there. Ghostty leaves that to the embedder.
//!   A network path (`//server/share`, `\\server\share`, `\\?\UNC\…`) is ignored there: any program printing to
//!   the pane can send one, and a spawn in it (its `is_dir` check included) would authenticate to that server over
//!   SMB, handing it the user's NTLM hash.
//!
//! [`PaneEvent::Pwd`]: crate::PaneEvent::Pwd

/// The schemes OSC 7 accepts.
const FILE: &str = "file";
const KITTY: &str = "kitty-shell-cwd";

/// The path Ghostty reports for the raw OSC 7 value `raw` on a machine named `hostname`; `None` when Ghostty ignores
/// the report (an invalid URI, another scheme, no host, a host that is not local).
#[must_use]
pub fn reported_path(raw: &str, hostname: &str) -> Option<String> {
    if raw.is_empty() {
        return Some(String::new());
    }
    let (scheme, rest) = raw.split_once("://")?;
    if scheme != FILE && scheme != KITTY {
        tracing::debug!(scheme, "OSC 7 scheme must be file or kitty-shell-cwd");
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let Some(host) = host_of(authority, MAC_ADDRESS_HOSTS) else {
        tracing::debug!("OSC 7 uri has an invalid port or MAC address");
        return None;
    };
    if host.is_empty() {
        tracing::debug!("OSC 7 uri must contain a hostname");
        return None;
    }
    if host.len() > HOST_MAX_LEN {
        tracing::debug!("OSC 7 host is too long");
        return None;
    }
    let host = decode(host);
    if host != "localhost" && host != hostname {
        tracing::debug!(host, "OSC 7 host must be local");
        return None;
    }
    let path = if scheme == KITTY {
        path.to_owned()
    } else {
        let end = path.find(['?', '#']).unwrap_or(path.len());
        decode(&path[..end])
    };
    if !cfg!(windows) {
        return Some(path);
    }
    let path = windows_form(&path);
    if network_path(&path) {
        tracing::debug!("OSC 7 path names a network share, which Windows would contact");
        return None;
    }
    Some(path)
}

/// Whether [`reported_path`] refuses both of two raw values or neither, whatever the machine's name is: the later one
/// then leaves nothing of the earlier one. An empty `later` is never refused.
pub(crate) fn same_verdict(earlier: &str, later: &str) -> bool {
    let parts = |raw: &str| {
        let (scheme, rest) = raw.split_once("://")?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let network = cfg!(windows) && network_path(&windows_form(&decode(&rest[end..])));
        Some((scheme.to_owned(), rest[..end].to_owned(), network))
    };
    later.is_empty() || (!earlier.is_empty() && parts(earlier) == parts(later))
}

/// Whether Windows reads `path` as a network (UNC) path or a device path: it starts with two separators, either kind.
fn network_path(path: &str) -> bool {
    let mut chars = path.chars();
    chars.next().is_some_and(|c| matches!(c, '/' | '\\')) && chars.next().is_some_and(|c| matches!(c, '/' | '\\'))
}

/// `path` as Windows spells it when it names a drive as a URI does (`/C:/Users/me`, `/C:`): without the leading
/// slash, with `\` separators (`C:\Users\me`, `C:\`); any other path as it is.
#[must_use]
pub fn windows_form(path: &str) -> String {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && bytes.get(3).is_none_or(|byte| matches!(byte, b'/' | b'\\'));
    if !drive {
        return path.to_owned();
    }
    let native = path[1..].replace('/', "\\");
    if native.len() == 2 { native + "\\" } else { native }
}

/// This machine's hostname, as `gethostname(2)` gives it (on Windows `GetComputerNameW`'s, the name Ghostty's
/// `isLocal` compares against there).
#[cfg(unix)]
#[must_use]
pub fn local_hostname() -> Option<String> {
    let mut buffer = [0_u8; 256];
    // SAFETY: the buffer is valid for its length, and `gethostname` writes at most that many bytes.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
    std::str::from_utf8(&buffer[..len]).ok().map(str::to_owned)
}

/// This machine's hostname, as `GetComputerNameW` gives it (Ghostty's `isLocal` on Windows).
#[cfg(windows)]
#[must_use]
pub fn local_hostname() -> Option<String> {
    use windows_sys::Win32::System::WindowsProgramming::GetComputerNameW;

    let mut buffer = [0_u16; 256];
    let mut len = u32::try_from(buffer.len()).ok()?;
    // SAFETY: the buffer is valid for `len` UTF-16 units, and `GetComputerNameW` writes at most that many (and the
    // name's length, without the NUL, into `len` on success).
    if unsafe { GetComputerNameW(buffer.as_mut_ptr(), &raw mut len) } == 0 {
        return None;
    }
    let len = usize::try_from(len).ok()?.min(buffer.len());
    String::from_utf16(&buffer[..len]).ok()
}

/// The longest host, in bytes as written, that `std.Uri.parseAfterScheme` takes (`std.Io.net.HostName.max_len`).
const HOST_MAX_LEN: usize = 254;
/// Whether a MAC address is a whole host: everywhere but on macOS, as `StreamHandler.reportPwd` asks for it.
const MAC_ADDRESS_HOSTS: bool = !cfg!(target_os = "macos");

/// The host of a URI's authority as Ghostty's `os/uri.zig` takes it: past any user info (after its last `@`), whole
/// when it is a MAC address and `mac_address` is set, else before a port (after the host's last `:`). `None` when that
/// port is no [`port_number`] (Zig's `error.InvalidPort`), or when `mac_address` is set and Ghostty takes the name and
/// the port for a MAC address that is not valid (`error.InvalidMacAddress`).
fn host_of(authority: &str, mac_address: bool) -> Option<&str> {
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if mac_address && is_mac_address(host) {
        return Some(host);
    }
    let Some((name, port)) = host.rsplit_once(':') else {
        return Some(host);
    };
    let port = port_number(port)?;
    let like_mac_address = name.len() == 14 && name.matches(':').count() == 4 && port <= 99;
    (!(mac_address && like_mac_address)).then_some(name)
}

/// Whether `text` is a MAC address, six pairs of hex digits with colons between them (`isValidMacAddress`).
fn is_mac_address(text: &str) -> bool {
    text.len() == 17
        && text.bytes().enumerate().all(|(index, byte)| {
            if index % 3 == 2 {
                byte == b':'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// `port` as Zig 0.17's `std.fmt.parseInt(u16, port, 10)` parses it: an optional `+` or `-`, then decimal digits that
/// `_` may separate but not start or end, at most 65535 (only zero with a `-`). Not empty.
fn port_number(port: &str) -> Option<u16> {
    let (negative, digits) = match port.as_bytes().first() {
        Some(b'+') => (false, &port[1..]),
        Some(b'-') => (true, &port[1..]),
        _ => (false, port),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || !digits.bytes().all(|byte| byte.is_ascii_digit() || byte == b'_')
    {
        return None;
    }
    let mut value = 0_u16;
    for digit in digits.bytes().filter(u8::is_ascii_digit) {
        value = value.checked_mul(10)?.checked_add(u16::from(digit - b'0'))?;
    }
    (!negative || value == 0).then_some(value)
}

/// Percent-decodes `text`; a `%` not followed by two hex digits stays as it is.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(index + 1).and_then(|byte| hex(*byte)),
                bytes.get(index + 2).and_then(|byte| hex(*byte)),
            )
        {
            out.push(high << 4 | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "box";

    #[test]
    fn windows_ignores_a_network_share_a_program_reports() {
        for share in [
            "//attacker/share",
            r"\\attacker\share",
            r"/\attacker\share",
            r"\\?\UNC\attacker\share",
        ] {
            assert!(network_path(share), "{share}");
        }
        for local in [r"C:\Users\me", "/home/u", "/", ""] {
            assert!(!network_path(local), "{local}");
        }
        let reported = reported_path("kitty-shell-cwd://localhost//attacker/share", HOST);
        let expected = if cfg!(windows) { None } else { Some("//attacker/share") };
        assert_eq!(reported.as_deref(), expected);
    }

    #[test]
    fn a_local_file_uri_reports_its_decoded_path() {
        assert_eq!(
            reported_path("file://box/home/u/my%20dir", HOST).as_deref(),
            Some("/home/u/my dir")
        );
        assert_eq!(reported_path("file://localhost/tmp", HOST).as_deref(), Some("/tmp"));
        assert_eq!(
            reported_path("file://box/tmp?x=1#top", HOST).as_deref(),
            Some("/tmp"),
            "a query and a fragment end the path"
        );
        // Ghostty compares the scheme as written (`std.mem.eql`, a case-sensitive `startsWith` for kitty's)
        assert_eq!(reported_path("FILE://box/tmp", HOST), None);
        assert_eq!(reported_path("KITTY-SHELL-CWD://box/tmp", HOST), None);
        assert_eq!(
            reported_path("file://user@box:22/srv", HOST).as_deref(),
            Some("/srv"),
            "user info and a port are not the host"
        );
    }

    #[test]
    fn kitty_shell_cwd_keeps_its_path_raw() {
        assert_eq!(
            reported_path("kitty-shell-cwd://box/a%20b?c#d", HOST).as_deref(),
            Some("/a%20b?c#d")
        );
    }

    #[test]
    fn a_drive_spelled_as_a_uri_does_is_spelled_as_windows_does() {
        assert_eq!(windows_form("/C:/Users/me/my dir"), r"C:\Users\me\my dir");
        assert_eq!(windows_form(r"/C:\a b\percent%20#dir"), r"C:\a b\percent%20#dir");
        assert_eq!(windows_form("/c:"), r"c:\");
        assert_eq!(windows_form("/C:/"), r"C:\");
        for other in ["/home/u", "/C", "/CD:/x", "C:/x", "/1:/x", ""] {
            assert_eq!(windows_form(other), other, "{other}");
        }
        let reported = reported_path("kitty-shell-cwd://box/C:/Users/me", HOST);
        let expected = if cfg!(windows) { r"C:\Users\me" } else { "/C:/Users/me" };
        assert_eq!(reported.as_deref(), Some(expected));
        let reported = reported_path(r"kitty-shell-cwd://localhost/C:\a b\percent%20#dir", HOST);
        let expected = if cfg!(windows) {
            r"C:\a b\percent%20#dir"
        } else {
            r"/C:\a b\percent%20#dir"
        };
        assert_eq!(reported.as_deref(), Some(expected));
    }

    #[test]
    fn an_empty_value_resets_the_pwd() {
        assert_eq!(reported_path("", HOST).as_deref(), Some(""));
    }

    #[test]
    fn a_foreign_host_another_scheme_or_no_host_is_ignored() {
        assert_eq!(reported_path("file://elsewhere/tmp", HOST), None);
        assert_eq!(reported_path("file:///tmp", HOST), None, "an empty host is not local");
        assert_eq!(reported_path("http://box/tmp", HOST), None);
        assert_eq!(reported_path("/tmp", HOST), None, "a bare path is no URI");
    }

    #[test]
    fn a_local_name_or_localhost_is_accepted_percent_decoded() {
        assert_eq!(
            reported_path("kitty-shell-cwd://box/tmp", HOST).as_deref(),
            Some("/tmp")
        );
        assert_eq!(
            reported_path("kitty-shell-cwd://localhost/tmp", HOST).as_deref(),
            Some("/tmp")
        );
        assert_eq!(
            reported_path("file://my-box.lan/tmp", "my-box.lan").as_deref(),
            Some("/tmp"),
            "a dotted name with a hyphen"
        );
        assert_eq!(
            reported_path("file://%62%6F%78/tmp", HOST).as_deref(),
            Some("/tmp"),
            "the host is compared once decoded"
        );
        assert_eq!(
            reported_path("file://box./tmp", "box.").as_deref(),
            Some("/tmp"),
            "a trailing dot is part of the name"
        );
        assert_eq!(
            reported_path("file://box./tmp", HOST),
            None,
            "but not of this machine's"
        );
    }

    /// The cases of Ghostty's `osc7Host accepts hostnames that are not RFC 1123`.
    #[test]
    fn a_local_name_that_is_not_rfc_1123_reports_its_path() {
        for (uri, hostname) in [
            ("kitty-shell-cwd://Foo MacBook Pro/tmp", "Foo MacBook Pro"),
            ("file://Foo's MacBook Pro/tmp", "Foo's MacBook Pro"),
            ("file://my_host/tmp", "my_host"),
            ("file://my%5Fhost/tmp", "my_host"),
            ("file://h%C3%B6st/tmp", "h\u{f6}st"),
            ("file://h\u{f6}st/tmp", "h\u{f6}st"),
            ("file://example.com/tmp", "example.com"),
            ("file://-box-/tmp", "-box-"),
        ] {
            assert_eq!(reported_path(uri, hostname).as_deref(), Some("/tmp"), "{uri}");
            assert_eq!(reported_path(uri, HOST), None, "{uri} is not this machine");
        }
    }

    /// `std.Uri.parseAfterScheme` counts the host as written, before Ghostty decodes it.
    #[test]
    fn a_host_longer_than_254_bytes_as_written_is_ignored() {
        let report = |written: &str, hostname: &str| reported_path(&format!("file://{written}/tmp"), hostname);
        let longest = "a".repeat(254);
        assert_eq!(report(&longest, &longest).as_deref(), Some("/tmp"));
        let long = "a".repeat(255);
        assert_eq!(report(&long, &long), None);
        assert_eq!(report(&"%61".repeat(84), &"a".repeat(84)).as_deref(), Some("/tmp"));
        assert_eq!(report(&"%61".repeat(85), &"a".repeat(85)), None);
    }

    /// The cases of Ghostty's `parse: mac_address`, with and without its `mac_address` option.
    #[test]
    fn a_mac_address_is_a_whole_host_where_ghostty_reads_one() {
        for (authority, whole, split) in [
            ("00:12:34:56:78:90", Some("00:12:34:56:78:90"), Some("00:12:34:56:78")),
            (
                "00:12:34:56:78:90:999",
                Some("00:12:34:56:78:90"),
                Some("00:12:34:56:78:90"),
            ),
            ("ab:cd:ef:ab:cd:ef", Some("ab:cd:ef:ab:cd:ef"), None),
            ("Ab:Cd:Ef:Ab:Cd:Ef", Some("Ab:Cd:Ef:Ab:Cd:Ef"), None),
            (
                "ab:cd:ef:ab:cd:ef:999",
                Some("ab:cd:ef:ab:cd:ef"),
                Some("ab:cd:ef:ab:cd:ef"),
            ),
            ("zz:zz:zz:zz:zz:zz", None, None),
            ("zz:zz:zz:zz:zz:00", None, Some("zz:zz:zz:zz:zz")),
            ("12:34:56:78:90:5", None, Some("12:34:56:78:90")),
            ("12:34:56:78:90:100", Some("12:34:56:78:90"), Some("12:34:56:78:90")),
            ("zz:zz:zz:zz:zz:99", None, Some("zz:zz:zz:zz:zz")),
            ("my-workstation:22", Some("my-workstation"), Some("my-workstation")),
            ("a:b:c:d:e:22", Some("a:b:c:d:e"), Some("a:b:c:d:e")),
            ("00:23:45:Xx:Yy:Zz", None, None),
            (
                "01-23-45-67-89-Aa",
                Some("01-23-45-67-89-Aa"),
                Some("01-23-45-67-89-Aa"),
            ),
        ] {
            assert_eq!(host_of(authority, true), whole, "{authority}");
            assert_eq!(host_of(authority, false), split, "{authority} on macOS");
        }
    }

    #[test]
    fn a_machine_named_by_its_mac_address_reports_its_path_except_on_macos() {
        let expected = (!cfg!(target_os = "macos")).then_some("/tmp");
        for (uri, hostname) in [
            ("file://12:34:56:78:90:ab/tmp", "12:34:56:78:90:ab"),
            ("kitty-shell-cwd://12:34:56:78:90:12/tmp", "12:34:56:78:90:12"),
        ] {
            assert_eq!(reported_path(uri, hostname).as_deref(), expected, "{uri}");
            assert_eq!(reported_path(uri, HOST), None, "{uri} is not this machine");
        }
    }

    #[test]
    fn a_missing_or_empty_host_is_ignored() {
        assert_eq!(reported_path("file:///tmp", ""), None);
        assert_eq!(reported_path("kitty-shell-cwd:///tmp", HOST), None);
        assert_eq!(reported_path("file://", HOST), None);
        assert_eq!(reported_path("file://@/tmp", HOST), None, "only user info");
        assert_eq!(
            reported_path("file://me@x@box/tmp", HOST).as_deref(),
            Some("/tmp"),
            "the host follows the last @"
        );
    }

    /// Zig's `parseAfterScheme` ends the authority at the first `/`, `?` or `#`, and refuses a port that is no
    /// `u16` (`error.InvalidPort`, which Ghostty ignores the report for).
    #[test]
    fn the_authority_ends_at_a_path_query_or_fragment_and_its_port_must_be_a_u16() {
        for port in ["22", "0", "65535", "+22", "-0", "2_2", "0_0_065535"] {
            assert_eq!(
                reported_path(&format!("file://box:{port}/tmp"), HOST).as_deref(),
                Some("/tmp"),
                "{port:?}"
            );
        }
        for port in [
            "", "65536", "99999", "-1", "+", "-", "_22", "22_", "0x16", " 22", "2 2", "ssh",
        ] {
            assert_eq!(reported_path(&format!("file://box:{port}/tmp"), HOST), None, "{port:?}");
        }
        assert_eq!(
            reported_path("file://user@box:/tmp", HOST),
            None,
            "an empty port after user info"
        );
        assert_eq!(
            reported_path("file://box?q", HOST).as_deref(),
            Some(""),
            "an empty path before a query"
        );
        assert_eq!(reported_path("file://box#f/x", HOST).as_deref(), Some(""));
        assert_eq!(reported_path("file://box:22?q/x", HOST).as_deref(), Some(""));
        assert_eq!(
            reported_path("kitty-shell-cwd://box?a/b#c", HOST).as_deref(),
            Some("?a/b#c"),
            "kitty's raw path is everything after the host"
        );
        assert_eq!(reported_path("file://box:9?q", HOST).as_deref(), Some(""));
        assert_eq!(reported_path("file://box:99999?q", HOST), None);
    }

    #[test]
    fn two_reports_have_the_same_verdict_only_when_both_are_refused_or_neither() {
        let reports = [
            "",
            "/tmp",
            "file:///tmp",
            "file://box/tmp",
            "file://box/other",
            "file://box?q",
            "file://box//server/share",
            "file://box:22/tmp",
            "file://box:99999/tmp",
            "file://localhost/tmp",
            "file://elsewhere/tmp",
            "file://elsewhere/other",
            "http://box/tmp",
            "kitty-shell-cwd://box/tmp",
        ];
        let pairs = reports
            .iter()
            .flat_map(|earlier| reports.iter().map(move |later| (*earlier, *later)))
            .filter(|(earlier, later)| same_verdict(earlier, later));
        for (earlier, later) in pairs {
            for name in [HOST, "elsewhere", "third"] {
                let refused = |raw| reported_path(raw, name).is_none();
                assert!(
                    !refused(later) || refused(earlier),
                    "{later:?} replaces {earlier:?} on {name}"
                );
            }
        }
        assert!(same_verdict("file://box/tmp", "file://box/other"));
        assert!(same_verdict("file://elsewhere/tmp", "file://elsewhere/other"));
        assert!(same_verdict("file://elsewhere/tmp", ""));
        assert!(!same_verdict("file://box/tmp", "file://elsewhere/tmp"));
    }

    #[test]
    fn this_machine_has_a_hostname() {
        assert!(local_hostname().is_some_and(|name| !name.is_empty()));
    }
}
