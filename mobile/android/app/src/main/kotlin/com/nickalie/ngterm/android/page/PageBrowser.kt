package com.nickalie.ngterm.android.page

import android.content.Context
import android.view.View
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import com.nickalie.ngterm.android.ui.theme.parseHexColor
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageSetup
import com.nickalie.ngterm.core.ffi.RemotePage

/** What draws a page: the core commands it from the moment the page opens until it closes. */
interface PageBrowser {
    /** Does [command]. */
    fun perform(command: PageCommand)

    /**
     * Draws the ground under the page in [background], an opaque color. A document that has its colors from the app
     * keeps the ground that it came with, and the next one gets this.
     */
    fun wear(background: Int)

    /**
     * Loads the file again that the machine refused while a page shows; `false` when there is none, or when the core
     * must load the page itself again (a PDF page, or the document that shows).
     */
    fun retry(): Boolean

    /** The page's view, to put into the screen of [context]. It is the same view each time: it loads nothing again. */
    fun attach(context: Context): View

    /** Takes the page's view out of the screen that has it. */
    fun detach()

    /** Ends the page, and removes what it left. */
    fun close()
}

/** What a [PageBrowser] tells the app of its page. */
interface PageHost {
    /** The user may open [address] in the browser. */
    fun offer(address: String)

    /** The page wants to close. */
    fun close()

    /** Whether the page's content is gone from the screen (its load failed, or its process ended). */
    fun broken(broken: Boolean)

    /** The page that shows wanted a file to download, which it does not get. */
    fun downloadRefused()
}

/** Makes what draws a page with its setup alone. */
fun interface PageBrowsers {
    /** What draws [page], made with [setup], which tells [host] what the app must know. */
    fun make(
        page: RemotePage,
        setup: PageSetup,
        host: PageHost,
    ): PageBrowser
}

/** The ground under [page], as its machine's app or this one gives it: black for none that can be read. */
internal fun groundOf(page: RemotePage): Int = (parseHexColor(page.background) ?: Color.Black).toArgb()
