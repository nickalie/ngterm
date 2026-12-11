package com.nickalie.ngterm.android.ui.sessions

import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.MachinePeer
import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.core.fake.fakePeerCapabilities
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.PeerKind
import com.nickalie.ngterm.core.ffi.RemoteSession
import com.nickalie.ngterm.core.ffi.ShownSession
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionsBodyTest {
    private fun sessions(
        link: Link = Link.Connected,
        listed: List<RemoteSession>? = null,
        failure: String? = null,
        attached: Set<String> = emptySet(),
        ending: Set<String> = emptySet(),
    ) = MachineSessions(testMachine(), link, listed, failure, attached, offline = false, ending = ending)

    @Test
    fun theLinkDecidesUntilTheMachineIsConnected() {
        assertEquals(SessionsBody.NotConnected(false), sessions(Link.Offline).body())
        assertEquals(SessionsBody.NotConnected(true), sessions(Link.Offline).copy(offline = true).body())
        assertEquals(SessionsBody.Connecting, sessions(Link.Connecting).body())
        assertEquals(SessionsBody.Connecting, sessions(Link.HostKeyUnknown("SHA256:x")).body())
        assertEquals(SessionsBody.Reconnecting(42), sessions(Link.Reconnecting(42)).body())
        assertEquals(SessionsBody.Unreachable("refused"), sessions(Link.Unreachable("refused")).body())
        assertEquals(SessionsBody.HostKeyChanged, sessions(Link.HostKeyChanged("a", "b")).body())
        // a listing kept from before doesn't hide that the machine is down
        assertEquals(
            SessionsBody.Unreachable("refused"),
            sessions(Link.Unreachable("refused"), listed = listOf(fakeSession("s1"))).body(),
        )
    }

    @Test
    fun aConnectedMachineShowsItsListingOrWhyThereIsNone() {
        assertEquals(SessionsBody.Reading, sessions().body())
        assertEquals(SessionsBody.ListFailed("no answer"), sessions(failure = "no answer").body())
        val missing = "/bin/sh: 1: ngtermctl: not found"
        assertEquals(SessionsBody.MissingCli(missing), sessions(failure = missing).body())
        assertEquals(SessionsBody.Empty(null), sessions(listed = emptyList()).body())
        // a failed refresh keeps the listing before it, and says so
        assertEquals(SessionsBody.Empty("no answer"), sessions(listed = emptyList(), failure = "no answer").body())
        val body = sessions(listed = listOf(fakeSession("s1")), failure = "no answer").body()
        assertEquals("no answer", (body as SessionsBody.Sessions).failure)
    }

    @Test
    fun attachedSessionsComeFirstAndCompanionsNameTheirParent() {
        val listed =
            listOf(
                fakeSession("a", name = "api"),
                fakeSession("a2", name = "api review", parent = "a"),
                fakeSession("b", name = "build"),
                fakeSession("c", name = "orphan", parent = "gone"),
            )
        val body = sessions(listed = listed, attached = setOf("b"), ending = setOf("a")).body() as SessionsBody.Sessions
        assertEquals(listOf("b"), body.attached.map { it.session.id })
        assertTrue(body.attached.single().attached)
        assertEquals(listOf("a", "a2", "c"), body.others.map { it.session.id })
        assertEquals(listOf(null, "api", "gone"), body.others.map { it.companionOf })
        assertEquals(listOf(true, false, false), body.others.map { it.ending })
    }

    @Test
    fun topLevelSessionsComeFirstUnderTheirOwnHeadingWithTheirCompanions() {
        val listed =
            listOf(
                fakeSession("w", name = "in a workspace"),
                fakeSession("t", name = "top").copy(workspaceRoot = true),
                fakeSession("u", name = "top attached").copy(workspaceRoot = true),
                fakeSession("v", name = "attached in a workspace"),
                fakeSession("t2", name = "top review", parent = "t"),
            )
        val body = sessions(listed = listed, attached = setOf("u", "v")).body() as SessionsBody.Sessions
        assertEquals(listOf("u", "v"), body.attached.map { it.session.id })
        assertEquals(listOf("t", "t2"), body.topLevel.map { it.session.id })
        assertEquals(listOf("w"), body.others.map { it.session.id })
        // a machine with no top-level session has none to head
        val plain = sessions(listed = listOf(fakeSession("w"))).body() as SessionsBody.Sessions
        assertTrue(plain.topLevel.isEmpty())
    }

    @Test
    fun companionsSitUnderTheirParentInTheCoresOrderAndGoWithTheirFamily() {
        // the core lists every companion after all the parents
        val listed =
            listOf(
                fakeSession("a", name = "api"),
                fakeSession("b", name = "build"),
                fakeSession("a2", name = "api review", parent = "a"),
            )

        fun body(attached: Set<String>) = sessions(listed = listed, attached = attached).body() as SessionsBody.Sessions
        val none = body(emptySet())
        assertEquals(listOf("a", "a2", "b"), none.others.map { it.session.id })
        assertEquals(listOf(null, "api", null), none.others.map { it.companionOf })
        // attaching the parent, or only its companion, takes the whole family to the Attached group
        for (attached in listOf(setOf("a"), setOf("a2"))) {
            val body = body(attached)
            assertEquals(listOf("a", "a2"), body.attached.map { it.session.id })
            assertEquals(listOf("a", "a2").map { it in attached }, body.attached.map { it.attached })
            assertEquals(listOf("b"), body.others.map { it.session.id })
        }
    }

    @Test
    fun anAgtermSessionBesideNgtermsNamesItsAppAndOffersNoChatView() {
        val agterm = MachinePeer(PeerKind.AGTERM, fakePeerCapabilities(PeerKind.AGTERM))
        val listed = listOf(fakeSession("own"), fakeSession("theirs", peer = PeerKind.AGTERM))
        val both = sessions(listed = listed).copy(sessionPeers = mapOf("theirs" to agterm))
        val lines = (both.body() as SessionsBody.Sessions).others.associateBy { it.session.id }
        assertEquals(listOf(null, null), listOf(lines["own"]?.peer, lines["own"]?.noChatOn))
        assertEquals(listOf("agterm", "agterm"), listOf(lines["theirs"]?.peer, lines["theirs"]?.noChatOn))

        // a machine that runs agterm alone says so once, in its top row: its rows only lose the chat view
        val alone = sessions(listed = listed.drop(1)).copy(peer = agterm)
        val line = (alone.body() as SessionsBody.Sessions).others.single()
        assertEquals(listOf(null, "agterm"), listOf(line.peer, line.noChatOn))
    }

    @Test
    fun aMissingNgtermctlIsTheShellsWordsForIt() {
        assertTrue(isMissingCli("/bin/sh: 1: ngtermctl: not found"))
        assertTrue(isMissingCli("bash: line 1: ngtermctl: command not found"))
        assertTrue(isMissingCli("env: 'ngtermctl': No such file or directory"))
        assertFalse(isMissingCli("build-01 gave no answer; nothing was created"))
        assertFalse(isMissingCli("session not found"))
    }

    @Test
    fun anEndedSessionAndAPageRowAreNotAttachable() {
        assertTrue(fakeSession("s1").attachable)
        assertFalse(fakeSession("s1").copy(ended = true).attachable)
        assertFalse(fakeSession("p1").copy(page = "file").attachable)
    }

    @Test
    fun anEndedSessionWhoseScratchRunsIsAttachable() {
        assertTrue(fakeSession("s1").copy(ended = true, scratch = "SCRATCH").attachable)
        assertFalse(fakeSession("p1").copy(page = "file", scratch = "SCRATCH").attachable)
    }

    @Test
    fun theShownRowsLeaveOutWhatTheSearchAndTheCollapsedSessionsHide() {
        val listed = listOf(fakeSession("s1", name = "api"), fakeSession("s2", parent = "s1"), fakeSession("s3"))
        val shown =
            listOf(
                ShownSession("s1", 1u, collapsed = true, collapsible = true),
                ShownSession("s3", 0u, collapsed = false, collapsible = false),
            )
        val body = sessions(listed = listed).copy(shown = shown).body() as SessionsBody.Sessions
        assertEquals(listOf("s1", "s3"), body.others.map { it.session.id })
        val head = body.others.first()
        assertEquals(Triple(1, true, true), Triple(head.companions, head.collapsed, head.collapsible))
    }

    @Test
    fun aFamilyWhoseHiddenCompanionIsAttachedStaysUnderAttached() {
        val listed = listOf(fakeSession("s1"), fakeSession("s2", parent = "s1"), fakeSession("s3"))
        val shown =
            listOf(
                ShownSession("s1", 1u, collapsed = true, collapsible = true),
                ShownSession("s3", 0u, collapsed = false, collapsible = false),
            )
        val body = sessions(listed = listed, attached = setOf("s2")).copy(shown = shown).body() as SessionsBody.Sessions
        assertEquals(listOf("s1"), body.attached.map { it.session.id })
        assertEquals(listOf("s3"), body.others.map { it.session.id })
    }

    @Test
    fun aSearchThatLeavesNoRowSaysWhatItLookedFor() {
        val listed = listOf(fakeSession("s1"))
        val body = sessions(listed = listed, failure = "no answer").copy(query = "zzz", shown = emptyList()).body()
        assertEquals(SessionsBody.NoMatch("zzz", "no answer"), body)
    }
}
