package com.nickalie.ngterm.android.ui.page

import android.content.Intent
import android.content.res.Configuration
import android.view.KeyEvent
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.withKeysDown
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.nickalie.ngterm.android.FakeBrowser
import com.nickalie.ngterm.android.awaitText
import com.nickalie.ngterm.android.ui.NavLayout
import com.nickalie.ngterm.android.ui.session.SessionViewFixture
import com.nickalie.ngterm.core.fake.FakeInput
import com.nickalie.ngterm.core.fake.fakePage
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.ChatBody
import com.nickalie.ngterm.core.ffi.ChatEvent
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageEnd
import com.nickalie.ngterm.core.ffi.PageLoad
import com.nickalie.ngterm.core.ffi.PageSessionState
import com.nickalie.ngterm.core.ffi.PaneKeyAction
import com.nickalie.ngterm.core.ffi.RemotePage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The pages in the app: over a session, over a pane, hidden, failed, and as a session of their own. */
@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PageViewTest : SessionViewFixture() {
    private val loaded = fakePage(load = PageLoad.Loaded)

    private fun emit(event: MobileEvent) {
        test.core.emit(event)
        compose.waitForIdle()
    }

    private fun open(page: RemotePage = loaded) = emit(MobileEvent.PageOpened(page, fakePageSetup()))

    private fun change(page: RemotePage) = emit(MobileEvent.PageChanged(page))

    private fun press(description: String) {
        compose.onNodeWithContentDescription(description).performClick()
        compose.waitForIdle()
    }

    private fun browser(id: String = "page-1"): FakeBrowser =
        test.browsers.made
            .getValue(id)

    private fun back() {
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    // what TalkBack finds of the terminals
    private fun readable() =
        compose
            .onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.SetText) or hasText("line 0", substring = true))
            .fetchSemanticsNodes()

    @Test
    fun aPageCoversItsSessionAndTheBarDoesWhatItSays() {
        openSession()
        open(loaded.copy(navigation = true, canGoBack = true, searchable = true, title = "The guide"))
        compose.onNodeWithTag("page-guide.html").assertExists()
        compose.onNodeWithText("The guide").assertExists()
        assertTrue(readable().isEmpty())
        assertNotNull(browser().view?.parent)
        press("Go back in the page")
        compose.onNodeWithContentDescription("Go back in the page").assertIsEnabled()
        compose.onNodeWithContentDescription("Go forward in the page").assertIsNotEnabled()
        press("Reload page")
        press("Find in page")
        assertEquals(listOf(PageCommand.Back, PageCommand.Reload), browser().commands)
        assertEquals(1, test.core.calls.count { it.method == "searchPage" })
        press("Close page")
        compose.onNodeWithTag("page-guide.html").assertDoesNotExist()
        assertTrue(browser().closed)
        assertFalse(shows("Nothing attached"))
    }

    @Test
    fun aPageWithNoNavigationAndNoSearchHasNoButtonsForThem() {
        openSession()
        open(loaded.copy(title = "guide.html"))
        for (absent in listOf("Go back in the page", "Go forward in the page", "Find in page")) {
            assertFalse(described(absent))
        }
        // a title that only repeats the name is not said twice
        assertEquals(
            1,
            compose
                .onAllNodes(
                    hasText("guide.html") and hasAnyAncestor(hasTestTag("page-bar")),
                ).fetchSemanticsNodes()
                .size,
        )
    }

    @Test
    fun aHiddenPageLeavesAStripThatShowsItAgain() {
        openSession()
        open()
        val view = browser().view
        press("Hide page")
        compose.onNodeWithText("guide.html is hidden").assertExists()
        compose.onNodeWithTag("page-guide.html").assertDoesNotExist()
        assertFalse(browser().closed)
        press("Show guide.html")
        compose.onNodeWithTag("page-guide.html").assertExists()
        assertSame(view, browser().view)
        assertNotNull(view?.parent)
    }

    // the split's panes side by side, with the input focus in the first
    private fun openSplit() {
        openSession()
        layout.value = NavLayout.Sidebar
        waitFor { panes["P1"] != null && panes["P2"] != null }
        compose.waitForIdle()
        compose.onAllNodesWithContentDescription("Terminal")[0].performClick()
        compose.waitForIdle()
    }

    private fun types() {
        panes.values.forEach { it.inputs.clear() }
        compose.onRoot().performKeyInput { pressKey(Key.A) }
        compose.waitForIdle()
    }

    private fun reached(pane: String) =
        panes
            .getValue(pane)
            .inputs
            .filterIsInstance<FakeInput.Key>()
            .filter { it.key.action != PaneKeyAction.RELEASE }
            .map { it.key.key }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun aPageOverOnePaneLeavesTheTypingToTheOther() {
        // a hardware keyboard attached and open, which Robolectric has no qualifier for
        compose.activity.resources.configuration.hardKeyboardHidden = Configuration.HARDKEYBOARDHIDDEN_NO
        openSplit()
        types()
        val typed = reached("P1")
        assertEquals(1, typed.size)
        open(loaded.copy(paneId = "P2"))
        compose.onNodeWithTag("page-guide.html").assertExists()
        assertEquals("the terminal beside the page", 1, readable().size)
        types()
        assertEquals(typed, reached("P1"))
        assertEquals(emptyList<String>(), reached("P2"))
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi")
    fun nothingTypedReachesThePaneUnderAPage() {
        openSplit()
        open(loaded.copy(paneId = "P1"))
        compose.onNodeWithTag("page-guide.html").assertExists()
        types()
        press("Escape")
        assertEquals(emptyList<String>(), reached("P1") + reached("P2"))
        press("Close page")
        compose.onNodeWithTag("page-guide.html").assertDoesNotExist()
        press("Escape")
        assertEquals(listOf("escape"), reached("P1"))
    }

    // P1 of the split shows its chat, with "a" typed into its prompt on a hardware keyboard
    private fun openAChatWithADraft() {
        compose.activity.resources.configuration.hardKeyboardHidden = Configuration.HARDKEYBOARDHIDDEN_NO
        openSplit()
        emit(MobileEvent.PaneAgent("m1", "s1", "P1", "claude", "c1"))
        val conversation = ChatBody.Conversation("claude", "c1", null, null)
        val chat = listOf(conversation, ChatBody.Live).mapIndexed { at, body -> ChatEvent("e$at", 0u, null, body) }
        emit(MobileEvent.Chat(p1, chat))
        compose.onNodeWithContentDescription("Chat with Claude Code").assertExists()
        types()
        compose.onNodeWithText("a").assertExists()
    }

    private fun pressTab() {
        compose.onRoot().performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun nothingTypedReachesTheChatUnderAPage() {
        openAChatWithADraft()
        open(loaded.copy(paneId = "P1"))
        types()
        assertEquals(emptyList<String>(), reached("P1") + reached("P2"))
        press("Close page")
        compose.onNodeWithText("a").assertExists()
        types()
        compose.onNodeWithText("aa").assertExists()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun theTabKeyGoesPastTheChatUnderAPageToThePaneBesideIt() {
        openAChatWithADraft()
        open(loaded.copy(paneId = "P1"))
        pressTab()
        types()
        assertEquals(emptyList<String>(), reached("P1"))
        assertEquals(listOf("key_a"), reached("P2"))
        press("Close page")
        compose.onNodeWithText("a").assertExists()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun nothingTypedReachesTheChatUnderAPageOfTheWholeSession() {
        openAChatWithADraft()
        open()
        types()
        assertEquals(emptyList<String>(), reached("P1") + reached("P2"))
        pressTab()
        types()
        assertEquals(emptyList<String>(), reached("P1") + reached("P2"))
        press("Close page")
        compose.onNodeWithText("a").assertExists()
        // the Tab key selected no other pane under the page: the typing goes on where it was
        types()
        assertEquals(emptyList<String>(), reached("P1") + reached("P2"))
        compose.onNodeWithText("aa").assertExists()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun theTypingGoesOnWhereItWasWhenAPageOfTheWholeSessionCloses() {
        openAChatWithADraft()
        open()
        press("Close page")
        types()
        compose.onNodeWithText("aa").assertExists()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun theTabKeyUnderAPageOfTheWholeSessionSelectsNoOtherChat() {
        openAChatWithADraft()
        emit(MobileEvent.PaneAgent("m1", "s1", "P2", "claude", "c2"))
        emit(MobileEvent.Chat(p2, listOf(ChatEvent("e0", 0u, null, ChatBody.Live))))
        open()
        pressTab()
        press("Close page")
        types()
        compose.onNodeWithText("aa").assertExists()
    }

    // the chord to the next pane ([forward]) or the previous one
    private fun chord(forward: Boolean) {
        compose.onRoot().performKeyInput {
            withKeysDown(listOf(Key.CtrlLeft, Key.ShiftLeft)) {
                pressKey(if (forward) Key.DirectionRight else Key.DirectionLeft)
            }
        }
        compose.waitForIdle()
    }

    private fun openSplitWithAKeyboard() {
        compose.activity.resources.configuration.hardKeyboardHidden = Configuration.HARDKEYBOARDHIDDEN_NO
        openSplit()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun aChordUnderAPageOfTheWholeSessionSelectsNoOtherPane() {
        openSplitWithAKeyboard()
        open()
        chord(forward = true)
        compose.onNodeWithContentDescription("Pane 2 of 2").assertIsNotEnabled().performClick()
        compose.onNodeWithContentDescription("Pane 1 of 2").assertIsSelected()
        press("Close page")
        types()
        assertEquals(listOf("key_a"), reached("P1"))
        chord(forward = true)
        types()
        assertEquals(listOf("key_a"), reached("P2"))
    }

    // the chord to the next pane as the system hands it to the activity: with no view focused, nothing in it moves
    private fun systemChord() {
        val held = KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON or KeyEvent.META_SHIFT_ON
        compose.runOnUiThread {
            for (action in listOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP)) {
                compose.activity.dispatchKeyEvent(KeyEvent(0, 0, action, KeyEvent.KEYCODE_DPAD_RIGHT, 0, held))
            }
        }
        compose.waitForIdle()
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun theChordsWorkAgainWhenAPageOfTheWholeSessionClosesOverAPageOfAPane() {
        // as after a tap: a view that loses the focus does not take it back
        InstrumentationRegistry.getInstrumentation().setInTouchMode(true)
        openSplitWithAKeyboard()
        open(loaded.copy(paneId = "P1"))
        open(loaded.copy(id = "over", name = "over"))
        systemChord()
        compose.onNodeWithContentDescription("Pane 1 of 2").assertIsSelected()
        emit(MobileEvent.PageClosed("m1", "s1", "over", PageEnd.TAKEN_BACK))
        systemChord()
        types()
        assertEquals(listOf("key_a"), reached("P2"))
    }

    @Test
    @Config(qualifiers = "w1000dp-h800dp-mdpi-qwerty")
    fun aChatSelectedUnderAPageTakesNothingTyped() {
        compose.activity.resources.configuration.hardKeyboardHidden = Configuration.HARDKEYBOARDHIDDEN_NO
        openSplit()
        emit(MobileEvent.PaneAgent("m1", "s1", "P2", "claude", "c1"))
        open(loaded.copy(paneId = "P2"))
        compose.onNodeWithContentDescription("Pane 2 of 2").performClick()
        compose.waitForIdle()
        types()
        assertEquals(emptyList<String>(), reached("P1") + reached("P2"))
        press("Close page")
        compose.onNodeWithText("Prompt, or / for commands").assertExists()
        types()
        compose.onNodeWithText("a").assertExists()
    }

    @Test
    fun backStepsBackInThePageBeforeItLeavesTheSession() {
        openSession()
        open(loaded.copy(navigation = true, canGoBack = true))
        back()
        assertEquals(listOf<PageCommand>(PageCommand.Back), browser().commands)
        change(loaded.copy(navigation = true))
        back()
        compose.awaitText("docs-site")
        compose.onNodeWithTag("page-guide.html").assertDoesNotExist()
        // the page stays loaded for when the session is opened again
        assertFalse(browser().closed)
        assertNull(browser().view?.parent)
    }

    @Test
    fun aPageThatDoesNotLoadSaysWhyAndRetries() {
        openSession()
        open(fakePage())
        compose.onNodeWithText("Loading guide.html").assertExists()
        change(fakePage(load = PageLoad.Failed("no such file")))
        compose.onNodeWithText("guide.html couldn't be loaded").assertExists()
        compose.onNodeWithText("No such file.").assertExists()
        compose.onNodeWithText("Retry").performClick()
        compose.waitForIdle()
        assertEquals(listOf<PageCommand>(PageCommand.Reload), browser().commands)
        // a load that failed over content that is still there leaves it
        change(loaded.copy(load = PageLoad.Failed("no such file")))
        compose.onNodeWithText("The page couldn't be loaded").assertExists()
        compose.onNodeWithText("Retry").performClick()
        compose.waitForIdle()
        assertEquals(2, browser().commands.size)
        // a refused file is asked for again, and the page that shows stays as it is
        browser().refused = true
        compose.onNodeWithText("Retry").performClick()
        compose.waitForIdle()
        assertEquals(1, browser().retries)
        assertEquals(2, browser().commands.size)
        press("Reload page")
        assertEquals("the bar loads what shows", 3, browser().commands.size)
        compose.runOnUiThread { browser().host.broken(true) }
        compose.onNodeWithText("guide.html couldn't be loaded").assertExists()
    }

    @Test
    fun anOfferedAddressOpensOnlyWhenTheUserSaysSo() {
        openSession()
        open()
        val opened = shadowOf(compose.activity)
        generateSequence { opened.nextStartedActivity }.count()
        compose.runOnUiThread { browser().host.offer("https://example.com/") }
        compose.onNodeWithText("https://example.com/").assertExists()
        assertNull(opened.nextStartedActivity)
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForIdle()
        assertFalse(shows("Open in the browser?"))
        assertNull(opened.nextStartedActivity)
        compose.runOnUiThread { browser().host.offer("https://example.com/") }
        compose.onNodeWithText("Open").performClick()
        compose.waitForIdle()
        val sent = checkNotNull(opened.nextStartedActivity)
        assertEquals("https://example.com/", sent.dataString)
        assertTrue(Intent.CATEGORY_APP_BROWSER in checkNotNull(sent.selector).categories)
        assertFalse(shows("Open in the browser?"))
    }

    @Test
    fun aPageThatAsksForFilesSaysThatItGetsNone() {
        openSession()
        open(loaded.copy(wantsFiles = true))
        compose.onNodeWithText("This page asks for files").assertExists()
        press("Dismiss")
        assertFalse(shows("This page asks for files"))
        change(loaded.copy(wantsFiles = true, title = "b"))
        assertFalse(shows("This page asks for files"))
    }

    @Test
    fun aDownloadOfAPageThatShowsIsRefusedInWords() {
        openSession()
        open()
        compose.runOnUiThread { browser().host.downloadRefused() }
        compose.onNodeWithText("The download was refused").assertExists()
        press("Dismiss")
        assertFalse(shows("The download was refused"))
        compose.onNodeWithTag("page-guide.html").assertExists()
    }

    @Test
    fun aPageSessionOpensReconnectsAndIsLeft() {
        openSession()
        val rows = listOf(fakeSession("s1", name = "docs-site"), fakeSession("s3", name = "docs").copy(page = "url"))
        test.core.sessions["m1"] = rows.toMutableList()
        emit(MobileEvent.Tree("m1", rows, null))
        back()
        compose.onNodeWithText("Machines").performClick()
        compose.awaitText("build-01")
        compose.onNodeWithText("build-01").performClick()
        compose.awaitText("docs")
        compose.onNodeWithText("docs").performClick()
        compose.awaitText("Opening docs")
        compose.onNodeWithText("Reading this page from build-01.").assertExists()
        val page = fakePage("docs", sessionId = "s3", isSession = true, name = "docs", load = PageLoad.Loaded)
        open(page)
        emit(MobileEvent.PageSession("m1", "s3", PageSessionState.Live))
        compose.onNodeWithTag("page-docs").assertExists()
        assertFalse(described("Hide page"))
        emit(MobileEvent.PageSession("m1", "s3", PageSessionState.Reconnecting))
        compose.onNodeWithText("Connection to build-01 lost").assertExists()
        compose.onNodeWithTag("page-docs").assertExists()
        emit(MobileEvent.PageSession("m1", "s3", PageSessionState.Live))
        assertFalse(shows("Connection to build-01 lost"))
        press("Close page")
        compose.onNodeWithTag("page-docs").assertDoesNotExist()
        assertEquals(1, test.core.calls.count { it.method == "closePageSession" })
        // the session that was attached is still in the list
        compose.awaitText("docs-site")
    }

    @Test
    fun aPageSessionThatIsRefusedOrGoneSaysSo() {
        openSession()
        val rows = listOf(fakeSession("s1", name = "docs-site"), fakeSession("s3", name = "docs").copy(page = "url"))
        test.core.sessions["m1"] = rows.toMutableList()
        emit(MobileEvent.Tree("m1", rows, null))
        back()
        compose.onNodeWithText("Machines").performClick()
        compose.awaitText("build-01")
        compose.onNodeWithText("build-01").performClick()
        compose.awaitText("docs")
        compose.onNodeWithText("docs").performClick()
        compose.awaitText("Opening docs")
        emit(MobileEvent.PageSession("m1", "s3", PageSessionState.Failed("the machine did not answer in time")))
        compose.onNodeWithText("docs couldn't be opened").assertExists()
        compose.onNodeWithText("Retry").performClick()
        compose.awaitText("Opening docs")
        assertEquals(2, test.core.calls.count { it.method == "openPageSession" })
        open(fakePage("docs", sessionId = "s3", isSession = true, name = "docs"))
        emit(MobileEvent.PageClosed("m1", "s3", "docs", PageEnd.TAKEN_BACK))
        compose.onNodeWithText("docs is gone").assertExists()
        compose.onNodeWithText("Close").performClick()
        compose.awaitText("docs-site")
        assertFalse(shows("docs is gone"))
    }

    @Test
    fun aScreenReaderHearsThePageAsAPlaceOfItsOwn() {
        openSession()
        open()
        val pane =
            compose
                .onNodeWithTag("page-guide.html")
                .fetchSemanticsNode()
                .config
                .getOrNull(SemanticsProperties.PaneTitle)
        assertEquals("Page guide.html", pane)
        assertTrue(compose.onAllNodes(hasContentDescription("Hide page")).fetchSemanticsNodes().size == 1)
    }
}
