import NgtermCore
import NgtermDesign
import SwiftUI

/// The pairing under way with the machine of `offer`: its address and where the pairing is, or the six digits to
/// compare with the machine's.
internal struct PairingProgressPage: View {
    internal let offer: PairingOffer
    internal let step: PairingStep
    internal let screen: ScreenAwake
    internal let onCancel: @MainActor () -> Void

    internal var body: some View {
        let machine = offer.machine
        PairingPage {
            VStack(alignment: .leading, spacing: Spacing.small) {
                Text("Pairing with \(offer.host)")
                    .font(.title2.bold())
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
                Text(verbatim: machine.address)
                    .font(Typography.address)
                    .foregroundStyle(Palette.secondaryText.color)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityLabel(machine.spokenAddress)
            }
            switch step {
            case .confirming(let digits):
                PairingDigits(digits: digits, screen: screen)
                Text("Check that \(offer.host) shows the same digits, and confirm there.")
                    .fixedSize(horizontal: false, vertical: true)

            case .connecting:
                waiting(String(localized: "Connecting"))

            case .waitingForHost:
                waiting(String(localized: "Waiting for the machine"))

            case .waitingForNetwork:
                waiting(String(localized: "Waiting for a network that reaches the machine"))
            }
            WideButton(String(localized: "Cancel"), action: onCancel)
                .accessibilityIdentifier("pairing-cancel")
        }
    }

    private func waiting(_ words: String) -> some View {
        HStack(spacing: Spacing.medium) {
            ProgressView()
            Text(words)
                .foregroundStyle(Palette.secondaryText.color)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("pairing-step")
        .onChange(of: words, initial: true) {
            AccessibilityNotification.Announcement(words).post()
        }
    }
}
