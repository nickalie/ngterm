//! The weight of a variable font in GPUI's Linux text system (GPUI patch 0005 of gpui-pre-wgpu): its text is shaped,
//! measured and painted at the weight that it asks for. `tests/fonts/make.py` writes the fonts. A glyph of their weight
//! W has the width 200 + W, in 1000 units for each em.

use std::sync::Arc;

use gpui_kit::{Font, FontFallbacks, FontWeight, LineLayout, TestAppContext, font, px};
use gpui_wgpu::CosmicTextSystem;
use ngterm_core::ghostty_config;

use super::super::super::metrics;
use super::super::{DEFAULT_FAMILY, Fonts};
use super::app_with;
use super::emoji::{
    COLOR, OTHER_TEXT, OTHER_TEXT_FAMILY, TONELESS_TEXT, TONELESS_TEXT_FAMILY, drawn_as_text, drawn_in_color, layout,
    layout_parts, paint, shape,
};
#[cfg(target_os = "linux")]
use super::emoji::{Drawn, TEXT, shape_parts};

/// The axis goes from 300 to 700, and 400 is the default.
const VARIABLE: &[u8] = include_bytes!("../../../../tests/fonts/variable-text.ttf");
const VARIABLE_FAMILY: &str = "Weight Test Text";
/// The axis goes from 300 to 600, and 300 is the default. Only this one of the two has the alef and the heart.
const OTHER_VARIABLE: &[u8] = include_bytes!("../../../../tests/fonts/other-variable-text.ttf");
const OTHER_VARIABLE_FAMILY: &str = "Weight Test Fallback";
/// The bold face of the family of `OTHER_TEXT`.
const BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/bold-text.ttf");
/// A regular face and a bold face with letters and an alef.
const SCRIPT_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/script-letters-text.ttf");
const SCRIPT_FAMILY: &str = "Script Test Text";
const SCRIPT_BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/script-bold-text.ttf");
/// A bold face with an alef, in a family that cosmic-text takes as a fallback by itself on Linux.
const SYSTEM_BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/system-bold-script-text.ttf");
/// A bold text font of emoji characters, in a family that is not a usual fallback for a heart.
const EMOJI_BOLD_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/emoji-bold-text.ttf");
/// Kana, a kanji and a full stop, a voiced sound mark and a variation selector, in the family that cosmic-text takes for
/// kana on Linux.
const KANA_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/kana-text.ttf");
/// The long vowel mark, the full stop and the peh alone, in a family that cosmic-text takes for each script on Linux.
#[cfg(target_os = "linux")]
const LONG_VOWEL_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/long-vowel-text.ttf");
/// Two kana and the kanji of `KANA_TEXT`, without the mark and the selector.
const PRECOMPOSED_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/precomposed-text.ttf");
const PRECOMPOSED_FAMILY: &str = "Composed Test Text";
/// A beh with another form before a letter that it joins, in a family that is not a usual fallback.
#[cfg(target_os = "linux")]
const JOINED_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/joined-text.ttf");
#[cfg(target_os = "linux")]
const JOINED_FAMILY: &str = "Joined Test Text";
/// The bold face of the family of `TONELESS_TEXT`. The two have the heart.
const BOLD_HEART_TEXT: &[u8] = include_bytes!("../../../../tests/fonts/system-bold-text.ttf");
const ALEF: &str = "\u{627}";
const HEART: &str = "\u{2764}";

fn app(faces: &[&'static [u8]]) -> (Arc<CosmicTextSystem>, TestAppContext) {
    let system = Arc::new(CosmicTextSystem::new_without_system_fonts(DEFAULT_FAMILY));
    let cx = app_with(system.clone());
    let faces = faces.iter().map(|face| (*face).into()).collect();
    cx.text_system().add_fonts(faces).expect("the fonts load");
    (system, cx)
}

fn at(family: &'static str, weight: f32) -> Font {
    Font {
        weight: FontWeight(weight),
        ..font(family)
    }
}

fn with_fallback(font: Font, fallback: &str) -> Font {
    let families = vec![fallback.to_owned()];
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(families.clone()).with_configured_families(families)),
        ..font
    }
}

#[track_caller]
fn assert_width(line: &LineLayout, weights: &[f32]) {
    let expected: f32 = weights.iter().map(|weight| (200.0 + weight) * 16.0 / 1000.0).sum();
    let width = f32::from(line.width);
    assert!((width - expected).abs() < 0.01, "{width}, not {expected}");
}

#[test]
fn a_variable_font_is_measured_and_painted_at_the_weight_of_the_text() {
    let (system, mut cx) = app(&[VARIABLE]);
    let mut pictures = Vec::new();
    // also outside of the axis, where the nearest end counts
    for (weight, drawn_weight) in [
        (400.0, 400.0),
        (600.0, 600.0),
        (700.0, 700.0),
        (900.0, 700.0),
        (100.0, 300.0),
    ] {
        let font = at(VARIABLE_FAMILY, weight);
        assert_width(&layout(&mut cx, &font, "m\u{416}"), &[drawn_weight; 2]);
        let glyph = shape(&mut cx, &font, "m")[0];
        assert_eq!(glyph.font, cx.text_system().resolve_font(&font), "{weight}");
        let advance = cx.text_system().advance(glyph.font, px(1000.0), 'm').unwrap().width;
        // a place on an axis has a precision of 1/16384
        assert!(
            (f32::from(advance) - 200.0 - drawn_weight).abs() < 0.05,
            "{weight}: {advance:?}"
        );
        let (reported, _) = system.font_weight_and_style(glyph.font).unwrap();
        assert_eq!(reported, FontWeight(drawn_weight));
        pictures.push((reported, paint(&system, glyph)));
    }
    for (ix, (weight, picture)) in pictures.iter().enumerate() {
        for (other_weight, other) in &pictures[..ix] {
            assert_eq!(
                picture == other,
                weight == other_weight,
                "{weight:?} and {other_weight:?}"
            );
        }
    }
}

#[test]
fn two_weights_of_one_text_in_one_line_keep_their_own_glyphs() {
    let (system, mut cx) = app(&[VARIABLE]);
    let [regular, bold] = [400.0, 700.0].map(|weight| at(VARIABLE_FAMILY, weight));
    let alone = [&regular, &bold].map(|font| {
        let glyph = shape(&mut cx, font, "m")[0];
        paint(&system, glyph)
    });
    let line = layout_parts(&mut cx, &[(&regular, "m"), (&bold, "m")]);
    assert_width(&line, &[400.0, 700.0]);
    let fonts: Vec<_> = line.runs.iter().map(|run| run.font_id).collect();
    assert_eq!(fonts, [&regular, &bold].map(|font| cx.text_system().resolve_font(font)));
    let again = [&regular, &bold].map(|font| {
        let glyph = shape(&mut cx, font, "m")[0];
        paint(&system, glyph)
    });
    assert_eq!(again, alone);
}

#[test]
fn a_static_family_draws_each_weight_with_its_nearest_face() {
    let (system, mut cx) = app(&[OTHER_TEXT, BOLD_TEXT]);
    for (weight, face) in [(400.0, 400.0), (500.0, 400.0), (600.0, 700.0), (900.0, 700.0)] {
        let font = at(OTHER_TEXT_FAMILY, weight);
        let glyph = shape(&mut cx, &font, "m")[0];
        assert_eq!(
            glyph.font,
            cx.text_system().resolve_font(&at(OTHER_TEXT_FAMILY, face)),
            "{weight}"
        );
        let (reported, _) = system.font_weight_and_style(glyph.font).unwrap();
        assert_eq!(reported, FontWeight(face), "{weight}");
    }
}

#[test]
fn a_variable_fallback_font_takes_the_weight_of_the_text() {
    let (system, mut cx) = app(&[VARIABLE, OTHER_VARIABLE]);
    for (family, weight, drawn_weight) in [
        (VARIABLE_FAMILY, 400.0, 400.0),
        (VARIABLE_FAMILY, 600.0, 600.0),
        (VARIABLE_FAMILY, 700.0, 600.0),
        // a static family
        (DEFAULT_FAMILY, 400.0, 400.0),
        (DEFAULT_FAMILY, 700.0, 600.0),
    ] {
        let listed = with_fallback(at(family, weight), OTHER_VARIABLE_FAMILY);
        for font in [listed, at(family, weight)] {
            let alef = shape(&mut cx, &font, ALEF);
            assert!(drawn_as_text(&alef), "{font:?}: {alef:?}");
            let (reported, _) = system.font_weight_and_style(alef[0].font).unwrap();
            // a static font leaves the search to cosmic-text, which has no face at 700 and takes the nearest end too
            assert_eq!(reported, FontWeight(drawn_weight), "{font:?}");
            assert_width(&layout(&mut cx, &font, ALEF), &[drawn_weight]);
        }
    }
}

/// cosmic-text has no face of the family at the weight of the text, and a usual fallback family of the system has one.
#[test]
fn a_static_fallback_font_stays_the_same_for_each_weight_of_a_variable_font() {
    let (system, mut cx) = app(&[VARIABLE, EMOJI_BOLD_TEXT, SYSTEM_BOLD_TEXT, OTHER_TEXT, SCRIPT_TEXT]);
    for (family, text) in [(OTHER_TEXT_FAMILY, HEART), (SCRIPT_FAMILY, ALEF)] {
        let pictures = [400.0, 600.0, 700.0].map(|weight| {
            let font = with_fallback(at(VARIABLE_FAMILY, weight), family);
            let drawn = shape(&mut cx, &font, text);
            assert!(drawn_as_text(&drawn), "{weight}: {drawn:?}");
            let (face, _) = system.font_weight_and_style(drawn[0].font).unwrap();
            assert_eq!(face, FontWeight(400.0), "{text} at {weight}");
            paint(&system, drawn[0])
        });
        assert!(pictures.iter().all(|picture| *picture == pictures[0]), "{text}");
    }
}

/// The axis of the fallback font ends before bold, and a usual fallback family of the system has a bold face.
#[test]
fn a_variable_fallback_font_keeps_its_place_in_a_bold_text_of_a_static_font() {
    let (_, mut cx) = app(&[OTHER_VARIABLE, SYSTEM_BOLD_TEXT]);
    let font = with_fallback(at(DEFAULT_FAMILY, 700.0), OTHER_VARIABLE_FAMILY);
    assert_width(&layout(&mut cx, &font, ALEF), &[600.0]);
}

#[test]
fn a_static_fallback_family_gives_its_face_nearest_to_the_weight_of_a_variable_font() {
    let (system, mut cx) = app(&[VARIABLE, SCRIPT_TEXT, SCRIPT_BOLD_TEXT]);
    for (weight, face) in [(400.0, 400.0), (600.0, 700.0), (700.0, 700.0)] {
        let font = with_fallback(at(VARIABLE_FAMILY, weight), SCRIPT_FAMILY);
        let alef = shape(&mut cx, &font, ALEF);
        assert!(drawn_as_text(&alef), "{weight}: {alef:?}");
        let (reported, _) = system.font_weight_and_style(alef[0].font).unwrap();
        assert_eq!(reported, FontWeight(face), "{weight}");
    }
}

/// cosmic-text takes a static face only at its exact weight, and then the nearest one of any family.
#[cfg(target_os = "linux")]
#[test]
fn the_fallback_font_of_the_system_stays_the_same_for_each_weight_of_a_variable_font() {
    let (_, mut cx) = app(&[VARIABLE, TEXT, EMOJI_BOLD_TEXT]);
    let regular = shape(&mut cx, &at(VARIABLE_FAMILY, 400.0), HEART);
    assert!(drawn_as_text(&regular), "{regular:?}");
    for weight in [600.0, 700.0] {
        let font = at(VARIABLE_FAMILY, weight);
        assert_eq!(shape(&mut cx, &font, HEART), regular, "{weight}");
        let missing = shape(&mut cx, &font, ALEF);
        assert!(missing.iter().all(|glyph| glyph.glyph == 0), "{missing:?}");
    }
}

/// The long vowel mark and the full stop have no script of their own, and another font has them too.
#[cfg(target_os = "linux")]
#[test]
fn a_character_of_no_script_keeps_its_fallback_font_at_each_weight() {
    let (_, mut cx) = app(&[VARIABLE, KANA_TEXT, LONG_VOWEL_TEXT]);
    let regular = at(VARIABLE_FAMILY, 400.0);
    // a stop after a space is in the word before it, and one at the end of a line from right to left is not
    let texts = [
        "\u{30B5}\u{30FC}",
        "\u{30FC}",
        "\u{30B5} \u{3002}",
        "\u{200F} \u{30B5}\u{3002}",
        // next to text that the font has itself, and after the mark alone
        "m \u{30FC} \u{30B5}\u{30FC}m \u{416}",
    ];
    let lines = texts.map(|text| shape(&mut cx, &regular, text));
    let [word, alone, after_space, other_direction, _] = &lines;
    assert!(drawn_as_text(word) && word[0].font == word[1].font, "{word:?}");
    assert!(drawn_as_text(alone) && alone[0].font != word[1].font, "{alone:?}");
    let font_at = |line: &[Drawn], byte| line.iter().find(|glyph| glyph.byte == byte).map(|glyph| glyph.font);
    assert_eq!(font_at(after_space, 4), Some(word[0].font), "{after_space:?}");
    assert_eq!(font_at(other_direction, 7), Some(alone[0].font), "{other_direction:?}");
    for weight in [500.0, 600.0, 700.0] {
        let font = at(VARIABLE_FAMILY, weight);
        let [own, own_at_weight] = [&regular, &font].map(|font| cx.text_system().resolve_font(font));
        for (text, line) in texts.iter().zip(&lines) {
            let mut expected = line.clone();
            for glyph in expected.iter_mut().filter(|glyph| glyph.font == own) {
                glyph.font = own_at_weight;
            }
            assert_eq!(shape(&mut cx, &font, text), expected, "{text} at {weight}");
        }
    }
}

/// The search of the sidebar draws a part of a name in semibold.
#[cfg(target_os = "linux")]
#[test]
fn a_word_with_two_weights_has_the_fallback_font_and_the_forms_of_the_whole_word() {
    let (_, mut cx) = app(&[VARIABLE, KANA_TEXT, LONG_VOWEL_TEXT, JOINED_TEXT]);
    let regular = at(VARIABLE_FAMILY, 400.0);
    for (first, second) in [("\u{30B5}", "\u{30FC}"), ("\u{628}", "\u{628}")] {
        let word = shape(&mut cx, &regular, &format!("{first}{second}"));
        assert!(drawn_as_text(&word), "{word:?}");
        let alone = [first, second].map(|part| shape(&mut cx, &regular, part)[0]);
        let is_drawn_alone = |drawn: &Drawn| {
            alone
                .iter()
                .any(|part| (part.font, part.glyph) == (drawn.font, drawn.glyph))
        };
        assert!(!word.iter().all(is_drawn_alone), "{word:?} and {alone:?}");
        for weights in [[600.0, 400.0], [400.0, 600.0], [500.0, 700.0]] {
            let [first_font, second_font] = weights.map(|weight| at(VARIABLE_FAMILY, weight));
            let parts = [(&first_font, first), (&second_font, second)];
            assert_eq!(shape_parts(&mut cx, &parts), word, "{first}{second} at {weights:?}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_word_beside_one_at_another_weight_keeps_its_joined_letters() {
    let (_, mut cx) = app(&[VARIABLE, KANA_TEXT, LONG_VOWEL_TEXT, JOINED_TEXT]);
    let joined = font(JOINED_FAMILY);
    // another font has the second letter
    let word = "\u{628}\u{67E}";
    let alone = shape(&mut cx, &joined, word);
    let beh = |line: &[Drawn], byte| line.iter().find(|glyph| glyph.byte == byte).map(|glyph| glyph.glyph);
    assert_ne!(beh(&alone, 0), beh(&shape(&mut cx, &joined, "\u{628}"), 0), "{alone:?}");
    let bold = at(VARIABLE_FAMILY, 700.0);
    let line = shape_parts(&mut cx, &[(&bold, "\u{30B5} "), (&joined, word)]);
    assert_eq!(beh(&line, 4), beh(&alone, 0), "{line:?}");
}

/// The shaper joins a letter and its mark to one glyph, and draws nothing for a selector that the font does not have.
#[test]
fn a_configured_font_keeps_a_cluster_with_a_mark_or_a_selector_at_each_weight() {
    let (_, mut cx) = app(&[VARIABLE, KANA_TEXT, PRECOMPOSED_TEXT]);
    let configured = cx.text_system().resolve_font(&font(PRECOMPOSED_FAMILY));
    for (cluster, base) in [("\u{304B}\u{3099}", "\u{304C}"), ("\u{845B}\u{E0100}", "\u{845B}")] {
        for weight in [400.0, 600.0, 700.0] {
            let font = with_fallback(at(VARIABLE_FAMILY, weight), PRECOMPOSED_FAMILY);
            let drawn = shape(&mut cx, &font, cluster);
            assert_eq!(drawn[0], shape(&mut cx, &font, base)[0], "{cluster} at {weight}");
            assert!(
                drawn.iter().all(|glyph| glyph.font == configured),
                "{cluster} at {weight}: {drawn:?}"
            );
        }
    }
}

/// A family of the config gives its face nearest to the text.
#[test]
fn the_text_form_of_an_emoji_keeps_its_fallback_font_at_each_weight_of_a_variable_font() {
    let heart = "\u{2764}\u{FE0E}";
    for (faces, family, drawn_weights) in [
        (&[VARIABLE, OTHER_TEXT, EMOJI_BOLD_TEXT], None, [400.0; 3]),
        (&[VARIABLE, TONELESS_TEXT, BOLD_HEART_TEXT], None, [400.0; 3]),
        (
            &[VARIABLE, TONELESS_TEXT, BOLD_HEART_TEXT],
            Some(TONELESS_TEXT_FAMILY),
            [400.0, 700.0, 700.0],
        ),
    ] {
        let (system, mut cx) = app(faces);
        for (weight, drawn_weight) in [400.0, 600.0, 700.0].into_iter().zip(drawn_weights) {
            let font = at(VARIABLE_FAMILY, weight);
            let font = match family {
                Some(family) => with_fallback(font, family),
                None => font,
            };
            let drawn = shape(&mut cx, &font, heart);
            assert!(!drawn.is_empty() && drawn[0].glyph != 0, "{font:?}: {drawn:?}");
            let (reported, _) = system.font_weight_and_style(drawn[0].font).unwrap();
            assert_eq!(reported, FontWeight(drawn_weight), "{font:?}");
        }
    }
}

#[test]
fn an_emoji_is_the_same_in_each_weight_of_a_variable_font() {
    let (_, mut cx) = app(&[VARIABLE, COLOR]);
    for emoji in ["\u{1F600}", "\u{2764}\u{FE0F}"] {
        let regular = shape(&mut cx, &at(VARIABLE_FAMILY, 400.0), emoji);
        assert!(drawn_in_color(&regular), "{regular:?}");
        let bold = shape(&mut cx, &at(VARIABLE_FAMILY, 700.0), emoji);
        assert_eq!(bold, regular);
    }
}

/// Ghostty gets the bold instance of a variable font from fontconfig (`discover` in `src/font/discovery.zig`).
#[test]
fn the_bold_text_of_the_terminal_is_bold_and_leaves_the_cell_as_it_is() {
    let (system, mut cx) = app(&[VARIABLE]);
    let config = ghostty_config::Font {
        family: vec![VARIABLE_FAMILY.to_owned()],
        ..Default::default()
    };
    let fonts = Fonts::of(&config, cx.text_system());
    for (font, weight) in [
        (&fonts.regular, 400.0),
        (&fonts.italic, 400.0),
        (&fonts.bold, 700.0),
        (&fonts.bold_italic, 700.0),
    ] {
        let glyph = shape(&mut cx, font, "m")[0];
        let (reported, _) = system.font_weight_and_style(glyph.font).unwrap();
        assert_eq!(reported, FontWeight(weight));
        assert_width(&layout(&mut cx, font, "m"), &[weight]);
    }
    let text = cx.text_system();
    let cell = metrics::cell_metrics(text, text.resolve_font(&fonts.regular), 12.0, 1.0);
    // 600 wide, 800 up and 200 down, at 16 px
    assert_eq!((cell.cell_width, cell.cell_height), (10, 16));
}
