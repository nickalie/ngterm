//! The font of a cluster that asks for an emoji or a text presentation, as Ghostty's `src/font/shaper/run.zig` chooses it
//! (its tests `shape emoji modifier implies emoji presentation` and `shape emoji modifier without a color font`), in
//! GPUI's Linux text system (GPUI patch 0003). `tests/fonts/make.py` writes the fonts.

use std::sync::Arc;

use gpui_kit::{Font, FontFallbacks, FontFeatures, FontId, LineLayout, TestAppContext, TextRun, font, px};

use super::super::DEFAULT_FAMILY;
use super::embedded_only;

const TEXT: &[u8] = include_bytes!("../../../../tests/fonts/text.ttf");
const COLOR: &[u8] = include_bytes!("../../../../tests/fonts/color.ttf");
/// The color font in the format that GPUI does not draw (`COLR` version 1).
const COLOR_V1: &[u8] = include_bytes!("../../../../tests/fonts/color-v1.ttf");
/// The text font under a name cosmic-text does not fall back to by itself.
const OTHER_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/other-text.ttf");
/// A condensed face of the same family.
const CONDENSED_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/condensed-text.ttf");
const OTHER_TEXT_FAMILY: &str = "Emoji Test Text";
const TEXT_FAMILY: &str = "Noto Sans Symbols2";

/// The raised hand and the victory hand with a light skin tone (Ghostty's cases), the heart with the emoji variation
/// selector.
const EMOJI: [&str; 3] = ["\u{1F590}\u{1F3FB}", "\u{270C}\u{1F3FB}", "\u{2764}\u{FE0F}"];

/// One glyph as the text system shaped it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    byte: usize,
    font: FontId,
    glyph: u32,
    color: bool,
}

fn app(faces: &[&'static [u8]]) -> TestAppContext {
    let cx = embedded_only();
    cx.text_system()
        .add_fonts(faces.iter().map(|face| (*face).into()).collect())
        .expect("the fonts load");
    cx
}

fn layout(cx: &mut TestAppContext, font: &Font, text: &str) -> Arc<LineLayout> {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: gpui_kit::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let cx = cx.add_empty_window();
    cx.update(|window, _| window.text_system().layout_line(text, px(16.0), &[run], None))
}

fn shape(cx: &mut TestAppContext, font: &Font, text: &str) -> Vec<Drawn> {
    layout(cx, font, text)
        .runs
        .iter()
        .flat_map(|run| {
            run.glyphs.iter().map(|glyph| Drawn {
                byte: glyph.index,
                font: run.font_id,
                glyph: glyph.id.0,
                color: glyph.is_emoji,
            })
        })
        .collect()
}

/// The default family with `fallback` as a second `font-family`.
fn with_fallback(fallback: &str) -> Font {
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(vec![fallback.to_owned()])),
        ..font(DEFAULT_FAMILY)
    }
}

/// Where the text font with the base character stands before the color font.
fn text_font_first() -> [(&'static str, Font); 3] {
    [
        ("a list of fallback fonts", with_fallback(TEXT_FAMILY)),
        ("no list", font(DEFAULT_FAMILY)),
        ("the primary font", font(TEXT_FAMILY)),
    ]
}

fn drawn_in_color(drawn: &[Drawn]) -> bool {
    !drawn.is_empty() && drawn.iter().all(|glyph| glyph.color && glyph.glyph != 0)
}

fn drawn_as_text(drawn: &[Drawn]) -> bool {
    !drawn.is_empty() && drawn.iter().all(|glyph| !glyph.color && glyph.glyph != 0)
}

#[test]
fn a_cluster_that_asks_for_an_emoji_takes_the_color_font() {
    let mut cx = app(&[TEXT, COLOR]);
    for (case, font) in text_font_first() {
        for font in [font.clone(), font.clone().bold(), font.italic()] {
            for cluster in EMOJI {
                let drawn = shape(&mut cx, &font, cluster);
                assert!(
                    drawn_in_color(&drawn),
                    "{case}, {}: {drawn:?}",
                    cluster.escape_unicode()
                );
            }
        }
    }
    let keycap = shape(&mut cx, &font(DEFAULT_FAMILY), "1\u{FE0F}\u{20E3}");
    assert!(drawn_in_color(&keycap), "{keycap:?}");
}

#[test]
fn with_no_color_font_the_text_font_draws_the_cluster() {
    let mut cx = app(&[TEXT]);
    for (case, font) in text_font_first() {
        for cluster in EMOJI {
            let drawn = shape(&mut cx, &font, cluster);
            assert!(drawn_as_text(&drawn), "{case}, {}: {drawn:?}", cluster.escape_unicode());
        }
    }
}

#[test]
fn a_color_font_that_gpui_cannot_draw_leaves_the_cluster_to_the_text_font() {
    let mut cx = app(&[COLOR_V1, TEXT]);
    for (case, font) in text_font_first() {
        for cluster in EMOJI {
            let drawn = shape(&mut cx, &font, cluster);
            assert!(drawn_as_text(&drawn), "{case}, {}: {drawn:?}", cluster.escape_unicode());
        }
    }
}

#[test]
fn a_color_font_without_the_whole_cluster_leaves_it_to_the_configured_font() {
    let mut cx = app(&[TEXT, OTHER_TEXT, COLOR]);
    let font = with_fallback(OTHER_TEXT_FAMILY);
    // the color font has no check mark
    let bare = shape(&mut cx, &font, "\u{2714}");
    let drawn = shape(&mut cx, &font, "\u{2714}\u{FE0F}");
    assert!(drawn_as_text(&drawn), "{drawn:?}");
    assert!(
        drawn.iter().all(|glyph| glyph.font == bare[0].font),
        "{drawn:?}, alone {bare:?}"
    );
}

#[test]
fn a_cluster_that_asks_for_text_takes_the_text_font() {
    // the search in the system's fonts finds the other text font first
    let mut cx = app(&[COLOR, TEXT, OTHER_TEXT]);
    for font in [with_fallback(OTHER_TEXT_FAMILY), font(OTHER_TEXT_FAMILY)] {
        let bare = shape(&mut cx, &font, "\u{2764}");
        let drawn = shape(&mut cx, &font, "\u{2764}\u{FE0E}");
        assert!(drawn_as_text(&drawn), "{drawn:?}");
        assert_eq!(drawn[0].font, bare[0].font, "the configured font");
    }
    let mut cx = app(&[COLOR, OTHER_TEXT]);
    let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), "\u{2764}\u{FE0E}");
    assert!(drawn_as_text(&drawn), "a text font of another name: {drawn:?}");
    let mut cx = app(&[COLOR]);
    let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), "\u{2764}\u{FE0E}");
    assert!(drawn_in_color(&drawn), "no text font: {drawn:?}");
}

#[test]
fn a_text_font_of_the_system_keeps_the_width_and_the_features_of_the_run() {
    let mut cx = app(&[CONDENSED_TEXT, OTHER_TEXT]);
    let plain = font(DEFAULT_FAMILY);
    let width = layout(&mut cx, &plain, "\u{2764}\u{FE0E}").width;
    assert_eq!(width, px(16.0), "the face of normal width");

    let featured = Font {
        features: FontFeatures(Arc::new(vec![("ss01".into(), 1)])),
        ..plain.clone()
    };
    let normal = shape(&mut cx, &plain, "\u{2764}\u{FE0E}");
    let alternate = shape(&mut cx, &featured, "\u{2764}\u{FE0E}");
    assert_eq!(alternate[0].font, normal[0].font);
    assert_ne!(alternate[0].glyph, normal[0].glyph, "ss01 has another heart");
}

#[test]
fn only_the_cluster_changes_its_font() {
    let mut cx = app(&[TEXT, COLOR]);
    for (case, font) in text_font_first() {
        // a bare base, and a base before a character that asks for nothing
        for text in ["\u{2764}", "\u{270C}", "\u{2764}\u{20E3}"] {
            let drawn = shape(&mut cx, &font, text);
            assert!(drawn_as_text(&drawn), "{case}, {}: {drawn:?}", text.escape_unicode());
        }
        let alone = shape(&mut cx, &font, "\u{2764}\u{270C}m");
        let around = shape(&mut cx, &font, "\u{2764}\u{270C}\u{1F3FB}\u{270C}m");
        let emoji = 3..10;
        let text: Vec<(FontId, u32)> = around
            .iter()
            .filter(|glyph| !emoji.contains(&glyph.byte))
            .map(|glyph| (glyph.font, glyph.glyph))
            .collect();
        let expected: Vec<(FontId, u32)> = alone.iter().map(|glyph| (glyph.font, glyph.glyph)).collect();
        assert_eq!(text, expected, "{case}");
        assert!(
            around.iter().all(|glyph| glyph.color == emoji.contains(&glyph.byte)),
            "{case}: {around:?}"
        );
    }
}

#[test]
fn a_color_font_that_comes_later_draws_the_next_cluster() {
    let mut cx = app(&[TEXT]);
    let font = font(DEFAULT_FAMILY);
    assert!(drawn_as_text(&shape(&mut cx, &font, EMOJI[2])));
    cx.text_system().add_fonts(vec![COLOR.into()]).expect("the font loads");
    // another line, since GPUI keeps the layout of the first one
    let drawn = shape(&mut cx, &font, &format!("{} ", EMOJI[2]));
    assert!(drawn.iter().any(|glyph| glyph.color), "{drawn:?}");
}
