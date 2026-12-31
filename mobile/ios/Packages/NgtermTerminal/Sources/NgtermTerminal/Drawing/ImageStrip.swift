/// The part of a screen's images that one row draws.
internal struct ImageStrip {
    /// The row.
    internal let row: Int
    /// The columns of the grid.
    internal let columns: Int
    /// The size of a cell in the pixels that the placements are in.
    internal let cell: PixelPair
    /// The placements on the row, bottom to top.
    internal let placements: [ImagePlacement]

    /// The strip of `images` on row `row` of a grid of `columns`.
    internal init(row: Int, columns: Int, images: ImageRows) {
        self.row = row
        self.columns = columns
        cell = images.cell
        placements = images.placements(on: row)
    }
}
