//! CoreText and DirectWrite choose the font of an emoji cluster for the whole cluster, as Ghostty's
//! `src/font/shaper/run.zig` does: the base character has a text form in other system fonts, and the cluster still comes
//! from the color font. So does a bare emoji that the primary font does not have. The Linux form is
//! `src/terminal/font/tests/emoji.rs`. It runs without a harness because GPUI's macOS platform wants the main thread.

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {}

#[cfg(any(target_os = "macos", windows))]
fn main() -> gpui_kit::Result<()> {
    use gpui_kit::{FontRun, font, px};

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
    Ok(())
}
