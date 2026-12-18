package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * The machine's app goes away while the phone shows a session, and the pane's attach ends meanwhile, as when an update
 * moves the live sessions to another server: the pane keeps its last screen under the reconnecting panel, never an
 * exit. Once the app is back, a tap on the panel brings the pane back at once, with the same shell in it.
 *
 * A job of the session's own shell stops the app and the attach clients of the private sshd's logins, and starts the
 * app again on the same state a while later. Against a real ngterm machine, as [SessionLinkDriver] says; a class of its
 * own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class MachineAppRestartedE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aPaneWaitsForItsMachinesAppAndATapBringsItBack() =
        with(driver) {
            openANewSession(session)
            val endTheAttaches =
                "below() { for c in \$(pgrep -P \"\$1\"); do echo \"\$c\"; below \"\$c\"; done; }\n" +
                    "for p in \$(below \"\$(cat \"\$w/sshd/sshd.pid\")\"); do\n" +
                    "case \"\$(ps -o args= -p \"\$p\")\" in\n" +
                    "*ngterm-session\\ attach*) kill -TERM \"\$p\" && echo \"attach \$p\";;\n" +
                    "esac\n" +
                    "done\n" +
                    "sleep $AWAY_S\n"
            armARelaunchOfTheMachinesApp(STOP_DELAY_S, endTheAttaches)
            val armed = System.currentTimeMillis()
            val lost = text(R.string.session_notice_lost_title, MACHINE)
            val forbidden =
                listOf(
                    text(R.string.session_exited_title),
                    text(R.string.session_gone_title, session),
                    text(R.string.session_notice_ended_title, session, MACHINE),
                )
            val seen = mutableSetOf<String>()

            fun watch(done: () -> Boolean): Boolean =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) {
                        forbidden.filterTo(seen) { nodes(hasText(it)) > 0 }
                        done()
                    }
                }.isSuccess

            assertTrue("no reconnecting panel; seen $seen", watch { nodes(hasText(lost)) > 0 })
            awaitText(text(R.string.session_notice_lost_hint))
            screenshot("app-away")
            assertTrue("the last screen went under the panel:\n${terminalText()}", "relaunch-armed" in terminalText())

            // past the app's return: the phone's next own read is far off, so only the tap brings the pane back soon
            val back = armed + (STOP_DELAY_S + AWAY_S + APP_START_S) * 1_000L
            watch { System.currentTimeMillis() >= back }
            assertTrue("the pane came back on its own before the tap", nodes(hasText(lost)) > 0)
            screenshot("app-away-waiting")
            compose.onAllNodesWithText(lost)[0].performClick()
            val tapped = System.currentTimeMillis()
            val attaching = hasText(text(R.string.session_attaching_title))
            // the app's own attach may lead the pane by now, and its cover hides the screen
            val driving = hasText(text(R.string.session_follower_title))
            assertTrue(
                "a tap on the panel did not bring the pane back; seen $seen",
                watch {
                    nodes(hasText(lost)) == 0 && nodes(attaching) == 0 &&
                        (nodes(driving) > 0 || "relaunch-armed" in terminalText())
                },
            )
            val took = System.currentTimeMillis() - tapped
            screenshot("app-back")
            assertTrue("a tap on the panel brought the pane back only after ${took}ms", took < RETRY_NOW_WAIT_MS)

            driveThePane()
            awaitTerminal("relaunch-armed")
            run("echo back-\$((40 + 2))\n")
            awaitTerminal("back-42")
            assertEquals("shown while the app restarted", emptySet<String>(), seen)
        }

    private companion object {
        /** Past the time the phone takes to show that the script is armed. */
        const val STOP_DELAY_S = 4

        /** Long enough that the phone's reads of the machine, 3, 3, 4, 8 and 16 s apart, are the 30 s wait apart. */
        const val AWAY_S = 38

        /** Past the time the app takes to serve again. */
        const val APP_START_S = 4

        /** Well inside the time left to the phone's own next read when the test taps. */
        const val RETRY_NOW_WAIT_MS = 12_000L
    }
}
