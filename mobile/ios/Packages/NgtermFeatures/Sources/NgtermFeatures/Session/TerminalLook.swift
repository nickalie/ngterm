import NgtermCore
import NgtermDesign
import NgtermPlatform
import NgtermTerminal
import SwiftUI

/// How a session's terminals draw: in the look of its machine when the machine sends one, else in the palette Settings
/// picks (the theme's follows the appearance); the text size and the font are Settings'.
internal struct TerminalLook: Equatable {
    /// The palette.
    internal let palette: TerminalPalette
    /// The text size, in points.
    internal let textSize: Double
    /// The font's faces: `nil` is the system's monospace.
    internal let faces: TerminalFaces?
    /// Whether the terminals' ground is no ground for the app's own text: a machine chose it, or it is on the other
    /// side than the app.
    internal let isApart: Bool

    /// What stands around the panes, under the app's own text: the terminals' ground, or the system's where they are
    /// apart.
    internal var surround: Color {
        isApart ? Color(uiColor: .systemBackground) : ground
    }

    /// The terminals' ground.
    internal var ground: Color {
        Color(uiColor: palette.background.uiColor)
    }

    /// The look `settings` give in the dark appearance when `isDark`, the light one otherwise.
    internal init(_ settings: AppSettings, isDark: Bool) {
        self.init(settings, isDark: isDark, host: nil)
    }

    /// The look `settings` give in the dark appearance when `isDark`, the light one otherwise, for a session whose
    /// machine sends `host`.
    internal init(_ settings: AppSettings, isDark: Bool, host: HostLook?) {
        let chosen: TerminalPalette =
            switch settings.palette {
            case .copper:
                .copper

            case .drafting:
                .drafting

            case .ghostty:
                .ghostty

            case .theme:
                .matching(isDark: isDark)
            }
        palette = host.map(TerminalPalette.host) ?? chosen
        isApart = host != nil || chosen.isDark != isDark
        textSize = Double(settings.textSize)
        faces = settings.font == .jetBrainsMono ? Fonts.terminalFaces : nil
    }

    /// What the pane `spot` and its gutter stand on: the terminal's ground, but what stands around the panes under a
    /// chat, and under a veil, which the terminal's ground would frame.
    @MainActor
    internal func ground(of spot: PaneSpot) -> Color {
        isOnSurround(spot) ? surround : ground
    }

    /// The focus bar in the gutter of the pane `spot`: `tint`, moved until it shows on the terminals' ground.
    ///
    /// Where the gutter stands on the app's own ground, the tint shows as it is.
    @MainActor
    internal func bar(_ tint: RGB, of spot: PaneSpot) -> RGB {
        guard !isApart || !isOnSurround(spot) else {
            return tint
        }
        return tint.readable(on: [palette.background], minimum: Contrast.graphic)
    }

    @MainActor
    private func isOnSurround(_ spot: PaneSpot) -> Bool {
        spot.isChatView || spot.cover?.veils == true
    }
}
