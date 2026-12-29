extension Connections {
    /// Connects again the unreachable machines that sign in with one of the keys `ids`.
    internal func retryKeys(_ ids: Set<String>) {
        for machine in records.values where ids.contains(machine.keyId) {
            if case .unreachable = link(of: machine.id) {
                connect(machine)
            }
        }
    }
}
