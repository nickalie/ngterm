/// Reads the images of a packed row buffer: the section that ends it (``RowBufferReader``).
internal enum ImageSection {
    private static let imageBytes = 20
    private static let placementBytes = 45

    /// Decodes the section that `reader` is at.
    ///
    /// - Throws: ``MalformedFrame`` for a section cut short, or a placement of an image that it does not list.
    internal static func read(_ reader: inout ByteReader) throws(MalformedFrame) -> ScreenImages {
        let cell = try pair(&reader)
        let imageCount = try count(of: imageBytes, in: &reader)
        var images: [TerminalImage] = []
        images.reserveCapacity(imageCount)
        for _ in 0..<imageCount {
            let key = ImageKey(id: try reader.u32(), generation: try reader.u64())
            images.append(TerminalImage(key: key, size: try pair(&reader)))
        }
        let placementCount = try count(of: placementBytes, in: &reader)
        var placements: [ImagePlacement] = []
        placements.reserveCapacity(placementCount)
        for _ in 0..<placementCount {
            placements.append(try placement(of: images, in: &reader))
        }
        return ScreenImages(cell: cell, images: images, placements: placements)
    }

    private static func placement(
        of images: [TerminalImage],
        in reader: inout ByteReader
    ) throws(MalformedFrame) -> ImagePlacement {
        let index = Int(try reader.u32())
        guard images.indices.contains(index) else {
            throw MalformedFrame.unknownImage
        }
        let layer = ImageLayer(rawValue: try reader.u8()) ?? .aboveText
        let cell = (column: Int(try reader.number(Int32.self)), row: Int(try reader.number(Int32.self)))
        let target = (offset: try pair(&reader), size: try pair(&reader))
        let source = (origin: try pair(&reader), size: try pair(&reader))
        return ImagePlacement(images[index], layer: layer, cell: cell, target: target, source: source)
    }

    // the number of records of `size` bytes that follow, checked before room is made for them
    private static func count(of size: Int, in reader: inout ByteReader) throws(MalformedFrame) -> Int {
        let count = Int(try reader.u32())
        try reader.need(count * size)
        return count
    }

    private static func pair(_ reader: inout ByteReader) throws(MalformedFrame) -> PixelPair {
        PixelPair(across: Int(try reader.u32()), down: Int(try reader.u32()))
    }
}
