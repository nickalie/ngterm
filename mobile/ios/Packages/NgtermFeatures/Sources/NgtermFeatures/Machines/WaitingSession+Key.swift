import NgtermCore

extension WaitingSession {
    /// Which session it is.
    internal var key: SessionKey {
        SessionKey(machineId: machineId, sessionId: session.id)
    }
}
