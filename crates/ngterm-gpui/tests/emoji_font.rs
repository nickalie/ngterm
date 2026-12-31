//! CoreText and DirectWrite choose the font of an emoji cluster for the whole cluster, as Ghostty's
//! `src/font/shaper/run.zig` does: the base character has a text form in other system fonts, and the cluster still comes
//! from the color font. So does a bare emoji that the primary font does not have. The Linux form is
//! `src/terminal/font/tests/emoji.rs`. A first `font-family` without letters leaves the text and the cell to the next one
//! (`src/terminal/font/tests/letterless.rs` for Linux). It runs without a harness because GPUI's macOS platform wants the
//! main thread.

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {}

#[cfg(any(target_os = "macos", windows))]
fn main() -> gpui_kit::Result<()> {
    use std::sync::Arc;

    use gpui_kit::{FontRun, TextSystem, font, px};
    use ngterm_core::ghostty_config;
    use ngterm_gpui::terminal::{DEFAULT_FAMILY, Fonts, SYMBOLS_FAMILY, cell_metrics, register_embedded_fonts};

    let family = if cfg!(windows) { "Consolas" } else { "Menlo" };
    let text_system = gpui_kit::platform::current_platform(false).text_system();
    let font_id = text_system.font_id(&font(family))?;
    for cluster in [
        "\u{1F590}\u{1F3FB}",
        "\u{270C}\u{1F3FB}",
        "\u{2764}\u{FE0F}",
        "\u{1F600}",
    ] {
        let run = FontRun {
            len: cluster.len(),
            font_id,
        };
        let line = text_system.layout_line(cluster, px(16.0), &[run]);
        let base = line
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .find(|glyph| glyph.index == 0);
        assert!(
            base.is_some_and(|glyph| glyph.is_emoji),
            "{}: {:?}",
            cluster.escape_unicode(),
            line.runs
        );
    }

    let text = TextSystem::new(Arc::clone(&text_system));
    register_embedded_fonts(&text);
    let fonts = |family: &[&str]| {
        let config = ghostty_config::Font {
            family: family.iter().map(|&name| name.to_owned()).collect(),
            ..Default::default()
        };
        Fonts::of(&config, &text)
    };
    let cell = |fonts: &Fonts| cell_metrics(&text, text.resolve_font(&fonts.regular), 12.0, 1.0);
    let without_letters: &[&str] = if cfg!(windows) {
        &[SYMBOLS_FAMILY]
    } else {
        &[SYMBOLS_FAMILY, "Apple Color Emoji"]
    };
    for &first in without_letters {
        for (families, primary) in [(&[first][..], DEFAULT_FAMILY), (&[first, family], family)] {
            let usual = cell(&fonts(&[primary]));
            let fonts = fonts(families);
            for font in [&fonts.regular, &fonts.bold, &fonts.italic, &fonts.bold_italic] {
                assert_eq!(font.family.as_ref(), primary, "{families:?}");
                let font_id = text.resolve_font(font);
                let line = text_system.layout_line("m", px(16.0), &[FontRun { len: 1, font_id }]);
                let glyph = line.runs.first().and_then(|run| run.glyphs.first());
                let expected = text_system.glyph_for_char(font_id, 'm');
                assert!(expected.is_some_and(|glyph| glyph.0 != 0), "{font:?} has letters");
                assert_eq!(glyph.map(|glyph| glyph.id), expected, "{font:?}");
            }
            assert_eq!(cell(&fonts), usual, "{families:?}");
        }
    }
    Ok(())
}
