import NgtermCore
import Observation

/// A page that a machine opened, as the app shows it: what the core says of it, and what draws it.
@preconcurrency
@MainActor
@Observable
public final class OpenPage: Identifiable {
    /// What the core last said of the page.
    public internal(set) var page: RemotePage
    /// The address that the user may open in the browser, until they answered.
    public internal(set) var offer: String?
    /// Whether the user has read that the page takes no files here.
    public var isFilesNoteRead = false
    /// What draws the page; the core commands it from the moment the page opens.
    @ObservationIgnored internal var browser: (any PageBrowsing)?

    /// The page's id at the core.
    nonisolated public let id: String

    /// The session that the page covers, or the page session itself.
    public var session: SessionKey {
        SessionKey(machineId: page.machineId, sessionId: page.sessionId)
    }

    /// The page `page`, with nothing that draws it yet.
    internal init(_ page: RemotePage) {
        self.page = page
        id = page.id
    }

    deinit {
        // the pages close what draws it
    }
}
