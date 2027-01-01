import NgtermDesign
import UIKit

/// The compose sheet's text view: the terminal's face, plain text as it was typed, taking the keyboard as it comes on.
internal final class ComposeTextView: UITextView {
    private static let textSize: CGFloat = 16

    /// Whether it takes the keyboard as it joins a window.
    internal var takesKeyboard = true

    internal init() {
        super.init(frame: .zero, textContainer: nil)
        Fonts.register()
        let mono =
            UIFont(name: Fonts.terminalFaces.regular, size: Self.textSize)
            ?? .monospacedSystemFont(ofSize: Self.textSize, weight: .regular)
        font = UIFontMetrics(forTextStyle: .body).scaledFont(for: mono)
        adjustsFontForContentSizeCategory = true
        backgroundColor = .clear
        textColor = .label
        autocapitalizationType = .none
        autocorrectionType = .no
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        smartInsertDeleteType = .no
        inlinePredictionType = .no
        writingToolsBehavior = .none
        accessibilityLabel = String(localized: "Your text")
        accessibilityIdentifier = "compose-text"
    }

    @available(*, unavailable)
    internal required init?(coder _: NSCoder) {
        fatalError("made in code")
    }

    override internal func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil, takesKeyboard {
            takesKeyboard = false
            _ = becomeFirstResponder()
        }
    }

    deinit {
        // nothing to release
    }
}
