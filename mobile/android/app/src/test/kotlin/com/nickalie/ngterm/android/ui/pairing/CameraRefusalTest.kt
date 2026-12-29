package com.nickalie.ngterm.android.ui.pairing

import androidx.camera.core.CameraState
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** When a camera that CameraX can't open ends the scan, on a clock of the test's own. */
@OptIn(ExperimentalCoroutinesApi::class)
class CameraRefusalTest {
    private val clock = StandardTestDispatcher()
    private val states = MutableStateFlow(opening())
    private val owner =
        object : LifecycleOwner {
            override val lifecycle = LifecycleRegistry.createUnsafe(this)
        }

    @Before
    fun setUp() = Dispatchers.setMain(clock)

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun opening(error: Int? = null) =
        CameraState.create(CameraState.Type.OPENING, error?.let(CameraState.StateError::create))

    // [test] with a scan that waits for the camera on a page the user sees
    private fun scanning(test: TestScope.(Job) -> Unit) =
        runTest(clock) {
            owner.lifecycle.currentState = Lifecycle.State.RESUMED
            val scan = launch { states.awaitRefusal(owner.lifecycle) }
            test(scan)
            scan.cancel()
        }

    private fun TestScope.report(
        state: CameraState,
        lasting: Long = 0,
    ) {
        states.value = state
        runCurrent()
        advanceTimeBy(lasting)
        runCurrent()
    }

    @Test
    fun anErrorThatCameraXGivesUpOnEndsTheScanAtOnce() =
        scanning { scan ->
            report(opening(), lasting = 2 * RECOVERY_MS)
            assertFalse(scan.isCompleted)
            report(opening(CameraState.ERROR_CAMERA_DISABLED))
            assertTrue(scan.isCompleted)
        }

    @Test
    fun aCameraThatAnotherAppKeepsEndsTheScanAfterAWhile() =
        scanning { scan ->
            report(opening(CameraState.ERROR_CAMERA_IN_USE), lasting = RECOVERY_MS / 2)
            // each new try of CameraX is no reason to wait longer
            report(opening())
            report(opening(CameraState.ERROR_MAX_CAMERAS_IN_USE), lasting = RECOVERY_MS / 2 - 1)
            assertFalse(scan.isCompleted)
            advanceTimeBy(1)
            runCurrent()
            assertTrue(scan.isCompleted)
        }

    @Test
    fun aCameraThatComesBackKeepsTheScan() =
        scanning { scan ->
            report(opening(CameraState.ERROR_CAMERA_IN_USE), lasting = RECOVERY_MS / 2)
            report(CameraState.create(CameraState.Type.OPEN), lasting = 2 * RECOVERY_MS)
            assertFalse(scan.isCompleted)
        }

    @Test
    fun anotherAppMayHaveTheCameraWhileTheUserIsAway() =
        scanning { scan ->
            report(opening(CameraState.ERROR_CAMERA_IN_USE), lasting = RECOVERY_MS / 2)
            owner.lifecycle.currentState = Lifecycle.State.CREATED
            advanceTimeBy(2 * RECOVERY_MS)
            assertFalse(scan.isCompleted)
            owner.lifecycle.currentState = Lifecycle.State.RESUMED
            advanceTimeBy(RECOVERY_MS / 2)
            report(CameraState.create(CameraState.Type.OPEN), lasting = 2 * RECOVERY_MS)
            assertFalse(scan.isCompleted)
        }

    @Test
    fun aPageThatIsGoneHearsOfNoRefusal() =
        scanning { scan ->
            runCurrent()
            owner.lifecycle.currentState = Lifecycle.State.DESTROYED
            report(opening(CameraState.ERROR_CAMERA_DISABLED))
            assertFalse(scan.isCompleted)
        }
}
