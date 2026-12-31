/// The images of a screen: the cell that the placements were computed with, every image that the terminal holds, and
/// the placements bottom to top.
public struct ScreenImages: Hashable, Sendable {
    /// A screen with no image.
    public static let empty = Self(cell: PixelPair(across: 0, down: 0), images: [], placements: [])

    /// The size of a cell in the pixels that the placements are in.
    public let cell: PixelPair
    /// The images that the terminal holds, on the screen or not.
    public let images: [TerminalImage]
    /// Where they show, bottom to top.
    public let placements: [ImagePlacement]
    /// The images with a placement, each once.
    public let shown: [TerminalImage]

    /// `images` with `placements` of them on a cell of `cell` pixels.
    public init(cell: PixelPair, images: [TerminalImage], placements: [ImagePlacement]) {
        self.cell = cell
        self.images = images
        self.placements = placements
        var seen: Set<ImageKey> = []
        shown = placements.map(\.image).filter { seen.insert($0.key).inserted }
    }
}
