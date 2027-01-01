import NgtermDesign
import SwiftUI

/// The digits as the machine groups them, large; VoiceOver says each one, not a number of six digits.
///
/// They keep the screen on while they show: a device that locks stops the pairing, and its code is used by then.
internal struct PairingDigits: View {
    nonisolated private static let group = 3

    internal let digits: String
    internal let screen: ScreenAwake
    @State private var holder = UUID()

    internal var body: some View {
        Text(verbatim: Self.grouped(digits))
            .font(Fonts.mono(.largeTitle))
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityLabel(Self.spoken(digits))
            .accessibilityIdentifier("pairing-digits")
            .onAppear {
                AccessibilityNotification.Announcement(Self.spoken(digits)).post()
                screen.hold(holder, wanted: true)
            }
            .onDisappear {
                screen.hold(holder, wanted: false)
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
