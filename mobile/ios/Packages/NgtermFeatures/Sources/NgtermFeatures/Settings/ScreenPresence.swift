import SwiftUI

/// Tells `onChange` when the screen that it sits behind is up: true after the screen came, false as it starts to go.
///
/// SwiftUI's `onAppear` runs before the push or the pop ends. This is how a SwiftUI view learns of the end.
internal struct ScreenPresence: UIViewControllerRepresentable {
    internal let onChange: @MainActor (ScreenPresenceController, Bool) -> Void

    internal func makeUIViewController(context _: Context) -> ScreenPresenceController {
        let controller = ScreenPresenceController()
        controller.onChange = onChange
        return controller
    }

    internal func updateUIViewController(_ controller: ScreenPresenceController, context _: Context) {
        controller.onChange = onChange
    }
}
