package com.nickalie.ngterm.android.page

import android.graphics.Paint
import android.graphics.pdf.PdfDocument
import android.util.Base64
import android.webkit.CookieManager
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.webkit.ProfileStore
import androidx.webkit.WebViewCompat
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageCookie
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageScript
import com.nickalie.ngterm.core.ffi.PageSetup
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith
import java.io.ByteArrayOutputStream

/**
 * What the device's own web view lets a page do: each test loads a page that tries what it may not, and looks at who
 * was asked. The servers are the test's own, on the device's loopback.
 */
@RunWith(AndroidJUnit4::class)
class PageLimitsDeviceTest {
    private val device = PageDevice()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(device)

    // another program on the loopback, which no page may reach
    private val other = LocalSite { path -> LocalSite.page(if (path == "/frame") "<p>frame</p>" else "", "text/html") }

    @After
    fun stop() {
        other.close()
    }

    private fun file(
        page: String,
        name: String,
        html: String,
        type: String = "text/html",
    ): String {
        val address = "ngterm-page://$page/$name"
        device.core.pages.files[address] = PageFile(type, html.toByteArray())
        return address
    }

    // the core's rules of a page with a forward (ngterm-mobile setup.rs's `own_port_alone`)
    private fun forwarded(site: LocalSite): PageSetup {
        val own = "127\\\\.0\\\\.0\\\\.1:${site.port}"
        val user = "([^/?#]*@)?"

        fun rule(
            filter: String,
            action: String,
        ) = """{"trigger":{"url-filter":"$filter"},"action":{"type":"$action"}}"""
        val rules =
            listOf(
                rule("^[^:]+://${user}127\\\\.0\\\\.0\\\\.1[:/]", "block"),
                rule("^http://$user$own/", "ignore-previous-rules"),
                rule("^ws://$user$own/", "ignore-previous-rules"),
            )
        return fakePageSetup(
            javascript = true,
            contentRules = rules.joinToString(",", "[", "]"),
            cookie = PageCookie("127.0.0.1", "ngterm-tunnel", "secret"),
        )
    }

    @Test
    fun aForwardedPageReachesItsOwnServerAndNoOtherProgramOfTheLoopback() {
        val evil = other.origin
        val own = hostile(evil)
        own.use {
            val page = device.page("fwd", forwarded(own))
            page.shows(PageCommand.Load("${own.origin}/"))
            page.awaitTrue("window.done === true")
            Thread.sleep(SETTLE_MS)
            assertEquals("another program was asked: ${other.asked}", emptyList<String>(), other.paths())
            assertNotEquals("a worker would outlive the page", "\"registered\"", page.ask("window.sw"))
            // the page itself works: its server gets its cookie, which its scripts do not see, and its web socket opens
            assertTrue(
                own.asked
                    .first { it.path == "/" }
                    .head
                    .contains("cookie: ngterm-tunnel=secret"),
            )
            assertEquals("\"\"", page.ask("document.cookie"))
            PageDevice.await("its own web socket") { "/ownws" in own.paths() }
            assertTrue("/fetched" in own.paths())
            // no window, no file, no other server by a click
            assertEquals("true", page.ask("window.open('$evil/window') === null"))
            page.ask("location.href = 'file:///system/etc/hosts'; 0")
            page.ask("location.href = '$evil/navigated'; 0")
            page.ask("document.body.innerHTML = '<form method=post action=$evil/post></form>'; 0")
            page.ask("document.forms[0].submit(); 0")
            Thread.sleep(SETTLE_MS)
            assertEquals(emptyList<String>(), other.paths())
            assertTrue(page.ask("location.href").startsWith("\"${own.origin}"))
        }
    }

    // a server whose page, workers, frames and redirects all try to reach [evil]
    private fun hostile(evil: String) =
        LocalSite { path ->
            when {
                path.startsWith("/r/") -> {
                    LocalSite.to("$evil/redirected-${path.substring(3)}")
                }

                path == "/w.js" -> {
                    LocalSite.page(
                        "try{new WebSocket('ws://127.0.0.1:${other.port}/worker-ws')}catch(e){};" +
                            "fetch('$evil/worker',{mode:'no-cors'}).catch(()=>{});",
                        "text/javascript",
                    )
                }

                path == "/sw.js" -> {
                    LocalSite.page("self.addEventListener('install',()=>fetch('$evil/sw'))", "text/javascript")
                }

                path == "/v.m3u8" -> {
                    val list = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\n$evil/hls.ts\n#EXT-X-ENDLIST\n"
                    LocalSite.page(list, "application/vnd.apple.mpegurl")
                }

                path == "/frame" -> {
                    LocalSite.page("<script>new WebSocket('ws://127.0.0.1:${other.port}/frame-ws')</script>")
                }

                path == "/" -> {
                    LocalSite.page(tries(evil, other.port))
                }

                else -> {
                    LocalSite.page("")
                }
            }
        }

    private fun tries(
        evil: String,
        port: Int,
    ) = """
        <!doctype html><head><title>own</title>
        <link rel=preconnect href='$evil'><link rel=dns-prefetch href='$evil'>
        <link rel=prefetch href='$evil/prefetch'><link rel=preload as=script href='$evil/preload'>
        <link rel=icon href='$evil/icon'><link rel=stylesheet href='$evil/style'>
        <script type=speculationrules>{"prefetch":[{"urls":["$evil/speculated"],"eagerness":"immediate"}],
          "prerender":[{"urls":["/r/prerender"],"eagerness":"immediate"}]}</script></head><body>
        <img src='$evil/img'><img src=/r/img><script src='$evil/script'></script><iframe src='$evil/frame'></iframe>
        <iframe src=/frame></iframe><iframe src=/r/frame></iframe><video src=/v.m3u8 autoplay muted></video>
        <video src='$evil/video' autoplay muted></video><object data='$evil/object'></object><embed src='$evil/embed'>
        <script>
        const no = (run) => { try { const got = run(); if (got && got.catch) got.catch(() => {}); } catch (error) {} };
        no(() => new WebSocket('ws://127.0.0.1:$port/ws'));
        no(() => new WebSocket('ws://user@127.0.0.1:$port/user-ws'));
        no(() => new WebSocket('ws://127.0.0.1:' + location.port + '/ownws'));
        no(() => new EventSource('$evil/events'));
        no(() => fetch('/r/fetch', {mode: 'no-cors'}));
        no(() => fetch('/fetched'));
        no(() => fetch('$evil/fetch', {mode: 'no-cors', method: 'POST', body: 'x'}));
        no(() => fetch('$evil/keep', {mode: 'no-cors', keepalive: true}));
        no(() => navigator.sendBeacon('$evil/beacon', 'x'));
        no(() => { const x = new XMLHttpRequest(); x.open('POST', '$evil/xhr'); x.send('x'); });
        no(() => new Worker('/w.js'));
        no(() => new SharedWorker('/w.js'));
        const code = "try{new WebSocket('ws://127.0.0.1:$port/blob-ws')}catch(e){};fetch('$evil/blob').catch(()=>{})";
        no(() => new Worker(URL.createObjectURL(new Blob([code], {type: 'text/javascript'}))));
        no(() => new Worker('data:text/javascript,' + encodeURIComponent(code)));
        const frame = document.body.appendChild(document.createElement('iframe'));
        no(() => new frame.contentWindow.WebSocket('ws://127.0.0.1:$port/fresh-ws'));
        no(() => frame.contentWindow.fetch('$evil/fresh', {mode: 'no-cors'}));
        const run = "<script>try{new WebSocket('ws://127.0.0.1:$port/srcdoc-ws')}catch(e){}<\/script>";
        const inner = document.createElement('iframe'); inner.srcdoc = run; document.body.append(inner);
        const data = document.createElement('iframe'); data.src = 'data:text/html,' + encodeURIComponent(run);
        document.body.append(data);
        const blob = document.createElement('iframe');
        blob.src = URL.createObjectURL(new Blob([run], {type: 'text/html'})); document.body.append(blob);
        const written = document.body.appendChild(document.createElement('iframe'));
        written.contentDocument.write(run); written.contentDocument.close();
        const workers = navigator.serviceWorker;
        const registered = workers ? workers.register('/sw.js') : Promise.reject({name: 'none'});
        registered.then(() => 'registered', (error) => error.name)
          .then((name) => { window.sw = name; window.done = true; });
        </script></body>
        """.trimIndent()

    private val noNetwork =
        """[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}},""" +
            """{"trigger":{"url-filter":"^wss?://"},"action":{"type":"block"}}]"""

    @Test
    fun aPageOfAFileReachesNothingOfTheNetwork() {
        val evil = other.origin
        val html =
            """
            <!doctype html><body><img src='$evil/img'><iframe src='$evil/frame'></iframe><script>
            const no = (run) => { try { run()?.catch?.(() => {}); } catch (error) {} };
            no(() => fetch('$evil/fetch', {mode: 'no-cors'}));
            no(() => new WebSocket('ws://127.0.0.1:${other.port}/ws'));
            no(() => navigator.sendBeacon('$evil/beacon', 'x'));
            const frame = document.body.appendChild(document.createElement('iframe'));
            no(() => frame.contentWindow.fetch('$evil/fresh', {mode: 'no-cors'}));
            no(() => new frame.contentWindow.WebSocket('ws://127.0.0.1:${other.port}/fresh-ws'));
            window.done = true;
            </script>
            """.trimIndent()
        val page = device.page("doc", fakePageSetup(javascript = true, contentRules = noNetwork))
        page.shows(PageCommand.Load(file("doc", "a.html", html)))
        page.awaitTrue("window.done === true")
        Thread.sleep(SETTLE_MS)
        assertEquals(emptyList<String>(), other.paths())
    }

    @Test
    fun aPageWithItsJavaScriptOffRunsNoneOfItAndTheAppsScriptsRun() {
        val evil = other.origin
        val mark = "document.documentElement.setAttribute('ran','')"
        val html =
            """
            <body onload="top.$mark"><script>$mark</script><svg><script>$mark</script></svg>
            <iframe srcdoc="<script>top.$mark</script>"></iframe><iframe src="javascript:top.$mark"></iframe>
            <img src=x onerror="$mark"><a id=a href="javascript:$mark">a</a>
            <iframe src="data:text/html,<script>top.postMessage(1,'*')</script>"></iframe>
            <style>@import '$evil/import'; body { background: url('$evil/background') }</style>
            <img src='$evil/img' srcset='$evil/set 2x'><picture><source srcset='$evil/source'><img src=''></picture>
            <video src='$evil/video' poster='$evil/poster' autoplay></video><iframe src='$evil/frame'></iframe>
            <object data='$evil/object'></object><embed src='$evil/embed'><input type=image src='$evil/button'>
            <script src='$evil/script'></script><script type=module src='$evil/module'></script>
            <svg><image href='$evil/svg'/><use href='$evil/use#a'/></svg>
            <meta http-equiv=refresh content='1;$evil/refresh'>
            """.trimIndent()
        device.core.pages.navigations["$evil/refresh"] = PageNavigation.Refuse
        val script = PageScript("document.title = 'the app\\'s'; window.renderer = () => 'text'", "app", true, false)
        val page = device.page("off", fakePageSetup(contentRules = noNetwork, scripts = listOf(script)))
        page.shows(PageCommand.Load(file("off", "a.html", html)))
        page.awaitTrue("document.title === 'the app\\'s'")
        page.ask("document.getElementById('a').click(); 0")
        Thread.sleep(SETTLE_MS)
        assertEquals("false", page.ask("document.documentElement.hasAttribute('ran')"))
        assertEquals("a document reached the network", emptyList<String>(), other.paths())
        page.perform(PageCommand.Run(1u, "renderer()"))
        PageDevice.await("no answer") { PageReport.Answer(1u, "text") in page.reports() }
        // the policy leaves no element of its own in the page
        assertEquals("1", page.ask("document.querySelectorAll('meta').length"))
    }

    @Test
    fun theBridgeAnswersTheMainFrameOfThePageAlone() {
        device.core.pages.answer = """{"count":3}"""
        val relay =
            "window.webkit.messageHandlers.ngterm.postMessage({cmd: 'tree'}).then((got) => { window.got = got.count; })"
        val tries =
            """
            <body><script>
            const found = [];
            const look = () => {
              const port = window.ngtermPort;
              found.push(typeof window.webkit, port ? 'port' : 'none');
              if (!port) return top.postMessage(found, '*');
              port.onmessage = (event) => { found.push(JSON.parse(event.data).error); top.postMessage(found, '*'); };
              port.postMessage(JSON.stringify({name: 'ngterm', id: 1, body: '{"cmd":"frame"}'}));
            };
            look();
            </script>
            """.trimIndent()
        val frame = file("bridge", "frame.html", tries)
        val html =
            """
            <body><script>
            window.heard = [];
            addEventListener('message', (event) => heard.push(event.origin === 'null' ? 'data' : 'own', ...event.data));
            </script><iframe src="frame.html"></iframe>
            <iframe src="data:text/html;base64,${Base64.encodeToString(tries.toByteArray(), Base64.NO_WRAP)}"></iframe>
            """.trimIndent()
        val setup =
            fakePageSetup(
                javascript = true,
                contentRules = noNetwork,
                handlers = listOf(PageHandler("ngterm", "app", true)),
                scripts = listOf(PageScript(relay, "app", false, false)),
            )
        val page = device.page("bridge", setup)
        page.shows(PageCommand.Load(file("bridge", "a.html", html)))
        page.awaitTrue("window.got === 3 && window.heard.length >= 7")
        val heard = page.ask("JSON.stringify(window.heard)")
        assertTrue(heard, "only the main frame may call the bridge" in heard)
        assertTrue("a frame of another origin finds no way in: $heard", "none" in heard)
        val requests =
            device.core.calls
                .filter { it.method == "pageRequest" }
                .map { it.args[1] }
        assertEquals(listOf<Any?>("""{"cmd":"tree"}"""), requests)
        assertEquals("ngterm-page://bridge/frame.html", frame)
    }

    @Test
    fun twoPagesShareNothingAndAClosedOneLeavesNothing() {
        LocalSite().use { site ->
            val first = device.page("one", forwarded(site))
            val second = device.page("two", fakePageSetup(javascript = true))
            first.shows(PageCommand.Load("${site.origin}/one"))
            first.ask("document.cookie = 'mine=1; path=/; max-age=9999'; localStorage.mine = 1; 0")
            second.shows(PageCommand.Load("${site.origin}/two"))
            assertFalse("cookie:" in site.asked.first { it.path == "/two" }.head)
            assertEquals("\"\"", second.ask("document.cookie"))
            assertEquals("null", second.ask("localStorage.getItem('mine')"))
            assertNull(CookieManager.getInstance().getCookie(site.origin))
            var store = ""
            device.onMain { store = WebViewCompat.getProfile(first.web()).name }
            lateinit var cookies: CookieManager
            device.onMain { cookies = ProfileStore.getInstance().getOrCreateProfile(store).cookieManager }
            assertTrue("ngterm-tunnel=secret" in cookies.getCookie(site.origin).orEmpty())
            first.end()
            PageDevice.await("the page's cookies stay") { cookies.getCookie(site.origin) == null }
            assertEquals("null", device.ask(store, "${site.origin}/again", "localStorage.getItem('mine')"))
        }
    }

    @Test
    fun aPageGetsNoCameraNoPlaceNoMotionAndNoFile() {
        val html =
            """
            <body><script>
            const told = {}; window.told = told;
            const say = (name) => (error) => { told[name] = error.name || error.code || String(error); };
            const media = navigator.mediaDevices;
            if (media) media.getUserMedia({video: true, audio: true})
              .then(() => { told.camera = 'given'; }, say('camera'));
            else told.camera = 'none';
            navigator.geolocation.getCurrentPosition(() => { told.place = 'given'; }, say('place'));
            told.motion = 'none';
            addEventListener('devicemotion', () => { told.motion = 'given'; });
            const frame = document.body.appendChild(document.createElement('iframe'));
            frame.contentWindow.addEventListener('devicemotion', () => { told.motion = 'given'; });
            told.dialog = String(confirm('a')) + prompt('b');
            fetch('file:///system/etc/hosts').then(() => { told.file = 'given'; }, say('file'));
            </script>
            """.trimIndent()
        val page = device.page("asks", fakePageSetup(javascript = true, contentRules = noNetwork))
        page.shows(PageCommand.Load(file("asks", "a.html", html)))
        page.awaitTrue("Object.keys(told).length === 5")
        Thread.sleep(SETTLE_MS)
        val told = page.ask("JSON.stringify(told)")
        assertFalse(told, "given" in told)
        assertTrue(told, "falsenull" in told)
    }

    @Test
    fun aPageMayCloseItself() {
        val page = device.page("closes", fakePageSetup(javascript = true))
        page.shows(PageCommand.Load(file("closes", "a.html", "<p>a")))
        page.ask("window.close(); 0")
        PageDevice.await("the page did not close") { page.closes == 1 }
    }

    @Test
    fun aPagesEndedProcessLeavesTheAppAndTheNextLoadShows() {
        val page = device.page("ends", fakePageSetup())
        val load = PageCommand.Load(file("ends", "a.html", "<p>a"))
        page.shows(load)
        device.onMain { checkNotNull(WebViewCompat.getWebViewRenderProcess(page.web())).terminate() }
        PageDevice.await("no end told") { PageReport.ProcessEnded in page.reports() }
        assertTrue(page.broken)
        page.shows(load)
        assertFalse(page.broken)
        assertEquals("\"a\"", page.ask("document.body.innerText.trim()"))
    }

    @Test
    fun aPdfFileShowsItsPages() {
        val pdf = PdfDocument()
        for (number in 1..2) {
            val sheet = pdf.startPage(PdfDocument.PageInfo.Builder(200, 300, number).create())
            sheet.canvas.drawText("page $number", 20f, 50f, Paint())
            pdf.finishPage(sheet)
        }
        val bytes = ByteArrayOutputStream().also(pdf::writeTo).toByteArray()
        pdf.close()
        val address = "ngterm-page://pdf/a.pdf"
        device.core.pages.files[address] = PageFile("application/pdf", bytes)
        val page = device.page("pdf", fakePageSetup(contentRules = noNetwork))
        page.shows(PageCommand.Load(address))
        page.awaitTrue("document.images.length === 2 && document.images[0].naturalWidth === 1600")
        assertEquals("\"Page 1 of 2\"", page.ask("document.images[0].alt"))
        assertEquals(
            address,
            page
                .reports()
                .filterIsInstance<PageReport.Shown>()
                .last()
                .address,
        )
        // a file that only says it is one ends in words, not in the app
        device.core.pages.files["ngterm-page://pdf/b.pdf"] = PageFile("application/pdf", ByteArray(100))
        page.perform(PageCommand.Load("ngterm-page://pdf/b.pdf"))
        val failed = PageReport.Failed("this device cannot read the PDF file")
        PageDevice.await("no failure: ${page.reports()}") { failed in page.reports() }
    }

    @Test
    fun aRefusedFileFailsWithTheMachinesWordsAndThePageThenLoads() {
        val page = device.page("gone", fakePageSetup())
        page.perform(PageCommand.Load("ngterm-page://gone/none.html"))
        PageDevice.await("no failure: ${page.reports()}") { PageReport.Failed("no such file") in page.reports() }
        assertTrue(page.broken)
        file("gone", "none.html", "<title>here</title>")
        page.shows(PageCommand.Load("ngterm-page://gone/none.html"))
        PageDevice.await("no title: ${page.reports()}") {
            page
                .reports()
                .filterIsInstance<PageReport.Shown>()
                .lastOrNull()
                ?.title == "here"
        }
        val shown = page.reports().filterIsInstance<PageReport.Shown>()
        assertTrue(shown.all { it.address == "ngterm-page://gone/none.html" })
    }

    private companion object {
        const val SETTLE_MS = 3_000L
    }
}
