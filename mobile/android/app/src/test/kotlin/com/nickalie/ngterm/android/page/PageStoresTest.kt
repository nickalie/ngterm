package com.nickalie.ngterm.android.page

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

/** The pages' browser stores: one for each page, and none left of an earlier process. */
class PageStoresTest {
    @get:Rule
    val dir = TemporaryFolder()

    private class Kept(
        val names: MutableList<String>?,
        val used: Set<String> = emptySet(),
    ) : PageStores.Profiles {
        var asked = 0

        override fun names(): List<String>? = names?.toList().also { asked += 1 }

        override fun delete(name: String) {
            check(name !in used) { "in use" }
            checkNotNull(names) -= name
        }
    }

    @Test
    fun eachPageHasAStoreOfItsOwn() {
        val stores = PageStores(File(dir.root, "new/pages"), Kept(mutableListOf()))
        assertNotEquals(stores.next(), stores.next())
        assertEquals("page-a", PageStores(File(dir.root, "pages"), Kept(mutableListOf())) { "a" }.next())
    }

    @Test
    fun aStartRemovesWhatAnEarlierProcessLeft() {
        val marker = File(dir.root, "pages")
        val kept = Kept(mutableListOf("Default"))
        PageStores(marker, kept).sweep()
        // no page was ever open: the web view is not even loaded
        assertEquals(0, kept.asked)
        repeat(2) { kept.names?.add(PageStores(marker, kept).next()) }
        PageStores(marker, kept).sweep()
        assertEquals(listOf("Default"), kept.names)
        assertFalse(marker.exists())
    }

    @Test
    fun aDeviceWithNoWebViewKeepsTheStoresForAStartThatHasOne() {
        val marker = File(dir.root, "pages")
        val name = PageStores(marker, Kept(null)).next()
        PageStores(marker, Kept(null)).sweep()
        val kept = Kept(mutableListOf(name))
        PageStores(marker, kept).sweep()
        assertEquals(emptyList<String>(), kept.names)
    }

    @Test
    fun aStoreInUseWaitsForTheNextStart() {
        val marker = File(dir.root, "pages")
        val name = PageStores(marker, Kept(mutableListOf())).next()
        val kept = Kept(mutableListOf(name), used = setOf(name))
        PageStores(marker, kept).sweep()
        assertTrue(marker.exists())
        PageStores(marker, Kept(kept.names)).sweep()
        assertFalse(marker.exists())
        assertEquals(emptyList<String>(), kept.names)
    }
}
