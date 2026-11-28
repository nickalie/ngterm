package com.nickalie.ngterm.android.ui.session

import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SessionMenuTest {
    @get:Rule
    val compose = createComposeRule()

    private fun openMenu(ended: Boolean) {
        compose.setContent {
            NgtermTheme {
                SessionMenu(name = "build", chatView = false, onDetach = {}, onChatView = {}, onEnd = {}, ended = ended)
            }
        }
        compose.onNodeWithContentDescription("More options for build").performClick()
    }

    @Test
    fun aLiveSessionsMenuOffersDuplicateAndChatView() {
        openMenu(ended = false)
        compose.onNodeWithText("Duplicate session").assertExists()
        compose.onNodeWithText("Chat view").assertExists()
    }

    @Test
    fun anEndedSessionsMenuHasNoDuplicateOrChatView() {
        openMenu(ended = true)
        compose.onNodeWithText("Detach").assertExists()
        compose.onNodeWithText("Duplicate session").assertDoesNotExist()
        compose.onNodeWithText("Chat view").assertDoesNotExist()
        compose.onNodeWithText("End session").assertExists()
    }
}
