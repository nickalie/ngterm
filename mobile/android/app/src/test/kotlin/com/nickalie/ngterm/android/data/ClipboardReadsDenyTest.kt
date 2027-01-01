package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.android.testStore
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakeClipboardReadConsent
import com.nickalie.ngterm.core.ffi.ClipboardReadConsent
import com.nickalie.ngterm.core.ffi.ClipboardReadFacts
import com.nickalie.ngterm.core.ffi.ClipboardReply
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.PaneClipboard
import com.nickalie.ngterm.core.ffi.PaneEnd
import com.nickalie.ngterm.core.ffi.PaneRef
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import kotlin.coroutines.EmptyCoroutineContext

/**
 * What the user's Deny of a clipboard read counts for: the clip its prompt showed, in that terminal, until the
 * clipboard holds a new one or the terminal's connection ends.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ClipboardReadsDenyTest {
    @get:Rule
    val dir = TemporaryFolder()

    private lateinit var core: FakeMobileCore
    private val clipboard = MemoryClipboard().apply { text = "copied text" }
    private val pane = PaneRef("m1", "s1", "P1")
    private val sibling = PaneRef("m1", "s2", "P2")
    private val copied = part("text/plain", "copied text")
    private val denied = ClipboardReply.Deny.key()

    private fun TestScope.reads(
        device: DeviceClipboard = clipboard,
        consent: (ClipboardReadFacts) -> ClipboardReadConsent = ::fakeClipboardReadConsent,
    ): ClipboardReads {
        val connections = Connections(this, { 0L }) { sink -> FakeMobileCore(sink).also { core = it } }
        return ClipboardReads(
            backgroundScope,
            connections,
            ClipboardTrust(testStore(dir.root, "clipboard")),
            device,
            EmptyCoroutineContext,
            consent,
        )
    }

    // [clipboard], whose data [take] hands over
    private fun device(take: (List<String>, Boolean) -> ClipboardSnapshot) =
        object : DeviceClipboard by clipboard {
            override fun take(
                mimes: List<String>,
                list: Boolean,
            ) = take(mimes, list)
        }

    private fun request(
        id: ULong,
        pane: PaneRef = this.pane,
        listOnly: Boolean = false,
        granted: Boolean = false,
    ) = core.emit(
        MobileEvent.ClipboardReadRequest(
            pane,
            id,
            PaneClipboard.STANDARD,
            listOnly,
            if (listOnly) emptyList() else listOf("text/plain"),
            listOnly,
            granted,
            granted,
        ),
    )

    /** The answers given, as (read id, reply) pairs that compare by their bytes. */
    private fun answers() =
        core.calls
            .filter { it.method == "answerClipboardRead" }
            .map { (it.args[3] as ULong) to (it.args[4] as ClipboardReply).key() }

    private suspend fun ClipboardReads.shown(read: ClipboardRead) = checkNotNull(preview(read))

    private fun ClipboardReads.waiting() = pending.value.map { it.readId }

    @Test
    fun aDeniedClipIsRefusedToItsTerminalUnaskedUntilTheClipboardHoldsANewOne() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            val read = reads.pending.value.single()
            reads.shown(read)
            reads.deny(read)
            request(2u)
            request(3u, granted = true)
            runCurrent()
            assertEquals("no question for the same clip", emptyList<ULong>(), reads.waiting())
            assertEquals(listOf(1uL to denied, 2uL to denied, 3uL to denied), answers())
            assertEquals("a refused read takes no data", 1, clipboard.reads)

            request(4u, sibling)
            runCurrent()
            assertEquals("another terminal asks", listOf<ULong>(4u), reads.waiting())

            clipboard.text = "copied text"
            request(5u)
            runCurrent()
            assertEquals("a new clip asks, also with the same content", listOf<ULong>(4u, 5u), reads.waiting())
        }

    @Test
    fun aDeniedSensitiveClipIsRefusedOnAnAlwaysAllowedMachine() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(0u)
            val first = reads.pending.value.single()
            reads.allowAlways(first, reads.shown(first))
            clipboard.sensitive = true
            request(1u)
            runCurrent()
            reads.deny(reads.pending.value.single())
            request(2u)
            runCurrent()
            assertEquals(emptyList<ULong>(), reads.waiting())
            assertEquals(listOf(0uL to allowed(copied), 1uL to denied, 2uL to denied), answers())

            clipboard.sensitive = false
            request(3u)
            runCurrent()
            assertEquals("the machine is still allowed", 3uL to allowed(copied), answers().last())
        }

    @Test
    fun aListingOfADeniedClipIsStillAnswered() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            reads.deny(reads.pending.value.single())
            request(2u, listOnly = true)
            runCurrent()
            assertEquals(2uL to allowed(available = listOf("text/plain")), answers().last())
        }

    @Test
    fun aDenyAnswersTheTerminalsReadsOfThatClipAlreadyWaiting() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            request(2u)
            request(3u, sibling)
            reads.deny(reads.pending.value.first())
            assertEquals("another terminal's read still asks", listOf<ULong>(3u), reads.waiting())
            assertEquals(listOf(1uL to denied, 2uL to denied), answers())
        }

    @Test
    fun aDenyCountsForTheClipItsPromptShowedAndNotForALaterOne() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            request(2u)
            val first = reads.pending.value.first()
            reads.shown(first)
            clipboard.text = "copied later"
            reads.deny(first)
            assertEquals("the waiting read is of the new clip", listOf<ULong>(2u), reads.waiting())
            request(3u)
            runCurrent()
            assertEquals(listOf<ULong>(2u, 3u), reads.waiting())
            assertEquals(listOf(1uL to denied), answers())
        }

    @Test
    fun aDenyInOneTerminalLeavesTheReadsOfAnotherWaiting() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u, sibling)
            reads.deny(reads.pending.value.single())
            clipboard.text = "copied later"
            request(2u, sibling)
            request(3u)
            runCurrent()
            clipboard.text = null
            reads.deny(reads.pending.value.single { it.pane == pane })
            assertEquals("the other terminal's read is of a new clip", listOf<ULong>(2u), reads.waiting())
            assertEquals(listOf(1uL to denied, 3uL to denied), answers())
        }

    @Test
    fun aClipDeniedWhileAGrantedReadTakesItIsNotHandedOver() =
        runTest {
            lateinit var reads: ClipboardReads
            val denying =
                device { mimes, list ->
                    reads.pending.value
                        .firstOrNull()
                        ?.let(reads::deny)
                    clipboard.take(mimes, list)
                }
            reads = reads(device = denying)
            advanceUntilIdle()
            request(1u)
            request(2u, granted = true)
            runCurrent()
            assertEquals(emptyList<ULong>(), reads.waiting())
            assertEquals(listOf(1uL to denied, 2uL to denied), answers())
        }

    @Test
    fun aSensitiveClipDeniedJustBeforeAnotherReadAsksAboutItIsNotAskedAbout() =
        runTest {
            lateinit var reads: ClipboardReads
            reads =
                reads { facts ->
                    if (facts.sensitive) {
                        reads.pending.value
                            .firstOrNull()
                            ?.let(reads::deny)
                    }
                    fakeClipboardReadConsent(facts)
                }
            advanceUntilIdle()
            clipboard.sensitive = true
            request(1u)
            request(2u, granted = true)
            runCurrent()
            assertEquals(emptyList<ULong>(), reads.waiting())
            assertEquals(listOf(1uL to denied, 2uL to denied), answers())
        }

    @Test
    fun aRefusalTheUserDidNotMakeCountsForNoLaterRead() =
        runTest {
            var failing = true
            val flaky =
                device { mimes, list ->
                    if (failing) error("the provider failed")
                    clipboard.take(mimes, list)
                }
            val reads = reads(device = flaky)
            advanceUntilIdle()
            request(1u)
            assertNull(reads.preview(reads.pending.value.single()))
            failing = false
            request(2u)
            assertEquals("a failed read", listOf<ULong>(2u), reads.waiting())

            // the core refused it: its pane was hidden, as when the app goes to the background
            val dismissed = reads.pending.value.single()
            core.emit(MobileEvent.ClipboardReadDismiss(pane, 2u))
            reads.deny(dismissed)
            request(3u)
            assertEquals("a read taken back", listOf<ULong>(3u), reads.waiting())
            assertEquals(listOf(1uL to denied), answers())
        }

    @Test
    fun aDenyEndsWithTheTerminalsConnection() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            val ends = listOf(MobileEvent.PaneAttached(pane), MobileEvent.PaneEnded(pane, PaneEnd.Exited(0u, null)))
            ends.forEachIndexed { index, end ->
                request(index.toULong())
                reads.deny(reads.pending.value.single())
                core.emit(end)
            }
            request(9u)
            runCurrent()
            assertEquals(listOf<ULong>(9u), reads.waiting())
        }

    @Test
    fun alwaysAllowOnTheMachineForgetsADeny() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            reads.deny(reads.pending.value.single())
            request(2u, sibling)
            val other = reads.pending.value.single()
            reads.allowAlways(other, reads.shown(other))
            request(3u)
            runCurrent()
            assertEquals("the machine's reads are answered", 3uL to allowed(copied), answers().last())
        }

    @Test
    fun askAgainForTheMachineForgetsADeny() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            reads.deny(reads.pending.value.single())
            reads.revoke("m1")
            request(2u)
            runCurrent()
            assertEquals(listOf<ULong>(2u), reads.waiting())
        }

    @Test
    fun aClipboardWithNoSignHasNoNewClipToAskAbout() =
        runTest {
            val reads = reads()
            advanceUntilIdle()
            request(1u)
            reads.deny(reads.pending.value.single())
            clipboard.text = null
            request(2u)
            runCurrent()
            assertEquals(listOf(1uL to denied, 2uL to denied), answers())
            assertEquals(emptyList<ULong>(), reads.waiting())
        }

    @Test
    fun aClipboardWhoseSignFailsToReadStillTakesADeny() =
        runTest {
            val failing =
                object : DeviceClipboard by clipboard {
                    override fun clip(): Long = error("the system clipboard failed")
                }
            val reads = reads(device = failing)
            advanceUntilIdle()
            request(1u)
            reads.deny(reads.pending.value.single())
            request(2u)
            runCurrent()
            assertEquals(listOf(1uL to denied, 2uL to denied), answers())
        }
}
