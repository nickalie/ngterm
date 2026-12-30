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
 * what the server sends, as its address can be any. The app's own request is outside the page's policy too, so it
 * goes to that server alone, also when it is sent on. A server that gives the app another answer than the player
 * still brings its list to the player.
 */
internal class Playlists(
    private val origin: String,
    private val cookie: (String) -> String?,
) {
    /** Whether [request], of a video or a sound, brings a playlist. */
    fun isPlaylist(request: WebResourceRequest): Boolean {
        // only a player asks for a range of a file, and it always does
        val plays = request.method == "GET" && request.requestHeaders.keys.any { it.equals("Range", ignoreCase = true) }
        if (!plays) return false
        return try {
            isPlaylist(request.url.toString(), request.requestHeaders["User-Agent"], MAX_REDIRECTS)
        } catch (_: IOException) {
            // the player gets no further than this did
            false
        }
    }

    // whether [address] brings a playlist, itself or where its server sends the request on to, [left] times at most
    private fun isPlaylist(
        address: String,
        agent: String?,
        left: Int,
    ): Boolean {
        val from = URL(address)
        // elsewhere the page's policy decides, and the web view goes there itself
        if (left < 0 || "${from.protocol}://${from.authority}" != origin) return false
        val connection = from.openConnection() as HttpURLConnection
        return try {
            val to = connection.ask(cookie(address), agent)
            if (to == null) connection.bringsPlaylist() else isPlaylist(URL(from, to).toString(), agent, left - 1)
        } finally {
            connection.disconnect()
        }
    }

    // where the server sends the request on to, if it does
    private fun HttpURLConnection.ask(
        cookie: String?,
        agent: String?,
    ): String? {
        instanceFollowRedirects = false
        connectTimeout = WAIT_MS
        readTimeout = WAIT_MS
        setRequestProperty("Range", "bytes=0-${HEAD_BYTES - 1}")
        cookie?.let { setRequestProperty("Cookie", it) }
        agent?.let { setRequestProperty("User-Agent", it) }
        return getHeaderField("Location").takeIf { responseCode in REDIRECTS }
    }

    private fun HttpURLConnection.bringsPlaylist(): Boolean =
        when {
            contentType.orEmpty().contains("mpegurl", ignoreCase = true) -> true
            responseCode >= HttpURLConnection.HTTP_BAD_REQUEST -> false
            else -> HEAD in inputStream.use(::start)
        }

    // the mark can come after a byte order mark, and in more than one piece
    private fun start(of: InputStream): String {
        val head = ByteArray(HEAD_BYTES)
        var size = 0
        while (size < head.size) {
            val read = of.read(head, size, head.size - size)
            if (read < 0) break
            size += read
        }
        return String(head, 0, size, Charsets.ISO_8859_1)
    }

    private companion object {
        const val WAIT_MS = 10_000
        const val HEAD = "#EXTM3U"

        // with the three bytes of a byte order mark
        const val HEAD_BYTES = HEAD.length + 3

        // as many as the web view follows
        const val MAX_REDIRECTS = 20
        val REDIRECTS = 300..399
    }
}
