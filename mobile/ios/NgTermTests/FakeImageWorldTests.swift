import NgtermCore
import NgtermCoreFakes
import NgtermTerminal
import Testing

@testable import NgTerm

/// The fake world's image, which the UI test of an image in a terminal relies on.
@MainActor
@Suite("the fake world's image")
internal struct FakeImageWorldTests {
    private static let size = PaneSize(cols: 40, rows: 12, cellWidth: 10, cellHeight: 20)

    @Test("the first pane of the session shows a red image from its third row on, the second one none")
    internal func image() throws {
        let graph = CoreChoice(arguments: [
            CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakeSessionArgument,
            CoreChoice.fakeImageArgument,
        ]).graph
        let core = try #require(graph.connections.core as? FakeMobileCore)
        let first = core.paneFactory(FakeSessionWorld.machineId, FakeSessionWorld.sessionId, "P1", Self.size)
        let images = try #require(try RowBufferReader.read(first.frame(sinceSeq: 0)).images)
        let shown = try #require(images.placements.first)
        #expect(shown.row == FakeImageWorld.firstRow)
        let key = shown.image.key
        let pixels = first.image(id: key.id, generation: key.generation)?.pixels
        #expect(pixels.map { Array($0) } == [255, 0, 0, 255])
        #expect(first.image(id: key.id, generation: key.generation + 1) == nil)
        let second = core.paneFactory(FakeSessionWorld.machineId, FakeSessionWorld.sessionId, "P2", Self.size)
        #expect(second.id() == "P2")
        #expect(second.image(id: key.id, generation: key.generation) == nil)
    }
}
