package com.nickalie.ngterm.android.data

private const val REPLACEMENT = 0xFFFD

/**
 * This text as the core can take it: half of a surrogate pair, which text cut by another app can hold, becomes the
 * replacement character. The core's strings are UTF-8, and its bindings throw on such a half.
 */
fun String.wellFormed(): String {
    val points = codePoints().toArray()
    if (points.none(::isHalf)) return this
    return buildString { points.forEach { appendCodePoint(if (isHalf(it)) REPLACEMENT else it) } }
}

private fun isHalf(codePoint: Int) = codePoint in Char.MIN_SURROGATE.code..Char.MAX_SURROGATE.code
