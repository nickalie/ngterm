package com.nickalie.ngterm.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onRoot
import com.github.takahirom.roborazzi.captureRoboImage
import com.nickalie.ngterm.android.FAKE_FINGERPRINT
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.ui.pairing.CameraUse
import com.nickalie.ngterm.android.ui.pairing.PairingActions
import com.nickalie.ngterm.android.ui.pairing.PairingRefusal
import com.nickalie.ngterm.android.ui.pairing.PairingScreen
import com.nickalie.ngterm.android.ui.pairing.PairingStage
import com.nickalie.ngterm.android.ui.pairing.PairingUiState
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.PairingOffer
import com.nickalie.ngterm.core.ffi.PairingOutcome
import com.nickalie.ngterm.core.ffi.PairingStep
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.annotation.GraphicsMode

private val Offer = PairingOffer("build-01.lan", 22u, "nick", listOf(FAKE_FINGERPRINT), confirms = true)

/**
 * The pairing page compared with its goldens (src/test/screenshots/screens): the ways to give a code, the scan with an
 * icon in place of the camera's picture, the digits to compare, and how a pairing ends. No picture shows a code.
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PairingScreenshotTest(
    private val window: Window,
) {
    private val compose = createComposeRule()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(WindowRule(window)).around(compose)

    private fun capture(
        name: String,
        stage: PairingStage,
        camera: CameraUse = CameraUse.Off,
    ) {
        compose.setContent {
            NgtermTheme {
                InScaffold {
                    PairingScreen(
                        state = PairingUiState(stage, "Pixel-9", listOf(SampleKey), SampleKey.id),
                        camera = camera,
                        actions = PairingActions(),
                    ) { Picture(it) }
                }
            }
        }
        compose.onRoot().captureRoboImage("src/test/screenshots/screens/${name}_$window.png")
    }

    @Composable
    private fun Picture(modifier: Modifier = Modifier) {
        Box(modifier, contentAlignment = Alignment.Center) {
            Icon(painterResource(R.drawable.ic_scan), contentDescription = null)
        }
    }

    @Test
    fun code() = capture("pair_code", PairingStage.Code())

    @Test
    fun cameraRefused() = capture("pair_camera_refused", PairingStage.Code(), CameraUse.Refused)

    @Test
    fun scan() = capture("pair_scan", PairingStage.Code(PairingRefusal()), CameraUse.Scanning)

    @Test
    fun digits() = capture("pair_digits", PairingStage.Running(Offer, PairingStep.Confirming("042917")))

    @Test
    fun waiting() = capture("pair_waiting", PairingStage.Running(Offer, PairingStep.WaitingForNetwork))

    @Test
    fun paired() =
        capture(
            "pair_paired",
            PairingStage.Ended(
                Offer,
                PairingOutcome.Paired(Machine("m1", "build-01", "build-01.lan", 22u, "nick", "k1", null)),
            ),
        )

    @Test
    fun foreignKey() =
        capture("pair_foreign_key", PairingStage.Ended(Offer, PairingOutcome.HostKeyNotInCode(FAKE_FINGERPRINT)))

    companion object {
        @JvmStatic
        @ParameterizedRobolectricTestRunner.Parameters(name = "{0}")
        fun windows() =
            listOf(
                Window("compact_light", "w411dp-h891dp-xhdpi"),
                Window("compact_dark", "w411dp-h891dp-night-xhdpi"),
                Window("compact_font2", "w411dp-h891dp-xhdpi", fontScale = 2f),
                Window("expanded_light", "w1280dp-h800dp-land-mdpi"),
            ).map { arrayOf<Any>(it) }
    }
}
