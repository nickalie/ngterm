import NgtermCore
import NgtermDesign

extension PageTheme {
    /// The colors of `palette`, as the core takes them.
    internal init(_ palette: TerminalPalette) {
        self.init(
            background: palette.background.description,
            foreground: palette.foreground.description,
            dark: Contrast.ratio(palette.background, .white) >= Contrast.text,
            palette: palette.ansi.map(\.description)
        )
    }
}
