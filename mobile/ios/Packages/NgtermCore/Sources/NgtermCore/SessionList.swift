import NgtermCoreBindings

/// The rows of `sessions` (a list on `machineId`, each parent before its companions) that show for `query` with the
/// `collapsed` sessions closed, in the list's order (crates/ngterm-mobile, session_list.rs's `shown_sessions`): every
/// word of the query in a session's name, directory, context or status, a match keeping its parents; a collapsed
/// session hides its companions unless a match among them holds it open.
///
/// With `recentSinceMs`, only the sessions that are busy, wait for the user or changed their status since that time
/// (milliseconds since the epoch) match.
public func shownSessions(
    machineId: String,
    sessions: [ListedSession],
    query: String,
    collapsed: [CollapsedSession],
    recentSinceMs: Int64? = nil
) -> [ShownSession] {
    NgtermCoreBindings.shownSessions(
        machineId: machineId,
        sessions: sessions,
        query: query,
        collapsed: collapsed,
        recentSinceMs: recentSinceMs
    )
}

/// Whether `session` waits for the user: it is live, and is blocked or has a held question (session_list.rs's
/// `session_waits`).
public func sessionWaits(_ session: RemoteSession) -> Bool {
    NgtermCoreBindings.sessionWaits(session: session)
}

/// The sessions of all `machines` that wait for the user, in the machines' order (session_list.rs's
/// `waiting_sessions`).
public func waitingSessions(_ machines: [MachineSessions]) -> [WaitingSession] {
    NgtermCoreBindings.waitingSessions(machines: machines)
}

/// What is kept after `session` was collapsed (`collapsed`) or opened again (session_list.rs's `keep_collapsed`):
/// `kept` without it, then with it last when collapsed, cut to the newest ones.
public func keepCollapsed(
    kept: [CollapsedSession],
    session: CollapsedSession,
    collapsed: Bool
) -> [CollapsedSession] {
    NgtermCoreBindings.keepCollapsed(kept: kept, session: session, collapsed: collapsed)
}
