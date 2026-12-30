package com.nickalie.ngterm.android.page

import android.annotation.SuppressLint
import androidx.webkit.ProfileStore
import androidx.webkit.WebViewFeature
import java.io.File
import java.util.UUID

/**
 * The browser stores of the pages, one for each and named by it alone. The web view has no store in memory, and it
 * deletes a store's directory only in a process that has not used it: a page's data goes as the page closes, and its
 * empty store, or the whole one of an app that the system ended, at the app's next start. [marker] is there once a
 * page was open, so that a start with nothing to remove does not load the web view.
 */
internal class PageStores(
    private val marker: File,
    private val profiles: Profiles = SystemProfiles,
) {
    /** The web view's stores by name. */
    interface Profiles {
        /** The names of the stores there are. */
        fun names(): List<String>

        /** Deletes the store [name], which this process has not used. */
        fun delete(name: String)
    }

    /** The name of a new page's store. */
    fun next(): String {
        marker.parentFile?.mkdirs()
        marker.createNewFile()
        return PREFIX + UUID.randomUUID()
    }

    /** Removes the stores of an earlier process; call it before this one opens a page. */
    fun sweep() {
        if (!marker.exists()) return
        val left = profiles.names().filter { it.startsWith(PREFIX) }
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
internal object SystemProfiles : PageStores.Profiles {
    override fun names(): List<String> =
        if (WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)) {
            ProfileStore.getInstance().allProfileNames
        } else {
            emptyList()
        }

    @SuppressLint("RequiresFeature") // only a web view that has the feature names a store
    override fun delete(name: String) {
        ProfileStore.getInstance().deleteProfile(name)
    }
}
