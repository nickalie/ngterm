package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import com.nickalie.ngterm.core.ffi.PaneRef

/** The most a draft holds, in UTF-16 units. */
internal const val DRAFT_CHARS = 64 * 1024

// a saved state holds little: longer drafts live as long as the process
private const val SAVED_CHARS = 100_000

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

    /** Changes [pane]'s draft; text past [DRAFT_CHARS] is refused whole. Whether it was taken. */
    fun write(
        pane: PaneRef,
        text: String,
    ): Boolean {
        val fits = text.length <= DRAFT_CHARS
        if (fits) texts[pane] = text
        return fits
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

    internal companion object {
        private const val PARTS = 4

        private fun pane(saved: List<String>): PaneRef = PaneRef(saved[0], saved[1], saved[2])

        val Saved: Saver<ComposeDrafts, Any> =
            listSaver(
                save = { drafts ->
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
                    val size = saved.first().toInt()
                    ComposeDrafts().apply {
                        if (size > 0) open = pane(saved.subList(1, 1 + size))
                        saved.drop(1 + size).chunked(PARTS).forEach { texts[pane(it)] = it.last() }
                    }
                },
            )
    }
}

/** The drafts of the app's terminals, held above the destinations and kept in its saved state. */
@Composable
fun rememberComposeDrafts(): ComposeDrafts = rememberSaveable(saver = ComposeDrafts.Saved) { ComposeDrafts() }
