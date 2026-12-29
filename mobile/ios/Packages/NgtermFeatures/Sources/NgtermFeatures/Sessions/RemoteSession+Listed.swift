import NgtermCore
import NgtermDesign

extension RemoteSession {
    /// The session as the search and the recent filter read it, under its parent, with the status word its row shows.
    internal var listed: ListedSession {
        ListedSession(
            id: id,
            parent: parent,
            name: name,
            cwd: cwd,
            context: context,
            status: status.map(AgentState.word(for:)),
            statusSinceMs: statusSinceMs,
            waits: sessionWaits(self)
        )
    }
}
