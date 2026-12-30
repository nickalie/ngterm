import NgtermDesign
import NgtermPlatform
import SwiftUI

/// The question about the host key `fingerprint` that `machine` offered at its first connection.
///
/// Trust and connect pins it and connects; Don't connect refuses it. A pairing asks it too, once its code names the
/// key (`isListed`).
internal struct HostKeyPage: View {
    internal let machine: StoredMachine
    internal let fingerprint: String
    internal let isListed: Bool
    internal let onAnswer: @MainActor (Bool) -> Void

    internal var body: some View {
        PromptPage(
            tone: .attention,
            title: String(localized: "Trust \(machine.title)?"),
            machine: machine,
            message: String(
                localized: """
                    This is the first connection to \(machine.title). Compare its host key's fingerprint \
                    with the one the machine shows before you trust it.
                    """
            )
        ) {
            ValuePlate(String(localized: "Fingerprint"), value: fingerprint)
            if isListed {
                FormHint(String(localized: "The pairing code names this key."), .note)
            }
            ValuePlate(String(localized: "On the machine, run"), value: command) {
                CopyButton(command)
            }
            VStack(spacing: Spacing.small) {
                Button {
                    onAnswer(true)
                } label: {
                    Text("Trust and connect")
                        .frame(maxWidth: .infinity)
                }
                .prominentAction()
                .accessibilityIdentifier("trust-host-key")
                Button {
                    onAnswer(false)
                } label: {
                    Text("Don't connect")
                        .frame(maxWidth: .infinity, minHeight: Spacing.hitTarget)
                }
                .accessibilityIdentifier("decline-host-key")
            }
            .padding(.top, Spacing.small)
        }
        .navigationBarTitleDisplayMode(.inline)
    }

    private var command: String {
        Self.fingerprintCommand(port: machine.port)
    }

    /// What prints, on a machine whose ssh server listens on `port`, its host key fingerprints, of every kind it has.
    internal static func fingerprintCommand(port: UInt16) -> String {
        let option = port == StoredMachine.sshPort ? "" : "-p \(port) "
        return "ssh-keyscan \(option)localhost 2>/dev/null | ssh-keygen -lf -"
    }
}
