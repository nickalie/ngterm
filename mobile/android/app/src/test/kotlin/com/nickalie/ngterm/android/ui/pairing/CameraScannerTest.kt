package com.nickalie.ngterm.android.ui.pairing

import android.graphics.Rect
import androidx.activity.ComponentActivity
import androidx.camera.core.CameraState
import androidx.camera.core.ImageProxy
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.lifecycle.MutableLiveData
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.lang.reflect.Proxy
import java.nio.ByteBuffer

private const val WIDTH = 320
private const val HEIGHT = 240
private const val STRIDE = 352
private const val START_WAIT_MS = 20_000L

/** The scanner on a device with no camera to open, and its reading of a camera's picture. */
@RunWith(RobolectricTestRunner::class)
class CameraScannerTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun aDeviceWithNoCameraToOpenSaysSo() {
        var unavailable by mutableStateOf(false)
        val codes = mutableListOf<String>()
        compose.setContent { CameraScanner(onCode = codes::add, onUnavailable = { unavailable = true }) }
        compose.waitUntil(START_WAIT_MS) { unavailable }
        assertEquals(emptyList<String>(), codes)
    }

    @Test
    fun aCameraThatAnotherAppHasOrAPolicyForbidsIsRefused() {
        assertFalse(refusedBy(null))
        assertFalse(refusedBy(CameraState.ERROR_OTHER_RECOVERABLE_ERROR))
        assertTrue(refusedBy(CameraState.ERROR_CAMERA_IN_USE))
        assertTrue(refusedBy(CameraState.ERROR_CAMERA_DISABLED))
    }

    // whether the wait for a refusal ends as an opening camera reports [error]
    private fun refusedBy(error: Int?): Boolean {
        val states = MutableLiveData(CameraState.create(CameraState.Type.OPENING))
        val wait =
            CoroutineScope(Dispatchers.Unconfined).launch(start = CoroutineStart.UNDISPATCHED) { states.awaitRefusal() }
        states.value = CameraState.create(CameraState.Type.OPENING, error?.let(CameraState.StateError::create))
        val refused = wait.isCompleted
        wait.cancel()
        assertFalse(states.hasObservers())
        return refused
    }

    @Test
    fun aPicturesCodeIsReadFromItsLuminance() {
        val code = QRCodeWriter().encode("ngterm://host?h=build-01", BarcodeFormat.QR_CODE, WIDTH, HEIGHT)
        val luminance =
            ByteArray(STRIDE * HEIGHT) { at ->
                val x = at % STRIDE
                if (x < WIDTH && code[x, at / STRIDE]) 0 else -1
            }
        assertEquals("ngterm://host?h=build-01", readCode(picture(luminance)))
        assertNull(readCode(picture(ByteArray(STRIDE * HEIGHT))))
    }

    private fun picture(luminance: ByteArray): ImageProxy {
        val plane =
            answering<ImageProxy.PlaneProxy>("getBuffer" to ByteBuffer.wrap(luminance), "getRowStride" to STRIDE)
        return answering<ImageProxy>(
            "getPlanes" to arrayOf(plane),
            "getWidth" to WIDTH,
            "getHeight" to HEIGHT,
            "getCropRect" to Rect(0, 0, WIDTH, HEIGHT),
        )
    }

    private inline fun <reified T> answering(vararg answers: Pair<String, Any>): T =
        Proxy.newProxyInstance(T::class.java.classLoader, arrayOf(T::class.java)) { _, method, _ ->
            answers.toMap().getValue(method.name)
        } as T
}
