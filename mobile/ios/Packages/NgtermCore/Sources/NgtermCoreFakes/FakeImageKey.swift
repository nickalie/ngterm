#if NGTERM_FAKES
    /// What names the pixels of an image of a ``FakePane``: its id, and which pixels under that id.
    public struct FakeImageKey: Hashable, Sendable {
        /// The image's id.
        public let id: UInt32
        /// Its generation: new pixels under an old id have another.
        public let generation: UInt64

        /// The key of the pixels `generation` of the image `id`.
        public init(id: UInt32, generation: UInt64) {
            self.id = id
            self.generation = generation
        }
    }
#endif
