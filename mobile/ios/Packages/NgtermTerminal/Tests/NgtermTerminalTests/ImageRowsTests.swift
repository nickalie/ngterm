import Foundation
import NgtermCoreFakes
import Testing

@testable import NgtermTerminal

/// Which rows of a screen the images change, so a frame draws those and no other.
@Suite("the rows of a screen's images")
internal struct ImageRowsTests {
    private static let image = FakeImage(id: 1, width: 1, height: 1)

    // a frame of 10 × 8 cells whose image is `rows` rows tall from row `row`, and `offset` pixels lower
    private static func frame(
        seq: UInt64,
        row: Int32,
        rows: UInt32,
        full: Bool = false,
        offset: UInt32 = 0
    ) -> RowBufferWriter {
        let place = FakePlacement(image, layer: 1, cell: (0, row), size: (10, rows * 20), offset: (0, offset))
        return RowBufferWriter(columns: 10, rows: 8, seq: seq, full: full, cursor: nil)
            .images(cell: (10, 20), held: [image], placements: [place])
    }

    private static func changes(_ screen: inout TerminalScreen, _ writer: RowBufferWriter) throws -> [Int] {
        Array(screen.apply(try RowBufferReader.read(writer.bytes())))
    }

    private static func bare(seq: UInt64, full: Bool = false) -> RowBufferWriter {
        RowBufferWriter(columns: 10, rows: 8, seq: seq, full: full, cursor: nil)
    }

    @Test("an image that comes, moves and goes draws the rows it reached and the rows it left")
    internal func moves() throws {
        var screen = TerminalScreen()
        _ = try Self.changes(&screen, Self.bare(seq: 1, full: true))
        #expect(try Self.changes(&screen, Self.frame(seq: 2, row: 1, rows: 2)) == [1, 2])
        #expect(try Self.changes(&screen, Self.frame(seq: 3, row: 4, rows: 2)) == [1, 2, 4, 5])
        #expect(try Self.changes(&screen, Self.frame(seq: 4, row: 4, rows: 2, offset: 1)) == [4, 5, 6])
        #expect(try Self.changes(&screen, Self.frame(seq: 5, row: -1, rows: 2)) == [0, 4, 5, 6], "over the top edge")
        let gone = Self.bare(seq: 6).images(cell: (10, 20), held: [Self.image], placements: [])
        #expect(try Self.changes(&screen, gone) == [0])
        #expect(screen.images.images.count == 1, "scrolled off, and still held")
    }

    @Test("a frame that brings no images keeps them and draws none of their rows")
    internal func kept() throws {
        var screen = TerminalScreen()
        _ = try Self.changes(&screen, Self.frame(seq: 1, row: 1, rows: 2, full: true))
        let before = screen.images
        #expect(try Self.changes(&screen, Self.bare(seq: 2).text(6, "text")) == [6])
        #expect(screen.images == before)
        #expect(try Self.changes(&screen, Self.frame(seq: 3, row: 1, rows: 2)).isEmpty, "the same images again")
        _ = try Self.changes(&screen, Self.bare(seq: 4, full: true))
        #expect(screen.images == .empty, "a full frame with none has none")
        #expect(screen.imageRows.placements(on: 1).isEmpty)
    }

    @Test("a new grid keeps the images that a partial frame does not bring, on the rows it has")
    internal func newGrid() throws {
        var screen = TerminalScreen()
        _ = try Self.changes(&screen, Self.frame(seq: 1, row: 1, rows: 4, full: true))
        let before = screen.images
        _ = try Self.changes(&screen, RowBufferWriter(columns: 10, rows: 3, seq: 2, full: false, cursor: nil))
        #expect(screen.images == before)
        #expect(screen.imageRows.placements(on: 2).count == 1)
        #expect(screen.imageRows.placements(on: 3).isEmpty, "a row past the grid")
    }

    @Test("another cell of the terminal draws every row of an image, also one that did not move")
    internal func otherCell() throws {
        var screen = TerminalScreen()
        _ = try Self.changes(&screen, Self.frame(seq: 1, row: 1, rows: 2, full: true))
        let place = FakePlacement(Self.image, layer: 1, cell: (0, 1), size: (10, 40))
        let next = Self.bare(seq: 2).images(cell: (20, 20), held: [Self.image], placements: [place])
        #expect(try Self.changes(&screen, next) == [1, 2])
    }

    @Test("a flood of images on one row draws a bounded number of them, those on top")
    internal func flood() throws {
        let images = (1...100).map { FakeImage(id: UInt32($0), width: 1, height: 1) }
        let wide = images.map { FakePlacement($0, layer: 2, cell: (0, 0), size: (100, 20)) }
        let shown = ImageRows(try ImageFixtures.screen(images, wide), columns: 10, count: 2).placements(on: 0)
        #expect(shown.map(\.image.key.id) == Array(85...100))
        // an icon in each cell is no flood
        let icons = images.prefix(10).enumerated().map { column, image in
            FakePlacement(image, layer: 1, cell: (Int32(column), 1), size: (10, 20))
        }
        let row = ImageRows(try ImageFixtures.screen(images, icons), columns: 10, count: 2).placements(on: 1)
        #expect(row.count == 10)
    }

    @Test("an image of any size and place that a program names is cut to the grid")
    internal func hugeArea() throws {
        let far = FakePlacement(Self.image, layer: 1, cell: (.max, .max), size: (.max, .max), offset: (.max, .max))
        let near = FakePlacement(Self.image, layer: 1, cell: (.min, .min), size: (.max, .max), offset: (.max, .max))
        let rows = ImageRows(try ImageFixtures.screen([Self.image], [far, near]), columns: 10, count: 2)
        #expect(rows.placements(on: 0).isEmpty)
        let whole = FakePlacement(Self.image, layer: 1, cell: (-1, -1), size: (.max, .max))
        let covered = ImageRows(try ImageFixtures.screen([Self.image], [whole]), columns: 10, count: 2)
        #expect(covered.placements(on: 0).count == 1)
        #expect(covered.placements(on: 1).count == 1)
    }
}
