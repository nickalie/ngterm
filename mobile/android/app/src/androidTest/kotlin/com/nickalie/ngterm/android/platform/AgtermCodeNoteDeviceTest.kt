package com.nickalie.ngterm.android.platform

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.nickalie.ngterm.core.fake.AGTERM_CODE_NOTE
import com.nickalie.ngterm.core.fake.fakeAgtermCodeNote
import com.nickalie.ngterm.core.ffi.agtermCodeNote
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

/** The note about a pairing code of agterm, as the fake of the JVM tests and the native core give it. */
@RunWith(AndroidJUnit4::class)
class AgtermCodeNoteDeviceTest {
    @Test
    fun theFakeAnswersAsTheCoreDoes() {
        val fields = "h=box.lan&p=2222&u=me&fp=SHA256%3A" + "A".repeat(43)
        val twoKeys = "$fields%2CSHA256%3A" + "E".repeat(43)
        for (code in listOf("agterm://host?$fields", "agterm://host?$twoKeys")) {
            assertEquals(code, AGTERM_CODE_NOTE, agtermCodeNote(code))
        }
        val texts =
            listOf(
                "agterm://host?$fields",
                "agterm://host?$fields&c=1",
                "agterm://host?$twoKeys",
                "agterm://host?$fields%2C",
                "agterm://host?h=box.lan",
                "ngterm://host?$fields",
                "https://example.com",
                "",
            )
        for (text in texts) {
            assertEquals(text, agtermCodeNote(text), fakeAgtermCodeNote(text))
        }
    }
}
