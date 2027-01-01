import NgtermDesign
import Testing

@testable import NgtermFeatures

/// When the ground under a page changes: with a document for one that has its colors from the core, else at once.
@Suite("the ground under a page")
internal struct PageGroundTests {
    private static let dark: RGB = "#1b2226"
    private static let light: RGB = "#f6f8f8"

    // a page with a document that was drawn on the dark ground
    private func shown(isThemed: Bool = true) -> PageGround {
        var ground = PageGround(Self.dark, isThemed: isThemed)
        ground.comes()
        _ = ground.commits()
        return ground
    }

    @Test("a document keeps its ground until the next one comes")
    internal func keeps() {
        var ground = shown()
        ground.wear(Self.light)
        #expect(ground.shown == Self.dark)
        ground.comes()
        #expect(ground.shown == Self.light)
        let isOld = ground.commits()
        #expect(!isOld)
        #expect(ground.shown == Self.light)
    }

    @Test("a document that came and did not show gives its place back to the one before")
    internal func stays() {
        var ground = shown()
        ground.wear(Self.light)
        ground.comes()
        ground.stays()
        #expect(ground.shown == Self.dark)
        ground.stays()
        #expect(ground.shown == Self.dark)
    }

    @Test("a page with no document takes a new ground at once, and after a first one that did not show too")
    internal func first() {
        var ground = PageGround(Self.dark, isThemed: true)
        ground.wear(Self.light)
        #expect(ground.shown == Self.light)
        ground.comes()
        ground.wear(Self.dark)
        ground.stays()
        #expect(ground.shown == Self.dark)
    }

    @Test("a document that the colors change under while it comes keeps its ground, and says itself which it has")
    internal func changed() {
        for var ground in [PageGround(Self.dark, isThemed: true), shown()] {
            ground.comes()
            ground.wear(Self.light)
            #expect(ground.shown == Self.dark)
            let isUnsure = ground.commits()
            #expect(isUnsure)
            #expect(ground.shown == Self.dark)
            ground.drew(Self.light)
            #expect(ground.shown == Self.light)
        }
    }

    @Test("a page with colors of its own takes a new ground while a document comes")
    internal func unthemedWhileOneComes() {
        var ground = shown(isThemed: false)
        ground.comes()
        ground.wear(Self.light)
        #expect(ground.shown == Self.light)
        ground.stays()
        #expect(ground.shown == Self.light)
    }

    @Test("a page with colors of its own takes a new ground at once")
    internal func unthemed() {
        var ground = shown(isThemed: false)
        ground.wear(Self.light)
        #expect(ground.shown == Self.light)
        let isOld = ground.commits()
        #expect(!isOld)
    }

    @Test("a document from before brings its ground back, and one that names none gets the newest")
    internal func old() {
        var ground = shown()
        ground.wear(Self.light)
        ground.comes()
        _ = ground.commits()
        let isOld = ground.commits()
        #expect(isOld)
        ground.drew(Self.dark)
        #expect(ground.shown == Self.dark)
        ground.drew(nil)
        #expect(ground.shown == Self.light)
    }

    @Test("the ground of the document that shows can be known while the next one comes")
    internal func late() {
        var ground = shown()
        ground.wear(Self.light)
        ground.comes()
        ground.drew("#102030")
        #expect(ground.shown == Self.light)
        ground.stays()
        #expect(ground.shown == "#102030")
    }

    @Test("an ended process takes the document, and the ground is the newest at once")
    internal func ended() {
        var ground = shown()
        ground.wear(Self.light)
        ground.ended()
        #expect(ground.shown == Self.light)
        #expect(!ground.hasDocument)
    }
}
