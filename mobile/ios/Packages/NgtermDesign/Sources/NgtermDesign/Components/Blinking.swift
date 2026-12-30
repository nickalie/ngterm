import SwiftUI

/// Fades a glyph out and in while its origin asks for it, as the desktop does; with Reduce Motion on it stands still.
internal struct Blinking: ViewModifier {
    // as faint as the desktop's glyph gets
    private static let faint = 0.2

    @Environment(\.accessibilityReduceMotion)
    private var reduceMotion
    @Environment(\.standsStill)
    private var standsStill

    internal let isOn: Bool

    internal func body(content: Content) -> some View {
        if isOn, !reduceMotion, !standsStill {
            content.phaseAnimator([1, Self.faint]) { glyph, opacity in
                glyph.opacity(opacity)
            } animation: { _ in
                .easeInOut(duration: Motion.blink)
            }
        } else {
            content
        }
    }
}
