package com.nickalie.ngterm.android.e2e

import android.view.KeyEvent
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.CatalogDriving.openTheMachine
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A program that really ends while its session stays on the machine: the phone keeps the last screen for the seconds
 * that a restart can take, then says that the program exited, and never that the link is lost.
 *
 * The first session's shell makes the second one. A headless machine refuses `--wait`, which keeps a session past its
 * program, so a job of the shell gives it to the saved session while the machine's app is away, as a desktop saves it.
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class ProgramExitedE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aProgramThatEndsShowsItsExitAfterAFewSeconds(): Unit =
        with(driver) {
            openANewSession(session)
            val hold = "sed -i 's/\"initialCommand\"/\"commandWait\":true,&/' \"\$w\"/s/windows/*.json\n"
            run(
                "ngtermctl session new --no-select --name $linked --command " +
                    "'sh -c \"echo program-runs; read key; echo program-ends; exit 3\"' >/dev/null\n" +
                    "echo program-made\n",
            )
            awaitTerminal("program-made")
            armARelaunchOfTheMachinesApp(STOP_DELAY_S, hold)
            openTheMachine()
            awaitText(linked)
            // past the app's restart, which the first session's pane stayed attached through
            Thread.sleep((STOP_DELAY_S + APP_START_S) * 1_000L)
            compose.onAllNodesWithText(linked)[0].performClick()
            // the machine's own attach leads this session, and the cover takes the terminal out of the tree
            val terminal = hasContentDescription(text(R.string.terminal_description))
            val driving = hasText(text(R.string.session_follower_title))
            compose.waitUntil(CONNECT_WAIT_MS) { nodes(terminal) > 0 || nodes(driving) > 0 }
            driveThePane()
            awaitTerminal("program-runs")
            val exited = text(R.string.session_exited_title)
            val lost = text(R.string.session_notice_lost_title, MACHINE)
            InstrumentationRegistry.getInstrumentation().pressKey(KeyEvent.KEYCODE_ENTER)
            awaitTerminal("program-ends")
            val ended = System.currentTimeMillis()
            screenshot("program-ended")
            assertEquals("the exit showed at once", 0, nodes(hasText(exited)))
            var sawLost = false
            val shown =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) {
                        sawLost = sawLost || nodes(hasText(lost)) > 0
                        nodes(hasText(exited)) > 0
                    }
                }.isSuccess
            val took = System.currentTimeMillis() - ended
            screenshot("program-exited")
            assertTrue("the exit never showed:\n${terminalText()}", shown)
            assertTrue("the exit showed after ${took}ms", took in SHOWN_AFTER_MS)
            assertTrue("the phone said the link is lost", !sawLost)
            android.util.Log.i("QaE2e", "the exit showed after ${took}ms")
        }

    private companion object {
        /** Past the time the session's program takes to start. */
        const val STOP_DELAY_S = 4

        /** Past the time the app takes to serve again. */
        const val APP_START_S = 8L

        /** Around the 8 reads, 1 s apart, after which the phone takes the end for an exit. */
        val SHOWN_AFTER_MS = 4_000L..20_000L
    }
}
