package com.nickalie.ngterm.android.page

import android.annotation.SuppressLint
import android.content.Context
import android.webkit.CookieManager
import android.webkit.ServiceWorkerClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import androidx.core.content.ContextCompat
import androidx.webkit.ProfileStore
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebSettingsCompat
import androidx.webkit.WebStorageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import androidx.webkit.WebViewMediaIntegrityApiStatusConfig
import androidx.webkit.WebViewRenderProcess
import androidx.webkit.WebViewRenderProcessClient
import com.nickalie.ngterm.core.ffi.PageCookie
import java.io.ByteArrayInputStream

/** What a page needs of the system's web view beyond [WebView] itself. Use it on the main thread. */
internal interface PageEngine {
    /** Whether this device's web view can keep a page inside its limits. */
    fun supported(context: Context): Boolean

    /** Gives [web], just made, the browser store [store], which belongs to one page. */
    fun open(
        web: WebView,
        store: String,
    )

    /** Puts [cookie] into [store] for [address], then runs [done]. */
    fun setCookie(
        store: String,
        address: String,
        cookie: PageCookie,
        done: () -> Unit,
    )

    /** Reads the cookies that [store] holds for an address, as a request sends them, on any thread. */
    fun cookies(store: String): (String) -> String?

    /** Gives [take] what the scripts of [origin] in [web] post to the object [name]. */
    fun listen(
        web: WebView,
        name: String,
        origin: String,
        take: (PagePost) -> Unit,
    )

    /** Runs [script] at the start of each document of [web] from now on, until the returned call. */
    fun addScript(
        web: WebView,
        script: StartScript,
    ): () -> Unit

    /** Runs [silent] on the main thread each time that the process of [web] gives no answer in its time. */
    fun watch(
        web: WebView,
        silent: () -> Unit,
    )

    /** Removes all that a page left in [store], then runs [done]. */
    fun wipe(
        store: String,
        done: () -> Unit = {},
    )
}

/** [PageEngine] over AndroidX's web view library. */
@SuppressLint("RequiresFeature") // a page asks [supported] before anything else here
internal object SystemPageEngine : PageEngine {
    private val needed =
        listOf(
            WebViewFeature.MULTI_PROFILE,
            WebViewFeature.DOCUMENT_START_SCRIPT,
            WebViewFeature.WEB_MESSAGE_LISTENER,
            WebViewFeature.DELETE_BROWSING_DATA,
        )

    override fun supported(context: Context): Boolean =
        WebViewCompat.getCurrentWebViewPackage(context) != null && needed.all(WebViewFeature::isFeatureSupported)

    override fun open(
        web: WebView,
        store: String,
    ) {
        val profile = ProfileStore.getInstance().getOrCreateProfile(store)
        profile.serviceWorkerController.setServiceWorkerClient(NoServiceWorkers)
        WebViewCompat.setProfile(web, store)
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEBVIEW_MEDIA_INTEGRITY_API_STATUS)) {
            // a page learns nothing of the app and the device that the system would vouch for
            WebSettingsCompat.setWebViewMediaIntegrityApiStatus(
                web.settings,
                WebViewMediaIntegrityApiStatusConfig
                    .Builder(WebViewMediaIntegrityApiStatusConfig.WEBVIEW_MEDIA_INTEGRITY_API_DISABLED)
                    .build(),
            )
        }
    }

    override fun setCookie(
        store: String,
        address: String,
        cookie: PageCookie,
        done: () -> Unit,
    ) {
        // Chromium sends a cookie that names no `SameSite` with no POST from another site, as a sign-in can end; one
        // that is `None` must be `Secure`. The loopback of a forward gets it all the same, but the web view takes it
        // for an `https` address alone
        val attributes = "Path=/; HttpOnly; Secure; SameSite=None"
        val secure = address.replaceFirst("http:", "https:")
        manager(store).setCookie(secure, "${cookie.name}=${cookie.value}; $attributes") { done() }
    }

    // only the main thread may look for the profile
    override fun cookies(store: String): (String) -> String? = manager(store)::getCookie

    override fun listen(
        web: WebView,
        name: String,
        origin: String,
        take: (PagePost) -> Unit,
    ) = WebViewCompat.addWebMessageListener(web, name, setOf(origin)) { _, message, from, isMainFrame, reply ->
        if (message.type == WebMessageCompat.TYPE_STRING) {
            take(PagePost(message.data.orEmpty(), from.toString(), isMainFrame, reply::postMessage))
        }
    }

    override fun addScript(
        web: WebView,
        script: StartScript,
    ): () -> Unit = WebViewCompat.addDocumentStartJavaScript(web, script.source, script.origins)::remove

    override fun watch(
        web: WebView,
        silent: () -> Unit,
    ) {
        if (!WebViewFeature.isFeatureSupported(WebViewFeature.WEB_VIEW_RENDERER_CLIENT_BASIC_USAGE)) return
        val client =
            object : WebViewRenderProcessClient() {
                override fun onRenderProcessUnresponsive(
                    view: WebView,
                    renderer: WebViewRenderProcess?,
                ) = silent()

                override fun onRenderProcessResponsive(
                    view: WebView,
                    renderer: WebViewRenderProcess?,
                ) = Unit
            }
        // after the web view's own call, which must not end with the web view gone
        WebViewCompat.setWebViewRenderProcessClient(web, ContextCompat.getMainExecutor(web.context), client)
    }

    override fun wipe(
        store: String,
        done: () -> Unit,
    ) = WebStorageCompat.deleteBrowsingData(ProfileStore.getInstance().getOrCreateProfile(store).webStorage, done)

    private fun manager(store: String): CookieManager =
        ProfileStore.getInstance().getOrCreateProfile(store).cookieManager

    // a service worker would outlive the page, and nothing asks the app about its web sockets
    private object NoServiceWorkers : ServiceWorkerClient() {
        override fun shouldInterceptRequest(request: WebResourceRequest): WebResourceResponse =
            WebResourceResponse("text/plain", null, FORBIDDEN, "Refused", null, ByteArrayInputStream(byteArrayOf()))
    }

    private const val FORBIDDEN = 403
}
