/// An image that the pane's terminal holds, in the size that placements count in: its pixels can come scaled down.
public struct TerminalImage: Hashable, Sendable {
    /// What names its pixels.
    public let key: ImageKey
    /// Its size.
    public let size: PixelPair

    /// The image `key`, `size` large.
    public init(key: ImageKey, size: PixelPair) {
        self.key = key
        self.size = size
    }
}
