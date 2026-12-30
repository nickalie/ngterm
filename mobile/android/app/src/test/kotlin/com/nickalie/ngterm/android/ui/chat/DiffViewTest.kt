package com.nickalie.ngterm.android.ui.chat

import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class DiffViewTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun aLongDiffSaysHowManyLinesItDoesNotShow() {
        val diff = (1..DIFF_LINE_LIMIT + 3).joinToString("\n") { "+line $it" }
        compose.setContent { NgtermTheme { DiffView(diff) } }
        compose.onNodeWithText("+line $DIFF_LINE_LIMIT", substring = true).assertExists()
        compose.onNodeWithText("+line ${DIFF_LINE_LIMIT + 1}", substring = true).assertDoesNotExist()
        compose.onNodeWithText("3 more lines, not shown").assertExists()
    }
}
