package com.nickalie.ngterm.android.ui.session

import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import com.nickalie.ngterm.android.ui.terminal.ComposeDrafts
import com.nickalie.ngterm.android.ui.terminal.KeyMapping
import com.nickalie.ngterm.android.ui.terminal.SAVED_CHARS
import com.nickalie.ngterm.android.ui.terminal.rememberComposeDrafts
import com.nickalie.ngterm.core.fake.FakeInput
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.PaneInputException
import com.nickalie.ngterm.core.ffi.PaneKeyAction
import com.nickalie.ngterm.core.ffi.PaneNotice
import com.nickalie.ngterm.core.ffi.RemoteLayout
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Compose text over an open session, to the pane it was written for. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "h500dp")
class ComposeSheetTest : SessionViewFixture() {
    private val pastes get() = panes.getValue("P1").inputs.filterIsInstance<FakeInput.Paste>()
    private val keys get() = panes.getValue("P1").inputs.filterIsInstance<FakeInput.Key>()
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
    fun aRotationKeepsATextTooLongForTheSavedState() {
        val restoration = StateRestorationTester(compose)
        openSession(restoration = restoration)
        waitFor { panes["P1"] != null }
        openCompose()
        val long = "word ".repeat(SAVED_CHARS / 5 + 1)
        editor.performTextReplacement(long)
        restoration.emulateSavedInstanceStateRestore()
        waitFor { shows("Text for docs-site") }
        insert.assertIsEnabled().performClick()
        waitFor { pastes.isNotEmpty() }
        assertEquals(long.length, pastes.single().text.length)
    }

    @Test
    fun aNewProcessTakesTheTextBackFromTheSavedState() {
        val restoration = StateRestorationTester(compose)
        var held = ComposeDrafts()
        restoration.setContent { rememberComposeDrafts(held) }
        held.write(p1, "a long answer")
        held = ComposeDrafts()
        restoration.emulateSavedInstanceStateRestore()
        assertEquals("a long answer", held.text(p1))
    }

    @Test
    fun anInsertLetsAOnceHeldCtrlGoBeforeTheNextKey() {
        openSession()
        waitFor { panes["P1"] != null }
        compose.onNodeWithContentDescription("Control").performClick()
        openCompose()
        editor.performTextInput("make test")
        insert.performClick()
        waitFor { !shows("Text for docs-site") }
        compose.onNodeWithContentDescription("Escape").performClick()
        waitFor { keys.isNotEmpty() }
        assertEquals(KeyMapping.named("escape", 0), keys.first { it.key.action != PaneKeyAction.RELEASE }.key)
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
}
