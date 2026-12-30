package com.nickalie.ngterm.android

import com.nickalie.ngterm.core.ffi.HostLook

private fun colors(vararg rgb: Long): List<UInt> = rgb.map { (0xFF000000 or it).toUInt() }

/** What a machine with a light terminal sends (Solarized Light's colors): a thin cursor of its own that blinks. */
val LightHostLook =
    HostLook(
        foreground = 0xFF657B83u,
        background = 0xFFFDF6E3u,
        cursor = 0xFFDC322Fu,
        palette =
            colors(
                0x073642,
                0xDC322F,
                0x859900,
                0xB58900,
                0x268BD2,
                0xD33682,
                0x2AA198,
                0xEEE8D5,
                0x002B36,
                0xCB4B16,
                0x586E75,
                0x657B83,
                0x839496,
                0x6C71C4,
                0x93A1A1,
                0xFDF6E3,
            ),
        cursorStyle = "bar",
        cursorBlink = null,
    )

/** What a machine with a dark terminal sends (Dracula's colors): a steady underline in the color of its text. */
val DarkHostLook =
    HostLook(
        foreground = 0xFFF8F8F2u,
        background = 0xFF282A36u,
        cursor = null,
        palette =
            colors(
                0x21222C,
                0xFF5555,
                0x50FA7B,
                0xF1FA8C,
                0xBD93F9,
                0xFF79C6,
                0x8BE9FD,
                0xF8F8F2,
                0x6272A4,
                0xFF6E6E,
                0x69FF94,
                0xFFFFA5,
                0xD6ACFF,
                0xFF92DF,
                0xA4FFFF,
                0xFFFFFF,
            ),
        cursorStyle = "underline",
        cursorBlink = false,
    )
