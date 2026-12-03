import Foundation
import NgtermCore
import Observation

/// The sessions the user collapsed on either session list (mobile/android's `SessionList`), kept across restarts as
/// one JSON file in Application Support (`collapsed-sessions.json`), oldest first; the core says what stays after a
/// change (``keepCollapsed(kept:session:collapsed:)``: the newest ones).
///
/// A file that no longer decodes, or can't be read, reads as none collapsed, so every family shows open. A file that
/// is there but can't be read is read again at the next change and is never written over. A change shows at once, and
/// holds until the app's process ends when the file can't take it.
@preconcurrency
@MainActor
@Observable
public final class CollapsedSessionsStore {
    /// One collapsed session, as the file keeps it.
    private struct Entry: Codable, Sendable {
        let machine: String
        let session: String
    }

    /// The store's file name.
    public static let fileName = "collapsed-sessions.json"

    /// The collapsed sessions, oldest first.
    public private(set) var collapsed: [CollapsedSession]
    @ObservationIgnored private let file: JSONFile<[Entry]>
    // whether `collapsed` is what the file holds: false while the file is there but can't be read
    @ObservationIgnored private var loaded: Bool

    /// The store kept in `directory`: the app's Application Support unless a test gives its own.
    public init(directory: URL = .applicationSupportDirectory) {
        file = JSONFile(directory: directory, name: Self.fileName)
        do {
            collapsed = Self.sessions(try file.read() ?? [])
            loaded = true
        } catch {
            collapsed = []
            loaded = false
        }
    }

    private static func sessions(_ entries: [Entry]) -> [CollapsedSession] {
        entries.map { CollapsedSession(machineId: $0.machine, sessionId: $0.session) }
    }

    /// Collapses `session` on `machine` (`collapsed`) or opens it again.
    ///
    /// - Throws: ``StoreError/unwritable(reason:)`` when it can't write the change, or
    ///   ``StoreError/unreadable(reason:)`` when the file is there but still can't be read; the change still holds
    ///   until the process ends.
    public func collapse(machine: String, session: String, collapsed: Bool) throws(StoreError) {
        if !loaded {
            do throws(StoreError) {
                self.collapsed = Self.sessions(try file.read() ?? [])
                loaded = true
            } catch {
                // the unread file keeps its sessions, so this change stays in memory only
                self.collapsed = keepCollapsed(
                    kept: self.collapsed,
                    session: CollapsedSession(machineId: machine, sessionId: session),
                    collapsed: collapsed
                )
                throw error
            }
        }
        let next = keepCollapsed(
            kept: self.collapsed,
            session: CollapsedSession(machineId: machine, sessionId: session),
            collapsed: collapsed
        )
        self.collapsed = next
        try file.write(next.map { Entry(machine: $0.machineId, session: $0.sessionId) })
    }

    deinit {
        // nothing to release: the file is written as each change is made
    }
}
