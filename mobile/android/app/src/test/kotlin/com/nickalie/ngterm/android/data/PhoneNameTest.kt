package com.nickalie.ngterm.android.data

import org.junit.Assert.assertEquals
import org.junit.Test

/** The name that a machine lists this device under. */
class PhoneNameTest {
    @Test
    fun aTypedNameKeepsWhatTheMachineKeeps() {
        assertEquals("abcde:f", PhoneName.clean("a b\u0007c\u201Cd\u2019e:f\u202E"))
        assertEquals("NicksPixel", PhoneName.clean("Nick's \"Pixel\""))
        assertEquals(64, PhoneName.clean("n".repeat(200)).length)
    }

    @Test
    fun aModelBecomesOneWord() {
        assertEquals("Pixel-9-Pro", PhoneName.ofModel("Pixel 9 Pro"))
        assertEquals("SM-S931B", PhoneName.ofModel(" SM-S931B "))
        assertEquals("android", PhoneName.ofModel(null))
        assertEquals("android", PhoneName.ofModel("()"))
    }

    @Test
    fun theLimitCountsAsTheMachineCountsAndSplitsNoEmoji() {
        val emoji = "\uD83D\uDE00"
        assertEquals("n".repeat(63) + emoji, PhoneName.clean("n".repeat(63) + emoji + "x"))
        assertEquals("n" + emoji.repeat(63), PhoneName.clean("n" + emoji.repeat(80)))
        assertEquals("n\uFFFD", PhoneName.clean("n\uD83D"))
    }
}
