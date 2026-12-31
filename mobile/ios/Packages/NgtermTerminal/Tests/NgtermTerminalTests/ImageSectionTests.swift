import Foundation
import NgtermTerminal
import Testing

/// The images of a row buffer against the Rust writer's golden fixture, as Android's `RowBufferReaderTest` reads them.
///
/// The fixture is crates/ngterm-mobile/tests/fixtures/images-golden.bin, the screen rows/tests.rs's `IMAGES` draws on a
/// 12 × 4 grid, which build-ios.sh copies into NgtermCore's Generated/Fixtures/.
@Suite("the images of a row buffer")
internal struct ImageSectionTests {
    private static let imageBytes = 20
    private static let placementBytes = 45
    // the cell, the two counts, four images and four placements
    private static let sectionBytes = 16 + 4 * imageBytes + 4 * placementBytes
    private static let fixtures = URL(filePath: #filePath)
        .deletingLastPathComponent()  // ImageSectionTests.swift
        .deletingLastPathComponent()  // NgtermTerminalTests
        .deletingLastPathComponent()  // Tests
        .deletingLastPathComponent()  // NgtermTerminal
        .appending(path: "NgtermCore/Generated/Fixtures")

    private let golden: Data

    internal init() throws {
        golden = try Data(contentsOf: Self.fixtures.appending(path: "images-golden.bin"))
    }

    @Test("it reads the golden fixture's cell and images, those with a placement each once")
    internal func images() throws {
        let frame = try RowBufferReader.read(golden)
        #expect(frame.header.full)
        let images = try #require(frame.images)
        #expect(images.cell == PixelPair(across: 8, down: 16))
        #expect(images.images.map(\.key.id) == [1, 2, 4, 3])
        #expect(images.images.map(\.key.generation) == [1, 2, 4, 3])
        #expect(images.images[0].size == PixelPair(across: 2, down: 1))
        #expect(images.shown == images.images)
    }

    @Test("it reads the golden fixture's placements: layers, a part of an image, an offset, a row over the top")
    internal func placements() throws {
        let images = try #require(try RowBufferReader.read(golden).images)
        let listed = images.images
        let none = PixelPair(across: 0, down: 0)
        let dot = PixelPair(across: 1, down: 1)
        let whole = (origin: none, size: PixelPair(across: 2, down: 1))
        #expect(
            images.placements == [
                ImagePlacement(
                    listed[0],
                    layer: .belowGrounds,
                    cell: (0, 0),
                    target: (none, PixelPair(across: 16, down: 32)),
                    source: whole
                ),
                ImagePlacement(
                    listed[1],
                    layer: .belowText,
                    cell: (3, 1),
                    target: (PixelPair(across: 3, down: 5), PixelPair(across: 13, down: 11)),
                    source: (PixelPair(across: 1, down: 0), dot)
                ),
                ImagePlacement(
                    listed[2],
                    layer: .belowText,
                    cell: (0, 3),
                    target: (PixelPair(across: 0, down: 4), PixelPair(across: 8, down: 8)),
                    source: (none, dot)
                ),
                ImagePlacement(
                    listed[3],
                    layer: .aboveText,
                    cell: (0, -1),
                    target: (none, PixelPair(across: 16, down: 48)),
                    source: whole
                ),
            ]
        )
    }

    @Test("a frame without the flag brings no images")
    internal func noImages() throws {
        let rows = try Data(contentsOf: Self.fixtures.appending(path: "rows-golden.bin"))
        #expect(try RowBufferReader.read(rows).images == nil)
    }

    @Test("a section cut anywhere is refused")
    internal func cutShort() {
        for length in (golden.count - Self.sectionBytes)..<golden.count {
            #expect(throws: MalformedFrame.cutShort) { try RowBufferReader.read(Data(golden.prefix(length))) }
        }
    }

    @Test("a count of more records than follow is refused before room is made for them")
    internal func hugeCounts() {
        let start = golden.count - Self.sectionBytes
        for count in [start + 8, start + 12 + 4 * Self.imageBytes] {
            var bytes = golden
            bytes.replaceSubrange(count..<(count + 4), with: [0xFF, 0xFF, 0xFF, 0xFF])
            #expect(throws: MalformedFrame.cutShort) { try RowBufferReader.read(bytes) }
        }
    }

    @Test("a placement of an image that the section does not list is refused")
    internal func unknownImage() {
        var bytes = golden
        bytes[golden.count - Self.placementBytes] = 9
        #expect(throws: MalformedFrame.unknownImage) { try RowBufferReader.read(bytes) }
        #expect(MalformedFrame.unknownImage.description == "a placement of no image")
    }

    @Test("a layer of a later version draws above the text, and a length can be any number")
    internal func otherValues() throws {
        var bytes = golden
        bytes[golden.count - Self.placementBytes + 4] = 7
        bytes.replaceSubrange((golden.count - 4)..<golden.count, with: [0xFF, 0xFF, 0xFF, 0xFF])
        let last = try #require(try RowBufferReader.read(bytes).images?.placements.last)
        #expect(last.layer == .aboveText)
        #expect(last.sourceSize.down == Int(UInt32.max))
    }
}
