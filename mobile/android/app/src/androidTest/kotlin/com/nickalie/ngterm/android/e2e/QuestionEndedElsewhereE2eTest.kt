package com.nickalie.ngterm.android.e2e

import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.R
import com.nickalie.ngterm.android.e2e.PickDriving.awaitGone
import com.nickalie.ngterm.android.e2e.PickDriving.leaveTheSessionView
import com.nickalie.ngterm.android.e2e.PickDriving.openFromSessions
import com.nickalie.ngterm.android.e2e.PickDriving.runWithHelpers
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/**
 * A question that ends on its machine while its sheet is open says so and takes no answer. The agent's next question in
 * the same pane gets only the answer that the user gives to it.
 *
 * Against a real ngterm machine, as [SessionLinkDriver] says; a class of its own, so it runs in an app process of its
 * own.
 */
@RunWith(AndroidJUnit4::class)
class QuestionEndedElsewhereE2eTest {
    private val driver = SessionLinkDriver()

    @get:Rule
    val rules: RuleChain = driver.rules

    @Test
    fun aQuestionEndedOnItsMachineTakesNoAnswerAndTheNextOneGetsItsOwn() =
        with(driver) {
            makeAKey()
            openThePairing()
            pairAtTheDesk()
            startASession(session)
            runWithHelpers(questions(linked))
            awaitTerminal("first-held")
            leaveTheSessionView()

            compose.onAllNodesWithText(text(R.string.nav_machines))[0].performClick()
            awaitText(FIRST)
            compose.onAllNodesWithText(FIRST)[0].performClick()
            awaitText("Proceed")
            // the machine ends the first question and holds the next one while the sheet is open
            awaitText(text(R.string.question_over))
            assertEquals("the ended question still takes an answer", 0, nodes(hasText("Proceed")))
            screenshot("question-over")
            compose.onNodeWithText(text(R.string.form_close)).performScrollTo().performClick()

            awaitText(SECOND)
            assertEquals(0, nodes(hasText(FIRST)))
            compose.onAllNodesWithText(SECOND)[0].performClick()
            awaitText("Later")
            compose.onNodeWithText("Later").performClick()
            awaitGone(SECOND)
            openFromSessions(session)
            awaitTerminal("first-ended")
            awaitTerminal("second-answered")
        }

    private companion object {
        const val FIRST = "Drop the QA table?"
        const val SECOND = "Run the QA report?"

        // asks twice in the pane of [name], which nobody opens; the first question ends there once the phone shows it
        fun questions(name: String): String =
            "id=\$(ngtermctl session new --no-select --name $name)\nsleep 2\n" +
                "q(){ ngtermctl ask \"\$1\" --no-block --agent-question --target \"\$id\" --pane left " +
                "--button qago=Proceed --button qalater=Later | u; }\n" +
                "a=\$(q '$FIRST')\nm first held\n" +
                "for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do " +
                "ngtermctl ask result \"\$a\" >qa-first.json 2>/dev/null; sleep 1; done\n" +
                "ngtermctl ask cancel \"\$a\" >/dev/null\n" +
                "b=\$(q '$SECOND')\n" +
                "grep -q qago qa-first.json || m first ended\n" +
                "w ask \"\$b\" qa-second.json qalater\nm second answered\n" +
                "sleep 300\n"
    }
}
