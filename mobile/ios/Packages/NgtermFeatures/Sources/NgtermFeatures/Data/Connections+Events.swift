import NgtermCore

// What the connections read of the core's events.
extension Connections {
    /// The machine that an event about a connection is about: its state, its questions, its listing.
    internal static func machineId(of event: MobileEvent) -> String? {
        switch event {
        case .machineState(let machineId, _),
            .hostKeyUnknown(let machineId, _),
            .hostKeyChanged(let machineId, _, _),
            .signInRequested(let machineId, _, _),
            .tree(let machineId, _, _),
            .catalog(let machineId, _),
            .pairing(let machineId, _):
            machineId

        default:
            nil
        }
    }
}
