package com.nickalie.ngterm.android.page

import android.annotation.SuppressLint
import android.content.Context
import androidx.webkit.ProfileStore
import java.io.File
import java.util.UUID

/**
 * The browser stores of the pages, one for each and named by it alone. The web view has no store in memory, and it
 * deletes a store's directory only in a process that has not used it: a page's data goes as the page closes, and its
 * empty store, or the whole one of an app that the system ended, at the app's next start. [marker] is there once a
 * page had a store, so that a start with nothing to remove does not load the web view. [name] names a new page's.
 */
internal class PageStores(
    private val marker: File,
    private val profiles: Profiles,
    private val name: () -> String = { UUID.randomUUID().toString() },
) {
    /** The web view's stores by name. */
    interface Profiles {
        /** The names of the stores there are; `null` while the device has no web view that can say. */
        fun names(): List<String>?

        /** Deletes the store [name], which this process has not used. */
        fun delete(name: String)
    }

    /** The name of a new page's store. */
    fun next(): String {
        marker.parentFile?.mkdirs()
        marker.createNewFile()
        return PREFIX + name()
    }

    /** Removes the stores of an earlier process; call it before this one opens a page. */
    fun sweep() {
        if (!marker.exists()) return
        val left = profiles.names()?.filter { it.startsWith(PREFIX) } ?: return
        if (left.count { !deleted(it) } == 0) marker.delete()
    }

    private fun deleted(name: String): Boolean =
        try {
            profiles.delete(name)
            true
        } catch (_: IllegalStateException) {
            // in use after all: the next start removes it
            false
        }

    private companion object {
        const val PREFIX = "page-"
    }
}

/** The system's web view as [PageStores] needs it. */
internal class SystemProfiles(
    private val context: Context,
) : PageStores.Profiles {
    @SuppressLint("RequiresFeature") // a supported web view has the feature
    override fun names(): List<String>? =
        if (SystemPageEngine.supported(context)) ProfileStore.getInstance().allProfileNames else null

    @SuppressLint("RequiresFeature") // only a web view that has the feature names a store
    override fun delete(name: String) {
        ProfileStore.getInstance().deleteProfile(name)
    }
}
