import Foundation
import NgtermCore
import NgtermFeatures
import NgtermPlatform
import Testing

/// The stores the graph reads again once the device's first unlock lets their files be read.
@MainActor
@Suite("the app graph")
internal struct AppGraphTests {
    private let test = TestGraph()

    @Test("a process that couldn't read the collapsed sessions as it started shows them once they can be read")
    internal func collapsedSessionsReadAgain() throws {
        defer { test.remove() }
        try test.graph.collapsedSessions.collapse(machine: "m1", session: "s1", collapsed: true)
        let file = test.directory.appending(path: CollapsedSessionsStore.fileName).path
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: file)
        let early = TestGraph(directory: test.directory)
        #expect(early.graph.collapsedSessions.collapsed.isEmpty)
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: file)
        early.graph.readUnreadStores()
        #expect(early.graph.collapsedSessions.collapsed == [CollapsedSession(machineId: "m1", sessionId: "s1")])
    }
}
