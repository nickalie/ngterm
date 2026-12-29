package com.nickalie.ngterm.android.data

/** The name a machine lists this device under: in its `authorized_keys`, so with no spaces and no quotes. */
object PhoneName {
    /** The name of a device that says none. */
    const val FALLBACK = "android"

    // the machine cuts it there (ngterm-core's `phones`)
    private const val LIMIT = 64
    private const val QUOTES = "\"'`\u2018\u2019\u201C\u201D"

    /** What a machine keeps of [typed], so the field shows the name that its list will show. */
    fun clean(typed: String): String =
        typed
            .filterNot { it.isWhitespace() || it.isISOControl() || it.category == CharCategory.FORMAT || it in QUOTES }
            .take(LIMIT)

    /** The name made of the device's [model]. */
    fun ofModel(model: String?): String =
        model
            .orEmpty()
            .replace(Regex("[^A-Za-z0-9._-]+"), "-")
            .trim('-')
            .ifEmpty { FALLBACK }
}
