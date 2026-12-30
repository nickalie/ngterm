package com.nickalie.ngterm.android.page

import android.annotation.SuppressLint
import android.content.Context
import android.view.ContextThemeWrapper
import android.webkit.WebSettings
import androidx.core.graphics.ColorUtils

/** Turns off what no page gets, and lays a page out as a phone's browser does. */
@SuppressLint("SetJavaScriptEnabled")
internal fun WebSettings.limit() {
    // the policy keeps the scripts of a page with its JavaScript off from running: the app's own must run
    javaScriptEnabled = true
    domStorageEnabled = true
    javaScriptCanOpenWindowsAutomatically = false
    setSupportMultipleWindows(true)
    allowFileAccess = false
    allowContentAccess = false
    closeFiles()
    setGeolocationEnabled(false)
    mediaPlaybackRequiresUserGesture = true
    mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
    useWideViewPort = true
    loadWithOverviewMode = true
    builtInZoomControls = true
    displayZoomControls = false
}

// off by default, and said again since a page of a file must never read another one
@Suppress("DEPRECATION")
private fun WebSettings.closeFiles() {
    allowFileAccessFromFileURLs = false
    allowUniversalAccessFromFileURLs = false
}

/**
 * The context of a web view on the ground [background]: a page asks which of light and dark that is, and the web view
 * reads it from its theme.
 */
internal fun Context.onGround(background: Int): Context =
    ContextThemeWrapper(
        this,
        if (ColorUtils.calculateLuminance(background) < HALF) {
            android.R.style.Theme_DeviceDefault
        } else {
            android.R.style.Theme_DeviceDefault_Light
        },
    )

// the luminance on which white and black read equally well
private const val HALF = 0.179
