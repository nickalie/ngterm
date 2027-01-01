package com.nickalie.ngterm.android.page

import android.webkit.WebResourceRequest
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.Proxy
import java.net.URL

/**
 * Keeps the HLS playlists of a page's own server, which a forward brings to [origin], from the player. The system plays
 * such a list outside the page, where neither the app nor the page's policy sees what it asks for: a part of the list
 * on another port of the phone would get the page's cookie ([cookie], of an address). A list is known by what the
 * server sends, as its address can be any, so the app asks first, and of that server's files only what it saw to be no
 * list goes to the player. It does not look at a file of another server, as the player sends that server's own cookies.
 */
internal class Playlists(
    origin: String,
    private val cookie: (String) -> String?,
) {
    private val own = URL(origin)

    /** Whether [request] may go on: it is of no video or sound, of another server, or it brings no playlist. */
    fun permit(request: WebResourceRequest): Boolean {
        // only a player asks for a range of a file, and it always does
        val plays = request.method == "GET" && request.requestHeaders.keys.any { it.equals("Range", ignoreCase = true) }
        if (!plays || request.url.host != own.host) return true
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
            // a forwarded page reaches other servers over TLS alone
            !address.isOwn() -> {
                address.protocol == "https"
            }

            left == 0 -> {
                false
            }

            else -> {
                val connection = connect(address)
                try {
                    val to = connection.ask(cookie(address.toString()), agent)
                    if (to == null) !connection.bringsPlaylist() else bringsNoList(URL(address, to), agent, left - 1)
                } finally {
                    connection.disconnect()
                }
            }
        }

    private fun URL.isOwn() = protocol == own.protocol && host == own.host && port == own.port

    // straight to the forward's listener: a name server or a proxy of the phone's network would get the page's cookie
    private fun connect(address: URL): HttpURLConnection {
        val listener = URL(own.protocol, LISTENER, own.port, address.file)
        val connection = listener.openConnection(Proxy.NO_PROXY) as HttpURLConnection
        connection.setRequestProperty("Host", own.authority)
        return connection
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
        // where each forward listens, whatever the page's own host is
        const val LISTENER = "127.0.0.1"

        // a server can make a film as it is asked for
        const val WAIT_MS = 30_000
        const val HEAD = "#EXTM3U"

        // with the three bytes of a byte order mark
        const val HEAD_BYTES = HEAD.length + 3

        const val MAX_REDIRECTS = 20
        val REDIRECTS = 300..399
    }
}
