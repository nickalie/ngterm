import Foundation

/// The Rename session sheet while it is open: the session it renames and its name then, whether the rename is running,
/// and why the last one failed.
public struct RenameState: Hashable, Sendable {
    /// The session it renames, by id.
    public let sessionId: String
    /// Its name as the sheet opened: the field's first text.
    public let name: String
    /// Whether a rename is under way.
    public var isRunning: Bool
    /// Why the last rename failed (the core's words), until another starts.
    public var failure: String?

    /// A sheet renaming `sessionId`, now named `name`, with a rename `isRunning` or not, and the last one's `failure`.
    public init(sessionId: String, name: String, isRunning: Bool = false, failure: String? = nil) {
        self.sessionId = sessionId
        self.name = name
        self.isRunning = isRunning
        self.failure = failure
    }

    /// Whether Rename (its button or the field's Return) renames the session to `typed` now: not while a rename runs,
    /// nor to a blank name or the name it has.
    public func takesRename(_ typed: String) -> Bool {
        let trimmed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        return !isRunning && !trimmed.isEmpty && trimmed != name
    }
}
