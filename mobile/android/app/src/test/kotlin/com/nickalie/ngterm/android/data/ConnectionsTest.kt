package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.core.fake.AGTERM_NOTE
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.HOST_KEY_CHANGED
import com.nickalie.ngterm.core.fake.TailscaleSignIn
import com.nickalie.ngterm.core.fake.fakePeerCapabilities
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.CatalogState
import com.nickalie.ngterm.core.ffi.HostKeyStore
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.MachineState
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PeerKind
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancelChildren
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

private class MemoryPins : HostKeyStore {
    val pins = mutableMapOf<String, String>()

    override fun pinned(machineId: String) = pins[machineId]

    override fun pin(
        machineId: String,
        fingerprint: String,
    ) {
        pins[machineId] = fingerprint
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ConnectionsTest {
    private val machine = Machine("m1", "build-01", "build-01.lan", 22u, "nick", "k1")
    private val pins = MemoryPins()
    private lateinit var core: FakeMobileCore
    private var now = 5_000L

    private fun Connections.names() = trees.value["m1"]?.map { it.name }

    private fun TestScope.connections() =
        Connections(this, { now }, ::fakePeerCapabilities) { sink -> FakeMobileCore(sink, pins).also { core = it } }

    @Test
    fun aListingFromAgtermNamesTheMachinesAppUntilItsConnectionGoes() =
        runTest {
            val asked = mutableListOf<PeerKind>()
            val connections =
                Connections(this, { now }, { kind -> fakePeerCapabilities(kind).also { asked += kind } }) { sink ->
                    FakeMobileCore(sink, pins).also { core = it }
                }
            core.sessions["m1"] = mutableListOf(fakeSession("s1", peer = PeerKind.AGTERM))
            connections.connect(machine)
            advanceUntilIdle()
            val peer = connections.peers.value["m1"]
            assertEquals(PeerKind.AGTERM, peer?.kind)
            assertEquals(true, peer?.foreign)
            assertEquals(AGTERM_NOTE, peer?.note)
            assertEquals(false, peer.offersChat)
            assertEquals("agterm", peer?.badge)

            // a listing with no sessions says nothing about the app: the one learned stays, asked of the core once
            core.sessions["m1"]?.clear()
            connections.listSessions("m1")
            advanceUntilIdle()
            assertEquals(emptyList<Any>(), connections.trees.value["m1"])
            assertEquals(PeerKind.AGTERM, connections.peers.value["m1"]?.kind)
            assertEquals(listOf(PeerKind.AGTERM), asked)

            // the machine now answers as ngterm: its next listing says so
            core.sessions["m1"]?.add(fakeSession("s2", peer = PeerKind.NGTERM))
            connections.listSessions("m1")
            advanceUntilIdle()
            assertEquals(false, connections.peers.value["m1"]?.foreign)
            assertEquals(true, connections.peers.value["m1"].offersChat)

            connections.disconnect("m1")
            assertEquals(null, connections.peers.value["m1"])
        }

    @Test
    fun eachNewAppWideConnectTimeoutReachesTheCoreOnce() =
        runTest {
            val connections = connections()
            val seconds = MutableStateFlow(10)
            connections.followConnectTimeout(seconds)
            advanceUntilIdle()
            seconds.value = 30
            advanceUntilIdle()
            seconds.value = 30
            seconds.value = 5
            advanceUntilIdle()
            assertEquals(5u, core.connectTimeoutSecs())
            assertEquals(
                listOf(listOf(10u), listOf(30u), listOf(5u)),
                core.calls.filter { it.method == "setConnectTimeoutSecs" }.map { it.args },
            )
            coroutineContext.cancelChildren()
        }

    @Test
    fun eachChangeOfTheMachinesLookSettingReachesTheCoreOnce() =
        runTest {
            val connections = connections()
            val uses = MutableStateFlow(true)
            connections.followHostLook(uses)
            advanceUntilIdle()
            uses.value = false
            advanceUntilIdle()
            assertEquals(
                listOf(listOf(true), listOf(false)),
                core.calls.filter { it.method == "useHostLook" }.map { it.args },
            )
            coroutineContext.cancelChildren()
        }

    @Test
    fun anUnreadableAppWideConnectTimeoutLeavesTheCoreItsLastValue() =
        runTest {
            val connections = connections()
            connections.followConnectTimeout(
                flow {
                    emit(30)
                    throw IOException("settings unreadable")
                },
            )
            advanceUntilIdle()
            assertEquals(30u, core.connectTimeoutSecs())
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
        }

    @Test
    fun aMachineEditedInItsConnectTimeoutAloneKeepsItsConnectionAndSessions() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            connections.connect(machine)
            advanceUntilIdle()
            connections.attach("m1", "s1")
            connections.connect(machine.copy(connectTimeoutSecs = 30u))
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(setOf("s1"), connections.attached.value["m1"])
            assertTrue(core.calls.none { it.method == "disconnect" || it.method == "detachSession" })
        }

    @Test
    fun aListingsHintStaysUntilAListingWithoutOneOrADisconnect() =
        runTest {
            val connections = connections()
            val hint = "agterm on build-01 is not in Live sessions mode"
            core.hints["m1"] = hint
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(hint, connections.hints.value["m1"])

            core.hints.clear()
            connections.listSessions("m1")
            advanceUntilIdle()
            assertEquals(null, connections.hints.value["m1"])

            core.hints["m1"] = hint
            connections.listSessions("m1")
            advanceUntilIdle()
            connections.disconnect("m1")
            assertEquals(null, connections.hints.value["m1"])
        }

    @Test
    fun aMachineRunningBothAppsIsNgtermsAndNamesItsAgtermSessions() =
        runTest {
            val connections = connections()
            core.sessions["m1"] =
                mutableListOf(fakeSession("s1", peer = PeerKind.NGTERM), fakeSession("s2", peer = PeerKind.AGTERM))
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(false, connections.peers.value["m1"]?.foreign)
            val apps = connections.sessionPeers.value
            assertEquals(setOf(SessionKey("m1", "s2")), apps.keys)
            assertEquals(false, apps[SessionKey("m1", "s2")].offersChat)
            assertEquals(true, apps[SessionKey("m1", "s1")].offersChat)

            // agterm's sessions alone are left: the machine reads as agterm's, as one that runs only agterm does
            core.sessions["m1"]?.removeAt(0)
            connections.listSessions("m1")
            advanceUntilIdle()
            assertEquals(PeerKind.AGTERM, connections.peers.value["m1"]?.kind)
            assertEquals(setOf(SessionKey("m1", "s2")), connections.sessionPeers.value.keys)

            connections.disconnect("m1")
            assertEquals(emptyMap<SessionKey, MachinePeer>(), connections.sessionPeers.value)
        }

    @Test
    fun aListingThatNamesNoAppLeavesTheMachineAsNgterm() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
            assertEquals(null, connections.peers.value["m1"])
            assertEquals(true, connections.peers.value["m1"].offersChat)
        }

    @Test
    fun anEditedMachineForgetsTheAppItsOldConnectionRan() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1", peer = PeerKind.AGTERM))
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(PeerKind.AGTERM, connections.peers.value["m1"]?.kind)
            core.sessions["m1"]?.clear()
            connections.connect(machine.copy(host = "studio.lan"))
            advanceUntilIdle()
            assertEquals(null, connections.peers.value["m1"])
        }

    @Test
    fun aConnectGoesFromConnectingToConnectedAndListsTheSessions() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            connections.connect(machine)
            assertEquals(Link.Connecting, connections.links.value["m1"])
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
            connections.disconnect("m1")
            assertEquals(null, connections.links.value["m1"])
            assertEquals(null, connections.trees.value["m1"])
        }

    @Test
    fun aConnectCancelledBySuspendIsListedWhenTheResumedConnectionComes() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            core.failNext("connect", MobileException.Cancelled())
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(null, connections.trees.value["m1"])
            // the resume's connect has no caller in the app: the core only reports it (the fake connects as it would)
            core.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
        }

    @Test
    fun aConnectCancelledAfterTheResumedConnectionReportedIsStillListed() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            core.failNext("connect", MobileException.Cancelled())
            val gate = CompletableDeferred<Unit>()
            core.holds["connect"] = gate
            connections.connect(machine)
            runCurrent()
            // the resume connects and reports Connected while the cancelled call has yet to return to the app
            core.connect(machine)
            runCurrent()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(null, connections.trees.value["m1"])
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
            assertEquals(1, core.calls.count { it.method == "listSessions" })
        }

    @Test
    fun aFailedConnectIsUnreachableWithTheCoresReason() =
        runTest {
            val connections = connections()
            core.failNext("connect", MobileException.Unreachable("the machine refused the connection"))
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.Unreachable("The machine refused the connection."), connections.links.value["m1"])
        }

    @Test
    fun anUnknownHostKeyWaitsForTheAnswerAndTrustingItConnects() =
        runTest {
            val connections = connections()
            core.hostKeys["build-01.lan"] = "SHA256:new"
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.HostKeyUnknown("SHA256:new"), connections.links.value["m1"])
            connections.answerHostKey("m1", "SHA256:new", trust = true)
            assertEquals(Link.Connecting, connections.links.value["m1"])
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(mapOf("m1" to "SHA256:new"), pins.pins)
        }

    @Test
    fun aDeclinedHostKeyLeavesTheMachineOfflineNotFailed() =
        runTest {
            val connections = connections()
            core.hostKeys["build-01.lan"] = "SHA256:new"
            connections.connect(machine)
            advanceUntilIdle()
            connections.answerHostKey("m1", "SHA256:new", trust = false)
            advanceUntilIdle()
            assertEquals(null, connections.links.value["m1"])
            assertEquals(emptyMap<String, String>(), pins.pins)
        }

    @Test
    fun aSignInShowsWhileTheConnectWaitsAndTheConnectedStateEndsIt() =
        runTest {
            val connections = connections()
            val signingIn = mutableListOf<Boolean>()
            launch { connections.signingIn.collect { signingIn += it } }
            core.signIns["build-01.lan"] = TailscaleSignIn
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.SignIn(TailscaleSignIn.message, TailscaleSignIn.url), connections.links.value["m1"])
            // connecting again as it is joins the waiting connect: the sign-in stays
            connections.connect(machine)
            assertEquals(Link.SignIn(TailscaleSignIn.message, TailscaleSignIn.url), connections.links.value["m1"])
            core.finishSignIn("m1")
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(listOf(false, true, false), signingIn)
            coroutineContext.cancelChildren()
        }

    @Test
    fun aSignInNotFinishedIsUnreachableAndADisconnectTakesItAway() =
        runTest {
            val connections = connections()
            core.signIns["build-01.lan"] = TailscaleSignIn
            connections.connect(machine)
            advanceUntilIdle()
            core.finishSignIn("m1", signedIn = false)
            advanceUntilIdle()
            assertEquals(Link.Unreachable("The sign-in was not completed in time."), connections.links.value["m1"])
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.SignIn(TailscaleSignIn.message, TailscaleSignIn.url), connections.links.value["m1"])
            connections.disconnect("m1")
            advanceUntilIdle()
            assertEquals(null, connections.links.value["m1"])
            assertEquals(emptySet<String>(), core.waitingForSignIn)
        }

    @Test
    fun anEditedMachineWaitingForASignInConnectsAnew() =
        runTest {
            val connections = connections()
            core.signIns["build-01.lan"] = TailscaleSignIn
            connections.connect(machine)
            advanceUntilIdle()
            connections.connect(machine.copy(host = "build-02.lan"))
            assertEquals(Link.Connecting, connections.links.value["m1"])
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            // the overtaken connect, which the real core cancels, is let go here
            core.finishSignIn("m1")
            advanceUntilIdle()
        }

    @Test
    fun aChangedHostKeyStaysChangedThroughTheFailureThatFollowsIt() =
        runTest {
            val connections = connections()
            pins.pins["m1"] = "SHA256:old"
            core.hostKeys["build-01.lan"] = "SHA256:new"
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.HostKeyChanged("SHA256:old", "SHA256:new"), connections.links.value["m1"])
        }

    @Test
    fun aReconnectCountsDownFromTheClock() =
        runTest {
            val connections = connections()
            connections.connect(machine)
            advanceUntilIdle()
            core.emit(MobileEvent.MachineState("m1", MachineState.Reconnecting(4_000u)))
            assertEquals(Link.Reconnecting(9_000L), connections.links.value["m1"])
            core.emit(MobileEvent.MachineState("m1", MachineState.Unreachable(HOST_KEY_CHANGED)))
            assertEquals(Link.Unreachable("The host key changed."), connections.links.value["m1"])
        }

    @Test
    fun aFailedListingIsKeptUntilOneLands() =
        runTest {
            val connections = connections()
            core.failNext("listSessions", MobileException.Remote("/bin/sh: 1: ngtermctl: not found"))
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals("/bin/sh: 1: ngtermctl: not found.", connections.treeFailures.value["m1"])
            assertEquals(null, connections.trees.value["m1"])
            connections.listSessions("m1")
            assertEquals(null, connections.treeFailures.value["m1"])
            assertEquals(emptyList<Any>(), connections.trees.value["m1"])
            // a machine that isn't connected fails no listing: its link says why
            connections.disconnect("m1")
            connections.listSessions("m1")
            assertEquals(null, connections.treeFailures.value["m1"])
        }

    @Test
    fun aListingDroppedWhileReconnectingIsRedoneOnceTheMachineIsBack() =
        runTest {
            val connections = connections()
            core.failNext("listSessions", MobileException.Remote("build-01 gave no answer"))
            val gate = CompletableDeferred<Unit>().also { core.holds["listSessions"] = it }
            connections.connect(machine)
            runCurrent()
            // the connection drops before the first listing answers, which then fails while it is down
            core.emit(MobileEvent.MachineState("m1", MachineState.Reconnecting(4_000u)))
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(null, connections.treeFailures.value["m1"])
            assertEquals(null, connections.trees.value["m1"])
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            core.emit(MobileEvent.MachineState("m1", MachineState.Connected))
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
            // a Connected that changes nothing lists nothing more
            val listings = core.calls.count { it.method == "listSessions" }
            core.emit(MobileEvent.MachineState("m1", MachineState.Connected))
            advanceUntilIdle()
            assertEquals(listings, core.calls.count { it.method == "listSessions" })
        }

    @Test
    fun aReconnectThatHasToSignInAgainListsTheMachineOnceItIsBack() =
        runTest {
            val connections = connections()
            connections.connect(machine)
            advanceUntilIdle()
            // the connection drops, and the core's reconnect meets a check that ran out while it was down
            core.emit(MobileEvent.MachineState("m1", MachineState.Reconnecting(4_000u)))
            core.emit(MobileEvent.SignInRequested("m1", TailscaleSignIn.message, TailscaleSignIn.url))
            assertEquals(
                Link.SignIn(TailscaleSignIn.message, TailscaleSignIn.url, reconnecting = true),
                connections.links.value["m1"],
            )
            // a second link while it still waits keeps it a reconnect
            core.emit(MobileEvent.SignInRequested("m1", TailscaleSignIn.message, TailscaleSignIn.url))
            assertEquals(true, (connections.links.value["m1"] as Link.SignIn).reconnecting)
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            val listings = core.calls.count { it.method == "listSessions" }
            core.emit(MobileEvent.MachineState("m1", MachineState.Connected))
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(listings + 1, core.calls.count { it.method == "listSessions" })
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
        }

    @Test
    fun anAttachedSessionIsLetGoWhenItEndsLeavesTheListingOrTheMachineDisconnects() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"), fakeSession("s2"), fakeSession("s3"))
            connections.connect(machine)
            advanceUntilIdle()
            connections.attach("m1", "s1")
            connections.attach("m1", "s2")
            assertEquals(setOf("s1", "s2"), connections.attached.value["m1"])
            connections.endSession("m1", "s1")
            assertEquals(setOf("s2"), connections.attached.value["m1"])
            // ended elsewhere: the next listing doesn't have it
            core.sessions["m1"]!!.removeAll { it.id == "s2" }
            connections.listSessions("m1")
            assertEquals(null, connections.attached.value["m1"])
            val detached = core.calls.filter { it.method == "detachSession" }.map { it.args[1] }
            assertEquals(listOf("s1", "s2"), detached)
            connections.attach("m1", "s3")
            connections.disconnect("m1")
            assertEquals(null, connections.attached.value["m1"])
        }

    @Test
    fun anAttachedSessionIsListedUnderTheNameItsStreamLastSaid() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1", name = "ngterm"), fakeSession("s2", name = "docs"))
            connections.connect(machine)
            advanceUntilIdle()
            connections.attach("m1", "s1")
            // renamed on its machine: the stream says so before any listing does
            core.emit(MobileEvent.SessionName("m1", "s1", "Session Labels"))
            assertEquals(listOf("Session Labels", "docs"), connections.names())
            // a session not attached here keeps its listing's
            core.emit(MobileEvent.SessionName("m1", "s2", "Docs Site"))
            assertEquals(listOf("Session Labels", "docs"), connections.names())
            // a listing read before the rename doesn't bring the old name back
            connections.listSessions("m1")
            assertEquals(listOf("Session Labels", "docs"), connections.names())
            // nor does one after the attached session is opened (attached) again, which keeps its stream
            connections.attach("m1", "s1")
            connections.listSessions("m1")
            assertEquals(listOf("Session Labels", "docs"), connections.names())
            // once detached, the listing's name stands again, with no listing read since
            connections.detach("m1", "s1")
            assertEquals(listOf("ngterm", "docs"), connections.names())
            // an attach again starts from the listing's name, until its own stream says one
            connections.attach("m1", "s1")
            assertEquals(listOf("ngterm", "docs"), connections.names())
        }

    @Test
    fun aNameTakenBackOnTheMachineGivesWayToTheOneItListsNow() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1", name = "Fix Linux"))
            connections.connect(machine)
            advanceUntilIdle()
            connections.attach("m1", "s1")
            val listings = { core.calls.count { it.method == "listSessions" } }
            val before = listings()
            // the stream of a session with no name of its own: the listing's stands
            core.emit(MobileEvent.SessionName("m1", "s1", ""))
            advanceUntilIdle()
            assertEquals(listOf("Fix Linux"), connections.names())
            assertEquals(before, listings())
            core.emit(MobileEvent.SessionName("m1", "s1", "Session Labels"))
            assertEquals(listOf("Session Labels"), connections.names())
            // cleared there: neither the stream's name nor the one of the listing read before stays
            core.sessions["m1"] = mutableListOf(fakeSession("s1", name = "ngterm"))
            core.emit(MobileEvent.SessionName("m1", "s1", ""))
            advanceUntilIdle()
            assertEquals(listOf("ngterm"), connections.names())
        }

    @Test
    fun aFailedListingOvertakenByANewerOneIsDropped() =
        runTest {
            val connections = connections()
            connections.connect(machine)
            advanceUntilIdle()
            // the older listing fails only after a newer one has landed
            core.failNext("listSessions", MobileException.Remote("build-01 gave no answer"))
            val gate = CompletableDeferred<Unit>().also { core.holds["listSessions"] = it }
            launch { connections.listSessions("m1") }
            runCurrent()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"))
            connections.listSessions("m1")
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(null, connections.treeFailures.value["m1"])
            assertEquals(listOf(fakeSession("s1")), connections.trees.value["m1"])
        }

    @Test
    fun anEditedMachineLetsGoOfItsAttachedSessions() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1"), fakeSession("s2"))
            connections.connect(machine)
            advanceUntilIdle()
            connections.attach("m1", "s1")
            // connected again as it is: the attachment stays
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(setOf("s1"), connections.attached.value["m1"])
            // renamed: the connection and the attachment stay
            connections.connect(machine.copy(label = "build-01 (lab)"))
            advanceUntilIdle()
            assertEquals(setOf("s1"), connections.attached.value["m1"])
            assertEquals(0, core.calls.count { it.method == "detachSession" })
            // edited: the core replaces the connection and ends the streams; the new listing still has s1
            connections.connect(machine.copy(label = "build-01 (lab)", port = 2222u))
            advanceUntilIdle()
            assertEquals(Link.Connected, connections.links.value["m1"])
            assertEquals(listOf("s1", "s2"), connections.trees.value["m1"]?.map { it.id })
            assertEquals(null, connections.attached.value["m1"])
            assertEquals(listOf("s1"), core.calls.filter { it.method == "detachSession" }.map { it.args[1] })
        }

    @Test
    fun createAndEndAreTheCoresAndABlankNameIsNone() =
        runTest {
            val connections = connections()
            connections.connect(machine)
            advanceUntilIdle()
            val created = connections.createSession("m1", "  ")
            assertEquals(listOf(created), connections.trees.value["m1"])
            assertEquals(null, core.calls.last { it.method == "createSession" }.args[1])
            connections.createSession("m1", " api ")
            assertEquals("api", core.calls.last { it.method == "createSession" }.args[1])
            connections.endSession("m1", created.id)
            assertEquals(listOf("api"), connections.trees.value["m1"]?.map { it.name })
        }

    @Test
    fun aCatalogsStateStaysUntilTheMachineIsDisconnectedOrEdited() =
        runTest {
            val connections = connections()
            connections.connect(machine)
            advanceUntilIdle()
            assertEquals(null, connections.catalogs.value["m1"])
            core.emit(MobileEvent.Catalog("m1", CatalogState.Connecting))
            assertEquals(CatalogState.Connecting, connections.catalogs.value["m1"])
            core.emit(MobileEvent.Catalog("m1", CatalogState.Disconnected("connection reset")))
            assertEquals(CatalogState.Disconnected("connection reset"), connections.catalogs.value["m1"])

            connections.connect(machine.copy(host = "build-02.lan"))
            assertEquals(null, connections.catalogs.value["m1"])
            advanceUntilIdle()
            core.emit(MobileEvent.Catalog("m1", CatalogState.Refused("too old")))
            connections.disconnect("m1")
            assertEquals(null, connections.catalogs.value["m1"])
        }

    @Test
    fun aCatalogsRowsReplaceTheListAsTheyArrive() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1", name = "api"))
            connections.connect(machine)
            advanceUntilIdle()
            val ended = fakeSession("s1", name = "api").copy(ended = true)
            val page = fakeSession("p1", name = "notes.md").copy(page = "file")
            core.emit(MobileEvent.Tree("m1", listOf(ended, page), null))
            assertEquals(listOf(ended, page), connections.trees.value["m1"])
        }

    @Test
    fun aRenameGoesToTheCoreTrimmedAndItsListingNamesTheSession() =
        runTest {
            val connections = connections()
            core.sessions["m1"] = mutableListOf(fakeSession("s1", name = "api"))
            connections.connect(machine)
            advanceUntilIdle()
            connections.renameSession("m1", "s1", "  billing  ")
            assertEquals(listOf("m1", "s1", "billing"), core.calls.last { it.method == "renameSession" }.args)
            assertEquals(listOf("billing"), connections.names())
        }

    @Test
    fun aFailedCallIsSaidInWordsWithNoIdOfTheApp() {
        val said =
            mapOf(
                MobileException.Unreachable("the machine refused the connection") to
                    "The machine refused the connection.",
                MobileException.Remote("disk full (os error 28)") to "Disk full.",
                MobileException.Remote("nick@box did not accept the key") to "nick@box did not accept the key.",
                MobileException.Remote("sh: 1: ngtermctl: not found") to "sh: 1: ngtermctl: not found.",
                MobileException.Remote("Try again?") to "Try again?",
                MobileException.Remote("") to "",
                MobileException.NotConnected("m1") to "The machine is not connected.",
                MobileException.NotListed("s1") to "The session is no longer in the machine's list.",
                MobileException.Cancelled() to "This was cancelled.",
                MobileException.Stopped() to "The app must restart to do this.",
            )
        said.forEach { (error, words) -> assertEquals(words, error.reason()) }
    }
}
