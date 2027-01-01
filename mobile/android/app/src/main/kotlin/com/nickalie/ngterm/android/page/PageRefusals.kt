package com.nickalie.ngterm.android.page

import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.Message
import android.webkit.GeolocationPermissions
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebView

/**
 * Refuses what a page may ask for beside its content, as the desktop does: a page gets no new window, no answer to a
 * dialog, no file, no camera or microphone and no place. [onWindow] gets the address of a link that asks for a window
 * of its own, [onClose] runs when the page calls `window.close()`, and [onTitle] when it has another title. [onEnd]
 * runs when a load is over, just before the web view says how it ended.
 */
internal class PageRefusals(
    private val onWindow: (address: String, clicked: Boolean) -> Unit,
    private val onClose: () -> Unit,
    private val onTitle: () -> Unit,
    private val onEnd: () -> Unit,
) : WebChromeClient() {
    override fun onCreateWindow(
        view: WebView,
        isDialog: Boolean,
        isUserGesture: Boolean,
        resultMsg: Message,
    ): Boolean {
        // the web view names the link that was clicked, not the address that a script gave
        val answer =
            Handler(Looper.getMainLooper()) { link ->
                link.data.getString("url")?.let { onWindow(it, isUserGesture) }
                true
            }
        view.requestFocusNodeHref(answer.obtainMessage())
        return false
    }

    override fun onCloseWindow(window: WebView) = onClose()

    override fun onReceivedTitle(
        view: WebView,
        title: String?,
    ) = onTitle()

    override fun onProgressChanged(
        view: WebView,
        newProgress: Int,
    ) {
        if (newProgress == WHOLE) onEnd()
    }

    override fun onJsAlert(
        view: WebView,
        url: String,
        message: String?,
        result: JsResult,
    ): Boolean = result.confirm().let { true }

    override fun onJsConfirm(
        view: WebView,
        url: String,
        message: String?,
        result: JsResult,
    ): Boolean = result.cancel().let { true }

    override fun onJsPrompt(
        view: WebView,
        url: String,
        message: String?,
        defaultValue: String?,
        result: JsPromptResult,
    ): Boolean = result.cancel().let { true }

    // the page may not hold the user: it goes when it is told to
    override fun onJsBeforeUnload(
        view: WebView,
        url: String,
        message: String?,
        result: JsResult,
    ): Boolean = result.confirm().let { true }

    override fun onPermissionRequest(request: PermissionRequest) = request.deny()

    override fun onGeolocationPermissionsShowPrompt(
        origin: String,
        callback: GeolocationPermissions.Callback,
    ) = callback.invoke(origin, false, false)

    override fun onShowFileChooser(
        webView: WebView,
        filePathCallback: ValueCallback<Array<Uri>>,
        fileChooserParams: FileChooserParams?,
    ): Boolean {
        filePathCallback.onReceiveValue(null)
        return true
    }

    private companion object {
        const val WHOLE = 100
    }
}
