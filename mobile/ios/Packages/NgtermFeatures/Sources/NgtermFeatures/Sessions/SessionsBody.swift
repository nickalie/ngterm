import Foundation
import NgtermCore

/// What the body of a machine's sessions screen is, by its link and its listing (mobile/android's `SessionsBody`).
public enum SessionsBody: Hashable, Sendable {
    /// Connecting, or waiting for the answer a sheet over the app asks for (a host key, a sign-in).
    case connecting
    /// The machine has no sessions; `failure` is why the last refresh failed, if it did.
    case empty(failure: String?)
    /// The machine's host key changed: nothing connects until it is reviewed.
    case hostKeyChanged
    /// The sessions could not be listed, for `reason`, and there is no earlier listing.
    case listFailed(reason: String)
    /// The machine has no `ngtermctl` on the PATH of ssh logins (the shell's `reason`).
    case missingCli(reason: String)
    /// The search for `query` finds no session among those of `recent`; `failure` is why the last refresh failed, if it
    /// did.
    case noMatch(query: String, recent: RecentSpan, failure: String?)
    /// No session is busy, waits or changed within `recent`; not `isTimed` when the machine told that it doesn't say
    /// when its sessions changed.
    ///
    /// `failure` is why the last refresh failed, if it did.
    case noneRecent(recent: RecentSpan, isTimed: Bool, failure: String?)
    /// Not connected and not trying; `isDeviceOffline` when the device has no network either.
    case notConnected(isDeviceOffline: Bool)
    /// Connected; the first listing is on its way.
    case reading
    /// The connection dropped; the core tries again at `retryAt`.
    case reconnecting(retryAt: Date)
    /// The sessions by family (a parent, then its companions right under it), in the machine's order of parents: the
    /// families with a session this app has `attached` (the top-level sessions' first), then the others: the `topLevel`
    /// sessions' (in no workspace), then the rest (`others`).
    ///
    /// `failure` is why the last refresh failed, if it did (the list is the one before). The search, the recent choice
    /// and the collapsed sessions leave out what they hide.
    case sessions(attached: [SessionLine], topLevel: [SessionLine], others: [SessionLine], failure: String?)
    /// The machine can't be reached, for `reason`.
    case unreachable(reason: String)

    // the CLI every remote call runs (ngterm-core's REMOTE_CLI)
    private static let remoteCli = "ngtermctl"

    /// The body for `state`.
    public init(_ state: MachineSessions) {
        switch state.link {
        case .connected:
            self = Self.listing(state)

        case .offline:
            self = .notConnected(isDeviceOffline: state.isOffline)

        // a host key question and a sign-in are sheets over the app while the connect waits
        case .connecting, .hostKeyUnknown, .signIn:
            self = .connecting

        case .reconnecting(let retryAt):
            self = .reconnecting(retryAt: retryAt)

        case .unreachable(let reason):
            self = .unreachable(reason: reason)

        case .hostKeyChanged:
            self = .hostKeyChanged
        }
    }

    /// Whether `reason` is the far shell saying it has no `ngtermctl` (`/bin/sh: 1: ngtermctl: not found`, bash's
    /// `command not found`, env's `No such file or directory`): the core passes the shell's own words on.
    public static func isMissingCli(_ reason: String) -> Bool {
        let text = reason.lowercased()
        return text.contains(remoteCli) && (text.contains("not found") || text.contains("no such file"))
    }

    // the line adds that a row which opens nothing here has no terminal to copy
    private static func canDuplicate(_ session: RemoteSession, _ state: MachineSessions) -> Bool {
        !state.isCreating && !state.ending.contains(session.id)
    }

    private static func listing(_ state: MachineSessions) -> Self {
        guard state.isListed else {
            guard let failure = state.failure else {
                return .reading
            }
            return isMissingCli(failure) ? .missingCli(reason: failure) : .listFailed(reason: failure)
        }
        let listed = state.sessions
        if listed.isEmpty {
            return .empty(failure: state.failure)
        }
        let names = Dictionary(listed.map { ($0.id, $0.name) }) { first, _ in first }
        let rows = state.filter.map { filter in Dictionary(filter.rows.map { ($0.id, $0) }) { first, _ in first } }
        // the machine's own badge, in the title, already says it when every session is that app's
        let ownApp = state.peer?.isForeign == true
        // a hidden companion still puts its family under Attached; the search keeps a match's parents
        let families = SessionFamilies.of(listed)
        let isMine = { (family: [RemoteSession]) in family.contains { state.attached.contains($0.id) } }
        let kept = { (part: [[RemoteSession]]) -> [SessionLine] in
            part.flatMap(\.self).filter { session in rows.map { $0[session.id] != nil } ?? true }.map { session in
                let row = rows?[session.id]
                return SessionLine(
                    session: session,
                    companionOf: session.parent.map { names[$0] ?? $0 },
                    isAttached: state.attached.contains(session.id),
                    isEnding: state.ending.contains(session.id),
                    isDuplicating: state.duplicating == session.id,
                    canDuplicate: Self.canDuplicate(session, state),
                    peer: ownApp ? nil : state.sessionPeers[session.id].flatMap { $0.isForeign ? $0 : nil },
                    host: state.machine.title,
                    companions: row.map { Int($0.companions) } ?? 0,
                    isCollapsed: row?.collapsed ?? false,
                    isCollapsible: row?.collapsible ?? false,
                    progress: state.progress[session.id]
                )
            }
        }
        let mine = kept(families.filter(isMine))
        let rest = families.filter { !isMine($0) }
        let topLevel = kept(rest.filter(SessionFamilies.isTopLevel))
        let others = kept(rest.filter { !SessionFamilies.isTopLevel($0) })
        guard !mine.isEmpty || !topLevel.isEmpty || !others.isEmpty else {
            let query = state.filter?.query ?? ""
            guard state.recent != .all, query.allSatisfy(\.isWhitespace) else {
                return .noMatch(query: query, recent: state.recent, failure: state.failure)
            }
            // nil: the machine has not told yet
            let isTimed = listed.contains { $0.statusTimed != false }
            return .noneRecent(recent: state.recent, isTimed: isTimed, failure: state.failure)
        }
        return .sessions(attached: mine, topLevel: topLevel, others: others, failure: state.failure)
    }
}
