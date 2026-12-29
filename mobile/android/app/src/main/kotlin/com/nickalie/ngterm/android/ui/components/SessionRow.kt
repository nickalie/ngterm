package com.nickalie.ngterm.android.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.RemoteProgress

/**
 * [peer] is the app the session is one of when its machine's own is another (`PeerBadge`, a plain label here: the
 * row's tap attaches, and the session bar gives the app's note).
 * [enabled] false makes a row that takes no tap and reads dimmed (an ended session, a page): its menu still works.
 * [nested] is separate from [companionOf] because Sessions indents a companion only under its attached parent, so one
 * whose parent isn't attached never reads as another session's; a machine's list indents every companion.
 * [onCollapse] gives a row with [companions] under it the [CompanionsToggle] before its menu; while they are
 * [collapsed] the row gives their count under its status. [progress] is what the session's program shows of its work,
 * as a line under the status, and [question] the title of a question it holds for the user.
 */
@Composable
fun SessionRow(
    name: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    context: String? = null,
    attached: Boolean = false,
    selected: Boolean = false,
    companionOf: String? = null,
    nested: Boolean = companionOf != null,
    peer: String? = null,
    enabled: Boolean = true,
    menu: (@Composable () -> Unit)? = null,
    companions: Int = 0,
    collapsed: Boolean = false,
    onCollapse: ((Boolean) -> Unit)? = null,
    progress: RemoteProgress? = null,
    question: String? = null,
    status: @Composable () -> Unit = {},
) {
    val spacing = NgtermTheme.spacing
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(min = spacing.touchTarget + spacing.sm)
                .clip(MaterialTheme.shapes.medium)
                .selectable(selected = selected, enabled = enabled, role = Role.Button, onClick = onClick)
                .padding(end = if (menu != null) spacing.xs else spacing.lg),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BusBar(active = selected)
        Box(Modifier.width(if (nested) spacing.xxl + spacing.sm else spacing.md))
        Column(
            modifier = Modifier.weight(1f).padding(vertical = spacing.sm),
            verticalArrangement = Arrangement.spacedBy(spacing.xxs),
        ) {
            Text(
                text = name,
                style = MaterialTheme.typography.titleSmall,
                color =
                    when {
                        selected -> MaterialTheme.colorScheme.primary
                        enabled -> MaterialTheme.colorScheme.onSurface
                        else -> MaterialTheme.colorScheme.onSurfaceVariant
                    },
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Detail(companionOf?.let { stringResource(R.string.session_companion, it) } ?: context)
            status()
            SessionWork(question, progress)
            if (collapsed && companions > 0) {
                Text(
                    text = pluralStringResource(R.plurals.session_companions, companions, companions),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        peer?.let { PeerBadge(it, Modifier.padding(start = spacing.sm)) }
        if (attached) {
            Text(
                text = stringResource(R.string.session_attached),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.secondary,
                modifier = Modifier.padding(start = spacing.sm),
            )
        }
        if (onCollapse != null && companions > 0) CompanionsToggle(name, companions, collapsed, onCollapse)
        menu?.invoke()
    }
}

@Composable
private fun Detail(
    text: String?,
    modifier: Modifier = Modifier,
) {
    if (text == null) return
    Text(
        text = text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}
