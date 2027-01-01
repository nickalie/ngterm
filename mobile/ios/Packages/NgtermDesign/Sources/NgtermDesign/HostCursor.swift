/// The cursor of a session's machine, which its terminal starts from.
public struct HostCursor: Hashable, Sendable {
    /// Its color; `nil` follows the text under it.
    public let color: RGB?
    /// Its style by Ghostty's name; `nil` is Ghostty's default, a block.
    public let style: String?
    // swiftlint:disable discouraged_optional_boolean - unset differs from on
    /// Whether it blinks, whatever a program says; `nil` leaves it to the programs, and blinks until one does.
    public let blinks: Bool?

    /// A cursor in `color` and `style` that `blinks`: Ghostty's by default.
    public init(color: RGB? = nil, style: String? = nil, blinks: Bool? = nil) {
        self.color = color
        self.style = style
        self.blinks = blinks
    }
    // swiftlint:enable discouraged_optional_boolean
}
