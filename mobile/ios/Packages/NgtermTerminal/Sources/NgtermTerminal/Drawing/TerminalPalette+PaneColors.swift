import NgtermCore
import NgtermDesign

extension TerminalPalette {
    /// The palette as the pane's colors: the ground, the text, the cursor (none for a machine's that follows its text)
    /// and the 16 ANSI colors; the selection is the view's to draw.
    public var paneColors: PaneColors {
        let drawn: RGB? = if let host { host.color } else { cursor }
        return PaneColors(
            foreground: foreground.argb,
            background: background.argb,
            cursor: drawn?.argb,
            palette: ansi.map(\.argb)
        )
    }
}

extension PaneClient {
    /// Gives the pane the look `palette` in the dark appearance when `isDark`: its colors, and its machine's cursor or
    /// Ghostty's.
    ///
    /// A program that asks for light or dark is told the side of a machine's palette, or the app's with the app's own.
    public func setLook(_ palette: TerminalPalette, inDark isDark: Bool) {
        let isDarkSide = palette.host == nil ? isDark : palette.isDark
        // a pane with no terminal gives its next one these anyway
        try? setColors(colors: palette.paneColors, scheme: isDarkSide ? .dark : .light)
        try? setCursor(style: palette.host?.style, blink: palette.host?.blinks)
    }
}
