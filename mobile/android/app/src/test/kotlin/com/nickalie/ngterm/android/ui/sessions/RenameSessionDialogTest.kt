package com.nickalie.ngterm.android.ui.sessions

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performTextReplacement
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** The dialog that renames a session, or the row of a page session, on its machine. */
@RunWith(AndroidJUnit4::class)
class RenameSessionDialogTest {
    @get:Rule
    val compose = createComposeRule()

    private val renamed = mutableListOf<String>()
    private var state by mutableStateOf(RenameState("s1", "docs"))
    private var cancelled = 0

    private fun show() =
        compose.setContent { NgtermTheme { RenameSessionDialog(state, renamed::add, { cancelled++ }) } }

    @Test
    fun aRenameThatRunsHoldsTheDialogAndAFailureLetsItTryAgain() {
        show()
        compose.onNodeWithText("Name").performTextReplacement("guide")
        compose.onNodeWithText("Rename").performClick()
        assertEquals(listOf("guide"), renamed)

        state = state.copy(running = true)
        compose.onNodeWithText("Renaming").assertIsNotEnabled()
        compose.onNodeWithText("guide").assertIsNotEnabled()

        state = state.copy(running = false, failed = "build-01 did not answer")
        compose.onNodeWithText("build-01 did not answer").assertExists()
        compose.onNodeWithText("guide").assertIsEnabled().performImeAction()
        assertEquals(listOf("guide", "guide"), renamed)
    }

    @Test
    fun aBlankNameIsNoNameAndCancelLeavesTheOldOne() {
        show()
        compose.onNodeWithText("Name").performTextReplacement(" ")
        compose.onNodeWithText("Rename").assertIsNotEnabled()
        compose.onNodeWithText("Name").performImeAction()
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(emptyList<String>(), renamed)
        assertEquals(1, cancelled)
    }
}
