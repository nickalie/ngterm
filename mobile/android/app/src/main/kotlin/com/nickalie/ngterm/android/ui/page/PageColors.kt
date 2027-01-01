package com.nickalie.ngterm.android.ui.page

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import com.nickalie.ngterm.android.data.Pages
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.android.ui.theme.TEXT_CONTRAST
import com.nickalie.ngterm.android.ui.theme.TerminalPalette
import com.nickalie.ngterm.android.ui.theme.contrastRatio
import com.nickalie.ngterm.core.ffi.PageTheme

/** Hands [pages] the colors of the terminals, as Settings and the theme give them. */
@Composable
internal fun PageColors(pages: Pages) {
    val palette = NgtermTheme.terminal
    LaunchedEffect(pages, palette) { pages.wear(palette.pageTheme()) }
}

/** This palette as the core takes the colors of a page. */
internal fun TerminalPalette.pageTheme() =
    PageTheme(
        background = background.hex(),
        foreground = foreground.hex(),
        dark = contrastRatio(background, Color.White) >= TEXT_CONTRAST,
        palette = ansi.map { it.hex() },
    )

private fun Color.hex(): String = "#%06x".format(toArgb() and RGB)

private const val RGB = 0xFFFFFF
