package com.nickalie.ngterm.core.fake

import com.nickalie.ngterm.core.ffi.AgentCommand
import com.nickalie.ngterm.core.ffi.AgentCommandKind
import com.nickalie.ngterm.core.ffi.AskReply
import com.nickalie.ngterm.core.ffi.ChatBody
import com.nickalie.ngterm.core.ffi.ChatEvent
import com.nickalie.ngterm.core.ffi.EventSink
import com.nickalie.ngterm.core.ffi.HeldQuestion
import com.nickalie.ngterm.core.ffi.HostKeyStore
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.MachineState
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageEnd
import com.nickalie.ngterm.core.ffi.PageException
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageLoad
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageTarget
import com.nickalie.ngterm.core.ffi.PairingOutcome
import com.nickalie.ngterm.core.ffi.PairingRequest
import com.nickalie.ngterm.core.ffi.PairingStep
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.PaneSize
import com.nickalie.ngterm.core.ffi.PhoneDevice
import com.nickalie.ngterm.core.ffi.QuestionOutcome
import com.nickalie.ngterm.core.ffi.RemoteAsk
import com.nickalie.ngterm.core.ffi.RemoteAskButton
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Collections
import java.util.concurrent.Executors

@OptIn(ExperimentalCoroutinesApi::class)
class FakeMobileCoreTest {
    private val machine =
        Machine(
            id = "m1",
            label = "box",
            host = "box.example",
            port = 22u,
            user = "me",
            keyId = "k1",
        )

    @Test
    fun theConnectTimeoutIsTenUntilSetAndAValueOutOfBoundsSetsTen() {
        val core = FakeMobileCore()
        assertEquals(10u, core.connectTimeoutSecs())
        core.setConnectTimeoutSecs(30u)
        assertEquals(30u, core.connectTimeoutSecs())
        core.setConnectTimeoutSecs(0u)
        assertEquals(10u, core.connectTimeoutSecs())
        core.setConnectTimeoutSecs(300u)
        assertEquals(300u, core.connectTimeoutSecs())
        core.setConnectTimeoutSecs(301u)
        assertEquals(10u, core.connectTimeoutSecs())
        assertEquals(
            listOf(30u, 0u, 300u, 301u).map { FakeCall("setConnectTimeoutSecs", listOf(it)) },
            core.calls,
        )
    }

    @Test
    fun createListAndEndSessionsOnAConnectedMachine() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            val session = core.createSession("m1", "work")
            assertEquals("work", session.name)
            assertEquals(listOf(session), core.listSessions("m1"))
            core.endSession("m1", session.id)
            assertTrue(core.listSessions("m1").isEmpty())
            assertEquals(
                listOf(
                    MobileEvent.MachineState("m1", MachineState.Connected),
                    MobileEvent.Tree("m1", listOf(session), null),
                    MobileEvent.Tree("m1", listOf(session), null),
                    MobileEvent.Tree("m1", emptyList(), null),
                    MobileEvent.Tree("m1", emptyList(), null),
                ),
                events,
            )
            assertEquals(
                listOf("connect", "createSession", "listSessions", "endSession", "listSessions"),
                core.calls.map { it.method },
            )
        }

    @Test
    fun aListingAndAnEndCarryTheMachinesHint() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            core.hints["m1"] = "agterm on build-01 is not in Live sessions mode"
            val session = core.createSession("m1", "work")
            core.endSession("m1", session.id)
            assertEquals(
                listOf(
                    MobileEvent.Tree("m1", listOf(session), "agterm on build-01 is not in Live sessions mode"),
                    MobileEvent.Tree("m1", emptyList(), "agterm on build-01 is not in Live sessions mode"),
                ),
                events.filterIsInstance<MobileEvent.Tree>(),
            )
        }

    @Test
    fun connectReportsTheStateOnceAndDisconnectReportsNothing() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            core.connect(machine)
            core.disconnect("m1")
            assertEquals(listOf(MobileEvent.MachineState("m1", MachineState.Connected)), events)
        }

    @Test
    fun aBlankNameIsNone() =
        runTest {
            val core = FakeMobileCore()
            core.connect(machine)
            assertEquals("session 1", core.createSession("m1", " ").name)
        }

    @Test
    fun endingAnUnlistedSessionNeedsNoListingAndDeliversNoTree() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            events.clear()
            core.endSession("m1", "s1")
            assertTrue(core.sessions.getValue("m1").isEmpty())
            assertTrue(events.isEmpty())
        }

    @Test
    fun aDuplicateStandsRightAfterItsSourceOnItsOwnAndIsListed() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            core.sessions["m1"] =
                mutableListOf(fakeSession("p"), fakeSession("c", parent = "p"), fakeSession("q"))
            val copy = core.duplicateSession("m1", "c")
            assertEquals(null, copy.parent)
            assertEquals(listOf("p", "c", copy.id, "q"), core.listSessions("m1").map { it.id })
            assertEquals(MobileEvent.Tree("m1", core.listSessions("m1"), null), events[1])
            val error = runCatching { core.duplicateSession("m1", "nope") }.exceptionOrNull()
            assertTrue(error is MobileException.Remote)
        }

    @Test
    fun aRenameReachesTheSessionAndItsListing() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"), fakeSession("s2"))
            core.renameSession("m1", "s1", "unlisted")
            assertEquals("unlisted", core.sessions.getValue("m1")[0].name)
            assertTrue(events.filterIsInstance<MobileEvent.Tree>().isEmpty())
            core.listSessions("m1")
            events.clear()
            core.renameSession("m1", "s2", "build")
            assertEquals(
                listOf(MobileEvent.Tree("m1", core.sessions.getValue("m1").toList(), null)),
                events,
            )
            assertEquals(listOf("unlisted", "build"), core.listSessions("m1").map { it.name })
            val error = runCatching { core.renameSession("m1", "nope", "x") }.exceptionOrNull()
            assertTrue(error is MobileException.Remote)
        }

    @Test
    fun endingASessionTheMachineDoesNotHaveIsARemoteError() =
        runTest {
            val core = FakeMobileCore()
            core.connect(machine)
            val error = runCatching { core.endSession("m1", "nope") }.exceptionOrNull()
            assertTrue(error is MobileException.Remote)
        }

    @Test
    fun attachTakesOnlyASessionOfTheLastListing() =
        runTest {
            val core = FakeMobileCore()
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            val unlisted = runCatching { core.attachSession("m1", "s1") }.exceptionOrNull()
            assertTrue(unlisted is MobileException.NotListed)
            core.listSessions("m1")
            core.attachSession("m1", "s1")
            core.disconnect("m1")
            core.connect(machine)
            val forgotten = runCatching { core.attachSession("m1", "s1") }.exceptionOrNull()
            assertTrue(forgotten is MobileException.NotListed)
        }

    @Test
    fun aMachineNotConnectedIsRefused() =
        runTest {
            val core = FakeMobileCore()
            val error = runCatching { core.listSessions("m1") }.exceptionOrNull()
            assertTrue(error is MobileException.NotConnected)
        }

    @Test
    fun aQueuedFailureIsThrownOnce() =
        runTest {
            val core = FakeMobileCore()
            core.failNext("connect", MobileException.Unreachable("no route"))
            val error = runCatching { core.connect(machine) }.exceptionOrNull()
            assertTrue(error is MobileException.Unreachable)
            core.connect(machine)
            assertEquals(setOf("m1"), core.connected)
        }

    @Test
    fun anUnlistedSessionIsRefused() {
        val core = FakeMobileCore()
        core.connected += "m1"
        assertThrows(MobileException.NotListed::class.java) {
            kotlinx.coroutines.runBlocking { core.attachSession("m1", "nope") }
        }
    }

    @Test
    fun aShownPaneIsHandedBackAsItIsUntilHiddenAndDetachingOrDisconnectingHidesIt() =
        runTest {
            val core = FakeMobileCore()
            core.paneFactory = { _, _, pane, _ -> FakePane(pane) }
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            core.listSessions("m1")
            val size = PaneSize(80u, 24u, 10u, 20u)
            val first = core.showPane("m1", "s1", "P1", size)
            assertSame(first, core.showPane("m1", "s1", "P1", size))
            core.hidePane("m1", "s1", "P1")
            assertNotSame(first, core.showPane("m1", "s1", "P1", size))
            core.showPane("m1", "s1", "P2", size)
            assertEquals(setOf(PaneRef("m1", "s1", "P1"), PaneRef("m1", "s1", "P2")), core.shownPanes)
            core.detachSession("m1", "s1")
            assertTrue(core.shownPanes.isEmpty())
            core.showPane("m1", "s1", "P1", size)
            core.disconnect("m1")
            assertTrue(core.shownPanes.isEmpty())
        }

    @Test
    fun aChatOpensOnlyOnAShownPaneAndClosesWithItsPage() =
        runTest {
            val core = FakeMobileCore()
            core.paneFactory = { _, _, pane, _ -> FakePane(pane) }
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            core.listSessions("m1")
            val pane = PaneRef("m1", "s1", "P1")
            val refused = runCatching { core.openChat("m1", "s1", "P1") }.exceptionOrNull()
            assertEquals(NOT_SHOWN, (refused as? MobileException.Remote)?.reason)
            core.showPane("m1", "s1", "P1", PaneSize(80u, 24u, 10u, 20u))
            core.openChat("m1", "s1", "P1")
            assertEquals(setOf(pane), core.openChats)
            val page = listOf(ChatEvent("line-0", 0u, null, ChatBody.Assistant("hi")))
            core.olderPages[pane] = ArrayDeque(listOf(page))
            assertEquals(page, core.loadOlder("m1", "s1", "P1"))
            assertTrue(core.loadOlder("m1", "s1", "P1").isEmpty())
            val commands = listOf(AgentCommand("compact", "Clear history", AgentCommandKind.BUILTIN, null))
            core.catalogs[pane] = commands
            assertEquals(commands, core.agentCommands("m1", "s1", "P1"))
            core.hidePane("m1", "s1", "P1")
            assertTrue(core.openChats.isEmpty())
            val closed = runCatching { core.loadOlder("m1", "s1", "P1") }.exceptionOrNull()
            assertEquals(NOT_OPEN, (closed as? MobileException.Remote)?.reason)
        }

    @Test
    fun aPaneAddedSinceTheLastListingIsUnknownUntilTheMachineIsListedAgain() =
        runTest {
            val core = FakeMobileCore()
            core.paneFactory = { _, _, pane, _ -> FakePane(pane) }
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            core.panes["s1"] = setOf("P1")
            core.listSessions("m1")
            val size = PaneSize(80u, 24u, 10u, 20u)
            core.showPane("m1", "s1", "P1", size)
            core.panes["s1"] = setOf("P1", "P2")
            val refused = runCatching { core.showPane("m1", "s1", "P2", size) }.exceptionOrNull()
            assertEquals(UNKNOWN_PANE, (refused as? MobileException.Remote)?.reason)
            core.listSessions("m1")
            core.showPane("m1", "s1", "P2", size)
            assertTrue(PaneRef("m1", "s1", "P2") in core.shownPanes)
        }

    @Test
    fun aFailedConnectReportsTheMachineUnreachable() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.failNext("connect", MobileException.Unreachable("no route"))
            runCatching { core.connect(machine) }
            assertEquals(listOf(MobileEvent.MachineState("m1", MachineState.Unreachable("no route"))), events)
        }

    @Test
    fun anEditedMachineConnectsAnew() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.connect(machine)
            core.connect(machine.copy(port = 2222u))
            assertEquals(2, events.count { it == MobileEvent.MachineState("m1", MachineState.Connected) })
        }

    @Test
    fun anUnknownHostKeyWaitsForTheAnswerAndTrustingItPinsIt() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val pins = MemoryHostKeys()
            val core = FakeMobileCore(sink = EventSinkOf(events), hosts = pins)
            core.hostKeys["box.example"] = "SHA256:new"
            val connect = async { core.connect(machine) }
            runCurrent()
            assertEquals(listOf(MobileEvent.HostKeyUnknown("m1", "SHA256:new")), events)
            assertEquals(mapOf("m1" to "SHA256:new"), core.waitingForHostKey)
            core.answerHostKey("m1", "SHA256:new", trust = true)
            connect.await()
            assertEquals(mapOf("m1" to "SHA256:new"), pins.pins)
            assertEquals(MobileEvent.MachineState("m1", MachineState.Connected), events.last())
            // pinned now: a later connect asks nothing
            core.disconnect("m1")
            core.connect(machine)
            assertEquals(1, events.count { it is MobileEvent.HostKeyUnknown })
        }

    @Test
    fun aRefusedOrMismatchedAnswerFailsTheConnect() =
        runTest {
            for (answer in listOf("SHA256:new" to false, "SHA256:other" to true)) {
                val events = mutableListOf<MobileEvent>()
                val pins = MemoryHostKeys()
                val core = FakeMobileCore(sink = EventSinkOf(events), hosts = pins)
                core.hostKeys["box.example"] = "SHA256:new"
                val connect = async { runCatching { core.connect(machine) } }
                runCurrent()
                core.answerHostKey("m1", answer.first, answer.second)
                val error = connect.await().exceptionOrNull()
                assertEquals(HOST_KEY_REFUSED, (error as MobileException.Unreachable).reason)
                assertEquals(MobileEvent.MachineState("m1", MachineState.Unreachable(HOST_KEY_REFUSED)), events.last())
                assertTrue(pins.pins.isEmpty())
            }
        }

    @Test
    fun aDisconnectCancelsAConnectWaitingOnItsHostKey() =
        runTest {
            val core = FakeMobileCore(hosts = MemoryHostKeys())
            core.hostKeys["box.example"] = "SHA256:new"
            val connect = async { runCatching { core.connect(machine) } }
            runCurrent()
            core.disconnect("m1")
            assertTrue(connect.await().exceptionOrNull() is MobileException.Cancelled)
        }

    @Test
    fun aSignInWaitsForTheUserAndConnectsOnceFinished() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.signIns["box.example"] = TailscaleSignIn
            val connect = async { core.connect(machine) }
            runCurrent()
            assertEquals(
                listOf(MobileEvent.SignInRequested("m1", TailscaleSignIn.message, TailscaleSignIn.url)),
                events,
            )
            assertEquals(setOf("m1"), core.waitingForSignIn)
            core.finishSignIn("m1")
            connect.await()
            assertEquals(MobileEvent.MachineState("m1", MachineState.Connected), events.last())
        }

    @Test
    fun aSignInNotFinishedFailsAndADisconnectCancelsIt() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            core.signIns["box.example"] = TailscaleSignIn
            val failing = async { runCatching { core.connect(machine) } }
            runCurrent()
            core.finishSignIn("m1", signedIn = false)
            val error = failing.await().exceptionOrNull()
            assertEquals(SIGN_IN_UNFINISHED, (error as MobileException.Unreachable).reason)
            assertEquals(MobileEvent.MachineState("m1", MachineState.Unreachable(SIGN_IN_UNFINISHED)), events.last())
            val cancelled = async { runCatching { core.connect(machine) } }
            runCurrent()
            core.disconnect("m1")
            assertTrue(cancelled.await().exceptionOrNull() is MobileException.Cancelled)
            assertTrue(core.waitingForSignIn.isEmpty())
        }

    @Test
    fun aChangedHostKeyReportsBothAndFails() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val pins = MemoryHostKeys().apply { pins["m1"] = "SHA256:old" }
            val core = FakeMobileCore(sink = EventSinkOf(events), hosts = pins)
            core.hostKeys["box.example"] = "SHA256:new"
            val error = runCatching { core.connect(machine) }.exceptionOrNull()
            assertEquals(HOST_KEY_CHANGED, (error as MobileException.Unreachable).reason)
            assertEquals(
                listOf(
                    MobileEvent.HostKeyChanged("m1", "SHA256:old", "SHA256:new"),
                    MobileEvent.MachineState("m1", MachineState.Unreachable(HOST_KEY_CHANGED)),
                ),
                events,
            )
            assertTrue(core.connected.isEmpty())
            assertEquals("SHA256:old", pins.pins["m1"])
        }

    @Test
    fun theHostKeyStoreIsCalledInTheContextGiven() =
        runTest {
            val threads = Collections.synchronizedList(mutableListOf<String>())
            val pins =
                object : HostKeyStore {
                    override fun pinned(machineId: String): String? {
                        threads += Thread.currentThread().name
                        return null
                    }

                    override fun pin(
                        machineId: String,
                        fingerprint: String,
                    ) {
                        threads += Thread.currentThread().name
                    }
                }
            val asked = CompletableDeferred<Unit>()
            val sink =
                object : EventSink {
                    override fun onEvent(event: MobileEvent) {
                        if (event is MobileEvent.HostKeyUnknown) asked.complete(Unit)
                    }
                }
            Executors.newSingleThreadExecutor { Thread(it, "host keys") }.asCoroutineDispatcher().use { hostKeys ->
                val core = FakeMobileCore(sink, pins, hostKeys)
                core.hostKeys["box.example"] = "SHA256:new"
                val connect = async { core.connect(machine) }
                asked.await()
                core.answerHostKey("m1", "SHA256:new", trust = true)
                connect.await()
            }
            assertEquals(listOf("host keys", "host keys"), threads.map { it.substringBefore(" @") })
        }

    private val pairing = PairingRequest("m1", "a code", "k1", "phone", emptyList())

    @Test
    fun aPairingReportsItsStepsAndEndsAsTheTestSays() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(sink = EventSinkOf(events))
            assertEquals(PairingOutcome.NotACode, core.pair(pairing))
            core.pairingSteps["m1"] = listOf(PairingStep.Connecting, PairingStep.Confirming("123456"))
            core.pairingOutcomes["m1"] = PairingOutcome.Paired(machine)
            assertEquals(PairingOutcome.Paired(machine), core.pair(pairing))
            assertEquals(
                listOf(
                    MobileEvent.Pairing("m1", PairingStep.Connecting),
                    MobileEvent.Pairing("m1", PairingStep.Confirming("123456")),
                ),
                events,
            )
        }

    @Test
    fun onlyAPairingCodeOfAgtermGetsTheNoteAboutIt() {
        val key = "fp=SHA256:" + "A".repeat(43)
        val codes =
            listOf(
                "h=box&u=me&$key",
                "h=box&u=me&$key%2CSHA256%3A${"E".repeat(43)}",
                "h=fd7a%3A%3A1&p=2222&u=me&fp=SHA256%3A${"A".repeat(43)}&c=1",
            )
        for (code in codes) {
            assertEquals(code, AGTERM_CODE_NOTE, fakeAgtermCodeNote("agterm://host?$code"))
        }
        val others =
            listOf(
                "",
                "hello",
                "https://example.com",
                "ngterm://host?h=box&u=me&$key",
                "agterm://host?h=box&u=me",
                "agterm://host?h=box&u=me&$key%2C",
            )
        for (text in others + "agterm://session/3B334BAA-791C-478B-94E2-9A11F8E2DF85") {
            assertNull(text, fakeAgtermCodeNote(text))
        }
    }

    @Test
    fun aCancelledPairingEndsAsCancelledAndTheNextOneGoesOn() =
        runTest {
            val core = FakeMobileCore()
            core.pairingOutcomes["m1"] = PairingOutcome.Paired(machine)
            val gate = CompletableDeferred<Unit>()
            core.holds["pair"] = gate
            val held = async { runCatching { core.pair(pairing) } }
            runCurrent()
            core.cancelPairing("m1")
            gate.complete(Unit)
            assertTrue(held.await().exceptionOrNull() is MobileException.Cancelled)
            assertEquals(PairingOutcome.Paired(machine), core.pair(pairing))
        }

    @Test
    fun aHeldQuestionTakesOneAnswer() =
        runTest {
            val core = FakeMobileCore()
            core.connect(machine)
            core.sessions["m1"] = mutableListOf(fakeSession("s1").copy(question = heldQuestion("q1")))
            val yes = AskReply("yes", null, null)
            assertEquals(QuestionOutcome.Ended, core.answerQuestion("m1", "P2", "q1", yes))
            assertEquals(QuestionOutcome.Accepted, core.answerQuestion("m1", "P1", "q1", yes))
            assertEquals(QuestionOutcome.Ended, core.answerQuestion("m1", "P1", "q1", yes))
        }

    @Test
    fun thePhonesSettingsAreRecorded() {
        val core = FakeMobileCore()
        core.followWindows(true)
        core.setDevice(PhoneDevice.ANDROID)
        core.useHostLook(true)
        core.showImages(true)
        assertEquals(
            listOf(
                FakeCall("followWindows", listOf(true)),
                FakeCall("setDevice", listOf(PhoneDevice.ANDROID)),
                FakeCall("useHostLook", listOf(true)),
                FakeCall("showImages", listOf(true)),
            ),
            core.calls,
        )
    }

    @Test
    fun aPageFollowsItsWebViewAndGoesWithItsSession() =
        runTest {
            val events = mutableListOf<MobileEvent>()
            val core = FakeMobileCore(EventSinkOf(events))
            core.emit(MobileEvent.PageOpened(fakePage().copy(navigation = true), fakePageSetup()))
            core.pageReport("page-1", PageReport.Started)
            core.pageReport("page-1", PageReport.Finished)
            core.pageReport(
                "page-1",
                PageReport.Shown("ngterm-page://page-1/guide.html", "Guide", canGoBack = true, canGoForward = false),
            )
            assertEquals(
                "Guide",
                core.pages.open
                    .getValue("page-1")
                    .title,
            )
            assertTrue(
                core.pages.open
                    .getValue("page-1")
                    .contentShown,
            )
            core.navigatePage("page-1", forward = true)
            core.navigatePage("page-1", forward = false)
            core.reloadPage("page-1")
            core.hidePage("page-1", hidden = true)
            assertTrue(
                core.pages.open
                    .getValue("page-1")
                    .hidden,
            )
            core.pageReport("page-1", PageReport.Failed("gone"))
            assertEquals(
                PageLoad.Failed("gone"),
                core.pages.open
                    .getValue("page-1")
                    .load,
            )
            assertEquals(
                listOf(PageCommand.Back, PageCommand.Reload),
                events.filterIsInstance<MobileEvent.PageCommand>().map { it.command },
            )
            core.closePage("page-1")
            assertTrue(core.pages.open.isEmpty())
            assertEquals(PageEnd.CLOSED, events.filterIsInstance<MobileEvent.PageClosed>().single().end)
        }

    @Test
    fun aPageReadsWhatTheTestGivesItAlone() =
        runTest {
            val core = FakeMobileCore()
            val file = PageFile("text/plain", byteArrayOf(1))
            core.pages.files["ngterm-page://a/one"] = file
            core.pages.navigations["https://a.example/"] = PageNavigation.Refuse
            assertSame(file, core.pageResource("page-1", "ngterm-page://a/one"))
            val refused = runCatching { core.pageResource("page-1", "ngterm-page://a/two") }.exceptionOrNull()
            assertEquals(NO_SUCH_FILE, (refused as PageException.Refused).reason)
            val target = PageTarget.MAIN_FRAME
            assertEquals(
                PageNavigation.Refuse,
                core.pageNavigation("page-1", "https://a.example/", target, clicked = false),
            )
            assertEquals(
                PageNavigation.Allow,
                core.pageNavigation("page-1", "https://b.example/", target, clicked = false),
            )
        }

    private fun heldQuestion(id: String) =
        HeldQuestion(
            ask =
                RemoteAsk(
                    id = id,
                    title = "Run the tests?",
                    message = null,
                    buttons = listOf(RemoteAskButton("yes", "Yes", null)),
                    defaultId = null,
                    destructiveId = null,
                    cancelId = null,
                    style = "terminal",
                    align = "left",
                    width = null,
                    pane = null,
                    input = null,
                    choices = null,
                ),
            paneId = "P1",
            expiresMs = null,
            context = null,
        )

    private class MemoryHostKeys : HostKeyStore {
        val pins = mutableMapOf<String, String>()

        override fun pinned(machineId: String) = pins[machineId]

        override fun pin(
            machineId: String,
            fingerprint: String,
        ) {
            pins[machineId] = fingerprint
        }
    }

    private class EventSinkOf(
        private val events: MutableList<MobileEvent>,
    ) : EventSink {
        override fun onEvent(event: MobileEvent) {
            events += event
        }
    }
}
