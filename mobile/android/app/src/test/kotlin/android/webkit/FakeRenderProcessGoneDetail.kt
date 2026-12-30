package android.webkit

/** The end of a web view's process by a crash. */
@Suppress("DEPRECATION")
class FakeRenderProcessGoneDetail : RenderProcessGoneDetail() {
    override fun didCrash() = true

    override fun rendererPriorityAtExit() = 0
}
