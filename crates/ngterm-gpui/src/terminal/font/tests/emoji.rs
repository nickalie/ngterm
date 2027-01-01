//! The font of a cluster that asks for an emoji or a text presentation, as Ghostty's `src/font/shaper/run.zig` chooses it
//! (its tests `shape emoji modifier implies emoji presentation` and `shape emoji modifier without a color font`), and of
//! one that is an emoji by default (`src/font/CodepointResolver.zig`), in GPUI's Linux text system (GPUI patch 0003).
//! `tests/fonts/make.py` writes the fonts.

use std::sync::Arc;

use gpui_kit::{
    Font, FontFallbacks, FontFeatures, FontId, GlyphId, LineLayout, PlatformTextSystem, RenderGlyphParams,
    TestAppContext, TextRun, font, point, px,
};
use gpui_wgpu::CosmicTextSystem;

use super::super::super::element::{PlacedGlyph, shape_row, tests::run_of};
use super::super::super::row_cache::RowLayout;
use super::super::{DEFAULT_FAMILY, Fonts, SYMBOLS_FAMILY};
#[cfg(target_os = "linux")]
use super::super::{JETBRAINS_MONO, SYMBOLS};
use super::{app_with, embedded_only};

pub(super) const TEXT: &[u8] = include_bytes!("../../../../tests/fonts/text.ttf");
pub(super) const COLOR: &[u8] = include_bytes!("../../../../tests/fonts/color.ttf");
/// The color font with bitmaps (`CBDT`) and no `COLR` table.
const COLOR_BITMAP: &[u8] = include_bytes!("../../../../tests/fonts/color-bitmap.ttf");
/// The color font with one glyph for each of some sequences, and with regional indicators and a waving hand.
const COLOR_JOINED: &[u8] = include_bytes!("../../../../tests/fonts/color-joined.ttf");
/// The color font in the format that GPUI does not draw (`COLR` version 1).
pub(super) const COLOR_V1: &[u8] = include_bytes!("../../../../tests/fonts/color-v1.ttf");
/// The text font under a name cosmic-text does not fall back to by itself.
pub(super) const OTHER_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/other-text.ttf");
/// A text font with no skin tone, under a name cosmic-text falls back to before the color font.
pub(super) const TONELESS_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/toneless-text.ttf");
/// A condensed face of the family of `OTHER_TEXT`.
const CONDENSED_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/condensed-text.ttf");
/// The bold face of the family of `OTHER_TEXT`, with no emoji character.
const BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/bold-text.ttf");
/// A face with the family, weight, style and width of `OTHER_TEXT`, and no emoji character.
const PLAIN_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/plain-text.ttf");
/// A color font that is not Noto Color Emoji.
pub(super) const OTHER_COLOR: &[u8] = include_bytes!("../../../../tests/fonts/other-color.ttf");
/// A text font of emoji characters with no Latin letter.
#[cfg(target_os = "linux")]
pub(super) const EMOJI_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/emoji-text.ttf");
pub(super) const OTHER_TEXT_FAMILY: &str = "Emoji Test Text";
const TEXT_FAMILY: &str = "Noto Sans Symbols2";
pub(super) const TONELESS_TEXT_FAMILY: &str = "DejaVu Sans";

/// The raised hand and the victory hand with a light skin tone (Ghostty's cases), the heart with the emoji variation
/// selector.
const EMOJI: [&str; 3] = ["\u{1F590}\u{1F3FB}", "\u{270C}\u{1F3FB}", "\u{2764}\u{FE0F}"];

/// One glyph as the text system shaped it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Drawn {
    pub(super) byte: usize,
    pub(super) font: FontId,
    pub(super) glyph: u32,
    color: bool,
}

fn app(faces: &[&'static [u8]]) -> TestAppContext {
    let cx = embedded_only();
    cx.text_system()
        .add_fonts(faces.iter().map(|face| (*face).into()).collect())
        .expect("the fonts load");
    cx
}

/// One line with each text in its own font.
pub(super) fn layout_parts(cx: &mut TestAppContext, parts: &[(&Font, &str)]) -> Arc<LineLayout> {
    let text: String = parts.iter().map(|(_, text)| *text).collect();
    let runs: Vec<_> = parts
        .iter()
        .map(|(font, text)| TextRun {
            len: text.len(),
            font: (*font).clone(),
            color: gpui_kit::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        })
        .collect();
    let cx = cx.add_empty_window();
    cx.update(|window, _| window.text_system().layout_line(&text, px(16.0), &runs, None))
}

pub(super) fn layout(cx: &mut TestAppContext, font: &Font, text: &str) -> Arc<LineLayout> {
    layout_parts(cx, &[(font, text)])
}

pub(super) fn shape(cx: &mut TestAppContext, font: &Font, text: &str) -> Vec<Drawn> {
    shape_parts(cx, &[(font, text)])
}

pub(super) fn shape_parts(cx: &mut TestAppContext, parts: &[(&Font, &str)]) -> Vec<Drawn> {
    layout_parts(cx, parts)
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

/// The glyphs of a row. The cells have the texts of `cells`, two columns each.
fn place_cells(cx: &mut TestAppContext, font: &Font, cells: &[&str]) -> Vec<PlacedGlyph> {
    let row = RowLayout {
        runs: vec![run_of(cells)],
        ..RowLayout::default()
    };
    let fonts = Fonts {
        regular: font.clone(),
        bold: font.clone(),
        italic: font.clone(),
        bold_italic: font.clone(),
    };
    let cx = cx.add_empty_window();
    cx.update(|window, _| shape_row(&row, &fonts, px(16.0), window.text_system()))
        .glyphs
}

/// What each cell of a row draws.
fn shape_cells(cx: &mut TestAppContext, font: &Font, cells: &[&str]) -> Vec<Vec<(FontId, u32, bool)>> {
    let mut drawn = vec![Vec::new(); cells.len()];
    for glyph in place_cells(cx, font, cells) {
        drawn[usize::from(glyph.col / 2)].push((glyph.font_id, glyph.glyph_id.0, glyph.emoji));
    }
    drawn
}

pub(super) fn paint(system: &CosmicTextSystem, drawn: Drawn) -> Vec<u8> {
    let params = RenderGlyphParams {
        font_id: drawn.font,
        glyph_id: GlyphId(drawn.glyph),
        font_size: px(16.0),
        subpixel_variant: point(0, 0),
        scale_factor: 1.0,
        is_emoji: drawn.color,
        subpixel_rendering: false,
        dilation: 0,
    };
    let bounds = system.glyph_raster_bounds(&params).expect("the glyph has bounds");
    system.rasterize_glyph(&params, bounds).expect("the glyph is drawn").1
}

/// The default family with `fallback` as a second `font-family`.
fn with_fallback(fallback: &str) -> Font {
    let families = vec![fallback.to_owned()];
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(families.clone()).with_configured_families(families)),
        ..font(DEFAULT_FAMILY)
    }
}

/// `family` as the one `font-family`.
#[cfg(target_os = "linux")]
fn configured_font(family: &'static str) -> Font {
    Font {
        fallbacks: Some(FontFallbacks::default().with_configured_families(vec![family.to_owned()])),
        ..font(family)
    }
}

fn styles(font: &Font) -> [Font; 3] {
    [font.clone(), font.clone().bold(), font.clone().italic()]
}

/// Where the text font with the base character stands before the color font.
fn text_font_first(family: &'static str) -> [(&'static str, Font); 3] {
    [
        ("a list of fallback fonts", with_fallback(family)),
        ("the primary font", font(family)),
        ("no list", font(DEFAULT_FAMILY)),
    ]
}

/// The cases of `text_font_first` for text that asks for no presentation. With no list, only the fallback names of
/// cosmic-text for Linux put the text font before the color font.
fn text_font_first_for_bare_text(family: &'static str) -> impl Iterator<Item = (&'static str, Font)> {
    text_font_first(family)
        .into_iter()
        .filter(|(case, _)| cfg!(target_os = "linux") || *case != "no list")
}

pub(super) fn drawn_in_color(drawn: &[Drawn]) -> bool {
    !drawn.is_empty() && drawn.iter().all(|glyph| glyph.color && glyph.glyph != 0)
}

pub(super) fn drawn_as_text(drawn: &[Drawn]) -> bool {
    !drawn.is_empty() && drawn.iter().all(|glyph| !glyph.color && glyph.glyph != 0)
}

#[test]
fn a_cluster_that_asks_for_an_emoji_takes_the_color_font() {
    let mut cx = app(&[TEXT, COLOR]);
    for (case, font) in text_font_first(TEXT_FAMILY) {
        for font in styles(&font) {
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
fn with_no_color_font_that_gpui_can_draw_the_text_font_draws_the_cluster() {
    for (text_font, family, whole_clusters) in [
        (TEXT, TEXT_FAMILY, &EMOJI[..]),
        (OTHER_TEXT, OTHER_TEXT_FAMILY, &EMOJI),
        (TONELESS_TEXT, TONELESS_TEXT_FAMILY, &EMOJI[2..]),
    ] {
        let mut without = app(&[text_font]);
        let mut with = app(&[COLOR_V1, text_font]);
        let fonts = text_font_first(family).into_iter();
        for (case, font) in fonts.flat_map(|(case, font)| styles(&font).map(|font| (case, font))) {
            for cluster in EMOJI {
                let context = format!("{family}, {case}, {}, {:?}", cluster.escape_unicode(), font.weight);
                let drawn = shape(&mut with, &font, cluster);
                assert_eq!(drawn, shape(&mut without, &font, cluster), "{context}");
                assert!(drawn.iter().all(|glyph| !glyph.color), "{context}: {drawn:?}");
                if whole_clusters.contains(&cluster) {
                    assert!(drawn_as_text(&drawn), "{context}: {drawn:?}");
                }
            }
        }
    }
}

#[test]
fn a_cluster_is_painted_in_the_colors_of_the_color_font() {
    let is_red_bgra = |pixel: &[u8; 4]| matches!(pixel, [0, 0, 250..=255, 250..=255]);
    for (case, faces) in [
        ("layers", &[TEXT, COLOR][..]),
        ("bitmaps", &[TEXT, COLOR_BITMAP]),
        (
            "a font of the same name that GPUI cannot draw",
            &[COLOR_V1, TEXT, COLOR],
        ),
    ] {
        let system = Arc::new(CosmicTextSystem::new_without_system_fonts(DEFAULT_FAMILY));
        let mut cx = app_with(system.clone());
        cx.text_system()
            .add_fonts(faces.iter().map(|face| (*face).into()).collect())
            .expect("the fonts load");
        for cluster in EMOJI {
            let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), cluster);
            assert!(
                drawn_in_color(&drawn),
                "{case}, {}: {drawn:?}",
                cluster.escape_unicode()
            );
            let pixels = paint(&system, drawn[0]);
            assert!(
                pixels.as_chunks::<4>().0.iter().any(is_red_bgra),
                "{case}, {}: {pixels:?}",
                cluster.escape_unicode()
            );
        }
    }
}

/// Runs `check` in a child process that has `faces`, in their order, as the fonts of its system: the search for them
/// reads the environment.
#[cfg(target_os = "linux")]
pub(super) fn with_installed(faces: &[&[u8]], test: &str, check: impl FnOnce()) {
    const CHILD: &str = "GPUI_EMOJI_FONT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        check();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // the files of one directory have no fixed order
    let mut dirs = String::new();
    for (ix, face) in faces.iter().enumerate() {
        let face_dir = dir.path().join(ix.to_string());
        std::fs::create_dir(&face_dir).unwrap();
        std::fs::write(face_dir.join("face.ttf"), face).unwrap();
        dirs.extend(["<dir>", &face_dir.display().to_string(), "</dir>"]);
    }
    let config = dir.path().join("fonts.conf");
    std::fs::write(&config, format!("<fontconfig>{dirs}</fontconfig>")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("terminal::font::tests::{test}")])
        .env(CHILD, "1")
        .env("FONTCONFIG_FILE", &config)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
}

/// An app with the fonts of its system.
#[cfg(target_os = "linux")]
pub(super) fn installed_app() -> TestAppContext {
    app_with(Arc::new(CosmicTextSystem::new(DEFAULT_FAMILY)))
}

#[cfg(target_os = "linux")]
#[test]
fn an_installed_color_font_that_gpui_cannot_draw_is_not_a_font_of_the_system() {
    let test = "emoji::an_installed_color_font_that_gpui_cannot_draw_is_not_a_font_of_the_system";
    with_installed(&[COLOR_V1, OTHER_TEXT], test, || {
        let names = CosmicTextSystem::new(DEFAULT_FAMILY).all_font_names();
        assert_eq!(names, [OTHER_TEXT_FAMILY]);
    });
}

#[test]
fn an_emoji_by_default_takes_the_color_font_before_a_text_font_that_nobody_configured() {
    let mut cx = app(&[TEXT, COLOR]);
    for font in [font(DEFAULT_FAMILY), with_fallback(SYMBOLS_FAMILY)] {
        for font in styles(&font) {
            // the text font has the first one, the embedded fonts the second one
            for emoji in ["\u{1F600}", "\u{26A1}"] {
                let drawn = shape(&mut cx, &font, emoji);
                assert!(
                    drawn_in_color(&drawn),
                    "{font:?}, {}: {drawn:?}",
                    emoji.escape_unicode()
                );
            }
            for text in ["1", "\u{26A1}\u{FE0E}", "\u{1F600}\u{FE0E}"] {
                let drawn = shape(&mut cx, &font, text);
                assert!(drawn_as_text(&drawn), "{font:?}, {}: {drawn:?}", text.escape_unicode());
            }
        }
    }
}

#[test]
fn an_emoji_by_default_that_no_color_font_has_keeps_its_text_font() {
    for (faces, emoji) in [
        (&[TEXT, COLOR][..], "\u{2705}"),
        (&[TEXT], "\u{1F600}"),
        (&[TEXT], "\u{26A1}"),
        (&[TEXT, COLOR_V1], "\u{1F600}"),
    ] {
        let mut cx = app(faces);
        for (case, font) in text_font_first(TEXT_FAMILY) {
            let drawn = shape(&mut cx, &font, emoji);
            assert!(drawn_as_text(&drawn), "{case}, {}: {drawn:?}", emoji.escape_unicode());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_text_font_that_the_user_configured_draws_an_emoji_by_default() {
    let test = "emoji::a_text_font_that_the_user_configured_draws_an_emoji_by_default";
    with_installed(&[TEXT, OTHER_TEXT, BOLD_TEXT, COLOR], test, || {
        let mut cx = installed_app();
        for font in [with_fallback(OTHER_TEXT_FAMILY), configured_font(OTHER_TEXT_FAMILY)] {
            let heart = shape(&mut cx, &font, "\u{2764}\u{FE0E}");
            for font in styles(&font) {
                let drawn = shape(&mut cx, &font, "\u{1F600}");
                assert!(drawn_as_text(&drawn), "{font:?}: {drawn:?}");
                assert_eq!(drawn[0].font, heart[0].font, "{font:?}: the configured font");
                // the configured font has the first character only
                let sequence = shape(&mut cx, &font, "\u{1F600}\u{200D}\u{26A1}");
                assert_eq!(
                    sequence.first().map(|glyph| glyph.color),
                    Some(true),
                    "{font:?}: {sequence:?}"
                );
            }
        }
        let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), "\u{1F600}");
        assert!(drawn_in_color(&drawn), "nobody configured the text font: {drawn:?}");
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_font_of_the_interface_leaves_an_emoji_by_default_to_the_color_font() {
    let test = "emoji::a_font_of_the_interface_leaves_an_emoji_by_default_to_the_color_font";
    with_installed(&[TONELESS_TEXT, COLOR], test, || {
        let mut cx = installed_app();
        // GPUI finds the installed font for a family that is missing
        for font in [font(TONELESS_TEXT_FAMILY), font("Missing Sans")] {
            for font in styles(&font) {
                let interface = cx.text_system().resolve_font(&font);
                for emoji in ["\u{1F600}", "\u{26A1}", "\u{2764}\u{FE0F}"] {
                    let drawn = shape(&mut cx, &font, emoji);
                    assert!(
                        drawn_in_color(&drawn),
                        "{font:?}, {}: {drawn:?}",
                        emoji.escape_unicode()
                    );
                }
                for text in [
                    "m",
                    "1",
                    "\u{2764}",
                    "\u{2764}\u{FE0E}",
                    "\u{1F600}\u{FE0E}",
                    "\u{2705}",
                ] {
                    let drawn = shape(&mut cx, &font, text);
                    assert!(drawn_as_text(&drawn), "{font:?}, {}: {drawn:?}", text.escape_unicode());
                    assert_eq!(drawn[0].font, interface, "{font:?}, {}", text.escape_unicode());
                }
            }
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn only_the_families_of_the_config_count_as_configured() {
    const COLOR_FAMILY: &str = "Noto Color Emoji";
    const OTHER_COLOR_FAMILY: &str = "Emoji Test Color";
    const EMOJI_TEXT_FAMILY: &str = "Noto Emoji";
    let test = "emoji::only_the_families_of_the_config_count_as_configured";
    let installed = [JETBRAINS_MONO[0], SYMBOLS, EMOJI_TEXT, OTHER_TEXT, OTHER_COLOR, COLOR];
    with_installed(&installed, test, || {
        let mut cx = installed_app();
        for (family, family_bold, emoji, in_color) in [
            // the installed default font and symbols font have this one
            (&[][..], &[][..], "\u{26A1}", true),
            (&[OTHER_TEXT_FAMILY], &[], "\u{26A1}", true),
            (&[DEFAULT_FAMILY], &[], "\u{26A1}", false),
            // fonts with no Latin letter
            (&[DEFAULT_FAMILY, EMOJI_TEXT_FAMILY], &[], "\u{1F600}", false),
            (
                &[DEFAULT_FAMILY, COLOR_FAMILY, OTHER_TEXT_FAMILY],
                &[],
                "\u{1F600}",
                true,
            ),
            // GPUI cannot paint this one in color
            (&[DEFAULT_FAMILY, OTHER_COLOR_FAMILY], &[], "\u{1F600}", true),
            // the bold list does not have the font, and the regular one has it
            (
                &[DEFAULT_FAMILY, OTHER_TEXT_FAMILY],
                &[DEFAULT_FAMILY],
                "\u{1F600}",
                false,
            ),
            (&[DEFAULT_FAMILY], &[OTHER_TEXT_FAMILY], "\u{26A1}", false),
        ] {
            let list = |families: &[&str]| families.iter().map(|&name| name.to_owned()).collect();
            let config = ngterm_core::ghostty_config::Font {
                family: list(family),
                family_bold: list(family_bold),
                ..Default::default()
            };
            let fonts = Fonts::of(&config, cx.text_system());
            for font in [&fonts.regular, &fonts.bold, &fonts.italic] {
                let drawn = shape(&mut cx, font, emoji);
                let as_expected = if in_color {
                    drawn_in_color(&drawn)
                } else {
                    drawn_as_text(&drawn)
                };
                assert!(
                    as_expected,
                    "{family:?}, {font:?}, {}: {drawn:?}",
                    emoji.escape_unicode()
                );
            }
        }
    });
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
    let mut cx = app(&[COLOR, TEXT, OTHER_TEXT, BOLD_TEXT]);
    for font in [with_fallback(OTHER_TEXT_FAMILY), font(OTHER_TEXT_FAMILY)] {
        let bare = shape(&mut cx, &font, "\u{2764}");
        for font in styles(&font) {
            let drawn = shape(&mut cx, &font, "\u{2764}\u{FE0E}");
            assert!(drawn_as_text(&drawn), "{font:?}: {drawn:?}");
            assert_eq!(drawn[0].font, bare[0].font, "the configured font");
        }
    }
    let mut cx = app(&[COLOR, OTHER_TEXT]);
    let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), "\u{2764}\u{FE0E}");
    assert!(drawn_as_text(&drawn), "a text font of another name: {drawn:?}");
    let mut cx = app(&[COLOR]);
    let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), "\u{2764}\u{FE0E}");
    assert!(drawn_in_color(&drawn), "no text font: {drawn:?}");
}

#[test]
fn a_cluster_that_asks_for_text_does_not_take_a_color_font_of_another_name() {
    // the search in the system's fonts finds the color font first
    let mut cx = app(&[OTHER_COLOR, OTHER_TEXT]);
    let expected = shape(&mut cx, &font(OTHER_TEXT_FAMILY), "\u{2764}");
    let drawn = shape(&mut cx, &font(DEFAULT_FAMILY), "\u{2764}\u{FE0E}");
    assert!(drawn_as_text(&drawn), "{drawn:?}");
    assert_eq!(drawn[0].font, expected[0].font, "the text font");
}

#[test]
fn a_face_behind_another_one_with_the_same_values_leaves_the_cluster_to_the_next_text_font() {
    let mut cx = app(&[PLAIN_TEXT, OTHER_TEXT, CONDENSED_TEXT, COLOR]);
    for font in [
        with_fallback(OTHER_TEXT_FAMILY),
        font(OTHER_TEXT_FAMILY),
        font(DEFAULT_FAMILY),
    ] {
        let line = layout(&mut cx, &font, "\u{2764}\u{FE0E}");
        assert!(
            line.runs
                .iter()
                .flat_map(|run| &run.glyphs)
                .all(|glyph| !glyph.is_emoji),
            "{font:?}: {line:?}"
        );
        assert_eq!(line.width, px(8.0), "{font:?}: the condensed face");
    }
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
    for (case, font) in text_font_first_for_bare_text(TEXT_FAMILY) {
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

#[test]
fn a_joining_character_in_the_next_cell_changes_no_font() {
    for (text_font, family) in [(TEXT, TEXT_FAMILY), (TONELESS_TEXT, TONELESS_TEXT_FAMILY)] {
        let mut cx = app(&[text_font, COLOR_JOINED]);
        for (case, font) in text_font_first_for_bare_text(family) {
            for cells in [
                ["1", "\u{1F3FB}"],
                ["\u{270C}", "\u{1F3FB}"],
                ["\u{2764}", "\u{FE0F}"],
                ["\u{2764}", "\u{FE0F}\u{200D}\u{1F44B}"],
                ["1", "\u{20E3}"],
                ["1", "\u{FE0F}\u{20E3}"],
                ["\u{2764}\u{FE0F}\u{200D}", "\u{270C}"],
                ["\u{270C}", "\u{200D}\u{1F44B}"],
                ["1\u{200D}", "\u{1F44B}"],
                ["m\u{200D}", "\u{1F44B}"],
            ] {
                let alone = cells.map(|cell| shape_cells(&mut cx, &font, &[cell]).remove(0));
                let row = ["m", cells[0], cells[1], "m"];
                let drawn = shape_cells(&mut cx, &font, &row);
                // two cells of one font are one shaped cluster, whose glyphs all count to the first cell
                assert_eq!(drawn[1..3].concat(), alone.concat(), "{family}, {case}, {cells:?}");
                assert_eq!(drawn[0], drawn[3], "{family}, {case}, {cells:?}: the text around them");
            }
        }
        let digit = shape_cells(&mut cx, &font(DEFAULT_FAMILY), &["1", "\u{1F3FB}"]).remove(0);
        assert!(matches!(digit[..], [(_, 1.., false)]), "{digit:?}");
    }
}

#[test]
fn a_cluster_in_one_cell_stays_one_glyph_beside_joining_cells() {
    let mut cx = app(&[TEXT, COLOR_JOINED]);
    let font = font(DEFAULT_FAMILY);
    for cluster in [
        "\u{270C}\u{1F3FB}",
        "\u{1F44B}\u{1F3FB}",
        "1\u{FE0F}\u{20E3}",
        "\u{1F1EB}\u{1F1F7}",
    ] {
        let alone = shape_cells(&mut cx, &font, &[cluster]).remove(0);
        assert!(matches!(alone[..], [(_, 1.., true)]), "{cluster:?}: {alone:?}");
        for (before, after) in [
            ("m", "m"),
            ("1", "\u{1F3FB}"),
            ("\u{1F1E9}", "\u{1F1EA}"),
            (cluster, cluster),
        ] {
            let drawn = shape_cells(&mut cx, &font, &[before, cluster, after, cluster]);
            for col in [1, 3] {
                assert_eq!(drawn[col], alone, "{before:?}, {cluster:?}, {after:?}, cell {col}");
            }
        }
    }
}

/// `grapheme-width-method = legacy` gives each character with a width its own cells.
#[test]
fn cells_of_one_font_still_join() {
    let mut cx = app(&[TONELESS_TEXT, COLOR_JOINED]);
    let font = font(DEFAULT_FAMILY);
    for cells in [
        ["\u{1F44B}", "\u{1F3FB}"],
        ["\u{1F1E9}", "\u{1F1EA}"],
        // the terminal adds a character of no width to the cell before it
        ["\u{1F44B}", "\u{1F3FB}\u{200B}"],
        ["\u{1F1E9}", "\u{1F1EA}\u{200B}"],
        ["\u{1780}", "\u{17B6}\u{200B}"],
        ["\u{1F44B}", "\u{1F3FB}\u{200C}"],
        ["\u{1F1E9}", "\u{1F1EA}\u{200C}"],
    ] {
        let whole = shape_cells(&mut cx, &font, &[&cells.concat()]).remove(0);
        let alone = cells.map(|cell| shape_cells(&mut cx, &font, &[cell]).remove(0));
        assert_ne!(whole, alone.concat(), "{cells:?}: the cells do not join");
        let drawn = shape_cells(&mut cx, &font, &["m", cells[0], cells[1], "m"]);
        assert_eq!(drawn[1..3].concat(), whole, "{cells:?}");
    }
    let flags = ["\u{1F1E9}\u{1F1EA}", "\u{1F1EB}\u{1F1F7}"].map(|flag| shape_cells(&mut cx, &font, &[flag]).remove(0));
    let drawn = shape_cells(&mut cx, &font, &["\u{1F1E9}", "\u{1F1EA}", "\u{1F1EB}", "\u{1F1F7}"]);
    let [german, french] = flags;
    assert_eq!(drawn, [german, Vec::new(), french, Vec::new()]);
}

/// `grapheme-width-method = legacy` adds a direction mark to the cell before it.
#[test]
fn a_direction_mark_after_an_emoji_does_not_move_it_in_its_cell() {
    let mut cx = app(&[TEXT, COLOR]);
    let font = font(DEFAULT_FAMILY);
    for emoji in ["\u{2764}\u{FE0F}", "\u{2764}\u{FE0E}"] {
        let heart = place_cells(&mut cx, &font, &[emoji])[0];
        assert_eq!(heart.x, px(0.0), "{emoji:?}");
        for mark in ["\u{200F}", "\u{061C}", "\u{200E}"] {
            let marked = format!("{emoji}{mark}");
            for (cells, cols) in [
                (&[marked.as_str()][..], &[0][..]),
                (&[&marked, &marked], &[0, 2]),
                (&["m", &marked, "m"], &[2]),
            ] {
                let mut drawn = place_cells(&mut cx, &font, cells);
                drawn.retain(|glyph| (glyph.font_id, glyph.glyph_id) == (heart.font_id, heart.glyph_id));
                drawn.sort_by_key(|glyph| glyph.col);
                let expected: Vec<PlacedGlyph> = cols.iter().map(|&col| PlacedGlyph { col, ..heart }).collect();
                assert_eq!(drawn, expected, "{cells:?}");
            }
        }
    }
}
