package com.nickalie.ngterm.android.page

import android.graphics.Bitmap
import android.net.http.SslError
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import com.nickalie.ngterm.core.ffi.PageNavigation
import com.nickalie.ngterm.core.ffi.PageTarget

/**
 * Asks [access] about each navigation and each request of a page before it goes out, and tells [loads] how the main
 * frame's go. [onShown] runs after each change of what the page shows, and [onGone] when the web view's process has
 * ended, which would else end the app.
 */
internal class PageClient(
    private val access: PageAccess,
    private val loads: PageLoads,
    private val words: PageWords,
    private val offer: (String) -> Unit,
    private val onShown: () -> Unit,
    private val onGone: () -> Unit,
) : WebViewClient() {
    override fun shouldOverrideUrlLoading(
        view: WebView,
        request: WebResourceRequest,
    ): Boolean {
        val address = request.url.toString()
        val main = request.isForMainFrame
        val target = if (main) PageTarget.MAIN_FRAME else PageTarget.SUBFRAME
        // where a server sends a load on to is no click of the user's
        val answer = access.decide(address, target, clicked = request.hasGesture() && !request.isRedirect)
        if (answer is PageNavigation.Offer) offer(answer.address)
        val goes = answer == PageNavigation.Allow
        when {
            !main -> Unit
            goes && request.isRedirect -> loads.redirected(address)
            goes -> loads.begin(address)
            request.isRedirect -> loads.stopped()
        }
        return !goes
    }

    override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
    ): WebResourceResponse? {
        val answer = access.answer(request)
        if (request.isForMainFrame && answer?.mimeType == DOCUMENT) loads.comes()
        return answer
    }

    override fun onPageStarted(
        view: WebView,
        url: String,
        favicon: Bitmap?,
    ) {
        loads.arrived(url)
    }

    override fun doUpdateVisitedHistory(
        view: WebView,
        url: String,
        isReload: Boolean,
    ) {
        loads.visited()
        onShown()
    }

    override fun onPageFinished(
        view: WebView,
        url: String,
    ) {
        if (loads.endedBefore(url)) return
        access.refusal(url)?.let { loads.refused(url, it) }
        onShown()
        loads.finished(url)
    }

    override fun onReceivedError(
        view: WebView,
        request: WebResourceRequest,
        error: WebResourceError,
    ) {
        if (!request.isForMainFrame) return
        loads.failed(words.failure(error.errorCode))
    }

    override fun onReceivedSslError(
        view: WebView,
        handler: SslErrorHandler,
        error: SslError,
    ) {
        handler.cancel()
        if (loads.isLoading(error.url)) loads.failed(words.failure(ERROR_FAILED_SSL_HANDSHAKE))
    }

    override fun onRenderProcessGone(
        view: WebView,
        detail: RenderProcessGoneDetail,
    ): Boolean {
        onGone()
        return true
    }

    private companion object {
        // a refused file has another type
        const val DOCUMENT = "text/html"
    }
}
