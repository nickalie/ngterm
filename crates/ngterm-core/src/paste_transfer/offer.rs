//! What one paste or drop offers (upstream's `PasteOffer.swift`): files and web addresses, text, and the PNG bytes of
//! an image, read off the clipboard or a drop by the frontend. [`PasteOffer::action`] is the one precedence every
//! paste and drop shares, [`PasteOffer::route`] what happens before anything is inserted.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// One offered address: a local file or folder, or any other URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteUrl {
    File(PathBuf),
    Web(String),
}

impl PasteUrl {
    /// The addresses of a `text/uri-list` (RFC 2483): one URI a line, `#` lines are comments. A `file:` URI is the
    /// file it names; a line that is no URI is skipped.
    #[must_use]
    pub fn from_uri_list(list: &str) -> Vec<Self> {
        list.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| url::Url::parse(line).ok())
            .map(|url| match url.scheme() {
                "file" => url
                    .to_file_path()
                    .map_or_else(|()| Self::Web(url.to_string()), Self::File),
                _ => Self::Web(url.to_string()),
            })
            .collect()
    }
}

/// How the pane's shell reads an inserted path: a POSIX shell's backslash escapes, or Windows' double quotes
/// (PowerShell's single quotes for a path it would expand).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PathDialect {
    #[default]
    Posix,
    Windows,
}

impl PathDialect {
    /// The dialect of a shell on this machine.
    #[must_use]
    pub fn local() -> Self {
        if cfg!(windows) { Self::Windows } else { Self::Posix }
    }

    /// `path` as one argument of this dialect's shell (upstream's `ShellEscape.path`): unchanged when it holds no
    /// character the shell reads, so a plain path stays clean for an agent reading its prompt. A POSIX shell gets a
    /// backslash before each such character, a newline included, so a dropped name never inserts a Return.
    ///
    /// A Windows shell gets the path in double quotes, as a backslash is its separator, and PowerShell and `cmd.exe`
    /// both read that form. PowerShell, the Windows pane's shell, still expands `$` and a backtick and ends the string
    /// at a typographic double quote there, so a path holding one gets PowerShell's literal single quotes instead,
    /// each single quote of it (typographic ones too) doubled. Control characters and `"`, which no Windows file name
    /// holds, are dropped. Limit: `cmd.exe` reads no single quotes, and it expands a `%NAME%` of a defined variable
    /// in either form.
    #[must_use]
    pub fn escape(self, path: &str) -> String {
        match self {
            Self::Posix => {
                let mut escaped = String::with_capacity(path.len());
                for ch in path.chars() {
                    if POSIX_SIGNIFICANT.contains(ch) {
                        escaped.push('\\');
                    }
                    escaped.push(ch);
                }
                escaped
            }
            Self::Windows => windows_escape(path),
        }
    }
}

const POSIX_SIGNIFICANT: &str = "\\ ()[]{}<>\"'`!#$&;|*?\t\n\r";
const WINDOWS_SIGNIFICANT: &str = " &()[]{}^=;!'+,`~$#@%\"<>|";
/// What PowerShell expands, or reads as the end of a string, inside double quotes.
const POWERSHELL_EXPANDING: &str = "$`\u{201c}\u{201d}\u{201e}";
/// What PowerShell reads as a single quote.
const POWERSHELL_SINGLE_QUOTES: &str = "'\u{2018}\u{2019}\u{201a}\u{201b}";

/// [`PathDialect::escape`] for a Windows shell.
fn windows_escape(path: &str) -> String {
    let quoted = |ch: char| {
        WINDOWS_SIGNIFICANT.contains(ch)
            || POWERSHELL_EXPANDING.contains(ch)
            || POWERSHELL_SINGLE_QUOTES.contains(ch)
            || ch.is_control()
            || ch.is_whitespace()
    };
    if !path.chars().any(quoted) {
        return path.to_owned();
    }
    let clean = path.chars().filter(|&ch| ch != '"' && !ch.is_control());
    if !path.chars().any(|ch| POWERSHELL_EXPANDING.contains(ch)) {
        return format!("\"{}\"", clean.collect::<String>());
    }
    let mut quoted = String::from("'");
    for ch in clean {
        if POWERSHELL_SINGLE_QUOTES.contains(ch) {
            quoted.push(ch);
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

/// The one thing a paste inserts or transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteAction<'a> {
    Urls(&'a [PasteUrl]),
    Text(&'a str),
    Image(&'a [u8]),
}

/// What happens to an offer before anything is inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteRoute {
    /// Inserted unchanged: text, web addresses, or paths of files the pane's program can open.
    AsIs,
    /// The image is saved on this machine and its path inserted.
    StageHere,
    /// The files or the image are copied to the host running the pane's program and their paths inserted there.
    SendToOrigin,
}

/// What one paste or drop offers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PasteOffer {
    urls: Vec<PasteUrl>,
    text: Option<String>,
    image: Option<Vec<u8>>,
}

impl PasteOffer {
    /// An offer without the addresses that contribute no text, and without empty text or image bytes.
    #[must_use]
    pub fn new(urls: Vec<PasteUrl>, text: Option<String>, image: Option<Vec<u8>>) -> Self {
        Self {
            urls: urls.into_iter().filter(|url| !raw_text(url).is_empty()).collect(),
            text: text.filter(|text| !text.is_empty()),
            image: image.filter(|image| !image.is_empty()),
        }
    }

    /// The precedence: addresses, else text, else an image.
    #[must_use]
    pub fn action(&self) -> Option<PasteAction<'_>> {
        if !self.urls.is_empty() {
            return Some(PasteAction::Urls(&self.urls));
        }
        if let Some(text) = &self.text {
            return Some(PasteAction::Text(text));
        }
        self.image.as_deref().map(PasteAction::Image)
    }

    /// The offer's route for a pane whose program runs on another host (`on_origin`) or on this machine.
    #[must_use]
    pub fn route(&self, on_origin: bool) -> PasteRoute {
        match self.action() {
            Some(PasteAction::Urls(_)) if on_origin && !self.files().is_empty() => PasteRoute::SendToOrigin,
            Some(PasteAction::Image(_)) if on_origin => PasteRoute::SendToOrigin,
            Some(PasteAction::Image(_)) => PasteRoute::StageHere,
            _ => PasteRoute::AsIs,
        }
    }

    /// The text an [`PasteRoute::AsIs`] offer inserts: the addresses, each escaped for `dialect`, space-joined; else
    /// the text.
    #[must_use]
    pub fn as_is_text(&self, dialect: PathDialect) -> Option<String> {
        if self.urls.is_empty() {
            return self.text.clone();
        }
        Some(
            self.urls
                .iter()
                .map(|url| dialect.escape(&raw_text(url)))
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    /// The offered local files and folders, in offer order.
    #[must_use]
    pub fn files(&self) -> Vec<&Path> {
        self.urls
            .iter()
            .filter_map(|url| match url {
                PasteUrl::File(path) => Some(path.as_path()),
                PasteUrl::Web(_) => None,
            })
            .collect()
    }

    /// The image's bytes.
    #[must_use]
    pub fn image(&self) -> Option<&[u8]> {
        self.image.as_deref()
    }

    /// The addresses as a paste inserts them, each file replaced by the next of `staged` (the same files staged on
    /// the origin, escaped for `dialect`, the origin's) and every web address kept. `None` unless there is exactly
    /// one staged path per file, so a short reply never lets a path of this machine through.
    #[must_use]
    pub fn insert_text(&self, staged: &[String], dialect: PathDialect) -> Option<String> {
        if staged.len() != self.files().len() {
            return None;
        }
        let mut staged = staged.iter();
        let words: Vec<String> = self
            .urls
            .iter()
            .map(|url| match url {
                PasteUrl::File(_) => staged.next().map_or_else(String::new, |path| dialect.escape(path)),
                PasteUrl::Web(_) => dialect.escape(&raw_text(url)),
            })
            .collect();
        Some(words.join(" "))
    }

    /// A pasted image's name, after the moment `at` in the zone `offset` seconds east of UTC:
    /// `clipboard-20261117-153012.png`.
    #[must_use]
    pub fn image_name(at: SystemTime, offset: i64) -> String {
        let seconds = at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX))
            .saturating_add(offset);
        let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
        let (year, month, day) = civil_from_days(days);
        format!(
            "clipboard-{year:04}{month:02}{day:02}-{:02}{:02}{:02}.png",
            rest / 3600,
            rest % 3600 / 60,
            rest % 60
        )
    }
}

/// The unescaped text of one address: a file's path, else the URL.
fn raw_text(url: &PasteUrl) -> String {
    match url {
        PasteUrl::File(path) => path.to_string_lossy().into_owned(),
        PasteUrl::Web(url) => url.clone(),
    }
}

/// The proleptic Gregorian date `days` after 1970-01-01 (Howard Hinnant's `civil_from_days`).
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
#[path = "offer_tests.rs"]
mod tests;
