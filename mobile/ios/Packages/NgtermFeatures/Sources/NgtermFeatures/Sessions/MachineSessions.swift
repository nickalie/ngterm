import NgtermCore
import NgtermPlatform

/// What a machine's sessions screen knows: the machine, its link, its sessions and what is under way on them, the app
/// it runs and each session's that isn't ngterm's (mobile/android's `MachineSessions`).
public struct MachineSessions: Hashable, Sendable {
    /// The machine.
    public var machine: StoredMachine
    /// Where its connection stands.
    public var link: Link
    /// Whether the machine has listed its sessions since it connected.
    public var isListed: Bool
    /// The last listing: none before one.
    public var sessions: [RemoteSession]
    /// Why the last listing failed, until one lands.
    public var failure: String?
    /// The sessions this app has attached, by id.
    public var attached: Set<String>
    /// Whether the device has no network.
    public var isOffline: Bool
    /// Whether a pull to refresh is under way.
    public var isRefreshing: Bool
    /// The sessions whose End is under way, by id.
    public var ending: Set<String>
    /// The app the machine runs, as a listing said; `nil`: ngterm, or not said.
    public var peer: MachinePeer?
    /// The app of each session that isn't ngterm's, by session id: a machine may run both.
    public var sessionPeers: [String: MachinePeer]
    /// The session whose Duplicate is under way, by id.
    public var duplicating: String?
    /// Whether a create (a New session, a Duplicate) is under way on this device, from any screen: none takes another.
    public var isCreating: Bool
    /// Why the machine's agterm lists no session, as its last listing said.
    public var hint: String?
    /// Where a headless machine's catalog stream is, which its list follows live; `nil` for a machine that keeps its
    /// plain listing.
    public var catalog: CatalogState?
    /// What the search and the collapsed sessions leave; `nil` shows every session, open.
    public var filter: SessionsFilter?
    /// How far back the list goes.
    public var recent = RecentSpan.all
    /// What the attached sessions' programs show of their work, by session id.
    public var progress: [String: RemoteProgress] = [:]

    /// What the app the machine runs lacks, for the list's footer, or, on a machine that runs ngterm beside it, what
    /// the app of its first listed session that isn't ngterm's lacks; `nil` when every session is ngterm's.
    public var peerNote: String? {
        if let peer, peer.isForeign {
            return peer.note
        }
        return sessions.lazy.compactMap { sessionPeers[$0.id] }.first(where: \.isForeign)?.note
    }

    /// The screen's facts: `machine` with its `link`, its `sessions` when it `isListed`, why the last listing
    /// `failure`d, what is `attached`, whether the device `isOffline`, a refresh is under way, which sessions are
    /// `ending`, the app it runs (`peer`) and each session's that isn't ngterm's (`sessionPeers`), which session is
    /// `duplicating`, whether a create `isCreating`, why its agterm lists nothing (`hint`), where its catalog
    /// stream is (`catalog`), and what the search and the collapsed sessions leave (`filter`).
    public init(
        machine: StoredMachine,
        link: Link,
        isListed: Bool,
        sessions: [RemoteSession],
        failure: String?,
        attached: Set<String>,
        isOffline: Bool,
        isRefreshing: Bool = false,
        ending: Set<String> = [],
        peer: MachinePeer? = nil,
        sessionPeers: [String: MachinePeer] = [:],
        duplicating: String? = nil,
        isCreating: Bool = false,
        hint: String? = nil,
        catalog: CatalogState? = nil,
        filter: SessionsFilter? = nil
    ) {
        self.machine = machine
        self.link = link
        self.isListed = isListed
        self.sessions = sessions
        self.failure = failure
        self.attached = attached
        self.isOffline = isOffline
        self.isRefreshing = isRefreshing
        self.ending = ending
        self.peer = peer
        self.sessionPeers = sessionPeers
        self.duplicating = duplicating
        self.isCreating = isCreating
        self.hint = hint
        self.catalog = catalog
        self.filter = filter
    }
}
