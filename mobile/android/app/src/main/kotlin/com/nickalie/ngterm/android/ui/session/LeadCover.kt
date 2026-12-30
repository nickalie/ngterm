package com.nickalie.ngterm.android.ui.session

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.components.Cover
import com.nickalie.ngterm.android.ui.components.SectionAction
import com.nickalie.ngterm.android.ui.components.swallowEveryPointer
import com.nickalie.ngterm.android.ui.theme.NgtermTheme

/**
 * The cover over a pane that can't be used as it is ([cover]), with the action that fixes it: **Take control** for a
 * follower ([onTakeLead], a tap anywhere on the cover too), Detach for an exited program ([onDetach]), Retry for a
 * pane that could not be shown ([onRetry]). A pane waiting to attach tries again at once on a tap ([onRetryNow]).
 * Reconnecting and Ended are not veils: a light scrim takes the touches and a panel along the pane's bottom says why,
 * and the last screen stays readable under it. A tap on the reconnecting panel or its scrim tries again at once; the
 * ended panel's Close detaches the session ([onDetach]). [machine] names where the pane lives, [session] its session.
 */
@Composable
fun LeadCover(
    cover: PaneCover,
    machine: String,
    onTakeLead: () -> Unit,
    onDetach: () -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    session: String = "",
    onRetryNow: () -> Unit = {},
) {
    when (cover) {
        PaneCover.Follower -> {
            val take = SectionAction(stringResource(R.string.session_take_control), onTakeLead)
            Cover(
                title = stringResource(R.string.session_follower_title),
                body = stringResource(R.string.session_follower_body),
                modifier = modifier,
                action = take,
                tap = take,
            )
        }

        is PaneCover.Attaching -> {
            Cover(
                title =
                    stringResource(
                        if (cover.taking) R.string.session_taking_title else R.string.session_attaching_title,
                    ),
                body = stringResource(R.string.session_attaching_body, machine),
                modifier = modifier,
                icon = null,
                tap = SectionAction(stringResource(R.string.session_retry_now), onRetryNow).takeUnless { cover.taking },
            )
        }

        is PaneCover.Reconnecting -> {
            NoticeScrim(onTap = onRetryNow, modifier) {
                ReconnectingPanel(machine, cover.reason, onRetryNow)
            }
        }

        PaneCover.Ended -> {
            NoticeScrim(onTap = null, modifier) {
                EndedPanel(session, machine, onDetach)
            }
        }

        is PaneCover.Exited -> {
            Cover(
                title = stringResource(R.string.session_exited_title),
                body = exitedBody(cover),
                modifier = modifier,
                icon = R.drawable.ic_status_capsule,
                action = SectionAction(stringResource(R.string.machine_sessions_detach), onDetach),
            )
        }

        is PaneCover.Failed -> {
            Cover(
                title = stringResource(R.string.session_pane_failed_title),
                body = cover.reason,
                modifier = modifier,
                icon = R.drawable.ic_alert,
                action = SectionAction(stringResource(R.string.action_retry), onRetry),
            )
        }
    }
}

@Composable
private fun exitedBody(cover: PaneCover.Exited): String =
    when {
        cover.signal != null -> stringResource(R.string.session_exited_signal, cover.signal)
        cover.code != null -> stringResource(R.string.session_exited_code, cover.code.toInt())
        else -> stringResource(R.string.session_exited_unknown)
    }

// the last screen under a light scrim of the terminal's own ground, so it fades and still reads whatever machine chose
// that ground; the scrim takes every touch ([onTap] answers a tap on it), and [panel] is along the pane's bottom
@Composable
private fun NoticeScrim(
    onTap: (() -> Unit)?,
    modifier: Modifier = Modifier,
    panel: @Composable () -> Unit,
) {
    val tap by rememberUpdatedState(onTap)
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.BottomCenter) {
        Box(
            Modifier
                .matchParentSize()
                .background(NgtermTheme.terminal.background.copy(alpha = SCRIM_ALPHA))
                .pointerInput(Unit) { swallowEveryPointer { tap?.invoke() } },
        )
        panel()
    }
}

// the link is down: where to, what the core retries, and why ssh says it went; a tap tries again now
@Composable
private fun ReconnectingPanel(
    machine: String,
    reason: String?,
    onRetryNow: () -> Unit,
) {
    val label = stringResource(R.string.session_retry_now)
    NoticePanel(
        icon = R.drawable.ic_offline,
        title = stringResource(R.string.session_notice_lost_title, machine),
        modifier = Modifier.clickable(onClickLabel = label, onClick = onRetryNow),
    ) {
        Text(
            text = stringResource(R.string.session_notice_lost_hint),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (!reason.isNullOrBlank()) {
            Text(
                text = stringResource(R.string.session_notice_lost_reason, reason),
                style = NgtermTheme.mono.small,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

// the panel of PaneCover.Ended: Close lets the session go
@Composable
private fun EndedPanel(
    session: String,
    machine: String,
    onClose: () -> Unit,
) {
    NoticePanel(
        icon = R.drawable.ic_close,
        title = stringResource(R.string.session_notice_ended_title, session, machine),
        action = { TextButton(onClick = onClose) { Text(stringResource(R.string.session_close)) } },
    )
}

// a panel along a pane's bottom: [icon], [title] and what [lines] add under it, with an [action] at its end
@Composable
private fun NoticePanel(
    @DrawableRes icon: Int,
    title: String,
    modifier: Modifier = Modifier,
    action: (@Composable () -> Unit)? = null,
    lines: @Composable () -> Unit = {},
) {
    val spacing = NgtermTheme.spacing
    Surface(
        modifier =
            Modifier
                .widthIn(max = PANEL_WIDTH.dp)
                .fillMaxWidth()
                .padding(spacing.sm)
                .semantics { liveRegion = LiveRegionMode.Polite }
                .then(modifier),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.small,
    ) {
        Row(
            modifier = Modifier.padding(start = spacing.lg, end = spacing.sm, top = spacing.md, bottom = spacing.md),
            horizontalArrangement = Arrangement.spacedBy(spacing.md),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(
                painterResource(icon),
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.size(20.dp),
            )
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(spacing.xxs)) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.SemiBold),
                    color = MaterialTheme.colorScheme.onSurface,
                )
                lines()
            }
            action?.invoke()
        }
    }
}

// light enough that the last screen reads through it, heavy enough to say it isn't live
private const val SCRIM_ALPHA = 0.4f
private const val PANEL_WIDTH = 560
