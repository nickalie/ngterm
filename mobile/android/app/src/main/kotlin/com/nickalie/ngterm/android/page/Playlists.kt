package com.nickalie.ngterm.android.page

import android.webkit.WebResourceRequest
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL

/**
 * Finds the HLS playlists of a page's own server at [origin]. The system plays such a list outside the page, where
 * neither the app nor the page's policy sees what it asks for: a part of the list on another port of the phone would
 * get the page's cookie ([cookie], of an address). So a page gets no such list from its own server. It is known by
 * what the server sends, as its address can be any.
 */
internal class Playlists(
    private val origin: String,
    private val cookie: (String) -> String?,
) {
    /** Whether [request], of a video or a sound, brings a playlist. */
    fun isPlaylist(request: WebResourceRequest): Boolean {
        val address = request.url.toString()
        // only a player asks for a range of a file, and it always does
        val plays = request.method == "GET" && request.requestHeaders.keys.any { it.equals("Range", ignoreCase = true) }
        if (!plays || !address.startsWith("$origin/")) return false
        return try {
            begins(address, request.requestHeaders["User-Agent"])
        } catch (_: IOException) {
            // the player gets no further than this did
            false
        }
    }

    private fun begins(
        address: String,
        agent: String?,
    ): Boolean {
        val connection = URL(address).openConnection() as HttpURLConnection
        try {
            connection.connectTimeout = WAIT_MS
            connection.readTimeout = WAIT_MS
            connection.setRequestProperty("Range", "bytes=0-${HEAD.length - 1}")
            cookie(address)?.let { connection.setRequestProperty("Cookie", it) }
            agent?.let { connection.setRequestProperty("User-Agent", it) }
            return when {
                connection.contentType.orEmpty().contains("mpegurl", ignoreCase = true) -> true
                connection.responseCode >= HttpURLConnection.HTTP_BAD_REQUEST -> false
                else -> HEAD in connection.inputStream.use(::start)
            }
        } finally {
            connection.disconnect()
        }
    }

    // the mark can come after a byte order mark
    private fun start(of: InputStream): String {
        val head = ByteArray(HEAD.length + BYTE_ORDER_MARK)
        val read = of.read(head).coerceAtLeast(0)
        return String(head, 0, read, Charsets.ISO_8859_1)
    }

    private companion object {
        const val WAIT_MS = 10_000
        const val HEAD = "#EXTM3U"
        const val BYTE_ORDER_MARK = 3
    }
}
