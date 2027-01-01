package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.core.ffi.AskReply
import com.nickalie.ngterm.core.ffi.HeldQuestion
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.QuestionOutcome
import com.nickalie.ngterm.core.ffi.RemoteSession
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** Where the answer to a question stands. */
sealed interface Answering {
    /** Whether an answer can go now. */
    val takesAnswer: Boolean get() = this == Open || this is Unsent

    /** It waits for the user's answer. */
    data object Open : Answering

    /** An answer is on its way. */
    data object Sending : Answering

    /** The last answer failed, with [reason], or got no reply (null): it can go once more. */
    data class Unsent(
        val reason: String?,
    ) : Answering

    /** The machine took the answer. */
    data object Accepted : Answering

    /** The question ended without an accepted answer: answered elsewhere, handed back or out of time. */
    data object Over : Answering
}

/**
 * A question an agent's session holds, open in the app: whose it is, the question, and where its answer stands. With
 * [unconfirmed] an answer got no reply, so it may be the one that ended the question.
 */
data class OpenQuestion(
    val session: SessionKey,
    val sessionName: String,
    val held: HeldQuestion,
    val answering: Answering = Answering.Open,
    val unconfirmed: Boolean = false,
) {
    val id: String get() = held.ask.id
}

/**
 * The held question the user opened from a list, answered without its pane. One answer goes at a time, and none once
 * the question is over: its machine no longer lists it, or its time is up on the clock [now] (epoch milliseconds).
 * An answer with no reply can go again, as the machine takes only one. A question opened again, from the entry of any
 * machine that lists it, is where its answer left it.
 */
class Questions(
    private val scope: CoroutineScope,
    private val connections: Connections,
    val now: () -> Long = System::currentTimeMillis,
) {
    private data class Standing(
        val answering: Answering = Answering.Open,
        val unconfirmed: Boolean = false,
    )

    // the question on screen as its list gave it, and the answers by the question's id: a computer added twice lists
    // one question under two machines
    private data class Desk(
        val shown: OpenQuestion? = null,
        val answers: Map<String, Standing> = emptyMap(),
    ) {
        fun answered(
            id: String,
            change: Standing.() -> Standing,
        ) = copy(answers = answers + (id to (answers[id] ?: Standing()).change()))
    }

    private val desk = MutableStateFlow(Desk())

    /** The question on screen, if any. */
    val open: StateFlow<OpenQuestion?> =
        combine(desk, connections.trees, ::current).stateIn(scope, SharingStarted.Eagerly, null)

    // the one place that says where a question stands; the end of its time shows with the sheet's own countdown
    private fun current(
        desk: Desk,
        trees: Map<String, List<RemoteSession>>,
    ): OpenQuestion? {
        val shown = desk.shown ?: return null
        val (answering, unconfirmed) = desk.answers[shown.id] ?: Standing()
        val over = answering.takesAnswer && (gone(shown, trees) || shown.held.expiresMs?.let { now() >= it } == true)
        return shown.copy(answering = if (over) Answering.Over else answering, unconfirmed = unconfirmed)
    }

    // a machine that is out of reach says nothing about its questions
    private fun gone(
        question: OpenQuestion,
        trees: Map<String, List<RemoteSession>>,
    ): Boolean {
        val listing = trees[question.session.machineId] ?: return false
        return listing.none { it.id == question.session.sessionId && it.question?.ask?.id == question.id }
    }

    /** Opens the question that [session] on [machineId] holds. */
    fun show(
        machineId: String,
        session: RemoteSession,
    ) {
        val held = session.question ?: return
        desk.update { it.copy(shown = OpenQuestion(SessionKey(machineId, session.id), session.name, held)) }
    }

    /** Closes the question; it stays held on its machine. */
    fun close() {
        desk.update { it.copy(shown = null) }
    }

    /** Sends [reply] as the open question's answer. */
    fun answer(reply: AskReply) {
        // from the facts and not from [open], which follows them: two taps in a row send one answer
        val question = current(desk.value, connections.trees.value)?.takeIf { it.answering.takesAnswer } ?: return
        desk.update { it.answered(question.id) { copy(answering = Answering.Sending) } }
        scope.launch {
            val outcome = send(question, reply)
            desk.update { desk ->
                val shown = desk.shown?.takeUnless { outcome == QuestionOutcome.Accepted && it.id == question.id }
                desk.copy(shown = shown).answered(question.id) { after(outcome) }
            }
        }
    }

    private suspend fun send(
        question: OpenQuestion,
        reply: AskReply,
    ): QuestionOutcome =
        try {
            connections.core.answerQuestion(question.session.machineId, question.held.paneId, question.id, reply)
        } catch (error: MobileException) {
            QuestionOutcome.Failed(error.reason())
        }

    private fun Standing.after(outcome: QuestionOutcome): Standing =
        when (outcome) {
            QuestionOutcome.Accepted -> Standing(Answering.Accepted)
            QuestionOutcome.Ended -> copy(answering = Answering.Over)
            QuestionOutcome.Unanswered -> Standing(Answering.Unsent(null), unconfirmed = true)
            is QuestionOutcome.Failed -> copy(answering = Answering.Unsent(outcome.reason))
        }
}
