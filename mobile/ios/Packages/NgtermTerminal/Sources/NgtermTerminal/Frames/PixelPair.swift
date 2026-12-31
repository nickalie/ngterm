/// A size or a place in pixels.
public struct PixelPair: Hashable, Sendable {
    /// How far it goes to the right.
    public let across: Int
    /// How far it goes down.
    public let down: Int

    /// `across` to the right and `down` from there.
    public init(across: Int, down: Int) {
        self.across = across
        self.down = down
    }
}
