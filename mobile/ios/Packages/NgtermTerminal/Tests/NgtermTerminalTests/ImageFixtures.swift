import CoreGraphics
import Foundation
import NgtermCore
import NgtermCoreFakes

@testable import NgtermTerminal

/// Images for the terminal's tests, and what a drawing of them shows.
internal enum ImageFixtures {
    /// Colors as `0xRRGGBBAA`.
    internal static let red: UInt32 = 0xFF00_00FF
    internal static let green: UInt32 = 0x00FF_00FF
    internal static let blue: UInt32 = 0x0000_FFFF
    private static let cell: FakePlacement.Pixels = (10, 20)
    private static let columns = 4
    private static let rows = 2

    /// An image of `width` × `height` pixels as the core hands it out, each pixel (`0xRRGGBBAA`, premultiplied) from
    /// `color`, given its column and row.
    internal static func image(_ width: Int, _ height: Int, color: (Int, Int) -> UInt32) -> PaneImage {
        var pixels = Data(capacity: width * height * ImagePixels.pixelBytes)
        for index in 0..<(width * height) {
            withUnsafeBytes(of: color(index % width, index / width).bigEndian) { pixels.append(contentsOf: $0) }
        }
        return PaneImage(width: UInt32(width), height: UInt32(height), pixels: pixels)
    }

    /// An image of `width` × `height` pixels all in `color`.
    internal static func solid(_ width: Int, _ height: Int, _ color: UInt32) -> PaneImage {
        image(width, height) { _, _ in color }
    }

    /// The images of a frame that lists `held`, with `placements` of them on a cell of 10 × 20 pixels.
    internal static func screen(_ held: [FakeImage], _ placements: [FakePlacement]) throws -> ScreenImages {
        let frame = RowBufferWriter(columns: columns, rows: rows).images(cell: cell, held: held, placements: placements)
        return try RowBufferReader.read(frame.bytes()).images ?? .empty
    }
}
