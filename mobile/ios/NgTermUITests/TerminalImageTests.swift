import UIKit
import XCTest

/// An image that a program prints in a pane, on the fake core: its pixels are on the screen, and VoiceOver says that
/// there is one.
///
/// The fake session's first pane shows a red image from its third row to its twelfth, over all its columns, and the
/// terminal's ground below them.
internal final class TerminalImageTests: XCTestCase {
    // points from the terminal's top left: on the image, past the text of the first row, and below the image
    private static let onImage = CGPoint(x: 100, y: 120)
    private static let belowImage = CGPoint(x: 100, y: 300)
    // how far a channel of the screenshot can be from the image's: its colors go through the display's
    private static let slack = 24
    private static let channelMax = 255
    private static let pixelBytes = 4
    private static let colorBytes = 3
    private static let channelBits = 8

    // the red, green and blue of the pixel at `point` of `shot`, whichever way up the device holds it
    @MainActor
    private static func color(at point: CGPoint, of shot: UIImage) throws -> [Int] {
        let context = try XCTUnwrap(
            CGContext(
                data: nil,
                width: 1,
                height: 1,
                bitsPerComponent: channelBits,
                bytesPerRow: pixelBytes,
                space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
        )
        // UIKit draws y down
        context.translateBy(x: 0, y: 1)
        context.scaleBy(x: 1, y: -1)
        UIGraphicsPushContext(context)
        shot.draw(at: CGPoint(x: -point.x, y: -point.y))
        UIGraphicsPopContext()
        let bytes = try XCTUnwrap(context.data).assumingMemoryBound(to: UInt8.self)
        return (0..<colorBytes).map { Int(bytes[$0]) }
    }

    private static func isRed(_ color: [Int]) -> Bool {
        color[0] >= channelMax - slack && color.dropFirst().allSatisfy { $0 <= slack }
    }

    @MainActor
    internal func testAnImageOfAProgramShowsInItsPane() throws {
        continueAfterFailure = false
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-session", "-ngterm-fake-image"], for: self)
        FakeApp.showMachines(in: app)
        FakeApp.expectRow("split", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        let row = app.descendants(matching: .any)["session-work"].firstMatch
        FakeApp.expect(row, "the session's row")
        row.tap()
        let spoken = NSPredicate(format: "value CONTAINS %@ AND value CONTAINS %@", "1 image on the screen", "P1 ready")
        let terminal = app.textViews.matching(spoken).firstMatch
        FakeApp.expect(terminal, "the first pane, its image said")

        var shot = terminal.screenshot().image
        ScreenRead.expect("the image never showed", lasting: 0) { () -> ScreenRead.Answer in
            shot = terminal.screenshot().image
            let color = try? Self.color(at: Self.onImage, of: shot)
            return ScreenRead.Answer(color.map(Self.isRed) ?? false)
        }
        let kept = XCTAttachment(image: shot)
        kept.name = "an image in a pane"
        kept.lifetime = .keepAlways
        add(kept)
        let below = try Self.color(at: Self.belowImage, of: shot)
        XCTAssertFalse(Self.isRed(below), "the image ends with its last row, not red below it: \(below)")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
