package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.CONNECT_WAIT_MS
import com.nickalie.ngterm.android.e2e.SessionLinkDriver.Companion.MACHINE
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Ignore
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A session that goes on its machine with no `ended` for the phone (its machine's session server dies while the phone
 * is on the list) shows, when the phone opens it again, its last screen under the panel "NAME on MACHINE ended", never
 * the exit or the gone screen; the panel's Close closes the session's view.
 *
 * The session's own shell kills its session server a while after the phone leaves it. Against a real ngterm machine, as
 * [SessionLinkDriver] says; a class of its own, so it runs in an app process of its own.
 */
@RunWith(AndroidJUnit4::class)
class SessionGoneOnMachineE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Ignore("QA 1365 Q1: the pane shows the attach's exit 1, not the ended panel")
    @Test
    fun aSessionGoneWithNoEndedShowsTheEndedPanelAndCloseClosesIt() =
        with(driver) {
            openANewSession(session)
            run(
                "p=\$\$\n" +
                    "name() { basename \"\$(ps -o comm= -p \"\$1\")\"; }\n" +
                    "while [ \"\$p\" -gt 1 ] && [ \"\$(name \"\$p\")\" != ngterm-session ]; do " +
                    "p=\$(ps -o ppid= -p \$p | tr -d ' '); done\n" +
                    "if [ \"\$p\" -gt 1 ]; then\n" +
                    "(sleep $KILL_DELAY_S; kill -9 \$p) </dev/null >/dev/null 2>&1 &\n" +
                    "echo kill-armed; else echo no-server; fi\n",
            )
            compose.waitUntil(CONNECT_WAIT_MS) { "kill-armed" in terminalText() || "no-server" in terminalText() }
            assertTrue("no session server above the shell:\n${terminalText()}", "no-server" !in terminalText())
            compose.onAllNodes(hasContentDescription(text(R.string.action_back)))[0].performClick()
            awaitText(session)
            screenshot("session-gone-left")
            Thread.sleep((KILL_DELAY_S + SERVER_GONE_S) * 1_000L)
            compose.onAllNodesWithText(session)[0].performClick()
            val ended = text(R.string.session_notice_ended_title, session, MACHINE)
            val forbidden = listOf(text(R.string.session_exited_title), text(R.string.session_gone_title, session))
            val seen = mutableSetOf<String>()
            val shown =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) {
                        forbidden.filterTo(seen) { nodes(hasText(it)) > 0 }
                        nodes(hasText(ended)) > 0
                    }
                }.isSuccess
            screenshot("session-gone-ended")
            assertTrue("the ended panel never showed", shown)
            assertEquals("shown on the way", emptySet<String>(), seen)
            assertTrue("the last screen went under the panel:\n${terminalText()}", "kill-armed" in terminalText())

            compose.onNodeWithText(text(R.string.session_close)).performClick()
            val terminal = hasContentDescription(text(R.string.terminal_description))
            val closed = runCatching { compose.waitUntil(CONNECT_WAIT_MS) { nodes(terminal) == 0 } }.isSuccess
            assertTrue("Close left the session's view open", closed)
            screenshot("session-gone-closed")
        }

    private companion object {
        /** Past the time the phone takes to show that the script is armed and to go back to the list. */
        const val KILL_DELAY_S = 8

        /** Past the time the machine takes to see its session server gone. */
        const val SERVER_GONE_S = 4L
    }
}
