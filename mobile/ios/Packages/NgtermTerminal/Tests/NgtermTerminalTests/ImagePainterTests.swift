import CoreGraphics
import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermTerminal

/// Where the painter puts the images of a row (mobile/android's `TerminalPainterTest`), read from the pixels it draws.
@Suite("the painter of a row's images")
internal struct ImagePainterTests {
    /// The rows of a screen drawn one below the other, as their layers stand, in a view a column wider than its grid.
    private struct Picture {
        private static let scale: CGFloat = 2

        private let context: CGContext
        private let font = TerminalFont(size: 13)

        init(_ writer: RowBufferWriter, images: [UInt32: PaneImage]) throws {
            var screen = TerminalScreen()
            _ = screen.apply(try RowBufferReader.read(writer.bytes()))
            let size = CGSize(width: font.left(screen.columns + 1), height: font.top(screen.rowCount))
            let height = Int(size.height * Self.scale)
            context = try #require(
                CGContext(
                    data: nil,
                    width: Int((size.width * Self.scale).rounded(.up)),
                    height: height,
                    bitsPerComponent: 8,
                    bytesPerRow: 0,
                    space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                )
            )
            context.translateBy(x: 0, y: CGFloat(height))
            context.scaleBy(x: Self.scale, y: -Self.scale)
            let painter = TerminalPainter(font: font, glyphs: GlyphCache(font: font))
            let look = TerminalLook(selection: 0xFF80_8080, focused: true)
            for row in 0..<screen.rowCount {
                context.saveGState()
                context.translateBy(x: 0, y: font.top(row))
                painter.draw(row: row, of: screen, width: size.width, look: look, in: context) { image in
                    images[image.key.id].flatMap(ImagePixels.init)?.image
                }
                context.restoreGState()
            }
        }

        // the color at `column`, `row` (parts of cells count), as `0xRRGGBBAA`
        func color(_ column: CGFloat, _ row: CGFloat) throws -> UInt32 {
            let bytes = try #require(context.data).assumingMemoryBound(to: UInt8.self)
            let across = Int(column * font.cellWidth * Self.scale)
            let down = Int(row * font.cellHeight * Self.scale)
            let index = down * context.bytesPerRow + across * 4
            return (0..<4).reduce(UInt32(0)) { color, offset in color << 8 | UInt32(bytes[index + offset]) }
        }
    }

    private static let ground: UInt32 = 0x282C_34FF
    private static let text: UInt32 = 0xFFFF_FFFF
    private static let dot = FakeImage(id: 1, width: 1, height: 1)

    private static func writer() -> RowBufferWriter {
        RowBufferWriter(columns: 10, rows: 4, cursor: nil)
    }

    private static func picture(_ placement: FakePlacement, _ image: PaneImage) throws -> Picture {
        try Picture(
            writer().images(cell: (10, 20), held: [placement.image], placements: [placement]),
            images: [placement.image.key.id: image]
        )
    }

    @Test("the layers go below the grounds, below the text and above it")
    internal func layers() throws {
        let images = (1...3).map { FakeImage(id: $0, width: 1, height: 1) }
        let places = images.enumerated().map { index, image in
            FakePlacement(image, layer: UInt8(index), cell: (Int32(index * 3), 0), size: (20, 40))
        }
        // a full block, and a blank cell with a ground of its own in the terminal's own color
        let runs = (0..<3).map { FakeRun($0 * 3, "█ ", background: RowBufferWriter.ghosttyBackground) }
        let picture = try Picture(
            Self.writer().row(0, runs).images(cell: (10, 20), held: images, placements: places),
            images: [
                1: ImageFixtures.solid(1, 1, ImageFixtures.red),
                2: ImageFixtures.solid(1, 1, ImageFixtures.green),
                3: ImageFixtures.solid(1, 1, ImageFixtures.blue),
            ]
        )
        // each on the block, on the ground of its own, and on the row below with neither
        let spots: [(CGFloat, CGFloat)] = [(0.5, 0.5), (1.5, 0.5), (0.5, 1.5)]
        let colors = try (0..<3).map { layer in
            try spots.map { column, row in try picture.color(column + CGFloat(layer * 3), row) }
        }
        #expect(colors[0] == [Self.text, Self.ground, ImageFixtures.red])
        #expect(colors[1] == [Self.text, ImageFixtures.green, ImageFixtures.green])
        #expect(colors[2] == [ImageFixtures.blue, ImageFixtures.blue, ImageFixtures.blue])
    }

    @Test("an image below the text stands over the selection's fill, and one below the grounds under it")
    internal func selection() throws {
        let images = (1...2).map { FakeImage(id: $0, width: 1, height: 1) }
        let places = images.enumerated().map { index, image in
            FakePlacement(image, layer: UInt8(index), cell: (Int32(index * 3), 0), size: (20, 20))
        }
        let picture = try Picture(
            Self.writer().select(0, first: 0, last: 9).images(cell: (10, 20), held: images, placements: places),
            images: [
                1: ImageFixtures.solid(1, 1, ImageFixtures.red),
                2: ImageFixtures.solid(1, 1, ImageFixtures.green),
            ]
        )
        #expect(try picture.color(0.5, 0.5) == 0x8080_80FF)
        #expect(try picture.color(3.5, 0.5) == ImageFixtures.green)
    }

    @Test("an image is scaled from the terminal's cell to the view's, moved by its offset, and starts over the top")
    internal func scale() throws {
        // from a cell and a half to two and a half across, down to one and a half
        let place = FakePlacement(Self.dot, layer: 1, cell: (1, -1), size: (10, 40), offset: (5, 10))
        let picture = try Self.picture(place, ImageFixtures.solid(1, 1, ImageFixtures.red))
        let across = try [1.4, 1.6, 2.4, 2.6].map { try picture.color($0, 0.5) }
        #expect(across == [Self.ground, ImageFixtures.red, ImageFixtures.red, Self.ground])
        let down = try [0.1, 0.9, 1.1, 1.4, 1.6].map { try picture.color(2, $0) }
        #expect(down == Array(repeating: ImageFixtures.red, count: 4) + [Self.ground])
    }

    @Test("an image is cut at the edges of the grid, also when the view is wider")
    internal func edges() throws {
        let place = FakePlacement(Self.dot, layer: 1, cell: (9, 3), size: (90, 90))
        let picture = try Self.picture(place, ImageFixtures.solid(1, 1, ImageFixtures.red))
        #expect(try picture.color(9.5, 3.5) == ImageFixtures.red)
        #expect(try picture.color(10.5, 3.5) == Self.ground)
    }

    @Test("a ground in the terminal's own color draws nothing on a row with no image below it")
    internal func ownGround() throws {
        // the second run starts between two pixels: a fill there would blend into the ground of the first
        let blue: UInt32 = 0xFF00_00FF
        let plain = Self.writer().row(0, FakeRun(0, " ", background: blue))
        let own = Self.writer().row(
            0,
            FakeRun(0, " ", background: blue),
            FakeRun(1, " ", background: RowBufferWriter.ghosttyBackground)
        )
        let edge = TerminalFont(size: 13).cellWidth
        #expect((edge * 2).truncatingRemainder(dividingBy: 1) != 0, "the edge is between two pixels")
        let expected = try Picture(plain, images: [:]).color(1, 0.5)
        #expect(try Picture(own, images: [:]).color(1, 0.5) == expected)
    }

    @Test("an image stands upright over the rows it crosses")
    internal func upright() throws {
        // red over blue, each two rows tall
        let image = FakeImage(id: 1, width: 1, height: 2)
        let pixels = ImageFixtures.image(1, 2) { _, row in row == 0 ? ImageFixtures.red : ImageFixtures.blue }
        let picture = try Self.picture(FakePlacement(image, layer: 1, cell: (0, 0), size: (40, 80)), pixels)
        #expect(try picture.color(1, 0.2) == ImageFixtures.red)
        #expect(try picture.color(1, 3.8) == ImageFixtures.blue)
    }

    @Test("only the part asked for shows, also of an image that came smaller than its listed size")
    internal func parts() throws {
        // 8 × 4 as listed, its right half blue, handed out at half the size
        let image = FakeImage(id: 1, width: 8, height: 4)
        let pixels = ImageFixtures.image(4, 2) { column, _ in column < 2 ? ImageFixtures.red : ImageFixtures.blue }
        let sources: [(origin: FakePlacement.Pixels, size: FakePlacement.Pixels)] = [
            ((0, 0), (8, 4)), ((0, 0), (4, 4)), ((4, 0), (4, 4)),
        ]
        let halves = try sources.map { source in
            let place = FakePlacement(image, layer: 2, cell: (0, 0), size: (80, 40), source: source)
            let picture = try Self.picture(place, pixels)
            return [try picture.color(0.5, 1), try picture.color(7.5, 1)]
        }
        #expect(halves[0] == [ImageFixtures.red, ImageFixtures.blue])
        #expect(halves[1] == [ImageFixtures.red, ImageFixtures.red])
        #expect(halves[2] == [ImageFixtures.blue, ImageFixtures.blue])
    }

    @Test("a part outside its image, and an image listed with no size, draw nothing")
    internal func noPart() throws {
        let outside = FakePlacement(
            Self.dot,
            layer: 2,
            cell: (0, 0),
            size: (40, 40),
            source: (origin: (5, 5), size: (1, 1))
        )
        let red = ImageFixtures.solid(1, 1, ImageFixtures.red)
        #expect(try Self.picture(outside, red).color(1, 1) == Self.ground)
        let flat = FakePlacement(FakeImage(id: 1, width: 0, height: 0), layer: 2, cell: (0, 0), size: (40, 40))
        #expect(try Self.picture(flat, red).color(1, 1) == Self.ground)
    }
}
