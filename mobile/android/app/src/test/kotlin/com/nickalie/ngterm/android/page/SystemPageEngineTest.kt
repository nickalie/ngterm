package com.nickalie.ngterm.android.page

import android.app.Application
import android.content.pm.PackageInfo
import android.net.Uri
import android.os.Looper
import android.webkit.CookieManager
import android.webkit.ServiceWorkerClient
import android.webkit.ServiceWorkerController
import android.webkit.ServiceWorkerWebSettings
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewRenderProcessClient
import androidx.test.core.app.ApplicationProvider
import androidx.webkit.internal.WebViewGlueCommunicator
import androidx.webkit.internal.WebViewProviderFactory
import com.nickalie.ngterm.core.ffi.PageCookie
import org.chromium.support_lib_boundary.ProfileStoreBoundaryInterface
import org.chromium.support_lib_boundary.StaticsBoundaryInterface
import org.chromium.support_lib_boundary.WebMessageListenerBoundaryInterface
import org.chromium.support_lib_boundary.WebViewProviderBoundaryInterface
import org.chromium.support_lib_boundary.WebkitToCompatConverterBoundaryInterface
import org.chromium.support_lib_boundary.util.BoundaryInterfaceReflectionUtil
import org.chromium.support_lib_boundary.util.Features
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowWebView
import java.lang.reflect.InvocationHandler
import java.lang.reflect.Proxy
import java.util.concurrent.Callable
import java.util.concurrent.Executor

/** What [SystemPageEngine] and [SystemProfiles] ask of the web view, through AndroidX's library as it is. */
@RunWith(RobolectricTestRunner::class)
@Config(shadows = [SystemPageEngineTest.Glue::class], instrumentedPackages = ["androidx.webkit.internal"])
class SystemPageEngineTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val web = WebView(app)

    @Before
    fun clean() = said.clear()

    @Test
    fun aDeviceShowsPagesOnlyWithAWebViewThatKeepsTheirLimits() {
        ShadowWebView.setCurrentWebViewPackage(null)
        assertFalse(SystemPageEngine.supported(app))
        ShadowWebView.setCurrentWebViewPackage(PackageInfo().apply { packageName = "web.view" })
        assertTrue(SystemPageEngine.supported(app))
    }

    @Test
    fun aWebViewGetsTheStoreOfItsPageAndNoWorkerOrDeviceCheck() {
        SystemPageEngine.open(web, "page-1")
        assertEquals(listOf("getOrCreateProfile page-1", "setProfile page-1", "integrity 0"), said)
        val answer = checkNotNull(workers.client).shouldInterceptRequest(FakeRequest("https://a.invalid/"))
        assertEquals(403, checkNotNull(answer).statusCode)
    }

    @Test
    fun aCookieIsForItsAddressAndHiddenFromScripts() {
        var placed = false
        val cookie = PageCookie("127.0.0.1", "ngterm", "s")
        SystemPageEngine.setCookie("page-1", "http://127.0.0.1:80", cookie) { placed = true }
        shadowOf(Looper.getMainLooper()).idle()
        assertTrue(placed)
        val cookies = SystemPageEngine.cookies("page-1")
        // a device takes the loopback for secure, and this stand-in does not
        assertTrue(checkNotNull(cookies("https://127.0.0.1:80")).startsWith("ngterm=s"))
        assertEquals(null, cookies("https://127.0.0.2:80"))
    }

    @Test
    fun aMessageKeepsItsOriginAndItsFrame() {
        val posts = mutableListOf<PagePost>()
        SystemPageEngine.listen(web, "port", "https://a.invalid") { posts += it }
        assertEquals(listOf("listen port https://a.invalid"), said)
        post("hello", "https://a.invalid", true)
        post("frame", "https://b.invalid", false)
        assertEquals(listOf("hello", "frame"), posts.map { it.text })
        assertEquals(listOf("https://a.invalid", "https://b.invalid"), posts.map { it.origin })
        assertEquals(listOf(true, false), posts.map { it.mainFrame })
        posts.first().reply("back")
        assertEquals("reply back", said.last())
    }

    @Test
    fun aScriptRunsAtItsOriginsUntilItIsRemoved() {
        val remove = SystemPageEngine.addScript(web, StartScript("let a", setOf("https://a.invalid")))
        remove()
        assertEquals(listOf("script let a https://a.invalid", "removed"), said)
    }

    /** A web view that keeps who hears of its process. */
    @Implements(WebView::class)
    class WatchedWebView : ShadowWebView() {
        @Implementation
        fun setWebViewRenderProcessClient(
            executor: Executor,
            client: WebViewRenderProcessClient,
        ) {
            told = executor to client
        }

        companion object {
            var told: Pair<Executor, WebViewRenderProcessClient>? = null
        }
    }

    @Test
    @Config(shadows = [WatchedWebView::class])
    fun aProcessThatGivesNoAnswerIsToldAfterTheWebViewsOwnCall() {
        var silent = 0
        SystemPageEngine.watch(web) { silent += 1 }
        val (executor, client) = checkNotNull(WatchedWebView.told)
        executor.execute { client.onRenderProcessUnresponsive(web, null) }
        assertEquals(0, silent)
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(1, silent)
        client.onRenderProcessResponsive(web, null)
        assertEquals(1, silent)
    }

    @Test
    fun aWipeRemovesTheDataOfThatStoreAndASweepTheStoreItself() {
        var ended = false
        SystemPageEngine.wipe("page-1") { ended = true }
        assertTrue(ended)
        assertEquals(listOf("getOrCreateProfile page-1", "deleteBrowsingData"), said)
        val profiles = SystemProfiles(app)
        ShadowWebView.setCurrentWebViewPackage(PackageInfo().apply { packageName = "web.view" })
        assertEquals(listOf("Default", "page-1"), profiles.names())
        profiles.delete("page-1")
        assertEquals("deleteProfile page-1", said.last())
        // the library throws when the device has no web view
        ShadowWebView.setCurrentWebViewPackage(null)
        assertEquals(null, profiles.names())
    }

    private fun post(
        text: String,
        origin: String,
        mainFrame: Boolean,
    ) {
        val message =
            side { name, _ ->
                when (name) {
                    "getData" -> text
                    "getPorts" -> emptyArray<InvocationHandler>()
                    "getSupportedFeatures" -> emptyArray<String>()
                    else -> null
                }
            }
        val reply =
            side { name, args ->
                when (name) {
                    "getOrCreatePeer" -> (args[0] as Callable<*>).call()
                    "getSupportedFeatures" -> emptyArray<String>()
                    else -> said.add("reply ${args[0]}").let { null }
                }
            }
        val to =
            BoundaryInterfaceReflectionUtil.castToSuppLibClass(
                WebMessageListenerBoundaryInterface::class.java,
                listener,
            )
        checkNotNull(to).onPostMessage(web, message, Uri.parse(origin), mainFrame, reply)
    }

    /** The one place where AndroidX's library asks the installed web view for anything. */
    @Implements(WebViewGlueCommunicator::class)
    object Glue {
        @JvmStatic
        @Implementation
        fun getFactory(): WebViewProviderFactory = factory
    }

    @Suppress("DEPRECATION") // only the system makes one
    private class Workers : ServiceWorkerController() {
        var client: ServiceWorkerClient? = null

        override fun getServiceWorkerWebSettings(): ServiceWorkerWebSettings = throw UnsupportedOperationException()

        override fun setServiceWorkerClient(client: ServiceWorkerClient?) {
            this.client = client
        }
    }

    private companion object {
        // what reached the web view
        val said = mutableListOf<String>()
        val workers = Workers()
        var listener: InvocationHandler? = null

        fun side(answer: (String, Array<Any?>) -> Any?) =
            InvocationHandler { _, method, args -> answer(method.name, args ?: emptyArray()) }

        inline fun <reified T> made(noinline answer: (String, Array<Any?>) -> Any?): T =
            Proxy.newProxyInstance(T::class.java.classLoader, arrayOf(T::class.java), side(answer)) as T

        val storage =
            side { name, args ->
                said += name
                args.filterIsInstance<Runnable>().forEach(Runnable::run)
                null
            }

        val profile =
            side { name, _ ->
                when (name) {
                    "getName" -> "page-1"
                    "getCookieManager" -> CookieManager.getInstance()
                    "getWebStorage" -> WebStorage.getInstance()
                    "getServiceWorkerController" -> workers
                    else -> error(name)
                }
            }

        val view =
            { name: String, args: Array<Any?> ->
                when (name) {
                    "setProfile" -> {
                        said.add("setProfile ${args[0]}").let { null }
                    }

                    "addWebMessageListener" -> {
                        listener = args[2] as InvocationHandler
                        said.add("listen ${args[0]} ${(args[1] as Array<*>).joinToString()}").let { null }
                    }

                    "addDocumentStartJavaScript" -> {
                        said += "script ${args[0]} ${(args[1] as Array<*>).joinToString()}"
                        side { _, _ -> said.add("removed").let { null } }
                    }

                    else -> {
                        error(name)
                    }
                }
            }

        val factory =
            made<WebViewProviderFactory> { name, _ ->
                when (name) {
                    "getWebViewFeatures" -> {
                        arrayOf(
                            Features.MULTI_PROCESS_QUERY,
                            Features.MULTI_PROFILE,
                            Features.DOCUMENT_START_SCRIPT,
                            Features.WEB_MESSAGE_LISTENER,
                            Features.WEB_STORAGE_DELETE_BROWSING_DATA,
                            Features.WEBVIEW_MEDIA_INTEGRITY_API_STATUS,
                        )
                    }

                    "getStatics" -> {
                        made<StaticsBoundaryInterface> { call, _ -> call == "isMultiProcessEnabled" }
                    }

                    "createWebView" -> {
                        made<WebViewProviderBoundaryInterface>(view)
                    }

                    "getProfileStore" -> {
                        made<ProfileStoreBoundaryInterface> { call, args ->
                            when (call) {
                                "getAllProfileNames" -> {
                                    listOf("Default", "page-1")
                                }

                                "getOrCreateProfile" -> {
                                    said += "$call ${args[0]}"
                                    profile
                                }

                                else -> {
                                    said.add("$call ${args[0]}")
                                }
                            }
                        }
                    }

                    "getWebkitToCompatConverter" -> {
                        made<WebkitToCompatConverterBoundaryInterface> { call, _ ->
                            if (call == "convertWebStorage") {
                                storage
                            } else {
                                side { _, args -> said.add("integrity ${args[0]}").let { null } }
                            }
                        }
                    }

                    else -> {
                        error(name)
                    }
                }
            }
    }
}
