package com.nickalie.ngterm.android.page

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.fakePageSetup
import com.nickalie.ngterm.core.ffi.PageCommand
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.runner.RunWith

/** What a new page finds in the device's own browser store. */
@RunWith(AndroidJUnit4::class)
class PageStoreDeviceTest {
    private val device = PageDevice()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(device)

    // a page that writes to each kind of store there is (/write), and one that names those that hold something (/look)
    private fun keeper() =
        LocalSite { path ->
            val work =
                when (path) {
                    "/write" -> WRITE
                    "/look" -> LOOK
                    else -> null
                }
            val told = "(async () => { $work })().catch(String).then((said) => { window.told = said; })"
            if (work == null) LocalSite.page("", "text/javascript") else LocalSite.page("<body><script>$told</script>")
        }

    @Test
    fun aNewPageFindsNothingOfAnEarlierOneInItsStore() {
        keeper().use { site ->
            // the web view gives a new page the directory of an earlier one, if the app ended before the earlier one's
            // name was on the disk: here, both have one name
            val lost = "lost-${System.nanoTime()}"
            val told = { path: String ->
                device.ask("page-$lost", "${site.origin}$path", "window.told") { it != "null" }
            }
            assertEquals("\"written\"", told("/write"))
            assertEquals("\"cookie local cache index file worker\"", told("/look"))
            device.nextStore = lost
            val page = device.page("after", fakePageSetup(javascript = true))
            page.shows(PageCommand.Load("${site.origin}/look"))
            page.awaitTrue("typeof window.told === 'string'")
            assertEquals("\"\"", page.ask("window.told"))
            assertFalse("the server got the cookie", "cookie:" in site.asked.last { it.path == "/look" }.head)
        }
    }

    private companion object {
        private val OPEN =
            """
            const base = await new Promise((done) => {
              const open = indexedDB.open('kept');
              open.onupgradeneeded = () => open.result.createObjectStore('kept');
              open.onsuccess = () => done(open.result);
            });
            """.trimIndent()

        val WRITE =
            """
            $OPEN
            await new Promise((done) => {
              const write = base.transaction('kept', 'readwrite');
              write.objectStore('kept').put(1, 1);
              write.oncomplete = done;
            });
            base.close();
            localStorage.kept = 1;
            document.cookie = 'kept=1; path=/; max-age=9999';
            await (await caches.open('kept')).put('/kept', new Response('kept'));
            await (await navigator.storage.getDirectory()).getFileHandle('kept', {create: true});
            await navigator.serviceWorker.register('/worker.js');
            return 'written';
            """.trimIndent()

        val LOOK =
            """
            $OPEN
            const count = await new Promise((done) => {
              const count = base.transaction('kept').objectStore('kept').count();
              count.onsuccess = () => done(count.result);
            });
            base.close();
            const files = [];
            for await (const name of (await navigator.storage.getDirectory()).keys()) files.push(name);
            const found = {cookie: document.cookie, local: localStorage.length, cache: (await caches.keys()).length,
              index: count, file: files.length, worker: (await navigator.serviceWorker.getRegistrations()).length};
            return Object.keys(found).filter((kind) => found[kind]).join(' ');
            """.trimIndent()
    }
}
