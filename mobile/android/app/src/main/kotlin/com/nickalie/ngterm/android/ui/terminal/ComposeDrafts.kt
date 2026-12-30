package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import com.nickalie.ngterm.core.ffi.PaneRef

// a saved state holds little: longer drafts live as long as the process
internal const val SAVED_CHARS = 100_000

/**
 * The text written for the terminals' panes and not sent yet, each bound to the pane it was written for: a lost link,
 * a rotation, another session or destination leaves it as it is. One is [open] in the compose sheet at a time.
 */
@Stable
class ComposeDrafts {
    private val texts = mutableStateMapOf<PaneRef, String>()

    /** The pane whose draft is on screen; `null` while the sheet is closed. */
    var open by mutableStateOf<PaneRef?>(null)
        private set

    /** What is written for [pane]. */
    fun text(pane: PaneRef): String = texts[pane].orEmpty()

    /** Opens [pane]'s draft, as it was left. */
    fun start(pane: PaneRef) {
        open = pane
    }

    /** Changes [pane]'s draft. */
    fun write(
        pane: PaneRef,
        text: String,
    ) {
        texts[pane] = text
    }

    /** Closes the sheet; the draft waits for its pane. */
    fun close() {
        open = null
    }

    /** Lets [pane]'s draft go, sent or given up, and closes the sheet. */
    fun drop(pane: PaneRef) {
        texts -= pane
        if (open == pane) open = null
    }

    private fun take(saved: List<String>) {
        val size = saved.first().toInt()
        if (size > 0) open = pane(saved.subList(1, 1 + size))
        saved.drop(1 + size).chunked(PARTS).forEach { texts[pane(it)] = it.last() }
    }

    internal companion object {
        private const val PARTS = 4

        private fun pane(saved: List<String>): PaneRef = PaneRef(saved[0], saved[1], saved[2])

        /** Saves [drafts]; restored, they take what was saved only while they hold nothing, as in a new process. */
        fun saver(drafts: ComposeDrafts): Saver<ComposeDrafts, Any> =
            listSaver(
                save = {
                    var room = SAVED_CHARS
                    val kept =
                        drafts.texts.filter { (_, text) ->
                            (text.length <= room).also { fits -> if (fits) room -= text.length }
                        }
                    val open = drafts.open?.run { listOf(machineId, sessionId, paneId) }.orEmpty()
                    listOf(open.size.toString()) + open +
                        kept.flatMap { (pane, text) -> listOf(pane.machineId, pane.sessionId, pane.paneId, text) }
                },
                restore = { saved ->
                    drafts.apply { if (open == null && texts.isEmpty()) take(saved) }
                },
            )
    }
}

/** [drafts], which the app's process holds, kept in its saved state for the next process. */
@Composable
fun rememberComposeDrafts(drafts: ComposeDrafts = remember { ComposeDrafts() }): ComposeDrafts =
    rememberSaveable(drafts, saver = ComposeDrafts.saver(drafts)) { drafts }
