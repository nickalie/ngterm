package com.nickalie.ngterm.android.page

import android.annotation.SuppressLint
import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import android.view.ViewGroup
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.ComponentActivity
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.webkit.WebViewCompat
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.fake.fakePage
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.MobileEvent
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageCookie
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageSetup
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.Assert.assertTrue
import org.junit.rules.ExternalResource
import java.io.File
import java.util.UUID
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit

/** Pages in the device's own web view, over a fake core: made as the app makes them, and shown in an activity. */
internal class PageDevice : ExternalResource() {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val app = instrumentation.targetContext.applicationContext
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var scenario: ActivityScenario<ComponentActivity>
    private val pages = CopyOnWriteArrayList<Page>()

    val core = FakeMobileCore()

    /** The name of the next page's store, when a test must know it. */
    var nextStore: String? = null

    val stores =
        PageStores(File(app.noBackupFilesDir, "pages-device-test"), SystemProfiles(app)) {
            nextStore ?: UUID.randomUUID().toString()
        }

    /** A page with its web view, and what it told the app. */
    inner class Page(
        val id: String,
        setup: PageSetup,
    ) : PageHost {
        val offers = CopyOnWriteArrayList<String>()

        @Volatile var closes = 0

        @Volatile var broken = false

        @Volatile var downloads = 0
        val browser =
            WebPageBrowser(
                fakePage(id),
                setup,
                core,
                scope,
                PageTools(app, SystemPageEngine, stores, IsolatedPdfReader(app)),
                this,
            )

        override fun offer(address: String) {
            offers += address
        }

        override fun close() {
            closes += 1
        }

        override fun broken(broken: Boolean) {
            this.broken = broken
        }

        override fun downloadRefused() {
            downloads += 1
        }

        /** Puts a finger on the page at [x] and [y], in its own pixels, and takes it off as a [tap] or not. */
        fun touch(
            x: Float,
            y: Float,
            tap: Boolean = true,
        ) {
            val since = SystemClock.uptimeMillis()
            val end = if (tap) MotionEvent.ACTION_UP else MotionEvent.ACTION_CANCEL
            for (action in listOf(MotionEvent.ACTION_DOWN, end)) {
                instrumentation.runOnMainSync {
                    val scale = web().resources.displayMetrics.density
                    val event =
                        MotionEvent.obtain(since, SystemClock.uptimeMillis(), action, x * scale, y * scale, 0)
                    event.source = InputDevice.SOURCE_TOUCHSCREEN
                    web().dispatchTouchEvent(event)
                    event.recycle()
                }
                // the web view tells a tap from a hold and from a glance by the time
                Thread.sleep(if (tap) TAP_MS else HOLD_MS)
            }
        }

        fun perform(command: PageCommand) = instrumentation.runOnMainSync { browser.perform(command) }

        fun reports() =
            core.calls.filter { it.method == "pageReport" && it.args[0] == id }.map { it.args[1] as PageReport }

        fun shows(command: PageCommand) {
            val before = reports().count { it == PageReport.Finished }
            perform(command)
            await("$id never showed: ${reports()}") { reports().count { it == PageReport.Finished } > before }
        }

        /** What [script] gives in the main frame, as JSON. */
        fun ask(script: String): String {
            val answer = ArrayBlockingQueue<String>(1)
            instrumentation.runOnMainSync { web().evaluateJavascript(script) { answer += it ?: "null" } }
            return checkNotNull(answer.poll(WAIT_MS, TimeUnit.MILLISECONDS)) { "no answer to $script" }
        }

        fun awaitTrue(script: String) = await("$script never held") { ask(script) == "true" }

        /** Waits until each of the page's attempts told that it is over ([ATTEMPTS]). */
        fun awaitAttempts() {
            val deadline = System.currentTimeMillis() + WAIT_MS
            while (ask("tries.done") != "true") {
                val open = { ask("[...tries.open].join()") }
                check(System.currentTimeMillis() < deadline) { "attempts that never ended: ${open()}" }
                Thread.sleep(POLL_MS)
            }
        }

        /** The page's web view; on the main thread. */
        fun web() = frame.getChildAt(0) as WebView

        lateinit var frame: ViewGroup

        fun end() = instrumentation.runOnMainSync { browser.close() }
    }

    override fun before() {
        scenario = ActivityScenario.launch(ComponentActivity::class.java)
    }

    override fun after() {
        pages.forEach { it.end() }
        scenario.close()
        scope.cancel()
    }

    fun page(
        id: String,
        setup: PageSetup,
    ): Page {
        core.emit(MobileEvent.PageOpened(fakePage(id), setup))
        var made: Page? = null
        instrumentation.runOnMainSync {
            made = Page(id, setup)
        }
        val page = checkNotNull(made).also { pages += it }
        scenario.onActivity { activity ->
            page.frame = page.browser.attach(activity) as ViewGroup
            activity.addContentView(page.frame, FULL)
        }
        return page
    }

    /** What [script] gives at [address] in a plain web view on the browser store [store], once [enough] takes it. */
    @SuppressLint("SetJavaScriptEnabled")
    fun ask(
        store: String,
        address: String,
        script: String,
        enough: (String) -> Boolean = { true },
    ): String {
        val answer = ArrayBlockingQueue<String>(1)
        lateinit var web: WebView
        onMain {
            web = WebView(app)
            WebViewCompat.setProfile(web, store)
            web.settings.javaScriptEnabled = true
            web.settings.domStorageEnabled = true
            web.webViewClient =
                object : WebViewClient() {
                    override fun onPageFinished(
                        view: WebView,
                        url: String,
                    ) = view.evaluateJavascript(script) { answer += it ?: "null" }
                }
            web.loadUrl(address)
        }
        val next = { checkNotNull(answer.poll(WAIT_MS, TimeUnit.MILLISECONDS)) { "no answer to $script" } }
        var last = next()
        val deadline = System.currentTimeMillis() + WAIT_MS
        while (!enough(last) && System.currentTimeMillis() < deadline) {
            Thread.sleep(POLL_MS)
            onMain { web.evaluateJavascript(script) { answer += it ?: "null" } }
            last = next()
        }
        onMain(web::destroy)
        return last
    }

    fun onMain(work: () -> Unit) = instrumentation.runOnMainSync(work)

    companion object {
        const val WAIT_MS = 20_000L
        private const val POLL_MS = 50L
        private const val TAP_MS = 80L
        private const val HOLD_MS = 400L

        /**
         * A page's script that counts its attempts: `begin(name)` and `end(name)` for each, or `attempt(name, run)`
         * for one whose promise or worker tells its end. A frame tells its own with a message of its name. The
         * page's last script calls `tries.all()`.
         */
        val ATTEMPTS =
            """
            window.tries = {open: new Set(), made: false, get done() { return this.made && !this.open.size; },
              all() { this.made = true; }};
            const begin = (...names) => names.forEach((name) => tries.open.add(name));
            const end = (name) => tries.open.delete(name);
            addEventListener('message', (event) => end(event.data));
            const attempt = (name, run) => {
              begin(name);
              const over = () => end(name);
              let got;
              try { got = run(); } catch (error) { return over(); }
              if (got instanceof Promise || typeof got?.then === 'function') return got.then(over, over);
              for (const type of ['error', 'close', 'loadend', 'message']) got.addEventListener(type, over);
            };
            """.trimIndent()
        private val FULL =
            ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)

        fun await(
            otherwise: String,
            check: () -> Boolean,
        ) {
            val deadline = System.currentTimeMillis() + WAIT_MS
            while (!check()) {
                assertTrue(otherwise, System.currentTimeMillis() < deadline)
                Thread.sleep(POLL_MS)
            }
        }
    }
}

/** The setup of a page of [site], with the core's rules for a forward (ngterm-mobile setup.rs's `own_port_alone`). */
internal fun forwarded(
    site: LocalSite,
    host: String = "127.0.0.1",
    javascript: Boolean = true,
): PageSetup {
    val named = host.replace(".", "\\\\.")
    val own = "$named:${site.port}"
    val user = "([^/?#]*@)?"

    fun rule(
        filter: String,
        action: String,
    ) = """{"trigger":{"url-filter":"$filter"},"action":{"type":"$action"}}"""
    val rules =
        listOf(
            rule("^[^:]+://$user$named[:/]", "block"),
            rule("^http://$user$own/", "ignore-previous-rules"),
            rule("^ws://$user$own/", "ignore-previous-rules"),
        )
    return fakePageSetup(
        javascript = javascript,
        contentRules = rules.joinToString(",", "[", "]"),
        cookie = PageCookie(host, "ngterm-tunnel", "secret"),
    )
}
