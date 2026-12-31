#if NGTERM_FAKES
    /// Where a ``RowBufferWriter`` frame shows an image, in pixels of the frame's cell.
    public struct FakePlacement: Sendable {
        /// Two lengths in pixels.
        public typealias Pixels = (width: UInt32, height: UInt32)

        /// The image.
        public let image: FakeImage
        /// Its layer: 0 below the cells' grounds, 1 below the text, 2 above it.
        public let layer: UInt8
        /// Its first column, negative off the screen.
        public let column: Int32
        /// Its first row, negative off the screen.
        public let row: Int32
        /// How far it starts from the corner of that cell.
        public let offset: Pixels
        /// Its size.
        public let size: Pixels
        /// Where the part of the image that it shows starts, in the image's own pixels.
        public let sourceOrigin: Pixels
        /// The size of that part.
        public let sourceSize: Pixels

        /// `image` in `layer` from the cell at `cell`, `size` large and `offset` from there; it shows the part
        /// `source` of the image, the whole of it when `nil`.
        public init(
            _ image: FakeImage,
            layer: UInt8,
            cell: (column: Int32, row: Int32),
            size: Pixels,
            offset: Pixels = (0, 0),
            source: (origin: Pixels, size: Pixels)? = nil
        ) {
            self.image = image
            self.layer = layer
            column = cell.column
            row = cell.row
            self.offset = offset
            self.size = size
            sourceOrigin = source?.origin ?? (0, 0)
            sourceSize = source?.size ?? (image.width, image.height)
        }
    }
#endif
