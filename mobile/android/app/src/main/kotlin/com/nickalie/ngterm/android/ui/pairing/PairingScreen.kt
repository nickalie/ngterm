package com.nickalie.ngterm.android.ui.pairing

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.components.CopyButton
import com.nickalie.ngterm.android.ui.components.KeyPlate
import com.nickalie.ngterm.android.ui.components.ScreenExit
import com.nickalie.ngterm.android.ui.components.ScreenFrame
import com.nickalie.ngterm.android.ui.machines.KeyChoice
import com.nickalie.ngterm.android.ui.onboarding.SecureWindow
import com.nickalie.ngterm.android.ui.theme.AtkinsonMono
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.PairingOffer
import com.nickalie.ngterm.core.ffi.PairingStep

/** What shows a pairing code on a machine without the desktop app. */
const val PAIR_COMMAND = "ngtermctl phone pair"

/** How the page uses the camera: not now, scanning, not permitted, not to be opened, or the device has none. */
enum class CameraUse { Off, Scanning, Refused, Failed, Absent }

/** What the pairing page does. */
data class PairingActions(
    val onName: (String) -> Unit = {},
    val onKey: (String) -> Unit = {},
    val onScan: () -> Unit = {},
    val onStopScan: () -> Unit = {},
    val onPaste: () -> Unit = {},
    val onPermit: () -> Unit = {},
    val onRetry: () -> Unit = {},
    val onRestart: () -> Unit = {},
    val onManual: () -> Unit = {},
    val onClose: () -> Unit = {},
    val onOpen: (String) -> Unit = {},
)

/** The machine's ssh address, in the form people compare. */
val PairingOffer.address: String get() = "$user@$host:$port"

/**
 * The pairing page by its [state]: where to get a code and the ways to give it, the [scanner] while it scans, the
 * pairing with the digits to compare, or how it ended with the way on. [name] is what the field of this device's name
 * holds.
 */
@Composable
fun PairingScreen(
    state: PairingUiState,
    camera: CameraUse,
    actions: PairingActions,
    modifier: Modifier = Modifier,
    name: String = state.name,
    scanner: @Composable (Modifier) -> Unit,
) {
    ScreenFrame(
        modifier = modifier,
        title = stringResource(R.string.pair_title),
        exit = ScreenExit(R.drawable.ic_close, stringResource(R.string.form_close), actions.onClose),
    ) {
        when (val stage = state.stage) {
            is PairingStage.Code -> {
                if (camera == CameraUse.Scanning) {
                    Scan(stage.refused, actions, scanner)
                } else {
                    TakeCode(state, name, stage.refused, camera, actions)
                }
            }

            is PairingStage.Running -> {
                Progress(stage, actions.onRestart)
            }

            is PairingStage.Ended -> {
                PairingEnd(stage, actions)
            }
        }
    }
}

@Composable
private fun TakeCode(
    state: PairingUiState,
    name: String,
    refused: Boolean,
    camera: CameraUse,
    actions: PairingActions,
    modifier: Modifier = Modifier,
) {
    val spacing = NgtermTheme.spacing
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(spacing.lg)) {
        Text(
            text = stringResource(R.string.pair_body),
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurface,
        )
        KeyPlate(
            text = PAIR_COMMAND,
            label = stringResource(R.string.pair_command_label),
            style = NgtermTheme.mono.small,
        ) { CopyButton(PAIR_COMMAND) }
        NameField(name, actions.onName)
        if (state.keys.size > 1) {
            KeyChoice(keys = state.keys, selected = state.keyId, problem = null, onSelect = actions.onKey)
        }
        if (refused) Problem(stringResource(R.string.pair_not_a_code))
        CameraProblem(camera, actions.onPermit)
        Column(verticalArrangement = Arrangement.spacedBy(spacing.sm)) {
            if (camera != CameraUse.Absent) {
                Button(onClick = actions.onScan, enabled = state.ready, modifier = Modifier.fillMaxWidth()) {
                    Icon(painterResource(R.drawable.ic_scan), contentDescription = null, Modifier.size(18.dp))
                    Text(stringResource(R.string.pair_scan), modifier = Modifier.padding(start = spacing.sm))
                }
            }
            OutlinedButton(onClick = actions.onPaste, enabled = state.ready, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.pair_paste))
            }
            TextButton(onClick = actions.onManual, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.pair_manual))
            }
        }
    }
}

@Composable
private fun NameField(
    name: String,
    onName: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    OutlinedTextField(
        value = name,
        onValueChange = onName,
        label = { Text(stringResource(R.string.pair_name)) },
        supportingText = {
            Text(stringResource(if (name.isEmpty()) R.string.pair_name_missing else R.string.pair_name_hint))
        },
        isError = name.isEmpty(),
        singleLine = true,
        textStyle = NgtermTheme.mono.medium,
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
        modifier = modifier.fillMaxWidth(),
    )
}

@Composable
private fun CameraProblem(
    camera: CameraUse,
    onPermit: () -> Unit,
    modifier: Modifier = Modifier,
) {
    when (camera) {
        CameraUse.Refused -> {
            Column(modifier = modifier) {
                Problem(stringResource(R.string.pair_camera_refused))
                TextButton(onClick = onPermit) { Text(stringResource(R.string.pair_camera_settings)) }
            }
        }

        CameraUse.Failed -> {
            Problem(stringResource(R.string.pair_camera_failed), modifier)
        }

        CameraUse.Off, CameraUse.Scanning, CameraUse.Absent -> {}
    }
}

@Composable
private fun Problem(
    text: String,
    modifier: Modifier = Modifier,
) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.error,
        modifier = modifier.semantics { liveRegion = LiveRegionMode.Polite },
    )
}

@Composable
private fun Scan(
    refused: Boolean,
    actions: PairingActions,
    scanner: @Composable (Modifier) -> Unit,
    modifier: Modifier = Modifier,
) {
    SecureWindow()
    val spacing = NgtermTheme.spacing
    val picture = stringResource(R.string.pair_scan_picture)
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(spacing.lg)) {
        Text(
            text = stringResource(R.string.pair_scan_body),
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurface,
        )
        Surface(
            shape = MaterialTheme.shapes.medium,
            color = MaterialTheme.colorScheme.surfaceContainerLow,
            modifier =
                Modifier
                    .align(Alignment.CenterHorizontally)
                    .heightIn(max = PictureHeight)
                    .aspectRatio(1f)
                    .semantics { contentDescription = picture },
        ) {
            scanner(Modifier.fillMaxSize())
        }
        if (refused) Problem(stringResource(R.string.pair_not_a_code))
        Column(verticalArrangement = Arrangement.spacedBy(spacing.sm)) {
            OutlinedButton(onClick = actions.onPaste, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.pair_paste))
            }
            TextButton(onClick = actions.onStopScan, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.pair_scan_stop))
            }
        }
    }
}

@Composable
private fun Progress(
    stage: PairingStage.Running,
    onCancel: () -> Unit,
    modifier: Modifier = Modifier,
) {
    SecureWindow()
    val spacing = NgtermTheme.spacing
    val host = stage.offer.host
    val step = stage.step
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(spacing.lg)) {
        Text(
            text = stringResource(R.string.pair_with, host),
            style = MaterialTheme.typography.headlineSmall,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.semantics { heading() },
        )
        Text(
            text = stage.offer.address,
            style = NgtermTheme.mono.small,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (step is PairingStep.Confirming) {
            Digits(step.digits)
            Text(
                text = stringResource(R.string.pair_compare, host),
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurface,
            )
        } else {
            Waiting(step)
        }
        OutlinedButton(onClick = onCancel, modifier = Modifier.fillMaxWidth()) {
            Text(stringResource(R.string.action_cancel))
        }
    }
}

@Composable
private fun Waiting(
    step: PairingStep,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier = modifier.semantics { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(NgtermTheme.spacing.md),
    ) {
        CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
        Text(
            text =
                stringResource(
                    when (step) {
                        PairingStep.WaitingForNetwork -> R.string.pair_step_network
                        PairingStep.WaitingForHost -> R.string.pair_step_host
                        else -> R.string.pair_step_connecting
                    },
                ),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

// the digits as the machine groups them; TalkBack reads each one, not a number of six digits
@Composable
private fun Digits(
    digits: String,
    modifier: Modifier = Modifier,
) {
    val spoken = stringResource(R.string.pair_digits, digits.toList().joinToString(" "))
    Text(
        text = digits.chunked(DIGIT_GROUP).joinToString(" "),
        style = MaterialTheme.typography.displaySmall.copy(fontFamily = AtkinsonMono),
        color = MaterialTheme.colorScheme.onSurface,
        modifier =
            modifier.semantics {
                contentDescription = spoken
                liveRegion = LiveRegionMode.Assertive
            },
    )
}

private const val DIGIT_GROUP = 3

// the picture leaves room for the ways out of the scan under it
private val PictureHeight = 400.dp
