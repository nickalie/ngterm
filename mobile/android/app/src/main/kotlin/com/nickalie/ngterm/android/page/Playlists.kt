package com.nickalie.ngterm.android.page

import android.webkit.WebResourceRequest
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL

/**
 * Keeps the HLS playlists of a page's own server at [origin] from the player. The system plays such a list outside the
 * page, where neither the app nor the page's policy sees what it asks for: a part of the list on another port of the
 * phone would get the page's cookie ([cookie], of an address). A list is known by what the server sends, as its address
 * can be any, so the app asks first, and only what it saw to be no list goes to the player. The app's own request is
 * outside the page's policy too, so it goes to that server alone.
 */
internal class Playlists(
    private val origin: String,
    private val cookie: (String) -> String?,
) {
    /** Whether [request] may go on to the server: it is of no video or sound, or it brings no playlist. */
    fun permit(request: WebResourceRequest): Boolean {
        // only a player asks for a range of a file, and it always does
        val plays = request.method == "GET" && request.requestHeaders.keys.any { it.equals("Range", ignoreCase = true) }
        if (!plays || request.url.scheme != "http") return true
        return try {
            bringsNoList(URL(request.url.toString()), request.requestHeaders["User-Agent"], MAX_REDIRECTS)
        } catch (_: IOException) {
            false
        }
    }

    // whether the app saw that [address] brings no playlist, there or where its server sends the request on to
    private fun bringsNoList(
        address: URL,
        agent: String?,
        left: Int,
    ): Boolean =
        when {
            // the page's policy lets a request leave for TLS alone, and the player sends that server's own cookies
            "${address.protocol}://${address.authority}" != origin -> {
                address.protocol == "https"
            }

            left == 0 -> {
                false
            }

            else -> {
                val connection = address.openConnection() as HttpURLConnection
                try {
                    val to = connection.ask(cookie(address.toString()), agent)
                    if (to == null) !connection.bringsPlaylist() else bringsNoList(URL(address, to), agent, left - 1)
                } finally {
                    connection.disconnect()
                }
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
        // a server can make a film as it is asked for
        const val WAIT_MS = 30_000
        const val HEAD = "#EXTM3U"

        // with the three bytes of a byte order mark
        const val HEAD_BYTES = HEAD.length + 3

        const val MAX_REDIRECTS = 20
        val REDIRECTS = 300..399
    }
}
