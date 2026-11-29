import SwiftUI

/// Gives the text field it sits behind the first responder as the field joins a window, when `takes` says so (the
/// keyboard handed over to it): as a tap on the field would, with no appear action, which SwiftUI can hold back while
/// the terminal under the chat keeps the soft keyboard.
internal struct FieldArrival: UIViewRepresentable {
    internal let takes: @MainActor () -> Bool

    internal func makeUIView(context _: Context) -> FieldArrivalView {
        let view = FieldArrivalView(frame: .zero)
        view.takes = takes
        return view
    }

    internal func updateUIView(_ view: FieldArrivalView, context _: Context) {
        view.takes = takes
    }
}
