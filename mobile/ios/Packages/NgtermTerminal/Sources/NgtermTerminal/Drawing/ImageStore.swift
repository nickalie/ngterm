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
    // the most one load takes, 16 MiB: one image as large as the core hands out
    private static let mostLoadBytes = ImagePixels.mostPixels * ImagePixels.pixelBytes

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

    // those of `coming` that one load takes
    private static func batch(of coming: [TerminalImage]) -> [TerminalImage] {
        var room = mostLoadBytes
        return coming.filter { image in
            let size = ImagePixels.bytes(of: image.size)
            guard size <= room else {
                return false
            }
            room -= size
            return true
        }
    }

    /// The pixels of `image`; until they load, those it had before in the same size, so an animation never blinks;
    /// `nil` before the first, and while the budget has no room for it.
    internal func pixels(of image: TerminalImage) -> CGImage? {
        drawn(for: image)?.pixels.image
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

    /// Lets go of the pixels that the screen does not draw: they load again when their image comes back.
    internal func trim() {
        let drawn = drawnKeys()
        held = held.filter { drawn.contains($0.key) }
    }

    /// Takes what a load brought for `images`, in their order, `nil` for one with no pixels to draw.
    ///
    /// It says which images of the screen draw other pixels since: those that loaded, and those whose old pixels went
    /// to make room.
    internal func take(_ loaded: [ImagePixels?], of images: [TerminalImage]) -> Set<ImageKey> {
        let last = listed.shown.map { pixels(of: $0) }
        for (image, pixels) in zip(images, loaded) {
            lastTurn += 1
            turns[image.key.id] = lastTurn
            if let pixels {
                held[image.key] = Held(image: image, pixels: pixels)
                newest[image.key.id] = image.key
            } else {
                refused.insert(image.key)
            }
        }
        settle()
        let changed = zip(listed.shown, last).filter { image, old in pixels(of: image) !== old }
        return Set(changed.map { image, _ in image.key })
    }

    // what the screen draws for `image`: its own pixels, or the old ones that stand for them
    private func drawn(for image: TerminalImage) -> Held? {
        if let own = held[image.key] {
            return own
        }
        return newest[image.key.id].flatMap { held[$0] }.flatMap { $0.image.size == image.size ? $0 : nil }
    }

    private func drawnKeys() -> Set<ImageKey> {
        Set(listed.shown.compactMap { drawn(for: $0)?.image.key })
    }

    // lets go of what the listed images do not need, and finds what they want
    private func settle() {
        let keys = Set(listed.images.map(\.key))
        refused.formIntersection(keys)
        let ids = Set(keys.map(\.id))
        turns = turns.filter { ids.contains($0.key) }
        let kept = keys.union(drawnKeys())
        held = held.filter { kept.contains($0.key) }
        let coming = coming()
        makeRoom(for: coming)
        newest = newest.filter { held[$0.value] != nil }
        wanted = Self.batch(of: coming)
    }

    // lets go of pixels off the screen, and of old ones whose new ones have no room, the longest held first, until the
    // rest fits; old ones that stand for `coming` ones always fit, as they take as much
    private func makeRoom(for coming: [TerminalImage]) {
        var over = bytes - budget
        var many = held.count - Self.mostImages
        guard over > 0 || many > 0 else {
            return
        }
        let kept = Set(listed.shown.map(\.key) + coming.compactMap { drawn(for: $0)?.image.key })
        let spare = held.values.filter { !kept.contains($0.image.key) }
        for old in spare.sorted(by: { turn(of: $0.image) < turn(of: $1.image) }) where over > 0 || many > 0 {
            held[old.image.key] = nil
            over -= old.pixels.bytes
            many -= 1
        }
    }

    private func turn(of image: TerminalImage) -> Int {
        turns[image.key.id] ?? 0
    }

    // the images of the screen that are not here yet and have room, in the order that they load in
    private func coming() -> [TerminalImage] {
        let missing = listed.shown.filter { held[$0.key] == nil && !refused.contains($0.key) }
        guard !missing.isEmpty else {
            return []
        }
        let here = listed.shown.compactMap { held[$0.key] }
        var room = budget - here.reduce(0) { $0 + $1.pixels.bytes }
        var slots = Self.mostImages - here.count
        // images of the same turn load in the order that they are drawn in
        let queue = missing.enumerated().map { (turn: turn(of: $1), place: $0, image: $1) }
        return queue.sorted { ($0.turn, $0.place) < ($1.turn, $1.place) }.map(\.image).filter { image in
            let size = ImagePixels.bytes(of: image.size)
            guard slots > 0, size <= room else {
                return false
            }
            room -= size
            slots -= 1
            return true
        }
    }

    deinit {
        // nothing to release
    }
}
