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

/** Where the answer to an open question stands. */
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

    /** The question is over: answered, handed back to its terminal or out of time. */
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
 * An answer with no reply can go again, as the machine takes only one. A question closed and opened again is where
 * its answer left it.
 */
class Questions(
    private val scope: CoroutineScope,
    private val connections: Connections,
    val now: () -> Long = System::currentTimeMillis,
) {
    // the questions opened so far, by id, and the one on screen
    private data class Desk(
        val questions: Map<String, OpenQuestion> = emptyMap(),
        val shown: String? = null,
    )

    private val desk = MutableStateFlow(Desk())

    /** The question on screen, if any. */
    val open: StateFlow<OpenQuestion?> =
        combine(desk, connections.trees) { desk, trees ->
            desk.questions[desk.shown]?.let { if (gone(it, trees)) it.copy(answering = Answering.Over) else it }
        }.stateIn(scope, SharingStarted.Eagerly, null)

    // a machine that is out of reach says nothing about its questions, and an answer on its way has its own end
    private fun gone(
        question: OpenQuestion,
        trees: Map<String, List<RemoteSession>>,
    ): Boolean {
        val listing = trees[question.session.machineId]
        if (question.answering == Answering.Sending || listing == null) return false
        return listing.none { it.id == question.session.sessionId && it.question?.ask?.id == question.id }
    }

    /** Opens the question that [session] on [machineId] holds. */
    fun show(
        machineId: String,
        session: RemoteSession,
    ) {
        val held = session.question ?: return
        val fresh = OpenQuestion(SessionKey(machineId, session.id), session.name, held)
        desk.update { desk ->
            val kept = desk.questions.filterValues { !gone(it, connections.trees.value) }
            Desk(mapOf(fresh.id to fresh) + kept, fresh.id)
        }
    }

    /** Closes the question; it stays held on its machine. */
    fun close() {
        desk.update { it.copy(shown = null) }
    }

    /** Whether the time of [question] is up. */
    fun expired(question: OpenQuestion): Boolean = question.held.expiresMs?.let { now() >= it } == true

    /** Sends [reply] as the open question's answer. */
    fun answer(reply: AskReply) {
        val question = open.value?.takeIf { it.answering.takesAnswer } ?: return
        if (expired(question)) {
            change(question.id) { it.copy(answering = Answering.Over) }
        } else {
            change(question.id) { it.copy(answering = Answering.Sending) }
            scope.launch { answered(question.id, send(question, reply)) }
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

    private fun answered(
        id: String,
        outcome: QuestionOutcome,
    ) = when (outcome) {
        QuestionOutcome.Accepted -> change(id, closes = true) { it.copy(answering = Answering.Over) }
        QuestionOutcome.Ended -> change(id) { it.copy(answering = Answering.Over) }
        QuestionOutcome.Unanswered -> change(id) { it.copy(answering = Answering.Unsent(null), unconfirmed = true) }
        is QuestionOutcome.Failed -> change(id) { it.copy(answering = Answering.Unsent(outcome.reason)) }
    }

    private fun change(
        id: String,
        closes: Boolean = false,
        by: (OpenQuestion) -> OpenQuestion,
    ) = desk.update { desk ->
        val question = desk.questions[id] ?: return@update desk
        Desk(desk.questions + (id to by(question)), desk.shown.takeUnless { closes && it == id })
    }
}
