import CoreGraphics
import Foundation
import NgtermCore

/// The pixels of an image, ready to draw.
///
/// A `CGImage` never changes once made, so any thread may hold it.
internal struct ImagePixels: @unchecked Sendable {
    /// The bytes of one pixel: red, green, blue and alpha.
    internal static let pixelBytes = 4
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
}
