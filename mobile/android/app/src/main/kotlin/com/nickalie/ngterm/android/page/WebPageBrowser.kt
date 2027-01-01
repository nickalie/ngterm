package com.nickalie.ngterm.android.page

import android.content.Context
import android.content.MutableContextWrapper
import android.view.ContextThemeWrapper
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.MobileException
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageScript
import com.nickalie.ngterm.core.ffi.PageSetup
import com.nickalie.ngterm.core.ffi.PageTarget
import com.nickalie.ngterm.core.ffi.RemotePage
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import org.json.JSONException
import org.json.JSONTokener
import kotlin.math.abs

/** What a [WebPageBrowser] works with beside its page: the [app], its web view, the pages' stores and a PDF reader. */
internal class PageTools(
    val app: Context,
    val engine: PageEngine,
    val stores: PageStores,
    val pdf: PdfReader,
)

/**
 * A page's web view, made with the core's [setup] alone. The core decides each navigation and gives each file
 * ([PageAccess]), and what else the page may ask for is refused ([PageRefusals]). Its browser store is new and its
 * own, so no page finds what another left, and it goes with the page.
 *
 * The view stays the same through a rotation: it lives in a frame that moves from one activity to the next. A device
 * whose web view cannot keep a page's limits shows none of it, and says so. Nothing here writes to the log. Use it on
 * the main thread; [scope] runs there too.
 */
@Suppress("TooManyFunctions") // a function for each step of a page's life
internal class WebPageBrowser(
    page: RemotePage,
    private val setup: PageSetup,
    private val core: MobileCoreInterface,
    private val scope: CoroutineScope,
    private val tools: PageTools,
    private val host: PageHost,
) : PageBrowser {
    private val page = page.id
    private val app = tools.app
    private val main = ContextCompat.getMainExecutor(app)
    private val words = PageWords(app)
    private val addresses = PageAddresses(setup.scheme, page.id, setup.text?.address)
    private val rules = setup.contentRules?.let(ContentRules::of)
    private val loads =
        PageLoads(::report, host::broken, { scope.launch { changeGround() } }, host::downloadRefused)
    private val messages = PageMessages(page.id, setup.handlers, addresses.origin, core, scope, ::report)

    // the page's browser store, once a web view had it: the page may leave data there until it closes
    private var store: String? = null

    // whether nothing of an earlier page is in that store
    private var emptied = false

    // the ground of the next document, and the one of what shows
    private var wanted = groundOf(page)
    private var background = wanted

    // whether the core gives the page's documents their colors, and thus loads the page again for a new theme
    private val themed = setup.scripts.any { "color-scheme:" in it.source }
    private val context = MutableContextWrapper(app.onGround(background))
    private val frame = FrameLayout(context)

    // the web view, once a load needs it, and what it was made with
    private var shown: Shown? = null
    private var scripts = setup.scripts

    // the commands that came while the page's store was not ready
    private var waiting: MutableList<PageCommand>? = null
    private var closed = false

    private class Shown(
        val web: WebView,
        val access: PageAccess,
        val policy: String?,
        val pdf: PdfPages,
        val removals: MutableList<() -> Unit> = mutableListOf(),
    )

    init {
        frame.setBackgroundColor(background)
    }

    override fun perform(command: PageCommand) {
        if (closed) return
        waiting?.let {
            it += command
            return
        }
        when (command) {
            is PageCommand.Load -> load(command, command.address) { addresses.toWeb(command.address) }
            is PageCommand.Show -> load(command, null) { it.show(command.html) }
            is PageCommand.Install -> install(command.scripts)
            is PageCommand.Offer -> host.offer(command.address)
            is PageCommand.Run -> run(command)
            PageCommand.Reload -> shown?.web?.reload()
            PageCommand.Back -> shown?.web?.goBack()
            PageCommand.Forward -> shown?.web?.goForward()
        }
    }

    // does [command], whose document is at [address]; [first] is where a web view made for it goes first
    private fun load(
        command: PageCommand,
        first: String?,
        address: (PageAccess) -> String,
    ) {
        val reason =
            when {
                !tools.engine.supported(app) -> words.unsupported

                // without its rules the page could reach what it must not
                setup.contentRules != null && rules == null -> words.unlimited

                else -> null
            }
        if (reason != null) return report(PageReport.Failed(reason))
        // its process may be gone
        if (loads.takeDoubt()) drop()
        val now = shown ?: make(first).also { shown = it }
        val held = waiting
        if (held != null) {
            held += command
        } else {
            val to = address(now.access)
            now.access.opened = to
            loads.begin(to)
            now.web.loadUrl(to)
        }
    }

    // the web view of this page, whose first address is [first]: where the forward of a page with a cookie is
    private fun make(first: String?): Shown {
        val store = store ?: tools.stores.next().also { store = it }
        val web = WebView(context)
        // the store comes first: a web view that did anything has one already
        tools.engine.open(web, store)
        web.settings.limit()
        // the device offers to keep nothing that is typed into a page
        web.importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
        val forward = first?.takeIf { setup.cookie != null }?.let(::originOf)
        val policy = PagePolicy.of(setup, addresses.origin, forward)
        val playlists = forward?.let { Playlists(it, tools.engine.cookies(store)) }
        val pdf = PdfPages(tools.pdf, words)
        val access = PageAccess(page, core, addresses, PageLimits(rules, policy, playlists), pdf)
        web.webViewClient =
            PageClient(access, loads, words, offer = host::offer, onShown = ::tellShown) { ended(web) }
        web.webChromeClient =
            PageRefusals(
                onWindow = { address, clicked -> window(access, address, clicked) },
                onClose = host::close,
                onTitle = ::tellShown,
                // the web view's words for that end are on their way
                onEnd = { main.execute { over(web) } },
            )
        tools.engine.watch(web) { if (loads.waits) ended(web) }
        web.setDownloadListener { address, _, _, _, _ -> loads.download(address) }
        web.setBackgroundColor(background)
        if (setup.handlers.isNotEmpty()) {
            tools.engine.listen(web, PageScripts.PORT, addresses.origin, messages::take)
        }
        frame.addView(
            web,
            ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT),
        )
        val made = Shown(web, access, policy, pdf)
        addScripts(made)
        prepare(store, forward)
        return made
    }

    // empties [store] and puts the cookie of the page at [forward] into it, while the page's commands wait. A new store
    // is not always empty: the web view names its directory by a number, which it takes again for another page when the
    // app ended before that number was on the disk
    private fun prepare(
        store: String,
        forward: String?,
    ) {
        val held = mutableListOf<PageCommand>()
        waiting = held
        // a page that closed, or lost its web view, has another wipe after this one, whose end counts for nothing then
        val current = { waiting === held }
        val ready = {
            if (current()) {
                waiting = null
                held.forEach(::perform)
            }
        }
        val fill = {
            val cookie = setup.cookie
            if (cookie != null && forward != null) {
                tools.engine.setCookie(store, forward, cookie, ready)
            } else {
                ready()
            }
        }
        if (emptied) return fill()
        tools.engine.wipe(store) {
            if (current()) {
                emptied = true
                fill()
            }
        }
    }

    private fun addScripts(to: Shown) {
        val served = setup.handlers.isNotEmpty()
        PageScripts
            .atStart(scripts, setup.handlers, to.policy, addresses.origin.takeIf { served })
            .mapTo(to.removals) { tools.engine.addScript(to.web, it) }
    }

    private fun install(next: List<PageScript>) {
        scripts = next
        val now = shown ?: return
        now.removals.forEach { it() }
        now.removals.clear()
        addScripts(now)
    }

    private fun run(command: PageCommand.Run) {
        val web = shown?.web ?: return report(PageReport.Answer(command.call, null))
        web.evaluateJavascript(command.script) { value -> report(PageReport.Answer(command.call, textOf(value))) }
    }

    private fun window(
        access: PageAccess,
        address: String,
        clicked: Boolean,
    ) {
        val answer = access.decide(address, PageTarget.NEW_WINDOW, clicked)
        if (answer is PageNavigation.Offer) host.offer(answer.address)
    }

    // an error page is the web view's own: the core hears of nothing it shows
    private fun tellShown() {
        val now = shown ?: return
        val address = now.web.url
        if (loads.broken || address == null) return
        // a document with no title has its address for one
        val title = now.web.title?.takeUnless { it.isBlank() || address.endsWith(it) }
        report(PageReport.Shown(addresses.toCore(address), title, now.web.canGoBack(), now.web.canGoForward()))
    }

    // a process that ends before the web view knows it well is not told as gone: the process gives no answer, or the
    // load ends with no word of how. A download gives the second sign too, before its own word, so the web view stays
    // to say it
    private fun over(web: WebView) {
        if (shown?.web === web && loads.lost()) changeGround()
    }

    private fun ended(web: WebView) {
        if (shown?.web !== web) return
        drop()
        // a sign told it already
        if (loads.takeDoubt()) return
        loads.processEnded()
        changeGround()
    }

    private fun drop() {
        val last = shown ?: return
        shown = null
        waiting = null
        frame.removeView(last.web)
        last.web.destroy()
        last.pdf.close()
    }

    override fun wear(background: Int) {
        wanted = background
        // the machine can refuse the load that brings the new colors, and the text of the old ones stays
        if (!themed || !loads.shows) changeGround()
    }

    private fun changeGround() {
        if (background == wanted) return
        background = wanted
        frame.setBackgroundColor(background)
        val web = shown?.web
        web?.setBackgroundColor(background)
        context.baseContext = (context.baseContext as ContextThemeWrapper).baseContext.onGround(background)
        web?.dispatchConfigurationChanged(context.resources.configuration)
    }

    override fun retry(): Boolean {
        val web = shown?.takeUnless { it.access.isPdf }?.web
        val refused = loads.refused
        val steps = if (refused?.inHistory == true) web?.stepsTo(refused.address) else null
        // a PDF page, or the document that shows (no step), is the core's to load again
        if (web == null || refused == null || steps == 0) return false
        if (steps == null) {
            loads.begin(refused.address)
            web.loadUrl(refused.address)
        } else {
            web.goBackOrForward(steps)
        }
        return true
    }

    override fun attach(context: Context): View {
        detach()
        this.context.baseContext = context.onGround(background)
        return frame
    }

    override fun detach() {
        (frame.parent as? ViewGroup)?.removeView(frame)
        context.baseContext = app.onGround(background)
    }

    override fun close() {
        if (closed) return
        closed = true
        detach()
        drop()
        store?.let(tools.engine::wipe)
    }

    private fun report(report: PageReport) {
        if (closed) return
        try {
            core.pageReport(page, report)
        } catch (_: MobileException) {
            // a core that has stopped hears nothing
        }
    }

    private companion object {
        // the core's parser takes addresses that java.net.URI does not
        fun originOf(address: String): String =
            address.toUri().let { "${it.scheme}://${it.encodedAuthority.orEmpty().substringAfterLast('@')}" }

        // how far the nearest document of [address] is in the history, or null when it is not there
        fun WebView.stepsTo(address: String): Int? {
            val history = copyBackForwardList()
            return (0 until history.size)
                .filter { history.getItemAtIndex(it).url.substringBefore('#') == address.substringBefore('#') }
                .map { it - history.currentIndex }
                .minByOrNull(::abs)
        }

        // the string that a script gave, which the web view hands over as JSON
        fun textOf(value: String?): String? =
            try {
                value?.takeIf { it.startsWith('"') }?.let { JSONTokener(it).nextValue() as? String }
            } catch (_: JSONException) {
                null
            }
    }
}
