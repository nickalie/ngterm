/// What one `Pane.frame` call brings: the header, the rows that changed, the whole selection, and the images when they
/// changed.
public struct FrameUpdate: Sendable {
    /// The header.
    public let header: TerminalHeader
    /// The rows that changed since the frame asked after, top to bottom.
    public let rows: [TerminalRow]
    /// Every row the selection crosses, changed or not.
    public let selection: [SelectedSpan]

    /// All the images; `nil` when they are as they were, or when a full frame has none.
    public let images: ScreenImages?

    /// An update of `rows` under `header`, with `selection` and the images `images` when they changed.
    public init(
        header: TerminalHeader,
        rows: [TerminalRow],
        selection: [SelectedSpan],
        images: ScreenImages? = nil
    ) {
        self.header = header
        self.rows = rows
        self.selection = selection
        self.images = images
    }
}
