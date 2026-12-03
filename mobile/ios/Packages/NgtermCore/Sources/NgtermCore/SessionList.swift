import NgtermCoreBindings

/// The rows of `sessions` (a list on `machineId`, each parent before its companions) that show for `query` with the
/// `collapsed` sessions closed, in the list's order (crates/ngterm-mobile, session_list.rs's `shown_sessions`): every
/// word of the query in a session's name, directory, context or status, a match keeping its parents; a collapsed
/// session hides its companions unless a match among them holds it open.
public func shownSessions(
    machineId: String,
    sessions: [ListedSession],
    query: String,
    collapsed: [CollapsedSession]
) -> [ShownSession] {
    NgtermCoreBindings.shownSessions(machineId: machineId, sessions: sessions, query: query, collapsed: collapsed)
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
