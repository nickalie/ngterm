package com.nickalie.ngterm.core.fake

import com.nickalie.ngterm.core.ffi.AgentCommand
import com.nickalie.ngterm.core.ffi.AskReply
import com.nickalie.ngterm.core.ffi.ChatEvent
import com.nickalie.ngterm.core.ffi.ClipboardReadConsent
import com.nickalie.ngterm.core.ffi.ClipboardReadFacts
import com.nickalie.ngterm.core.ffi.ClipboardReply
import com.nickalie.ngterm.core.ffi.ClipboardWriteStatus
import com.nickalie.ngterm.core.ffi.EventSink
import com.nickalie.ngterm.core.ffi.HostKeyStore
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.MachineState
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.NoHandle
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageEnd
import com.nickalie.ngterm.core.ffi.PageException
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageSessionState
import com.nickalie.ngterm.core.ffi.PageTarget
import com.nickalie.ngterm.core.ffi.PageTheme
import com.nickalie.ngterm.core.ffi.PairingOutcome
import com.nickalie.ngterm.core.ffi.PairingRequest
import com.nickalie.ngterm.core.ffi.PairingStep
import com.nickalie.ngterm.core.ffi.Pane
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.PaneSize
import com.nickalie.ngterm.core.ffi.PeerCapabilities
import com.nickalie.ngterm.core.ffi.PeerKind
import com.nickalie.ngterm.core.ffi.PhoneDevice
import com.nickalie.ngterm.core.ffi.PickReply
import com.nickalie.ngterm.core.ffi.QuestionOutcome
import com.nickalie.ngterm.core.ffi.RemotePage
import com.nickalie.ngterm.core.ffi.RemoteSession
import com.nickalie.ngterm.core.ffi.UploadCancel
import com.nickalie.ngterm.core.ffi.UploadProgress
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withContext
import kotlin.coroutines.CoroutineContext
import kotlin.coroutines.EmptyCoroutineContext

/** One call the app made on a [FakeMobileCore]: the method's name and its arguments, in order. */
data class FakeCall(
    val method: String,
    val args: List<Any?> = emptyList(),
)

/**
 * A [MobileCoreInterface] with no native library behind it, for the app's JVM and UI tests. It records every call in
 * [calls], keeps each machine's sessions in [sessions], hands [sink] the events a test [emit]s, and throws the
 * failure a test queued with [failNext] from that method's next call. A suspending method's next call can be held open
 * with [holds]: it is recorded and takes its queued failure at once, then waits for the gate before going on.
 *
 * It follows the real core's rules (crates/ngterm-mobile, api.rs and actor.rs) where the app sees them:
 * - [connect] reports [MachineState.Connected] as a [MobileEvent.MachineState] when the machine was not connected
 *   (or was connected as another record: an edited machine connects anew, one only renamed or given
 *   another connect timeout keeps its connection);
 *   a connect that fails reports [MachineState.Unreachable] with the failure's reason before it throws
 *   [MobileException.Unreachable];
 *   [disconnect] reports nothing and forgets the machine's listing; [useKey] puts the key in the record the machine
 *   is connected with and keeps the connection, so a connect with that key is no edit;
 * - host keys, when the fake has [hosts] and [hostKeys] names the key a machine's host offers: a pinned key that
 *   matches connects; another pinned key reports [MobileEvent.HostKeyChanged] with both and fails ([HOST_KEY_CHANGED]);
 *   no pin reports [MobileEvent.HostKeyUnknown] and the connect waits for [answerHostKey], which pins the key through
 *   [hosts] and connects when it trusts the key on offer, and fails ([HOST_KEY_REFUSED]) otherwise; a [disconnect]
 *   while it waits cancels it ([MobileException.Cancelled]); [hosts] is called in [hostsContext], which a test whose
 *   store blocks gives a thread of its own, as the real core calls it on its own thread and waits;
 * - sign-ins, when [signIns] names what a machine's host asks the user to sign in with: after its host key, the
 *   connect reports [MobileEvent.SignInRequested] and waits for [finishSignIn], which connects it once signed in and
 *   fails it ([SIGN_IN_UNFINISHED]) otherwise; a [disconnect] while it waits cancels it ([MobileException.Cancelled]);
 * - [listSessions] keeps what it answers as the machine's listing and also delivers it as a [MobileEvent.Tree];
 *   [createSession] does the same with the listing that has the new session, and [duplicateSession] with the listing
 *   that has the copy right after its source (a session of its own in the source's directory, named as a created one;
 *   [MobileException.Remote] for a source the machine doesn't have);
 * - [endSession] ends a session of [sessions] whether listed or not ([MobileException.Remote] for one the machine
 *   doesn't have) and delivers a [MobileEvent.Tree] only when a listing is kept; [renameSession] renames one the same
 *   way;
 * - [attachSession] and [showPane] take only a session of the machine's last listing ([MobileException.NotListed]
 *   otherwise), not of [sessions]: seeding [sessions] without listing them is refused, as the real core refuses a
 *   session it has not listed;
 * - a session given [panes] has those panes: [showPane] takes only one the session had at the machine's last listing
 *   ([MobileException.Remote] with [UNKNOWN_PANE] otherwise), as the real core resolves a pane through the kept
 *   listing, so a pane added since (a split) needs a new listing first. A session not in [panes] takes any pane.
 *
 * - [showPane] hands back the same handle for a pane already shown; [hidePane], [detachSession] (its session's
 *   panes) and [disconnect] (its machine's) hide panes, and [shownPanes] lists those still shown.
 *
 * - [openChat] takes only a shown pane ([MobileException.Remote] with [NOT_SHOWN] otherwise) and [openChats] lists the
 *   chats open; [closeChat] and hiding the pane close one. [loadOlder] answers a chat's next page of [olderPages]
 *   (empty once none is left; [MobileException.Remote] with [NOT_OPEN] for a chat not open), and [agentCommands] the
 *   pane's [catalogs] entry ([MobileException.Remote] for a pane with none, as an origin without a catalog answers).
 *   [uploadFile] tells half the bytes sent, waits on the test's gate, then tells all, waits on the `uploadFile.saving`
 *   gate when a test set one (the machine storing what it got), and answers `/state/uploads/1/<name>`, keeping what it
 *   took in [uploads].
 *   Chat events themselves are what a test [emit]s.
 *
 * - [pair] reports the machine's [pairingSteps] and ends as its [pairingOutcomes] says ([PairingOutcome.NotACode] for
 *   one with none), and [cancelPairing] cancels one held at its gate; [answerQuestion] takes one answer to a question
 *   that a session of [sessions] holds, and answers [QuestionOutcome.Ended] for any other;
 * - pages are what a test [emit]s: a report changes what the open page shows, a hide and a close tell of themselves, a
 *   step and a reload command the web view, and a page session tells what [pages] holds for it; a detach and a
 *   disconnect close the pages of what they leave.
 *
 * [showPane] returns what [paneFactory] makes; the default is a `Pane(NoHandle)`, a placeholder whose methods must not
 * be called (they would reach the native library): a test that drives a pane subclasses it.
 */
@Suppress("TooManyFunctions") // the core's whole interface, and the hooks a test drives its waits with
class FakeMobileCore(
    private val sink: EventSink? = null,
    private val hosts: HostKeyStore? = null,
    private val hostsContext: CoroutineContext = EmptyCoroutineContext,
) : MobileCoreInterface {
    private val recorded = mutableListOf<FakeCall>()
    private val records = mutableMapOf<String, Machine>()
    private val questions = mutableMapOf<String, Question>()

    private class Question(
        val offered: String,
        // trusted or not; null when a disconnect overtook the question
        val answer: CompletableDeferred<Boolean?> = CompletableDeferred(),
    )

    /** The host key each host offers (OpenSSH's `SHA256:` fingerprint), by host name; a host not here offers none. */
    val hostKeys: MutableMap<String, String> = mutableMapOf()

    /** The machines whose connect waits for [answerHostKey], by id, with the key on offer. */
    val waitingForHostKey: Map<String, String> get() = questions.mapValues { it.value.offered }

    /** What each host asks the user to sign in with, by host name: its message and the link in it. */
    val signIns: MutableMap<String, FakeSignIn> = mutableMapOf()

    // each machine's connect waiting for the user to sign in: signed in or not; null when a disconnect overtook it
    private val signInWaits = mutableMapOf<String, CompletableDeferred<Boolean?>>()

    /** The machines whose connect waits for [finishSignIn]. */
    val waitingForSignIn: Set<String> get() = signInWaits.keys.toSet()

    /** Ends the wait of [machineId]'s connect for the user to sign in: [signedIn] connects it, else it fails. */
    fun finishSignIn(
        machineId: String,
        signedIn: Boolean = true,
    ) {
        signInWaits.remove(machineId)?.complete(signedIn)
    }

    private val failures = mutableMapOf<String, MobileException>()

    /**
     * Gates that hold the next call of a suspending method (its Kotlin name) open until they complete: the call is
     * recorded and takes the failure [failNext] queued for it before it waits, so a later call goes on unheld.
     */
    val holds: MutableMap<String, CompletableDeferred<Unit>> = mutableMapOf()
    private var created = 0

    /** The calls made so far, oldest first. */
    val calls: List<FakeCall> get() = synchronized(recorded) { recorded.toList() }

    /** The machines connected (and not disconnected since), by id. */
    val connected: MutableSet<String> = mutableSetOf()

    /** Each machine's sessions, by machine id, as [listSessions] answers them. */
    val sessions: MutableMap<String, MutableList<RemoteSession>> = mutableMapOf()

    /** Each machine's last listing, by machine id: what [listSessions] or [createSession] last answered. */
    private val listings = mutableMapOf<String, List<RemoteSession>>()

    /** What each machine's listing says about why its agterm lists nothing, by id (the real core's hint). */
    val hints: MutableMap<String, String> = mutableMapOf()

    /** Each session's panes, by session id, for the sessions a test gives them: see the class's rules. */
    val panes: MutableMap<String, Set<String>> = mutableMapOf()

    // each machine's sessions' panes at its last listing, by machine id then session id
    private val listedPanes = mutableMapOf<String, Map<String, Set<String>>>()

    private val shown = mutableMapOf<PaneRef, Pane>()

    /** The panes shown and not hidden since, as (machine, session, pane). */
    val shownPanes: Set<PaneRef> get() = synchronized(shown) { shown.keys.toSet() }

    private val chats = mutableSetOf<PaneRef>()

    /** The chats open and not closed since, as (machine, session, pane). */
    val openChats: Set<PaneRef> get() = synchronized(chats) { chats.toSet() }

    /** Each pane's older pages, newest first, which [loadOlder] hands out in turn. */
    val olderPages: MutableMap<PaneRef, ArrayDeque<List<ChatEvent>>> = mutableMapOf()

    /** Each pane's agent commands, which [agentCommands] answers. */
    val catalogs: MutableMap<PaneRef, List<AgentCommand>> = mutableMapOf()

    /** What [showPane] returns. */
    var paneFactory: (machineId: String, sessionId: String, paneId: String, size: PaneSize) -> Pane =
        { _, _, _, _ -> Pane(NoHandle) }

    /** Makes the next call of [method] (its Kotlin name, `connect` say) throw [error]. */
    fun failNext(
        method: String,
        error: MobileException,
    ) {
        failures[method] = error
    }

    /** Hands [event] to the sink, as the core's actor would. */
    fun emit(event: MobileEvent) {
        pages.note(event)
        sink?.onEvent(event)
    }

    private fun record(
        method: String,
        vararg args: Any?,
    ) {
        // an app test may read the calls while its coroutines make them on other threads
        synchronized(recorded) { recorded += FakeCall(method, args.toList()) }
        failures.remove(method)?.let { throw it }
    }

    // [record] for a suspending method, held open while a test's gate in [holds] is
    private suspend fun recordHeld(
        method: String,
        vararg args: Any?,
    ) {
        synchronized(recorded) { recorded += FakeCall(method, args.toList()) }
        val failure = failures.remove(method)
        holds.remove(method)?.await()
        failure?.let { throw it }
    }

    private fun sessionsOf(machineId: String): MutableList<RemoteSession> {
        if (machineId !in connected) throw MobileException.NotConnected(machineId)
        return sessions.getOrPut(machineId) { mutableListOf() }
    }

    private fun listed(
        machineId: String,
        sessionId: String,
    ): RemoteSession {
        sessionsOf(machineId)
        return listings[machineId]?.firstOrNull { it.id == sessionId } ?: throw MobileException.NotListed(sessionId)
    }

    /** Keeps the machine's sessions as its listing and delivers them, as the real core does with a fresh listing. */
    private fun keepListing(machineId: String): List<RemoteSession> {
        val listing = sessionsOf(machineId).toList()
        listings[machineId] = listing
        listedPanes[machineId] = listing.mapNotNull { session -> panes[session.id]?.let { session.id to it } }.toMap()
        emit(MobileEvent.Tree(machineId, listing, hints[machineId]))
        return listing
    }

    /** The steps that a pairing reports, by machine id. */
    val pairingSteps: MutableMap<String, List<PairingStep>> = mutableMapOf()

    /** How a pairing ends, by machine id. */
    val pairingOutcomes: MutableMap<String, PairingOutcome> = mutableMapOf()

    // each machine's cancelled pairings so far: a pairing made before the latest one is cancelled
    private val pairingCancels = mutableMapOf<String, Int>()

    override suspend fun pair(request: PairingRequest): PairingOutcome {
        val id = request.machineId
        val before = pairingCancels[id]
        pairingSteps[id].orEmpty().forEach { emit(MobileEvent.Pairing(id, it)) }
        recordHeld("pair", request)
        if (pairingCancels[id] != before) throw MobileException.Cancelled()
        return pairingOutcomes[id] ?: PairingOutcome.NotACode
    }

    override fun cancelPairing(machineId: String) {
        record("cancelPairing", machineId)
        pairingCancels[machineId] = (pairingCancels[machineId] ?: 0) + 1
    }

    override fun followWindows(follow: Boolean) = record("followWindows", follow)

    override fun setDevice(device: PhoneDevice) = record("setDevice", device)

    override fun useHostLook(usesLook: Boolean) = record("useHostLook", usesLook)

    override fun showImages(shows: Boolean) = record("showImages", shows)

    override suspend fun answerQuestion(
        machineId: String,
        paneId: String,
        questionId: String,
        answer: AskReply,
    ): QuestionOutcome {
        recordHeld("answerQuestion", machineId, paneId, questionId, answer)
        val list = sessionsOf(machineId)
        val at = list.indexOfFirst { it.question?.ask?.id == questionId && it.question?.paneId == paneId }
        if (at < 0) return QuestionOutcome.Ended
        list[at] = list[at].copy(question = null)
        return QuestionOutcome.Accepted
    }

    override suspend fun connect(machine: Machine) {
        try {
            recordHeld("connect", machine)
        } catch (error: MobileException.Unreachable) {
            unreachable(machine.id, error.reason)
        }
        val id = machine.id
        // reached as before (renamed, another connect timeout): the core keeps the connection and takes the record
        val reachedAsBefore = records[id]?.copy(label = machine.label, connectTimeoutSecs = machine.connectTimeoutSecs)
        if (id in connected && reachedAsBefore == machine) {
            records[id] = machine
            return
        }
        drop(id)
        checkHostKey(machine)
        checkSignIn(machine)
        connected += id
        records[id] = machine
        emit(MobileEvent.MachineState(id, MachineState.Connected))
    }

    private fun unreachable(
        machineId: String,
        reason: String,
    ): Nothing {
        emit(MobileEvent.MachineState(machineId, MachineState.Unreachable(reason)))
        throw MobileException.Unreachable(reason)
    }

    private suspend fun checkHostKey(machine: Machine) {
        val store = hosts ?: return
        val offered = hostKeys[machine.host] ?: return
        val pinned = withContext(hostsContext) { store.pinned(machine.id) }
        when {
            // pinned as offered: the handshake goes on
            pinned == offered -> {}

            pinned != null -> {
                emit(MobileEvent.HostKeyChanged(machine.id, pinned, offered))
                unreachable(machine.id, HOST_KEY_CHANGED)
            }

            else -> {
                val question = Question(offered)
                questions[machine.id] = question
                emit(MobileEvent.HostKeyUnknown(machine.id, offered))
                val trusted =
                    try {
                        question.answer.await()
                    } finally {
                        if (questions[machine.id] === question) questions -= machine.id
                    }
                if (trusted == null) throw MobileException.Cancelled()
                if (!trusted) unreachable(machine.id, HOST_KEY_REFUSED)
                withContext(hostsContext) { store.pin(machine.id, offered) }
            }
        }
    }

    private suspend fun checkSignIn(machine: Machine) {
        val signIn = signIns[machine.host] ?: return
        val wait = CompletableDeferred<Boolean?>()
        signInWaits[machine.id] = wait
        emit(MobileEvent.SignInRequested(machine.id, signIn.message, signIn.url))
        val signedIn =
            try {
                wait.await()
            } finally {
                if (signInWaits[machine.id] === wait) signInWaits -= machine.id
            }
        if (signedIn == null) throw MobileException.Cancelled()
        if (!signedIn) unreachable(machine.id, SIGN_IN_UNFINISHED)
    }

    private fun drop(machineId: String) {
        synchronized(shown) { shown.keys.removeAll { it.machineId == machineId } }
        synchronized(chats) { chats.removeAll { it.machineId == machineId } }
        connected -= machineId
        records -= machineId
        listings -= machineId
        listedPanes -= machineId
        closePages { it.machineId == machineId }
    }

    override fun disconnect(machineId: String) {
        record("disconnect", machineId)
        drop(machineId)
        questions.remove(machineId)?.answer?.complete(null)
        signInWaits.remove(machineId)?.complete(null)
    }

    override fun useKey(
        machineId: String,
        keyId: String,
    ) {
        record("useKey", machineId, keyId)
        records[machineId]?.let { records[machineId] = it.copy(keyId = keyId) }
    }

    override suspend fun listSessions(machineId: String): List<RemoteSession> {
        recordHeld("listSessions", machineId)
        return keepListing(machineId)
    }

    override suspend fun createSession(
        machineId: String,
        name: String?,
    ): RemoteSession {
        recordHeld("createSession", machineId, name)
        created += 1
        val session = fakeSession(id = "fake-$created", name = name?.takeIf { it.isNotBlank() } ?: "session $created")
        sessionsOf(machineId) += session
        keepListing(machineId)
        return session
    }

    override suspend fun duplicateSession(
        machineId: String,
        sessionId: String,
    ): RemoteSession {
        recordHeld("duplicateSession", machineId, sessionId)
        val list = sessionsOf(machineId)
        val at = list.indexOfFirst { it.id == sessionId }
        if (at < 0) throw MobileException.Remote("no session $sessionId")
        created += 1
        val copy = list[at].copy(id = "fake-$created", name = "session $created", parent = null, context = null)
        list.add(at + 1, copy)
        keepListing(machineId)
        return copy
    }

    override suspend fun endSession(
        machineId: String,
        sessionId: String,
    ) {
        recordHeld("endSession", machineId, sessionId)
        val list = sessionsOf(machineId)
        if (!list.removeAll { it.id == sessionId }) throw MobileException.Remote("no session $sessionId")
        val listing = listings[machineId] ?: return
        listings[machineId] =
            listing.filter { it.id != sessionId }.also { emit(MobileEvent.Tree(machineId, it, hints[machineId])) }
    }

    override suspend fun renameSession(
        machineId: String,
        sessionId: String,
        name: String,
    ) {
        recordHeld("renameSession", machineId, sessionId, name)
        val list = sessionsOf(machineId)
        val at = list.indexOfFirst { it.id == sessionId }
        if (at < 0) throw MobileException.Remote("no session $sessionId")
        list[at] = list[at].copy(name = name)
        val listing = listings[machineId] ?: return
        listings[machineId] =
            listing.map { if (it.id == sessionId) it.copy(name = name) else it }.also {
                emit(MobileEvent.Tree(machineId, it, hints[machineId]))
            }
    }

    override suspend fun attachSession(
        machineId: String,
        sessionId: String,
    ) {
        recordHeld("attachSession", machineId, sessionId)
        listed(machineId, sessionId)
    }

    override fun detachSession(
        machineId: String,
        sessionId: String,
    ) {
        record("detachSession", machineId, sessionId)
        synchronized(shown) { shown.keys.removeAll { it.machineId == machineId && it.sessionId == sessionId } }
        synchronized(chats) { chats.removeAll { it.machineId == machineId && it.sessionId == sessionId } }
        closePages { !it.isSession && it.machineId == machineId && it.sessionId == sessionId }
    }

    override suspend fun showPane(
        machineId: String,
        sessionId: String,
        paneId: String,
        size: PaneSize,
    ): Pane {
        recordHeld("showPane", machineId, sessionId, paneId, size)
        listed(machineId, sessionId)
        if (sessionId in panes && paneId !in listedPanes[machineId]?.get(sessionId).orEmpty()) {
            throw MobileException.Remote(UNKNOWN_PANE)
        }
        val ref = PaneRef(machineId, sessionId, paneId)
        synchronized(shown) { shown[ref] }?.let { return it }
        val pane = paneFactory(machineId, sessionId, paneId, size)
        synchronized(shown) { shown[ref] = pane }
        return pane
    }

    override fun hidePane(
        machineId: String,
        sessionId: String,
        paneId: String,
    ) {
        record("hidePane", machineId, sessionId, paneId)
        synchronized(shown) { shown.keys.remove(PaneRef(machineId, sessionId, paneId)) }
        synchronized(chats) { chats.remove(PaneRef(machineId, sessionId, paneId)) }
    }

    override suspend fun openChat(
        machineId: String,
        sessionId: String,
        paneId: String,
    ) {
        recordHeld("openChat", machineId, sessionId, paneId)
        sessionsOf(machineId)
        val ref = PaneRef(machineId, sessionId, paneId)
        if (ref !in shownPanes) throw MobileException.Remote(NOT_SHOWN)
        synchronized(chats) { chats += ref }
    }

    override fun closeChat(
        machineId: String,
        sessionId: String,
        paneId: String,
    ) {
        record("closeChat", machineId, sessionId, paneId)
        synchronized(chats) { chats.remove(PaneRef(machineId, sessionId, paneId)) }
    }

    override suspend fun loadOlder(
        machineId: String,
        sessionId: String,
        paneId: String,
    ): List<ChatEvent> {
        recordHeld("loadOlder", machineId, sessionId, paneId)
        val ref = PaneRef(machineId, sessionId, paneId)
        if (ref !in openChats) throw MobileException.Remote(NOT_OPEN)
        return olderPages[ref]?.removeFirstOrNull().orEmpty()
    }

    override suspend fun agentCommands(
        machineId: String,
        sessionId: String,
        paneId: String,
    ): List<AgentCommand> {
        recordHeld("agentCommands", machineId, sessionId, paneId)
        sessionsOf(machineId)
        return catalogs[PaneRef(machineId, sessionId, paneId)] ?: throw MobileException.Remote("no agent in this pane")
    }

    /** What each upload's bytes were, by name, in order: what [uploadFile] took. */
    val uploads: MutableList<Pair<String, ByteArray>> = mutableListOf()

    override suspend fun uploadFile(
        machineId: String,
        name: String,
        bytes: ByteArray,
        progress: UploadProgress,
    ): String {
        val total = bytes.size.toULong()
        sessionsOf(machineId)
        // half of it has gone when a test's gate holds the call, all of it once let go
        progress.sent(total / 2u, total)
        recordHeld("uploadFile", machineId, name, bytes.size)
        progress.sent(total, total)
        holds.remove("uploadFile.saving")?.await()
        synchronized(uploads) { uploads += name to bytes }
        return "/state/uploads/1/$name"
    }

    /** The token form iOS uses; Android cancels by dropping the coroutine, so the fake uploads as [uploadFile] does. */
    override suspend fun uploadFileCancellable(
        machineId: String,
        name: String,
        bytes: ByteArray,
        progress: UploadProgress,
        cancel: UploadCancel,
    ): String = uploadFile(machineId, name, bytes, progress)

    override fun takeLead(
        machineId: String,
        sessionId: String,
        paneId: String,
    ) = record("takeLead", machineId, sessionId, paneId)

    override fun retryPane(
        machineId: String,
        sessionId: String,
        paneId: String,
    ) = record("retryPane", machineId, sessionId, paneId)

    override fun answerAsk(
        machineId: String,
        sessionId: String,
        askId: String,
        reply: AskReply,
    ) = record("answerAsk", machineId, sessionId, askId, reply)

    override fun answerPick(
        machineId: String,
        sessionId: String,
        pickId: String,
        reply: PickReply,
    ) = record("answerPick", machineId, sessionId, pickId, reply)

    override fun answerClipboardRead(
        machineId: String,
        sessionId: String,
        paneId: String,
        readId: ULong,
        reply: ClipboardReply,
    ) = record("answerClipboardRead", machineId, sessionId, paneId, readId, reply)

    override fun completeClipboardWrite(
        machineId: String,
        sessionId: String,
        paneId: String,
        writeId: ULong,
        status: ClipboardWriteStatus,
    ) = record("completeClipboardWrite", machineId, sessionId, paneId, writeId, status)

    override fun answerHostKey(
        machineId: String,
        fingerprint: String,
        trust: Boolean,
    ) {
        record("answerHostKey", machineId, fingerprint, trust)
        // an answer about another key than the one on offer refuses: the user never saw that key
        val question = questions.remove(machineId) ?: return
        question.answer.complete(trust && fingerprint == question.offered)
    }

    // api.rs's ConnectTimeout: 10 s until set, and a value outside 1 to 300 sets 10
    private var connectTimeout: UInt = DEFAULT_CONNECT_TIMEOUT_SECS

    override fun setConnectTimeoutSecs(secs: UInt) {
        record("setConnectTimeoutSecs", secs)
        connectTimeout = if (secs in 1u..MAX_CONNECT_TIMEOUT_SECS) secs else DEFAULT_CONNECT_TIMEOUT_SECS
    }

    override fun connectTimeoutSecs(): UInt = connectTimeout

    override fun networkChanged() = record("networkChanged")

    override fun suspend() = record("suspend")

    override fun resume() = record("resume")

    override fun showPages(shows: Boolean) = record("showPages", shows)

    override fun setPageTheme(theme: PageTheme) = record("setPageTheme", theme)

    /** The pages open, and what a test gives them. */
    val pages = FakePages()

    override fun openPageSession(
        machineId: String,
        sessionId: String,
    ) {
        record("openPageSession", machineId, sessionId)
        emit(MobileEvent.PageSession(machineId, sessionId, PageSessionState.Opening))
        pages.sessionEvents[sessionId].orEmpty().forEach(::emit)
    }

    override fun closePageSession(
        machineId: String,
        sessionId: String,
    ) {
        record("closePageSession", machineId, sessionId)
        closePages { it.isSession && it.machineId == machineId && it.sessionId == sessionId }
    }

    override fun closePage(pageId: String) {
        record("closePage", pageId)
        closePages { it.id == pageId }
    }

    override fun hidePage(
        pageId: String,
        hidden: Boolean,
    ) {
        record("hidePage", pageId, hidden)
        val page = pages.open[pageId]?.takeUnless { it.isSession } ?: return
        emit(MobileEvent.PageChanged(page.copy(hidden = hidden)))
    }

    override fun reloadPage(pageId: String) {
        record("reloadPage", pageId)
        if (pageId in pages.open) emit(MobileEvent.PageCommand(pageId, PageCommand.Reload))
    }

    override fun navigatePage(
        pageId: String,
        forward: Boolean,
    ) {
        record("navigatePage", pageId, forward)
        val page = pages.open[pageId] ?: return
        val can = if (forward) page.canGoForward else page.canGoBack
        val step = if (forward) PageCommand.Forward else PageCommand.Back
        if (can) emit(MobileEvent.PageCommand(pageId, step))
    }

    override fun searchPage(pageId: String) = record("searchPage", pageId)

    override fun pageReport(
        pageId: String,
        report: PageReport,
    ) {
        record("pageReport", pageId, report)
        pages.reported(pageId, report)?.let { emit(MobileEvent.PageChanged(it)) }
    }

    override suspend fun pageResource(
        pageId: String,
        address: String,
    ): PageFile {
        recordHeld("pageResource", pageId, address)
        return pages.files[address] ?: throw PageException.Refused(NO_SUCH_FILE)
    }

    override suspend fun pageRequest(
        pageId: String,
        body: String,
    ): String {
        recordHeld("pageRequest", pageId, body)
        return pages.answer
    }

    override suspend fun pageNavigation(
        pageId: String,
        address: String,
        target: PageTarget,
        clicked: Boolean,
    ): PageNavigation {
        recordHeld("pageNavigation", pageId, address, target, clicked)
        return pages.navigations[address] ?: PageNavigation.Allow
    }

    // closes each open page that [goes], as the app leaves what it covers
    private fun closePages(goes: (RemotePage) -> Boolean) {
        pages.open.values.filter(goes).sortedBy { it.id }.forEach {
            emit(MobileEvent.PageClosed(it.machineId, it.sessionId, it.id, PageEnd.CLOSED))
        }
    }
}

/** The core's app-wide connect timeout until the app sets one, in seconds. */
const val DEFAULT_CONNECT_TIMEOUT_SECS: UInt = 10u

/** The longest connect timeout the core takes, in seconds. */
const val MAX_CONNECT_TIMEOUT_SECS: UInt = 300u

/** The core's reason for a connect refused over a changed host key (transport/russh.rs's `HOST_KEY_CHANGED`). */
const val HOST_KEY_CHANGED = "the host key changed"

/** The core's reason for a pane its session's listing doesn't have (pane.rs's `UNKNOWN_PANE`). */
const val UNKNOWN_PANE = "the session has no such pane"

/** The core's reason for a chat opened on a pane not shown (chat.rs's `NOT_SHOWN`). */
const val NOT_SHOWN = "the pane is not shown"

/** The core's reason for a page of a chat not open (chat.rs's `NOT_OPEN`). */
const val NOT_OPEN = "the pane's chat is not open"

/** The core's reason for a connect whose unknown host key was not trusted (`HOST_KEY_REFUSED`). */
const val HOST_KEY_REFUSED = "the host key was not trusted"

/** The core's reason for a connect whose sign-in was not completed in time (`SIGN_IN_UNFINISHED`). */
const val SIGN_IN_UNFINISHED = "the sign-in was not completed in time"

/** What a host asks the user to sign in with: its [message] and the [url] in it. */
data class FakeSignIn(
    val message: String,
    val url: String,
)

/** A sign-in as Tailscale SSH asks for one, for the tests: its banner and link (made up). */
val TailscaleSignIn =
    FakeSignIn(
        message =
            "# Tailscale SSH requires an additional check.\n" +
                "# To authenticate, visit: https://login.tailscale.com/a/l1nk",
        url = "https://login.tailscale.com/a/l1nk",
    )

/**
 * A session as a machine's tree lists it, with what a test doesn't care about left plain. [peer] is the app its machine
 * runs, as the real core stamps it on every listed session; `null` (the default) reads as ngterm.
 */
fun fakeSession(
    id: String,
    name: String = id,
    parent: String? = null,
    paneCount: UInt = 1u,
    peer: PeerKind? = null,
): RemoteSession =
    RemoteSession(
        id = id,
        name = name,
        windowName = "main",
        workspaceName = "default",
        context = null,
        cwd = "/home/fake",
        status = null,
        statusColor = null,
        statusShape = null,
        parent = parent,
        paneCount = paneCount,
        splitAxis = null,
        peer = peer,
    )

/** The note the core gives about an agterm machine (`ngterm_core::remote::peer::limits_note`). */
const val AGTERM_NOTE =
    "Attached from agterm: the agent chat view and Kitty clipboard paste are not available"

/**
 * What the core's `peer_capabilities` answers for [kind], for the app's tests, which run without the native library:
 * ngterm offers everything, agterm only renames and page companions, with [AGTERM_NOTE].
 */
fun fakePeerCapabilities(kind: PeerKind?): PeerCapabilities {
    val own = kind != PeerKind.AGTERM
    return PeerCapabilities(
        agentChat = own,
        clipboardBridge = own,
        followsRenames = true,
        pageCompanions = true,
        note = if (own) null else AGTERM_NOTE,
    )
}

/** The note the core gives about a pairing code of agterm (`peer::AGTERM_CODE` of `crates/ngterm-mobile`). */
const val AGTERM_CODE_NOTE = "This is a pairing code of agterm, not of ngterm. Add the machine by its address."

private const val FINGERPRINT = "SHA256(:|%3A)([A-Za-z0-9+/]|%2B|%2F){43}"

private val AgtermCode =
    Regex(
        "agterm://host\\?h=[^&]+(&p=\\d+)?&u=[^&]+&fp=$FINGERPRINT((,|%2C)$FINGERPRINT)*(&k=[^&]+)?(&c=1)?",
    )

/**
 * What the core's `agterm_code_note` answers for [text], for the app's tests, which run without the native library
 * (`AgtermCodeNoteDeviceTest` holds it to the core's on a device): [AGTERM_CODE_NOTE] for a code as agterm writes it.
 */
fun fakeAgtermCodeNote(text: String): String? = AGTERM_CODE_NOTE.takeIf { AgtermCode.matches(text.trim()) }

/**
 * What the core's `clipboard_read_consent` answers, for the app's tests, which run without the native library
 * (`AndroidClipboardDeviceTest` holds it to the core's on a device).
 */
fun fakeClipboardReadConsent(facts: ClipboardReadFacts): ClipboardReadConsent =
    when {
        !facts.discloses -> ClipboardReadConsent.UNASKED
        facts.sensitive -> ClipboardReadConsent.ASK_ONCE
        facts.granted || facts.trusted -> ClipboardReadConsent.UNASKED
        else -> ClipboardReadConsent.ASK
    }
