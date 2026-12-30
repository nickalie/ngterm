package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.android.ui.asks.ButtonAsk
import com.nickalie.ngterm.android.ui.asks.EscapedReply
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakePeerCapabilities
import com.nickalie.ngterm.core.fake.fakeSession
import com.nickalie.ngterm.core.ffi.AskReply
import com.nickalie.ngterm.core.ffi.HeldQuestion
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.QuestionOutcome
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test

private const val NOW = 1_000_000L

/** A held question answered from a list (upstream's `PaneAskTests` rules: one answer, and none after the deadline). */
@OptIn(ExperimentalCoroutinesApi::class)
class QuestionsTest {
    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private lateinit var core: FakeMobileCore

    // the outcomes the machine gives before the fake core's own
    private val outcomes = ArrayDeque<QuestionOutcome>()
    private val connections =
        Connections(scope, { 0L }, ::fakePeerCapabilities) { sink ->
            core = FakeMobileCore(sink)
            object : MobileCoreInterface by core {
                override suspend fun answerQuestion(
                    machineId: String,
                    paneId: String,
                    questionId: String,
                    answer: AskReply,
                ): QuestionOutcome {
                    val taken = core.answerQuestion(machineId, paneId, questionId, answer)
                    return outcomes.removeFirstOrNull() ?: taken
                }
            }
        }
    private var now = NOW
    private val questions = Questions(scope, connections) { now }
    private val held = HeldQuestion(ButtonAsk, "P1", NOW + 60_000, null)
    private val session = fakeSession("s1", name = "docs-site").copy(question = held)
    private val deploy = AskReply("deploy", null, null)

    @Before
    fun setUp() {
        core.sessions["m1"] = mutableListOf(session)
        connections.connect(testMachine().toCore())
        questions.show("m1", session)
    }

    @After
    fun tearDown() = scope.cancel()

    private fun answers() = core.calls.filter { it.method == "answerQuestion" }

    private fun listed(vararg sessions: com.nickalie.ngterm.core.ffi.RemoteSession) =
        core.emit(MobileEvent.Tree("m1", sessions.toList(), null))

    private fun assertOver(unconfirmed: Boolean) {
        assertEquals(Answering.Over, questions.open.value?.answering)
        assertEquals(unconfirmed, questions.open.value?.unconfirmed)
    }

    // [session] as a second entry of the same computer lists it, and that entry's answers
    private fun alsoListedBy(machine: String) {
        core.sessions[machine] = mutableListOf(session)
        connections.connect(testMachine(id = machine).toCore())
    }

    private fun openAgain() {
        questions.close()
        questions.show("m1", session)
    }

    @Test
    fun anAcceptedAnswerClosesTheQuestion() {
        assertEquals("docs-site", questions.open.value?.sessionName)
        questions.answer(deploy)
        assertNull(questions.open.value)
        assertEquals(listOf("m1", "P1", ButtonAsk.id, deploy), answers().single().args)
    }

    @Test
    fun oneAnswerGoesAtATime() {
        val gate = CompletableDeferred<Unit>()
        core.holds["answerQuestion"] = gate
        questions.answer(deploy)
        assertEquals(Answering.Sending, questions.open.value?.answering)
        questions.answer(EscapedReply)
        // the machine drops the question from its list before its answer comes back
        listed(session.copy(question = null))
        assertEquals(Answering.Sending, questions.open.value?.answering)
        gate.complete(Unit)
        assertNull(questions.open.value)
        assertEquals(1, answers().size)
    }

    @Test
    fun twoTapsBeforeTheScreenFollowsSendOneAnswer() =
        runTest {
            val late = Questions(backgroundScope, connections) { now }
            late.show("m1", session)
            runCurrent()
            late.answer(deploy)
            late.answer(EscapedReply)
            runCurrent()
            assertEquals(deploy, answers().single().args.last())
        }

    @Test
    fun noAnswerGoesAfterTheDeadline() {
        now = NOW + 60_000
        questions.answer(deploy)
        assertEquals(0, answers().size)
    }

    @Test
    fun anAnswerWithNoReplyGoesOnceMore() {
        outcomes += QuestionOutcome.Unanswered
        questions.answer(deploy)
        assertEquals(Answering.Unsent(null), questions.open.value?.answering)
        // the first one had arrived: the question is over, and maybe by this very answer
        questions.answer(deploy)
        assertOver(unconfirmed = true)
    }

    @Test
    fun aFailureKeepsTheQuestionWithItsReason() {
        outcomes += QuestionOutcome.Failed("no such button")
        questions.answer(deploy)
        assertEquals(Answering.Unsent("no such button"), questions.open.value?.answering)
        core.failNext("answerQuestion", MobileException.NotConnected("m1"))
        questions.answer(deploy)
        assertEquals(2, answers().size)
        assertEquals(Answering.Unsent("The machine is not connected."), questions.open.value?.answering)
    }

    @Test
    fun aQuestionTheMachineNoLongerListsIsOver() {
        listed(session.copy(question = null))
        assertOver(unconfirmed = false)
        questions.answer(deploy)
        assertEquals(0, answers().size)
    }

    @Test
    fun aMachineOutOfReachKeepsTheQuestion() {
        connections.disconnect("m1")
        assertEquals(Answering.Open, questions.open.value?.answering)
    }

    @Test
    fun closingAnswersNothing() {
        questions.close()
        assertNull(questions.open.value)
        questions.answer(deploy)
        assertEquals(0, answers().size)
    }

    @Test
    fun anAnswerThatFailedIsNotTheOneThatEndedTheQuestion() {
        outcomes += QuestionOutcome.Failed("no such button")
        questions.answer(deploy)
        listed(session.copy(question = null))
        assertOver(unconfirmed = false)
    }

    @Test
    fun anAnswerWithNoReplyStaysUnconfirmedAfterAFailure() {
        outcomes += listOf(QuestionOutcome.Unanswered, QuestionOutcome.Failed("busy"))
        questions.answer(deploy)
        questions.answer(deploy)
        assertEquals(Answering.Unsent("busy"), questions.open.value?.answering)
        listed(session.copy(question = null))
        assertOver(unconfirmed = true)
    }

    @Test
    fun aQuestionOpenedAgainWaitsForTheAnswerOnItsWay() {
        val gate = CompletableDeferred<Unit>()
        core.holds["answerQuestion"] = gate
        outcomes += QuestionOutcome.Failed("busy")
        questions.answer(deploy)
        openAgain()
        assertEquals(Answering.Sending, questions.open.value?.answering)
        questions.answer(EscapedReply)
        assertEquals(1, answers().size)
        questions.close()
        gate.complete(Unit)
        assertNull(questions.open.value)
        questions.show("m1", session)
        assertEquals(Answering.Unsent("busy"), questions.open.value?.answering)
    }

    @Test
    fun aQuestionJustAnsweredTakesNoSecondAnswerBeforeItsMachineListsAgain() {
        questions.answer(deploy)
        questions.show("m1", session)
        questions.answer(deploy)
        assertEquals(Answering.Accepted, questions.open.value?.answering)
        listed(session.copy(question = null))
        assertEquals(Answering.Accepted, questions.open.value?.answering)
        assertEquals(1, answers().size)
    }

    @Test
    fun anAcceptedAnswerConfirmsTheOneThatGotNoReply() {
        outcomes += QuestionOutcome.Unanswered
        core.sessions["m1"]?.add(session)
        questions.answer(deploy)
        questions.answer(deploy)
        questions.show("m1", session)
        assertEquals(Answering.Accepted, questions.open.value?.answering)
        assertEquals(false, questions.open.value?.unconfirmed)
    }

    @Test
    fun aQuestionOpenedFromAnotherEntryOfItsComputerIsAnsweredThroughThatEntry() {
        alsoListedBy("m2")
        outcomes += QuestionOutcome.Unanswered
        questions.answer(deploy)
        questions.close()
        questions.show("m2", session)
        assertEquals(
            "m2",
            questions.open.value
                ?.session
                ?.machineId,
        )
        assertEquals(Answering.Unsent(null), questions.open.value?.answering)
        questions.answer(deploy)
        assertEquals(listOf("m1", "m2"), answers().map { it.args.first() })
        questions.show("m1", session)
        assertEquals(Answering.Accepted, questions.open.value?.answering)
    }
}
