import Foundation
import NgtermCoreFakes
import Testing

/// The fakes' row buffer writer against the Rust writer's golden fixtures (crates/ngterm-mobile/tests/fixtures/
/// rows-golden.bin and images-golden.bin, the screens rows/tests.rs's `GOLDEN_BYTES` and `IMAGES` draw on a 12 × 4
/// grid), which build-ios.sh copies into the package's Generated/Fixtures/.
@Suite("the row buffer writer")
internal struct RowBufferWriterTests {
    private static let fixtures = URL(filePath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .appending(path: "Generated/Fixtures")

    @Test("it packs the golden screen byte for byte as the Rust writer does")
    internal func packsTheGoldenScreenAsRustDoes() throws {
        let golden = try Data(contentsOf: Self.fixtures.appending(path: "rows-golden.bin"))
        let cursor = FakeCursor(column: 10, row: 3, style: 1, blinking: true)
        let packed = RowBufferWriter(columns: 12, rows: 4, cursor: cursor)
            .row(
                0,
                FakeRun(0, "bold", attributes: FakeRun.bold, foreground: 0xFF_CC6666),
                FakeRun(4, " "),
                FakeRun(5, "ul", underline: 1, background: 0xFF_010203)
            )
            .row(
                1,
                FakeRun(0, "中", kind: FakeRun.wide),
                FakeRun(2, "e\u{301}", kind: FakeRun.cluster),
                FakeRun(3, "i", attributes: FakeRun.inverse),
                FakeRun(4, "\u{1F44D}\u{1F3FD}", kind: FakeRun.wide | FakeRun.cluster)
            )
            .row(2, FakeRun(0, "wrapping pas"), wrapped: true)
            .text(3, "t the edge")
            .select(0, first: 0, last: 3)
            .bytes()
        #expect(packed == golden)
    }

    @Test("it packs the golden images byte for byte as the Rust writer does")
    internal func packsTheGoldenImagesAsRustDoes() throws {
        let golden = try Data(contentsOf: Self.fixtures.appending(path: "images-golden.bin"))
        let below = FakeImage(id: 1, width: 2, height: 1)
        let part = FakeImage(id: 2, width: 2, height: 1, generation: 2)
        let placeholder = FakeImage(id: 4, width: 1, height: 1, generation: 4)
        let above = FakeImage(id: 3, width: 2, height: 1, generation: 3)
        let packed = RowBufferWriter(columns: 12, rows: 4, cursor: FakeCursor(column: 6, row: 3, blinking: true))
            .row(0, [])
            .row(1, [])
            .row(2, [])
            .text(3, "  text")
            .images(
                cell: (8, 16),
                held: [below, part, placeholder, above],
                placements: [
                    FakePlacement(below, layer: 0, cell: (0, 0), size: (16, 32)),
                    FakePlacement(
                        part,
                        layer: 1,
                        cell: (3, 1),
                        size: (13, 11),
                        offset: (3, 5),
                        source: (origin: (1, 0), size: (1, 1))
                    ),
                    FakePlacement(placeholder, layer: 1, cell: (0, 3), size: (8, 8), offset: (0, 4)),
                    FakePlacement(above, layer: 2, cell: (0, -1), size: (16, 48)),
                ]
            )
            .bytes()
        #expect(packed == golden)
    }

    @Test("a partial, stale frame with no cursor and nothing changed is its header and an empty selection")
    internal func partialStaleFrame() {
        let packed = RowBufferWriter(columns: 2, rows: 1, seq: 7, full: false, cursor: nil, stale: true).bytes()
        let header: [UInt8] = Array("NGRB".utf8) + [1, 0, 2, 0, 7, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 0]
        #expect(packed.count == 42)
        #expect(Array(packed.prefix(header.count)) == header)
        // no cursor: position, style and flags all 0, then no rows and no selected rows
        #expect(packed.suffix(10).allSatisfy { $0 == 0 })
    }
}
