import SwiftUI

/// Places the one view that draws a page where the page shows now.
///
/// The view outlives this one: a page keeps what it loaded as it hides, as its window's size changes, and as another
/// window shows it.
internal struct PageHost: UIViewRepresentable {
    internal let content: UIView

    internal func makeUIView(context _: Context) -> UIView {
        UIView()
    }

    internal func updateUIView(_ host: UIView, context _: Context) {
        guard content.superview !== host else {
            return
        }
        content.removeFromSuperview()
        content.frame = host.bounds
        content.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        host.addSubview(content)
    }
}
