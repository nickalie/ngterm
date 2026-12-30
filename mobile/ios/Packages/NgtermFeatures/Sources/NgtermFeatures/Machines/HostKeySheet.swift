import NgtermPlatform
import SwiftUI

/// The first connection to `machine`, which offered `fingerprint` and waits for the user (``HostKeyPage``); swiping
/// the sheet away refuses it.
internal struct HostKeySheet: View {
    internal let machine: StoredMachine
    internal let fingerprint: String
    internal let onAnswer: @MainActor (Bool) -> Void

    internal var body: some View {
        NavigationStack {
            HostKeyPage(machine: machine, fingerprint: fingerprint, isListed: false, onAnswer: onAnswer)
        }
    }
}
