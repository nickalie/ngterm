package com.nickalie.ngterm.android.ui.pairing

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.Clipboard
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.nickalie.ngterm.android.AppGraph
import com.nickalie.ngterm.android.ui.machines.HostKeySheet
import kotlinx.coroutines.launch

/** What takes the camera's picture: the text of each code in it, and that the camera can't be opened. */
typealias CodeScanner = @Composable (onCode: (String) -> Unit, onUnavailable: () -> Unit, modifier: Modifier) -> Unit

/**
 * The pairing page: a code from the camera or the clipboard, the pairing, and how it ended. [onManual] opens the form
 * for a machine without a code, [onOpen] the sessions of the machine it added. The camera permission is asked for as
 * the scan starts, and never before.
 */
@Composable
fun PairingRoute(
    graph: AppGraph,
    onClose: () -> Unit,
    onManual: () -> Unit,
    onOpen: (String) -> Unit,
    modifier: Modifier = Modifier,
    viewModel: PairingViewModel = viewModel { PairingViewModel(graph) },
    scanner: CodeScanner = { onCode, onUnavailable, scanModifier ->
        CameraScanner(onCode, onUnavailable, scanModifier)
    },
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    var camera by rememberSaveable(saver = cameraSaver(context)) { mutableStateOf(CameraUse.Off) }
    val hasCamera = remember(context) { context.hasCamera() }
    val permission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            camera = if (granted) CameraUse.Scanning else CameraUse.Refused
        }
    val take = { text: String ->
        viewModel.take(text)
        // another code later starts from the page, not from a camera that is already open
        if (viewModel.pairing) camera = CameraUse.Off
    }
    BackHandler(enabled = camera == CameraUse.Scanning && state.stage is PairingStage.Code) { camera = CameraUse.Off }
    PairingScreen(
        state = state,
        camera = if (hasCamera) camera else CameraUse.Absent,
        actions =
            PairingActions(
                onName = viewModel::rename,
                onKey = viewModel::pickKey,
                onScan = {
                    if (context.mayUseCamera()) {
                        camera = CameraUse.Scanning
                    } else {
                        permission.launch(Manifest.permission.CAMERA)
                    }
                },
                onStopScan = { camera = CameraUse.Off },
                onPaste = { scope.launch { take(clipboard.text()) } },
                onPermit = { context.openAppSettings() },
                onRetry = viewModel::retry,
                onRestart = viewModel::restart,
                onManual = onManual,
                onClose = onClose,
                onOpen = onOpen,
            ),
        modifier = modifier,
    ) { scanModifier ->
        scanner(take, { camera = CameraUse.Failed }, scanModifier)
    }
    val running = state.stage as? PairingStage.Running
    val hostKey = running?.hostKey
    if (hostKey != null) {
        HostKeySheet(
            machine = running.offer.host,
            address = running.offer.address,
            fingerprint = hostKey,
            onAnswer = { viewModel.answerHostKey(hostKey, it) },
            listed = true,
        )
    }
}

// the system can take the permission back while the app is away, and a scan can't start again without it
private fun cameraSaver(context: Context) =
    Saver<MutableState<CameraUse>, CameraUse>(
        save = { it.value },
        restore = {
            mutableStateOf(if (it == CameraUse.Scanning && !context.mayUseCamera()) CameraUse.Refused else it)
        },
    )

private fun Context.hasCamera() = packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)

private fun Context.mayUseCamera() =
    ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

private fun Context.openAppSettings() {
    try {
        startActivity(
            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)),
        )
    } catch (_: ActivityNotFoundException) {
        // a device without the settings screen has no other way to it
    }
}

// a code is plain text: anything else on the clipboard is not read, which could take long
private suspend fun Clipboard.text(): String =
    getClipEntry()
        ?.clipData
        ?.takeIf { it.itemCount > 0 }
        ?.getItemAt(0)
        ?.text
        ?.toString()
        .orEmpty()
