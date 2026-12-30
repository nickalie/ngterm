package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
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
import androidx.compose.material3.adaptive.currentWindowAdaptiveInfoV2
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.window.core.layout.WindowSizeClass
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
    val content =
        ComposeContent(
            title = stringResource(R.string.compose_title, session),
            text = text,
            onText = sending::write,
            note = (block ?: sending.refusal)?.let { stringResource(it.words) },
            onInsert = { insert(false) }.takeIf { text.isNotEmpty() && block == null },
            onCancel = { drafts.drop(pane) },
        )
    val room =
        modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .imePadding()
            .padding(horizontal = spacing.xl)
            .padding(bottom = spacing.lg)
    // by the window, not by the room over the keyboard: another layout while it opens would take its focus
    if (isShortWindow()) ShortForm(content, room) else TallForm(content, room)
    if (sending.confirming) {
        PasteConfirmDialog(text = text, onPaste = { insert(true) }, onDismiss = sending::refuse)
    }
}

private class ComposeContent(
    val title: String,
    val text: String,
    val onText: (String) -> Unit,
    val note: String?,
    // null while the text can't go in
    val onInsert: (() -> Unit)?,
    val onCancel: () -> Unit,
)

@Composable
private fun isShortWindow(): Boolean =
    !currentWindowAdaptiveInfoV2()
        .windowSizeClass
        .isHeightAtLeastBreakpoint(WindowSizeClass.HEIGHT_DP_MEDIUM_LOWER_BOUND)

// the buttons stay under what scrolls, so a large font or a keyboard hides neither
@Composable
private fun TallForm(
    content: ComposeContent,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(spacing.lg)) {
        Column(
            modifier = Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(spacing.lg),
        ) {
            Text(
                text = content.title,
                style = MaterialTheme.typography.headlineSmall,
                color = MaterialTheme.colorScheme.onSurface,
                modifier = Modifier.semantics { heading() },
            )
            Editor(content.text, content.onText, minLines = EDITOR_MIN_LINES)
            content.note?.let { Note(it) }
        }
        Choices(onInsert = content.onInsert, onCancel = content.onCancel)
    }
}

// a phone on its side: the keyboard leaves about two rows, so the buttons stand beside the text and the title goes
@Composable
private fun ShortForm(
    content: ComposeContent,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    Column(
        modifier = modifier.semantics { paneTitle = content.title },
        verticalArrangement = Arrangement.spacedBy(spacing.sm),
    ) {
        Row(
            modifier = Modifier.weight(1f, fill = false),
            horizontalArrangement = Arrangement.spacedBy(spacing.sm),
            verticalAlignment = Alignment.Bottom,
        ) {
            Editor(content.text, content.onText, minLines = 1, modifier = Modifier.weight(1f))
            TextButton(onClick = content.onCancel) { Text(stringResource(R.string.action_cancel)) }
            InsertButton(content.onInsert)
        }
        content.note?.let { Note(it) }
    }
}

@Composable
private fun Note(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
    )
}

@Composable
private fun InsertButton(
    onInsert: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    Button(onClick = onInsert ?: {}, enabled = onInsert != null, modifier = modifier) {
        Text(stringResource(R.string.compose_insert))
    }
}

@Composable
private fun Choices(
    onInsert: (() -> Unit)?,
    onCancel: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.sm)) {
        InsertButton(onInsert, Modifier.fillMaxWidth())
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
    minLines: Int,
    modifier: Modifier = Modifier,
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
        minLines = minLines,
        maxLines = EDITOR_MAX_LINES,
        modifier = modifier.fillMaxWidth().focusRequester(focus),
    )
}

private const val EDITOR_MIN_LINES = 4
private const val EDITOR_MAX_LINES = 10
