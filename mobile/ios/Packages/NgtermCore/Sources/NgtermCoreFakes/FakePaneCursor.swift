#if NGTERM_FAKES
    /// A cursor a view gave a ``FakePane`` for its terminal to start from.
    public struct FakePaneCursor: Hashable, Sendable {
        /// Its style by Ghostty's name; `nil` is Ghostty's default.
        public let style: String?
        /// Whether it blinks, as it does by Ghostty's default.
        public let blinks: Bool

        /// The cursor in `style` that `blinks`.
        public init(style: String?, blinks: Bool) {
            self.style = style
            self.blinks = blinks
        }
    }
#endif
