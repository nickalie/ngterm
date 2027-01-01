import NgtermCore

/// A session as the list shows it: the session, its parent's name when it is a companion, what is under way, whether
/// Duplicate takes a tap, its app when the machine's own is another (``peer``), the machine it is on (``host``), and
/// the companions under it: how many (``companions``), whether they are hidden (``isCollapsed``) and whether the row
/// offers to hide or show them (``isCollapsible``: not while a search match among them holds them open).
///
/// A machine's catalog lists page sessions too, and the row's line says what kind of page each is: a tap opens the
/// page. It also lists sessions that ended there, which show nothing here and are not attached (``isAttachable``). An
/// ended session whose server scratch still runs is the exception: it opens on that scratch.
public struct SessionLine: Hashable, Sendable, Identifiable {
    /// An action of a session row's context menu.
    public enum MenuItem: Hashable, Sendable {
        case attach
        case detach
        case duplicate
        case chatView
        case rename
        case end
    }

    /// The session.
    public let session: RemoteSession
    /// The name of the session it is a companion of (its id when that isn't listed); `nil` for none.
    public let companionOf: String?
    /// Whether this app has it attached.
    public let isAttached: Bool
    /// Whether its End is under way.
    public let isEnding: Bool
    /// Whether its Duplicate is under way.
    public let isDuplicating: Bool
    /// Whether Duplicate takes a tap: not for a row that opens nothing here (``isAttachable``) or a session that ended,
    /// nor while a create, or the session's End, is under way.
    public let canDuplicate: Bool
    /// The app it is a session of when its machine's own app is another (an agterm session beside ngterm's on a
    /// machine that runs both), for its row's badge; `nil` when the machine's app is its own.
    public let peer: MachinePeer?
    /// The name of the machine it is on, for the line of a session that ended there; empty when the line need not
    /// say it.
    public let host: String
    /// How many sessions the list holds under it, shown or not.
    public let companions: Int
    /// Whether its companions are hidden.
    public let isCollapsed: Bool
    /// Whether its row offers to hide or show its companions.
    public let isCollapsible: Bool
    /// What its program shows of its work, while the session is attached.
    public let progress: RemoteProgress?

    /// The title of the question it holds for the user: a tap opens the question, not the session.
    public var question: String? {
        session.question?.ask.title
    }

    /// Whether a tap attaches and opens it: a session that ended has nothing to show unless its server scratch still
    /// runs.
    public var isAttachable: Bool {
        Self.isAttachable(session)
    }

    /// What the row's context menu offers, in order: a row that opens nothing here has only Rename session and End
    /// session, and a page session, or an ended one that opens on its scratch, has no Duplicate session or Chat view.
    ///
    /// Chat view shows only while Settings' Agent chat view is on (`ChatViewToggle` hides it at other times).
    public var menu: [MenuItem] {
        guard isAttachable else {
            return [.rename, .end]
        }
        let open: MenuItem = isAttached ? .detach : .attach
        return session.ended || session.page != nil
            ? [open, .rename, .end]
            : [open, .duplicate, .chatView, .rename, .end]
    }

    /// The session's id.
    public var id: String {
        session.id
    }

    /// What the row says under the name: "Ended on build-01" for a session that ended there, the kind of a page row
    /// ("File page", "Web page"), "Companion of api" for a companion, else the session's context or, without one, its
    /// working directory.
    public var line: String? {
        if session.ended {
            return host.isEmpty ? String(localized: "Ended") : String(localized: "Ended on \(host)")
        }
        if let page = session.page {
            return Self.pageKind(page)
        }
        if let companionOf {
            return String(localized: "Companion of \(companionOf)")
        }
        if let context = session.context, !context.allSatisfy(\.isWhitespace) {
            return context
        }
        return session.cwd.allSatisfy(\.isWhitespace) ? nil : session.cwd
    }

    /// `session` as a companion of `companionOf` (or not), attached or not, being ended or duplicated or not, whether
    /// it `canDuplicate`, its app when its machine's own is another (`peer`), the machine it is on (`host`), and its
    /// `companions`, hidden or not (`isCollapsed`), behind a control or not (`isCollapsible`), and its program's
    /// `progress`.
    public init(
        session: RemoteSession,
        companionOf: String?,
        isAttached: Bool,
        isEnding: Bool,
        isDuplicating: Bool = false,
        canDuplicate: Bool = true,
        peer: MachinePeer? = nil,
        host: String = "",
        companions: Int = 0,
        isCollapsed: Bool = false,
        isCollapsible: Bool = false,
        progress: RemoteProgress? = nil
    ) {
        self.session = session
        self.companionOf = companionOf
        self.isAttached = isAttached
        self.isEnding = isEnding
        self.isDuplicating = isDuplicating
        self.canDuplicate = canDuplicate && !session.ended && session.page == nil
        self.peer = peer
        self.host = host
        self.companions = companions
        self.isCollapsed = isCollapsed
        self.isCollapsible = isCollapsible
        self.progress = progress
    }

    // a session that ended shows only its server scratch, while that runs
    private static func isAttachable(_ session: RemoteSession) -> Bool {
        !session.ended || session.scratch != nil
    }

    // a page row's kind as the catalog names it: a file the machine shows, or a web address
    private static func pageKind(_ kind: String) -> String {
        switch kind {
        case "file":
            String(localized: "File page")

        case "url":
            String(localized: "Web page")

        default:
            String(localized: "Page")
        }
    }
}
