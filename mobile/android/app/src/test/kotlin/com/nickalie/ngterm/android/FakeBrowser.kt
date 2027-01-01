package com.nickalie.ngterm.android

import android.content.Context
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import com.nickalie.ngterm.android.page.PageBrowser
import com.nickalie.ngterm.android.page.PageBrowsers
import com.nickalie.ngterm.android.page.PageHost
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageSetup
import com.nickalie.ngterm.core.ffi.RemotePage

/** Makes a [FakeBrowser] for each page, and keeps them by page id ([made]). */
class FakeBrowsers : PageBrowsers {
    val made = mutableMapOf<String, FakeBrowser>()

    override fun make(
        page: RemotePage,
        setup: PageSetup,
        host: PageHost,
    ) = FakeBrowser(page.name, host).also { made[page.id] = it }
}

/** A page's web view for the tests: it notes what the core commands and draws its page's name. */
class FakeBrowser(
    private val name: String,
    val host: PageHost,
) : PageBrowser {
    val commands = mutableListOf<PageCommand>()
    val grounds = mutableListOf<Int>()

    /** The refused file that a retry loads, and how often it did. */
    var refused = false
    var retries = 0
        private set
    var closed = false
        private set

    /** The page's view, once it was in a screen. */
    var view: View? = null
        private set

    override fun perform(command: PageCommand) {
        commands += command
    }

    override fun wear(background: Int) {
        grounds += background
    }

    override fun retry(): Boolean {
        if (refused) retries += 1
        return refused
    }

    override fun attach(context: Context): View {
        detach()
        return view ?: TextView(context).apply { text = name }.also { view = it }
    }

    override fun detach() {
        (view?.parent as? ViewGroup)?.removeView(view)
    }

    override fun close() {
        closed = true
        detach()
    }
}
