package com.nickalie.ngterm.core.ffi

import org.junit.Assert.assertEquals
import org.junit.Test

/** Text on its way into the core, through the converter that scripts/build-android.sh corrects. */
class TextToCoreTest {
    private fun sent(text: String) = Charsets.UTF_8.decode(FfiConverterString.toUtf8(text)).toString()

    @Test
    fun halfOfASurrogatePairIsReplacedAndTheRestStays() {
        assertEquals("a\uFFFDb", sent("a\uD83Db"))
        assertEquals("\uFFFD\uD83D\uDE00\uFFFD", sent("\uDE00\uD83D\uDE00\uD83D"))
        assertEquals("ls \uD83D\uDE00\n", sent("ls \uD83D\uDE00\n"))
    }
}
