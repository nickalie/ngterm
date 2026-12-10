//! The `open` rules of `keymap.conf` (upstream's `FileOpener.swift`): which files a rule takes, by extension or exact
//! basename, and the command a plain click on a detected link to one of them runs in place of the built-in page.

use std::collections::HashMap;
use std::path::Path;

use super::command::CustomCommand;
use super::parsed::Keymap;

/// The files an `open` rule takes: `*.ext` matches an extension in any case, any other name matches a basename
/// exactly (upstream's `OpenerSelector`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OpenerSelector {
    /// Lowercased, without the dot.
    Extension(String),
    Basename(String),
}

const GLOB_CHARACTERS: [char; 4] = ['*', '?', '[', ']'];

impl OpenerSelector {
    /// One selector; `None` for a glob other than `*.ext` or a name holding this OS's path separator.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        if let Some(ext) = token.strip_prefix("*.") {
            let bad = |c: char| GLOB_CHARACTERS.contains(&c) || std::path::is_separator(c) || c == '.';
            return (!ext.is_empty() && !ext.contains(bad)).then(|| Self::Extension(ext.to_lowercase()));
        }
        let bad = |c: char| GLOB_CHARACTERS.contains(&c) || std::path::is_separator(c);
        (!token.is_empty() && token != "." && token != ".." && !token.contains(bad))
            .then(|| Self::Basename(token.to_owned()))
    }

    /// Whether the selector takes a file named `name` (a basename).
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        match self {
            Self::Basename(basename) => basename == name,
            Self::Extension(ext) => {
                Path::new(name)
                    .extension()
                    .map(|found| found.to_string_lossy().to_lowercase())
                    == Some(ext.clone())
            }
        }
    }

    /// The canonical spelling, an extension lowercased (`*.MD` reads `*.md`).
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Extension(ext) => format!("*.{ext}"),
            Self::Basename(name) => name.clone(),
        }
    }
}

/// One `open` line: the selectors it still owns, its command and its line. The command's name is the selector list
/// as written, which a failure notice and `opener.run` name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOpener {
    pub selectors: Vec<OpenerSelector>,
    pub command: CustomCommand,
    pub line: usize,
}

impl Keymap {
    /// The `open` rules in file order, each selector owned by exactly one.
    #[must_use]
    pub fn openers(&self) -> &[FileOpener] {
        &self.openers
    }

    /// The rule for a file named `name` (a basename): a basename selector before an extension one; `None` when no
    /// rule takes it.
    #[must_use]
    pub fn opener_for_file(&self, name: &str) -> Option<&FileOpener> {
        opener_for_file(&self.openers, name)
    }
}

/// The rule of `openers` for a file named `name` (a basename): a basename selector before an extension one; `None`
/// when no rule takes it.
#[must_use]
pub fn opener_for_file<'a>(openers: &'a [FileOpener], name: &str) -> Option<&'a FileOpener> {
    let basename = OpenerSelector::Basename(name.to_owned());
    if let Some(exact) = openers.iter().find(|opener| opener.selectors.contains(&basename)) {
        return Some(exact);
    }
    let ext = Path::new(name).extension()?.to_string_lossy().to_lowercase();
    let selector = OpenerSelector::Extension(ext);
    openers.iter().find(|opener| opener.selectors.contains(&selector))
}

/// The selectors of an `open` line's first word, or the diagnostic that skips the line.
pub(super) fn parse_selectors(list: &str) -> Result<Vec<OpenerSelector>, String> {
    let mut selectors: Vec<OpenerSelector> = Vec::new();
    for token in list.split(',') {
        if token.is_empty() {
            return Err(format!("open '{list}' has an empty selector; line skipped"));
        }
        let selector = OpenerSelector::parse(token)
            .ok_or_else(|| format!("open selector '{token}' is neither *.ext nor a file name; line skipped"))?;
        if !selectors.contains(&selector) {
            selectors.push(selector);
        }
    }
    Ok(selectors)
}

/// Whether shell text names an `{AGT_` token a reader would expect expanded; a shell's own `${AGT_X}` is kept.
pub(super) fn names_agt_token(shell: &str) -> bool {
    shell
        .match_indices("{AGT_")
        .any(|(index, _)| index == 0 || shell.as_bytes()[index - 1] != b'$')
}

/// Applies last-wins per selector: a selector a later line repeats leaves the earlier line, which is diagnosed, and
/// a line left with none is dropped.
pub(super) fn resolve_openers(
    parsed: Vec<FileOpener>,
    diagnostics: &mut Vec<super::KeymapDiagnostic>,
) -> Vec<FileOpener> {
    let mut owner: HashMap<OpenerSelector, usize> = HashMap::new();
    for opener in &parsed {
        for selector in &opener.selectors {
            owner.insert(selector.clone(), opener.line);
        }
    }
    parsed
        .into_iter()
        .filter_map(|mut opener| {
            opener.selectors.retain(|selector| match owner.get(selector) {
                Some(&later) if later != opener.line => {
                    let message = format!(
                        "open selector '{}' is taken by line {later}; selector dropped",
                        selector.text()
                    );
                    diagnostics.push(super::KeymapDiagnostic::new(opener.line, message));
                    false
                }
                _ => true,
            });
            (!opener.selectors.is_empty()).then_some(opener)
        })
        .collect()
}
