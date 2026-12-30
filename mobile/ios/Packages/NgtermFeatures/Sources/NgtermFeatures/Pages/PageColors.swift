import NgtermDesign
import SwiftUI

/// Hands the pages the colors of the terminals, as Settings and the appearance give them.
internal struct PageColors: ViewModifier {
    @Environment(\.colorScheme)
    private var colorScheme

    internal let graph: AppGraph

    private var palette: TerminalPalette {
        TerminalLook(graph.settings.settings, isDark: colorScheme == .dark).palette
    }

    internal func body(content: Content) -> some View {
        content.onChange(of: palette, initial: true) { _, now in
            graph.pages.wear(now)
        }
    }
}
