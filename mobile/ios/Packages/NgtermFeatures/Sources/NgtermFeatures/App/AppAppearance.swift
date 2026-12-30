import NgtermPlatform
import SwiftUI
import UIKit

/// Settings' appearance on a window: the system's, or light or dark whatever the system's.
///
/// It sets the window's own style (`overrideUserInterfaceStyle`), so everything in the window follows, the sheets
/// over it and the terminal's palette (the theme's: Copper when dark, Drafting when light) included.
internal struct AppAppearance: UIViewRepresentable {
    internal let theme: ThemeChoice

    internal func makeUIView(context _: Context) -> WindowStyleView {
        WindowStyleView(frame: .zero)
    }

    internal func updateUIView(_ view: WindowStyleView, context _: Context) {
        switch theme {
        case .system:
            view.style = .unspecified

        case .light:
            view.style = .light

        case .dark:
            view.style = .dark
        }
    }
}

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

extension View {
    /// Draws this view's window in the appearance chosen in the settings of `graph`, and has the shown panes follow it.
    public func appAppearance(_ graph: AppGraph) -> some View {
        modifier(PanesTheme(graph: graph))
            .background {
                AppAppearance(theme: graph.settings.settings.theme)
                    .frame(width: 0, height: 0)
                    .accessibilityHidden(true)
            }
    }
}
