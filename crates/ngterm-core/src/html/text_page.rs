//! The page a text overlay shows (upstream's `TextPage.swift`): a source, config, log or other text file named by
//! untrusted output, shown read-only. The text travels as escaped, inert data and the page loads nothing; the trusted
//! renderer (highlight.js and `text.js`, in the backend's isolated world) builds the gutter, the highlighted code and
//! the marked line from it. A log page is a text page that shows only its file's last lines ([`TextLog`]), following
//! the end as it grows; its live state is [`TextLogState`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation as _;

use super::json_lines;
use super::markdown_page::escaped;
use crate::terminal_text::stripping_escapes;

/// The most a text page reads of its file.
pub const MAX_BYTES: usize = 4 << 20;
/// The most text the page highlights; a larger file renders plain. Highlighting measured about 0.23 s over plain at
/// 256 KiB in `WebKit`, and 1.2 s at 1 MiB (upstream's measurement).
pub const MAX_HIGHLIGHT_BYTES: usize = 256 << 10;
/// How many lines a log page keeps when the request names none.
pub const DEFAULT_TAIL: usize = 5_000;
/// The most lines a log page may ask for.
pub const MAX_TAIL: usize = 100_000;
/// The most a log page reads from its file's end, so one huge line cannot pull in the file.
pub const MAX_TAIL_BYTES: usize = 2 << 20;
/// The longest search query in grapheme clusters (upstream's `TextSearch.maxQuery`): a longer one is cut where it is
/// set, so the page searches what the model stores.
pub const MAX_QUERY: usize = 16_384;
/// The most UTF-8 bytes a cut query keeps, as one grapheme cluster has no length limit: with it a page command
/// carrying the query stays inside a frame.
pub const MAX_QUERY_BYTES: usize = MAX_QUERY * 4;

/// `query` cut to [`MAX_QUERY`] grapheme clusters, as Swift's `String.prefix` counts them, and before the cluster that
/// would take it over [`MAX_QUERY_BYTES`].
#[must_use]
pub fn cut_query(query: &str) -> String {
    let mut end = 0;
    for cluster in query.graphemes(true).take(MAX_QUERY) {
        if end + cluster.len() > MAX_QUERY_BYTES {
            break;
        }
        end += cluster.len();
    }
    query[..end].to_owned()
}

/// Lowercased extensions a plain click opens as a log page, following its end.
const LOG_EXTENSIONS: &[&str] = &["log", "out"];
/// The language a patch maps to, whose plain page steps between its changes.
const DIFF_LANGUAGE: &str = "diff";
/// The page language of JSON Lines, highlighted as JSON ([`grammar`]), whose plain page offers Expand.
pub const RECORDS_LANGUAGE: &str = "jsonl";

/// A text page's request to show only a log's last `tail` lines, following its end when `follow` is set (upstream's
/// `TextLog`), as a page request carries it to a presenter listing `page.text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextLog {
    pub tail: usize,
    pub follow: bool,
}

/// What the app last read for a log page (upstream's `TextLogReport`): the lines shown, a clipped first line, a file
/// that is missing (`waiting`) or turned binary (`unreadable`, the last good text still shown).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextLogReport {
    pub lines: usize,
    pub clipped: bool,
    pub waiting: bool,
    pub unreadable: bool,
}

/// A log page's live state (upstream's `TextLogState`): whether it follows the file, and the app's last report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextLogState {
    pub following: bool,
    pub report: TextLogReport,
}

impl TextLogState {
    /// The state a page opened with `log` starts in: following as requested, nothing read yet.
    #[must_use]
    pub fn new(log: TextLog) -> Self {
        Self {
            following: log.follow,
            report: TextLogReport::default(),
        }
    }
}

/// A text page's search (upstream's `TextSearch`): the query and the page's last report on it, `current` counted from 1
/// and 0 with no match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextSearch {
    pub query: String,
    pub matches: usize,
    pub current: usize,
}

impl TextSearch {
    /// A query the page has not counted yet.
    #[must_use]
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            ..Self::default()
        }
    }
}

/// A diff page's count of changes, a change being one run of removed and added lines, and the one it last stepped to,
/// from 1 and 0 before any step (upstream's `TextChanges`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextChanges {
    pub count: usize,
    pub current: usize,
}

/// A diff page's count of files and the one in view, from 1, with the path the page shows for it (upstream's
/// `TextFiles`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextFiles {
    pub count: usize,
    pub current: usize,
    pub path: String,
}

impl TextFiles {
    /// The longest path sent between machines, in characters, which a hostile patch could make as long as the file
    /// (upstream's `maxPath`).
    pub const MAX_PATH: usize = 4096;

    /// These files with the path cut to [`Self::MAX_PATH`] characters.
    #[must_use]
    pub fn bounded(self) -> Self {
        Self {
            path: Self::bounded_path(&self.path),
            ..self
        }
    }

    /// `path` cut to [`Self::MAX_PATH`] characters.
    #[must_use]
    pub fn bounded_path(path: &str) -> String {
        path.chars().take(Self::MAX_PATH).collect()
    }
}

/// The search a built page starts with (upstream's `TextPage.SearchState`): the model's query (empty with none) and its
/// revision, and the match the page showed last, from 1 and 0 for none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    pub query: String,
    pub revision: u64,
    pub current: usize,
}

/// The search field's selection, in UTF-16 offsets as the field counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caret {
    pub start: u64,
    pub end: u64,
}

/// What a built page starts from beyond its file: a log page's state, which replaces the line, and `anchor`, the scroll
/// offset a rebuilt page reopens at (a paused log page's or a plain page's; upstream's `html` `log` and `anchor`), and
/// the page's search, which a rebuild keeps (upstream's `search`).
/// `load` is the document's build generation, which the renderer echoes in its ready report, so a ready report from an
/// older document cannot release a newer one's build (a fix over upstream, whose ready report names no document).
/// `change` is the change a rebuilt diff page reopens on, from 1 (upstream's `change`); `wrap` opens the page with its
/// long lines wrapped (upstream's `wrap`). `entered` keeps `change` as the step's origin, a file jump having entered
/// it, and `file` is the file the page keeps shown, from 1 (upstream's `entered` and `file`). `expand` lays a JSON
/// Lines page's records out, and `top` is the file line a rebuilt JSON Lines page reopens under its bar (upstream's
/// `expand` and `top`). `caret` is the selection of a search field that had the keyboard, which the rebuilt page's field
/// takes with the keyboard while the page loads (a fix over upstream, which gives it back after the ready report).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PageState<'a> {
    pub log: Option<&'a TextLogState>,
    pub anchor: Option<f64>,
    pub load: Option<u64>,
    pub search: Option<&'a SearchState>,
    pub change: Option<usize>,
    pub entered: bool,
    pub file: Option<usize>,
    pub wrap: bool,
    pub expand: bool,
    pub top: Option<usize>,
    pub caret: Option<Caret>,
}

/// Lowercased extensions and the bundled highlight.js language each maps to.
const LANGUAGES: &[(&str, &str)] = &[
    ("swift", "swift"),
    ("go", "go"),
    ("py", "python"),
    ("rb", "ruby"),
    ("rs", "rust"),
    ("js", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("ts", "typescript"),
    ("c", "c"),
    ("h", "c"),
    ("cc", "cpp"),
    ("cpp", "cpp"),
    ("cxx", "cpp"),
    ("hpp", "cpp"),
    ("m", "objectivec"),
    ("mm", "objectivec"),
    ("java", "java"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("cs", "csharp"),
    ("php", "php"),
    ("pl", "perl"),
    ("pm", "perl"),
    ("lua", "lua"),
    ("r", "r"),
    ("sql", "sql"),
    ("css", "css"),
    ("scss", "scss"),
    ("less", "less"),
    ("graphql", "graphql"),
    ("sh", "bash"),
    ("bash", "bash"),
    ("zsh", "bash"),
    ("json", "json"),
    ("jsonl", RECORDS_LANGUAGE),
    ("ndjson", RECORDS_LANGUAGE),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("toml", "ini"),
    ("ini", "ini"),
    ("cfg", "ini"),
    ("conf", "ini"),
    ("xml", "xml"),
    ("plist", "xml"),
    ("diff", DIFF_LANGUAGE),
    ("patch", DIFF_LANGUAGE),
    ("mk", "makefile"),
    ("vb", "vbnet"),
    ("jsx", "javascript"),
    ("tsx", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("hh", "cpp"),
    ("hxx", "cpp"),
    ("c++", "cpp"),
    ("h++", "cpp"),
    ("gql", "graphql"),
    ("jsonc", "json"),
    ("mak", "makefile"),
    ("gemspec", "ruby"),
    ("podspec", "ruby"),
    ("pyi", "python"),
    ("pyw", "python"),
    ("wat", "wasm"),
];

/// Lowercased extensions shown as plain text.
const PLAIN_EXTENSIONS: &[&str] = &[
    "txt",
    "text",
    "log",
    "out",
    "csv",
    "tsv",
    "env",
    "lock",
    // the bundled highlighter has no grammar for these formats
    "dart",
    "scala",
    "sc",
    "groovy",
    "gradle",
    "ex",
    "exs",
    "erl",
    "hrl",
    "hs",
    "clj",
    "cljs",
    "edn",
    "zig",
    "nim",
    "jl",
    "ml",
    "mli",
    "fs",
    "fsx",
    "elm",
    "vue",
    "svelte",
    "astro",
    "sass",
    "fish",
    "ps1",
    "psm1",
    "bat",
    "cmd",
    "cmake",
    "nix",
    "tf",
    "tfvars",
    "hcl",
    "proto",
    "sol",
    "properties",
    "s",
    "asm",
    "tex",
];

/// Exact file names and the language each maps to.
const BASENAME_LANGUAGES: &[(&str, &str)] = &[
    ("Makefile", "makefile"),
    ("GNUmakefile", "makefile"),
    (".bashrc", "bash"),
    (".zshrc", "bash"),
    (".profile", "bash"),
    (".bash_profile", "bash"),
    (".zprofile", "bash"),
    (".gitconfig", "ini"),
    (".editorconfig", "ini"),
];

/// Exact file names shown as plain text.
const PLAIN_BASENAMES: &[&str] = &[
    "Dockerfile",
    "LICENSE",
    "README",
    "CHANGELOG",
    "Procfile",
    ".gitignore",
    ".env",
];

/// The last component of `path` and its lowercased extension, as Foundation's `lastPathComponent` and `pathExtension`
/// read them: a leading dot starts no extension (`.bashrc` has none).
fn name_and_extension(path: &str) -> (String, String) {
    let name = super::last_path_component(path);
    let extension = std::path::Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    (name, extension)
}

/// The page language for `path`, by lowercased extension and then by exact file name: a bundled highlight.js language,
/// or [`RECORDS_LANGUAGE`], which [`grammar`] highlights as JSON. `None` means the file shows as plain text, or is not
/// a text page at all (upstream's `language(forFile:)`).
#[must_use]
pub fn language(path: &str) -> Option<&'static str> {
    let (name, extension) = name_and_extension(path);
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == extension)
        .or_else(|| BASENAME_LANGUAGES.iter().find(|(known, _)| *known == name))
        .map(|(_, language)| *language)
}

/// The highlight.js grammar for `path`: its [`language`], with JSON Lines highlighted as JSON (upstream's
/// `grammar(forFile:)`).
#[must_use]
pub fn grammar(path: &str) -> Option<&'static str> {
    grammar_of(language(path))
}

fn grammar_of(language: Option<&str>) -> Option<&str> {
    if language == Some(RECORDS_LANGUAGE) {
        Some("json")
    } else {
        language
    }
}

/// Whether a clicked or requested `path` opens as a text page (upstream's `isEligible`). Markdown, HTML and SVG are not
/// text pages: the first has its own page, the others are documents an author may expect rendered.
#[must_use]
pub fn is_eligible(path: &str) -> bool {
    let (name, extension) = name_and_extension(path);
    language(path).is_some()
        || PLAIN_EXTENSIONS.contains(&extension.as_str())
        || PLAIN_BASENAMES.contains(&name.as_str())
}

/// Whether `path` names a patch, whose plain page steps between its changes (upstream's `isDiff`).
#[must_use]
pub fn is_diff(path: &str) -> bool {
    language(path) == Some(DIFF_LANGUAGE)
}

/// Maps each path a patch's `--- ` or `+++ ` row names, as the row spells it up to a tab, to the file's language, a
/// quoted path looked up without its quotes; a file with no known language is left out (upstream's `diffLanguages`).
/// A changed row can look like a header, so the renderer looks up only rows outside hunks. Rows split at every newline
/// Swift's `isNewline` knows, so a CRLF patch maps its paths too, and are read without their escape sequences
/// ([`stripping_escapes`]), as the renderer reads a colored patch.
#[must_use]
pub fn diff_languages(text: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let rows = text.split(['\n', '\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}']);
    for raw in rows {
        let row = stripping_escapes(raw);
        if !(row.starts_with("--- ") || row.starts_with("+++ ")) {
            continue;
        }
        let path = row[4..].split('\t').next().unwrap_or_default();
        let file = if path.chars().count() > 1 && path.starts_with('"') && path.ends_with('"') {
            &path[1..path.len() - 1]
        } else {
            path
        };
        if let Some(language) = grammar(file) {
            found.insert(path.to_owned(), language.to_owned());
        }
    }
    found
}

/// One file of a patch (upstream's `DiffSection`): the 0-based line its header starts on and the path it shows. The
/// fields are in sorted order, as upstream's encoder writes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffSection {
    pub line: usize,
    pub path: String,
}

/// A patch's files in patch order, each at the line its header starts on (upstream's `diffSections`). A section opens
/// at a `diff ` row, or at a `--- ` row directly followed by `+++ ` outside a `diff ` header, so rename, mode and
/// binary sections count. Rows inside a hunk are never headers. A CR ends a line too, as the HTML parser makes it one.
#[must_use]
pub fn diff_sections(text: &str) -> Vec<DiffSection> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let rows: Vec<_> = text.split('\n').map(stripping_escapes).collect();
    let mut sections: Vec<DiffSection> = Vec::new();
    // the `diff --git` section still waiting for its `---` row, and whether its paths carry `a/` and `b/`
    let mut open: Option<(usize, bool)> = None;
    let (mut old, mut added) = (0_i64, 0_i64);
    let mut index = 0;
    while index < rows.len() {
        let row = &rows[index];
        let line = index;
        index += 1;
        if old > 0 || added > 0 {
            if row.starts_with('\\') {
                continue;
            }
            if !row.starts_with('+') {
                old -= 1;
            }
            if !row.starts_with('-') {
                added -= 1;
            }
            if old <= 0 && added <= 0 {
                (old, added) = (0, 0);
            }
            continue;
        }
        if let Some(rest) = row.strip_prefix("diff --git ") {
            let (from, to) = git_paths(rest);
            let prefixed = from.starts_with("a/") && to.starts_with("b/");
            let path = if prefixed { to[2..].to_owned() } else { to };
            sections.push(DiffSection { line, path });
            open = Some((sections.len() - 1, prefixed));
            continue;
        }
        if row.starts_with("diff ") {
            open = None;
            continue;
        }
        if row.starts_with("--- ") && rows.get(index).is_some_and(|next| next.starts_with("+++ ")) {
            let (from, to) = (header_path(row), header_path(&rows[index]));
            let mut path = if to == "/dev/null" { from } else { to };
            match open {
                Some((at, prefixed)) => {
                    if prefixed && (path.starts_with("a/") || path.starts_with("b/")) {
                        path.drain(..2);
                    }
                    sections[at].path = path;
                }
                None => sections.push(DiffSection { line, path }),
            }
            open = None;
            index += 1;
            continue;
        }
        if let Some(counts) = hunk_counts(row) {
            (old, added) = counts;
        }
    }
    sections
}

/// A hunk header's old and new line counts, each 1 when the header leaves it out (upstream's `hunkCounts`).
fn hunk_counts(row: &str) -> Option<(i64, i64)> {
    let rest = row.strip_prefix("@@ -")?;
    let (old, rest) = range_count(rest)?;
    let (added, rest) = range_count(rest.strip_prefix(" +")?)?;
    rest.starts_with(" @@").then_some((old, added))
}

/// One `start[,count]` of a hunk header and what follows it; a count too large for `i64` reads as none, as Swift's
/// `Int(_:)` does.
fn range_count(text: &str) -> Option<(i64, &str)> {
    let digits = |text: &str| text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let start = digits(text);
    if start == 0 {
        return None;
    }
    let rest = &text[start..];
    let Some(counted) = rest.strip_prefix(',') else {
        return Some((1, rest));
    };
    let end = digits(counted);
    if end == 0 {
        return None;
    }
    Some((counted[..end].parse().unwrap_or(1), &counted[end..]))
}

/// A `---` or `+++` row's path, unquoted, without the timestamp a plain `diff -u` adds after a tab (upstream's
/// `headerPath`).
fn header_path(row: &str) -> String {
    let path = row[4..].split('\t').next().unwrap_or_default();
    if path.starts_with('"') {
        unquoted(path).0
    } else {
        path.to_owned()
    }
}

/// A `diff --git` row's two paths, each quoted or not on its own (upstream's `gitPaths`). Unquoted paths may hold
/// spaces, so an even split whose halves name the same file, `a/` and `b/` aside, wins, then the last ` b/`, then the
/// first space.
fn git_paths(rest: &str) -> (String, String) {
    if rest.starts_with('"') {
        let (from, end) = unquoted(rest);
        let tail = rest[end..].trim_start_matches(' ');
        let to = if tail.starts_with('"') {
            unquoted(tail).0
        } else {
            tail.to_owned()
        };
        return (from, to);
    }
    if let Some(quote) = rest.rfind(" \"") {
        return (rest[..quote].to_owned(), unquoted(&rest[quote + 1..]).0);
    }
    let chars: Vec<char> = rest.chars().collect();
    let half = chars.len() / 2;
    if chars.len() % 2 == 1 && chars[half] == ' ' {
        let from: String = chars[..half].iter().collect();
        let to: String = chars[half + 1..].iter().collect();
        let prefixed = from.starts_with("a/") && to.starts_with("b/");
        if from == to || (prefixed && from[2..] == to[2..]) {
            return (from, to);
        }
    }
    if rest.starts_with("a/")
        && let Some(split) = rest.rfind(" b/")
    {
        return (rest[..split].to_owned(), rest[split + 1..].to_owned());
    }
    match rest.split_once(' ') {
        Some((from, to)) => (from.to_owned(), to.to_owned()),
        None => (rest.to_owned(), rest.to_owned()),
    }
}

/// The C-style quoted path git writes for unusual names, whose octal escapes are UTF-8 bytes, decoded, and the byte
/// offset where the closing quote ends (upstream's `unquoted`).
fn unquoted(quoted: &str) -> (String, usize) {
    let mut bytes: Vec<u8> = Vec::new();
    let mut chars = quoted.char_indices().skip(1).peekable();
    while let Some((at, char)) = chars.next() {
        if char == '"' {
            return (String::from_utf8_lossy(&bytes).into_owned(), at + 1);
        }
        let ('\\', Some(&(_, escaped))) = (char, chars.peek()) else {
            bytes.extend_from_slice(char.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        };
        chars.next();
        let octal: String = std::iter::once(escaped)
            .chain(chars.clone().take(2).map(|(_, digit)| digit))
            .collect();
        if octal.chars().count() == 3
            && octal.chars().all(|digit| ('0'..='7').contains(&digit))
            && let Ok(byte) = u8::from_str_radix(&octal, 8)
        {
            bytes.push(byte);
            chars.nth(1);
            continue;
        }
        let named = match escaped {
            'n' => Some(0x0A),
            't' => Some(0x09),
            'r' => Some(0x0D),
            'a' => Some(0x07),
            'b' => Some(0x08),
            'f' => Some(0x0C),
            'v' => Some(0x0B),
            _ => None,
        };
        match named {
            Some(byte) => bytes.push(byte),
            None => bytes.extend_from_slice(escaped.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    (String::from_utf8_lossy(&bytes).into_owned(), quoted.len())
}

/// Whether a plain click on `path` opens it as a log page, following its end (upstream's `isLog`): a `.log` or `.out`
/// file, in any case.
#[must_use]
pub fn is_log(path: &str) -> bool {
    LOG_EXTENSIONS.contains(&name_and_extension(path).1.as_str())
}

/// The byte order mark that Windows programs write at the start of a UTF-8 file.
pub(super) const BYTE_ORDER_MARK: &str = "\u{feff}";

/// The text of a whole file's bytes, `None` when they are not valid UTF-8. One byte order mark at the start goes, as
/// Foundation's UTF-8 decoding drops it for upstream; a U+FEFF at another place stays.
#[must_use]
pub fn decoded(data: Vec<u8>) -> Option<String> {
    let mut text = String::from_utf8(data).ok()?;
    if text.starts_with(BYTE_ORDER_MARK) {
        text.drain(..BYTE_ORDER_MARK.len());
    }
    Some(text)
}

/// The file's text ([`decoded`]), `None` when it is not valid UTF-8 or holds a NUL, which marks a binary (upstream's
/// `validate`).
#[must_use]
pub fn validate(data: Vec<u8>) -> Option<String> {
    if data.contains(&0) {
        return None;
    }
    decoded(data)
}

/// The document the renderer fills (upstream's `TextPage.html`): the text as the content of a hidden element, the
/// language and target line as attributes, and `style`, the app's own stylesheet. The language is dropped over
/// [`MAX_HIGHLIGHT_BYTES`], so the renderer shows that text plain. The policy loads nothing at all. The holder is a
/// `div`: the parser drops a newline right after `<pre>`, which would shift every line number. A log page (`state.log`
/// set) carries its follow state and report flags instead of a line, and the renderer draws no gutter; a finite
/// `state.anchor` is the scroll offset the rebuilt page reopens at, and `state.load` the build generation the
/// renderer's ready report echoes. A search carries its revision, and with a query the escaped query and the match
/// shown. A plain page of a diff is marked `data-diff` whatever its size, so change navigation outlives the
/// highlighting limit, with `state.change` as the change it reopens on, `state.entered` and `state.file` as the step's
/// origin and the file it keeps shown, and its files ([`diff_sections`]) as JSON (`data-sections`) at any size; under
/// the limit it also carries [`diff_languages`] as JSON (`data-files`), so each file's lines are highlighted in that
/// file's language. A wrapped page is marked `data-wrap`. `state.caret` goes on the `main` element (`data-caret`), since
/// the renderer takes the holder away.
///
/// A plain page of JSON Lines is marked `data-jsonl` whatever its size, so it can offer Expand; with `state.expand` it
/// shows its records laid out ([`json_lines::format`]), `data-records` mapping each file line to its first shown line
/// for the gutter. A log page stays raw, since its follow shift and search restore count file lines. `state.top`, the
/// file line a rebuilt JSON Lines page reopens under its bar, replaces `state.anchor`, a pixel offset that belongs to the
/// other layout.
#[must_use]
pub fn html(text: &str, language: Option<&str>, line: Option<i64>, style: &str, state: &PageState) -> String {
    let mut attributes = String::new();
    let records = state.log.is_none() && language == Some(RECORDS_LANGUAGE);
    let language = grammar_of(language);
    let laid_out;
    let text = if records {
        attributes.push_str(" data-jsonl");
        let text = if state.expand {
            let formatted = json_lines::format(text, MAX_BYTES);
            let starts: Vec<String> = formatted.starts.iter().map(usize::to_string).collect();
            let _ = write!(attributes, " data-expand data-records=\"{}\"", starts.join(","));
            laid_out = formatted.text;
            laid_out.as_str()
        } else {
            text
        };
        if let Some(top) = state.top {
            let _ = write!(attributes, " data-top=\"{top}\"");
        }
        text
    } else {
        text
    };
    let highlighted = text.len() <= MAX_HIGHLIGHT_BYTES;
    if state.log.is_none() && language == Some(DIFF_LANGUAGE) {
        attributes.push_str(&diff_attributes(text, state, highlighted));
    }
    if let Some(search) = state.search {
        let _ = write!(attributes, " data-revision=\"{}\"", search.revision);
        if !search.query.is_empty() {
            let _ = write!(
                attributes,
                " data-query=\"{}\" data-current=\"{}\"",
                escaped(&search.query),
                search.current
            );
        }
    }
    if let Some(language) = language.filter(|_| highlighted) {
        let _ = write!(attributes, " data-language=\"{}\"", escaped(language));
    }
    if let Some(log) = state.log {
        let _ = write!(attributes, " data-log data-following=\"{}\"", log.following);
        for (set, name) in [
            (log.report.clipped, "clipped"),
            (log.report.waiting, "waiting"),
            (log.report.unreadable, "unreadable"),
        ] {
            if set {
                let _ = write!(attributes, " data-{name}");
            }
        }
    } else if let Some(line) = line {
        let _ = write!(attributes, " data-line=\"{line}\"");
    }
    if let Some(anchor) = state
        .anchor
        .filter(|anchor| anchor.is_finite() && !(records && state.top.is_some()))
    {
        let _ = write!(attributes, " data-anchor=\"{}\"", swift_double(anchor));
    }
    if state.wrap {
        attributes.push_str(" data-wrap");
    }
    if let Some(load) = state.load {
        let _ = write!(attributes, " data-load=\"{load}\"");
    }
    let caret = state.caret.map_or_else(String::new, |caret| {
        format!(" data-caret=\"{},{}\"", caret.start, caret.end)
    });
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <style>{style}</style></head><body>\
         <div id=\"ngterm-text\" hidden{attributes}>{}</div>\
         <main id=\"ngterm-page\"{caret}></main></body></html>",
        escaped(text)
    )
}

/// A plain diff page's marks: `data-diff`, the change it reopens on, the step's origin and kept file, its files'
/// languages under the highlighting limit and its files at any size.
fn diff_attributes(text: &str, state: &PageState, highlighted: bool) -> String {
    let mut attributes = String::from(" data-diff");
    if let Some(change) = state.change.filter(|change| *change > 0) {
        let _ = write!(attributes, " data-change=\"{change}\"");
    }
    if state.entered {
        attributes.push_str(" data-entered");
    }
    if let Some(file) = state.file.filter(|file| *file > 0) {
        let _ = write!(attributes, " data-file=\"{file}\"");
    }
    let files = if highlighted {
        diff_languages(text)
    } else {
        BTreeMap::new()
    };
    if !files.is_empty()
        && let Ok(json) = serde_json::to_string(&files)
    {
        let _ = write!(attributes, " data-files=\"{}\"", escaped(&json));
    }
    let sections = diff_sections(text);
    if !sections.is_empty()
        && let Ok(json) = serde_json::to_string(&sections)
    {
        let _ = write!(attributes, " data-sections=\"{}\"", escaped(&json));
    }
    attributes
}

/// `anchor` as Swift's `Double` description spells it, which the renderer parses back: a whole number keeps its `.0`.
fn swift_double(anchor: f64) -> String {
    let shown = anchor.to_string();
    if shown.contains(['.', 'e', 'E']) {
        shown
    } else {
        format!("{shown}.0")
    }
}

#[cfg(test)]
#[path = "text_page_tests.rs"]
mod tests;
