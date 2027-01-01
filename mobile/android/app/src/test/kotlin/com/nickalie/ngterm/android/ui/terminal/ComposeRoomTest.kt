package com.nickalie.ngterm.android.ui.terminal

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.FakeInput
import com.nickalie.ngterm.core.ffi.PaneRef
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import kotlin.coroutines.EmptyCoroutineContext

/** Insert stays in reach where the window has little room: as high as a phone on its side leaves over its keyboard. */
@RunWith(RobolectricTestRunner::class)
class ComposeRoomTest {
    @get:Rule
    val compose = createComposeRule()

    private fun insertsWithNoScroll(text: String) {
        val pane = PaneRef("m1", "s1", "P1")
        val drafts = ComposeDrafts().apply { write(pane, text) }
        val terminal = SelectingPane()
        compose.setContent {
            NgtermTheme {
                val state = TerminalState(terminal, EmptyCoroutineContext)
                ComposeSheet(drafts, pane, shown = pane, state, session = "docs-site", onInsert = {})
            }
        }
        compose.onNode(hasSetTextAction()).assertIsDisplayed()
        compose.onNodeWithText("Cancel").assertIsDisplayed()
        compose.onNodeWithText("Insert").assertIsDisplayed().performClick()
        compose.waitForIdle()
        assertEquals(listOf(FakeInput.Paste(text, false)), terminal.inputs.filterIsInstance<FakeInput.Paste>())
    }

    @Test
    @Config(qualifiers = "w891dp-h190dp-land")
    fun onAPhoneOnItsSideOverTheKeyboard() = insertsWithNoScroll("one two")

    @Test
    @Config(qualifiers = "w411dp-h500dp")
    fun withALargeFont() {
        RuntimeEnvironment.setFontScale(2f)
        insertsWithNoScroll("one two")
    }
}
