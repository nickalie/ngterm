package com.nickalie.ngterm.android.data

/** The name a machine lists this device under: in its `authorized_keys`, so with no spaces and no quotes. */
object PhoneName {
    /** The name of a device that says none. */
    const val FALLBACK = "android"

    // the machine cuts it there, in code points (ngterm-core's `phones`)
    private const val LIMIT = 64L
    private val QUOTES = "\"'`\u2018\u2019\u201C\u201D".map(Char::code)

    /** What a machine keeps of [typed], so the field shows the name that its list will show. */
    fun clean(typed: String): String {
        val kept =
            typed
                .wellFormed()
                .codePoints()
                .filter { !dropped(it) }
                .limit(LIMIT)
                .toArray()
        return String(kept, 0, kept.size)
    }

    private fun dropped(codePoint: Int): Boolean =
        Character.isWhitespace(codePoint) ||
            Character.isSpaceChar(codePoint) ||
            Character.isISOControl(codePoint) ||
            Character.getType(codePoint) == Character.FORMAT.toInt() ||
            codePoint in QUOTES

    /** The name made of the device's [model]. */
    fun ofModel(model: String?): String =
        model
            .orEmpty()
            .replace(Regex("[^A-Za-z0-9._-]+"), "-")
            .trim('-')
            .ifEmpty { FALLBACK }
}
