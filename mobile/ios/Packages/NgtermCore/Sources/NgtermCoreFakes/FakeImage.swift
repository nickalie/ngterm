#if NGTERM_FAKES
    /// An image of a ``RowBufferWriter`` frame, as the terminal holds it.
    public struct FakeImage: Hashable, Sendable {
        /// What names its pixels.
        public let key: FakeImageKey
        /// Its width, in pixels.
        public let width: UInt32
        /// Its height, in pixels.
        public let height: UInt32

        /// The image `id` of `width` × `height` pixels, those of `generation`.
        public init(id: UInt32, width: UInt32, height: UInt32, generation: UInt64 = 1) {
            key = FakeImageKey(id: id, generation: generation)
            self.width = width
            self.height = height
        }
    }
#endif
