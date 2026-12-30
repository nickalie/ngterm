package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import com.nickalie.ngterm.android.ui.theme.TerminalPalette
import com.nickalie.ngterm.android.ui.theme.dark

/** Gives the pane of [state] the look [palette], as the owner of the shown panes does in the app. */
@Composable
internal fun HasLook(
    state: TerminalState,
    palette: TerminalPalette,
) = LaunchedEffect(state, palette) { state.look(palette, palette.dark) }
