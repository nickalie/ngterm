import NgtermDesign
import SwiftUI

/// Says what the text given is when it is no pairing code of ngterm, on the page and one time to VoiceOver.
internal struct PairingNotACode: View {
    nonisolated internal static var message: String {
        String(localized: "That is not an ngterm pairing code. Use the code from Add Phone on the machine.")
    }

    internal let refusal: PairingRefusal

    internal var body: some View {
        InlineProblem(refusal.message)
            .accessibilityIdentifier("pairing-not-a-code")
            .onChange(of: refusal, initial: true) {
                AccessibilityNotification.Announcement(refusal.message).post()
            }
    }
}
