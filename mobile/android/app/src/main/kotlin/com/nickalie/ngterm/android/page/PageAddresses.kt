package com.nickalie.ngterm.android.page

import java.util.Locale

/**
 * The two names of a page's own files. The core names them with the page's scheme (`ngterm-page://<id>/…`), where
 * Android's web view gives a page no scripts of its own, no `fetch` and no storage. The web view therefore gets them
 * at an `https` address, whose host is the page's alone and which no name server can ever know (RFC 6761). The address
 * of a page's [text] needs none of this, so it has one name.
 */
internal class PageAddresses(
    scheme: String,
    id: String,
    text: String? = null,
) {
    private val texts = text?.let { it.substringBefore("://") + "://" }

    private val core = "$scheme://${id.lowercase(Locale.ROOT)}"

    /** The origin of the page's own files in the web view. */
    val origin: String = "https://${id.lowercase(Locale.ROOT)}.page.ngterm.invalid"

    private val shown = Regex("""${Regex.escape(origin + DOCUMENTS)}\d+(#.*)?""")

    /** Whether [address] is one of the page's own in the web view. */
    fun isOwn(address: String): Boolean = address.isUnder(origin)

    /** Whether [address] is one of a page's text, of this page or of another. */
    fun isText(address: String): Boolean = texts != null && address.startsWith(texts)

    /** [address], one of the core's, as the web view loads it. */
    fun toWeb(address: String): String = address.renamed(core, origin)

    /**
     * [address], one of the web view's, as the core knows it: a document that it handed over has no address, while a
     * relative link in one names a file of the page.
     */
    fun toCore(address: String): String = if (shown.matches(address)) "about:blank" else address.renamed(origin, core)

    /** Where the web view finds the page's document [number], which the core handed over. */
    fun document(number: Int): String = "$origin$DOCUMENTS$number"

    /** [html], a document of the core's, with the page's own files where the web view finds them. */
    fun inDocument(html: String): String = html.replace(core, origin)

    private fun String.renamed(
        from: String,
        to: String,
    ) = if (isUnder(from)) to + removePrefix(from) else this

    private fun String.isUnder(base: String) = startsWith(base) && (length == base.length || this[base.length] in "/?#")

    private companion object {
        const val DOCUMENTS = "/.ngterm/document/"
    }
}
