package com.nickalie.ngterm.android.ui.session

import androidx.compose.runtime.Composable
import com.nickalie.ngterm.android.data.session
import com.nickalie.ngterm.android.ui.terminal.ComposeDrafts
import com.nickalie.ngterm.android.ui.terminal.ComposeSheet
import com.nickalie.ngterm.core.ffi.PaneRef

/** The open draft over its session; it goes in while the selected terminal is the user's to type into. */
@Composable
internal fun Composing(
    session: AttachedSession,
    drafts: ComposeDrafts,
    typed: PaneRef?,
    spots: List<PaneSpot>,
    onInsert: () -> Unit,
) {
    val pane = drafts.open?.takeIf { it.session == session.key } ?: return
    val spot = spots.firstOrNull { it.ref == typed }
    val covered = spot == null || PaneCover.of(spot.live, spot.state != null, spot.failure, spot.taking) != null
    ComposeSheet(drafts, pane, typed, spot?.state?.takeIf { !covered }, session.name, onInsert)
}
