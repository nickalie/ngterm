import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermTerminal

/// Which pixels a pane holds (mobile/android's `ImageStoreTest`): each image asked for once, within the budget, gone
/// when its image is.
@MainActor
@Suite("the store of a pane's images")
internal struct ImageStoreTests {
    private static let side: UInt32 = 2
    private static let bytes = 16
    private static let bytesOfPixel = 4
    // as large as one load takes
    private static let large: UInt32 = 2_048

    private static func image(_ id: UInt32, generation: UInt64 = 1, side: UInt32 = side) -> FakeImage {
        FakeImage(id: id, width: side, height: side, generation: generation)
    }

    private static func store(images: Int = 100) -> ImageStore {
        ImageStore(budget: images * bytes)
    }

    // a screen that shows `shown`, in a terminal that also holds `others`
    private static func screen(_ shown: [FakeImage], others: [FakeImage] = []) throws -> ScreenImages {
        try ImageFixtures.screen(
            shown + others,
            shown.map { FakePlacement($0, layer: 1, cell: (0, 0), size: (10, 10)) }
        )
    }

    private static func pixels(_ color: UInt32 = ImageFixtures.red) -> ImagePixels? {
        ImagePixels(ImageFixtures.solid(Int(side), Int(side), color))
    }

    // the pixels of an image of `side`, which take the memory that they do in the app
    private static func whole(_ side: UInt32) -> ImagePixels? {
        ImagePixels(PaneImage(width: side, height: side, pixels: Data(count: Int(side * side) * bytesOfPixel)))
    }

    // loads what `store` wants, each image as `pixels`; the ids it asked for
    @discardableResult
    private static func load(_ store: ImageStore, _ pixels: ImagePixels? = pixels()) -> [UInt32] {
        let wanted = store.wanted
        _ = store.take(wanted.map { _ in pixels }, of: wanted)
        return wanted.map(\.key.id)
    }

    private static func held(_ store: ImageStore, _ images: ScreenImages) -> [UInt32] {
        images.images.filter { store.pixels(of: $0) != nil }.map(\.key.id).sorted()
    }

    @Test("an image is wanted once, stays while the terminal holds it, and goes with its key")
    internal func once() throws {
        let store = Self.store()
        let both = try Self.screen([Self.image(1), Self.image(2)])
        store.show(both)
        #expect(Self.held(store, both).isEmpty)
        #expect(Self.load(store) == [1, 2])
        #expect(Self.held(store, both) == [1, 2])
        #expect(store.wanted.isEmpty)
        store.show(both)
        #expect(store.wanted.isEmpty, "the same screen asks for nothing")

        store.show(try Self.screen([Self.image(1)], others: [Self.image(2)]))
        #expect(Self.held(store, both) == [1, 2], "scrolled off, and the terminal still holds it")
        store.show(try Self.screen([Self.image(1)]))
        #expect(Self.held(store, both) == [1])
        #expect(store.bytes == Self.bytes)
    }

    @Test("an image off the screen is not loaded")
    internal func offScreen() throws {
        let store = Self.store()
        store.show(try Self.screen([], others: [Self.image(1)]))
        #expect(store.wanted.isEmpty)
    }

    @Test("a clear lets go of every pixel, and the images on the screen are wanted again")
    internal func clear() throws {
        let store = Self.store()
        let screen = try Self.screen([Self.image(1)])
        store.show(screen)
        Self.load(store)
        store.clear()
        #expect(store.bytes == 0)
        #expect(Self.held(store, screen).isEmpty)
        #expect(store.wanted.map(\.key.id) == [1])
    }

    @Test("the old pixels of an image stay until the new ones of the same size are here")
    internal func newPixels() throws {
        let store = Self.store()
        store.show(try Self.screen([Self.image(1)]))
        Self.load(store)
        let old = try #require(store.wanted.isEmpty ? store.bytes : nil)
        #expect(old == Self.bytes)
        let next = try Self.screen([Self.image(1, generation: 2)])
        store.show(next)
        #expect(Self.held(store, next) == [1], "an animation does not blink")
        let blue = try #require(Self.pixels(ImageFixtures.blue))
        Self.load(store, blue)
        #expect(store.pixels(of: next.images[0]) === blue.image)
        #expect(store.bytes == Self.bytes, "the old pixels are gone")

        let larger = try Self.screen([Self.image(1, generation: 3, side: 4)])
        store.show(larger)
        #expect(Self.held(store, larger).isEmpty, "another size is another picture")
        #expect(store.bytes == 0)
    }

    @Test("an image that changes all the time leaves the others their turn")
    internal func turns() throws {
        let store = ImageStore(budget: ImageStore.budgetBytes)
        store.show(try Self.screen([Self.image(1, side: Self.large), Self.image(2, side: Self.large)]))
        #expect(Self.load(store) == [1], "one load takes one large image")
        store.show(try Self.screen([Self.image(1, generation: 2, side: Self.large), Self.image(2, side: Self.large)]))
        #expect(Self.load(store) == [2])
        #expect(Self.load(store) == [1])
        #expect(store.wanted.isEmpty)
    }

    @Test("the images on the screen come before the others, within the budget")
    internal func budget() throws {
        let store = Self.store(images: 2)
        let all = (1...4).map { Self.image($0) }
        store.show(try Self.screen(Array(all[0...1]), others: Array(all[2...3])))
        Self.load(store)
        let next = try Self.screen([all[2]], others: [all[0], all[1], all[3]])
        store.show(next)
        #expect(Self.load(store) == [3])
        #expect(Self.held(store, next) == [2, 3], "the one loaded first went")
        #expect(store.bytes == 2 * Self.bytes)

        store.show(try Self.screen(all))
        Self.load(store)
        #expect(store.wanted.isEmpty, "nothing more fits")
        #expect(store.bytes == 2 * Self.bytes)
    }

    @Test("an image counts as the pixels that the core hands out for its size")
    internal func scaledDown() throws {
        // the sizes that images.rs's `fitted` gives
        let sizes: [(width: UInt32, height: UInt32, pixels: Int)] = [
            (2, 3, 6),
            (2_048, 2_048, 2_048 * 2_048),
            (4_096, 1_024, 4_096 * 1_024),
            (4_097, 1, 2_049),
            (3_840, 2_160, 1_920 * 1_080),
            (2_100, 2_100, 1_050 * 1_050),
            (4_097, 4_096, 1_366 * 1_366),
            (10_000, 10_000, 2_000 * 2_000),
        ]
        for size in sizes {
            let screen = try Self.screen([FakeImage(id: 1, width: size.width, height: size.height)])
            let fits = ImageStore(budget: size.pixels * Self.bytesOfPixel)
            fits.show(screen)
            #expect(fits.wanted.count == 1, "\(size)")
            let small = ImageStore(budget: size.pixels * Self.bytesOfPixel - 1)
            small.show(screen)
            #expect(small.wanted.isEmpty, "\(size)")
        }
    }

    @Test("the old pixels of an image go when the new ones have no room, and its rows draw again")
    internal func noRoomForNewPixels() throws {
        let store = Self.store(images: 2)
        store.show(try Self.screen([Self.image(1), Self.image(2)]))
        Self.load(store)
        let next = try Self.screen([Self.image(1, generation: 2), Self.image(2), Self.image(3)])
        store.show(next)
        #expect(Self.held(store, next) == [1, 2])
        let wanted = store.wanted
        #expect(wanted.map(\.key.id) == [3], "the one that never loaded comes first")
        let changed = store.take([Self.pixels()], of: wanted)
        #expect(changed.map(\.id).sorted() == [1, 3])
        #expect(Self.held(store, next) == [2, 3])
        #expect(store.wanted.isEmpty)
    }

    @Test("an image off the screen makes room before the old pixels of one on it, which would blink")
    internal func oldPixelsStayLonger() throws {
        let pixels = try #require(Self.whole(Self.large))
        let store = ImageStore(budget: 2 * pixels.bytes)
        let images = (1...3).map { Self.image($0, side: Self.large) }
        store.show(try Self.screen(Array(images[0...1])))
        #expect(Self.load(store, pixels) == [1])
        #expect(Self.load(store, pixels) == [2])
        let next = try Self.screen([Self.image(1, generation: 2, side: Self.large), images[2]], others: [images[1]])
        store.show(next)
        #expect(Self.load(store, pixels) == [3])
        #expect(Self.held(store, next) == [1, 3])
        #expect(Self.load(store, pixels) == [1])
        #expect(Self.held(store, next) == [1, 3])
    }

    @Test("of two images that change together, the one whose new pixels have room does not blink")
    internal func roomForOneOfTwo() throws {
        let small = Self.large / 2
        let mebibyte = 1_048_576
        // the image that loads first has room, then the one that loads last, which is smaller
        let cases: [(sides: [UInt32], budget: Int, stays: UInt32)] = [
            ([Self.large, Self.large], 32 * mebibyte, 1),
            ([Self.large, small], 24 * mebibyte, 2),
        ]
        for (sides, budget, stays) in cases {
            let store = ImageStore(budget: budget)
            store.show(try Self.screen([Self.image(1, side: sides[0]), Self.image(2, side: sides[1])]))
            #expect(Self.load(store, Self.whole(sides[0])) == [1])
            #expect(Self.load(store, Self.whole(sides[1])) == [2])
            let next = try Self.screen([
                Self.image(1, generation: 2, side: sides[0]),
                Self.image(2, generation: 2, side: sides[1]),
                Self.image(3, side: Self.large),
            ])
            store.show(next)
            #expect(Self.load(store, Self.whole(Self.large)) == [3])
            #expect(Self.held(store, next) == [stays, 3], "its old pixels stand for the new ones")
            #expect(Self.load(store, Self.whole(sides[Int(stays) - 1])) == [stays])
            #expect(Self.held(store, next) == [stays, 3])
            #expect(store.wanted.isEmpty)
            #expect(store.bytes <= budget)
        }
    }

    @Test("a trim lets go of the pixels that the screen does not draw, which load again when they are back")
    internal func trim() throws {
        let store = Self.store()
        store.show(try Self.screen([Self.image(1), Self.image(2)]))
        Self.load(store)
        let next = try Self.screen([Self.image(1, generation: 2)], others: [Self.image(2)])
        store.show(next)
        store.trim()
        #expect(Self.held(store, next) == [1], "the old pixels stand for the new ones")
        #expect(store.bytes == Self.bytes)
        #expect(Self.load(store) == [1])
        store.trim()
        #expect(store.wanted.isEmpty)
        store.show(try Self.screen([Self.image(1, generation: 2), Self.image(2)]))
        #expect(store.wanted.map(\.key.id) == [2])
    }

    @Test("a flood of small images holds a bounded number of them")
    internal func flood() throws {
        let store = ImageStore(budget: ImageStore.budgetBytes)
        let many = UInt32(ImageStore.mostImages + 10)
        store.show(try Self.screen((1...many).map { Self.image($0, side: 1) }))
        #expect(Self.load(store).count == ImageStore.mostImages)
        #expect(store.wanted.isEmpty)
    }

    @Test("an image with no pixels is not wanted again until a clear")
    internal func refused() throws {
        let store = Self.store()
        let screen = try Self.screen([Self.image(1)])
        store.show(screen)
        Self.load(store, nil)
        #expect(store.wanted.isEmpty)
        #expect(Self.held(store, screen).isEmpty)
        store.show(screen)
        #expect(store.wanted.isEmpty)
        store.show(try Self.screen([Self.image(1, generation: 2)]))
        #expect(store.wanted.map(\.key.id) == [1], "new pixels are another question")
        Self.load(store, nil)
        store.clear()
        #expect(store.wanted.map(\.key.id) == [1], "a fresh terminal can have them")
    }

    @Test("an image of any size that a program names does not end the app")
    internal func hugeSize() throws {
        let store = ImageStore(budget: ImageStore.budgetBytes)
        store.show(try Self.screen([Self.image(1, side: .max)]))
        #expect(Self.load(store) == [1], "it counts as the most that the core hands out")
    }

    @Test("pixels that do not fit their size make no image")
    internal func brokenPixels() {
        #expect(Self.pixels()?.bytes == Self.bytes)
        for broken in [
            PaneImage(width: 2, height: 2, pixels: Data(count: 15)),
            PaneImage(width: 2, height: 2, pixels: Data(count: 24)),
            PaneImage(width: 0, height: 0, pixels: Data()),
            PaneImage(width: 1, height: 0, pixels: Data()),
            PaneImage(width: .max, height: .max, pixels: Data(count: 4)),
        ] {
            #expect(ImagePixels(broken) == nil)
        }
    }
}
