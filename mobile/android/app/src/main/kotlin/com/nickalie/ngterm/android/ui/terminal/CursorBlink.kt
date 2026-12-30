package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.MotionDurationScale
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest

/**
 * Whether [state]'s cursor is drawn now. While it [blinks] and its terminal has it blink, it goes and comes; each new
 * frame shows it again, so it stays while the user types. The system's Remove animations keeps it on.
 */
@Composable
internal fun rememberCursorOn(
    state: TerminalState,
    blinks: Boolean,
): State<Boolean> {
    val on = remember(state) { mutableStateOf(true) }
    val half = NgtermTheme.motion.cursorBlinkMillis.toLong()
    LaunchedEffect(state, blinks, half) {
        on.value = true
        if (!blinks) return@LaunchedEffect
        val motion = currentCoroutineContext()[MotionDurationScale]
        snapshotFlow { state.drawn to (motion?.scaleFactor == 0f) }.collectLatest { (_, still) ->
            on.value = true
            if (still || state.screen.header
                    ?.cursor
                    ?.blinking != true
            ) {
                return@collectLatest
            }
            while (true) {
                delay(half)
                on.value = !on.value
            }
        }
    }
    return on
}
