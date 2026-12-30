package com.nickalie.ngterm.android

import android.os.Looper
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.intPreferencesKey
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.Shadows.shadowOf
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors

private const val STUCK_MS = 10_000L

// more than the steps that a change takes on the worker
private const val HOPS = 20
private val COUNT = intPreferencesKey("count")

/** A test blocks the main thread on a store that the app uses on the main thread at the same moment. */
@RunWith(AndroidJUnit4::class)
class TestStoresTest {
    @get:Rule
    val dir = TemporaryFolder()

    private val worker = Executors.newSingleThreadExecutor()
    private val storeScope = CoroutineScope(worker.asCoroutineDispatcher() + SupervisorJob())
    private val main = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val store by lazy { testStore(dir.root, "held", storeScope) }

    @After
    fun tearDown() {
        main.cancel()
        storeScope.cancel()
        worker.shutdown()
    }

    @Test
    fun aBlockingReadDoesNotWaitForAFirstReadOnTheMainThread() {
        main.launch { store.data.first() }
        settle()
        // the read takes its lock on the main thread, then its file work waits until this thread goes on
        val hold = CountDownLatch(1)
        worker.execute { hold.await() }
        shadowOf(Looper.getMainLooper()).idle()
        hold.countDown()
        assertEnds { store.data.first() }
    }

    @Test
    fun aBlockingChangeDoesNotWaitForAChangeOnTheMainThread() {
        runBlocking { store.data.first() }
        // the change takes its lock on the worker, then waits for its turn on the main thread
        main.launch { store.edit { it[COUNT] = 1 } }
        settle()
        assertEnds { store.edit { it[COUNT] = 2 } }
    }

    @Test
    fun aReadAfterAChangeAnswersAtOnce() {
        runBlocking { store.edit { it[COUNT] = 1 } }
        var read: Int? = null
        CoroutineScope(Dispatchers.Unconfined).launch { read = store.data.first()[COUNT] }
        assertEquals(1, read)
    }

    // lets the worker do its work, and the work that this work starts
    private fun settle() = repeat(HOPS) { worker.submit {}.get() }

    private fun assertEnds(use: suspend () -> Preferences) =
        assertNotNull(
            "the store waited for the thread that the test blocks",
            runBlocking { withTimeoutOrNull(STUCK_MS) { use() } },
        )
}
