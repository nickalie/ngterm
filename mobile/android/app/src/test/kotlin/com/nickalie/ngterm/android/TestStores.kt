package com.nickalie.ngterm.android

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.withContext
import java.io.File

/** A Preferences DataStore in [dir]/[name], its file work on [scope]. A test can block the main thread on it. */
fun testStore(
    dir: File,
    name: String,
    scope: CoroutineScope = CoroutineScope(Dispatchers.IO + SupervisorJob()),
): DataStore<Preferences> =
    OffThreadStore(PreferenceDataStoreFactory.create(scope = scope) { File(dir, "$name.preferences_pb") })

/**
 * [store], with no lock that waits for the thread of a caller. DataStore holds its locks while a first read and a
 * change go back to the dispatcher of their caller. If that is the main thread, and a test blocks it on the same store,
 * the test waits for itself.
 */
private class OffThreadStore(
    private val store: DataStore<Preferences>,
) : DataStore<Preferences> {
    @Volatile private var used = false

    // a read after the first use takes no lock, so it stays on its thread
    override val data: Flow<Preferences> =
        flow {
            if (!used) withContext(Dispatchers.IO) { store.data.first() }
            used = true
            emitAll(store.data)
        }

    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences =
        withContext(Dispatchers.IO) { store.updateData(transform) }.also { used = true }
}
