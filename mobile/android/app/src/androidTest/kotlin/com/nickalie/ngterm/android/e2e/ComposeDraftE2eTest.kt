package com.nickalie.ngterm.android.e2e

import android.app.UiAutomation
import android.view.KeyEvent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.PickDriving.leaveTheSessionView
import com.nickalie.ngterm.android.e2e.PickDriving.openFromSessions
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * Text written for two sessions stays with each: a long one goes through a turn of the device, which makes the screen
 * anew, and then into its own terminal in full, with no Enter after it.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class ComposeDraftE2eTest {
    private val driver = SessionLinkDriver()
    private val device: UiAutomation = InstrumentationRegistry.getInstrumentation().uiAutomation

    @get:Rule
    val rules: RuleChain = driver.rules

    @After
    fun turnBack() {
        device.setRotation(UiAutomation.ROTATION_FREEZE_0)
        device.setRotation(UiAutomation.ROTATION_UNFREEZE)
    }

    @Test
    fun aLongDraftOutlivesATurnAndGoesOnlyIntoItsOwnSession() =
        with(driver) {
            openANewSession(session)
            // a sum of the text's own length, so a lost or changed character shows
            run("stty -icanon -echo\nprintf '%s-%s\\n' count ready\nhead -c ${LONG.length} | cksum\nsleep 300\n")
            awaitTerminal("count-ready")
            leaveTheSessionView()
            compose.onAllNodesWithText(text(R.string.nav_machines))[0].performClick()
            awaitText(MACHINE)
            compose.openMachineCard(MACHINE)
            startASession(linked)

            openTheDraft(linked)
            compose.onNode(hasSetTextAction()).performTextReplacement(OTHER)
            closeTheDraft()
            leaveTheSessionView()

            openFromSessions(session)
            openTheDraft(session)
            assertEquals(0, nodes(hasText(OTHER)))
            compose.onNode(hasSetTextAction()).performTextReplacement(LONG)
            turn(UiAutomation.ROTATION_FREEZE_90)
            awaitText(text(R.string.compose_insert))
            compose.onNodeWithText(text(R.string.compose_insert)).assertIsDisplayed()
            turn(UiAutomation.ROTATION_FREEZE_0)
            awaitText(text(R.string.compose_title, session))
            screenshot("compose-turned")
            compose.onNodeWithText(text(R.string.compose_insert)).performClick()
            awaitTerminal("$LONG_SUM ${LONG.length}")

            leaveTheSessionView()
            openFromSessions(linked)
            openTheDraft(linked)
            compose.onNode(hasSetTextAction() and hasText(OTHER)).assertExists()
            compose.onNodeWithText(text(R.string.compose_insert)).performClick()
            awaitTerminal(OTHER)
            // the shell would answer an Enter with the line's own output
            Thread.sleep(ENTER_SETTLE_MS)
            assertFalse("an Enter went after the text", "draft-ran" in terminalText())
        }

    private fun SessionLinkDriver.openTheDraft(name: String) {
        compose.onAllNodes(more(name))[0].performClick()
        awaitText(text(R.string.session_compose))
        compose.onNodeWithText(text(R.string.session_compose)).performClick()
        awaitText(text(R.string.compose_insert))
    }

    private fun SessionLinkDriver.closeTheDraft() {
        // the first Back can go to the soft keyboard alone
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        repeat(2) {
            if (nodes(hasText(text(R.string.compose_insert))) > 0) instrumentation.pressKey(KeyEvent.KEYCODE_BACK)
            compose.waitForIdle()
        }
        compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(text(R.string.compose_insert))) == 0 }
    }

    private fun SessionLinkDriver.turn(rotation: Int) {
        val before = compose.activity
        device.setRotation(rotation)
        compose.waitUntil("the screen is made anew", CONNECT_WAIT_MS) {
            compose.activity !== before
        }
    }

    private companion object {
        // more than the app's saved state holds
        val LONG = "word ".repeat(24_000)
        const val LONG_SUM = "3219887361"
        const val OTHER = "printf '%s-%s\\n' draft ran"
        const val ENTER_SETTLE_MS = 2_000L
    }
}
