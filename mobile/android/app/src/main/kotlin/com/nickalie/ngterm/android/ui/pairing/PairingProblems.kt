package com.nickalie.ngterm.android.ui.pairing

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import com.nickalie.ngterm.android.R

/**
 * What the last text was when it is no pairing code of ngterm. Each [refusal] gets a node of its own, or TalkBack says
 * nothing about a second code of agterm.
 */
@Composable
internal fun Refused(
    refusal: PairingRefusal,
    modifier: Modifier = Modifier,
) {
    key(refusal) { Problem(refusal.note ?: stringResource(R.string.pair_not_a_code), modifier) }
}

/** Why the page can't use the camera, with the way to the settings after a refusal. */
@Composable
internal fun CameraProblem(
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
