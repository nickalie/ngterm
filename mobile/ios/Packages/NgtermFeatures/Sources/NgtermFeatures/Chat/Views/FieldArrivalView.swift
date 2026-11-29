import UIKit

/// The view of ``FieldArrival``.
///
/// It finds the text view it sits behind once it is in a window, and gives it the first responder when `takes` says
/// so.
internal final class FieldArrivalView: UIView {
    /// Whether the field takes the first responder now; asked once the field is found.
    internal var takes: (@MainActor () -> Bool)?

    override internal init(frame: CGRect) {
        super.init(frame: frame)
        isUserInteractionEnabled = false
        isAccessibilityElement = false
        accessibilityElementsHidden = true
    }

    @available(*, unavailable, message: "made in code")
    internal required init?(coder _: NSCoder) {
        nil
    }

    private static func textView(in view: UIView, at point: CGPoint, of window: UIWindow) -> UITextView? {
        if let text = view as? UITextView, text.convert(text.bounds, to: window).contains(point) {
            return text
        }
        return view.subviews.lazy.compactMap { textView(in: $0, at: point, of: window) }.first
    }

    override internal func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil else {
            return
        }
        // the field's own text view joins the window in the same pass, after this one
        Task { @MainActor [weak self] in
            self?.focusField()
        }
    }

    private func focusField() {
        guard let window, let field = field(in: window), takes?() == true else {
            return
        }
        _ = field.becomeFirstResponder()
    }

    // the text view under its middle, in the nearest ancestor that holds one
    private func field(in window: UIWindow) -> UITextView? {
        let middle = convert(CGPoint(x: bounds.midX, y: bounds.midY), to: window)
        var ancestor = superview
        while let view = ancestor {
            if let found = Self.textView(in: view, at: middle, of: window) {
                return found
            }
            ancestor = view.superview
        }
        return nil
    }

    deinit {
        // nothing to release: SwiftUI drops the view with the field
    }
}
