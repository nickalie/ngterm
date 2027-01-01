package com.nickalie.ngterm.android.page

import com.nickalie.ngterm.core.ffi.PageSetup

/**
 * The Content-Security-Policy that keeps a page inside what the core allows it. The web view asks the app about a
 * request before it goes out ([PageAccess]), but not about a redirect, a web socket or what a worker opens: the policy
 * holds there. It also stands in for the switch that turns a page's JavaScript off, since the app's own scripts need
 * that switch on.
 */
internal object PagePolicy {
    private const val NO_SCRIPTS = "script-src 'none'"

    /** The policy of the page made with [setup], which loads its first address from [forward] when it has a cookie. */
    fun of(
        setup: PageSetup,
        own: String,
        forward: String?,
    ): String? {
        val text = setup.text
        // the page of a text may send a form to itself: the core knows its address from the others of the scheme
        val forms = text?.let { it.address.substringBefore("//") } ?: "'none'"
        val reach =
            when {
                setup.cookie != null -> forwarded(checkNotNull(forward))
                setup.contentRules != null -> "default-src 'self' $own data: blob: 'unsafe-inline'; form-action $forms"
                else -> null
            }
        return listOfNotNull(text?.policy, reach, NO_SCRIPTS.takeIf { !setup.javascript })
            .joinToString("; ")
            .ifEmpty { null }
    }

    // a cookie knows no port, so whatever listens on another port of the phone's loopback would get the page's secret.
    // A policy cannot name one host to leave out: the page reaches its own server, and the rest over TLS alone. A
    // worker that comes from the network would have no policy, so there is none
    private fun forwarded(origin: String): String {
        val own = "'self' $origin ${origin.replaceFirst("http", "ws")}"
        return "default-src $own https: wss: data: blob: 'unsafe-inline' 'unsafe-eval'; worker-src blob: data:; " +
            "form-action 'self' $origin https:"
    }
}
