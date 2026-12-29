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
        fun standing(id: String) = answers[id] ?: Standing()

        fun stands(
            id: String,
            standing: Standing,
        ) = copy(answers = answers + (id to standing))
    }

    private val desk = MutableStateFlow(Desk())

    /** The question on screen, if any. */
    val open: StateFlow<OpenQuestion?> =
        combine(desk, connections.trees) { desk, trees ->
            desk.shown?.let {
                val (answering, unconfirmed) = desk.standing(it.id)
                val over = answering.takesAnswer && gone(it, trees)
                it.copy(answering = if (over) Answering.Over else answering, unconfirmed = unconfirmed)
            }
        }.stateIn(scope, SharingStarted.Eagerly, null)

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

    /** Whether the time of [question] is up. */
    fun expired(question: OpenQuestion): Boolean = question.held.expiresMs?.let { now() >= it } == true

    /** Sends [reply] as the open question's answer. */
    fun answer(reply: AskReply) {
        val question = open.value?.takeIf { it.answering.takesAnswer } ?: return
        val next = if (expired(question)) Answering.Over else Answering.Sending
        desk.update { it.stands(question.id, it.standing(question.id).copy(answering = next)) }
        if (next == Answering.Sending) scope.launch { answered(question.id, send(question, reply)) }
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
    ) = desk.update { desk ->
        val sent = desk.standing(id)
        when (outcome) {
            QuestionOutcome.Accepted -> {
                desk.stands(id, Standing(Answering.Accepted)).copy(shown = desk.shown?.takeIf { it.id != id })
            }

            QuestionOutcome.Ended -> {
                desk.stands(id, sent.copy(answering = Answering.Over))
            }

            QuestionOutcome.Unanswered -> {
                desk.stands(id, Standing(Answering.Unsent(null), unconfirmed = true))
            }

            is QuestionOutcome.Failed -> {
                desk.stands(id, sent.copy(answering = Answering.Unsent(outcome.reason)))
            }
        }
    }
}
