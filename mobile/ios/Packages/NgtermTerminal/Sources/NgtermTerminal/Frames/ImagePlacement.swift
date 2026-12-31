/// One image on the screen: its first cell (negative off the screen), its offset from there and its size in the pixels
/// of ``ScreenImages/cell``, and the part of the image that fills it.
public struct ImagePlacement: Hashable, Sendable {
    /// The image.
    public let image: TerminalImage
    /// Its layer.
    public let layer: ImageLayer
    /// Its first column.
    public let column: Int
    /// Its first row.
    public let row: Int
    /// How far it starts from the corner of that cell.
    public let offset: PixelPair
    /// Its size.
    public let size: PixelPair
    /// Where the part that it shows starts, in the image's own size.
    public let sourceOrigin: PixelPair
    /// The size of that part.
    public let sourceSize: PixelPair

    /// `image` in `layer` from the cell `cell`, over `target`, filled with the part `source` of it.
    public init(
        _ image: TerminalImage,
        layer: ImageLayer,
        cell: (column: Int, row: Int),
        target: (offset: PixelPair, size: PixelPair),
        source: (origin: PixelPair, size: PixelPair)
    ) {
        self.image = image
        self.layer = layer
        column = cell.column
        row = cell.row
        offset = target.offset
        size = target.size
        sourceOrigin = source.origin
        sourceSize = source.size
    }
}
