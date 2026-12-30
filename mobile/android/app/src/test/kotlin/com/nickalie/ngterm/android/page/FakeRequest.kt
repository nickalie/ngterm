package com.nickalie.ngterm.android.page

import android.net.Uri
import android.webkit.WebResourceRequest

/** A request as the web view hands it to the app. */
internal class FakeRequest(
    private val address: String,
    private val main: Boolean = false,
    private val gesture: Boolean = false,
    private val redirect: Boolean = false,
    private val method: String = "GET",
    private val headers: Map<String, String> = emptyMap(),
) : WebResourceRequest {
    override fun getUrl(): Uri = Uri.parse(address)

    override fun isForMainFrame() = main

    override fun isRedirect() = redirect

    override fun hasGesture() = gesture

    override fun getMethod() = method

    override fun getRequestHeaders() = headers
}
