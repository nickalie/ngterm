import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing

/// The fake pane answers as the real terminal would where a view sees it (mobile/android's FakePane).
@Suite("the fake pane")
internal struct FakePaneTests {
    private static let point = CellPoint(x: 1, y: 2)

    @Test("frames come from what it packs, for the seq asked, and a pane with nothing to pack is closed")
    internal func framesComeFromItsPacker() throws {
        let pane = FakePane(paneId: "P1")
        #expect(throws: PaneInputError.Closed) {
            try pane.frame(sinceSeq: 0)
        }
        pane.frames = { since in Data([UInt8(since)]) }
        #expect(try pane.frame(sinceSeq: 7) == Data([7]))
        #expect(pane.asked == [0, 7])
        #expect(pane.id() == "P1")
    }

    @Test("an image's pixels come from what the pane holds for its key, and each key asked is kept")
    internal func images() {
        let pane = FakePane()
        let key = FakeImageKey(id: 3, generation: 5)
        #expect(pane.image(id: 3, generation: 5) == nil)
        let red = PaneImage(width: 1, height: 1, pixels: Data([255, 0, 0, 255]))
        pane.images = { asked in asked == key ? red : nil }
        #expect(pane.image(id: 3, generation: 5) == red)
        #expect(pane.image(id: 3, generation: 6) == nil)
        #expect(pane.imagesAsked == [key, key, FakeImageKey(id: 3, generation: 6)])
    }

    @Test("a resize, new colors, a new cursor and a selection change wake the view, and are kept")
    internal func changesWakeTheView() throws {
        let woken = Counter()
        let pane = FakePane { _ in Data() }
        pane.onWake = { woken.add() }
        let size = PaneSize(cols: 80, rows: 24, cellWidth: 10, cellHeight: 20)
        #expect(pane.size() == PaneSize(cols: 0, rows: 0, cellWidth: 0, cellHeight: 0))
        pane.resize(size: size)
        #expect(pane.size() == size)
        let colors = PaneColors(foreground: 0xFF_FFFFFF, background: 0xFF_000000, cursor: nil, palette: [])
        pane.setColors(colors: colors, scheme: .dark)
        #expect(pane.colors == [colors])
        #expect(pane.colorSchemes == [.dark])
        pane.setCursor(style: "bar", blink: nil)
        #expect(pane.cursors == [FakePaneCursor(style: "bar", blinks: true)])
        try pane.select(start: Self.point, end: Self.point, rectangle: false)
        #expect(try pane.selectWord(at: Self.point))
        try pane.clearSelection()
        #expect(woken.count == 6)
        #expect(
            pane.inputs == [
                .select(start: Self.point, end: Self.point, rectangle: false),
                .selectWord(Self.point),
                .clearSelection,
            ]
        )
    }

    @Test("a cell's session link names the session it holds")
    internal func links() throws {
        let pane = FakePane()
        #expect(throws: PaneInputError.Closed) {
            try pane.sessionLink(at: Self.point)
        }
        pane.frames = { _ in Data() }
        let session = fakeSession(id: "s2")
        pane.links = [Self.point: session]
        #expect(try pane.sessionLink(at: Self.point) == session)
        #expect(try pane.sessionLink(at: CellPoint(x: 0, y: 0)) == nil)
    }

    @Test("a paste with a line break is refused unless allowed, and empty text writes nothing")
    internal func pasteFollowsThePasteProtection() throws {
        let pane = FakePane { _ in Data() }
        #expect(try pane.paste(text: "ls\n", allowUnsafe: false) == .unsafe)
        #expect(try pane.paste(text: "ls\n", allowUnsafe: true) == .written)
        #expect(try pane.paste(text: "", allowUnsafe: false) == .empty)
        #expect(pane.inputs.count == 3)
    }

    @Test("pointer events reach the program only while it tracks the mouse")
    internal func mouseReportsOnlyWhileTracking() throws {
        let pane = FakePane { _ in Data() }
        let press = PaneMouse(action: .press, button: .left, mods: 0, x: 4, y: 8)
        #expect(try !pane.mouse(mouse: press))
        pane.tracking = true
        #expect(try pane.mouse(mouse: press))
        #expect(pane.mouseTracking())
        #expect(!pane.mouseShiftCapture())
        pane.shiftCapture = true
        #expect(pane.mouseShiftCapture())
    }

    @Test("each input taken goes on to its listener once kept, and a refused one doesn't")
    internal func inputGoesToItsListener() throws {
        let heard = Counter()
        let pane = FakePane()
        pane.onInput = { [weak pane] input in
            #expect(input == .typed("ls"))
            #expect(pane?.inputs.last == input, "kept before it is heard")
            heard.add()
        }
        #expect(throws: PaneInputError.Closed) {
            try pane.typeText(text: "ls")
        }
        pane.frames = { _ in Data() }
        #expect(try pane.typeText(text: "ls"))
        #expect(heard.count == 1, "the refused one went unheard")
    }

    @Test("input to a pane with nothing to pack is refused as closed")
    internal func inputToAClosedPaneIsRefused() {
        let pane = FakePane()
        #expect(throws: PaneInputError.Closed) {
            try pane.typeText(text: "ls")
        }
        #expect(pane.inputs.isEmpty)
    }
}
