package com.nickalie.ngterm.android.ui.session

import com.nickalie.ngterm.android.data.LiveSessions
import com.nickalie.ngterm.android.data.session
import com.nickalie.ngterm.android.ui.terminal.TerminalState
import com.nickalie.ngterm.android.ui.theme.TerminalPalette
import com.nickalie.ngterm.android.ui.theme.dark
import com.nickalie.ngterm.android.ui.theme.hostPalette
import com.nickalie.ngterm.core.ffi.PaneRef
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map

/** The look of a pane: that of its session's machine, or the app's own ([themed]) when the machine sends none. */
class PaneLooks(
    private val live: LiveSessions,
) {
    private val own = MutableStateFlow<Pair<TerminalPalette, Boolean>?>(null)

    /** A look may have changed. */
    internal val changes: Flow<Unit> =
        combine(live.sessions.map { all -> all.mapValues { it.value.look } }.distinctUntilChanged(), own) { _, _ -> }

    /** The app's own terminal [palette] and its side, [dark] or light, from now on. */
    fun themed(
        palette: TerminalPalette,
        dark: Boolean,
    ) {
        own.value = palette to dark
    }

    /** Gives [pane], whose view reads [state], its look as it is now. */
    internal fun give(
        pane: PaneRef,
        state: TerminalState,
    ) {
        val host =
            live.sessions.value[pane.session]
                ?.look
                ?.let(::hostPalette)
        val (palette, dark) = host?.let { it to it.dark } ?: own.value ?: return
        state.look(palette, dark)
    }
}
