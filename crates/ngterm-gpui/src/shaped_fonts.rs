//! What the tests read back of the fonts of a window's text.

use std::sync::Mutex;

use gpui_kit::{Bounds, Font, FontWeight, NoopTextSystem, Pixels, VisualTestContext};
use unicode_segmentation::UnicodeSegmentation as _;

/// GPUI's test text system, keeping the lines it shapes with the font of each run.
#[derive(Default)]
pub(crate) struct ShapedFonts {
    fonts: Mutex<Vec<Font>>,
    shaped: Mutex<Vec<(String, Font)>>,
    installed: Vec<String>,
    /// The one of `installed` that has letters in its bold face alone.
    bold_only: Option<String>,
}

impl ShapedFonts {
    /// With the families `bold_only`, which has letters in its bold face alone, and `family` installed.
    pub(crate) fn with_bold_only(bold_only: &str, family: &str) -> Self {
        let mut installed = vec![bold_only.to_owned(), family.to_owned()];
        installed.sort_unstable();
        Self {
            installed,
            bold_only: Some(bold_only.to_owned()),
            ..Self::default()
        }
    }

    /// The lines shaped since the last call, in any font.
    pub(crate) fn lines(&self) -> Vec<String> {
        let shaped = std::mem::take(&mut *self.shaped.lock().unwrap());
        shaped.into_iter().map(|(line, _)| line).collect()
    }

    /// The lines shaped since the last call, each with its font.
    pub(crate) fn lines_and_fonts(&self) -> Vec<(String, Font)> {
        std::mem::take(&mut *self.shaped.lock().unwrap())
    }

    /// The family and the weight of each font that `names` were shaped in since the last call. It also clears GPUI's
    /// layout cache, which would keep a line that is still drawn in an old font from being shaped again.
    pub(crate) fn take(&self, names: &[&str], cx: &mut VisualTestContext) -> Vec<(String, String, FontWeight)> {
        cx.update(|_, cx| cx.text_system().add_fonts(Vec::new())).unwrap();
        let shaped = std::mem::take(&mut *self.shaped.lock().unwrap()).into_iter();
        shaped
            .filter(|(line, _)| names.contains(&line.as_str()))
            .map(|(line, font)| (line, font.family.to_string(), font.weight))
            .collect()
    }
}

/// Puts the vowel sign U+093F before the rest of its cluster and keeps its own index, as `CoreText` does. `glyphs` has
/// one glyph for each character of `text`.
fn draw_signs_first(text: &str, glyphs: &mut [gpui_kit::ShapedGlyph]) {
    let mut rest = glyphs;
    for cluster in text.graphemes(true) {
        let (glyphs, after) = rest.split_at_mut(cluster.chars().count());
        rest = after;
        if cluster.ends_with('\u{93f}') {
            let positions: Vec<_> = glyphs.iter().map(|glyph| glyph.position).collect();
            glyphs.rotate_right(1);
            for (glyph, position) in glyphs.iter_mut().zip(positions) {
                glyph.position = position;
            }
        }
    }
}

impl gpui_kit::PlatformTextSystem for ShapedFonts {
    fn add_fonts(&self, fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui_kit::Result<()> {
        NoopTextSystem.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        self.installed.clone()
    }

    fn font_has_char(&self, font: &Font, _: char) -> bool {
        font.weight == FontWeight::BOLD || self.bold_only.as_deref() != Some(font.family.as_ref())
    }

    fn font_id(&self, descriptor: &Font) -> gpui_kit::Result<gpui_kit::FontId> {
        let mut fonts = self.fonts.lock().unwrap();
        fonts.push(descriptor.clone());
        Ok(gpui_kit::FontId(fonts.len() - 1))
    }

    fn font_metrics(&self, font: gpui_kit::FontId) -> gpui_kit::FontMetrics {
        NoopTextSystem.font_metrics(font)
    }

    fn typographic_bounds(&self, font: gpui_kit::FontId, glyph: gpui_kit::GlyphId) -> gpui_kit::Result<Bounds<f32>> {
        NoopTextSystem.typographic_bounds(font, glyph)
    }

    fn advance(&self, font: gpui_kit::FontId, glyph: gpui_kit::GlyphId) -> gpui_kit::Result<gpui_kit::Size<f32>> {
        NoopTextSystem.advance(font, glyph)
    }

    fn glyph_for_char(&self, font: gpui_kit::FontId, ch: char) -> Option<gpui_kit::GlyphId> {
        NoopTextSystem.glyph_for_char(font, ch)
    }

    fn glyph_raster_bounds(
        &self,
        params: &gpui_kit::RenderGlyphParams,
    ) -> gpui_kit::Result<Bounds<gpui_kit::DevicePixels>> {
        NoopTextSystem.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &gpui_kit::RenderGlyphParams,
        bounds: Bounds<gpui_kit::DevicePixels>,
    ) -> gpui_kit::Result<(gpui_kit::Size<gpui_kit::DevicePixels>, Vec<u8>)> {
        NoopTextSystem.rasterize_glyph(params, bounds)
    }

    fn layout_line(&self, text: &str, size: Pixels, runs: &[gpui_kit::FontRun]) -> gpui_kit::LineLayout {
        let fonts = self.fonts.lock().unwrap();
        let mut shaped = self.shaped.lock().unwrap();
        for run in runs {
            let line = (text.to_owned(), fonts[run.font_id.0].clone());
            if !shaped.contains(&line) {
                shaped.push(line);
            }
        }
        let mut layout = NoopTextSystem.layout_line(text, size, runs);
        // Arabic letters join: a word is narrower than its letters one by one
        if text.chars().nth(1).is_some() && text.chars().all(|c| ('\u{600}'..='\u{6ff}').contains(&c)) {
            layout.width *= 0.4;
        }
        for run in &mut layout.runs {
            draw_signs_first(text, &mut run.glyphs);
        }
        layout
    }

    fn recommended_rendering_mode(&self, font: gpui_kit::FontId, size: Pixels) -> gpui_kit::TextRenderingMode {
        NoopTextSystem.recommended_rendering_mode(font, size)
    }
}
