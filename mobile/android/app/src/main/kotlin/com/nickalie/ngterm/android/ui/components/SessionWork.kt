package com.nickalie.ngterm.android.ui.components

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.RemoteProgress

/** What a session's row says of its work: the title of the [question] it holds for the user, and its [progress]. */
@Composable
internal fun SessionWork(
    question: String?,
    progress: RemoteProgress?,
) {
    question?.let { QuestionLine(it) }
    progress?.let { ProgressLine(it, Modifier.padding(top = NgtermTheme.spacing.xs)) }
}

@Composable
private fun QuestionLine(
    title: String,
    modifier: Modifier = Modifier,
) {
    val spoken = stringResource(R.string.session_question, title)
    Text(
        text = title,
        style = MaterialTheme.typography.bodyMedium,
        color = NgtermTheme.status.attention,
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier.semantics { contentDescription = spoken },
    )
}

/**
 * A program's progress as a line: how far it is, or that it works when it doesn't say; in the error color once it
 * failed, and muted while it is paused.
 */
@Composable
fun ProgressLine(
    progress: RemoteProgress,
    modifier: Modifier = Modifier,
) {
    val percent = progress.percent?.toInt()
    val color =
        when (progress.state) {
            "error" -> NgtermTheme.status.error
            "pause" -> MaterialTheme.colorScheme.onSurfaceVariant
            else -> MaterialTheme.colorScheme.primary
        }
    val spoken =
        when (progress.state) {
            "error" -> stringResource(R.string.progress_failed)
            "pause" -> stringResource(R.string.progress_paused)
            else -> percent?.let { stringResource(R.string.progress_percent, it) } ?: stringResource(R.string.progress)
        }
    val track = MaterialTheme.colorScheme.surfaceContainerHighest
    val line = modifier.fillMaxWidth().height(ProgressHeight).semantics { contentDescription = spoken }
    if (progress.state == "indeterminate") {
        LinearProgressIndicator(modifier = line, color = color, trackColor = track)
    } else {
        // a program that failed or paused with no number still shows its color
        val part = (percent ?: WHOLE) / WHOLE.toFloat()
        LinearProgressIndicator({ part }, modifier = line, color = color, trackColor = track, drawStopIndicator = {})
    }
}

private const val WHOLE = 100
private val ProgressHeight = 3.dp
