package com.nickalie.ngterm.android.ui.pairing

import android.content.Context
import android.util.Size
import androidx.camera.compose.CameraXViewfinder
import androidx.camera.core.CameraInfoUnavailableException
import androidx.camera.core.CameraSelector
import androidx.camera.core.CameraState
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.InitializationException
import androidx.camera.core.Preview
import androidx.camera.core.SurfaceRequest
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.lifecycle.awaitInstance
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LiveData
import androidx.lifecycle.Observer
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.asExecutor

// a code holds a key and several fingerprints, so its modules are small in the picture
private val AnalysisSize = Size(1280, 960)

/**
 * The camera's picture, handing [onCode] the text of each QR code in it while the screen shows. [onUnavailable] hears
 * that the camera can't be opened. It needs the camera permission.
 */
@Composable
fun CameraScanner(
    onCode: (String) -> Unit,
    onUnavailable: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val found by rememberUpdatedState(onCode)
    val failed by rememberUpdatedState(onUnavailable)
    var picture by remember { mutableStateOf<SurfaceRequest?>(null) }
    LaunchedEffect(context, owner) {
        try {
            scan(context, owner, { picture = it }, { found(it) })
            failed()
        } catch (_: InitializationException) {
            failed()
        } catch (_: CameraInfoUnavailableException) {
            failed()
        } catch (_: IllegalArgumentException) {
            // CameraX's word for a device with no camera to pick
            failed()
        }
    }
    picture?.let { CameraXViewfinder(surfaceRequest = it, modifier = modifier) }
}

// holds the camera until it is cancelled or the camera can't be opened; the codes come on the main thread
private suspend fun scan(
    context: Context,
    owner: LifecycleOwner,
    onPicture: (SurfaceRequest) -> Unit,
    onCode: (String) -> Unit,
    reader: CoroutineDispatcher = Dispatchers.Default,
) {
    val provider = ProcessCameraProvider.awaitInstance(context)
    val main = ContextCompat.getMainExecutor(context)
    val preview = Preview.Builder().build().apply { setSurfaceProvider(onPicture) }
    val analysis =
        ImageAnalysis
            .Builder()
            .setResolutionSelector(
                ResolutionSelector
                    .Builder()
                    .setResolutionStrategy(
                        ResolutionStrategy(
                            AnalysisSize,
                            ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                        ),
                    ).build(),
            ).build()
    analysis.setAnalyzer(reader.asExecutor()) { image ->
        image.use(::readCode)?.let { text -> main.execute { onCode(text) } }
    }
    val back = CameraSelector.DEFAULT_BACK_CAMERA
    val camera = if (provider.hasCamera(back)) back else CameraSelector.DEFAULT_FRONT_CAMERA
    try {
        val bound = provider.bindToLifecycle(owner, camera, preview, analysis)
        bound.cameraInfo.cameraState.awaitRefusal()
    } finally {
        analysis.clearAnalyzer()
        provider.unbind(preview, analysis)
    }
}

// CameraX opens the camera after the bind and says only here that another app has it or a policy forbids it. It gets
// past the one error left out by itself. Called on the main thread
internal suspend fun LiveData<CameraState>.awaitRefusal() {
    val refused = CompletableDeferred<Unit>()
    val observer =
        Observer<CameraState> { state ->
            val code = state.error?.code
            if (code != null && code != CameraState.ERROR_OTHER_RECOVERABLE_ERROR) refused.complete(Unit)
        }
    observeForever(observer)
    try {
        refused.await()
    } finally {
        removeObserver(observer)
    }
}

// the picture's first plane is its luminance
internal fun readCode(image: ImageProxy): String? {
    val plane = image.planes.first()
    val bytes = ByteArray(plane.buffer.remaining()).also(plane.buffer::get)
    return QrReader.read(bytes, plane.rowStride, image.width, image.height)
}
