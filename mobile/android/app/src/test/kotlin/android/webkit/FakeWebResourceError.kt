package android.webkit

/** An error of a load with the [code] of `WebViewClient`'s `ERROR_…`: only the package can make one. */
class FakeWebResourceError(
    private val code: Int,
) : WebResourceError() {
    override fun getErrorCode() = code

    override fun getDescription() = "net::ERR"
}
