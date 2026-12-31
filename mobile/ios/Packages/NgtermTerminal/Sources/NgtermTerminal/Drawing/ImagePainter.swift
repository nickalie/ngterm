import CoreGraphics

/// Draws one layer of a row's images, each on its cells (mobile/android's `ImagePainter`).
///
/// The placements are in the pixels of the terminal's cell, so they are scaled to the view's own. Each row an image
/// crosses draws its strip of it, cut at the edges of the row and of the grid: the strips meet, since rows are whole
/// pixels apart.
internal struct ImagePainter {
    /// The font whose cells the images stand on.
    internal let font: TerminalFont

    // the part of `pixels` that `placement` shows: they can be fewer than the image's listed size
    private static func part(of placement: ImagePlacement, in pixels: CGImage) -> CGImage? {
        let listed = placement.image.size
        guard listed.across > 0, listed.down > 0 else {
            return nil
        }
        let across = CGFloat(pixels.width) / CGFloat(listed.across)
        let down = CGFloat(pixels.height) / CGFloat(listed.down)
        let origin = placement.sourceOrigin
        let size = placement.sourceSize
        let left = (CGFloat(origin.across) * across).rounded(.down)
        let top = (CGFloat(origin.down) * down).rounded(.down)
        let right = (CGFloat(origin.across + size.across) * across).rounded(.up)
        let bottom = (CGFloat(origin.down + size.down) * down).rounded(.up)
        return pixels.cropping(to: CGRect(x: left, y: top, width: right - left, height: bottom - top))
    }

    /// Draws the placements of `layer` on `strip`, its row's top left at the origin (y down), those that `pixels` has
    /// nothing for left out.
    internal func draw(
        _ layer: ImageLayer,
        of strip: ImageStrip,
        in context: CGContext,
        pixels: (TerminalImage) -> CGImage?
    ) {
        for placement in strip.placements where placement.layer == layer {
            guard let held = pixels(placement.image), let part = Self.part(of: placement, in: held) else {
                continue
            }
            let area = ImageArea(of: placement, cell: strip.cell)
            context.saveGState()
            context.clip(to: CGRect(x: 0, y: 0, width: font.left(strip.columns), height: font.cellHeight))
            context.interpolationQuality = .medium
            // an edge between two pixels stays hard, so images side by side show no seam
            context.setShouldAntialias(false)
            // the context is y down, and an image draws y up: it stands on its bottom edge
            context.translateBy(
                x: CGFloat(area.left) * font.cellWidth,
                y: CGFloat(area.bottom) * font.cellHeight - font.top(strip.row)
            )
            context.scaleBy(x: 1, y: -1)
            let size = CGSize(
                width: CGFloat(area.width) * font.cellWidth,
                height: CGFloat(area.height) * font.cellHeight
            )
            context.draw(part, in: CGRect(origin: .zero, size: size))
            context.restoreGState()
        }
    }
}
