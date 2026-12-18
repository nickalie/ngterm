package com.nickalie.ngterm.android.ui.session

import com.nickalie.ngterm.android.data.PaneLive
import com.nickalie.ngterm.core.ffi.PaneEnd
import com.nickalie.ngterm.core.ffi.PaneNotice
import com.nickalie.ngterm.core.ffi.PaneRole

/** Why a pane can't be used as it is, and so what covers it. */
sealed interface PaneCover {
    /** Another client leads: its grid and keys are the other device's. */
    data object Follower : PaneCover

    /** No screen yet: showing, or attaching again; [taking] when the attach claims the lead for this device. */
    data class Attaching(
        val taking: Boolean = false,
    ) : PaneCover

    /**
     * The link dropped, for [reason] (the transport's words, when known); the core attaches it again on its own, and a
     * tap tries at once. The last screen stays readable.
     */
    data class Reconnecting(
        val reason: String? = null,
    ) : PaneCover

    /**
     * The machine has no live session for it. The core attaches the pane again only if the machine runs it again. The
     * last screen stays readable.
     */
    data object Ended : PaneCover

    /** The program exited with [code] or by [signal]. */
    data class Exited(
        val code: UInt?,
        val signal: String?,
    ) : PaneCover

    /** The pane could not be shown, for [reason] (the core's words). */
    data class Failed(
        val reason: String,
    ) : PaneCover

    companion object {
        /**
         * What covers a pane: its show [failure], no terminal yet ([hasTerminal] false), its attach's end or notice, or
         * its role's cover (attaching while this device is [taking] its lead); `null` when it is the user's to use.
         */
        fun of(
            live: PaneLive?,
            hasTerminal: Boolean,
            failure: String?,
            taking: Boolean = false,
        ): PaneCover? {
            val end = live?.end
            val notice = live?.notice
            return when {
                failure != null -> Failed(failure)
                end == PaneEnd.Gone || notice == PaneNotice.Ended -> Ended
                !hasTerminal -> Attaching(taking)
                notice is PaneNotice.Reconnecting -> Reconnecting(notice.reason)
                end is PaneEnd.Lost -> Reconnecting(end.reason)
                end is PaneEnd.Exited -> Exited(end.code, end.signal)
                live?.covered == true && live.role == PaneRole.FOLLOWER && !taking -> Follower
                live?.covered == true -> Attaching(taking)
                else -> null
            }
        }
    }
}

/**
 * Whether [cover] hides the pane from TalkBack (all but the panels, [PaneCover.Reconnecting] and [PaneCover.Ended],
 * whose last screen stays readable).
 */
val PaneCover?.veils: Boolean get() = this != null && this !is PaneCover.Reconnecting && this != PaneCover.Ended
