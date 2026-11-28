import NgtermCore

// The names the attached sessions' streams say, laid over each machine's last listing: a rename on a machine shows at
// once, though the machine is listed only now and then.
extension Connections {
    // a stream's word on its session's name (a blank one says nothing); it reaches the listing once the session is
    // attached, as one may land before its attach is recorded
    internal func named(_ machineId: String, _ sessionId: String, _ name: String) {
        guard !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return
        }
        streamNames[SessionKey(machineId: machineId, sessionId: sessionId)] = name
        if attached[machineId]?.contains(sessionId) == true {
            renamed(machineId)
        }
    }

    /// Lays the names the attached sessions' streams said over the machine's last listing again.
    internal func renamed(_ machineId: String) {
        guard let listing = listings[machineId] else {
            return
        }
        let named = withStreamNames(machineId, listing)
        if trees[machineId] != named {
            trees[machineId] = named
        }
    }

    // the machine's listing, its attached sessions under the names their streams said
    internal func withStreamNames(_ machineId: String, _ sessions: [RemoteSession]) -> [RemoteSession] {
        let attachedHere = attached[machineId] ?? []
        return sessions.map { session in
            guard attachedHere.contains(session.id),
                let said = streamNames[SessionKey(machineId: machineId, sessionId: session.id)], said != session.name
            else {
                return session
            }
            var renamed = session
            renamed.name = said
            return renamed
        }
    }
}
