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
