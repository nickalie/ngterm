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

    /** The machine did not say that it took the last answer: it can go once more. [reason] is its words, if any. */
    data class Unsent(
        val reason: String?,
    ) : Answering

    /**
     * The question is over: answered elsewhere, handed back to its terminal or out of time. With [unconfirmed] an
     * answer went before that got no reply, and it may have been the one.
     */
    data class Over(
        val unconfirmed: Boolean,
    ) : Answering
}

/** A question an agent's session holds, open in the app: whose it is, the question, and where its answer stands. */
data class OpenQuestion(
    val session: SessionKey,
    val sessionName: String,
    val held: HeldQuestion,
    val answering: Answering = Answering.Open,
) {
    val id: String get() = held.ask.id
}

/**
 * The held question the user opened from a list, answered without its pane. One answer goes at a time, and none once
 * the question is over: its machine no longer lists it, or its time is up on the clock [now] (epoch milliseconds).
 * An answer with no reply can go again, as the machine takes only one.
 */
class Questions(
    private val scope: CoroutineScope,
    private val connections: Connections,
    val now: () -> Long = System::currentTimeMillis,
) {
    private val shown = MutableStateFlow<OpenQuestion?>(null)

    /** The question on screen, if any. */
    val open: StateFlow<OpenQuestion?> =
        combine(shown, connections.trees) { question, trees ->
            question?.let { it.copy(answering = standing(it, trees[it.session.machineId])) }
        }.stateIn(scope, SharingStarted.Eagerly, null)

    // a machine that is out of reach says nothing about its questions
    private fun standing(
        question: OpenQuestion,
        listing: List<RemoteSession>?,
    ): Answering {
        val now = question.answering
        if (now is Answering.Over || now == Answering.Sending || listing == null) return now
        val listed = listing.any { it.id == question.session.sessionId && it.question?.ask?.id == question.id }
        return if (listed) now else Answering.Over(unconfirmed = now is Answering.Unsent)
    }

    /** Opens the question that [session] on [machineId] holds. */
    fun show(
        machineId: String,
        session: RemoteSession,
    ) {
        val held = session.question ?: return
        shown.value = OpenQuestion(SessionKey(machineId, session.id), session.name, held)
    }

    /** Closes the question; it stays held on its machine. */
    fun close() {
        shown.value = null
    }

    /** Whether the time of [question] is up. */
    fun expired(question: OpenQuestion): Boolean = question.held.expiresMs?.let { now() >= it } == true

    /** Sends [reply] as the open question's answer. */
    fun answer(reply: AskReply) {
        val question = open.value?.takeIf { it.answering.takesAnswer } ?: return
        val lost = question.answering is Answering.Unsent
        if (expired(question)) {
            became(question, Answering.Over(unconfirmed = lost))
        } else {
            became(question, Answering.Sending)
            scope.launch { answered(question, lost, send(question, reply)) }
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

    // [lost]: an earlier answer had no reply, so it may be the one that ended the question
    private fun answered(
        question: OpenQuestion,
        lost: Boolean,
        outcome: QuestionOutcome,
    ) = when (outcome) {
        QuestionOutcome.Accepted -> shown.update { if (it?.id == question.id) null else it }
        QuestionOutcome.Ended -> became(question, Answering.Over(unconfirmed = lost))
        QuestionOutcome.Unanswered -> became(question, Answering.Unsent(null))
        is QuestionOutcome.Failed -> became(question, Answering.Unsent(outcome.reason))
    }

    private fun became(
        question: OpenQuestion,
        answering: Answering,
    ) = shown.update { if (it?.id == question.id) it.copy(answering = answering) else it }
}
