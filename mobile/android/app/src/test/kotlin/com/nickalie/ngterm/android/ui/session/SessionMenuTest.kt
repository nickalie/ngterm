package com.nickalie.ngterm.android.ui.session

import androidx.compose.runtime.Composable
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.LiveSession
import com.nickalie.ngterm.android.data.SessionKey
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.ffi.StreamState
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SessionMenuTest {
    @get:Rule
    val compose = createComposeRule()

    private fun session(ended: Boolean) =
        AttachedSession(
            SessionKey("m1", "s1"),
            "build-01",
            "build",
            null,
            null,
            Link.Connected,
            LiveSession(StreamState.Connected),
            ended = ended,
        )

    private fun openMenu(content: @Composable () -> Unit) {
        compose.setContent { NgtermTheme { content() } }
        compose.onNodeWithContentDescription("More options for build").performClick()
    }

    private fun assertLiveMenu() {
        compose.onNodeWithText("Duplicate session").assertExists()
        compose.onNodeWithText("Chat view").assertExists()
    }

    private fun assertEndedMenu() {
        compose.onNodeWithText("Detach").assertExists()
        compose.onNodeWithText("Duplicate session").assertDoesNotExist()
        compose.onNodeWithText("Chat view").assertDoesNotExist()
        compose.onNodeWithText("End session").assertExists()
    }

    @Composable
    private fun Bar(ended: Boolean) =
        SessionBar(session(ended), focused = null, onBack = null, onSelectPane = {}, onDetach = {}, onEnd = {})

    @Composable
    private fun Attached(ended: Boolean) =
        AttachedList(
            groups = listOf(AttachedGroup("m1", "build-01", listOf(session(ended)))),
            onOpen = {},
            onDetach = {},
            onEnd = {},
        )

    @Test
    fun aLiveSessionsMenuOffersDuplicateAndChatView() {
        openMenu { SessionMenu(name = "build", chatView = false, onDetach = {}, onChatView = {}, onEnd = {}) }
        assertLiveMenu()
    }

    @Test
    fun anEndedSessionsMenuHasNoDuplicateOrChatView() {
        openMenu {
            SessionMenu(name = "build", chatView = false, onDetach = {}, onChatView = {}, onEnd = {}, terminal = false)
        }
        assertEndedMenu()
    }

    @Test
    fun theBarsMenuOfALiveSessionOffersDuplicateAndChatView() {
        openMenu { Bar(ended = false) }
        assertLiveMenu()
    }

    @Test
    fun theBarsMenuOfAnEndedSessionHasNoDuplicateOrChatView() {
        openMenu { Bar(ended = true) }
        assertEndedMenu()
    }

    @Test
    fun theAttachedListsMenuOfALiveSessionOffersDuplicateAndChatView() {
        openMenu { Attached(ended = false) }
        assertLiveMenu()
    }

    @Test
    fun theAttachedListsMenuOfAnEndedSessionHasNoDuplicateOrChatView() {
        openMenu { Attached(ended = true) }
        assertEndedMenu()
    }
}
