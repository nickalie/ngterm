package com.nickalie.ngterm.android.ui.sessions

import android.os.ParcelFileDescriptor
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Surface
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.fakeSession
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * On a device: the rows of a headless machine's ended sessions, drawn alone. `kept` ended while its server scratch
 * runs: it says "Ended on build-01", and its tap and its menu's Attach ask to open it; its menu holds Attach, Rename
 * session and End session, with no Duplicate session or Chat view. `gone` ended with no scratch: it takes no tap, and
 * its menu holds only Rename session and End session. A real machine cannot give the first state (the loss of its
 * live-session server ends the scratch too), so the rows are drawn from the listing the core would send.
 * `SessionsFlowTest` drives the whole app over the fake core, up to the session view on the scratch.
 */
@RunWith(AndroidJUnit4::class)
class EndedScratchRowTest {
    @get:Rule
    val compose = createComposeRule()

    private val opened = mutableListOf<String>()

    private fun rows() {
        val actions =
            SessionActions(
                onBack = {},
                onNewSession = {},
                onRefresh = {},
                onConnect = {},
                onReviewHostKey = {},
                onOpenReadme = {},
                onOpen = { opened += it },
                onDetach = {},
                onEnd = {},
            )
        val sessions =
            listOf(
                fakeSession("kept").copy(ended = true, scratch = "S1", paneCount = 0u),
                fakeSession("gone").copy(ended = true, paneCount = 0u),
            )
        compose.setContent {
            NgtermTheme {
                Surface {
                    Column {
                        sessions.forEach { session ->
                            SessionEntry(
                                line = SessionLine(session, companionOf = null, attached = false, ending = false),
                                machine = MACHINE,
                                actions = actions,
                                onAskEnd = {},
                            )
                        }
                    }
                }
            }
        }
    }

    @Test
    fun anEndedRowWhoseScratchRunsSaysItEndedAndATapAsksToOpenIt() {
        rows()
        compose.onNode(hasText("kept") and hasContentDescription(ENDED)).assertExists()
        compose.onNodeWithText("kept").assertIsEnabled()
        screenshot("ended-scratch-row")
        compose.onNodeWithText("kept").performClick()
        compose.waitForIdle()
        assertEquals(listOf("kept"), opened)
    }

    @Test
    fun anEndedRowWhoseScratchRunsOffersAttachButNoDuplicateOrChatView() {
        rows()
        compose.onNodeWithContentDescription("More options for kept").performClick()
        compose.onNodeWithText("Attach").assertExists()
        compose.onNodeWithText("Rename session").assertExists()
        compose.onNodeWithText("End session").assertExists()
        compose.onNodeWithText("Duplicate session").assertDoesNotExist()
        compose.onNodeWithText("Chat view").assertDoesNotExist()
        screenshot("ended-scratch-row-menu")
        compose.onNodeWithText("Attach").performClick()
        compose.waitForIdle()
        assertEquals(listOf("kept"), opened)
    }

    @Test
    fun anEndedRowWithNoScratchTakesNoTapAndOffersNoAttach() {
        rows()
        compose.onNode(hasText("gone")).assertIsNotEnabled()
        compose.onNodeWithText("gone").performClick()
        compose.waitForIdle()
        assertEquals(emptyList<String>(), opened)
        compose.onNodeWithContentDescription("More options for gone").performClick()
        compose.onNodeWithText("Rename session").assertExists()
        compose.onNodeWithText("End session").assertExists()
        compose.onNodeWithText("Attach").assertDoesNotExist()
        compose.onNodeWithText("Duplicate session").assertDoesNotExist()
        compose.onNodeWithText("Chat view").assertDoesNotExist()
        screenshot("ended-row-menu")
    }

    private fun screenshot(name: String) {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        ParcelFileDescriptor
            .AutoCloseInputStream(automation.executeShellCommand("mkdir -p $EVIDENCE_DIR"))
            .use { it.readBytes() }
        ParcelFileDescriptor
            .AutoCloseInputStream(automation.executeShellCommand("screencap -p $EVIDENCE_DIR/$name.png"))
            .use { it.readBytes() }
    }

    private companion object {
        const val MACHINE = "build-01"
        const val ENDED = "Ended on build-01"
        const val EVIDENCE_DIR = "/data/local/tmp/ngterm-qa"
    }
}
