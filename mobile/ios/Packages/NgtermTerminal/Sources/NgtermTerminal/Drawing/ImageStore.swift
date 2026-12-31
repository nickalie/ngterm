import CoreGraphics

/// The pixels of the images on a pane's screen (mobile/android's `ImageStore`).
///
/// It says which images to load next (``wanted``), and holds those of the screen shown, and others while they fit in
/// its budget: a flood of images leaves some of them undrawn, never the app out of memory.
@preconcurrency
@MainActor
internal final class ImageStore {
    private struct Held {
        let image: TerminalImage
        let pixels: ImagePixels
    }

    /// The most bytes held, 64 MiB: about six screens of a phone.
    internal static let budgetBytes = 67_108_864
    /// The most images held, however small: each costs more than its pixels.
    internal static let mostImages = 1_024
    // the most the core hands out for one image, 16 MiB (images.rs's `MAX_PIXELS`), and the most one load takes
    private static let mostImageBytes = 16_777_216

    private let budget: Int
    private var listed = ScreenImages.empty
    private var held: [ImageKey: Held] = [:]
    // the newest key held of each image id
    private var newest: [UInt32: ImageKey] = [:]
    // the images the pane had no pixels for: a second ask brings nothing
    private var refused: Set<ImageKey> = []
    // when each image id last loaded, so one that changes all the time takes its turn after the others
    private var turns: [UInt32: Int] = [:]
    private var lastTurn = 0

    /// The images to load next, as many as one load takes; none when the screen has all that it can.
    internal private(set) var wanted: [TerminalImage] = []

    /// The bytes of the pixels held.
    internal var bytes: Int {
        held.values.reduce(0) { $0 + $1.pixels.bytes }
    }

    /// A store of at most `budget` bytes.
    internal init(budget: Int) {
        self.budget = budget
    }

    // what the pixels of `image` take at most; in floating point, since a program names any size
    private static func bytes(of image: TerminalImage) -> Int {
        let whole = Double(image.size.across) * Double(image.size.down) * Double(ImagePixels.pixelBytes)
        return Int(min(whole, Double(mostImageBytes)))
    }

    /// The pixels of `image`; until they load, those it had before in the same size, so an animation never blinks;
    /// `nil` before the first.
    internal func pixels(of image: TerminalImage) -> CGImage? {
        (held[image.key] ?? before(image))?.pixels.image
    }

    /// The screen now has `images`: every other image goes, but for the old pixels of one whose new ones are not here
    /// yet.
    internal func show(_ images: ScreenImages) {
        listed = images
        settle()
    }

    /// Lets go of every pixel and of what it knows of the images; those on the screen are wanted again.
    internal func clear() {
        held = [:]
        refused = []
        turns = [:]
        settle()
    }

    /// Takes what a load brought for `images`, in their order, `nil` for one with no pixels to draw; the images that
    /// the screen can draw since.
    internal func take(_ loaded: [ImagePixels?], of images: [TerminalImage]) -> Set<ImageKey> {
        var fresh: Set<ImageKey> = []
        for (image, pixels) in zip(images, loaded) {
            lastTurn += 1
            turns[image.key.id] = lastTurn
            if let pixels {
                held[image.key] = Held(image: image, pixels: pixels)
                newest[image.key.id] = image.key
                fresh.insert(image.key)
            } else {
                refused.insert(image.key)
            }
        }
        settle()
        return fresh
    }

    private func before(_ image: TerminalImage) -> Held? {
        newest[image.key.id].flatMap { held[$0] }.flatMap { $0.image.size == image.size ? $0 : nil }
    }

    // lets go of what the listed images do not need, and finds what they want
    private func settle() {
        var kept = Set(listed.images.map(\.key))
        refused.formIntersection(kept)
        let ids = Set(kept.map(\.id))
        turns = turns.filter { ids.contains($0.key) }
        for image in listed.shown where held[image.key] == nil {
            if let old = before(image) {
                kept.insert(old.image.key)
            }
        }
        held = held.filter { kept.contains($0.key) }
        makeRoom()
        newest = newest.filter { held[$0.value] != nil }
        wanted = next()
    }

    // lets go of images off the screen, the longest held first, until the rest fits
    private func makeRoom() {
        var over = bytes - budget
        var many = held.count - Self.mostImages
        guard over > 0 || many > 0 else {
            return
        }
        let shown = Set(listed.shown.map(\.key))
        let spare = held.values.filter { !shown.contains($0.image.key) }
        for old in spare.sorted(by: { turn(of: $0.image) < turn(of: $1.image) }) where over > 0 || many > 0 {
            held[old.image.key] = nil
            over -= old.pixels.bytes
            many -= 1
        }
    }

    private func turn(of image: TerminalImage) -> Int {
        turns[image.key.id] ?? 0
    }

    private func next() -> [TerminalImage] {
        let missing = listed.shown.filter { held[$0.key] == nil && !refused.contains($0.key) }
        guard !missing.isEmpty else {
            return []
        }
        let drawn = listed.shown.compactMap { held[$0.key] }
        var room = budget - drawn.reduce(0) { $0 + $1.pixels.bytes }
        var slots = Self.mostImages - drawn.count
        var batch = Self.mostImageBytes
        // images of the same turn load in the order that they are drawn in
        let queue = missing.enumerated().map { (turn: turn(of: $1), place: $0, image: $1) }
        return queue.sorted { ($0.turn, $0.place) < ($1.turn, $1.place) }.map(\.image).filter { image in
            let size = Self.bytes(of: image)
            guard slots > 0, size <= min(room, batch) else {
                return false
            }
            room -= size
            batch -= size
            slots -= 1
            return true
        }
    }

    deinit {
        // nothing to release
    }
}
