#if NGTERM_FAKES
    import NgtermCore

    /// The looks machines send, for the tests of the views that take them (mobile/android's `HostLooks`).
    public enum FakeHostLook {
        // swiftlint:disable no_magic_numbers - each number is a color of the machine
        /// A machine with a light terminal (Solarized Light's colors): a thin cursor of its own that blinks.
        public static let light = HostLook(
            foreground: 0xFF65_7B83,
            background: 0xFFFD_F6E3,
            cursor: 0xFFDC_322F,
            palette: [
                0xFF07_3642, 0xFFDC_322F, 0xFF85_9900, 0xFFB5_8900, 0xFF26_8BD2, 0xFFD3_3682, 0xFF2A_A198, 0xFFEE_E8D5,
                0xFF00_2B36, 0xFFCB_4B16, 0xFF58_6E75, 0xFF65_7B83, 0xFF83_9496, 0xFF6C_71C4, 0xFF93_A1A1, 0xFFFD_F6E3,
            ],
            cursorStyle: "bar",
            cursorBlink: nil
        )

        /// A machine with a dark terminal (Dracula's colors): a steady underline in the color of its text.
        public static let dark = HostLook(
            foreground: 0xFFF8_F8F2,
            background: 0xFF28_2A36,
            cursor: nil,
            palette: [
                0xFF21_222C, 0xFFFF_5555, 0xFF50_FA7B, 0xFFF1_FA8C, 0xFFBD_93F9, 0xFFFF_79C6, 0xFF8B_E9FD, 0xFFF8_F8F2,
                0xFF62_72A4, 0xFFFF_6E6E, 0xFF69_FF94, 0xFFFF_FFA5, 0xFFD6_ACFF, 0xFFFF_92DF, 0xFFA4_FFFF, 0xFFFF_FFFF,
            ],
            cursorStyle: "underline",
            cursorBlink: false
        )
        // swiftlint:enable no_magic_numbers
    }
#endif
