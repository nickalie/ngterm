package com.nickalie.ngterm.android.data

import com.nickalie.ngterm.android.testMachine
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakePeerCapabilities
import com.nickalie.ngterm.core.ffi.KeyVault
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.VaultException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** A key the device refused while it was locked is tried again once the app is in front (upstream's #1242). */
class LockedKeysTest {
    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private var locked = true
    private val keys =
        LockedKeys(
            object : KeyVault {
                override fun load(keyId: String): ByteArray {
                    if (keyId == "gone") throw VaultException.Missing(keyId)
                    if (locked) throw VaultException.Unavailable("The key could not be unlocked.")
                    return byteArrayOf(1)
                }
            },
        )
    private lateinit var core: FakeMobileCore
    private val connections =
        Connections(scope, { 0L }, ::fakePeerCapabilities) { sink -> FakeMobileCore(sink).also { core = it } }
    private val visible = MutableStateFlow(false)

    @After
    fun tearDown() = scope.cancel()

    private fun connects() = core.calls.filter { it.method == "connect" }.size

    // a connect that fails as the key's own refusal does
    private fun refused(keyId: String) {
        assertThrows(VaultException.Unavailable::class.java) { keys.load(keyId) }
        core.failNext("connect", MobileException.Unreachable("the key could not be unlocked"))
        connections.connect(testMachine(keyId = keyId).toCore())
        assertTrue(connections.links.value["m1"] is Link.Unreachable)
    }

    @Test
    fun aRefusedKeyIsNamedOnceAndAMissingOneNever() {
        assertThrows(VaultException.Unavailable::class.java) { keys.load("k1") }
        assertThrows(VaultException.Missing::class.java) { keys.load("gone") }
        assertEquals(setOf("k1"), keys.take())
        assertEquals(emptySet<String>(), keys.take())
    }

    @Test
    fun aKeyThatOpensAfterAllIsNotNamed() {
        assertThrows(VaultException.Unavailable::class.java) { keys.load("k1") }
        locked = false
        keys.load("k1")
        assertEquals(emptySet<String>(), keys.take())
    }

    @Test
    fun aMachineWhoseKeyWasRefusedConnectsAsTheAppComesToTheFront() {
        retryLockedKeys(scope, visible, keys, connections)
        refused("k1")
        assertEquals(1, connects())
        visible.value = true
        assertEquals(2, connects())
        assertEquals(Link.Connected, connections.links.value["m1"])
        // it isn't tried on every return
        visible.value = false
        visible.value = true
        assertEquals(2, connects())
    }

    @Test
    fun aMachineThatFailedForAnotherReasonStaysAsItIs() {
        retryLockedKeys(scope, visible, keys, connections)
        core.failNext("connect", MobileException.Unreachable("connection refused"))
        connections.connect(testMachine(keyId = "k1").toCore())
        visible.value = true
        assertEquals(1, connects())
    }
}
