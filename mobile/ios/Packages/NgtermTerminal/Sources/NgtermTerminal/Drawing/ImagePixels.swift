import CoreGraphics
import Foundation
import NgtermCore

/// The pixels of an image, ready to draw.
///
/// A `CGImage` never changes once made, so any thread may hold it.
internal struct ImagePixels: @unchecked Sendable {
    /// The bytes of one pixel: red, green, blue and alpha.
    internal static let pixelBytes = 4
    /// The most pixels that the core hands out for one image (images.rs's `MAX_PIXELS`).
    internal static let mostPixels = 4_194_304
    // the longest side that it hands out (images.rs's `MAX_SIDE`)
    private static let mostSide = 4_096
    private static let channelBits = 8

    /// The image.
    internal let image: CGImage

    /// The memory it takes.
    internal var bytes: Int {
        image.bytesPerRow * image.height
    }

    /// The pixels that the core handed out; `nil` when they do not fit their size.
    internal init?(_ handed: PaneImage) {
        let width = Int(handed.width)
        let height = Int(handed.height)
        let rowBytes = width * Self.pixelBytes
        guard rowBytes > 0, height > 0, handed.pixels.count.isMultiple(of: rowBytes),
            handed.pixels.count / rowBytes == height,
            let space = CGColorSpace(name: CGColorSpace.sRGB),
            let provider = CGDataProvider(data: handed.pixels as CFData),
            let made = CGImage(
                width: width,
                height: height,
                bitsPerComponent: Self.channelBits,
                bitsPerPixel: Self.channelBits * Self.pixelBytes,
                bytesPerRow: rowBytes,
                space: space,
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                provider: provider,
                decode: nil,
                shouldInterpolate: true,
                intent: .defaultIntent
            )
        else {
            return nil
        }
        image = made
    }

    /// The memory that the pixels of an image of `size` take.
    ///
    /// The core hands out a large one scaled down by the smallest whole divisor that fits (images.rs's `fitted`).
    internal static func bytes(of size: PixelPair) -> Int {
        // no smaller divisor fits; in floating point, since a program names any size
        let area = (Double(size.across) * Double(size.down) / Double(mostPixels)).squareRoot()
        var divisor = max(parts(max(size.across, size.down), of: mostSide), Int(area), 1)
        while parts(size.across, of: divisor) * parts(size.down, of: divisor) > mostPixels {
            divisor += 1
        }
        return parts(size.across, of: divisor) * parts(size.down, of: divisor) * pixelBytes
    }

    // how many parts of `length` cover `side`
    private static func parts(_ side: Int, of length: Int) -> Int {
        (side + length - 1) / length
    }
}
