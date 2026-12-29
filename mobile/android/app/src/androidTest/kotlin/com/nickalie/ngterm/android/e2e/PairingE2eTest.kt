package com.nickalie.ngterm.android.e2e

import android.Manifest
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.hardware.camera2.CameraManager
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.view.KeyEvent
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.PickDriving.awaitGone
import com.nickalie.ngterm.android.e2e.PickDriving.leaveTheSessionView
import com.nickalie.ngterm.android.e2e.PickDriving.openFromSessions
import com.nickalie.ngterm.android.e2e.PickDriving.runWithHelpers
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith
import java.util.concurrent.ConcurrentHashMap

/**
 * A phone with a key of its own pairs with a machine by its code: both show the same digits, and the machine's user
 * confirms. The machine then serves the phone: a session opens, a text of two lines written in the compose sheet runs
 * in its shell, and the question of an agent in another session is answered from the list, with no pane open.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of
 * its own.
 */
@RunWith(AndroidJUnit4::class)
class PairingE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aPhonePairsByACodeAndAnswersAnAgentFromTheList() =
        with(driver) {
            makeAKey()
            pair()
            startASession(session)
            composeTwoLines()

            runWithHelpers(question(linked))
            awaitTerminal("question-held")
            leaveTheSessionView()
            compose.onAllNodesWithText(text(R.string.nav_machines))[0].performClick()
            awaitText(QUESTION)
            screenshot("question-in-the-list")
            compose.onAllNodesWithText(QUESTION)[0].performClick()
            awaitText("Proceed")
            screenshot("question-sheet")
            compose.onNodeWithText("Proceed").performClick()
            awaitGone(QUESTION)
            openFromSessions(session)
            awaitTerminal("question-answered")
        }

    private fun SessionLinkDriver.pair() {
        compose.onAllNodesWithText(text(R.string.machines_add))[0].performClick()
        awaitText(text(R.string.pair_paste))
        screenshot("pair")
        lookThroughTheCamera()
        callTheDesk().use { desk ->
            val said = desk.getInputStream().bufferedReader()
            copy(said.readLine())
            compose.onNodeWithText(text(R.string.pair_paste)).performScrollTo().performClick()
            awaitText(text(R.string.hostkey_trust))
            compose.onNodeWithText(text(R.string.hostkey_trust)).performClick()
            compose.waitUntil(SessionLinkDriver.CONNECT_WAIT_MS) { nodes(digits()) > 0 }
            val shown =
                compose
                    .onNode(digits())
                    .fetchSemanticsNode()
                    .config[SemanticsProperties.ContentDescription]
                    .first()
                    .filter { it.isDigit() }
            desk.getOutputStream().write("$shown\n".toByteArray())
            val answer = said.readLine()
            assertTrue("the machine said: $answer", answer.startsWith("added "))
        }
        awaitText(text(R.string.pair_open))
        screenshot("paired")
        compose.onNodeWithText(text(R.string.pair_open)).performClick()
    }

    // the camera opens and closes again, with no code in front of it; a device with none offers no scan
    private fun SessionLinkDriver.lookThroughTheCamera() {
        if (nodes(hasText(text(R.string.pair_scan))) == 0) return
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        instrumentation.uiAutomation.grantRuntimePermission(
            instrumentation.targetContext.packageName,
            Manifest.permission.CAMERA,
        )
        val cameras = instrumentation.targetContext.getSystemService(CameraManager::class.java)
        val inUse = CamerasInUse()
        cameras.registerAvailabilityCallback(inUse, Handler(Looper.getMainLooper()))
        try {
            compose.onNodeWithText(text(R.string.pair_scan)).performScrollTo().performClick()
            compose.waitUntil("the camera opens", SessionLinkDriver.CONNECT_WAIT_MS) { inUse.any }
            compose.onNodeWithText(text(R.string.pair_scan_stop)).performScrollTo().performClick()
            compose.waitUntil("the camera closes", SessionLinkDriver.CONNECT_WAIT_MS) { !inUse.any }
        } finally {
            cameras.unregisterAvailabilityCallback(inUse)
        }
        awaitText(text(R.string.pair_scan))
    }

    // the cameras that an app has open, as the system tells it
    private class CamerasInUse : CameraManager.AvailabilityCallback() {
        private val ids = ConcurrentHashMap.newKeySet<String>()
        val any: Boolean get() = ids.isNotEmpty()

        override fun onCameraUnavailable(cameraId: String) {
            ids += cameraId
        }

        override fun onCameraAvailable(cameraId: String) {
            ids -= cameraId
        }
    }

    private fun SessionLinkDriver.copy(code: String) =
        compose.runOnUiThread {
            val clip = ClipData.newPlainText("", code)
            clip.description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
            compose.activity.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
        }

    private fun SessionLinkDriver.digits(): SemanticsMatcher =
        hasContentDescription(text(R.string.pair_digits, "").trim(), substring = true)

    private fun SessionLinkDriver.composeTwoLines() {
        compose.onAllNodes(more(session))[0].performClick()
        awaitText(text(R.string.session_compose))
        compose.onNodeWithText(text(R.string.session_compose)).performClick()
        awaitText(text(R.string.compose_insert))
        compose.onNode(hasSetTextAction()).performTextInput(TWO_LINES)
        screenshot("compose")
        compose.onNodeWithText(text(R.string.compose_insert)).performClick()
        // the shell takes a paste whole, so it asks no question and runs nothing before Enter; only a tap gives the
        // terminal the focus back
        awaitTerminal("second line")
        compose.onNodeWithContentDescription(text(R.string.terminal_description)).performClick()
        compose.waitForIdle()
        InstrumentationRegistry.getInstrumentation().pressKey(KeyEvent.KEYCODE_ENTER)
        awaitTerminal("first-line")
        awaitTerminal("second-line")
    }

    private companion object {
        const val QUESTION = "Run the QA tests?"
        const val TWO_LINES = "printf '%s-%s\\n' first line\nprintf '%s-%s\\n' second line"

        // makes [name], which nobody opens, and asks there as its agent does
        fun question(name: String): String =
            "id=\$(ngtermctl session new --no-select --name $name)\nsleep 2\n" +
                "a=\$(ngtermctl ask '$QUESTION' --no-block --agent-question --target \"\$id\" --pane left " +
                "--button qayes=Proceed --button qano=Stop | u)\n" +
                "m question held\n" +
                "w ask \"\$a\" qa-ask.json qayes\n" +
                "m question answered\n" +
                "sleep 300\n"
    }
}
