package com.nickalie.ngterm.android.ui.pairing

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.data.sentence
import com.nickalie.ngterm.android.ui.components.KeyPlate
import com.nickalie.ngterm.android.ui.components.StatusGlyph
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.android.ui.theme.StatusShape
import com.nickalie.ngterm.core.ffi.PairingOutcome

/** The way on from a pairing's end: its button's words. */
private enum class WayOn(
    @param:StringRes val label: Int,
) {
    Open(R.string.pair_open),
    Retry(R.string.action_retry),
    NewCode(R.string.pair_another),
    Close(R.string.key_done),
}

/** How a pairing's end reads: its title and what to do, the key the machine [offered], and the way on. */
private data class Ending(
    val title: String,
    val body: String,
    val way: WayOn,
    val offered: String? = null,
)

/** How the pairing ended, in words that say what to do next, and the action that does it. */
@Composable
internal fun PairingEnd(
    stage: PairingStage.Ended,
    actions: PairingActions,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    val ending = ending(stage)
    val paired = stage.outcome as? PairingOutcome.Paired
    val done = paired != null || stage.outcome is PairingOutcome.Duplicate
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(spacing.lg)) {
        StatusGlyph(
            if (done) StatusShape.Checkmark else StatusShape.Triangle,
            if (done) MaterialTheme.colorScheme.primary else NgtermTheme.status.error,
            size = 28.dp,
        )
        Text(
            text = ending.title,
            style = MaterialTheme.typography.headlineSmall,
            color = MaterialTheme.colorScheme.onSurface,
            modifier =
                Modifier.semantics {
                    heading()
                    liveRegion = LiveRegionMode.Polite
                },
        )
        Text(
            text = ending.body,
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurface,
        )
        ending.offered?.let { KeyPlate(text = it, label = stringResource(R.string.hostkey_changed_offered)) }
        WaysOn(ending.way, actions, onOpen = { paired?.let { actions.onOpen(it.machine.id) } })
    }
}

@Composable
private fun WaysOn(
    way: WayOn,
    actions: PairingActions,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.sm)) {
        Button(
            onClick =
                when (way) {
                    WayOn.Open -> onOpen
                    WayOn.Retry -> actions.onRetry
                    WayOn.NewCode -> actions.onRestart
                    WayOn.Close -> actions.onClose
                },
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(stringResource(way.label))
        }
        if (way == WayOn.Open) SecondWay(WayOn.Close, actions.onClose)
        if (way == WayOn.Retry) SecondWay(WayOn.NewCode, actions.onRestart)
    }
}

@Composable
private fun SecondWay(
    way: WayOn,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    TextButton(onClick = onClick, modifier = modifier.fillMaxWidth()) { Text(stringResource(way.label)) }
}

@Composable
private fun ending(stage: PairingStage.Ended): Ending {
    val host = stage.offer.host
    return when (val outcome = stage.outcome) {
        is PairingOutcome.Paired -> {
            Ending(
                stringResource(R.string.pair_done_title, outcome.machine.label),
                stringResource(R.string.pair_done_body),
                WayOn.Open,
            )
        }

        is PairingOutcome.Duplicate -> {
            Ending(
                stringResource(R.string.pair_duplicate_title, outcome.label),
                stringResource(R.string.pair_duplicate_body),
                WayOn.Close,
            )
        }

        PairingOutcome.NotACode -> {
            failure(R.string.pair_not_a_code, WayOn.NewCode)
        }

        PairingOutcome.CodeRefused -> {
            failure(stringResource(R.string.pair_refused_body, host), WayOn.NewCode)
        }

        PairingOutcome.NotConfirmed -> {
            failure(stringResource(R.string.pair_not_confirmed_body, host), WayOn.NewCode)
        }

        PairingOutcome.KeyRefused -> {
            failure(stringResource(R.string.pair_key_refused_body, host), WayOn.Retry)
        }

        is PairingOutcome.HostKeyNotInCode -> {
            failure(stringResource(R.string.pair_foreign_key_body, host), WayOn.NewCode, outcome.offered)
        }

        is PairingOutcome.HostKeyChanged -> {
            failure(stringResource(R.string.pair_changed_key_body, host), WayOn.NewCode, outcome.offered)
        }

        PairingOutcome.HostKeyNotTrusted -> {
            failure(stringResource(R.string.pair_not_trusted_body, host), WayOn.Retry)
        }

        is PairingOutcome.Unreachable -> {
            failure(stringResource(R.string.pair_unreachable_body, host, sentence(outcome.reason)), WayOn.Retry)
        }

        is PairingOutcome.Failed -> {
            failure(stringResource(R.string.pair_failed_body, sentence(outcome.reason)), WayOn.Retry)
        }
    }
}

@Composable
private fun failure(
    body: Int,
    way: WayOn,
) = failure(stringResource(body), way)

@Composable
private fun failure(
    body: String,
    way: WayOn,
    offered: String? = null,
) = Ending(stringResource(R.string.pair_failed_title), body, way, offered)
