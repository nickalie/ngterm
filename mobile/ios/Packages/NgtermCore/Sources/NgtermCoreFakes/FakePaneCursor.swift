#if NGTERM_FAKES
    /// A cursor a view gave a ``FakePane`` for its terminal to start from.
    public struct FakePaneCursor: Hashable, Sendable {
        /// Its style by Ghostty's name; `nil` is Ghostty's default.
        public let style: String?
        // swiftlint:disable discouraged_optional_boolean - unset differs from on
        /// Whether it blinks, whatever a program says; `nil` leaves it to the programs.
        public let blinks: Bool?

        /// The cursor in `style` that `blinks`.
        public init(style: String?, blinks: Bool?) {
            self.style = style
            self.blinks = blinks
        }
        // swiftlint:enable discouraged_optional_boolean
    }
#endif
