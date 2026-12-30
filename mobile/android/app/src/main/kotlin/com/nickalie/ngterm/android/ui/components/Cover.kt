package com.nickalie.ngterm.android.ui.components

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.theme.NgtermTheme

/**
 * A veil over a pane that can't be used as it is: another device is driving it (with Take control as [action]), its
 * link is down and it is reattaching, or its program ended. The pane's last frame stays dimly visible under it, so
 * the user keeps their place. [icon] heads it; `null` shows a spinner instead, for a cover that waits. Lay it over
 * the pane in a `Box`, and give the pane [Modifier.underCover] so TalkBack doesn't reach it either.
 *
 * The veil takes every touch that lands on it (a tap, a scroll, a long press), so none reaches the pane; only its
 * [action] answers, and [tap], when given, answers a tap anywhere on it (TalkBack offers it as the veil's click).
 */
@Composable
fun Cover(
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    @DrawableRes icon: Int? = R.drawable.ic_lock,
    action: SectionAction? = null,
    tap: SectionAction? = null,
) {
    val spacing = NgtermTheme.spacing
    val onTap by rememberUpdatedState(tap?.onClick)
    BoxWithConstraints(
        modifier =
            modifier
                .fillMaxSize()
                // after the content: a tap its action or its scroll took is not the veil's
                .pointerInput(Unit) { awaitBareTap { onTap?.invoke() } }
                .background(MaterialTheme.colorScheme.surface.copy(alpha = VEIL_ALPHA))
                .veilSemantics(tap),
    ) {
        // a layer behind the content takes the touches meant for the pane; a sibling, not the content's parent, so it
        // never consumes the events of the content's own gestures (its scroll, its action's tap)
        Box(Modifier.matchParentSize().pointerInput(Unit) { swallowEveryPointer() })
        // centered while it fits; in a pane too short for it (a large font scale) it scrolls, so the action stays
        // reachable
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .heightIn(min = maxHeight)
                    .padding(spacing.xl),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(spacing.sm, Alignment.CenterVertically),
        ) {
            if (icon != null) {
                Icon(
                    painterResource(icon),
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.size(28.dp),
                )
            } else {
                CircularProgressIndicator(modifier = Modifier.size(28.dp), strokeWidth = 3.dp)
            }
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                color = MaterialTheme.colorScheme.onSurface,
                textAlign = TextAlign.Center,
            )
            Text(
                text = body,
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
                modifier = Modifier.widthIn(max = BODY_WIDTH.dp),
            )
            if (action != null) {
                FilledTonalButton(onClick = action.onClick, modifier = Modifier.padding(top = spacing.sm)) {
                    Text(action.label)
                }
            }
        }
    }
}

// announced as it changes, and clickable for TalkBack when a tap answers
private fun Modifier.veilSemantics(tap: SectionAction?): Modifier =
    semantics {
        liveRegion = LiveRegionMode.Polite
        if (tap != null) {
            onClick(tap.label) {
                tap.onClick()
                true
            }
        }
    }

/**
 * A pane while a [Cover] veils it ([covered]): hidden from TalkBack, which would otherwise still find its nodes under
 * the veil. A modifier rather than a slot, so covering and uncovering the pane keeps it where it is in the
 * composition, with its state.
 */
fun Modifier.underCover(covered: Boolean): Modifier = if (covered) clearAndSetSemantics {} else this

/** A tap (one finger, down and up within the touch slop, before a long press) that nothing under it took. */
internal suspend fun PointerInputScope.awaitBareTap(onTap: () -> Unit) {
    awaitEachGesture {
        val down = awaitFirstDown()
        var tap = true
        do {
            val event = awaitPointerEvent()
            for (change in event.changes) {
                val taken = change.id != down.id || change.isConsumed
                if (taken || !stillATap(change, down)) tap = false
            }
        } while (event.changes.any { it.pressed })
        if (tap) onTap()
    }
}

// [change] is still within the touch slop of [down] and short of a long press
private fun PointerInputScope.stillATap(
    change: PointerInputChange,
    down: PointerInputChange,
): Boolean =
    (change.position - down.position).getDistance() <= viewConfiguration.touchSlop &&
        change.uptimeMillis - down.uptimeMillis <= viewConfiguration.longPressTimeoutMillis

/**
 * Whatever lands on the layer stops there: the pane under a veil or a scrim never sees it. A tap (one finger, down and
 * up within the touch slop, before a long press) calls [onTap] when given.
 */
internal suspend fun PointerInputScope.swallowEveryPointer(onTap: (() -> Unit)? = null) {
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false)
        down.consume()
        var tap = true
        do {
            val event = awaitPointerEvent()
            for (change in event.changes) {
                if (change.id != down.id || !stillATap(change, down)) tap = false
                change.consume()
            }
        } while (event.changes.any { it.pressed })
        if (tap) onTap?.invoke()
    }
}

// opaque enough that the cover's text reads over any pane, clear enough that the pane's layout shows through
/** How much of the surface a cover's veil lays over the terminal, so its text reads on any ground. */
internal const val VEIL_ALPHA = 0.9f
private const val BODY_WIDTH = 360
