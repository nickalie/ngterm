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

    @Test("a file that can't be read collapses in memory only, and no change writes over the sessions it holds")
    internal func unreadableFile() throws {
        let directory = try TemporaryDirectory()
        defer { directory.remove() }
        try CollapsedSessionsStore(directory: directory.url).collapse(machine: "m1", session: "s1", collapsed: true)
        let file = directory.file(CollapsedSessionsStore.fileName)
        let before = try Data(contentsOf: file)
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: file.path)
        let store = CollapsedSessionsStore(directory: directory.url)
        #expect(store.collapsed.isEmpty)
        #expect(throws: StoreError.self) {
            try store.collapse(machine: "m1", session: "s2", collapsed: true)
        }
        #expect(store.collapsed == [CollapsedSession(machineId: "m1", sessionId: "s2")])
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: file.path)
        #expect(try Data(contentsOf: file) == before)
        // readable again, the next change starts from what the file holds and keeps the change made meanwhile
        try store.collapse(machine: "m1", session: "s3", collapsed: true)
        let kept = [
            CollapsedSession(machineId: "m1", sessionId: "s1"),
            CollapsedSession(machineId: "m1", sessionId: "s2"),
            CollapsedSession(machineId: "m1", sessionId: "s3"),
        ]
        #expect(store.collapsed == kept)
        #expect(CollapsedSessionsStore(directory: directory.url).collapsed == kept)
    }

    @Test("the file read again after the first unlock shows its sessions and the changes made meanwhile")
    internal func readIfUnread() throws {
        let directory = try TemporaryDirectory()
        defer { directory.remove() }
        try CollapsedSessionsStore(directory: directory.url).collapse(machine: "m1", session: "s1", collapsed: true)
        let file = directory.file(CollapsedSessionsStore.fileName)
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: file.path)
        let store = CollapsedSessionsStore(directory: directory.url)
        store.readIfUnread()
        #expect(store.collapsed.isEmpty)
        #expect(throws: StoreError.self) {
            try store.collapse(machine: "m1", session: "s2", collapsed: true)
        }
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: file.path)
        store.readIfUnread()
        let kept = [
            CollapsedSession(machineId: "m1", sessionId: "s1"),
            CollapsedSession(machineId: "m1", sessionId: "s2"),
        ]
        #expect(store.collapsed == kept)
        #expect(CollapsedSessionsStore(directory: directory.url).collapsed == kept)
    }
}
