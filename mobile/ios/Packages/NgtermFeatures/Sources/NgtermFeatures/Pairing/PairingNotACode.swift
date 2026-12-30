import NgtermDesign
import SwiftUI

/// Says that the text given is no pairing code, on the page and to VoiceOver.
internal struct PairingNotACode: View {
    nonisolated internal static var message: String {
        String(localized: "That is not an ngterm pairing code. Use the code from Add Phone on the machine.")
    }

    internal var body: some View {
        InlineProblem(Self.message)
            .accessibilityIdentifier("pairing-not-a-code")
            .onAppear {
                AccessibilityNotification.Announcement(Self.message).post()
            }
    }
}
