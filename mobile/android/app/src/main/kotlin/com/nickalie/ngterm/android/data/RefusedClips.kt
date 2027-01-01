package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.core.ffi.PaneRef
import java.util.concurrent.ConcurrentHashMap

/**
 * The clip of [clipboard] that the user refused to each terminal's programs, by the system's sign of it
 * ([DeviceClipboard.clip]), never by its content. It is in memory only, and ends with the terminal's connection.
 */
internal class RefusedClips(
    private val clipboard: DeviceClipboard,
) {
    private val clips = ConcurrentHashMap<PaneRef, Long>()

    /** The sign of the clip that the clipboard holds now. */
    fun current(): Long =
        try {
            clipboard.clip()
        } catch (_: RuntimeException) {
            DeviceClipboard.NO_CLIP
        }

    /** Refuses [clip] to the programs in [pane]. */
    fun add(
        pane: PaneRef,
        clip: Long,
    ) {
        clips[pane] = clip
    }

    /** Whether a clip is refused to the programs in [pane]. */
    operator fun contains(pane: PaneRef): Boolean = clips.containsKey(pane)

    /**
     * Whether the clip that [clip] gives the sign of is the one refused to the programs in [pane]. A clipboard with no
     * sign (empty, or not the app's to read now) has no new clip to ask about.
     */
    fun covers(
        pane: PaneRef,
        clip: () -> Long = ::current,
    ): Boolean {
        val refused = clips[pane] ?: return false
        val asked = clip()
        return asked == refused || asked == DeviceClipboard.NO_CLIP
    }

    /** Forgets the clips refused in the terminals that [matches]. */
    fun forget(matches: (PaneRef) -> Boolean) {
        clips.keys.removeAll(matches)
    }
}
