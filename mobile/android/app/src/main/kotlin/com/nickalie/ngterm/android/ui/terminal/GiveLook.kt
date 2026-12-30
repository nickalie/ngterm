package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.ReadOnlyComposable
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.android.ui.theme.TerminalPalette
import com.nickalie.ngterm.android.ui.theme.dark

/** The side its terminal reports to programs that ask: a machine's palette has its own, the app's follow the app. */
internal val TerminalPalette.reportsDark: Boolean
    @Composable @ReadOnlyComposable
    get() = if (host != null) dark else NgtermTheme.dark

/**
 * Gives [state]'s pane [palette] and its side, now and at each change: from its view, or from the chat in its view's
 * place, since its programs still ask for them there.
 */
@Composable
internal fun GiveLook(
    state: TerminalState,
    palette: TerminalPalette = NgtermTheme.terminal,
    dark: Boolean = palette.reportsDark,
) = LaunchedEffect(state, palette, dark) { state.look(palette, dark) }
