package com.nickalie.ngterm.android.ui.pairing

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.nickalie.ngterm.android.AppGraph
import com.nickalie.ngterm.android.data.AppKey
import com.nickalie.ngterm.android.data.AppSettings
import com.nickalie.ngterm.android.data.Link
import com.nickalie.ngterm.android.data.PhoneName
import com.nickalie.ngterm.android.data.StoredMachine
import com.nickalie.ngterm.android.data.reason
import com.nickalie.ngterm.android.ui.onboarding.describe
import com.nickalie.ngterm.core.ffi.Machine
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PairingOffer
import com.nickalie.ngterm.core.ffi.PairingOutcome
import com.nickalie.ngterm.core.ffi.PairingRequest
import com.nickalie.ngterm.core.ffi.PairingStep
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.IOException
import java.util.UUID

/**
 * Why the last text started no pairing. [note] is the core's sentence about a code of agterm, `null` for a text that is
 * no code. [number] tells one such code from the next, which is said again.
 */
data class PairingRefusal(
    val note: String? = null,
    val number: Int = 0,
)

/** Where the pairing page stands. */
sealed interface PairingStage {
    /** It waits for a code; [refusal] when the last text was no pairing code of ngterm. */
    data class Code(
        val refusal: PairingRefusal? = null,
    ) : PairingStage

    /** It pairs with the machine of [offer], whose unknown [hostKey] waits for the user's answer when there is one. */
    data class Running(
        val offer: PairingOffer,
        val step: PairingStep = PairingStep.Connecting,
        val hostKey: String? = null,
    ) : PairingStage

    /** The pairing with the machine of [offer] ended as [outcome]. */
    data class Ended(
        val offer: PairingOffer,
        val outcome: PairingOutcome,
    ) : PairingStage
}

/** What the pairing page shows: its [stage], the [name] this device pairs under, and the key it signs in with. */
data class PairingUiState(
    val stage: PairingStage = PairingStage.Code(),
    val name: String = "",
    val keys: List<AppKey> = emptyList(),
    val keyId: String = "",
) {
    /** Whether a code can be taken: the machine lists a name and accepts a key. */
    val ready: Boolean get() = name.isNotEmpty() && keyId.isNotEmpty()
}

// the camera reads one code many times each second, so the same code gets the same refusal
private class Refusals(
    private val codeNote: (String) -> String?,
) {
    private var last = ""
    private var count = 0

    fun of(text: String): PairingRefusal {
        val note = codeNote(text) ?: return PairingRefusal()
        if (text != last) {
            last = text
            count++
        }
        return PairingRefusal(note, count)
    }
}

/**
 * Pairing with a machine by the code that its screen shows. The code is a credential: it stays in this class, in
 * memory, and goes nowhere but to the core. The core pins the host key; the machine is saved once the core says that
 * it accepts this device's key.
 */
class PairingViewModel(
    private val graph: AppGraph,
) : ViewModel() {
    // a retry keeps the id, so the core knows the host key it saw; another code is another machine
    private class Attempt(
        val code: String,
        val offer: PairingOffer,
        val keyId: String,
        val name: String,
        val machineId: String = UUID.randomUUID().toString(),
    )

    private sealed interface Stage {
        data class Code(
            val refusal: PairingRefusal? = null,
        ) : Stage

        data class Running(
            val attempt: Attempt,
        ) : Stage

        data class Ended(
            val attempt: Attempt,
            val outcome: PairingOutcome,
        ) : Stage
    }

    private val connections = graph.connections
    private val refusals = Refusals(graph.codeNote)
    private val stage = MutableStateFlow<Stage>(Stage.Code())
    private val named = MutableStateFlow<String?>(null)
    private val picked = MutableStateFlow<String?>(null)

    /**
     * How the page uses the camera. It lives as long as the page's [state]: a new process has neither a pairing nor a
     * scan, whose permission the system may have taken back.
     */
    var camera by mutableStateOf(CameraUse.Off)

    /** What the field of this device's name holds: the field gets it back at once, and [state] follows. */
    var name by mutableStateOf("")
        private set

    /** The page's state. */
    val state: StateFlow<PairingUiState> =
        combine(
            combine(stage, connections.pairings, connections.links, ::shown),
            named,
            picked,
            graph.keys.keys.catch { emit(emptyList()) },
        ) { stage, name, picked, keys ->
            val key = keys.firstOrNull { it.id == picked } ?: keys.firstOrNull()
            PairingUiState(stage, name.orEmpty(), keys, key?.id.orEmpty())
        }.stateIn(viewModelScope, SharingStarted.Eagerly, PairingUiState())

    init {
        viewModelScope.launch {
            val kept =
                graph.settings.settings
                    .catch { emit(AppSettings()) }
                    .first()
                    .phoneName
            val offered = kept.ifEmpty { graph.phoneName }
            if (named.compareAndSet(null, offered)) name = offered
        }
    }

    private fun shown(
        stage: Stage,
        steps: Map<String, PairingStep>,
        links: Map<String, Link>,
    ): PairingStage =
        when (stage) {
            is Stage.Code -> {
                PairingStage.Code(stage.refusal)
            }

            is Stage.Running -> {
                val id = stage.attempt.machineId
                PairingStage.Running(
                    stage.attempt.offer,
                    steps[id] ?: PairingStep.Connecting,
                    (links[id] as? Link.HostKeyUnknown)?.fingerprint,
                )
            }

            is Stage.Ended -> {
                PairingStage.Ended(stage.attempt.offer, stage.outcome)
            }
        }

    /** The user names this device [text], as the machines will list it. */
    fun rename(text: String) {
        name = PhoneName.clean(text)
        named.value = name
    }

    /** The user picks the key [id]. */
    fun pickKey(id: String) {
        picked.value = id
    }

    /** Takes [text], scanned or pasted: a pairing code starts the pairing, any other text says what it is. */
    fun take(text: String) {
        // the name of this moment: the state may still have the one before the last key
        val now = state.value.copy(name = name)
        if (stage.value !is Stage.Code || !now.ready) return
        val code = text.trim()
        val offer = graph.readCode(code)
        if (offer == null) {
            stage.value = Stage.Code(refusals.of(code))
            return
        }
        viewModelScope.launch {
            try {
                graph.settings.update { it.copy(phoneName = now.name) }
            } catch (_: IOException) {
                // the pairing goes on under this name; the next one offers the last name kept
            }
        }
        pair(Attempt(code, offer, now.keyId, now.name))
    }

    /** Pairs once more by the same code, after a failure that another try may get past. */
    fun retry() {
        (stage.value as? Stage.Ended)?.let { pair(it.attempt) }
    }

    /** The user's answer about the machine's unknown host key [fingerprint]. */
    fun answerHostKey(
        fingerprint: String,
        trust: Boolean,
    ) {
        val running = stage.value as? Stage.Running ?: return
        connections.answerHostKey(running.attempt.machineId, fingerprint, trust)
    }

    /** Drops the pairing under way or the one that ended, for another code. */
    fun restart() {
        cancel()
        stage.value = Stage.Code()
    }

    private fun cancel() {
        (stage.value as? Stage.Running)?.let { connections.cancelPairing(it.attempt.machineId) }
    }

    private fun pair(attempt: Attempt) {
        val running = Stage.Running(attempt)
        stage.value = running
        // another code later starts from the page, not from a camera that is already open
        camera = CameraUse.Off
        viewModelScope.launch {
            val end =
                try {
                    val saved =
                        graph.machines.machines
                            .first()
                            .map(StoredMachine::toCore)
                    val request = PairingRequest(attempt.machineId, attempt.code, attempt.keyId, attempt.name, saved)
                    val outcome = connections.pair(request)
                    if (outcome is PairingOutcome.Paired) keep(outcome.machine)
                    Stage.Ended(attempt, outcome)
                } catch (_: MobileException.Cancelled) {
                    Stage.Code()
                } catch (error: MobileException) {
                    Stage.Ended(attempt, PairingOutcome.Failed(error.reason()))
                } catch (error: IOException) {
                    // a retry saves the machine: one that accepts this device's key already pairs again by its code
                    Stage.Ended(attempt, PairingOutcome.Failed(error.describe()))
                }
            stage.compareAndSet(running, end)
        }
    }

    // the machine accepts this device's key now, so a page closed at this moment must not lose it
    private suspend fun keep(machine: Machine) =
        withContext(NonCancellable) {
            graph.machines.save(StoredMachine.of(machine))
            connections.connect(machine)
        }

    override fun onCleared() = cancel()
}
