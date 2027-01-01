package com.nickalie.ngterm.android.ui.asks

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import com.nickalie.ngterm.android.data.Answering
import com.nickalie.ngterm.android.data.OpenQuestion
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.HeldQuestion
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

private const val DEADLINE = 2_000L

/** The question's sheet at its deadline, on a clock of its own. */
@RunWith(RobolectricTestRunner::class)
class QuestionSheetTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun theDeadlineAfterAnAnswerWithNoReplySaysThatItMayHaveArrived() {
        val held = HeldQuestion(ButtonAsk, "P1", DEADLINE, null)
        val question =
            OpenQuestion(SessionKey("m1", "s1"), "docs-site", held, Answering.Unsent(null), unconfirmed = true)
        var now = 0L
        compose.setContent { NgtermTheme { QuestionContent(question, { now }, {}, {}, {}) } }
        compose.onNodeWithText("The machine didn't answer. Check the connection and try again.").assertExists()
        now = DEADLINE
        compose.mainClock.advanceTimeBy(DEADLINE)
        compose
            .onNodeWithText("The machine didn't confirm your answer", substring = true)
            .assertExists()
    }

    @Test
    fun anAcceptedAnswerIsSaidAsTaken() {
        val held = HeldQuestion(ButtonAsk, "P1", null, null)
        val question = OpenQuestion(SessionKey("m1", "s1"), "docs-site", held, Answering.Accepted)
        compose.setContent { NgtermTheme { QuestionContent(question, { 0L }, {}, {}, {}) } }
        compose.onNodeWithText("The machine took your answer.").assertExists()
        compose.onNodeWithText(ButtonAsk.buttons.first().label).assertDoesNotExist()
    }
}
