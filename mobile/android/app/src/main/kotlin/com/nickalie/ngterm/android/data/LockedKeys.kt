package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.core.ffi.KeyVault
import com.nickalie.ngterm.core.ffi.VaultException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.launch
import java.util.concurrent.ConcurrentHashMap

/**
 * The app's [vault] as the core reads it, remembering which keys the device would not open: it can refuse one while it
 * is locked, and the connect that asked for it fails for good.
 */
class LockedKeys(
    private val vault: KeyVault,
) : KeyVault {
    private val refused: MutableSet<String> = ConcurrentHashMap.newKeySet()

    override fun load(keyId: String): ByteArray =
        try {
            vault.load(keyId).also { refused -= keyId }
        } catch (error: VaultException.Unavailable) {
            refused += keyId
            throw error
        }

    /** The keys refused since the last call. */
    fun take(): Set<String> = refused.toSet().also(refused::removeAll)
}

/**
 * Connects again, each time the app comes to the front ([visible]), the machines whose connect failed on a key of
 * [keys] that the device would not open: it is unlocked by then.
 */
fun retryLockedKeys(
    scope: CoroutineScope,
    visible: StateFlow<Boolean>,
    keys: LockedKeys,
    connections: Connections,
): Job = scope.launch { visible.filter { it }.collect { connections.retryKeys(keys.take()) } }
