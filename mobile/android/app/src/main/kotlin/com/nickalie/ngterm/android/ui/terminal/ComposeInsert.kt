package com.nickalie.ngterm.android.ui.terminal

import androidx.annotation.StringRes
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.core.ffi.PaneInputException
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.PaneSendOutcome

/** Why a draft can't go into the terminal now. */
internal enum class ComposeBlock(
    @param:StringRes val words: Int,
) {
    OtherPane(R.string.compose_other_pane),
    Paused(R.string.compose_paused),
    Busy(R.string.compose_busy),
    ;

    companion object {
        /** What keeps [pane]'s draft back while [shown] is the selected pane, [takes] saying whether it takes text. */
        fun of(
            pane: PaneRef,
            shown: PaneRef?,
            takes: Boolean,
        ): ComposeBlock? =
            when {
                shown != pane -> OtherPane
                !takes -> Paused
                else -> null
            }
    }
}

/** [pane]'s draft on its way from [drafts] into the terminal. */
@Stable
internal class ComposeInsert(
    private val drafts: ComposeDrafts,
    private val pane: PaneRef,
) {
    /** Why the last insert failed; an edit clears it. */
    var refusal by mutableStateOf<ComposeBlock?>(null)
        private set

    /** Whether the text could run a command and waits for the user's yes. */
    var confirming by mutableStateOf(false)
        private set

    fun write(text: String) {
        refusal = null
        drafts.write(pane, text)
    }

    /** The user's no to text that could run a command: it stays a draft. */
    fun refuse() {
        confirming = false
    }

    /**
     * Pastes the draft into [terminal] and lets it go, unless [block] keeps it back: the pane may have changed while
     * the user was asked. Whether it went.
     */
    fun insert(
        terminal: TerminalState?,
        block: ComposeBlock?,
        allowUnsafe: Boolean,
    ): Boolean {
        confirming = false
        refusal = null
        if (block != null) return false
        try {
            when (terminal?.pane?.paste(drafts.text(pane), allowUnsafe)) {
                PaneSendOutcome.UNSAFE -> confirming = true
                PaneSendOutcome.WRITTEN, PaneSendOutcome.EMPTY -> drafts.drop(pane)
                null -> refusal = ComposeBlock.Paused
            }
        } catch (_: PaneInputException.Backpressure) {
            refusal = ComposeBlock.Busy
        } catch (_: PaneInputException.Closed) {
            refusal = ComposeBlock.Paused
        }
        return !confirming && refusal == null
    }
}
