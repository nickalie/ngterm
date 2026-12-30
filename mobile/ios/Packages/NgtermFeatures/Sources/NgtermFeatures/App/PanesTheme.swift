import SwiftUI

/// Has the shown panes of `graph` take the app's own terminal palette and its side, now and at each change.
internal struct PanesTheme: ViewModifier {
    @Environment(\.colorScheme)
    private var colorScheme

    internal let graph: AppGraph

    internal func body(content: Content) -> some View {
        let isDark = colorScheme == .dark
        // a pinned palette stays as the appearance turns, but whether it is apart from the app does not
        let look = TerminalLook(graph.settings.settings, isDark: isDark)
        content.onChange(of: look, initial: true) { _, now in
            graph.panes.themed(now.palette, isDark: isDark)
        }
    }
}
