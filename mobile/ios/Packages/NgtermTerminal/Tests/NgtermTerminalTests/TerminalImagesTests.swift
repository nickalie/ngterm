import NgtermCore
import NgtermCoreFakes
import Testing
import UIKit

@testable import NgtermTerminal

/// The images on a terminal's view: when their pixels load, when they go, and what VoiceOver says of them
/// (mobile/android's `TerminalViewTest`).
@MainActor
@Suite("the images on a terminal")
internal struct TerminalImagesTests {
    // a terminal of 10 × 4 cells whose image fills its first four columns and rows, red in its first generation and
    // blue after
    @MainActor
    private struct Bench {
        let pane: FakePane
        let view: TerminalView
        let shown: Locked<[FakeImage]>
        // the first seq of a terminal that took the place of the last one
        let replaced = Locked<UInt64?>(nil)

        init(_ images: [FakeImage] = [TerminalImagesTests.image()]) {
            let held = Locked(images)
            shown = held
            pane = FakePane { [replaced] since in
                let seq = replaced.value ?? since + 1
                return RowBufferWriter(columns: 10, rows: 4, seq: seq, full: since == 0 || since > seq, cursor: nil)
                    .text(0, "text")
                    .images(
                        cell: (10, 20),
                        held: held.value,
                        placements: held.value.map { FakePlacement($0, layer: 2, cell: (0, 0), size: (40, 80)) }
                    )
                    .bytes()
            }
            pane.images = { key in
                ImageFixtures.solid(1, 1, key.generation == 1 ? ImageFixtures.red : ImageFixtures.blue)
            }
            view = TerminalView(pane: pane, palette: .copper, textSize: 13, clipboard: MemoryClipboard(nil))
            view.frame = CGRect(x: 0, y: 0, width: 200, height: 100)
            view.layoutIfNeeded()
        }

        // reads the next frame and waits for the images that it loads
        func read() async {
            view.dirty()
            view.drawFrame()
            await view.images.load?.value
        }

        // the color of the terminal's top left, as `0xRRGGBBAA`
        func corner() throws -> UInt32 {
            view.displayNow()
            let context = try #require(
                CGContext(
                    data: nil,
                    width: 1,
                    height: 1,
                    bitsPerComponent: 8,
                    bytesPerRow: 4,
                    space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                )
            )
            // the pixel two points in from the view's top left, y down
            context.translateBy(x: -2, y: 3)
            context.scaleBy(x: 1, y: -1)
            view.layer.render(in: context)
            let bytes = try #require(context.data).assumingMemoryBound(to: UInt8.self)
            return (0..<4).reduce(UInt32(0)) { color, offset in color << 8 | UInt32(bytes[offset]) }
        }
    }

    private static func image(generation: UInt64 = 1) -> FakeImage {
        FakeImage(id: 1, width: 1, height: 1, generation: generation)
    }

    @Test("an image shows after its pixels load, once for each key, and goes with its key")
    internal func loads() async throws {
        let bench = Bench()
        await bench.read()
        #expect(try bench.corner() == ImageFixtures.red)
        await bench.read()
        #expect(bench.pane.imagesAsked == [FakeImageKey(id: 1, generation: 1)], "asked for once")

        bench.shown.value = [Self.image(generation: 2)]
        await bench.read()
        #expect(try bench.corner() == ImageFixtures.blue)
        bench.shown.value = []
        await bench.read()
        #expect(try bench.corner() != ImageFixtures.blue)
        #expect(bench.view.images.bytes == 0)
    }

    @Test("the pixels are asked for off the main thread")
    internal func offTheMainThread() async {
        let bench = Bench()
        let onMain = Locked<[Bool]>([])
        bench.pane.images = { _ in
            onMain.value.append(Thread.isMainThread)
            return nil
        }
        await bench.read()
        #expect(onMain.value == [false])
        #expect(bench.view.images.bytes == 0)
    }

    @Test("a frame waits while the images of the last one load, and is read after them")
    internal func frameWaits() async throws {
        let bench = Bench()
        let window = try TestWindow.make(bench.view.frame)
        window.addSubview(bench.view)
        window.isHidden = false
        defer { window.isHidden = true }
        bench.view.drawFrame()
        #expect(bench.view.images.load != nil)
        bench.view.dirty()
        #expect(bench.view.framePending)
        #expect(!bench.view.readsFrames, "the core has the pixels of the last frame only")
        await bench.view.images.load?.value
        await Eventually.until { !bench.view.framePending }
        #expect(bench.pane.imagesAsked.count == 1)
    }

    @Test("a memory warning and an app that leaves the screen let go of the pixels, and the next frame loads them")
    internal func memory() async throws {
        for name in [UIApplication.didReceiveMemoryWarningNotification, UIApplication.didEnterBackgroundNotification] {
            let bench = Bench()
            // its own center: the others' images stay
            let center = NotificationCenter()
            bench.view.images = TerminalImages(view: bench.view, center: center)
            await bench.read()
            #expect(bench.view.images.bytes > 0)
            #expect(!bench.view.framePending)
            #expect(try bench.corner() == ImageFixtures.red)
            center.post(name: name, object: nil)
            #expect(bench.view.images.bytes == 0)
            #expect(bench.view.framePending, "the next frame loads them")
            #expect(try bench.corner() == ImageFixtures.red, "the rows keep what they drew")
            await bench.read()
            #expect(try bench.corner() == ImageFixtures.red)
            #expect(bench.pane.imagesAsked.count == 2)
        }
    }

    @Test("a fresh terminal's image is asked for, also under a key that the last terminal had")
    internal func freshTerminal() async throws {
        let bench = Bench()
        await bench.read()
        bench.pane.images = { _ in ImageFixtures.solid(1, 1, ImageFixtures.green) }
        bench.view.attached()
        #expect(bench.view.images.bytes == 0)
        await bench.read()
        #expect(try bench.corner() == ImageFixtures.green)
        #expect(bench.pane.imagesAsked.count == 2)
    }

    @Test("the pixels of the last terminal do not stand for a fresh one's, whose first frame can come before its event")
    internal func freshTerminalWithNoPixels() async throws {
        for isEventFirst in [true, false] {
            let bench = Bench()
            await bench.read()
            await bench.read()
            #expect(try bench.corner() == ImageFixtures.red)
            bench.pane.images = nil
            bench.shown.value = [Self.image(generation: isEventFirst ? 2 : 1)]
            bench.replaced.value = 1
            if isEventFirst {
                bench.view.attached()
            }
            await bench.read()
            #expect(bench.pane.imagesAsked.count == 2)
            #expect(try bench.corner() != ImageFixtures.red)
            #expect(bench.view.images.bytes == 0)
        }
    }

    @Test("a terminal that leaves its window holds no pixels, and drops those on their way")
    internal func leavesItsWindow() async throws {
        let bench = Bench()
        let window = try TestWindow.make(bench.view.frame)
        window.addSubview(bench.view)
        await bench.read()
        #expect(bench.view.images.bytes > 0)
        bench.view.removeFromSuperview()
        #expect(bench.view.images.bytes == 0)

        window.addSubview(bench.view)
        bench.view.drawFrame()
        let load = try #require(bench.view.images.load)
        bench.view.removeFromSuperview()
        await load.value
        #expect(bench.view.images.bytes == 0)
        #expect(bench.view.framePending, "it reads a frame when it is back")
    }

    @Test("VoiceOver hears how many images the screen shows, before its text")
    internal func spoken() async {
        let bench = Bench([])
        await bench.read()
        #expect(bench.view.accessibilityValue == "text")
        bench.shown.value = [Self.image()]
        await bench.read()
        #expect(bench.view.accessibilityValue == "1 image on the screen\ntext")
        #expect(bench.view.accessibilityPageContent() == "text", "a line stays a row")
        bench.shown.value = [Self.image(), FakeImage(id: 2, width: 1, height: 1)]
        await bench.read()
        #expect(bench.view.accessibilityValue == "2 images on the screen\ntext")
    }
}
