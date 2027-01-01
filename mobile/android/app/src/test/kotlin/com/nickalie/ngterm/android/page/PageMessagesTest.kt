package com.nickalie.ngterm.android.page

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.FakeCall
import com.nickalie.ngterm.core.fake.FakeMobileCore
import com.nickalie.ngterm.core.ffi.MobileCoreInterface
import com.nickalie.ngterm.core.ffi.PageException
import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageReport
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** The messages of a page's scripts: who may send one, and what becomes of it. */
@RunWith(AndroidJUnit4::class)
class PageMessagesTest {
    private val own = "https://a.page.ngterm.invalid"
    private val core = FakeMobileCore()
    private val reports = mutableListOf<PageReport>()
    private val replies = mutableListOf<JSONObject>()
    private val handlers = listOf(PageHandler("ngterm", "app", true), PageHandler("ngtermTextPage", "app", false))

    private fun messages(core: MobileCoreInterface = this.core) =
        PageMessages("p", handlers, own, core, CoroutineScope(Dispatchers.Unconfined), reports::add)

    private fun post(
        name: String,
        body: String,
        origin: String = own,
        mainFrame: Boolean = true,
    ) = PagePost(
        "$name\n7\n$body",
        origin,
        mainFrame,
    ) { replies += JSONObject(it) }

    @Test
    fun aRequestOfTheBridgeGoesToTheCoreAndItsAnswerComesBack() {
        core.pages.answer = """{"count":3}"""
        messages().take(post("ngterm", """{"command":"tree"}"""))
        assertEquals(listOf(FakeCall("pageRequest", listOf("p", """{"command":"tree"}"""))), core.calls)
        assertEquals(7, replies.single().getInt("id"))
        assertEquals(3, replies.single().getJSONObject("result").getInt("count"))
    }

    @Test
    fun theCoreAloneReadsWhatAPageWrote() {
        core.pages.answer = "{}"
        val deep = "[".repeat(1_000_000) + "\n"
        messages().take(post("ngterm", deep))
        assertEquals(listOf(FakeCall("pageRequest", listOf("p", deep))), core.calls)
    }

    @Test
    fun aRefusedRequestSaysWhy() {
        val refusing =
            object : MobileCoreInterface by core {
                override suspend fun pageRequest(
                    pageId: String,
                    body: String,
                ): String = throw PageException.Refused("not on this page")
            }
        messages(refusing).take(post("ngterm", "{}"))
        assertEquals("not on this page", replies.single().getString("error"))
    }

    @Test
    fun aFrameAndAnotherOriginGetNoAnswerButTheRefusal() {
        val messages = messages()
        messages.take(post("ngterm", "{}", mainFrame = false))
        messages.take(post("ngterm", "{}", origin = "https://example.com"))
        assertEquals(emptyList<FakeCall>(), core.calls)
        assertEquals(List(2) { "only the main frame may call the bridge" }, replies.map { it.getString("error") })
        messages.take(post("ngtermTextPage", "{}", mainFrame = false))
        assertEquals(emptyList<PageReport>(), reports)
        assertEquals(2, replies.size)
    }

    @Test
    fun aRenderersPostIsAReportAndAnythingElseIsNothing() {
        val messages = messages()
        messages.take(post("ngtermTextPage", """{"copy":"a"}"""))
        assertEquals(listOf<PageReport>(PageReport.Posted("""{"copy":"a"}""")), reports)
        messages.take(post("another", "{}"))
        for (text in listOf("no message", "ngterm\n7", "ngterm\nseven\n{}")) {
            messages.take(PagePost(text, own, true) { replies += JSONObject(it) })
        }
        assertEquals(1, reports.size)
        assertTrue(replies.isEmpty())
        assertTrue(core.calls.isEmpty())
    }
}
