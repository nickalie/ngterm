/// What names the pixels of an image: new pixels under an old ``id`` have another ``generation``.
public struct ImageKey: Hashable, Sendable {
    /// The image's id.
    public let id: UInt32
    /// Which pixels it has.
    public let generation: UInt64

    /// The pixels `generation` of the image `id`.
    public init(id: UInt32, generation: UInt64) {
        self.id = id
        self.generation = generation
    }
}
