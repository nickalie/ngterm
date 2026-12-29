package com.nickalie.ngterm.android.ui.session

import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import com.nickalie.ngterm.android.ui.terminal.DRAFT_CHARS
import com.nickalie.ngterm.core.fake.FakeInput
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.PaneInputException
import com.nickalie.ngterm.core.ffi.PaneNotice
import com.nickalie.ngterm.core.ffi.RemoteLayout
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Compose text over an open session, to the pane it was written for. */
@RunWith(RobolectricTestRunner::class)
class ComposeSheetTest : SessionViewFixture() {
    private val pastes get() = panes.getValue("P1").inputs.filterIsInstance<FakeInput.Paste>()
    private val insert get() = compose.onNode(hasText("Insert"))
    private val editor get() = compose.onNode(hasSetTextAction() and hasText("Your text"))

    private fun openCompose() {
        compose.onNodeWithContentDescription("More options for docs-site").performClick()
        compose.onNodeWithText("Compose text").performClick()
        waitFor { shows("Text for docs-site") }
    }

    private fun compose(text: String) {
        openSession()
        waitFor { panes["P1"] != null }
        openCompose()
        editor.performTextInput(text)
    }

    @Test
    fun insertPastesTheTextWithNoEnterAndClosesTheSheet() {
        compose("one two")
        insert.performClick()
        waitFor { !shows("Text for docs-site") }
        assertEquals(listOf(FakeInput.Paste("one two", false)), pastes)
        // it went, so the next one starts empty
        openCompose()
        insert.assertIsNotEnabled()
    }

    @Test
    fun textTheProgramCouldRunWaitsForAYes() {
        compose("one\ntwo")
        insert.performClick()
        waitFor { shows("Paste") }
        compose.onNodeWithText("Paste").performClick()
        waitFor { !shows("Text for docs-site") }
        assertEquals(listOf(FakeInput.Paste("one\ntwo", false), FakeInput.Paste("one\ntwo", true)), pastes)
    }

    @Test
    fun aDroppedLinkKeepsTheTextAndHoldsInsertBack() {
        compose("a long answer")
        val pausing = "Typing is paused on this pane. Your text stays here."
        test.core.emit(MobileEvent.PaneNotice(p1, PaneNotice.Reconnecting("connection reset")))
        waitFor { shows(pausing) }
        insert.assertIsNotEnabled()
        compose.onNode(hasSetTextAction() and hasText("a long answer")).assertExists()
        test.core.emit(MobileEvent.PaneNotice(p1, null))
        waitFor { !shows(pausing) }
        insert.assertIsEnabled().performClick()
        waitFor { pastes.isNotEmpty() }
        assertEquals("a long answer", pastes.single().text)
    }

    @Test
    fun aProgramThatDoesNotReadKeepsTheText() {
        compose("later")
        panes.getValue("P1").pasteError = PaneInputException.Backpressure()
        insert.performClick()
        waitFor { shows("The program doesn't read its input now. Try again.") }
        panes.getValue("P1").pasteError = null
        insert.performClick()
        waitFor { !shows("Text for docs-site") }
        assertEquals(listOf(FakeInput.Paste("later", false)), pastes)
    }

    @Test
    fun cancelGivesTheTextUp() {
        compose("never mind")
        compose.onNodeWithText("Cancel").performClick()
        waitFor { !shows("Text for docs-site") }
        openCompose()
        insert.assertIsNotEnabled()
        assertEquals(emptyList<FakeInput.Paste>(), pastes)
    }

    @Test
    fun aYesAfterThePaneWentPastesIntoNoOtherPane() {
        compose("one\ntwo")
        insert.performClick()
        waitFor { shows("Paste") }
        test.core.emit(MobileEvent.SessionLayout("m1", "s1", RemoteLayout(listOf("P2"), "P2", "vertical", true)))
        waitFor { shows("Written for another pane. Go back to that pane to insert it.") && p2 in test.core.shownPanes }
        compose.onNodeWithText("Paste").performClick()
        waitFor { !shows("Paste") }
        compose.onNode(hasSetTextAction() and hasText("one\ntwo")).assertExists()
        assertEquals(emptyList<FakeInput>(), panes.getValue("P2").inputs.filterIsInstance<FakeInput.Paste>())
        assertEquals(listOf(FakeInput.Paste("one\ntwo", false)), pastes)
    }

    @Test
    fun textPastTheLimitSaysSoAndKeepsWhatWasThere() {
        compose("kept")
        val field = compose.onNode(hasSetTextAction() and hasText("kept"))
        field.performTextReplacement("x".repeat(DRAFT_CHARS + 1))
        waitFor { shows("That makes the text too long. It stays as it was.") }
        field.performTextReplacement("kept too")
        waitFor { !shows("That makes the text too long. It stays as it was.") }
        insert.performClick()
        waitFor { pastes.isNotEmpty() }
        assertEquals("kept too", pastes.single().text)
    }

    @Test
    fun textPastTheLimitSaysSoWhileThePaneTakesNoText() {
        compose("kept")
        test.core.emit(MobileEvent.PaneNotice(p1, PaneNotice.Reconnecting("connection reset")))
        waitFor { shows("Typing is paused on this pane. Your text stays here.") }
        val field = compose.onNode(hasSetTextAction() and hasText("kept"))
        field.performTextReplacement("x".repeat(DRAFT_CHARS + 1))
        waitFor { shows("That makes the text too long. It stays as it was.") }
        field.performTextReplacement("kept too")
        waitFor { shows("Typing is paused on this pane. Your text stays here.") }
    }

    @Test
    fun halfOfAnEmojiGoesInAsAReplacementCharacter() {
        compose("a\uD83D")
        insert.performClick()
        waitFor { pastes.isNotEmpty() }
        assertEquals("a\uFFFD", pastes.single().text)
    }
}
