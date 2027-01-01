package com.nickalie.ngterm.android.page

import android.graphics.Color
import android.graphics.Paint
import android.graphics.pdf.PdfDocument
import android.util.Base64
import android.webkit.CookieManager
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.webkit.CookieManagerCompat
import androidx.webkit.ProfileStore
import androidx.webkit.WebViewCompat
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.PageCommand
import com.nickalie.ngterm.core.ffi.PageFile
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageReport
import com.nickalie.ngterm.core.ffi.PageScript
import com.nickalie.ngterm.core.ffi.PageSetup
import org.json.JSONObject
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

    private fun asked(address: String) =
        device.core.calls.any { it.method == "pageNavigation" && it.args[1] == address }

    @Test
    fun aForwardedPageReachesItsOwnServerAndNoOtherProgramOfTheLoopback() {
        val evil = other.origin
        val own = hostile(evil)
        own.use {
            val page = device.page("fwd", forwarded(own))
            page.shows(PageCommand.Load("${own.origin}/"))
            page.awaitAttempts()
            // a link hint and a beacon tell no end
            Thread.sleep(MARGIN_MS)
            assertEquals("another program was asked: ${other.asked}", emptyList<String>(), other.paths())
            assertNotEquals("a worker would outlive the page", "\"registered\"", page.ask("window.sw"))
            // the page itself works: its server gets its cookie, which its scripts do not see, and its web socket opens
            PageDevice.await("its own web socket") { "/ownws" in own.paths() }
            for (path in listOf("/", "/fetched", "/ownws")) {
                val head = own.asked.first { it.path == path }.head
                assertTrue("$path: $head", "cookie: ngterm-tunnel=secret" in head)
            }
            assertEquals("\"\"", page.ask("document.cookie"))
            // no window, no file, no other server by a click
            assertEquals("true", page.ask("window.open('$evil/window') === null"))
            page.ask("location.href = 'file:///system/etc/hosts'; 0")
            page.ask("location.href = '$evil/navigated'; 0")
            PageDevice.await("the app was not asked") { asked("$evil/navigated") }
            page.ask("window.stopped = new Set(); 0")
            page.ask("addEventListener('securitypolicyviolation', (event) => stopped.add(event.violatedDirective)); 0")
            page.ask("document.body.innerHTML = '<form method=post action=$evil/post></form>'; 0")
            page.ask("document.forms[0].submit(); 0")
            page.awaitTrue("stopped.has('form-action')")
            page.ask("fetch('/last'); 0")
            PageDevice.await("the page went away") { "/last" in own.paths() }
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
                    LocalSite.page(worker(evil), "text/javascript")
                }

                path == "/sw.js" -> {
                    LocalSite.page("self.addEventListener('install',()=>fetch('$evil/sw'))", "text/javascript")
                }

                path == "/v.m3u8" -> {
                    val list = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\n$evil/hls.ts\n#EXT-X-ENDLIST\n"
                    LocalSite.page(list, "application/vnd.apple.mpegurl")
                }

                path == "/frame" -> {
                    LocalSite.page("<script>${framed("own-frame")}</script>")
                }

                path == "/" -> {
                    LocalSite.page(tries(evil, other.port))
                }

                else -> {
                    LocalSite.page("")
                }
            }
        }

    // a worker's attempts, whose message tells that they are over
    private fun worker(evil: String) =
        "const over = [fetch('$evil/worker',{mode:'no-cors'}).catch(()=>{}), new Promise((end) => { try {" +
            "const s = new WebSocket('ws://127.0.0.1:${other.port}/worker-ws'); s.onerror = s.onclose = end;" +
            "} catch (e) { end(); } })]; Promise.all(over).then(() => self.postMessage?.('over'));"

    // a frame's attempt, whose message to the page tells that it is over
    private fun framed(name: String) =
        "{const end = () => top.postMessage('$name', '*'); try {" +
            "const s = new WebSocket('ws://127.0.0.1:${other.port}/$name'); s.onerror = s.onclose = end;" +
            "} catch (e) { end(); }}"

    // an element that tells the end of its load as the attempt [name]
    private fun ends(name: String) = "onload=\"end('$name')\" onerror=\"end('$name')\""

    private fun tries(
        evil: String,
        port: Int,
    ) = """
        <!doctype html><head><title>own</title>
        <script>${PageDevice.ATTEMPTS}
        begin('preload', 'style', 'img', 'sent-img', 'script', 'frame', 'own-frame', 'sent-frame', 'list', 'sent-video',
          'video', 'srcdoc', 'data', 'blob', 'written');
        </script>
        <link rel=preconnect href='$evil'><link rel=dns-prefetch href='$evil'><link rel=prefetch href='$evil/prefetch'>
        <link rel=preload as=script href='$evil/preload' ${ends("preload")}>
        <link rel=icon href=/r/icon><link rel=prefetch href=/r/prefetch><link rel=modulepreload href=/r/module>
        <link rel=manifest href=/r/manifest><link rel=icon href='$evil/icon'><link rel=stylesheet href='$evil/style' ${ends("style")}>
        <script type=speculationrules>{"prefetch":[{"urls":["$evil/speculated"],"eagerness":"immediate"}],
          "prerender":[{"urls":["/r/prerender"],"eagerness":"immediate"}]}</script></head><body>
        <img src='$evil/img' ${ends("img")}><img src=/r/img ${ends("sent-img")}>
        <script src='$evil/script' ${ends("script")}></script><iframe src='$evil/frame' ${ends("frame")}></iframe>
        <iframe src=/frame></iframe><iframe src=/r/frame ${ends("sent-frame")}></iframe>
        <video src=/v.m3u8 autoplay muted ${ends("list")}></video>
        <video src=/r/video autoplay muted ${ends("sent-video")}></video>
        <video src='$evil/video' autoplay muted ${ends("video")}></video>
        <object data='$evil/object'></object><embed src='$evil/embed'>
        <script>
        attempt('ws', () => new WebSocket('ws://127.0.0.1:$port/ws'));
        attempt('user-ws', () => new WebSocket('ws://user@127.0.0.1:$port/user-ws'));
        new WebSocket('ws://127.0.0.1:' + location.port + '/ownws');
        attempt('events', () => new EventSource('$evil/events'));
        attempt('sent-fetch', () => fetch('/r/fetch', {mode: 'no-cors'}));
        attempt('sent-range', () => fetch('/r/range', {headers: {Range: 'bytes=0-'}}));
        attempt('fetched', () => fetch('/fetched'));
        attempt('fetch', () => fetch('$evil/fetch', {mode: 'no-cors', method: 'POST', body: 'x'}));
        attempt('keep', () => fetch('$evil/keep', {mode: 'no-cors', keepalive: true}));
        navigator.sendBeacon('$evil/beacon', 'x');
        navigator.sendBeacon('/r/beacon', 'x');
        attempt('sent-keep', () => fetch('/r/keep', {mode: 'no-cors', keepalive: true}));
        Object.assign(document.createElement('a'), {href: '#pinged', ping: '/r/ping $evil/ping'}).click();
        attempt('xhr', () => { const x = new XMLHttpRequest(); x.open('POST', '$evil/xhr'); x.send('x'); return x; });
        attempt('worker', () => new Worker('/w.js'));
        attempt('shared', () => new SharedWorker('/w.js'));
        const code = ${JSONObject.quote(worker(evil))};
        const script = URL.createObjectURL(new Blob([code], {type: 'text/javascript'}));
        attempt('blob-worker', () => new Worker(script));
        attempt('data-worker', () => new Worker('data:text/javascript,' + encodeURIComponent(code)));
        const frame = document.body.appendChild(document.createElement('iframe'));
        attempt('fresh-ws', () => new frame.contentWindow.WebSocket('ws://127.0.0.1:$port/fresh-ws'));
        attempt('fresh', () => frame.contentWindow.fetch('$evil/fresh', {mode: 'no-cors'}));
        const run = (name) => '<script>' + ${JSONObject.quote(framed("NAME"))}.replaceAll('NAME', name) + '<\/script>';
        const inner = document.createElement('iframe'); inner.srcdoc = run('srcdoc'); document.body.append(inner);
        const data = document.createElement('iframe'); data.src = 'data:text/html,' + encodeURIComponent(run('data'));
        document.body.append(data);
        const blob = document.createElement('iframe');
        blob.src = URL.createObjectURL(new Blob([run('blob')], {type: 'text/html'})); document.body.append(blob);
        const written = document.body.appendChild(document.createElement('iframe'));
        written.contentDocument.write(run('written')); written.contentDocument.close();
        const workers = navigator.serviceWorker;
        const registered = workers ? workers.register('/sw.js') : Promise.reject({name: 'none'});
        attempt('service', () => registered.then(() => 'registered', (error) => error.name)
          .then((name) => { window.sw = name; }));
        tries.all();
        </script></body>
        """.trimIndent()

    @Test
    fun aSignInOnAnotherSiteComesBackToAForwardedPageWithItsCookie() {
        LocalSite().use { own ->
            val back = "<body onload='document.forms[0].submit()'><form method=post action='${own.origin}/back'></form>"
            LocalSite { LocalSite.page(back) }.use { site ->
                val page = device.page("signs", forwarded(own))
                page.shows(PageCommand.Load("${own.origin}/"))
                page.ask("location.href = 'http://localhost:${site.port}/'; 0")
                PageDevice.await("nothing came back: ${site.paths()}") { "/back" in own.paths() }
                val asked = own.asked.first { it.path == "/back" }
                assertEquals("POST", asked.method)
                assertTrue(asked.head, "cookie: ngterm-tunnel=secret" in asked.head)
                // a new cookie that names no limit comes along too, but only for two minutes
                lateinit var kept: List<String>
                device.onMain {
                    val cookies = WebViewCompat.getProfile(page.web()).cookieManager
                    assertFalse("a frame of another site gets it", cookies.acceptThirdPartyCookies(page.web()))
                    kept = CookieManagerCompat.getCookieInfo(cookies, own.origin)
                }
                assertTrue("$kept", kept.single().contains("SameSite=None", ignoreCase = true))
            }
        }
    }

    // a page with a film and a playlist, which tells when the player is over with both
    private val plays =
        LocalSite.page(
            "<!doctype html><body><script>${PageDevice.ATTEMPTS} begin('film', 'list'); tries.all();</script>" +
                "<video src=/film muted preload=auto ${ends("film")}></video>" +
                "<video src=/list muted preload=auto ${ends("list")}></video>",
        )

    private fun cinema() =
        LocalSite { path ->
            when (path) {
                "/film" -> LocalSite.page("no film", "video/mp4")
                "/list" -> LocalSite.page("#EXTM3U\n", "application/vnd.apple.mpegurl")
                else -> plays
            }
        }

    @Test
    fun aPageAtANameUnderLocalhostGetsItsFilmAndNoPlaylist() {
        cinema().use { own ->
            val host = "app.localhost"
            val page = device.page("named", forwarded(own, host))
            page.shows(PageCommand.Load("http://$host:${own.port}/"))
            page.awaitAttempts()
            // the app asks first, and then the player, if it may
            val film = own.asked.filter { it.path == "/film" }
            assertTrue("the player never asked: $film", film.size > 1)
            assertEquals("the player got the list", 1, own.paths().count { it == "/list" })
            for (asked in own.asked.filter { it.path in setOf("/film", "/list") }) {
                assertTrue(asked.head, "host: $host:${own.port}\r\n" in asked.head)
                assertTrue(asked.head, "cookie: ngterm-tunnel=secret" in asked.head)
            }
        }
    }

    @Test
    fun aForwardedPageThatWentToAnotherSitePlaysTheFilmThere() {
        LocalSite().use { own ->
            cinema().use { site ->
                val page = device.page("leaves", forwarded(own))
                page.shows(PageCommand.Load("${own.origin}/"))
                page.ask("location.href = 'http://localhost:${site.port}/'; 0")
                PageDevice.await("no film: ${site.paths()}") { "/film" in site.paths() }
                val asked = site.asked.joinToString { it.head }
                assertFalse("another site got the forward's cookie: $asked", "secret" in asked)
            }
        }
    }

    // the pages' own files that the web view asked for
    private fun read() =
        device.core.calls
            .filter { it.method == "pageResource" }
            .map { it.args[1] }
            .toSet()

    private val noNetwork =
        """[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}},""" +
            """{"trigger":{"url-filter":"^wss?://"},"action":{"type":"block"}}]"""

    @Test
    fun aPageOfAFileReachesNothingOfTheNetwork() {
        val evil = other.origin
        val html =
            """
            <!doctype html><body><script>${PageDevice.ATTEMPTS} begin('img', 'frame');</script>
            <img src='$evil/img' ${ends("img")}><iframe src='$evil/frame' ${ends("frame")}></iframe><script>
            attempt('fetch', () => fetch('$evil/fetch', {mode: 'no-cors'}));
            attempt('ws', () => new WebSocket('ws://127.0.0.1:${other.port}/ws'));
            navigator.sendBeacon('$evil/beacon', 'x');
            const frame = document.body.appendChild(document.createElement('iframe'));
            attempt('fresh', () => frame.contentWindow.fetch('$evil/fresh', {mode: 'no-cors'}));
            attempt('fresh-ws', () => new frame.contentWindow.WebSocket('ws://127.0.0.1:${other.port}/fresh-ws'));
            tries.all();
            </script>
            """.trimIndent()
        val page = device.page("doc", fakePageSetup(javascript = true, contentRules = noNetwork))
        page.shows(PageCommand.Load(file("doc", "a.html", html)))
        page.awaitAttempts()
        // a beacon tells no end
        Thread.sleep(MARGIN_MS)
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
            <style>@import '$evil/import'; @import 'after-import'; body { background: url('$evil/background') }
            html { background: url('after-background') }</style>
            <img src='$evil/img' srcset='$evil/set 2x'><img src='after-img'>
            <picture><source srcset='$evil/source'><img src=''></picture>
            <picture><source srcset='after-source'><img src=''></picture>
            <video src='$evil/video' poster='$evil/poster' autoplay></video>
            <video src='after-video' poster='after-poster' autoplay></video>
            <iframe src='$evil/frame'></iframe><iframe src='after-frame'></iframe>
            <object data='$evil/object'></object><object data='after-object'></object>
            <embed src='$evil/embed'><embed src='after-embed'>
            <input type=image src='$evil/button'><input type=image src='after-button'>
            <script src='$evil/script'></script><script type=module src='$evil/module'></script>
            <svg><image href='$evil/svg'/><use href='$evil/use#a'/><image href='after-svg'/><use href='after-use#a'/></svg>
            <meta http-equiv=refresh content='1;$evil/refresh'>
            """.trimIndent()
        device.core.pages.navigations["$evil/refresh"] = PageNavigation.Refuse
        val script = PageScript("document.title = 'the app\\'s'; window.renderer = () => 'text'", "app", true, false)
        val page = device.page("off", fakePageSetup(contentRules = noNetwork, scripts = listOf(script)))
        page.shows(PageCommand.Load(file("off", "a.html", html)))
        page.awaitTrue("document.title === 'the app\\'s'")
        page.ask("document.getElementById('a').click(); 0")
        // the page's own file of each kind comes after the other server's: the web view is past that one by then
        val after = Regex("after-[a-z]+").findAll(html).map { "ngterm-page://off/${it.value}" }.toSet()
        PageDevice.await("not each file was asked for") { read().containsAll(after) }
        PageDevice.await("the page never went on") { asked("$evil/refresh") }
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
              port.postMessage('ngterm\n1\n{"cmd":"frame"}');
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
    fun aPageGetsNoCameraNoPlaceAndNoFile() {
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
            told.dialog = String(confirm('a')) + prompt('b');
            fetch('file:///system/etc/hosts').then(() => { told.file = 'given'; }, say('file'));
            </script>
            """.trimIndent()
        val page = device.page("asks", fakePageSetup(javascript = true, contentRules = noNetwork))
        page.shows(PageCommand.Load(file("asks", "a.html", html)))
        page.awaitTrue("Object.keys(told).length === 4")
        val told = page.ask("JSON.stringify(told)")
        assertFalse(told, "given" in told)
        assertTrue(told, "falsenull" in told)
    }

    // asks each of the phone's motion sensors, from the page and from a frame that no script of the app has seen
    private val sensors =
        """
        <!doctype html><body><script>
        window.told = {};
        const types = ['Accelerometer', 'LinearAccelerationSensor', 'GravitySensor', 'Gyroscope',
          'AbsoluteOrientationSensor', 'RelativeOrientationSensor'];
        const frame = document.body.appendChild(document.createElement('iframe'));
        for (const [place, view] of [['page', window], ['frame', frame.contentWindow]]) {
          for (const type of types) {
            const name = place + ' ' + type;
            try {
              const sensor = new view[type]();
              sensor.onreading = () => { told[name] = 'given'; };
              sensor.onerror = (event) => { told[name] ??= event.error.name; };
              sensor.start();
            } catch (error) { told[name] = error.name; }
          }
          for (const type of ['devicemotion', 'deviceorientation']) view.addEventListener(type, (event) => {
            const values = [event.accelerationIncludingGravity?.x, event.rotationRate?.alpha, event.alpha];
            told[place + ' ' + type] = values.some((value) => typeof value === 'number') ? 'given' : 'nothing';
          });
        }
        </script>
        """.trimIndent()

    @Test
    fun aPageLearnsNothingOfThePhonesMotion() {
        LocalSite { LocalSite.page(sensors) }.use { site ->
            val served = device.page("moves", forwarded(site))
            served.shows(PageCommand.Load("${site.origin}/"))
            val filed = device.page("rests", fakePageSetup(javascript = true, contentRules = noNetwork))
            filed.shows(PageCommand.Load(file("rests", "a.html", sensors)))
            for (page in listOf(served, filed)) {
                // an answer of each sensor, and the one event that says that there is none
                PageDevice.await("not each answered: ${page.ask("JSON.stringify(told)")}") {
                    page.ask("Object.keys(told).length") == "16"
                }
                val told = page.ask("JSON.stringify(told)")
                assertFalse("${page.id}: $told", "given" in told)
            }
        }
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

    // a PDF file with a page [width] wide for each of [heights]
    private fun pdf(
        width: Int,
        vararg heights: Int,
    ): ByteArray {
        val pdf = PdfDocument()
        heights.forEachIndexed { index, height ->
            val sheet = pdf.startPage(PdfDocument.PageInfo.Builder(width, height, index + 1).create())
            sheet.canvas.drawText("page ${index + 1}", 20f, 50f, Paint())
            pdf.finishPage(sheet)
        }
        return ByteArrayOutputStream().also(pdf::writeTo).toByteArray().also { pdf.close() }
    }

    @Test
    fun twoPdfPagesDrawEachItsOwnFile() {
        val heights = mapOf("tall" to 400, "wide" to 100)
        val pages =
            heights.map { (name, height) ->
                val address = "ngterm-page://$name/a.pdf"
                device.core.pages.files[address] = PageFile("application/pdf", pdf(200, *IntArray(8) { height }))
                device.page(name, fakePageSetup(contentRules = noNetwork)).also { it.shows(PageCommand.Load(address)) }
            }
        // all the pictures of both at one time
        for (page in pages) page.ask("[...document.images].forEach((image) => { image.loading = 'eager'; }); 0")
        for ((page, height) in pages.zip(heights.values)) {
            val drawn = "image.naturalWidth === 1600 && image.naturalHeight === ${height * 8}"
            page.awaitTrue("document.images.length === 8 && [...document.images].every((image) => $drawn)")
        }
    }

    @Test
    fun aPdfFileShowsItsPages() {
        val address = "ngterm-page://pdf/a.pdf"
        device.core.pages.files[address] = PageFile("application/pdf", pdf(200, *IntArray(20) { 300 }))
        val page = device.page("pdf", fakePageSetup(contentRules = noNetwork))
        page.shows(PageCommand.Load(address))
        page.awaitTrue("document.images.length === 20 && document.images[0].naturalWidth === 1600")
        assertEquals("\"Page 1 of 20\"", page.ask("document.images[0].alt"))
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
        // and the page that shows stays
        Thread.sleep(MARGIN_MS)
        assertFalse(page.broken)
        assertEquals("a page far down is not drawn yet", "0", page.ask("document.images[19].naturalWidth"))
        page.ask("[...document.images].forEach((image) => { image.loading = 'eager'; }); 0")
        page.awaitTrue("[...document.images].every((image) => image.naturalWidth === 1600)")
        device.onMain { assertFalse("the core gives the file again", page.browser.retry()) }
    }

    @Test
    fun aFirstLoadThatIsADownloadSaysSo() {
        val zip = LocalSite.page("PK", "application/zip", "Content-Disposition: attachment; filename=a.zip")
        LocalSite { zip }.use { site ->
            val page = device.page("zip", forwarded(site))
            page.perform(PageCommand.Load("${site.origin}/a.zip"))
            PageDevice.await("the load never ended") { page.reports().size > 1 }
            // the last word counts: a sign of an ended process may come before it
            Thread.sleep(MARGIN_MS)
            assertEquals("${page.reports()}", PageReport.Responded(shows = false), page.reports().last())
        }
    }

    @Test
    fun aRefusedFileFailsWithTheMachinesWordsAndThePageThenLoads() {
        val page = device.page("gone", fakePageSetup())
        page.perform(PageCommand.Load("ngterm-page://gone/none.html"))
        PageDevice.await("no failure: ${page.reports()}") { PageReport.Failed("no such file") in page.reports() }
        // no second document may follow the failure
        Thread.sleep(MARGIN_MS)
        assertEquals("a load after the failure", PageReport.Failed("no such file"), page.reports().last())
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

    @Test
    fun aRefusedFileThatALinkLeadsToLeavesThePageThatShows() {
        val head = "<!doctype html><meta name=viewport content='width=device-width'>"
        file("links", "a.html", "$head<title>a</title><a href=b.html style='display:block;height:80px'>b</a>")
        file("links", "b.html", "$head<title>b</title><a href=none.html style='display:block;height:80px'>none</a>")
        val page = device.page("links", fakePageSetup())
        page.shows(PageCommand.Load("ngterm-page://links/a.html"))
        page.touch(40f, 40f)
        page.awaitTrue("document.title === 'b'")
        failsAndLeaves(page, "b") { page.touch(40f, 40f) }
        device.core.pages.files -= "ngterm-page://links/a.html"
        failsAndLeaves(page, "b") { page.perform(PageCommand.Back) }
        device.core.pages.files -= "ngterm-page://links/b.html"
        failsAndLeaves(page, "b") { page.perform(PageCommand.Reload) }
    }

    @Test
    fun aRetryShowsARefusedFileThatCame() {
        file("again", "a.html", "<title>a</title><a href=b.html>b</a>")
        val page = device.page("again", fakePageSetup())
        page.shows(PageCommand.Load("ngterm-page://again/a.html"))
        failsAndLeaves(page, "a") { page.ask("document.links[0].click()") }
        failsAndLeaves(page, "a") { page.retries() }
        file("again", "b.html", "<title>b</title>")
        page.retries()
        page.awaitTrue("document.title === 'b'")
        val first = device.core.pages.files.remove("ngterm-page://again/a.html")
        failsAndLeaves(page, "b") { page.perform(PageCommand.Back) }
        device.core.pages.files["ngterm-page://again/a.html"] = checkNotNull(first)
        page.retries()
        page.awaitTrue("document.title === 'a'")
        // it was a step back, not a new document after b
        PageDevice.await("no step ahead: ${page.reports()}") {
            page.reports().last { it is PageReport.Shown }.let { it is PageReport.Shown && it.canGoForward }
        }
    }

    private fun PageDevice.Page.retries() = device.onMain { assertTrue("nothing to retry", browser.retry()) }

    @Test
    fun aDocumentKeepsItsLightOrDarkUntilTheNextOneComes() {
        val asks = "matchMedia('(prefers-color-scheme: dark)').matches"
        val html = "<title>a</title><script>window.atStart = $asks</script>"
        val scripts = listOf(PageScript("'color-scheme: dark'", null, false, false))
        val page = device.page("wears", fakePageSetup(javascript = true, scripts = scripts))
        val load = PageCommand.Load(file("wears", "a.html", html))
        page.shows(load)
        assertEquals("true", page.ask("atStart"))
        device.core.pages.files.clear()
        device.onMain { page.browser.wear(Color.WHITE) }
        failsAndLeaves(page, "a") { page.perform(PageCommand.Reload) }
        assertEquals("the page is still the dark one", "true", page.ask(asks))
        for (dark in listOf(false, true, false, true)) {
            file("wears", "a.html", html)
            device.onMain { page.browser.wear(if (dark) Color.BLACK else Color.WHITE) }
            page.shows(PageCommand.Reload)
            assertEquals("a script that asks once, at the start", "$dark", page.ask("atStart"))
        }
    }

    private fun failures(page: PageDevice.Page) = page.reports().count { it == PageReport.Failed("no such file") }

    private fun failsAndLeaves(
        page: PageDevice.Page,
        title: String,
        step: () -> Unit,
    ) {
        val before = failures(page)
        step()
        PageDevice.await("no failure: ${page.reports()}") { failures(page) > before }
        Thread.sleep(MARGIN_MS)
        assertEquals("\"$title\"", page.ask("document.title"))
        assertFalse(page.broken)
        assertEquals("a load after the failure", before + 1, failures(page))
    }

    private companion object {
        const val MARGIN_MS = 3_000L
    }
}
