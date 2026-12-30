package com.nickalie.ngterm.android.page

import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.PageException
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageReport
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import org.json.JSONException
import org.json.JSONObject

/** A message of a page's script, as the web view hands it over: its [text], and which frame sent it. */
internal class PagePost(
    val text: String,
    val origin: String,
    val mainFrame: Boolean,
    val reply: (String) -> Unit,
)

/**
 * Takes the messages of the page [page] to the core: a request of the bridge, whose answer goes back, or a report of
 * the app's own renderer. The main frame of the page's own origin [own] alone may send them.
 */
internal class PageMessages(
    private val page: String,
    private val handlers: List<PageHandler>,
    private val own: String,
    private val core: MobileCoreInterface,
    private val scope: CoroutineScope,
    private val report: (PageReport) -> Unit,
) {
    /** Takes [post]. */
    fun take(post: PagePost) {
        val message = json(post.text) ?: return
        val handler = handlers.firstOrNull { it.name == message.optString("name") } ?: return
        val id = message.optLong("id")
        val body = message.optString("body").takeIf { json(it) != null }
        when {
            !post.mainFrame || post.origin != own || body == null -> {
                if (handler.replies) post.reply(refusal(id, MAIN_FRAME_ONLY))
            }

            handler.replies -> {
                scope.launch { post.reply(answer(id, body)) }
            }

            else -> {
                report(PageReport.Posted(body))
            }
        }
    }

    private suspend fun answer(
        id: Long,
        body: String,
    ): String =
        try {
            """{"id":$id,"result":${core.pageRequest(page, body)}}"""
        } catch (error: PageException.Refused) {
            refusal(id, error.reason)
        }

    private fun refusal(
        id: Long,
        reason: String,
    ): String = JSONObject().put("id", id).put("error", reason).toString()

    private fun json(text: String): JSONObject? =
        try {
            JSONObject(text)
        } catch (_: JSONException) {
            null
        }

    private companion object {
        const val MAIN_FRAME_ONLY = "only the main frame may call the bridge"
    }
}
