package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasText
import androidx.test.ext.junit.runners.AndroidJUnit4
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
 * Two restarts of the shown pane on its machine (`ngtermctl session restart`), seconds apart: the same pane shows each
 * new program and takes what the phone types, with no exit, ended or reconnecting word on the way, and the machine's
 * list still has one row for the session. The phone drives the pane before, so it drives each new program with no tap.
 *
 * A job of the session's own shell asks for the restarts, in a process session of its own, so it outlives the shell.
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class PaneRestartedE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aPaneRestartedOnItsMachineShowsTheNewProgramAndNoExit() =
        with(driver) {
            openANewSession(session)
            val restart = "ngtermctl session restart --target \"\$NGTERM_SESSION_ID\" --pane left --command"
            run(
                "cat >qa-restarts.sh <<'EOF'\n" +
                    "sleep $RESTART_DELAY_S\n" +
                    "$restart \"printf 'first-%s\\\\n' 42\"\n" +
                    "sleep $BETWEEN_S\n" +
                    "$restart \"printf 'second-%s\\\\n' 43\"\n" +
                    "EOF\n" +
                    "setsid sh qa-restarts.sh </dev/null >qa-restarts.log 2>&1 &\n" +
                    "echo restarts-armed\n",
            )
            awaitTerminal("restarts-armed")
            val forbidden =
                listOf(
                    text(R.string.session_exited_title),
                    text(R.string.session_gone_title, session),
                    text(R.string.session_notice_ended_title, session, MACHINE),
                    text(R.string.session_notice_lost_title, MACHINE),
                    text(R.string.session_follower_title),
                )
            val seen = mutableSetOf<String>()
            listOf("first-42", "second-43").forEach { printed ->
                val back =
                    runCatching {
                        compose.waitUntil(CONNECT_WAIT_MS) {
                            forbidden.filterTo(seen) { nodes(hasText(it)) > 0 }
                            printed in terminalText()
                        }
                    }.isSuccess
                screenshot("restarted-$printed")
                assertTrue("the pane never came back for $printed; seen $seen:\n${terminalText()}", back)
            }
            assertEquals("shown over the restarted pane", emptySet<String>(), seen)

            focusTheTerminal()
            run("echo typed-\$((40 + 4))\n")
            awaitTerminal("typed-44")

            openTheMachine()
            awaitText(session)
            screenshot("restarted-list")
            assertEquals("rows of the restarted session", 1, nodes(hasText(session)))
        }

    private companion object {
        /** Past the time the phone takes to show that the script is armed. */
        const val RESTART_DELAY_S = 4

        /** Past the time the phone takes to show the first program, well inside the minute an attach settles in. */
        const val BETWEEN_S = 25
    }
}
