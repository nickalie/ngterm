package com.nickalie.ngterm.android.page

import android.content.Context
import android.webkit.WebViewClient
import com.nickalie.ngterm.android.R

/** What the app says of a page's failure in its own words; what the machine says comes from the core. */
internal class PageWords(
    private val context: Context,
) {
    /** The device's web view is too old, or there is none. */
    val unsupported: String get() = context.getString(R.string.page_unsupported)

    /** The page has rules that the app cannot keep. */
    val unlimited: String get() = context.getString(R.string.page_unlimited)

    /** The PDF file cannot be read. */
    val unreadablePdf: String get() = context.getString(R.string.page_pdf_unreadable)

    /** Page [number] of the [count] of a PDF file, for TalkBack. */
    fun pdfPage(
        number: Int,
        count: Int,
    ): String = context.getString(R.string.page_pdf_page, number, count)

    /** Why a load failed, by the web view's [code] (`WebViewClient`'s `ERROR_…`). */
    fun failure(code: Int): String =
        context.getString(
            when (code) {
                WebViewClient.ERROR_HOST_LOOKUP -> R.string.page_failed_name

                WebViewClient.ERROR_CONNECT,
                WebViewClient.ERROR_IO,
                WebViewClient.ERROR_TIMEOUT,
                -> R.string.page_failed_answer

                WebViewClient.ERROR_FAILED_SSL_HANDSHAKE -> R.string.page_failed_secure

                else -> R.string.page_failed_other
            },
        )
}
