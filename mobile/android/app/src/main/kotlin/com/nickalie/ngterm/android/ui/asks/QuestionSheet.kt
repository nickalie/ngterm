package com.nickalie.ngterm.android.ui.asks

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nickalie.ngterm.android.AppGraph
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.Answering
import com.nickalie.ngterm.android.data.OpenQuestion
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.AskReply
import kotlinx.coroutines.delay

private const val SECOND_MS = 1000L
private const val MINUTE_S = 60L

/** The most lines of the text around a question: more would push the question itself off a phone. */
private const val CONTEXT_LINES = 10

/** The held question the user opened from a list, as a sheet over it; [onOpenSession] shows its session instead. */
@Composable
fun QuestionPrompt(
    graph: AppGraph,
    onOpenSession: (SessionKey) -> Unit,
) {
    val open by graph.questions.open.collectAsStateWithLifecycle()
    val question = open ?: return
    key(question.id) {
        QuestionSheet(
            question = question,
            now = graph.questions.now,
            onAnswer = graph.questions::answer,
            onOpenSession = {
                graph.questions.close()
                onOpenSession(question.session)
            },
            onClose = graph.questions::close,
        )
    }
}

/**
 * [question] in a sheet: its session, the text around it, its form and the time left, or that it is over. Closing the
 * sheet answers nothing. The draft stays while an answer fails and goes once more.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QuestionSheet(
    question: OpenQuestion,
    now: () -> Long,
    onAnswer: (AskReply) -> Unit,
    onOpenSession: () -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    ModalBottomSheet(
        onDismissRequest = onClose,
        modifier = modifier,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.large,
    ) {
        QuestionContent(question, now, onAnswer, onOpenSession, onClose)
    }
}

/** The question's content, apart from its sheet. */
@Composable
internal fun QuestionContent(
    question: OpenQuestion,
    now: () -> Long,
    onAnswer: (AskReply) -> Unit,
    onOpenSession: () -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val ask = question.held.ask
    var draft by rememberSaveable(ask.id, saver = draftSaver(ask)) { mutableStateOf(AskDraft.of(ask)) }
    val left = secondsLeft(question.held.expiresMs, now)
    val answering = question.answering
    val ended = answering == Answering.Over || answering == Answering.Accepted
    if (ended || (left == 0L && answering != Answering.Sending)) {
        Over(question, onOpenSession, onClose, modifier)
        return
    }
    AskQuestion(
        ask = ask,
        draft = draft,
        onDraft = { draft = it },
        onAnswer = onAnswer,
        modifier = modifier,
        enabled = answering != Answering.Sending,
        lead = { Origin(question) },
        note = { Standing(answering, left) },
        more = {
            TextButton(onClick = onOpenSession, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.question_open_session))
            }
        },
    )
}

// the whole seconds until [expiresMs], counted down; null for a question with no deadline
@Composable
private fun secondsLeft(
    expiresMs: Long?,
    now: () -> Long,
): Long? {
    if (expiresMs == null) return null
    val clock by rememberUpdatedState(now)
    var left by remember(expiresMs) { mutableLongStateOf(leftOf(expiresMs, now())) }
    LaunchedEffect(expiresMs) {
        while (left > 0) {
            delay(SECOND_MS)
            left = leftOf(expiresMs, clock())
        }
    }
    return left
}

private fun leftOf(
    expiresMs: Long,
    now: Long,
): Long = ((expiresMs - now + SECOND_MS - 1) / SECOND_MS).coerceAtLeast(0)

// whose question it is and the text around it
@Composable
private fun Origin(
    question: OpenQuestion,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.sm)) {
        Text(
            text = stringResource(R.string.question_from, question.sessionName),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        question.held.context?.let { context ->
            Surface(
                shape = MaterialTheme.shapes.medium,
                color = MaterialTheme.colorScheme.surfaceContainerLow,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = context.trim(),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = CONTEXT_LINES,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(horizontal = NgtermTheme.spacing.lg, vertical = NgtermTheme.spacing.md),
                )
            }
        }
    }
}

// what the answer waits on: the machine, the user's second try, or the deadline
@Composable
private fun Standing(
    answering: Answering,
    left: Long?,
) {
    when (answering) {
        Answering.Sending -> {
            Row(
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.sm),
            ) {
                CircularProgressIndicator(modifier = Modifier.size(12.dp), strokeWidth = 2.dp)
                Note(stringResource(R.string.question_sending))
            }
        }

        is Answering.Unsent -> {
            Text(
                text =
                    answering.reason?.let { stringResource(R.string.question_failed, it) }
                        ?: stringResource(R.string.question_unanswered),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
        }

        else -> {
            if (left != null) Note(timeLeft(left))
        }
    }
}

@Composable
private fun Note(
    text: String,
    modifier: Modifier = Modifier,
) {
    Text(
        text = text,
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = modifier,
    )
}

@Composable
private fun timeLeft(seconds: Long): String =
    if (seconds > MINUTE_S) {
        stringResource(R.string.question_minutes_left, (seconds + MINUTE_S - 1) / MINUTE_S)
    } else {
        stringResource(R.string.question_seconds_left, seconds)
    }

@Composable
private fun Over(
    question: OpenQuestion,
    onOpenSession: () -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = spacing.xl)
                .padding(bottom = spacing.lg),
        verticalArrangement = Arrangement.spacedBy(spacing.lg),
    ) {
        Text(
            text = question.held.ask.title,
            style = MaterialTheme.typography.headlineSmall,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.semantics { heading() },
        )
        Text(
            text =
                stringResource(
                    when {
                        question.answering == Answering.Accepted -> R.string.question_accepted
                        question.unconfirmed -> R.string.question_over_unconfirmed
                        else -> R.string.question_over
                    },
                ),
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        )
        Column(verticalArrangement = Arrangement.spacedBy(spacing.sm)) {
            Button(onClick = onOpenSession, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.question_open_session))
            }
            TextButton(onClick = onClose, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.form_close))
            }
        }
    }
}
