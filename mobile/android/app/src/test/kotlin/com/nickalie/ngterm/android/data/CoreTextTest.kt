package com.nickalie.ngterm.android.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

/** Text on its way to the core, whose bindings throw on half of a surrogate pair. */
class CoreTextTest {
    @Test
    fun halfOfAPairIsReplacedAndTheRestStays() {
        assertEquals("a\uFFFDb", "a\uD83Db".wellFormed())
        assertEquals("\uFFFD\uD83D\uDE00\uFFFD", "\uDE00\uD83D\uDE00\uD83D".wellFormed())
    }

    @Test
    fun wholeTextStaysAsItIs() {
        val text = "ls \uD83D\uDE00\n"
        assertSame(text, text.wellFormed())
    }
}
