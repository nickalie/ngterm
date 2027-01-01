package com.nickalie.ngterm.android.page

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.concurrent.thread

/** A web server on the device's loopback, which answers with what [answer] gives for a path and notes who asked. */
internal class LocalSite(
    private val answer: (String) -> String = { page("") },
) : AutoCloseable {
    /** A request: its [method] and [path], and the whole of its [head] in lower case. */
    data class Asked(
        val method: String,
        val path: String,
        val head: String,
    )

    private val server = ServerSocket(0, BACKLOG, InetAddress.getByName("127.0.0.1"))

    /** The requests so far, and `"?"` for each connection that brought something else. */
    val asked = CopyOnWriteArrayList<Asked>()

    val port: Int get() = server.localPort

    val origin: String get() = "http://127.0.0.1:$port"

    init {
        thread(isDaemon = true) {
            while (!server.isClosed) {
                val socket =
                    try {
                        server.accept()
                    } catch (_: IOException) {
                        return@thread
                    }
                thread(isDaemon = true) { serve(socket) }
            }
        }
    }

    fun paths() = asked.map { it.path }

    private fun serve(socket: Socket) =
        socket.use {
            it.soTimeout = READ_MS
            try {
                val head = head(it.getInputStream())
                // a link hint opens a connection and says nothing on it
                if (head.isNotEmpty()) {
                    val words = head.substringBefore("\r\n").split(' ')
                    val path = words.getOrElse(1) { "?" }
                    asked += Asked(words[0], path, head.lowercase())
                    it.getOutputStream().write(answer(path).toByteArray())
                }
            } catch (_: IOException) {
                // whoever asked is gone
            }
        }

    // what came in before the end of a request's head, or before the other side fell silent
    private fun head(from: InputStream): String {
        val head = ByteArrayOutputStream()
        try {
            while (!head.toString().endsWith("\r\n\r\n")) {
                val byte = from.read()
                if (byte < 0) break
                head.write(byte)
            }
        } catch (_: IOException) {
            // a connection that says nothing more
        }
        return head.toString()
    }

    override fun close() = server.close()

    companion object {
        private const val BACKLOG = 50
        private const val READ_MS = 4_000

        fun page(
            body: String,
            type: String = "text/html",
            header: String? = null,
        ) = "HTTP/1.1 200 OK\r\nContent-Type: $type\r\nConnection: close\r\n${header?.let { "$it\r\n" }.orEmpty()}" +
            "Content-Length: ${body.toByteArray().size}\r\n\r\n$body"

        fun to(address: String) =
            "HTTP/1.1 302 Found\r\nLocation: $address\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    }
}
