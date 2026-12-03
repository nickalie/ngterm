import NgtermCore

extension RemoteSession {
    /// The session as the search reads it, under its parent.
    internal var listed: ListedSession {
        ListedSession(id: id, parent: parent, name: name, cwd: cwd, context: context, status: status)
    }
}
