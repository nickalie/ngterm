package com.nickalie.ngterm.android.ui

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import com.nickalie.ngterm.android.TestGraph
import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.android.ui.pairing.PairingRoute
import com.nickalie.ngterm.android.ui.sessions.SessionsRoute
import com.nickalie.ngterm.android.ui.theme.NgtermTheme
import com.nickalie.ngterm.core.fake.fakeSession
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private const val WAIT_MS = 10_000L

/**
 * Text typed faster than what it changes is computed: the view models run only when the test lets them ([settled]), and
 * each key comes before that.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp-mdpi")
class FastTypingTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val dir = TemporaryFolder()

    private val models = StandardTestDispatcher()
    private lateinit var test: TestGraph

    @Before
    fun setUp() {
        Dispatchers.setMain(models)
        test = TestGraph(dir.root)
        test.seedMachine(testMachine(keyId = test.seedKey().id))
        test.core.sessions["m1"] = mutableListOf(fakeSession("s1", name = "worker"), fakeSession("s2", name = "docs"))
    }

    @After
    fun tearDown() {
        test.close()
        Dispatchers.resetMain()
    }

    private fun settled(check: () -> Boolean) =
        compose.waitUntil(WAIT_MS) {
            models.scheduler.runCurrent()
            check()
        }

    private fun shows(text: String) = compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()

    private fun SemanticsNodeInteraction.type(text: String) {
        text.forEach { performTextInput(it.toString()) }
        assert(hasText(text))
    }

    private val field get() = compose.onNode(hasSetTextAction())

    @Test
    fun aMachinesSearchKeepsEveryLetterAndTheListFollows() {
        test.connections.connect(testMachine().toCore())
        compose.setContent {
            NgtermTheme { SessionsRoute(test.graph, "m1", onBack = {}, onReviewHostKey = {}, onOpenSession = {}) }
        }
        settled { shows("docs") }
        field.type("work")
        settled { !shows("docs") && shows("worker") }
    }

    @Test
    fun theSearchOfTheAttachedSessionsKeepsEveryLetterAndTheListFollows() {
        compose.setContent {
            NgtermTheme { NgtermApp(graph = test.graph, coreVersion = "1.2.3", layout = NavLayout.Bar) }
        }
        settled { test.connections.trees.value["m1"] != null }
        runBlocking { listOf("s1", "s2").forEach { test.connections.attach("m1", it) } }
        settled { shows("Sessions") }
        compose.onNode(hasText("Sessions") and isSelectable()).performClick()
        settled { shows("docs") }
        field.type("work")
        settled { !shows("docs") && shows("worker") }
    }

    @Test
    fun theNameOfThisDeviceKeepsEveryLetter() {
        compose.setContent { NgtermTheme { PairingRoute(test.graph, onClose = {}, onManual = {}, onOpen = {}) } }
        settled { shows("Pixel-9") }
        field.performTextReplacement("")
        field.type("desk")
    }
}
