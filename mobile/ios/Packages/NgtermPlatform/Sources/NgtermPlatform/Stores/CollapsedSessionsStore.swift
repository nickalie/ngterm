import Foundation
import NgtermCore
import Observation

/// The sessions the user collapsed on either session list (mobile/android's `SessionList`), kept across restarts as
/// one JSON file in Application Support (`collapsed-sessions.json`), oldest first; the core says what stays after a
/// change (``keepCollapsed(kept:session:collapsed:)``: the newest ones).
///
/// A file that no longer decodes, or can't be read, reads as none collapsed, so every family shows open. A change
/// shows at once, and holds until the app's process ends when the file can't take it.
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

    /// The store kept in `directory`: the app's Application Support unless a test gives its own.
    public init(directory: URL = .applicationSupportDirectory) {
        file = JSONFile(directory: directory, name: Self.fileName)
        let entries = (try? file.read()) ?? []
        collapsed = entries.map { CollapsedSession(machineId: $0.machine, sessionId: $0.session) }
    }

    /// Collapses `session` on `machine` (`collapsed`) or opens it again.
    ///
    /// - Throws: ``StoreError/unwritable(reason:)`` when it can't write the change, which still holds until the
    ///   process ends.
    public func collapse(machine: String, session: String, collapsed: Bool) throws(StoreError) {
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
