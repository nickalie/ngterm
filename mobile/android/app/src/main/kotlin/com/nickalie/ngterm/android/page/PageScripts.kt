package com.nickalie.ngterm.android.page

import com.nickalie.ngterm.core.ffi.PageHandler
import com.nickalie.ngterm.core.ffi.PageScript
import org.json.JSONObject

/** A script that runs at the start of each document whose origin is one of [origins]. */
internal data class StartScript(
    val source: String,
    val origins: Set<String>,
)

/**
 * The core's scripts as Android's web view runs them. It has no script worlds, so all of them run in the page's own:
 *
 * - each script is in a function of its own, and the core's handlers exist only as names inside the one function of
 *   the main frame's scripts. The web view gives that function the way to the app ([PORT]) at the page's own origin
 *   alone, and the app takes a message from the main frame alone ([PageMessages]);
 * - a page whose JavaScript is off has no script that could find any of this ([PagePolicy]). A page whose JavaScript
 *   is on may call the bridge anyway, so the shared world gives it nothing more.
 */
internal object PageScripts {
    /** The name of the object that carries messages between the scripts and the app. */
    const val PORT = "ngtermPort"

    private const val ANYWHERE = "*"

    private val MOTION =
        """
        for (const type of ['devicemotion', 'deviceorientation', 'deviceorientationabsolute']) {
          window.addEventListener(type, (event) => event.stopImmediatePropagation(), true);
        }
        """.trimIndent()

    private val AT_END =
        """
        const atEnd = (run) => {
          if (document.readyState !== 'loading') run();
          else document.addEventListener('DOMContentLoaded', run, {once: true, capture: true});
        };
        """.trimIndent()

    // a request's number starts at random, so an answer to the document before settles nothing in this one
    private val HANDLER =
        """
        const port = window.$PORT;
        const waiting = new Map();
        let last = Math.floor(Math.random() * 2 ** 40);
        if (port) port.addEventListener('message', (event) => {
          const reply = JSON.parse(event.data);
          const asked = waiting.get(reply.id);
          waiting.delete(reply.id);
          if (!asked) return;
          if (typeof reply.error === 'string') asked.reject(new Error(reply.error)); else asked.resolve(reply.result);
        });
        const handler = (name, replies) => Object.freeze({postMessage: (body) => new Promise((resolve, reject) => {
          if (!port) throw new Error('the page has no bridge here');
          const id = ++last;
          if (replies) waiting.set(id, {resolve, reject});
          port.postMessage(JSON.stringify({name, id, body: JSON.stringify(body)}));
        })});
        """.trimIndent()

    /**
     * The scripts to run at the start of each document: [policy] first, then [scripts] with [handlers], whose main
     * frame ones run only in the documents of [own], the page's own origin, when it has one.
     */
    fun atStart(
        scripts: List<PageScript>,
        handlers: List<PageHandler>,
        policy: String?,
        own: String?,
    ): List<StartScript> {
        val everywhere = setOf(ANYWHERE)
        val (framed, main) = scripts.partition { it.allFrames }
        return listOfNotNull(
            policy?.let { StartScript(limit(it), everywhere) },
            StartScript(alone(MOTION), everywhere),
        ) +
            framed.map { StartScript(alone(placed(it)), everywhere) } +
            StartScript(inMainFrame(main, handlers), own?.let(::setOf) ?: everywhere)
    }

    // puts the policy into the document before anything of the page is in it, and leaves no trace of its element
    private fun limit(policy: String): String =
        alone(
            """
            const make = (name) => document.createElementNS('http://www.w3.org/1999/xhtml', name);
            const meta = make('meta');
            meta.httpEquiv = 'Content-Security-Policy';
            meta.content = ${JSONObject.quote(policy)};
            const had = document.documentElement;
            const root = had || document.appendChild(make('html'));
            const head = root.insertBefore(make('head'), root.firstChild);
            head.appendChild(meta);
            head.remove();
            if (!had) root.remove();
            """.trimIndent(),
        )

    private fun inMainFrame(
        scripts: List<PageScript>,
        handlers: List<PageHandler>,
    ): String {
        val names =
            handlers.mapIndexed { index, handler ->
                "const handler$index = handler(${JSONObject.quote(handler.name)}, ${handler.replies});"
            }
        val named =
            scripts.map { script ->
                handlers.foldIndexed(placed(script)) { index, source, handler ->
                    source.replace("window.webkit.messageHandlers.${handler.name}", "handler$index")
                }
            }
        val parts = listOf("if (window !== window.top) return;", AT_END, HANDLER) + names + named.map(::alone)
        return alone(parts.joinToString("\n"), guarded = false)
    }

    private fun placed(script: PageScript): String =
        if (script.atEnd) "atEnd(() => {\n${script.source}\n});" else script.source

    // one script's failure leaves the ones after it
    private fun alone(
        source: String,
        guarded: Boolean = true,
    ): String = if (guarded) "(() => { try {\n$source\n} catch (error) {} })();" else "(() => {\n$source\n})();"
}
