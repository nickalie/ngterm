package com.nickalie.ngterm.android.data

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import com.nickalie.ngterm.android.FakeBrowsers
import com.nickalie.ngterm.android.ui.page.PageActions
import com.nickalie.ngterm.android.ui.page.pageTheme
import com.nickalie.ngterm.android.ui.theme.CopperTerminal
import com.nickalie.ngterm.android.ui.theme.DraftingTerminal
import com.nickalie.ngterm.core.fake.FakeCall
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakePage
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.fake.fakePeerCapabilities
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageEnd
import com.nickalie.ngterm.core.ffi.PageSessionState
import com.nickalie.ngterm.core.ffi.PageTheme
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.RemotePage
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The pages that a machine opens over a session and its panes, and the page sessions that the user opens: where each
 * shows, what the bar does, and how one goes.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PagesTest {
    private val machine = Machine("m1", "build-01", "build-01.lan", 22u, "nick", "k1")
    private val key = SessionKey("m1", "s1")
    private val docs = SessionKey("m1", "s3")
    private val browsers = FakeBrowsers()
    private lateinit var core: FakeMobileCore
    private lateinit var connections: Connections
    private lateinit var pages: Pages

    // build-01 connected with s1 attached, and the page session s3 listed
    private fun world(test: TestScope.() -> Unit) =
        runTest {
            val scope = backgroundScope
            connections =
                Connections(scope, { 0L }, ::fakePeerCapabilities) { sink -> FakeMobileCore(sink).also { core = it } }
            pages = Pages(scope, connections, browsers)
            pages.showPages()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"), fakeSession("s3", "docs").copy(page = "url"))
            connections.connect(machine)
            runCurrent()
            connections.attach("m1", "s1")
            runCurrent()
            test()
        }

    private fun TestScope.emit(event: MobileEvent) {
        core.emit(event)
        runCurrent()
    }

    private fun TestScope.open(page: RemotePage) = emit(MobileEvent.PageOpened(page, fakePageSetup()))

    private fun TestScope.tell(state: PageSessionState) = emit(MobileEvent.PageSession("m1", "s3", state))

    // the page session s3 opened by the user, its page here
    private fun TestScope.arrive() {
        pages.open(docs)
        runCurrent()
        open(fakePage("docs", sessionId = "s3", isSession = true, name = "docs"))
        tell(PageSessionState.Live)
    }

    private fun over() = checkNotNull(pages.state.value.over(key))

    private fun life() = pages.state.value.sessions[docs]

    private fun sessionCalls() = core.calls.map { it.method }.filter { it.endsWith("PageSession") }

    @Test
    fun theCoreHearsThatTheAppShowsPages() = world { assertTrue(FakeCall("showPages", listOf(true)) in core.calls) }

    @Test
    fun aPageCoversItsSessionOrItsOnePaneAndTheNewestIsOnTop() =
        world {
            open(fakePage("whole"))
            open(fakePage("pane", paneId = "P1"))
            assertEquals("whole", over().id)
            assertEquals(
                "pane",
                pages.state.value
                    .over(PaneRef("m1", "s1", "P1"))
                    ?.id,
            )
            assertNull(pages.state.value.over(PaneRef("m1", "s1", "P2")))
            open(fakePage("newer"))
            assertEquals("newer", over().id)
            assertNull(pages.state.value.over(SessionKey("m1", "s2")))
        }

    @Test
    fun aHiddenPageLeavesItsPlaceKeepsItsWebViewAndShowsAgain() =
        world {
            open(fakePage())
            pages.hide(over(), true)
            runCurrent()
            assertNull(pages.state.value.over(key))
            val hidden =
                pages.state.value
                    .hidden(key)
                    .single()
            assertFalse(browsers.made.getValue("page-1").closed)
            pages.hide(hidden, false)
            runCurrent()
            assertEquals("page-1", over().id)
            assertEquals(emptyList<OpenPage>(), pages.state.value.hidden(key))
        }

    @Test
    fun theBarsButtonsReachThePagesWebViewThroughTheCore() =
        world {
            open(fakePage().copy(navigation = true, canGoBack = true, canGoForward = true))
            pages.navigate(over(), forward = false)
            pages.navigate(over(), forward = true)
            pages.reload(over())
            pages.search(over())
            runCurrent()
            assertEquals(
                listOf(PageCommand.Back, PageCommand.Forward, PageCommand.Reload),
                browsers.made.getValue("page-1").commands,
            )
            assertTrue(FakeCall("searchPage", listOf("page-1")) in core.calls)
        }

    @Test
    fun aPageClosedHereIsClosedOnItsMachineAndItsWebViewEnds() =
        world {
            open(fakePage())
            PageActions.of(pages).onClose(over())
            runCurrent()
            assertTrue(FakeCall("closePage", listOf("page-1")) in core.calls)
            assertEquals(emptyList<OpenPage>(), pages.state.value.pages)
            assertTrue(browsers.made.getValue("page-1").closed)
        }

    @Test
    fun aPageThatClosesItselfGoesAsWithTheBarsClose() =
        world {
            open(fakePage())
            val host = browsers.made.getValue("page-1").host
            host.close()
            runCurrent()
            assertTrue(FakeCall("closePage", listOf("page-1")) in core.calls)
            assertEquals(emptyList<OpenPage>(), pages.state.value.pages)
            // its last words come too late
            host.close()
            host.offer("https://example.com/")
            assertEquals(1, core.calls.count { it.method == "closePage" })
        }

    @Test
    fun aPageItsMachineTakesBackGoesAndSoDoesOneWhoseConnectionWasLost() =
        world {
            for (end in listOf(PageEnd.TAKEN_BACK, PageEnd.LOST)) {
                open(fakePage())
                emit(MobileEvent.PageClosed("m1", "s1", "page-1", end))
                assertEquals(emptyList<OpenPage>(), pages.state.value.pages)
                assertTrue(browsers.made.getValue("page-1").closed)
                // the session under it stays
                assertEquals(setOf("s1"), connections.attached.value["m1"])
            }
        }

    @Test
    fun aDetachClosesThePagesOverTheSession() =
        world {
            open(fakePage())
            connections.detach("m1", "s1")
            runCurrent()
            assertEquals(emptyList<OpenPage>(), pages.state.value.pages)
            assertTrue(browsers.made.getValue("page-1").closed)
        }

    @Test
    fun aPageOpenedAnewTakesThePlaceOfTheOneBefore() =
        world {
            open(fakePage())
            val first = browsers.made.getValue("page-1")
            open(fakePage(name = "again.html"))
            assertTrue(first.closed)
            assertEquals("again.html", over().page.name)
            // what the core says of a page that is not here changes nothing
            emit(MobileEvent.PageChanged(fakePage("another")))
            emit(MobileEvent.PageCommand("another", PageCommand.Reload))
            emit(MobileEvent.PageClosed("m1", "s1", "another", PageEnd.CLOSED))
            assertEquals(1, pages.state.value.pages.size)
        }

    @Test
    fun whatTheUserAnsweredOrReadIsNotSaidAgain() =
        world {
            open(fakePage())
            val host = browsers.made.getValue("page-1").host
            host.offer("https://example.com/")
            assertEquals("https://example.com/", over().offer)
            pages.offerAnswered(over())
            assertNull(over().offer)
            pages.filesNoteRead(over())
            assertTrue(over().filesNoteRead)
            emit(MobileEvent.PageChanged(fakePage().copy(contentShown = true, background = "#ffffff")))
            assertTrue(over().filesNoteRead)
            assertTrue(over().shows)
            host.broken(true)
            assertFalse(over().shows)
            assertEquals(listOf(Color.White.toArgb()), browsers.made.getValue("page-1").grounds)
        }

    @Test
    fun thePagesTakeTheTerminalsColorsOnceForEachChange() =
        world {
            pages.wear(CopperTerminal.pageTheme())
            pages.wear(CopperTerminal.pageTheme())
            pages.wear(DraftingTerminal.pageTheme())
            val themes = core.calls.filter { it.method == "setPageTheme" }.map { it.args.single() as PageTheme }
            assertEquals(listOf("#1b2226", "#f6f8f8"), themes.map { it.background })
            assertEquals(listOf(true, false), themes.map { it.dark })
            assertEquals(16, themes.first().palette.size)
        }

    @Test
    fun aPageSessionIsHeldOnceAndLeft() =
        world {
            arrive()
            pages.open(docs)
            assertEquals(listOf("openPageSession"), sessionCalls())
            assertEquals(PageSessionLife.Live, life())
            assertEquals(
                "docs",
                pages.state.value
                    .of(docs)
                    ?.id,
            )
            assertNull(pages.state.value.over(docs))
            assertEquals(mapOf("m1" to setOf("s1", "s3")), pages.holding.value)
            pages.close(checkNotNull(pages.state.value.of(docs)))
            runCurrent()
            assertEquals(listOf("openPageSession", "closePageSession"), sessionCalls())
            assertEquals(PagesState(), pages.state.value)
            assertEquals(mapOf("m1" to setOf("s1")), pages.holding.value)
            pages.leave(docs)
            assertEquals(2, sessionCalls().size)
        }

    @Test
    fun aPageThatLostItsConnectionStaysAndIsLiveAgainOnceTheCoreHasItBack() =
        world {
            arrive()
            tell(PageSessionState.Reconnecting)
            assertEquals(PageSessionLife.Reconnecting, life())
            assertNotNull(pages.state.value.of(docs))
            assertTrue("s3" in pages.holding.value.getValue("m1"))
            tell(PageSessionState.Live)
            assertEquals(PageSessionLife.Live, life())
        }

    @Test
    fun aRefusedPageSessionSaysWhyAndIsOpenedAgain() =
        world {
            pages.open(docs)
            tell(PageSessionState.Failed("the machine did not answer in time"))
            assertEquals(PageSessionLife.Failed("the machine did not answer in time"), life())
            assertEquals(mapOf("m1" to setOf("s1")), pages.holding.value)
            pages.open(docs)
            runCurrent()
            assertEquals(PageSessionLife.Opening, life())
            assertEquals(2, sessionCalls().size)
        }

    @Test
    fun aPageSessionThatEndedOnItsMachineReadsGoneUntilItIsClosedHere() =
        world {
            arrive()
            emit(MobileEvent.PageClosed("m1", "s3", "docs", PageEnd.TAKEN_BACK))
            assertEquals(PageSessionLife.Gone, life())
            assertEquals(mapOf("m1" to setOf("s1")), pages.holding.value)
            pages.leave(docs)
            assertNull(life())
            // it is over at the core already
            assertEquals(listOf("openPageSession"), sessionCalls())
        }

    @Test
    fun whatTheCoreStillSaysOfAPageSessionLeftMeanwhileChangesNothing() =
        world {
            pages.open(docs)
            pages.leaveAll()
            tell(PageSessionState.Live)
            tell(PageSessionState.Failed("the machine closed the connection"))
            assertNull(life())
        }

    @Test
    fun aPageSessionWhosePageClosesItselfIsLeftAndStaysOnItsMachine() =
        world {
            arrive()
            browsers.made
                .getValue("docs")
                .host
                .close()
            runCurrent()
            assertEquals(listOf("openPageSession", "closePageSession"), sessionCalls())
            assertEquals(PagesState(), pages.state.value)
        }

    @Test
    fun aDisconnectAndAnEditOfWhereTheMachineIsLeaveItsPageSessions() =
        world {
            arrive()
            connections.disconnect("m1")
            runCurrent()
            assertEquals(PagesState(), pages.state.value)
            connections.connect(machine)
            runCurrent()
            arrive()
            connections.connect(machine.copy(host = "build-02.lan"))
            runCurrent()
            assertEquals(PagesState(), pages.state.value)
        }

    @Test
    fun aCoreThatStoppedIsNoFailure() =
        world {
            open(fakePage())
            core.failNext("closePage", MobileException.Stopped())
            pages.close(over())
            runCurrent()
            assertEquals("page-1", over().id)
        }
}
