package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardCapitalization
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.PaneRef

/**
 * Text for the terminal of [pane], written with all that the keyboard offers (suggestions, voice, gestures) and more
 * than one line. Insert pastes it with no Enter after it; text that the program could run waits for the user's yes, as
 * any paste. Cancel gives the text up. Closing the sheet keeps it in [drafts], and so does a link that drops: Insert
 * then waits until [terminal], the selected pane [shown], takes text again. [onInsert] hears that the text went.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ComposeSheet(
    drafts: ComposeDrafts,
    pane: PaneRef,
    shown: PaneRef?,
    terminal: TerminalState?,
    session: String,
    onInsert: () -> Unit,
    modifier: Modifier = Modifier,
) {
    ModalBottomSheet(
        onDismissRequest = drafts::close,
        modifier = modifier,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.large,
    ) {
        ComposeForm(drafts, pane, shown, terminal, session, onInsert)
    }
}

@Composable
private fun ComposeForm(
    drafts: ComposeDrafts,
    pane: PaneRef,
    shown: PaneRef?,
    terminal: TerminalState?,
    session: String,
    onInsert: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    val text = drafts.text(pane)
    val sending = remember(drafts, pane) { ComposeInsert(drafts, pane) }
    val block = ComposeBlock.of(pane, shown, takes = terminal != null)
    val insert = { allowUnsafe: Boolean -> if (sending.insert(terminal, block, allowUnsafe)) onInsert() }
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = spacing.xl)
                .padding(bottom = spacing.lg),
        verticalArrangement = Arrangement.spacedBy(spacing.lg),
    ) {
        Text(
            text = stringResource(R.string.compose_title, session),
            style = MaterialTheme.typography.headlineSmall,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.semantics { heading() },
        )
        Editor(
            text = text,
            onText = sending::write,
        )
        (block ?: sending.refusal)?.let {
            Text(
                text = stringResource(it.words),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
        Choices(
            ready = text.isNotEmpty() && block == null,
            onInsert = { insert(false) },
            onCancel = { drafts.drop(pane) },
        )
    }
    if (sending.confirming) {
        PasteConfirmDialog(text = text, onPaste = { insert(true) }, onDismiss = sending::refuse)
    }
}

@Composable
private fun Choices(
    ready: Boolean,
    onInsert: () -> Unit,
    onCancel: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.sm)) {
        Button(onClick = onInsert, enabled = ready, modifier = Modifier.fillMaxWidth()) {
            Text(stringResource(R.string.compose_insert))
        }
        TextButton(onClick = onCancel, modifier = Modifier.fillMaxWidth()) {
            Text(stringResource(R.string.action_cancel))
        }
    }
}

// the keyboard suggests words but changes none by itself: a shell reads what was typed
@Composable
private fun Editor(
    text: String,
    onText: (String) -> Unit,
) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(focus) {
        withFrameNanos { }
        focus.requestFocus()
    }
    OutlinedTextField(
        value = text,
        onValueChange = onText,
        label = { Text(stringResource(R.string.compose_text)) },
        textStyle = NgtermTheme.mono.medium,
        keyboardOptions =
            KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false),
        minLines = EDITOR_MIN_LINES,
        maxLines = EDITOR_MAX_LINES,
        modifier = Modifier.fillMaxWidth().focusRequester(focus),
    )
}

private const val EDITOR_MIN_LINES = 4
private const val EDITOR_MAX_LINES = 10
