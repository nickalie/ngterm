//! The terminal's fonts from `font-family*` and `font-feature`, as GPUI fonts for the four text styles.
//!
//! Ghostty's embedded fonts are embedded here too (plan > Task 15; `scripts/fetch-fonts.sh` fetches the package deps
//! of the Ghostty at `LIBGHOSTTY_VT_REV`, the build script points `include_bytes!` at them) and registered with the
//! app's text system at start ([`register_embedded`]): `JetBrains Mono`, the grid's font when `font-family` is unset or
//! none of its families is installed or has letters, and `Symbols Nerd Font Mono`, every family's symbol fallback (Nerd
//! Font icons, the lock cursor). The first configured family that has letters in the face of a style draws the text of
//! that style, and the one of the regular style gives the cell. Thus a family with letters in its bold file alone draws
//! the bold text alone, as in Ghostty, which has a list of faces for each style (`src/font/SharedGridSet.zig`). GPUI on
//! macOS loads no face without the letter `m`, and such a family draws each style there. The other families are
//! fallbacks in their order; GPUI's text system falls back further on its own. On Linux, an installed
//! family before the one of the text comes first for a character that its face nearest to the text style has, but not
//! for ASCII, and not if it is a color font that GPUI cannot paint. On macOS and Windows, the font of the text comes
//! first for each character that it has.
//! Ghostty measures the cell from the first family in each case (`updateMetrics` in `src/font/Collection.zig`).
//!
//! Ghostty embeds the variable `JetBrains Mono` faces and sets the bold weight as a variation; GPUI loads every face at
//! its default instance (`get_font(id, Weight::NORMAL)`), so this build embeds the same release's static Regular,
//! Bold, Italic and Bold Italic faces instead (the same design at the same weights). It embeds the one-cell `Mono`
//! variant of the symbols font, where Ghostty scales the wide one into the cell with its Nerd Font constraints, which
//! GPUI has not. A configured family is looked up among the installed ones, as Ghostty's discovery does, so the
//! embedded `JetBrains Mono` is registered only where none is installed: a configured `font-family = JetBrains Mono`
//! keeps the system's.

use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::{Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, Styled, TextSystem, font};
use ngterm_core::ghostty_config;

#[cfg(test)]
mod tests;

/// Ghostty's default face, embedded.
pub const DEFAULT_FAMILY: &str = "JetBrains Mono";

/// Ghostty's symbol fallback, embedded; every family falls back to it.
pub const SYMBOLS_FAMILY: &str = "Symbols Nerd Font Mono";

/// A font with this character has letters: GPUI's text systems for Linux and macOS take no face without it as the font of
/// a text.
const LETTER: char = 'm';

/// The families tried, in order, when no configured family is installed and has letters.
pub const DEFAULT_FAMILIES: &[&str] = &[DEFAULT_FAMILY];

macro_rules! embedded_font {
    ($file:literal) => {
        include_bytes!(concat!(env!("NGTERM_GPUI_FONTS"), "/", $file)).as_slice()
    };
}

/// `JetBrains Mono` 2.304's static faces: regular, bold, italic, bold italic.
const JETBRAINS_MONO: [&[u8]; 4] = [
    embedded_font!("JetBrainsMono-Regular.ttf"),
    embedded_font!("JetBrainsMono-Bold.ttf"),
    embedded_font!("JetBrainsMono-Italic.ttf"),
    embedded_font!("JetBrainsMono-BoldItalic.ttf"),
];

/// Symbols Nerd Font Mono 3.4.0.
const SYMBOLS: &[u8] = embedded_font!("SymbolsNerdFontMono-Regular.ttf");

/// The embedded faces to register when `installed` lists the families the system has: the symbols font always,
/// `JetBrains Mono` unless the system has its own.
#[must_use]
pub fn embedded_faces(installed: &[String]) -> Vec<&'static [u8]> {
    let mut faces = vec![SYMBOLS];
    if !installed.iter().any(|family| family == DEFAULT_FAMILY) {
        faces.extend(JETBRAINS_MONO);
    }
    faces
}

/// Registers the embedded fonts with the app's text system; call once, before the first terminal resolves its fonts.
pub fn register_embedded(text: &TextSystem) {
    let faces = embedded_faces(&text.all_font_names());
    let count = faces.len();
    match text.add_fonts(faces.into_iter().map(Cow::Borrowed).collect()) {
        Ok(()) => tracing::debug!(target: "ngterm::surface", count, "registered the embedded terminal fonts"),
        Err(error) => tracing::warn!(%error, "the embedded terminal fonts are not registered"),
    }
}

/// The fonts of the four text styles.
#[derive(Debug, Clone, PartialEq)]
pub struct Fonts {
    pub regular: Font,
    pub bold: Font,
    pub italic: Font,
    pub bold_italic: Font,
}

impl Fonts {
    /// The fonts for `config` among the ones of `text`.
    #[must_use]
    pub fn of(config: &ghostty_config::Font, text: &TextSystem) -> Self {
        let names = text.all_font_names();
        Self::resolve(
            config,
            &|family| names.binary_search_by(|name| name.as_str().cmp(family)).is_ok(),
            &|font| text.font_has_char(font, LETTER),
        )
    }

    /// The fonts for `config`, `installed` telling which families exist and `has_letters` which of them can draw text in
    /// the weight and the style of the font.
    #[must_use]
    pub fn resolve(
        config: &ghostty_config::Font,
        installed: &dyn Fn(&str) -> bool,
        has_letters: &dyn Fn(&Font) -> bool,
    ) -> Self {
        let features = features(&config.feature);
        let styled = |families: &[String], weight: FontWeight, style: FontStyle| {
            let (families, regular) = if families.iter().any(|family| installed(family)) {
                (families, config.family.as_slice())
            } else {
                // an unset or missing style family is the regular family in that style, as in Ghostty
                (config.family.as_slice(), [].as_slice())
            };
            let font_of = |family: &str| Font {
                features: features.clone(),
                weight,
                style,
                ..font(family.to_owned())
            };
            let family = text_family(families, regular, installed, &|family| has_letters(&font_of(family)));
            Font {
                fallbacks: Some(fallbacks(family, families, regular, installed)),
                ..font_of(family)
            }
        };
        Self {
            regular: styled(&[], FontWeight::NORMAL, FontStyle::Normal),
            bold: styled(&config.family_bold, FontWeight::BOLD, FontStyle::Normal),
            italic: styled(&config.family_italic, FontWeight::NORMAL, FontStyle::Italic),
            bold_italic: styled(&config.family_bold_italic, FontWeight::BOLD, FontStyle::Italic),
        }
    }

    /// The font of a text style.
    #[must_use]
    pub fn style(&self, bold: bool, italic: bool) -> &Font {
        match (bold, italic) {
            (false, false) => &self.regular,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (true, true) => &self.bold_italic,
        }
    }
}

/// The mark of a `family` that the user configured, for a text that is not in a terminal: the family keeps its own glyph of
/// an emoji, as in the terminal. The color font draws an emoji in a font without the mark (GPUI patch 0003 of
/// gpui-pre-wgpu).
#[must_use]
pub fn configured(family: &str) -> FontFallbacks {
    FontFallbacks::default().with_configured_families(vec![family.to_owned()])
}

/// Draws the text of `element` in a `family` that the user configured.
#[must_use]
pub fn in_configured_family<E: Styled>(mut element: E, family: String) -> E {
    let style = element.text_style();
    style.font_fallbacks = Some(configured(&family));
    style.font_family = Some(family.into());
    element
}

/// The families of a style in their order: its own ones, [`DEFAULT_FAMILIES`], then the `regular` ones if the style has
/// its own, as Ghostty's `CodepointResolver.getIndex` tries the regular style last.
fn candidates<'a>(families: &'a [String], regular: &'a [String]) -> impl Iterator<Item = &'a str> {
    families
        .iter()
        .map(String::as_str)
        .chain(DEFAULT_FAMILIES.iter().copied())
        .chain(regular.iter().map(String::as_str))
}

/// The first candidate that is installed and has letters.
fn text_family<'a>(
    families: &'a [String],
    regular: &'a [String],
    installed: &dyn Fn(&str) -> bool,
    has_letters: &dyn Fn(&str) -> bool,
) -> &'a str {
    let installed = || candidates(families, regular).filter(|family| installed(family));
    installed()
        .find(|family| has_letters(family))
        .or_else(|| installed().next())
        .or_else(|| candidates(families, regular).next())
        .unwrap_or(DEFAULT_FAMILY)
}

/// Every other installed candidate and then the symbols font.
fn fallbacks(family: &str, families: &[String], regular: &[String], installed: &dyn Fn(&str) -> bool) -> FontFallbacks {
    let mut fallbacks: Vec<String> = Vec::new();
    let mut before_primary = None;
    for candidate in candidates(families, regular).chain([SYMBOLS_FAMILY]) {
        if candidate == family {
            before_primary.get_or_insert(fallbacks.len());
        } else if installed(candidate) && !fallbacks.iter().any(|known| known == candidate) {
            fallbacks.push(candidate.to_owned());
        }
    }
    let before_primary = before_primary.unwrap_or_default();
    tracing::debug!(target: "ngterm::surface", %family, ?fallbacks, before_primary, "terminal font");
    let configured = families.iter().chain(regular).cloned().collect();
    FontFallbacks::from_fonts(fallbacks)
        .with_configured_families(configured)
        .with_before_primary(before_primary)
}

/// `font-feature` lines as OpenType features: `-calt` off, `calt`/`+calt` on, `calt=N` or `calt N` a value, `on` and
/// `off` as words (Ghostty's feature syntax, as `HarfBuzz` parses it); anything else is skipped.
#[must_use]
pub fn features(lines: &[String]) -> FontFeatures {
    let parsed = lines
        .iter()
        .flat_map(|line| line.split(','))
        .filter_map(|feature| parse_feature(feature.trim()))
        .collect();
    FontFeatures(Arc::new(parsed))
}

fn parse_feature(feature: &str) -> Option<(String, u32)> {
    let (tag, value) = if let Some(tag) = feature.strip_prefix('-') {
        (tag, Some(0))
    } else if let Some(tag) = feature.strip_prefix('+') {
        (tag, Some(1))
    } else {
        (feature, None)
    };
    let (tag, value) = match value {
        Some(value) => (tag, value),
        None => match tag.split_once(['=', ' ']) {
            Some((tag, value)) => (tag.trim(), feature_value(value.trim())?),
            None => (tag, 1),
        },
    };
    (tag.len() == 4 && tag.chars().all(|ch| ch.is_ascii_graphic())).then(|| (tag.to_owned(), value))
}

fn feature_value(value: &str) -> Option<u32> {
    match value {
        "on" | "true" => Some(1),
        "off" | "false" => Some(0),
        number => number.parse().ok(),
    }
}
