import Foundation
import NgtermCore
import NgtermPlatform
import Testing

/// The collapsed sessions (mobile/android's `SessionListTest`): a collapse survives a restart, opening drops it, and a
/// file that no longer decodes reads as none collapsed.
@MainActor
@Suite("the collapsed sessions store")
internal struct CollapsedSessionsStoreTests {
    @Test("a collapsed session stays collapsed after a restart, and one opened again is dropped")
    internal func roundTrip() throws {
        let directory = try TemporaryDirectory()
        defer { directory.remove() }
        let store = CollapsedSessionsStore(directory: directory.url)
        #expect(store.collapsed.isEmpty)
        try store.collapse(machine: "m1", session: "s1", collapsed: true)
        try store.collapse(machine: "m1", session: "s2", collapsed: true)
        try store.collapse(machine: "m1", session: "s2", collapsed: false)
        let read = CollapsedSessionsStore(directory: directory.url)
        #expect(read.collapsed == [CollapsedSession(machineId: "m1", sessionId: "s1")])
    }

    @Test("a file that no longer decodes reads as none collapsed")
    internal func unreadable() throws {
        let directory = try TemporaryDirectory()
        defer { directory.remove() }
        try Data("not json".utf8).write(to: directory.url.appending(path: CollapsedSessionsStore.fileName))
        #expect(CollapsedSessionsStore(directory: directory.url).collapsed.isEmpty)
    }
}
