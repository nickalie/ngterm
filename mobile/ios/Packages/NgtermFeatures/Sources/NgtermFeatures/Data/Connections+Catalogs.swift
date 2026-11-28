import NgtermCore

// Each headless machine's catalog state, as the core tells it: an edit lets the old connection's go, and its events
// that come after the edit, until the core has it, revive nothing.
extension Connections {
    internal func receivedCatalog(_ machineId: String, _ state: CatalogState) {
        if catalogHolds[machineId] == nil {
            catalogs[machineId] = state
        }
    }

    internal func holdCatalog(_ machineId: String) {
        catalogs[machineId] = nil
        catalogHolds[machineId, default: 0] += 1
    }

    // the new connection's catalog starts in its listing, after the connect: its first state must land
    internal func connectReleasingCatalog(_ machine: Machine, isEdited: Bool) async throws {
        defer {
            if isEdited {
                releaseCatalogHold(machine.id)
            }
        }
        try await core.connect(machine: machine)
    }

    internal func releaseCatalogHold(_ machineId: String) {
        guard let holds = catalogHolds[machineId] else {
            return
        }
        catalogHolds[machineId] = holds > 1 ? holds - 1 : nil
    }

    internal func forgetCatalog(_ machineId: String) {
        catalogs[machineId] = nil
        catalogHolds[machineId] = nil
    }
}
