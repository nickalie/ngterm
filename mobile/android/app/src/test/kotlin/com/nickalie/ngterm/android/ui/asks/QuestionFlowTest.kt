package com.nickalie.ngterm.android.ui.asks

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import com.nickalie.ngterm.android.TestGraph
import com.nickalie.ngterm.android.awaitStore
import com.nickalie.ngterm.android.awaitText
import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.android.ui.NavLayout
import com.nickalie.ngterm.android.ui.NgtermApp
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.AskReply
import com.nickalie.ngterm.core.ffi.HeldQuestion
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.RemoteSession
import kotlinx.coroutines.CompletableDeferred
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** A held question from the lists to its answer, with its session never attached. */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h1400dp")
class QuestionFlowTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val dir = TemporaryFolder()

    private lateinit var test: TestGraph
    private lateinit var asking: RemoteSession

    @Before
    fun setUp() {
        test = TestGraph(dir.root)
        val held = HeldQuestion(InputAsk, "P1", test.wallClock + 240_000, "Two drafts are ready.")
        asking = fakeSession("s1", name = "docs-site").copy(status = "blocked", question = held)
        test.core.sessions["m1"] = mutableListOf(asking, fakeSession("s2", name = "shell"))
        test.seedMachine(testMachine(keyId = test.seedKey().id))
        compose.setContent {
            NgtermTheme { NgtermApp(graph = test.graph, coreVersion = "1.2.3", layout = NavLayout.Bar) }
        }
        compose.awaitText("Needs you")
    }

    @After
    fun tearDown() = test.close()

    private fun tap(text: String) = compose.onNodeWithText(text).performScrollTo().performClick()

    private fun answers() = test.core.calls.filter { it.method == "answerQuestion" }

    private fun openFromHome() {
        compose.onNodeWithContentDescription("Asks: ${InputAsk.title}").performClick()
        compose.awaitText("From docs-site")
    }

    @Test
    fun aQuestionIsAnsweredFromTheHomeWithoutItsPane() {
        openFromHome()
        compose.onNodeWithText("Two drafts are ready.").assertExists()
        compose.onNodeWithText("Goes back to the terminal in 4 min").assertExists()
        compose.onNode(hasSetTextAction() and hasText(InputAsk.input?.value.orEmpty())).performTextInput("ship it ")
        tap(InputAsk.buttons.first { it.id == InputAsk.defaultId }.label)
        compose.awaitStore { answers().isNotEmpty() }
        val reply = answers().single().args.last() as AskReply
        assertTrue(reply.text.orEmpty(), "ship it " in reply.text.orEmpty())
        assertTrue(
            test.connections.attached.value
                .isEmpty(),
        )
    }

    @Test
    fun aFailedAnswerKeepsWhatWasTyped() {
        openFromHome()
        compose.onNode(hasSetTextAction() and hasText(InputAsk.input?.value.orEmpty())).performTextInput("ship it ")
        test.core.failNext("answerQuestion", MobileException.Remote("busy"))
        val button = InputAsk.buttons.first { it.id == InputAsk.defaultId }.label
        tap(button)
        compose.awaitText("Your answer wasn't taken. Busy. Try again.")
        tap(button)
        compose.awaitStore { answers().size == 2 }
        assertEquals(answers().first().args, answers().last().args)
    }

    @Test
    fun anAnswerUnderWayIsSentOnce() {
        val gate = CompletableDeferred<Unit>()
        test.core.holds["answerQuestion"] = gate
        openFromHome()
        val button = InputAsk.buttons.first { it.id == InputAsk.defaultId }.label
        tap(button)
        compose.awaitText("Sending your answer")
        compose.onNodeWithText(button).assertIsNotEnabled()
        gate.complete(Unit)
        compose.awaitStore { compose.onAllNodes(hasText("From docs-site")).fetchSemanticsNodes().isEmpty() }
        assertEquals(1, answers().size)
    }

    @Test
    fun theLastMinuteCountsInSeconds() {
        test.wallClock += 200_000
        openFromHome()
        compose.onNodeWithText("Goes back to the terminal in 40 s").assertExists()
    }

    @Test
    fun aQuestionOnAMachinesListOpensFromItsRow() {
        compose.onAllNodesWithText("build-01")[1].performScrollTo().performClick()
        compose.awaitText("On build-01")
        openFromHome()
        tap("Open session")
        compose.awaitStore { test.connections.attached.value["m1"] == setOf("s1") }
    }

    @Test
    fun aQuestionAnsweredElsewhereSaysSo() {
        openFromHome()
        compose.runOnIdle {
            test.core.emit(MobileEvent.Tree("m1", listOf(asking.copy(question = null, status = null)), null))
        }
        compose.awaitText("This question no longer waits here.", substring = true)
        tap("Close")
        compose.awaitStore { compose.onAllNodes(hasText("Needs you")).fetchSemanticsNodes().isEmpty() }
    }

    @Test
    fun aBlockedSessionWithNoQuestionOpens() {
        compose.runOnIdle {
            test.core.sessions["m1"] = mutableListOf(asking.copy(question = null))
            test.core.emit(MobileEvent.Tree("m1", listOf(asking.copy(question = null)), null))
        }
        compose.awaitStore {
            compose.onAllNodes(hasText(InputAsk.title)).fetchSemanticsNodes().isEmpty()
        }
        tap("docs-site")
        compose.awaitStore { test.connections.attached.value["m1"] == setOf("s1") }
    }
}
