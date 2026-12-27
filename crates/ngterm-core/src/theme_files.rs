//! The files of a themes directory by the names of their themes.
//!
//! A release package holds only portable file names (`scripts/lib/native.sh`, `name_themes_portably`): the `tar.exe`
//! with which an installed ngterm unpacks its update on Windows fails on a name outside the machine's code page. The
//! file of a bundled theme with such a name thus has another name, and [`NAMES_FILE`] beside it gives the theme's. In a
//! directory without that file (the user's, Ghostty's own) a theme has the name of its file.

use std::path::Path;

use unicode_normalization::UnicodeNormalization;

/// The index in the bundled themes' directory: a line `FILE<tab>THEME` for each theme whose file has another name.
pub const NAMES_FILE: &str = ".ngterm-theme-names";

/// Which files of one themes directory have another name than their theme.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeFiles {
    /// The file name and the theme name of each.
    renamed: Vec<(String, String)>,
}

impl ThemeFiles {
    /// The index of `directory`; empty when it has none.
    #[must_use]
    pub fn of(directory: &Path) -> Self {
        let text = std::fs::read_to_string(directory.join(NAMES_FILE)).unwrap_or_default();
        Self {
            renamed: text
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .map(|(file, theme)| (file.to_owned(), theme.to_owned()))
                .collect(),
        }
    }

    /// The theme in `file`.
    #[must_use]
    pub fn theme<'a>(&'a self, file: &'a str) -> &'a str {
        self.renamed
            .iter()
            .find(|(renamed, _)| renamed == file)
            .map_or(file, |(_, theme)| theme)
    }

    /// The file of `theme`, there or not; `None` for the other name of a file, which is no theme's name.
    #[must_use]
    pub fn file<'a>(&'a self, theme: &'a str) -> Option<&'a str> {
        if let Some((file, _)) = self.renamed.iter().find(|(_, name)| same_name(name, theme)) {
            return Some(file);
        }
        let is_other_name = self.renamed.iter().any(|(file, _)| same_name(file, theme));
        (!is_other_name).then_some(theme)
    }
}

/// Whether two names are one file's to this OS, which finds the files without an index.
fn same_name(a: &str, b: &str) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        same_folded(a, b)
    } else {
        a == b
    }
}

/// Equal without regard to case and to how an accent is composed.
fn same_folded(a: &str, b: &str) -> bool {
    unicase::eq(
        a.nfd().collect::<String>().as_str(),
        b.nfd().collect::<String>().as_str(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indexed() -> std::io::Result<(tempfile::TempDir, ThemeFiles)> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join(NAMES_FILE),
            "Monet ___ Nymph__as\tMonet — Nymphéas\nPaper Crane_ Midnight Ink\tPaper Crane: Midnight Ink\n",
        )?;
        let files = ThemeFiles::of(dir.path());
        Ok((dir, files))
    }

    #[test]
    fn the_index_leads_from_a_theme_to_its_file_and_back() -> std::io::Result<()> {
        let (_dir, files) = indexed()?;
        for (file, theme) in [
            ("Monet ___ Nymph__as", "Monet — Nymphéas"),
            ("Paper Crane_ Midnight Ink", "Paper Crane: Midnight Ink"),
            ("Nord", "Nord"),
        ] {
            assert_eq!(files.theme(file), theme);
            assert_eq!(files.file(theme), Some(file));
        }
        Ok(())
    }

    #[test]
    fn the_other_name_of_a_file_is_no_theme() -> std::io::Result<()> {
        let (_dir, files) = indexed()?;
        assert_eq!(files.file("Monet ___ Nymph__as"), None);
        Ok(())
    }

    #[test]
    fn without_an_index_a_theme_has_the_name_of_its_file() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let files = ThemeFiles::of(dir.path());
        assert_eq!(files.theme("Monet — Nymphéas"), "Monet — Nymphéas");
        assert_eq!(files.file("Monet — Nymphéas"), Some("Monet — Nymphéas"));
        Ok(())
    }

    #[test]
    fn a_name_in_another_case_or_composition_is_the_same_only_where_the_files_are() -> std::io::Result<()> {
        let (_dir, files) = indexed()?;
        let decomposed = "monet — nymphe\u{301}as";
        assert!(same_folded("Monet — Nymphéas", decomposed));
        assert!(!same_folded("Monet — Nymphéas", "Monet — Nympheas"));
        let insensitive = cfg!(any(target_os = "macos", windows));
        assert_eq!(files.file(decomposed) == Some("Monet ___ Nymph__as"), insensitive);
        Ok(())
    }
}
