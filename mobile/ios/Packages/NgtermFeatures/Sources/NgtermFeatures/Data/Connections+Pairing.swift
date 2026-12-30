import NgtermCore

// The pairings under way: each is about a machine the app doesn't have yet.
extension Connections {
    /// Pairs with the machine of the code of `request`.
    ///
    /// Its steps show in ``pairings`` and the questions of its logins in ``links``, until this returns. The caller
    /// saves the machine of a ``PairingOutcome/paired(machine:)``.
    ///
    /// - Throws: ``MobileError/Cancelled`` after ``cancelPairing(machineId:)``, or ``MobileError/Stopped``.
    public func pair(_ request: PairingRequest) async throws -> PairingOutcome {
        pairings[request.machineId] = .connecting
        defer { endPairing(request.machineId) }
        return try await core.pair(request: request)
    }

    /// Cancels the pairing that makes `machineId`, if it is under way.
    public func cancelPairing(machineId: String) {
        guarded { try core.cancelPairing(machineId: machineId) }
    }
}
