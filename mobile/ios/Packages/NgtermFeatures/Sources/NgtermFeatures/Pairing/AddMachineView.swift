import NgtermPlatform
import SwiftUI

/// Add machine: by a pairing code, or by hand through the machine form in the same sheet.
internal struct AddMachineView: View {
    @Environment(\.dismiss)
    private var dismiss

    private let machines: MachinesModel
    private let onOpen: @MainActor (String) -> Void
    @State private var pairing: PairingModel
    @State private var isByHand = false

    internal var body: some View {
        if isByHand {
            MachineFormView(model: machines, target: .add, showsProblems: false)
        } else {
            PairingView(model: pairing) {
                isByHand = true
            } onOpen: { machineId in
                dismiss()
                onOpen(machineId)
            } onClose: {
                dismiss()
            }
        }
    }

    /// Add machine to `machines`; `onOpen` shows the sessions of a machine just paired.
    internal init(machines: MachinesModel, onOpen: @escaping @MainActor (String) -> Void) {
        self.machines = machines
        self.onOpen = onOpen
        _pairing = State(initialValue: machines.makePairing())
    }
}
