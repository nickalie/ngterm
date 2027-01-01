//! A configured family without letters, such as an icon font or an emoji font: the first family with letters draws the
//! text and gives the cell, and each family keeps its place for the characters that it has (GPUI patches 0012 of
//! gpui-pre and 0004 of gpui-pre-wgpu).

#[cfg(target_os = "linux")]
use std::sync::Arc;

use gpui_kit::{Font, TestAppContext};
#[cfg(target_os = "linux")]
use gpui_kit::{FontStyle, PlatformTextSystem as _, px};
#[cfg(target_os = "linux")]
use gpui_wgpu::CosmicTextSystem;
use ngterm_core::ghostty_config;

use super::super::super::metrics::{self, CellMetrics};
use super::super::{DEFAULT_FAMILY, Fonts, SYMBOLS_FAMILY};
#[cfg(target_os = "linux")]
use super::app_with;
use super::embedded_only;
#[cfg(target_os = "linux")]
use super::emoji::{
    COLOR, COLOR_V1, EMOJI_TEXT, OTHER_COLOR, OTHER_TEXT, OTHER_TEXT_FAMILY, PLAIN_TEXT, TEXT, drawn_as_text,
    drawn_in_color, installed_app, layout, shape, with_installed,
};

#[cfg(target_os = "linux")]
const COLOR_FAMILY: &str = "Noto Color Emoji";
#[cfg(target_os = "linux")]
const EMOJI_TEXT_FAMILY: &str = "Noto Emoji";
#[cfg(target_os = "linux")]
const OTHER_COLOR_FAMILY: &str = "Emoji Test Color";
/// A bold face with a heart, in a family that cosmic-text falls back to by itself.
#[cfg(target_os = "linux")]
const SYSTEM_BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/system-bold-text.ttf");
/// The bold face of the family of `EMOJI_TEXT`.
#[cfg(target_os = "linux")]
const EMOJI_BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/emoji-bold-text.ttf");
/// A condensed face of the family of `EMOJI_TEXT`.
#[cfg(target_os = "linux")]
const EMOJI_CONDENSED_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/emoji-condensed-text.ttf");
/// The regular face of a family that has letters in its bold face alone. Both faces have the digit and the alef, and this
/// one the heart.
#[cfg(target_os = "linux")]
const SCRIPT_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/script-text.ttf");
#[cfg(target_os = "linux")]
const SCRIPT_BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/script-bold-text.ttf");
/// A face with letters, and with the family, weight, style and width of `SCRIPT_TEXT`.
#[cfg(target_os = "linux")]
const SCRIPT_LETTERS_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/script-letters-text.ttf");
#[cfg(target_os = "linux")]
const SCRIPT_TEXT_FAMILY: &str = "Script Test Text";
/// A lock, which only the symbols font has.
#[cfg(target_os = "linux")]
const LOCK: &str = "\u{f023}";
/// A branch, which the symbols font and the default font have.
#[cfg(target_os = "linux")]
const BRANCH: &str = "\u{E0A0}";

fn config(family: &[&str], family_bold: &[&str]) -> ghostty_config::Font {
    let list = |families: &[&str]| families.iter().map(|&name| name.to_owned()).collect();
    ghostty_config::Font {
        family: list(family),
        family_bold: list(family_bold),
        ..Default::default()
    }
}

fn fonts(cx: &TestAppContext, family: &[&str]) -> Fonts {
    Fonts::of(&config(family, &[]), cx.text_system())
}

fn styles(fonts: &Fonts) -> [&Font; 4] {
    [&fonts.regular, &fonts.bold, &fonts.italic, &fonts.bold_italic]
}

fn cell(cx: &TestAppContext, fonts: &Fonts, points: f32) -> CellMetrics {
    let text = cx.text_system();
    metrics::cell_metrics(text, text.resolve_font(&fonts.regular), points, 1.0)
}

/// The primary family, the fallbacks before it and the ones after it.
fn order(font: &Font) -> (&str, Vec<&str>, Vec<&str>) {
    let fallbacks = font.fallbacks.as_ref().unwrap();
    let list: Vec<&str> = fallbacks.fallback_list().iter().map(String::as_str).collect();
    let (before, after) = list.split_at(fallbacks.before_primary());
    (font.family.as_ref(), before.to_vec(), after.to_vec())
}

#[test]
fn the_first_family_with_letters_is_the_font_of_the_text() {
    let has_letters = |font: &Font| match font.family.as_ref() {
        "Bold" => font.weight == gpui_kit::FontWeight::BOLD,
        family => !["Icons", "Emoji", SYMBOLS_FAMILY].contains(&family),
    };
    let resolve = |family: &[&str], bold: &[&str]| {
        Fonts::resolve(&config(family, bold), &|family| family != "Missing", &has_letters)
    };
    let jetbrains = DEFAULT_FAMILY;
    let symbols = SYMBOLS_FAMILY;
    for (family, expected) in [
        (&["Icons"][..], (jetbrains, vec!["Icons"], vec![symbols])),
        (&["Icons", "Hack"], ("Hack", vec!["Icons"], vec![jetbrains, symbols])),
        (
            &["Icons", "Missing", "Emoji", "Hack", "Iosevka"],
            ("Hack", vec!["Icons", "Emoji"], vec!["Iosevka", jetbrains, symbols]),
        ),
        (&["Hack", "Icons"], ("Hack", vec![], vec!["Icons", jetbrains, symbols])),
        (
            &[jetbrains, "Icons", jetbrains],
            (jetbrains, vec![], vec!["Icons", symbols]),
        ),
        (&[symbols], (jetbrains, vec![symbols], vec![])),
        (&["Missing"], (jetbrains, vec![], vec![symbols])),
    ] {
        let fonts = resolve(family, &[]);
        for font in styles(&fonts) {
            assert_eq!(order(font), expected, "{family:?}");
        }
    }
    let fonts = resolve(&["Hack"], &["Icons", "Iosevka"]);
    assert_eq!(
        order(&fonts.bold),
        ("Iosevka", vec!["Icons"], vec![jetbrains, "Hack", symbols])
    );
    assert_eq!(order(&fonts.italic), ("Hack", vec![], vec![jetbrains, symbols]));
    let fonts = resolve(&["Bold", "Hack"], &[]);
    for font in [&fonts.regular, &fonts.italic] {
        assert_eq!(order(font), ("Hack", vec!["Bold"], vec![jetbrains, symbols]));
    }
    for font in [&fonts.bold, &fonts.bold_italic] {
        assert_eq!(order(font), ("Bold", vec![], vec!["Hack", jetbrains, symbols]));
    }
}

#[test]
fn a_first_family_without_letters_does_not_change_the_cell() {
    let cx = embedded_only();
    let usual = fonts(&cx, &[]);
    let icons = fonts(&cx, &[SYMBOLS_FAMILY]);
    for points in [12.0, 20.0] {
        assert_eq!(cell(&cx, &icons, points), cell(&cx, &usual, points));
    }
}

/// The text comes from the primary font, and the characters of `own` from one other font.
#[cfg(target_os = "linux")]
fn check_own_characters(cx: &mut TestAppContext, fonts: &Fonts, own: &[&str], in_color: bool) {
    for font in styles(fonts) {
        let primary = cx.text_system().resolve_font(font);
        // the emoji fonts have the digit too, for a keycap
        for text in ["m", "1"] {
            let drawn = shape(cx, font, text);
            assert!(drawn_as_text(&drawn), "{font:?}, {text}: {drawn:?}");
            assert_eq!(drawn[0].font, primary, "{font:?}, {text}");
        }
        let own_font = shape(cx, font, own[0])[0].font;
        assert_ne!(own_font, primary, "{font:?}");
        for text in own {
            let drawn = shape(cx, font, text);
            assert_eq!(drawn[0].font, own_font, "{font:?}: {drawn:?}");
            assert_eq!(drawn_in_color(&drawn), in_color, "{font:?}: {drawn:?}");
            assert_eq!(drawn_as_text(&drawn), !in_color, "{font:?}: {drawn:?}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn each_character_comes_from_the_first_family_that_has_it() {
    let test = "letterless::each_character_comes_from_the_first_family_that_has_it";
    with_installed(&[OTHER_TEXT, EMOJI_TEXT, COLOR, super::super::SYMBOLS], test, || {
        let mut cx = installed_app();
        let text_cell = cell(&cx, &fonts(&cx, &[OTHER_TEXT_FAMILY]), 12.0);
        let default_cell = cell(&cx, &fonts(&cx, &[]), 12.0);
        assert_ne!(text_cell, default_cell);
        // each face of the default font has the voltage sign and the branch, the other text font the heart and the face
        for (first, own, in_color) in [
            (SYMBOLS_FAMILY, &[LOCK, "\u{26A1}", BRANCH][..], false),
            (COLOR_FAMILY, &["\u{2764}", "\u{1F600}"], true),
            (EMOJI_TEXT_FAMILY, &["\u{2764}", "\u{1F600}"], false),
        ] {
            for (families, expected) in [(&[first][..], default_cell), (&[first, OTHER_TEXT_FAMILY], text_cell)] {
                let fonts = fonts(&cx, families);
                assert_eq!(cell(&cx, &fonts, 12.0), expected, "{families:?}");
                check_own_characters(&mut cx, &fonts, own, in_color);
            }
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_family_with_one_face_draws_its_characters_in_each_style() {
    let test = "letterless::a_family_with_one_face_draws_its_characters_in_each_style";
    with_installed(&[EMOJI_TEXT, SYSTEM_BOLD_TEXT], test, || {
        let mut cx = installed_app();
        let fonts = fonts(&cx, &[EMOJI_TEXT_FAMILY]);
        let [regular, others @ ..] = styles(&fonts);
        let expected = shape(&mut cx, regular, "\u{2764}");
        assert!(drawn_as_text(&expected), "{expected:?}");
        for font in others {
            assert_eq!(shape(&mut cx, font, "\u{2764}"), expected, "{font:?}");
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_family_without_letters_draws_each_style_with_its_nearest_face() {
    let test = "letterless::a_family_without_letters_draws_each_style_with_its_nearest_face";
    with_installed(&[EMOJI_CONDENSED_TEXT, EMOJI_TEXT, EMOJI_BOLD_TEXT], test, || {
        let system = Arc::new(CosmicTextSystem::new(DEFAULT_FAMILY));
        let mut cx = app_with(system.clone());
        for families in [&[EMOJI_TEXT_FAMILY][..], &[DEFAULT_FAMILY, EMOJI_TEXT_FAMILY]] {
            let fonts = fonts(&cx, families);
            for font in styles(&fonts) {
                let heart = shape(&mut cx, font, "\u{2764}");
                assert!(drawn_as_text(&heart), "{font:?}: {heart:?}");
                let (weight, _) = system.font_weight_and_style(heart[0].font).unwrap();
                assert_eq!(weight, font.weight, "{font:?}");
                let width = layout(&mut cx, font, "\u{2764}").width;
                assert_eq!(width, px(16.0), "{font:?}: the face of normal width");
            }
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn an_installed_symbols_font_keeps_its_place_after_an_undrawable_color_font() {
    let test = "letterless::an_installed_symbols_font_keeps_its_place_after_an_undrawable_color_font";
    with_installed(&[COLOR_V1, super::super::SYMBOLS], test, || {
        let mut cx = installed_app();
        let fonts = fonts(&cx, &[SYMBOLS_FAMILY]);
        check_own_characters(&mut cx, &fonts, &[LOCK, "\u{26A1}", BRANCH], false);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_family_without_letters_after_the_text_font_comes_before_the_next_one() {
    let test = "letterless::a_family_without_letters_after_the_text_font_comes_before_the_next_one";
    with_installed(&[OTHER_TEXT, EMOJI_TEXT], test, || {
        let mut cx = installed_app();
        let fonts = fonts(&cx, &[DEFAULT_FAMILY, EMOJI_TEXT_FAMILY, OTHER_TEXT_FAMILY]);
        for font in styles(&fonts) {
            // the check mark is in the last font alone
            let last = shape(&mut cx, font, "\u{2714}");
            let hand = shape(&mut cx, font, "\u{270C}");
            assert!(drawn_as_text(&last) && drawn_as_text(&hand), "{last:?}, {hand:?}");
            assert_ne!(hand[0].font, last[0].font, "{font:?}");
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_symbols_font_that_is_not_installed_stays_behind_the_text_font() {
    let test = "letterless::a_symbols_font_that_is_not_installed_stays_behind_the_text_font";
    with_installed(&[COLOR], test, || {
        let mut cx = installed_app();
        let usual = fonts(&cx, &[]);
        let icons = fonts(&cx, &[SYMBOLS_FAMILY]);
        for (font, usual) in styles(&icons).into_iter().zip(styles(&usual)) {
            let branch = shape(&mut cx, font, BRANCH);
            assert_eq!(branch[0].font, cx.text_system().resolve_font(font), "{font:?}");
            for text in ["\u{26A1}", "\u{26A1}\u{FE0E}", LOCK] {
                let glyphs =
                    |drawn: Vec<super::emoji::Drawn>| drawn.iter().map(|glyph| glyph.glyph).collect::<Vec<_>>();
                let expected = shape(&mut cx, usual, text);
                assert_eq!(glyphs(shape(&mut cx, font, text)), glyphs(expected), "{font:?}");
            }
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_color_font_that_gpui_cannot_paint_leaves_its_characters_to_the_text_font() {
    let test = "letterless::a_color_font_that_gpui_cannot_paint_leaves_its_characters_to_the_text_font";
    with_installed(&[OTHER_COLOR, OTHER_TEXT], test, || {
        let mut cx = installed_app();
        let fonts = fonts(&cx, &[OTHER_COLOR_FAMILY, OTHER_TEXT_FAMILY]);
        for font in styles(&fonts) {
            let drawn = shape(&mut cx, font, "\u{2764}");
            assert_eq!(
                drawn[0].font,
                cx.text_system().resolve_font(font),
                "{font:?}: {drawn:?}"
            );
        }
    });
}

/// GPUI does not make a color glyph as small as its cell, as Ghostty does.
#[cfg(target_os = "linux")]
#[test]
fn a_color_font_after_the_text_font_leaves_a_bare_text_character_as_text() {
    let test = "letterless::a_color_font_after_the_text_font_leaves_a_bare_text_character_as_text";
    with_installed(&[TEXT, COLOR], test, || {
        let mut cx = installed_app();
        // cosmic-text finds no bold or italic face of this text font
        let font = fonts(&cx, &[DEFAULT_FAMILY, COLOR_FAMILY]).regular;
        let heart = shape(&mut cx, &font, "\u{2764}");
        assert!(drawn_as_text(&heart), "{heart:?}");
        let face = shape(&mut cx, &font, "\u{1F600}");
        assert!(drawn_in_color(&face), "{face:?}");
    });
}

/// Ghostty gives each style its own list of faces (`src/font/SharedGridSet.zig`).
#[cfg(target_os = "linux")]
#[test]
fn a_family_with_letters_in_its_bold_face_alone_is_the_font_of_the_bold_text_alone() {
    let test = "letterless::a_family_with_letters_in_its_bold_face_alone_is_the_font_of_the_bold_text_alone";
    with_installed(&[SCRIPT_TEXT, SCRIPT_BOLD_TEXT, OTHER_TEXT], test, || {
        let system = Arc::new(CosmicTextSystem::new(DEFAULT_FAMILY));
        let mut cx = app_with(system.clone());
        for (families, next) in [
            (&[SCRIPT_TEXT_FAMILY][..], DEFAULT_FAMILY),
            (&[SCRIPT_TEXT_FAMILY, OTHER_TEXT_FAMILY], OTHER_TEXT_FAMILY),
        ] {
            let usual = cell(&cx, &fonts(&cx, &[next]), 12.0);
            let fonts = fonts(&cx, families);
            assert_eq!(cell(&cx, &fonts, 12.0), usual, "{families:?}");
            for font in styles(&fonts) {
                let is_bold = font.weight == gpui_kit::FontWeight::BOLD;
                let expected = if is_bold { SCRIPT_TEXT_FAMILY } else { next };
                assert_eq!(font.family.as_ref(), expected, "{families:?}, {font:?}");
                let letters = shape(&mut cx, font, "m1");
                assert!(drawn_as_text(&letters), "{font:?}: {letters:?}");
                let primary = cx.text_system().resolve_font(font);
                assert!(
                    letters.iter().all(|glyph| glyph.font == primary),
                    "{font:?}: {letters:?}"
                );
                let alef = shape(&mut cx, font, "\u{627}");
                assert!(drawn_as_text(&alef), "{font:?}: {alef:?}");
                assert_eq!(alef[0].font == primary, is_bold, "{font:?}: {alef:?}");
                let (weight, _) = system.font_weight_and_style(alef[0].font).unwrap();
                assert_eq!(weight, font.weight, "{font:?}: the face of the style");
                if !is_bold {
                    let heart = shape(&mut cx, font, "\u{2764}");
                    assert_eq!(heart[0].font, alef[0].font, "{font:?}: the first family, {heart:?}");
                }
            }
        }
    });
}

/// cosmic-text takes the first of two faces with equal values.
#[cfg(target_os = "linux")]
#[test]
fn a_face_with_letters_behind_an_equal_one_without_them_is_not_the_font_of_the_text() {
    let test = "letterless::a_face_with_letters_behind_an_equal_one_without_them_is_not_the_font_of_the_text";
    with_installed(&[SCRIPT_TEXT, SCRIPT_LETTERS_TEXT], test, || {
        let mut cx = installed_app();
        let font = fonts(&cx, &[SCRIPT_TEXT_FAMILY]).regular;
        assert_eq!(font.family.as_ref(), DEFAULT_FAMILY);
        let letters = shape(&mut cx, &font, "m1");
        let primary = cx.text_system().resolve_font(&font);
        assert!(drawn_as_text(&letters), "{letters:?}");
        assert!(letters.iter().all(|glyph| glyph.font == primary), "{letters:?}");
    });
}

/// The face of an italic text is the oblique one, if the family has no italic one.
#[cfg(target_os = "linux")]
#[test]
fn an_oblique_face_without_letters_is_the_face_of_the_italic_text() {
    let test = "letterless::an_oblique_face_without_letters_is_the_face_of_the_italic_text";
    let oblique = restyled(SCRIPT_TEXT, 400, OBLIQUE, 5);
    with_installed(&[SCRIPT_LETTERS_TEXT, &oblique], test, || {
        let system = Arc::new(CosmicTextSystem::new(DEFAULT_FAMILY));
        let mut cx = app_with(system.clone());
        let fonts = fonts(&cx, &[SCRIPT_TEXT_FAMILY]);
        assert_eq!(fonts.regular.family.as_ref(), SCRIPT_TEXT_FAMILY);
        assert_eq!(fonts.italic.family.as_ref(), DEFAULT_FAMILY);
        let alef = shape(&mut cx, &fonts.italic, "\u{627}");
        assert!(drawn_as_text(&alef), "{alef:?}");
        let (_, style) = system.font_weight_and_style(alef[0].font).unwrap();
        assert_eq!(style, FontStyle::Oblique);
    });
}

/// The bits of `fsSelection` in the OS/2 table.
#[cfg(target_os = "linux")]
const UPRIGHT: u16 = 1 << 6;
#[cfg(target_os = "linux")]
const ITALIC: u16 = 1;
#[cfg(target_os = "linux")]
const OBLIQUE: u16 = 1 << 9;

/// `face` with other values in its OS/2 table.
#[cfg(target_os = "linux")]
fn restyled(face: &[u8], weight: u16, selection: u16, width: u16) -> Vec<u8> {
    let mut face = face.to_vec();
    let record = face.windows(4).position(|tag| tag == b"OS/2").unwrap();
    let table = u32::from_be_bytes(face[record + 8..record + 12].try_into().unwrap()) as usize;
    // the bit of an oblique face is in version 4
    for (field, value) in [(0, 4), (4, weight), (6, width), (62, selection)] {
        face[table + field..table + field + 2].copy_from_slice(&value.to_be_bytes());
    }
    face
}

/// font-kit chooses the face of a font for GPUI. Of two equal faces, the first one counts.
#[cfg(target_os = "linux")]
#[test]
fn the_check_for_a_character_reads_the_face_of_the_font() {
    const HEART: char = '\u{2764}';
    let values = [
        (400, UPRIGHT, 5),
        (400, ITALIC, 5),
        (400, OBLIQUE, 5),
        (400, ITALIC, 3),
        (400, UPRIGHT, 4),
        (400, UPRIGHT, 7),
        (300, UPRIGHT, 5),
        (500, UPRIGHT, 5),
        (600, UPRIGHT, 5),
        (900, UPRIGHT, 5),
    ];
    for with_heart in values {
        for without in values {
            let face = |face, (weight, selection, width)| restyled(face, weight, selection, width);
            let system = CosmicTextSystem::new_without_system_fonts(DEFAULT_FAMILY);
            system
                .add_fonts(vec![
                    face(OTHER_TEXT, with_heart).into(),
                    face(PLAIN_TEXT, without).into(),
                ])
                .unwrap();
            for style in [FontStyle::Normal, FontStyle::Italic, FontStyle::Oblique] {
                for weight in [300.0, 400.0, 500.0, 700.0] {
                    let font = Font {
                        weight: gpui_kit::FontWeight(weight),
                        style,
                        ..gpui_kit::font(OTHER_TEXT_FAMILY)
                    };
                    let taken = system.font_id(&font).unwrap();
                    assert_eq!(
                        system.font_has_char(&font, HEART),
                        system.glyph_for_char(taken, HEART).is_some(),
                        "{with_heart:?} has the heart, {without:?} has not: {style:?}, {weight}"
                    );
                }
            }
        }
    }
}
