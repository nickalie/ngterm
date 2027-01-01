package com.nickalie.ngterm.android.data

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringSetPreferencesKey
import com.nickalie.ngterm.core.ffi.ClipboardPart
import com.nickalie.ngterm.core.ffi.ClipboardReadConsent
import com.nickalie.ngterm.core.ffi.ClipboardReadFacts
import com.nickalie.ngterm.core.ffi.ClipboardReply
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.clipboardReadConsent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.updateAndGet
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.concurrent.ConcurrentHashMap
import kotlin.coroutines.CoroutineContext

/**
 * The device's clipboard per MIME type, as a program's reads see it (text as `text/plain`). [take] reads one clip
 * once: each of [mimes] it holds, in that order, the types it holds when [list] asks, and whether the device marks
 * that same clip sensitive; nothing when it holds none (or the app may not read it). [clip] is the system's sign of the
 * clip it holds, which each new clip changes: [NO_CLIP] when it holds none (or the app may not read it). It reads no
 * data, so Android shows no notice of it.
 */
interface DeviceClipboard {
    fun take(
        mimes: List<String>,
        list: Boolean,
    ): ClipboardSnapshot

    fun clip(): Long

    companion object {
        const val NO_CLIP = 0L
    }
}

/**
 * The machines whose programs may read the clipboard without asking ("Always allow on build-01"), kept in [store]
 * (Preferences DataStore) by machine id. Settings lists and revokes them.
 */
class ClipboardTrust(
    private val store: DataStore<Preferences>,
) {
    /** The trusted machines' ids. */
    val machines: Flow<Set<String>> = store.data.map { it[TRUSTED].orEmpty() }

    /** Lets [machineId]'s programs read the clipboard without asking. */
    suspend fun allow(machineId: String) {
        store.edit { it[TRUSTED] = it[TRUSTED].orEmpty() + machineId }
    }

    /** Asks again before [machineId]'s programs read the clipboard. */
    suspend fun revoke(machineId: String) {
        store.edit { it[TRUSTED] = it[TRUSTED].orEmpty() - machineId }
    }

    private companion object {
        val TRUSTED = stringSetPreferencesKey("clipboard_read_machines")
    }
}

/**
 * A program's read of the clipboard waiting for the user's answer: the [mimes] it wants (text as `text/plain`) and,
 * with [list], the types the clipboard holds; [canRemember] when an Allow may keep a grant for the program in its
 * terminal (the Kitty protocol's password), [granted] when the program holds one. [listOnly] reads ask only which
 * types it holds.
 */
data class ClipboardRead(
    val pane: PaneRef,
    val readId: ULong,
    val listOnly: Boolean,
    val mimes: List<String> = listOf("text/plain"),
    val list: Boolean = false,
    val canRemember: Boolean = false,
    val granted: Boolean = false,
) {
    /** Whether it asks for data: it is no listing of the types, and names at least one. */
    internal val asksData: Boolean get() = !listOnly && mimes.isNotEmpty()
}

/**
 * What the clipboard holds of a read's types: each one it holds, the types it holds when the read asked, and whether
 * the device marks the clip [sensitive] (a password manager's, an exported key). [clip] is the sign of the clip it was
 * taken from ([DeviceClipboard.clip]).
 */
data class ClipboardSnapshot(
    val contents: List<ClipboardPart>,
    val available: List<String>,
    val sensitive: Boolean = false,
    val clip: Long = DeviceClipboard.NO_CLIP,
)

/**
 * The clipboard reads of shown panes' programs (Ghostty's `clipboard-read = ask`): each waits in [pending] for the
 * user's Allow, Always or Deny, unless its machine is in [trust] or the program holds a grant in its terminal, which
 * answer it at once. A read that discloses no data (a listing of the types, or one asking for no type) is answered at
 * once too. A read that would hand over a clip the device marks sensitive always asks, with the snapshot that showed
 * it, and its answer is for that one read ([asksOnce]): it keeps no grant and trusts no machine. The rule is the
 * core's ([consent], its `clipboard_read_consent`; the app's tests, which run without the native library, give their
 * own). The prompt shows what the read would hand over ([preview]); its Allow hands over exactly that. A Deny counts
 * for the clip its prompt showed, in that terminal ([RefusedClips]): reads of that clip there are refused unasked,
 * those already waiting too, until the clipboard holds a new one or the terminal attaches anew. A read the
 * core dismisses (its pane hidden, detached, lost or exited: the core denied it) leaves [pending]. The core's own
 * thread delivers the requests and dismissals in order, and both are taken on it, so a dismissal never overtakes its
 * request. The clipboard is never read on that thread (another app's image is a content provider's stream, which may
 * take its time and would stop every machine's traffic with it): an unasked read's snapshot is taken on [io], one
 * read at a time in the order they came, and a read dismissed meanwhile goes unanswered (one the clipboard fails
 * to hand over is refused).
 */
class ClipboardReads(
    private val scope: CoroutineScope,
    private val connections: Connections,
    private val trust: ClipboardTrust,
    private val clipboard: DeviceClipboard,
    private val io: CoroutineContext = Dispatchers.IO,
    private val consent: (ClipboardReadFacts) -> ClipboardReadConsent = { clipboardReadConsent(it) },
) {
    private val pendingState = MutableStateFlow<List<ClipboardRead>>(emptyList())

    // what each read's prompt showed, kept so the prompt shows the same snapshot again when it comes back
    private val shown = ConcurrentHashMap<ClipboardRead, ClipboardSnapshot>()

    // the trusted machines, read on the core's thread: the store's, and each Always at once, until the store has it.
    // Until the store's first value lands, every read asks (the safe side).
    private val trustedState = MutableStateFlow<Set<String>>(emptySet())
    private val unsaved = MutableStateFlow<Set<String>>(emptySet())

    // the reads answered unasked whose snapshot is still to be taken, in the order they came; a dismissal takes a read
    // out of [unanswered], and only a read still in it is answered
    private val unasked = Channel<ClipboardRead>(Channel.UNLIMITED)
    private val unanswered: MutableSet<ClipboardRead> = ConcurrentHashMap.newKeySet()
    private val rule = ReadConsent(consent) { it in trustedState.value }
    private val refused = RefusedClips(clipboard)

    /** The machines whose reads are answered unasked, as this class last heard. */
    internal val trusted: StateFlow<Set<String>> = trustedState.asStateFlow()

    /** The reads waiting for an answer, oldest first: the prompt shows the first. */
    val pending: StateFlow<List<ClipboardRead>> = pendingState.asStateFlow()

    init {
        scope.launch {
            trust.machines.collect { stored ->
                val waiting = unsaved.updateAndGet { it - stored }
                trustedState.value = stored + waiting
            }
        }
        // the reads [answerUnasked] queued, answered in the order they came, each snapshot taken on [io]
        scope.launch {
            for (read in unasked) {
                withContext(io) {
                    if (read in unanswered) settle(read)
                }
            }
        }
        connections.listen(::onEvent)
    }

    private fun onEvent(event: MobileEvent) {
        when (event) {
            is MobileEvent.ClipboardReadRequest -> {
                val read =
                    ClipboardRead(
                        event.pane,
                        event.readId,
                        event.listOnly,
                        event.mimes,
                        event.list,
                        event.canRemember,
                        event.granted,
                    )
                // a terminal with a refused clip needs the clipboard's sign, which is not asked for on this thread
                if ((read.asksData && read.pane in refused) || !rule.asks(read)) {
                    answerUnasked(read)
                } else {
                    pendingState.update { it + read }
                }
            }

            is MobileEvent.ClipboardReadDismiss -> {
                // [unanswered] first: [settle] takes a read out of it last, so it sees a dismissal that raced it
                unanswered.removeAll { it.pane == event.pane && it.readId == event.readId }
                pendingState.update { reads ->
                    reads.filterNot { it.pane == event.pane && it.readId == event.readId }
                }
                shown.keys.removeAll { it.pane == event.pane && it.readId == event.readId }
            }

            is MobileEvent.PaneAttached -> {
                refused.forget { it == event.pane }
            }

            is MobileEvent.PaneEnded -> {
                refused.forget { it == event.pane }
            }

            else -> {}
        }
    }

    /**
     * What [read]'s Allow would hand over, read once (off the main thread) and kept for that Allow; null when the
     * clipboard failed to read (a provider's or the system clipboard's RuntimeException), which refuses [read] as an
     * unasked read's failure does: a failed read is not an empty clipboard.
     */
    suspend fun preview(read: ClipboardRead): ClipboardSnapshot? =
        shown[read] ?: try {
            withContext(io) { clipboard.snapshot(read) }.also { if (read in pending.value) shown[read] = it }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: RuntimeException) {
            refuse { it == read }
            null
        }

    /**
     * Hands [read]'s program [shown], what its prompt showed ([preview]), this once: never a fresh read the user didn't
     * see. [remember] keeps a grant for the program in its terminal, where the read can keep one and [shown] is
     * not for this one read ([asksOnce]).
     */
    fun allow(
        read: ClipboardRead,
        shown: ClipboardSnapshot,
        remember: Boolean = false,
    ) {
        this.shown.remove(read)
        pendingState.update { it - read }
        connections.core.reply(read, shown.allowed(remember && read.canRemember && !asksOnce(read, shown)))
    }

    /**
     * Whether an Allow of [read] handing over [shown] is for that one read: it keeps no grant, trusts no machine, and
     * the prompt offers neither.
     */
    fun asksOnce(
        read: ClipboardRead,
        shown: ClipboardSnapshot,
    ): Boolean = rule.of(read, shown) == ClipboardReadConsent.ASK_ONCE

    /**
     * Allows [read] as [allow] does, and lets its machine's programs read the clipboard from now on unasked: the
     * machine's other reads already waiting are answered too, as unasked reads are. An Allow for one read
     * ([asksOnce]) stays that.
     */
    fun allowAlways(
        read: ClipboardRead,
        shown: ClipboardSnapshot,
        remember: Boolean = false,
    ) {
        if (asksOnce(read, shown)) return allow(read, shown)
        val machine = read.pane.machineId
        unsaved.update { it + machine }
        trustedState.update { it + machine }
        scope.launch { trust.allow(machine) }
        refused.forget { it.machineId == machine }
        var answered = emptyList<ClipboardRead>()
        // a read [settle] is still moving into [pending] (still in [unanswered]) stays: settle's end decides it, and
        // a requeue would find its entry used up
        pendingState.update { reads ->
            val (same, others) =
                reads.partition { it == read || (it.pane.machineId == machine && it !in unanswered) }
            answered = same
            others
        }
        this.shown.remove(read)
        connections.core.reply(read, shown.allowed(remember && read.canRemember))
        for (each in answered - read) {
            this.shown.remove(each)
            answerUnasked(each)
        }
    }

    /** The machines whose programs read the clipboard unasked, as stored: what Settings lists. */
    val alwaysAllowed: Flow<Set<String>> get() = trust.machines

    /** Asks again before [machineId]'s programs read the clipboard (Settings' Ask again). */
    suspend fun revoke(machineId: String) {
        unsaved.update { it - machineId }
        trustedState.update { it - machineId }
        refused.forget { it.machineId == machineId }
        trust.revoke(machineId)
    }

    /**
     * The user refuses [read]: its program reads an empty clipboard (OSC 52) or is told it was refused, and so does
     * each read of the same clip in that terminal, waiting or later. A prompt that showed nothing yet was about the
     * clip the clipboard holds now.
     */
    fun deny(read: ClipboardRead) {
        if (read !in pending.value) return
        val now = refused.current()
        refused.add(read.pane, shown[read]?.clip ?: now)
        refuse { it == read || (it.pane == read.pane && refused.covers(it.pane) { shown[it]?.clip ?: now }) }
    }

    // refuses the reads in [pending] that [matches]; on its own it is the app's refusal, which counts for no later read
    private fun refuse(matches: (ClipboardRead) -> Boolean) {
        var gone = emptyList<ClipboardRead>()
        pendingState.update { reads ->
            val (matching, others) = reads.partition(matches)
            gone = matching
            others
        }
        for (each in gone) {
            shown.remove(each)
            connections.core.reply(each, ClipboardReply.Deny)
        }
    }

    // answers [read] off the caller's thread (the core's, or the main thread)
    private fun answerUnasked(read: ClipboardRead) {
        unanswered += read
        unasked.trySend(read)
    }

    // refuses [read] when it asks for the clip the user refused to its terminal; else answers it with what it takes of
    // the clipboard (a failed read refuses this read, not every later one), or asks about it after all, showing that: a
    // clip marked sensitive, or a permission that went meanwhile or never was
    private fun settle(read: ClipboardRead) {
        val isRefused = read.asksData && refused.covers(read.pane)
        val asks = !isRefused && rule.asks(read)
        val taken = if (isRefused || asks) null else clipboard.takeUnrefused(read, refused)
        if (!asks && (taken == null || rule.of(read, taken) == ClipboardReadConsent.UNASKED)) {
            val reply = taken?.allowed(remember = false) ?: ClipboardReply.Deny
            if (unanswered.remove(read)) connections.core.reply(read, reply)
            return
        }
        taken?.let { shown[read] = it }
        pendingState.update { it + read }
        if (!unanswered.remove(read)) {
            pendingState.update { it - read }
            shown.remove(read)
        } else if (taken != null && refused.covers(read.pane) { taken.clip }) {
            // refused while it moved into [pending], where [deny] did not see it yet
            refuse { it == read }
        }
    }
}

// answers [read] with [reply]
private fun MobileCoreInterface.reply(
    read: ClipboardRead,
    reply: ClipboardReply,
) {
    try {
        answerClipboardRead(read.pane.machineId, read.pane.sessionId, read.pane.paneId, read.readId, reply)
    } catch (_: MobileException) {
        // the core has stopped: no program is left waiting
    }
}

// the most types a listing names (Ghostty's clipboard_response.zig)
private const val MAX_LISTED = 16

/** How a read is answered, by the core's rule [consent], on a machine [trusted] or not. */
private class ReadConsent(
    private val consent: (ClipboardReadFacts) -> ClipboardReadConsent,
    private val trusted: (machineId: String) -> Boolean,
) {
    /** Whether [read] asks, as far as is known before the clipboard is read. */
    fun asks(read: ClipboardRead) = of(read, read.asksData, sensitive = false) != ClipboardReadConsent.UNASKED

    /** For [read] handing over what was [taken]. */
    fun of(
        read: ClipboardRead,
        taken: ClipboardSnapshot,
    ) = of(read, discloses = taken.contents.isNotEmpty(), sensitive = taken.sensitive)

    private fun of(
        read: ClipboardRead,
        discloses: Boolean,
        sensitive: Boolean,
    ) = consent(ClipboardReadFacts(discloses, read.granted, trusted(read.pane.machineId), sensitive))
}

// what [read] takes from the clipboard, read once
private fun DeviceClipboard.snapshot(read: ClipboardRead): ClipboardSnapshot {
    val taken = take(if (read.listOnly) emptyList() else read.mimes, read.list)
    return taken.copy(available = taken.available.take(MAX_LISTED))
}

// an unasked read's snapshot; null when the clipboard failed to hand it over, or the user refused that clip meanwhile
private fun DeviceClipboard.takeUnrefused(
    read: ClipboardRead,
    refused: RefusedClips,
): ClipboardSnapshot? =
    try {
        snapshot(read).takeUnless { read.asksData && refused.covers(read.pane) { it.clip } }
    } catch (_: RuntimeException) {
        null
    }

/** The Allow that hands over this snapshot, keeping a grant with [remember]. */
private fun ClipboardSnapshot.allowed(remember: Boolean) = ClipboardReply.Allow(contents, available, remember)
