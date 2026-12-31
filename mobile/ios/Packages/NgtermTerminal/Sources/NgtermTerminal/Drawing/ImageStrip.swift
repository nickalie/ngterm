import CoreGraphics

/// The part of a screen's images that one row draws.
internal struct ImageStrip {
    /// The row.
    internal let row: Int
    /// The row's width, in points.
    internal let width: CGFloat
    /// The size of a cell in the pixels that the placements are in.
    internal let cell: PixelPair
    /// The placements on the row, bottom to top.
    internal let placements: [ImagePlacement]

    /// The strip of `images` on row `row`, `width` points wide.
    internal init(row: Int, width: CGFloat, images: ImageRows) {
        self.row = row
        self.width = width
        cell = images.cell
        placements = images.placements(on: row)
    }
}
