import NgtermDesign
import SwiftUI

/// The compose sheet's editing area: it takes text as it was typed, in mono, with the keyboard open on it.
///
/// A text view of UIKit's, as `TextEditor` can't turn off smart quotes and dashes, which would change what a shell
/// reads (upstream's `PlainTextView`).
internal struct ComposeEditor: UIViewRepresentable {
    /// Writes the text view's edits to the draft.
    @MainActor
    internal final class Coordinator: NSObject, UITextViewDelegate {
        /// The draft.
        internal var text: Binding<String>

        internal init(text: Binding<String>) {
            self.text = text
        }

        internal func textViewDidChange(_ view: UITextView) {
            text.wrappedValue = view.text
            // an edit the draft refused as too long goes from the view too
            if text.wrappedValue != view.text {
                view.text = text.wrappedValue
            }
        }

        deinit {
            // nothing to release
        }
    }

    @Binding internal var text: String

    internal func makeUIView(context: Context) -> ComposeTextView {
        let view = ComposeTextView()
        view.takesKeyboard = !context.environment.standsStill
        view.delegate = context.coordinator
        view.text = text
        return view
    }

    internal func updateUIView(_ view: ComposeTextView, context: Context) {
        context.coordinator.text = $text
        if view.text != text {
            view.text = text
        }
    }

    internal func makeCoordinator() -> Coordinator {
        Coordinator(text: $text)
    }
}
