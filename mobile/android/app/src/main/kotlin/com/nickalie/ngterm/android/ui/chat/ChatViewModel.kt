package com.nickalie.ngterm.android.ui.chat

import androidx.compose.ui.text.input.TextFieldValue
import com.nickalie.ngterm.android.data.Diagnostics
import com.nickalie.ngterm.android.data.LogTag
import com.nickalie.ngterm.android.data.reason
import com.nickalie.ngterm.android.data.sentence
import com.nickalie.ngterm.core.ffi.AgentCommand
import com.nickalie.ngterm.core.ffi.AgentInputOutcome
import com.nickalie.ngterm.core.ffi.ChatApproval
import com.nickalie.ngterm.core.ffi.ChatBody
import com.nickalie.ngterm.core.ffi.ChatEvent
import com.nickalie.ngterm.core.ffi.ChatNoticeKind
import com.nickalie.ngterm.core.ffi.ChatQuestion
import com.nickalie.ngterm.core.ffi.ChatState
import com.nickalie.ngterm.core.ffi.ChatToolStatus
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PaneInputException
import com.nickalie.ngterm.core.ffi.PaneInterface
import com.nickalie.ngterm.core.ffi.PaneRef
import com.nickalie.ngterm.core.ffi.QuestionAnswer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** Where a pane's chat stands. */
enum class ChatPhase {
    /** Opened, its backlog on its way. */
    Loading,

    /** Its backlog is read, and new events follow. */
    Live,

    /** Its link went; it resumes on its own from where it stood. */
    Reconnecting,

    /** It ended for good (the agent ended, or the origin offers no chat): the pane shows its terminal. */
    Ended,
}

/** Whether there is more of the conversation before what the chat shows. */
sealed interface OlderPages {
    /** Maybe: scrolling to the top asks for a page. */
    data object More : OlderPages

    data object Loading : OlderPages

    /** The conversation's start is shown. */
    data object AtStart : OlderPages

    /** The last page could not be read, for [reason] (the core's words); scrolling to the top tries again. */
    data class Failed(
        val reason: String,
    ) : OlderPages
}

/**
 * The permission prompt the agent waits on: the chat event's [id], the [approval] its hook reported, and the buttons'
 * [labels] (the dialog's own options, read from the pane's screen, or the agent's set when the screen can't be read;
 * empty until read).
 */
data class ApprovalCard(
    val id: String,
    val approval: ChatApproval,
    val labels: List<String> = emptyList(),
)

/** Why the last chat action did nothing, or not all it meant to; [offersTerminal] when the terminal is the way on. */
sealed interface ChatProblem {
    val offersTerminal: Boolean get() = false

    /**
     * The screen doesn't show what the action answers, or not as the one it answers (answered elsewhere, another call's
     * dialog, unreadable): nothing was sent.
     */
    data object NotOnScreen : ChatProblem {
        override val offersTerminal: Boolean get() = true
    }

    /** A dialog is open, so a prompt or Stop would answer it: nothing was sent. */
    data object DialogOpen : ChatProblem

    /** Another device kept control of the pane: nothing was sent. */
    data object LeadRefused : ChatProblem

    /** Keys went, but the screen didn't show what they should have done. */
    data object Unconfirmed : ChatProblem {
        override val offersTerminal: Boolean get() = true
    }

    /** The pane doesn't show the agent's prompt, empty, as the chat knows it: the message was not sent, and stays. */
    data object PromptNotFound : ChatProblem {
        override val offersTerminal: Boolean get() = true
    }

    /** The message went into the agent's prompt, but the pane never showed it there to enter: it stays here too. */
    data object PromptUnconfirmed : ChatProblem {
        override val offersTerminal: Boolean get() = true
    }

    /** The program isn't reading its input: nothing was sent; try again shortly. */
    data object NotReading : ChatProblem

    /** The pane isn't shown any more (hidden, or its link went): nothing was sent. */
    data object Closed : ChatProblem

    /** The core refused the action, for [reason] (its words): nothing was sent. */
    data class Refused(
        val reason: String,
    ) : ChatProblem
}

/**
 * What a pane's chat shows: its rows ([items], from [log]), where it stands ([phase]), the [conversation] its origin
 * named, whether older pages remain ([older]), the row the list keeps in place after a page went in above it
 * ([anchor], the top row of those shown before that the page left in place), the cards pinned above the composer
 * ([approval], [question]), whether an action is on its way ([busy]), why the last one did nothing ([problem],
 * until shown), whether the agent is working on a turn ([working], its status at the origin; [running] once the
 * transcript is weighed too, which Stop needs), the account the agent is signed in with and its weekly limit
 * ([account], as far as the origin reads them; kept through a reset, as the pane's agent is), the file the composer
 * attaches on its way or stopped short ([upload]), and whether the list is to go to its newest row and follow from
 * there ([toEnd]: a notification's tap opened the chat to the card at its foot), until it has.
 */
data class ChatUiState(
    val log: ChatLog = ChatLog(),
    val phase: ChatPhase = ChatPhase.Loading,
    val conversation: ChatBody.Conversation? = null,
    val older: OlderPages = OlderPages.More,
    val anchor: String? = null,
    val approval: ApprovalCard? = null,
    val question: OpenQuestion? = null,
    val busy: Boolean = false,
    val problem: ChatProblem? = null,
    val working: Boolean = false,
    val account: ChatBody.Account? = null,
    val toEnd: Boolean = false,
    val upload: ChatUpload? = null,
    // the transcript's last turn was interrupted (Stop, or a declined tool call): no hook says so, so the origin's
    // status stays working until the next turn ends
    internal val interrupted: Boolean = false,
    // the questions whose picker was found answered or gone: their card stays down until the event says so
    internal val dismissed: Set<String> = emptySet(),
    // a question the agent's permission prompt asks before its transcript holds it (Claude Code writes the call only
    // once it is answered): the card until the transcript's own row or the prompt's end
    internal val prompted: OpenQuestion? = null,
    // bumped by each reset, so a page asked for before it is dropped
    internal val epoch: Int = 0,
) {
    val items: List<ChatItem> get() = log.items

    /** Whether a turn runs that Stop can end: the origin says the agent works, and the turn was not interrupted. */
    val running: Boolean get() = working && !interrupted

    /**
     * Whether a card waits on an answer, so a prompt or Stop would land in its dialog: the composer holds Send, and the
     * foot leaves out the activity line with its Stop.
     */
    val awaitsCard: Boolean get() = approval != null || question != null
}

/**
 * A shown pane's chat, from the moment [PaneChats] opens it until it closes: the events the core streams fold into
 * [state], older pages come in on [loadOlder], and the actions ([send], [stop], [answerApproval], [answerQuestion])
 * go through the pane's handle ([handle]), each claiming the lead first as the core does. Reading never claims it.
 * The prompt being written is the [composer]'s, its `/` menu listing the agent's commands ranked by [filter], a file
 * it attaches going to the machine on [attach]; whether the agent works on a turn comes from [working].
 *
 * - A permission prompt that carries questions (Claude's `AskUserQuestion`, whose call its transcript holds only once
 *   answered) is a question card, not an approval: up until its `approval_done`, or until a row written after it asks
 *   the same.
 * - An approval card comes up with the `approval` event and goes with its `approval_done` (or the next `approval`),
 *   or when this device answered it; a dialog the core can't confirm as the card's (another call's, or one it can't
 *   tell apart) leaves it up, its banner offering the terminal. A question card comes up with a question still
 *   running and goes once it is answered, here, or when the core finds its picker no longer on screen (answered on
 *   another device). A tap answers the card it was drawn on: one another card replaced meanwhile sends nothing.
 * - A `reset` drops what was shown and starts the new conversation under a divider.
 *
 * Events arrive on the core's thread; [state] takes them from any. Its work runs in [scope], which [close] ends,
 * but for a prompt on its way, which the core carries through all the same: that call runs in [sends], so what became
 * of it can still be read ([sending]).
 */
@Suppress("TooManyFunctions", "LongParameterList") // the chat's events and each of its actions; what it reads
class ChatViewModel internal constructor(
    val pane: PaneRef,
    // the conversation the pane announced as the chat opened: the one it follows until its events name it
    private val opened: String?,
    // the conversation the pane's agent announces now
    private val announced: () -> String?,
    private val core: MobileCoreInterface,
    private val handle: () -> PaneInterface?,
    // how many times each machine's link has come up (MachineState.Connected), by id
    private val connects: StateFlow<Map<String, Long>>,
    private val working: Flow<Boolean>,
    filter: (String, List<AgentCommand>) -> List<AgentCommand>,
    // outlives the chat: a prompt's send runs here
    private val sends: CoroutineScope,
    private val scope: CoroutineScope,
    private val onEnded: () -> Unit,
) {
    private val chat = MutableStateFlow(ChatUiState())

    /** The chat as the screen shows it. */
    val state: StateFlow<ChatUiState> = chat.asStateFlow()

    /**
     * The conversation the chat follows: the one its events named. The origin names it with every backlog and after
     * every `reset`, with nothing said yet too, and a `reset` arrives together with the name. The rest is for a chat
     * whose events have named none: before its first backlog, or from an origin or a pane record that names none
     * until something is said. It is the one the pane announced as the chat opened, and after a `reset` (the pane
     * moved on, or such a chat with nothing said yet came back from a lost link, which the chat can't tell apart)
     * the one the pane announces now. That announcement comes on another stream, so it may still be the earlier
     * conversation's for a moment after the pane moved on.
     */
    internal val conversation: String?
        get() {
            val now = chat.value
            return now.conversation?.conversationId ?: if (now.epoch == 0) opened else announced()
        }

    /** The prompt being written and its `/` menu. Main thread only. */
    val composer =
        ChatComposer(scope, fetch = { core.agentCommands(pane.machineId, pane.sessionId, pane.paneId) }, filter)

    // the last prompt sent, and what became of it (still to come while it is on its way)
    private var lastSend: Pair<String, Deferred<Result<AgentInputOutcome>>>? = null

    /**
     * The send still on its way of what the field holds, or `null`: it ends with what became of the prompt, also after
     * the chat closed. Main thread only.
     */
    internal val sending: Deferred<Result<AgentInputOutcome>>?
        get() = lastSend?.takeIf { (text, went) -> went.isActive && composer.draft.text.trim() == text }?.second

    private val uploads = ChatUploads(core, pane.machineId, chat, scope) { composer.insertPath(promptPath(it)) }

    /**
     * Sends the file [name] of [size] bytes (`null`: unknown) that [read] gives to the pane's machine, one at a time,
     * and puts its stored path into the prompt ([ChatUploads]).
     */
    fun attach(
        name: String,
        size: Long?,
        read: suspend () -> ByteArray,
    ) = uploads.attach(name, size, read)

    /** Stops the upload on its way. */
    fun cancelUpload() = uploads.cancel()

    /** The upload's failure was seen. */
    fun uploadShown() = uploads.shown()

    /**
     * Opens the pane's chat at the core. While the machine's link is down it is [ChatPhase.Reconnecting] and opens
     * once the link is back; one that can't be opened otherwise (the origin offers no chat) ends, so the pane shows
     * its terminal.
     */
    internal fun open() {
        scope.launch { working.collect { on -> chat.update { it.copy(working = on) } } }
        scope.launch {
            var opened = false
            while (!opened) {
                // the connects counted before asking: one after the core found the link down brings it back
                val seen = connects.value[pane.machineId] ?: 0L
                opened =
                    try {
                        core.openChat(pane.machineId, pane.sessionId, pane.paneId)
                        true
                    } catch (_: MobileException.NotConnected) {
                        chat.update { it.copy(phase = ChatPhase.Reconnecting) }
                        connects.first { (it[pane.machineId] ?: 0L) > seen }
                        chat.update { it.copy(phase = ChatPhase.Loading) }
                        false
                    } catch (_: MobileException) {
                        ended()
                        return@launch
                    }
            }
        }
    }

    /** Closes the chat at the core and stops its work. */
    internal fun close() {
        scope.cancel()
        try {
            core.closeChat(pane.machineId, pane.sessionId, pane.paneId)
        } catch (_: MobileException) {
            // the core has stopped: no chat is open
        }
    }

    /** Takes a batch of the chat's events, in order. */
    internal fun take(events: List<ChatEvent>) {
        val before = chat.value.approval?.id
        chat.update { it.taking(events) }
        val card = chat.value.approval
        if (card != null && card.id != before) readLabels(card.id)
        // the composer is the main thread's: its catalog goes there
        if (events.any { it.body == ChatBody.Reset }) scope.launch { composer.newConversation() }
    }

    /** Takes what became of the chat's link. */
    internal fun take(state: ChatState) {
        when (state) {
            ChatState.RECONNECTING -> chat.update { it.copy(phase = ChatPhase.Reconnecting) }
            ChatState.ENDED -> ended()
        }
    }

    private fun ended() {
        chat.update { it.copy(phase = ChatPhase.Ended, busy = false) }
        onEnded()
    }

    /** Asks for the page before the oldest row, once at a time, until the start is shown. */
    fun loadOlder() {
        val asked = chat.value
        if (asked.older == OlderPages.Loading || asked.older == OlderPages.AtStart || asked.log.isEmpty) return
        chat.update { it.copy(older = OlderPages.Loading) }
        scope.launch {
            val page =
                try {
                    core.loadOlder(pane.machineId, pane.sessionId, pane.paneId)
                } catch (_: MobileException.Cancelled) {
                    // the conversation switched meanwhile: its reset already set the pages afresh
                    return@launch
                } catch (error: MobileException) {
                    chat.update {
                        if (it.epoch ==
                            asked.epoch
                        ) {
                            it.copy(older = OlderPages.Failed(error.reason()))
                        } else {
                            it
                        }
                    }
                    return@launch
                }
            chat.update { now -> if (now.epoch == asked.epoch) now.withPage(page) else now }
        }
    }

    /**
     * Sends the composer's text as a prompt, its ends trimmed, once at a time and not while a card waits; the field
     * lets it go once the agent has it, and keeps it when it was not sent.
     */
    fun send() {
        val text = composer.draft.text.trim()
        if (text.isEmpty() || chat.value.awaitsCard) {
            val why = if (text.isEmpty()) "the field is empty" else "a card waits for an answer"
            Diagnostics.info(LogTag.CHAT_UI, "message not sent: $why")
            return
        }
        act(null, prompt = true, onSent = { composer.sent(text) }) { pane ->
            val went = sends.async { runCatching { pane.sendPrompt(text) } }
            lastSend = text to went
            went.await().getOrThrow()
        }
    }

    /**
     * Stop: interrupts the agent's turn (Escape), not while a card waits, as Escape would answer its dialog, nor once
     * the turn was interrupted.
     */
    fun stop() {
        // a turn already interrupted has nothing to stop: Esc would land in the idle prompt
        if (!chat.value.awaitsCard && !chat.value.interrupted) act(null) { it.interrupt() }
    }

    /**
     * Puts back a draft ([text]) kept from before (the app was put away, or the pane showed its terminal meanwhile):
     * only into the [conversation] it was written for, and only into an empty field. A chat that follows that
     * conversation ([ChatViewModel.conversation]: named by its events, or the one its pane announces while its
     * events name none) takes it at once; one whose conversation has no name yet waits for its events to
     * name it. A draft taken on the pane's announcement alone goes out of the field again when the chat's events
     * then name another conversation (the pane had moved on, its announcement still on its way), unless the field
     * holds something else by then.
     */
    internal fun restoreDraft(
        conversation: String,
        text: String,
    ) {
        val named = chat.value.conversation?.conversationId
        // the pane's announcement stands in for the name the events have still to give
        val announced = named == null && conversation == this.conversation
        val put = (named == conversation || announced) && composer.restore(text)
        if (named != null || (announced && !put)) return
        // what the field made of it (its line breaks)
        val shown = composer.draft.text
        scope.launch {
            val now = chat.mapNotNull { it.conversation?.conversationId }.first()
            when {
                !announced -> if (now == conversation) composer.restore(text)
                now != conversation -> if (composer.draft.text == shown) composer.edit(TextFieldValue())
            }
        }
    }

    /**
     * Answers the approval card [id] (the one its buttons were drawn for) with its button [label]: only while it is
     * still the card up, and only the dialog that asks about its call, so a card answered elsewhere never answers the
     * agent's next prompt. The card stays up when the core can't confirm the dialog is its own.
     */
    fun answerApproval(
        id: String,
        label: String,
    ) {
        val card = chat.value.approval
        if (card?.id != id) {
            replaced()
            return
        }
        act(card.id, goneIfNotOnScreen = false) { it.answerApproval(card.approval, label) }
    }

    /** Answers the question card [id] (the one its answers were picked on) with [answers], one per question. */
    fun answerQuestion(
        id: String,
        answers: List<QuestionAnswer>,
    ) {
        val card = chat.value.question
        if (card?.id != id) {
            replaced()
            return
        }
        act(card.id, goneIfNotOnScreen = true) { it.answerQuestion(card.question, answers) }
    }

    // a tap on a card another one replaced before it landed: nothing is sent
    private fun replaced() {
        chat.update { if (it.busy) it else it.copy(problem = ChatProblem.NotOnScreen) }
    }

    /** Brings the list to its newest row, the card at its foot under it, the next time it is on screen. */
    internal fun showEnd() {
        chat.update { it.copy(toEnd = true) }
    }

    /** The list has gone to its newest row ([ChatUiState.toEnd]). */
    fun endShown() {
        chat.update { it.copy(toEnd = false) }
    }

    /** The [ChatUiState.problem] has been shown. */
    fun problemShown() {
        chat.update { it.copy(problem = null) }
    }

    // one action at a time; [card] is the card it answers, which goes once answered, or, [goneIfNotOnScreen], once
    // the core finds its prompt gone; [prompt]: the action sends the composer's text
    private fun act(
        card: String?,
        goneIfNotOnScreen: Boolean = false,
        prompt: Boolean = false,
        onSent: () -> Unit = {},
        call: suspend (PaneInterface) -> AgentInputOutcome,
    ) {
        if (chat.value.busy) {
            Diagnostics.info(LogTag.CHAT_UI, "action not sent: another one is on its way")
            return
        }
        val target = handle()
        if (target == null) {
            Diagnostics.warn(LogTag.CHAT_UI, "action not sent: the pane is not shown")
            chat.update { it.copy(problem = ChatProblem.Closed) }
            return
        }
        chat.update { it.copy(busy = true, problem = null) }
        scope.launch {
            val problem =
                try {
                    problem(call(target), prompt)
                } catch (error: PaneInputException) {
                    problem(error)
                }
            if (problem == null) onSent()
            Diagnostics.info(LogTag.CHAT_UI, "action result=${problem?.javaClass?.simpleName ?: "sent"}")
            chat.update { now ->
                val gone = problem == null || (goneIfNotOnScreen && problem == ChatProblem.NotOnScreen)
                val answered = card != null && gone
                val after = if (answered) now.without(card) else now
                after.copy(busy = false, problem = problem)
            }
        }
    }

    // the dialog's labels as the screen shows them now, for the card still up
    private fun readLabels(id: String) {
        val target = handle() ?: return
        scope.launch {
            val labels =
                try {
                    target.approvalLabels()
                } catch (_: PaneInputException) {
                    return@launch
                }
            chat.update { now ->
                val card = now.approval
                if (card?.id == id) now.copy(approval = card.copy(labels = labels)) else now
            }
        }
    }
}

// a batch of events into the chat's state: the rows a run of them makes go into the log at once. A row written after
// the prompt that asks the same takes over its card; an earlier one asking the same (a question repeated) leaves it up.
private fun ChatUiState.taking(events: List<ChatEvent>): ChatUiState {
    var state = this
    val rows = mutableListOf<ChatEvent>()

    fun flush() {
        if (rows.isEmpty()) return
        val asked = state.prompted?.question?.questions
        val written = rows.any { (it.body as? ChatBody.Question)?.question?.questions == asked }
        state = state.copy(log = state.log.append(rows), prompted = state.prompted.takeUnless { written }).asking()
        rows.clear()
    }
    for (event in events) {
        if (event.body.isRow()) {
            rows += event
            state = state.copy(interrupted = state.interrupted.after(event))
            continue
        }
        flush()
        state = state.meta(event)
    }
    flush()
    return state
}

// whether the main conversation's last turn stays interrupted after a row: an interrupt notice ends it; the agent at
// work again (a reply, thinking, a tool call or a question asked: a turn of its own, one a background task's end
// started included) or a prompt typed lifts it, though not a `/command` alone, which may run no turn, nor a call or a
// question ending (Codex ends the interrupted turn's calls after its notice). A subagent's rows (with a parent,
// replayed after the main ones) say nothing of the main turn.
private fun Boolean.after(event: ChatEvent): Boolean {
    if (event.parent != null) return this
    return when (val body = event.body) {
        is ChatBody.Notice -> body.kind == ChatNoticeKind.INTERRUPT || this
        is ChatBody.User -> body.text.trimStart().startsWith("/") && this
        is ChatBody.Tool -> body.tool.status != ChatToolStatus.RUNNING && this
        is ChatBody.Question -> body.question.status != ChatToolStatus.RUNNING && this
        is ChatBody.Assistant, is ChatBody.Thinking -> false
        else -> this
    }
}

private fun ChatBody.isRow(): Boolean =
    when (this) {
        ChatBody.Reset, ChatBody.Live, is ChatBody.Conversation, is ChatBody.Approval, is ChatBody.ApprovalDone,
        is ChatBody.Account,
        -> false

        else -> true
    }

// an event that is no row: the conversation switched or named, the backlog read, a permission prompt up or done, the
// account read (one that knows nothing clears it)
private fun ChatUiState.meta(event: ChatEvent): ChatUiState =
    when (val body = event.body) {
        ChatBody.Reset -> {
            ChatUiState(
                log = log.reset(),
                phase = phase,
                busy = busy,
                problem = problem,
                working = working,
                account = account,
                toEnd = toEnd,
                upload = upload,
                epoch = epoch + 1,
            )
        }

        ChatBody.Live -> {
            copy(phase = ChatPhase.Live)
        }

        is ChatBody.Conversation -> {
            copy(conversation = body)
        }

        is ChatBody.Approval -> {
            prompt(event.id, body.approval, up = true)
        }

        is ChatBody.ApprovalDone -> {
            prompt(event.id, body.approval, up = false)
        }

        is ChatBody.Account -> {
            copy(account = body.takeIf { it.email != null || it.weekly != null })
        }

        else -> {
            this
        }
    }

// a permission prompt [id] [up] (its questions' card, or an approval card), or answered (its card goes)
private fun ChatUiState.prompt(
    id: String,
    asked: ChatApproval,
    up: Boolean,
): ChatUiState =
    when {
        !up && id == prompted?.id -> {
            copy(prompted = null).asking()
        }

        !up -> {
            if (approval?.id == id) copy(approval = null) else this
        }

        asked.questions.isNotEmpty() -> {
            copy(prompted = OpenQuestion(id, ChatQuestion(asked.questions, ChatToolStatus.RUNNING, null))).asking()
        }

        approval?.id == id -> {
            this
        }

        else -> {
            copy(approval = ApprovalCard(id, asked))
        }
    }

// the question card: the log's open question, else the one a permission prompt asks
private fun ChatUiState.asking(): ChatUiState {
    val shown =
        log.openQuestion(dismissed)
            ?: prompted?.takeIf { it.id !in dismissed }
    return copy(question = shown)
}

// an older page in above the rows, the top row it leaves in place held there: a placeholder whose task the page
// brought moves up to the task's place, so the first row the page didn't move is the anchor
private fun ChatUiState.withPage(page: List<ChatEvent>): ChatUiState {
    if (page.isEmpty()) return copy(older = OlderPages.AtStart)
    val next = log.prepend(page)
    val waiting = next.items.filterIsInstance<ChatItem.Subagent>().mapTo(hashSetOf()) { it.key }
    val rows = next.items.mapTo(hashSetOf()) { it.key }
    val shown = items.filter { it !is ChatItem.Divider }
    val top =
        shown.firstOrNull { it !is ChatItem.Subagent || it.key in waiting } ?: shown.firstOrNull { it.key in rows }
    return copy(log = next).asking().copy(older = OlderPages.More, anchor = top?.key)
}

// the card [id] answered, here or elsewhere
private fun ChatUiState.without(id: String): ChatUiState {
    val approval = approval?.takeIf { it.id != id }
    val dismissed = if (question?.id == id) dismissed + id else dismissed
    return copy(approval = approval, dismissed = dismissed).asking()
}

// what [outcome] says went wrong, if anything; a [prompt]'s outcome says what became of the message
private fun problem(
    outcome: AgentInputOutcome,
    prompt: Boolean,
): ChatProblem? =
    when (outcome) {
        AgentInputOutcome.SENT -> null
        AgentInputOutcome.NOT_ON_SCREEN -> if (prompt) ChatProblem.PromptNotFound else ChatProblem.NotOnScreen
        AgentInputOutcome.DIALOG_OPEN -> ChatProblem.DialogOpen
        AgentInputOutcome.LEAD_REFUSED -> ChatProblem.LeadRefused
        AgentInputOutcome.UNCONFIRMED -> if (prompt) ChatProblem.PromptUnconfirmed else ChatProblem.Unconfirmed
    }

private fun problem(error: PaneInputException): ChatProblem =
    when (error) {
        is PaneInputException.Closed -> ChatProblem.Closed
        is PaneInputException.Backpressure -> ChatProblem.NotReading
        is PaneInputException.Refused -> ChatProblem.Refused(sentence(error.reason))
    }
