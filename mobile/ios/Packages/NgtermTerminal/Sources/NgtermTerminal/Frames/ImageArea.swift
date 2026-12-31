/// Where a placement is on the grid, in cells and parts of cells: the same place at any size of the view's own cell.
internal struct ImageArea: Equatable {
    /// Its left edge.
    internal let left: Double
    /// Its top edge.
    internal let top: Double
    /// Its width.
    internal let width: Double
    /// Its height.
    internal let height: Double

    /// Its right edge.
    internal var right: Double {
        left + width
    }

    /// Its bottom edge.
    internal var bottom: Double {
        top + height
    }

    /// The area of `placement`, whose pixels are those of a cell of `cell` pixels.
    internal init(of placement: ImagePlacement, cell: PixelPair) {
        let across = Double(max(cell.across, 1))
        let down = Double(max(cell.down, 1))
        left = Double(placement.column) + Double(placement.offset.across) / across
        top = Double(placement.row) + Double(placement.offset.down) / down
        width = Double(placement.size.across) / across
        height = Double(placement.size.down) / down
    }
}
