package com.nickalie.ngterm.android.page

import com.nickalie.ngterm.core.ffi.PageReport

/** The [address] of a refused file; [inHistory] when a step of the page's history, or its reload, led there. */
internal data class Refused(
    val address: String,
    val inHistory: Boolean,
)

/**
 * How the main frame's loads go, as the core reads them, from what Android's web view tells. The web view starts a
 * document only as it commits it, tells the end of a load that failed too, and then shows an error page of its own in
 * the place of what was there ([onBroken]). [onDocument] runs before a new document shows, on any thread, and
 * [onDownload] when a page that shows wants a file to download.
 */
@Suppress("TooManyFunctions") // a function for each thing the web view tells of a load
internal class PageLoads(
    private val report: (PageReport) -> Unit,
    private val onBroken: (Boolean) -> Unit,
    private val onDocument: () -> Unit,
    private val onDownload: () -> Unit,
) {
    private enum class Step { Asked, Arrived, Shown }

    // the load on its way, and how far it is; none once it ended
    private var address: String? = null
    private var step = Step.Asked

    // how many loads of the same address the one on its way replaced: the end of each comes before its own
    private var replaced = 0

    // the load that ended with no word of how, until the web view says more of it
    private var doubted: String? = null

    /** Whether a document of the page shows, which a load that ends in nothing leaves. */
    var shows = false
        private set

    /** The file that the machine refused while a page shows; none after another load. */
    var refused: Refused? = null
        private set

    /** Whether nothing of the page shows: a load failed with nothing before it, or an error page took its place. */
    var broken = false
        private set

    /** A load of [address] begins: the app's, or a navigation that the core allowed. */
    fun begin(address: String) {
        replaced = if (this.address == address && step == Step.Asked) replaced + 1 else 0
        this.address = address
        step = Step.Asked
        refused = null
        doubted = null
        report(PageReport.Started)
    }

    /** The load on its way is sent on to [address]. */
    fun redirected(address: String) {
        if (this.address != null) this.address = address else begin(address)
    }

    /** The app has a document for the load on its way. Its scripts run before [arrived]. Call it on any thread. */
    fun comes() = onDocument()

    /** A document of [address] takes the place of the one before, an error page included. */
    fun arrived(address: String) {
        if (this.address == null) begin(address)
        this.address = address
        step = Step.Arrived
        onDocument()
    }

    /** The web view's history has the document: it is no error page. */
    fun visited() {
        if (address == null || step != Step.Arrived) return
        step = Step.Shown
        shows = true
        breaks(false)
        report(PageReport.Committed)
    }

    /** Whether [address] is the load on its way. */
    fun isLoading(address: String): Boolean = this.address == address

    /** Whether nothing shows, and the document of the load on its way did not come. */
    val waits: Boolean get() = address != null && step == Step.Asked && !shows

    /** The load on its way failed for [reason]. */
    fun failed(reason: String) {
        if (address == null) return
        address = null
        breaks(true)
        report(PageReport.Failed(reason))
    }

    /**
     * The machine refused the file at [address] for [reason]: the load on its way ends, and what shows stays. A step
     * back or a reload tells of itself here first.
     */
    fun refused(
        address: String,
        reason: String,
    ) {
        val asked = this.address != null
        if (!asked) begin(address)
        this.address = null
        if (shows) refused = Refused(address, inHistory = !asked) else breaks(true)
        report(PageReport.Failed(reason))
    }

    /**
     * Whether the end of [address] that the web view tells now is of a load that the one on its way replaced. Each such
     * load has one end, at once or just before the end of the last one: ask one time for each.
     */
    fun endedBefore(address: String): Boolean {
        if (replaced == 0 || step != Step.Asked || !isLoading(address)) return false
        replaced -= 1
        return true
    }

    /** The web view is done with [address], which it may never have shown (an empty answer). */
    fun finished(address: String) {
        val loading = this.address ?: return
        when {
            step == Step.Shown -> {
                this.address = null
                report(PageReport.Finished)
            }

            loading == address -> {
                stopped()
            }
        }
    }

    /** The core refused where the load on its way was sent on to, or nothing came of it. */
    fun stopped() {
        if (address == null || step == Step.Shown) return
        address = null
        report(PageReport.Interrupted("the page sent nothing to show"))
    }

    /** [address] is a file to download: a page gets none, and one that shows stays as it is. */
    fun download(address: String) {
        if (shows) onDownload()
        // the sign can come before the web view tells of the download
        if (doubted != null) begin(address)
        if (this.address != address || step == Step.Shown) return
        this.address = null
        report(PageReport.Responded(shows = false))
    }

    /** The web view's process is gone, and what it showed with it. */
    fun processEnded() {
        address = null
        refused = null
        doubted = null
        breaks(true)
        report(PageReport.ProcessEnded)
    }

    /**
     * The load is over with no word of how, as when the process is gone, but a download can give its word later. It
     * counts while the load [waits]: the load ends as with [processEnded], and what the web view says of it later takes
     * that back. Returns whether it counted.
     */
    fun lost(): Boolean {
        if (!waits) return false
        val last = address
        processEnded()
        doubted = last
        return true
    }

    /** Whether the last load was [lost] and nothing came after it. The doubt ends with this call. */
    fun takeDoubt(): Boolean = (doubted != null).also { doubted = null }

    private fun breaks(now: Boolean) {
        if (now) shows = false
        if (broken == now) return
        broken = now
        onBroken(now)
    }
}
