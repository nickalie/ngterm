import Foundation

/// One Share of the log: its share sheet asks for the file more than once, and at the same time, and every ask gets
/// the one export.
@MainActor
internal final class LogShare {
    /// The export, from the sheet's first ask on.
    internal var file: Task<URL, any Error>?

    deinit {
        // nothing to release: an export under way ends by itself
    }
}
