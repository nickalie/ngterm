import NgtermDesign
import SwiftUI

/// The digits as the machine groups them, large; VoiceOver says each one, not a number of six digits.
internal struct PairingDigits: View {
    nonisolated private static let group = 3

    internal let digits: String

    internal var body: some View {
        Text(verbatim: Self.grouped(digits))
            .font(Fonts.mono(.largeTitle))
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityLabel(Self.spoken(digits))
            .accessibilityIdentifier("pairing-digits")
            .onAppear {
                AccessibilityNotification.Announcement(Self.spoken(digits)).post()
            }
    }

    /// `digits` in groups of three.
    nonisolated internal static func grouped(_ digits: String) -> String {
        stride(from: 0, to: digits.count, by: group)
            .map { start in String(digits.dropFirst(start).prefix(group)) }
            .joined(separator: " ")
    }

    /// `digits` one by one, in words.
    nonisolated internal static func spoken(_ digits: String) -> String {
        String(localized: "Digits \(digits.map(String.init).joined(separator: " "))")
    }
}
