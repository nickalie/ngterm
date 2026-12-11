package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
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
 * A session closed on its machine while the phone shows it closes on the phone without a word: the view goes back to
 * the list, and neither its pane's last exit ("Exit code 1", which the attach reports just before the stream's
 * `ended`) nor the gone state shows on the way.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class SessionClosedOnOriginE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aSessionClosedOnItsMachineClosesWithoutItsExitOrAGoneState() =
        with(driver) {
            openANewSession(session)
            run(
                "(sleep $CLOSE_DELAY_S && ngtermctl session close --target \"\$NGTERM_SESSION_ID\") " +
                    ">/dev/null 2>&1 &\necho close-armed\n",
            )
            awaitTerminal("close-armed")
            val terminal = hasContentDescription(text(R.string.terminal_description))
            val forbidden =
                listOf(
                    text(R.string.session_exited_title),
                    text(R.string.session_gone_title, session),
                    text(R.string.session_notice_ended_title, session, MACHINE),
                )
            val seen = mutableSetOf<String>()
            val closed =
                runCatching {
                    compose.waitUntil(CONNECT_WAIT_MS) {
                        forbidden.filterTo(seen) { nodes(hasText(it)) > 0 }
                        nodes(terminal) == 0
                    }
                }.isSuccess
            assertTrue("the session view never closed:\n${terminalText()}", closed)
            assertEquals("shown on the way out", emptySet<String>(), seen)
            val left = runCatching { compose.waitUntil(CONNECT_WAIT_MS) { nodes(hasText(session)) == 0 } }.isSuccess
            assertTrue("the closed session is still listed", left)
            screenshot("closed-on-origin")
        }

    private companion object {
        /** Past the time the phone takes to show that the script is armed. */
        const val CLOSE_DELAY_S = 3
    }
}
