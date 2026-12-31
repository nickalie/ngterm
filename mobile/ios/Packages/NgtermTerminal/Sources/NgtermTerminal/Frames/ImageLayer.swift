/// Where an image is drawn: Ghostty's three layers.
public enum ImageLayer: UInt8, Sendable {
    /// Above the text.
    case aboveText = 2
    /// Below the cells' own grounds.
    case belowGrounds = 0
    /// Below the text, over the grounds.
    case belowText = 1
}
